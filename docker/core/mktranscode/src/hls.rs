//! Live HLS transcode sessions.
//!
//! A `HlsStart` message spawns one ffmpeg process per ABR rendition, each
//! writing a live-style HLS playlist under `HLS_ROOT/<guid>/<selection>/`
//! (`selection` is the track selection's directory name, see
//! [`selection_label`]). Sessions are keyed by (media guid, selection):
//! players watching the same file with the same selection share one
//! transcode, while a different audio/subtitle selection gets its own
//! ffmpeg group instead of restarting a session other players are using.
//!
//! A repeated `HlsStart` reuses the tracked session instead of restarting
//! it: the playlists a browser has loaded are only coherent with the
//! on-disk segments while the same ffmpeg children keep writing them, so
//! a mid-playback wipe leaves the player chasing deleted segments. Every
//! start bumps the session's player count and every `HlsStop` lowers it, so
//! one page closing cannot cut the stream from the others. When the last
//! player goes away the session goes idle for a grace window (see
//! [`HlsSession::idle_since`]): a resume inside it reuses the segments
//! already on disk instead of restarting the transcode from zero, and `reap`
//! terminates the session once the grace expires.
//!
//! All segments live on the shared `mkstack-hls-claim` volume: mktranscode
//! mounts it read-write, the web app mounts it read-only. Segments are a
//! working set, not a store: they are deleted after the idle grace that
//! follows the last stop, and swept by age when no stop ever arrived (page
//! crash, pod restart).

use mk_lib_common::mk_lib_common_ffmpeg;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};
use uuid::Uuid;

/// Mount point of the shared HLS working volume (see k8s chart).
pub const HLS_ROOT: &str = "/mediakraken/hls";
/// `mm_media_path` is stored relative to the share root, so publishers
/// rebuild the connection header — `smb://<ip>/<share>/...` or
/// `nfs://<ip>/<path>/...` (see mkmediascanner::mk_media_path_prefix) —
/// before sending it; ffmpeg opens those URLs directly, the same way the
/// ffprobe pass does. Local absolute paths are accepted too, for
/// local-library deployments.
pub fn is_supported_media_path(media_path: &str) -> bool {
    media_path.starts_with("smb://")
        || media_path.starts_with("nfs://")
        || media_path.starts_with('/')
}

/// Audio/subtitle selection from an `HlsStart` message. Both fields are
/// stream-class indices — the Nth audio/subtitle stream of the input,
/// the same numbering the web app builds its dropdowns from — not global
/// stream indices. `None` = no selection: ffmpeg keeps its default
/// (best audio stream, no subtitles).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TrackSelection {
    pub audio: Option<u32>,
    pub subtitle: Option<u32>,
}

/// The starting client's declared audio capability (additive `HlsStart`
/// message keys the web app validates before publishing). Absent fields
/// keep the defaults — stereo AAC, which the browser MSE decoders (notably
/// Firefox's platform AAC) and the Roku player all play; a declared codec
/// outside the mapped set falls back rather than failing the transcode.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioCapability<'a> {
    /// Codec name the client can decode.
    pub codec: Option<&'a str>,
    /// Maximum channel count the client can decode.
    pub channels: Option<u32>,
}

/// The selection's directory name under `HLS_ROOT/<guid>/` (and the URL
/// path segment the web app uses for the same tree): `default`, `a<n>`,
/// `s<n>`, or `a<n>s<m>`. The web app carries a copy of this format in
/// `/user/playback/hls/{guid}/{selection}/...`; the two must stay in
/// sync.
pub fn selection_label(tracks: TrackSelection) -> String {
    match (tracks.audio, tracks.subtitle) {
        (None, None) => "default".to_string(),
        (Some(audio), None) => format!("a{audio}"),
        (None, Some(subtitle)) => format!("s{subtitle}"),
        (Some(audio), Some(subtitle)) => format!("a{audio}s{subtitle}"),
    }
}

/// The stream-class index carried under `key` of an `HlsStart` message,
/// or `None` when the key is absent or not a non-negative integer.
pub fn track_index_from_message(message: &Value, key: &str) -> Option<u32> {
    message
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())
}

/// Subtitle codecs ffmpeg cannot convert to WebVTT. FFmpeg only allows
/// "text to text or bitmap to bitmap" subtitle conversion and WebVTT is
/// text-based, so bitmap codecs (DVD/Blu-ray/DVB rips) cannot be encoded
/// to it — mapping one makes the transcoder exit immediately. Such a
/// selection is burned into the video by an `overlay` filtergraph instead
/// (the output then carries no subtitle stream).
const UNCONVERTIBLE_SUBTITLE_CODECS: [&str; 4] =
    ["dvd_subtitle", "dvb_subtitle", "xsub", "hdmv_pgs_subtitle"];

/// True when a subtitle stream with this codec cannot be encoded to WebVTT.
fn subtitle_is_unconvertible(codec: &str) -> bool {
    UNCONVERTIBLE_SUBTITLE_CODECS.contains(&codec)
}

const HLS_SEGMENT_SECONDS: i32 = 4;
/// Keyframe interval in frames. 60 frames is 2s at 30 fps / 2.5s at
/// 24 fps, so with `-sc_threshold 0` every segment boundary (the first
/// keyframe at or after `HLS_SEGMENT_SECONDS`) lands on a GOP boundary
/// for any common movie frame rate: segments stay independently
/// decodable and never run far past the target length. The old
/// 120-frame interval made 24 fps sources produce 10s segments for a
/// 6s target — long enough to starve the Roku player's buffer between
/// segments ("no valid bitrates") when the transcode lagged.
const KEYFRAME_INTERVAL_FRAMES: i32 = 60;
const KEYFRAME_MIN_INTERVAL_FRAMES: i32 = 60;
/// Session directories not written to for this long are deleted. Two
/// hours: a working session's segment writes keep its directory's mtime
/// fresh, so this only reclaims directories whose transcode has finished
/// or died — a cast that ends without a stop message (the device's own UI
/// never tells the web app) and a pod restart mid-playback both orphan
/// their directories, and a dual-rendition 1080p session writes several
/// gigabytes an hour on the working volume.
const HLS_SWEEP_AGE: Duration = Duration::from_hours(2);
/// Minimum time between directory sweeps.
const HLS_SWEEP_INTERVAL: Duration = Duration::from_secs(300);
/// How long a session with no players survives its last stop before `reap`
/// terminates it. A resume inside the grace reuses the segments already on
/// disk — a fresh transcode would restart from zero and the resume seek
/// would land on segments that do not exist yet (see
/// [`HlsSession::idle_since`]).
const HLS_IDLE_GRACE: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy)]
struct RenditionPlan {
    /// Target output height in pixels; 0 = native (no scaling).
    height: u32,
    /// Peak bitrate declared in the master playlist, bits/s.
    bandwidth: u64,
}

impl RenditionPlan {
    /// File label used for the variant playlist and segment pattern.
    fn label(self) -> String {
        if self.height > 0 {
            self.height.to_string()
        } else {
            "src".to_string()
        }
    }
}

/// One ffmpeg child per ABR rendition for a single media item and track
/// selection.
struct HlsSession {
    /// The exact input path every ffmpeg child was spawned with; kept on
    /// the session so exit logs say which file the child actually tried
    /// to open.
    media_path: String,
    /// How many players are currently using this session; the ffmpeg
    /// children and their segment directory are removed only when it
    /// reaches zero.
    players: u32,
    children: Vec<Child>,
    /// Set once any ffmpeg child has exited with a failure status
    /// (recorded by `reap`, which removes the exited children). A
    /// session whose encoders all died is stale — its playlists stopped
    /// updating mid-playback — and must be respawned instead of handed
    /// to the next player (see [`HlsSession::is_reusable`]). Clean
    /// end-of-media exits leave this false: such a session is whole
    /// (every segment on disk, `#EXT-X-ENDLIST` written) and stays
    /// reusable.
    exit_failed: bool,
    /// Set when `stop` drops the player count to zero: the session (and its
    /// segments) survive the stop so a resume inside [`HLS_IDLE_GRACE`]
    /// reuses them instead of restarting the transcode from zero. A start
    /// clears it; `reap` terminates the session once the grace expires.
    idle_since: Option<Instant>,
}

impl HlsSession {
    /// Whether the session can still serve a player: at least one
    /// encoder is running, or every encoder exited cleanly (the whole
    /// file is on disk and the variant playlists carry
    /// `#EXT-X-ENDLIST`).
    ///
    /// A session whose encoders died early is stale: its playlists
    /// stopped updating, so a player handed one plays the surviving
    /// segments and then starves on the segment that was never written
    /// (the Roku player surfaces that as "no valid bitrates"). Because
    /// every reuse bumps the player count, the failed attempt's stop
    /// only drops the count back to whatever leaked in — without this
    /// check the dead session would be handed out forever instead of
    /// being respawned.
    fn is_reusable(&mut self) -> bool {
        for child in self.children.iter_mut() {
            match child.try_wait() {
                // Still running: the encoders are producing segments.
                Ok(None) => return true,
                // Exited with a failure: the session is not whole.
                Ok(Some(status)) if !status.success() => return false,
                // Exited cleanly, or the wait failed and says nothing
                // about the encoder: keep checking the others.
                Ok(Some(_)) | Err(_) => {}
            }
        }
        // Every tracked encoder exited cleanly (or was already reaped
        // out): whole as long as none of them failed.
        !self.exit_failed
    }
}

pub struct HlsManager {
    sessions: HashMap<(Uuid, TrackSelection), HlsSession>,
    last_sweep: Instant,
}

/// Segment directory of one session: `HLS_ROOT/<guid>/<selection>/`.
fn session_dir(guid: &Uuid, tracks: TrackSelection) -> PathBuf {
    Path::new(HLS_ROOT)
        .join(guid.to_string())
        .join(selection_label(tracks))
}

fn plan_renditions(source_height: Option<u32>) -> Vec<RenditionPlan> {
    // ABR ladder 720p + 1080p; sources at or below 720p get a single
    // native-resolution rendition (scaling them up would only cost CPU and
    // disk without any visual benefit).
    match source_height {
        Some(height) if height > 1080 => vec![
            RenditionPlan {
                height: 1080,
                bandwidth: 5_128_000,
            },
            RenditionPlan {
                height: 720,
                bandwidth: 2_628_000,
            },
        ],
        Some(height) if height > 720 => vec![
            RenditionPlan {
                height,
                bandwidth: 5_128_000,
            },
            RenditionPlan {
                height: 720,
                bandwidth: 2_628_000,
            },
        ],
        _ => vec![RenditionPlan {
            height: 0,
            bandwidth: 2_628_000,
        }],
    }
}

/// The ffmpeg audio encoder for a client-declared codec name. The web app
/// allow-lists what it forwards and the Roku channel declares AAC; AAC is
/// the only encoder mapped, and an unmapped name (a publisher other than
/// the web app) falls back rather than failing the transcode.
fn audio_encoder(codec: Option<&str>) -> &'static str {
    match codec {
        Some("aac") | None => "aac",
        Some(other) => {
            eprintln!("mktranscode: hls unmapped audio codec '{other}', falling back to aac");
            "aac"
        }
    }
}

fn ffmpeg_args(
    media_path: &str,
    dir: &Path,
    rendition: &RenditionPlan,
    tracks: TrackSelection,
    sub_codec: Option<&str>,
    audio: AudioCapability<'_>,
) -> Vec<String> {
    // A bitmap subtitle selection cannot be encoded to WebVTT (see
    // UNCONVERTIBLE_SUBTITLE_CODECS), so it is burned into the video by an
    // `overlay` filtergraph instead; the output then carries no subtitle
    // stream. Decide this before building the argument list because it
    // changes how the video is mapped (source stream vs. the filtergraph's
    // `[v]` pad).
    let burn_subtitle =
        tracks.subtitle.is_some() && sub_codec.is_some_and(subtitle_is_unconvertible);
    let subtitle_mapped = tracks.subtitle.is_some() && !burn_subtitle;
    // `min(H,ih)` never up-scales: sources shorter than the target keep
    // their native height. `-2` keeps the width even. When a subtitle is
    // burned, the same scale is applied to the subtitle canvas so the video
    // and the bitmap stay aligned.
    let scale_filter = if rendition.height > 0 {
        Some(format!("scale=-2:min({}\\,ih)", rendition.height))
    } else {
        None
    };
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        media_path.to_string(),
    ];
    // A burned-in subtitle is composited by the filtergraph built below,
    // whose result is the labeled `[v]` pad; otherwise map the source video
    // stream directly.
    if burn_subtitle {
        args.push("-map".to_string());
        args.push("[v]".to_string());
    } else {
        args.push("-map".to_string());
        args.push("0:v:0".to_string());
    }
    // The requested audio stream or the best one when no selection was made;
    // the trailing `?` keeps the audio optional for silent sources and for a
    // selection that no longer exists.
    args.push("-map".to_string());
    args.push(match tracks.audio {
        Some(index) => format!("0:a:{index}?"),
        None => "0:a?".to_string(),
    });
    // The requested subtitle stream only, encoded to WebVTT so the hls muxer
    // emits an `#EXT-X-MEDIA` subtitle group the player can offer. A burned
    // (bitmap) subtitle is pixels, not a stream, so none is mapped.
    if subtitle_mapped && let Some(index) = tracks.subtitle {
        args.push("-map".to_string());
        args.push(format!("0:s:{index}?"));
    }
    // Video processing. A burned-in subtitle needs a filtergraph: a `-vf`
    // chain sees only the video stream, but `overlay` also consumes the
    // decoded subtitle frames. The video is scaled to the rendition height,
    // the subtitle bitmap — a full-size canvas positioned exactly like the
    // source video — is scaled by the same factor so the two stay aligned,
    // and the pair is composited into `[v]`. Without a burn, the scale (if
    // any) is a plain `-vf` chain.
    if burn_subtitle && let Some(index) = tracks.subtitle {
        let graph = match &scale_filter {
            Some(scale) => {
                format!("[0:v]{scale}[v0];[0:s:{index}]{scale}[v1];[v0][v1]overlay[v]")
            }
            None => format!("[0:v][0:s:{index}]overlay[v]"),
        };
        args.push("-filter_complex".to_string());
        args.push(graph);
    } else if let Some(scale) = &scale_filter {
        args.push("-vf".to_string());
        args.push(scale.clone());
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        // Uniform closed-GOP cadence: keyframes every 60 frames and no
        // scene-cut keyframes, so the muxer's segment boundaries land
        // exactly on GOP boundaries and every segment is independently
        // decodable (see KEYFRAME_INTERVAL_FRAMES).
        "-g".to_string(),
        KEYFRAME_INTERVAL_FRAMES.to_string(),
        "-keyint_min".to_string(),
        KEYFRAME_MIN_INTERVAL_FRAMES.to_string(),
        "-sc_threshold".to_string(),
        "0".to_string(),
    ]);
    let label = rendition.label();
    // The video target leaves the 128k audio track room inside the
    // rendition's declared BANDWIDTH.
    let video_kbps = (rendition.bandwidth - 128_000) / 1000;
    args.extend([
        "-b:v".to_string(),
        format!("{video_kbps}k"),
        // VBV caps the peak at the target, so real segment sizes never
        // overshoot the BANDWIDTH the master playlist declares — Roku's
        // ABR engine measures actual throughput and drops levels whose
        // segments wildly exceed the declared rate.
        "-maxrate".to_string(),
        format!("{video_kbps}k"),
        "-bufsize".to_string(),
        format!("{}k", video_kbps * 2),
        "-c:a".to_string(),
        audio_encoder(audio.codec).to_string(),
        "-b:a".to_string(),
        "128k".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        // Downmix to the client-declared channel count (default 2): the
        // browser MSE decoders (notably Firefox's platform AAC) and the
        // Roku player all play stereo AAC only, so a 5.1/7.1 source must
        // lose its extra channels rather than the whole stream — an
        // un-downmixed multichannel AAC track comes out unidentifiable
        // and surfaces as the Roku player's "no valid bitrates" error.
        "-ac".to_string(),
        audio
            .channels
            .filter(|channels| (1..=8).contains(channels))
            .unwrap_or(2)
            .to_string(),
    ]);
    // WebVTT is the only subtitle format the HLS muxer can emit; it only
    // applies when the selected subtitle survives as a stream (a burned
    // subtitle is pixels, not a stream, and none is mapped at all when no
    // subtitle was selected).
    if subtitle_mapped {
        args.extend(["-c:s".to_string(), "webvtt".to_string()]);
    }
    args.extend([
        "-f".to_string(),
        "hls".to_string(),
        "-hls_time".to_string(),
        HLS_SEGMENT_SECONDS.to_string(),
        // Keep every segment ever written so the player can seek back over
        // the whole transcoded range.
        "-hls_list_size".to_string(),
        "0".to_string(),
        // `temp_file` writes every segment and the master playlist to a
        // `.tmp` file that is renamed into place once closed. The web app
        // serves the directory over the shared RWX volume, and without the
        // rename a reader can catch a half-written file (the Roku player
        // fails a level outright on a broken segment — "no valid bitrates"
        // — while hls.js retries). The rename makes every visible segment
        // complete.
        "-hls_flags".to_string(),
        "independent_segments+temp_file".to_string(),
        "-hls_segment_filename".to_string(),
        dir.join(format!("{label}_seg_%05d.ts"))
            .to_string_lossy()
            .into_owned(),
        dir.join(format!("{label}.m3u8"))
            .to_string_lossy()
            .into_owned(),
    ]);
    args
}

/// Best-effort source dimensions from ffprobe; `None` when the probe fails
/// or the source has no video stream.
async fn probe_source_dimensions(media_path: &str) -> Option<(u32, u32)> {
    let probe: Value = match mk_lib_common_ffmpeg::mk_common_ffmpeg_get_info(media_path).await {
        Ok(value) => value,
        Err(error) => {
            eprintln!("mktranscode: hls ffprobe failed for '{media_path}' ({error})");
            return None;
        }
    };
    let streams = probe.get("streams")?.as_array()?;
    for stream in streams {
        if stream.get("codec_type").and_then(Value::as_str) == Some("video")
            && let Some(width) = stream.get("width").and_then(Value::as_u64)
            && let Some(height) = stream.get("height").and_then(Value::as_u64)
            && width > 0
            && height > 0
        {
            return Some((width.try_into().ok()?, height.try_into().ok()?));
        }
    }
    None
}

/// Builds the master playlist body for the given renditions.
fn master_playlist_body(renditions: &[RenditionPlan], source: Option<(u32, u32)>) -> String {
    let mut body = String::from("#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    for rendition in renditions {
        let mut inf = format!("#EXT-X-STREAM-INF:BANDWIDTH={}", rendition.bandwidth);
        if let Some((src_width, src_height)) = source
            && rendition.height > 0
        {
            let out_height = rendition.height.min(src_height);
            let out_width =
                (src_width as u64).saturating_mul(out_height as u64) / (src_height.max(1) as u64);
            // Even the width to match the encoder output.
            let out_width = out_width & !1;
            inf.push_str(&format!(",RESOLUTION={out_width}x{out_height}"));
        }
        inf.push('\n');
        inf.push_str(&format!("{}.m3u8\n", rendition.label()));
        body.push_str(&inf);
    }
    body
}

/// Age of a session directory, or `None` when it cannot be determined.
async fn directory_age(dir: &Path) -> Option<Duration> {
    let modified = tokio::fs::metadata(dir).await.ok()?.modified().ok()?;
    let now = std::time::SystemTime::now();
    now.duration_since(modified).ok()
}

impl HlsManager {
    pub fn new() -> Self {
        // Startup line so `kubectl logs` shows which build a pod runs: the
        // image tag is a mutable :dev and the segment/GOP values changed
        // for Roku compatibility, so the values double as a version stamp.
        eprintln!(
            "mktranscode: hls config: segment_seconds={HLS_SEGMENT_SECONDS} \
             gop_frames={KEYFRAME_INTERVAL_FRAMES} keyint_min_frames={KEYFRAME_MIN_INTERVAL_FRAMES}"
        );
        Self {
            sessions: HashMap::new(),
            last_sweep: Instant::now(),
        }
    }

    fn kill_session(session: &mut HlsSession) {
        for child in session.children.iter_mut() {
            // Fire and forget: kill is synchronous on the OS side and the
            // child will be reaped by a later `reap()`.
            let _ = child.start_kill();
        }
    }

    /// Removes the session for the given (guid, selection) key and its
    /// segment directory. Best effort.
    async fn remove_session(&mut self, key: &(Uuid, TrackSelection)) {
        if let Some(mut session) = self.sessions.remove(key) {
            Self::kill_session(&mut session);
        }
        let dir = session_dir(&key.0, key.1);
        if let Err(error) = tokio::fs::remove_dir_all(&dir).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("mktranscode: hls cleanup failed for {} ({error})", key.0);
        }
    }

    /// Starts the HLS session for `(guid, tracks)`, or reuses the one
    /// already tracked when a repeated `HlsStart` arrives (the page
    /// publishes one per Play click). Either way the session's player
    /// count is bumped. `source_dimensions` is the source video size from
    /// the scanner's ffprobe pass (carried in the `HlsStart` message);
    /// when it is absent (unprobed media), the source is probed directly
    /// instead. `sub_codec` is the selected subtitle stream's codec name
    /// (carried in the `HlsStart` message); a subtitle that cannot be
    /// converted to WebVTT is burned into the video instead of mapped as a
    /// WebVTT stream (see `subtitle_is_unconvertible`).
    /// `audio` is the starting client's declared audio capability (also
    /// additive `HlsStart` keys); absent keeps the stereo-AAC default. A
    /// session is keyed by (guid, selection) only: a reused session keeps
    /// the args of whoever started it — harmless today because every
    /// client declares the same stereo AAC.
    /// Returns the path of the master playlist.
    pub async fn start(
        &mut self,
        guid: Uuid,
        media_path: &str,
        source_dimensions: Option<(u32, u32)>,
        tracks: TrackSelection,
        sub_codec: Option<&str>,
        audio: AudioCapability<'_>,
    ) -> Result<String, String> {
        let key = (guid, tracks);
        let dir = session_dir(&guid, tracks);
        let master_path = dir.join("master.m3u8");
        // Get-or-create. A Play/Try-again click must not wipe a healthy
        // session: a tracked session's files are always coherent (the
        // playlists reference only the segments that were written, whether
        // the children are still running or already finished), while a
        // restart would delete segments the browser is about to request.
        // "Healthy" also means the encoders are alive or finished cleanly
        // — a session whose children died early keeps its stale playlists
        // on disk and would starve the next player (see
        // [`HlsSession::is_reusable`]), so it is respawned instead.
        if let Some(session) = self.sessions.get_mut(&key) {
            if session.is_reusable() && tokio::fs::metadata(&master_path).await.is_ok() {
                session.players += 1;
                // An idle resume is a live session again: the grace clock
                // stops (a later stop restarts it).
                session.idle_since = None;
                eprintln!(
                    "mktranscode: hls session reused for {guid} {} (player {}) (input {media_path})",
                    selection_label(tracks),
                    session.players
                );
                return Ok(master_path.to_string_lossy().into_owned());
            }
            eprintln!(
                "mktranscode: hls session for {guid} {} was stale (its encoders exited), \
                 respawning (input {media_path})",
                selection_label(tracks)
            );
        }

        // No reusable session (first start, the transcode pod restarted
        // and lost the in-memory map, or the tracked session went stale):
        // start from a clean slate.
        self.remove_session(&key).await;

        if let Err(error) = tokio::fs::create_dir_all(&dir).await {
            return Err(format!("create session directory: {error}"));
        }

        let source = match source_dimensions {
            Some(source) => Some(source),
            None => probe_source_dimensions(media_path).await,
        };
        let renditions = plan_renditions(source.map(|(_, height)| height));

        // A bitmap subtitle selection keeps its place in the selection
        // label (the session directory and the web app's URL are built
        // from it) but is burned into the video instead of mapped as a
        // WebVTT stream; say so so the burned-in subtitles are not a
        // mystery.
        if let Some(sub) = tracks.subtitle
            && let Some(codec) = sub_codec
            && subtitle_is_unconvertible(codec)
        {
            eprintln!(
                "mktranscode: hls subtitle {sub} of {guid} has unconvertible \
                 bitmap codec '{codec}'; burning it into the video (input {media_path})"
            );
        }

        let mut session = HlsSession {
            media_path: media_path.to_string(),
            players: 1,
            children: Vec::new(),
            exit_failed: false,
            idle_since: None,
        };
        for rendition in &renditions {
            let args = ffmpeg_args(media_path, &dir, rendition, tracks, sub_codec, audio);
            let child = Command::new("ffmpeg")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                // ffmpeg runs with -loglevel error, so the pod log stays
                // quiet until something actually goes wrong; a child that
                // dies mid-playback then leaves its real cause (SMB read
                // error, decoder failure) in the pod log instead of a bare
                // exit status.
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|error| {
                    for spawned in session.children.iter_mut() {
                        let _ = spawned.start_kill();
                    }
                    // Synchronous context: the cleanup must complete here.
                    let _ = std::fs::remove_dir_all(&dir);
                    format!("spawn ffmpeg: {error}")
                })?;
            let rendition_name = if rendition.height > 0 {
                format!("{height}p", height = rendition.height)
            } else {
                "native".to_string()
            };
            eprintln!(
                "mktranscode: hls rendition started for {guid} ({rendition_name}) input {media_path}"
            );
            session.children.push(child);
        }

        let master_body = master_playlist_body(&renditions, source);
        if let Err(error) = tokio::fs::write(&master_path, master_body).await {
            for child in session.children.iter_mut() {
                let _ = child.start_kill();
            }
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(format!("write master playlist: {error}"));
        }

        self.sessions.insert(key, session);
        self.sweep_expired().await;
        Ok(dir.join("master.m3u8").to_string_lossy().into_owned())
    }

    /// Registers one player leaving the `(guid, tracks)` session. When the
    /// last player goes away the session goes idle — the ffmpeg children
    /// and the segment directory survive [`HLS_IDLE_GRACE`] so a resume
    /// reuses the segments already on disk instead of restarting the
    /// transcode from zero (the resume seek would otherwise land on
    /// segments that do not exist yet). `reap` terminates an idle session
    /// once the grace expires; other selections of the same file are
    /// untouched. Returns true when the session was actually torn down
    /// (only possible for an untracked stop that still frees its segments).
    pub async fn stop(&mut self, guid: &Uuid, tracks: TrackSelection) -> bool {
        let key = (*guid, tracks);
        let Some(session) = self.sessions.get_mut(&key) else {
            // No live session (e.g. the pod restarted while the browser was
            // still playing); still remove the on-disk segments so a stale
            // page close frees the working set instead of waiting for the
            // age sweep.
            let dir = session_dir(guid, tracks);
            if let Err(error) = tokio::fs::remove_dir_all(&dir).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("mktranscode: hls cleanup failed for {guid} ({error})");
            }
            return false;
        };
        session.players = session.players.saturating_sub(1);
        if session.players > 0 {
            eprintln!(
                "mktranscode: hls session for {guid} {} kept for {} more player(s)",
                selection_label(tracks),
                session.players
            );
            return false;
        }
        // Last player gone: idle, not dead. A resume inside the grace
        // reuses the session (start clears idle_since); reap terminates it
        // once the grace expires.
        session.idle_since = Some(Instant::now());
        eprintln!(
            "mktranscode: hls session for {guid} {} idle (kept {HLS_IDLE_GRACE:?} for resume; input {})",
            selection_label(tracks),
            session.media_path
        );
        false
    }

    /// Reaps exited ffmpeg children. Sessions whose children all exited
    /// normally (end of media) keep their segments until a stop message or
    /// the age sweep removes them.
    pub async fn reap(&mut self) {
        for ((guid, tracks), session) in self.sessions.iter_mut() {
            let mut any_failed = false;
            session.children.retain_mut(|child| match child.try_wait() {
                Ok(Some(status)) => {
                    eprintln!(
                        "mktranscode: hls ffmpeg for {guid} {} exited with {status} \
                         (input {})",
                        selection_label(*tracks),
                        session.media_path
                    );
                    if !status.success() {
                        any_failed = true;
                    }
                    false
                }
                Ok(None) => true,
                Err(error) => {
                    eprintln!("mktranscode: hls wait failed for {guid} ({error})");
                    true
                }
            });
            // The exited children are gone from the session; remember the
            // failure so `is_reusable` still knows the session went stale.
            if any_failed {
                session.exit_failed = true;
            }
        }
        // Terminate sessions whose last player left more than the idle
        // grace ago (see `stop`): kill the children and free the segments.
        // A resume inside the grace reused them instead; one after it gets
        // a fresh transcode from zero.
        let expired: Vec<(Uuid, TrackSelection)> = self
            .sessions
            .iter()
            .filter(|(_, session)| {
                session
                    .idle_since
                    .is_some_and(|since| since.elapsed() > HLS_IDLE_GRACE)
            })
            .map(|(key, _)| *key)
            .collect();
        for key in expired {
            let Some(mut session) = self.sessions.remove(&key) else {
                continue;
            };
            eprintln!(
                "mktranscode: hls session for {} {} expired after idle grace (input {})",
                key.0,
                selection_label(key.1),
                session.media_path
            );
            Self::kill_session(&mut session);
            let dir = session_dir(&key.0, key.1);
            if let Err(error) = tokio::fs::remove_dir_all(&dir).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("mktranscode: hls cleanup failed for {} ({error})", key.0);
            }
        }
        self.sweep_expired().await;
    }

    /// Deletes session directories that were not written to within
    /// `HLS_SWEEP_AGE`, covering stops that never arrived (browser crash,
    /// pod restart). Active sessions are protected: segment writes keep the
    /// selection directory's mtime fresh. Because segments live one level
    /// deeper than before (`HLS_ROOT/<guid>/<selection>/`), the sweep looks
    /// at every selection directory and then removes guid directories left
    /// empty.
    async fn sweep_expired(&mut self) {
        if self.last_sweep.elapsed() < HLS_SWEEP_INTERVAL {
            return;
        }
        self.last_sweep = Instant::now();
        let Ok(mut entries) = tokio::fs::read_dir(HLS_ROOT).await else {
            return;
        };
        while let Some(entry) = match entries.next_entry().await {
            Ok(Some(entry)) => Some(entry),
            _ => None,
        } {
            let guid_path = entry.path();
            if !guid_path.is_dir() {
                continue;
            }
            let Ok(mut selections) = tokio::fs::read_dir(&guid_path).await else {
                continue;
            };
            while let Some(selection) = match selections.next_entry().await {
                Ok(Some(entry)) => Some(entry),
                _ => None,
            } {
                let selection_path = selection.path();
                if !selection_path.is_dir() {
                    continue;
                }
                if let Some(age) = directory_age(&selection_path).await
                    && age > HLS_SWEEP_AGE
                {
                    eprintln!(
                        "mktranscode: hls sweep removing stale directory {:?} (age {:?})",
                        selection_path, age
                    );
                    let _ = tokio::fs::remove_dir_all(&selection_path).await;
                }
            }
            // Drop the guid directory once no selection is left in it; a
            // failed read_dir just waits for the next sweep.
            let Ok(mut remaining) = tokio::fs::read_dir(&guid_path).await else {
                continue;
            };
            let empty = remaining
                .next_entry()
                .await
                .is_ok_and(|entry| entry.is_none());
            if empty {
                let _ = tokio::fs::remove_dir(&guid_path).await;
            }
        }
    }

    /// Terminates every running session. Used on shutdown; segment
    /// directories are left for the next consumer's age sweep.
    pub fn shutdown(&mut self) {
        for ((guid, tracks), session) in self.sessions.iter_mut() {
            eprintln!(
                "mktranscode: hls session {guid} {} terminated on shutdown (input {})",
                selection_label(*tracks),
                session.media_path
            );
            Self::kill_session(session);
        }
    }
}

impl Default for HlsManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rendition_plan_ladder() {
        assert_eq!(plan_renditions(Some(2160)).len(), 2);
        assert_eq!(plan_renditions(Some(1440))[0].height, 1080);
        assert_eq!(plan_renditions(Some(1080)).len(), 2);
        assert_eq!(plan_renditions(Some(900))[0].height, 900);
        assert_eq!(plan_renditions(Some(720)).len(), 1);
        assert_eq!(plan_renditions(Some(360))[0].height, 0);
        assert_eq!(plan_renditions(None).len(), 1);
    }

    #[test]
    fn media_path_validation() {
        assert!(is_supported_media_path(
            "smb://192.168.50.50/video/movies/a.mkv"
        ));
        assert!(is_supported_media_path(
            "nfs://192.168.50.50/media/movies/a.mkv"
        ));
        assert!(is_supported_media_path(
            "/mediakraken/metadata/movies/a.mkv"
        ));
        assert!(!is_supported_media_path(""));
        assert!(!is_supported_media_path("smb:/192.168.50.50/video/a.mkv"));
        assert!(!is_supported_media_path("http://192.168.50.50/video/a.mkv"));
        assert!(!is_supported_media_path("C:\\media\\a.mkv"));
    }

    #[test]
    fn rendition_plan_labels() {
        let ladder = plan_renditions(Some(2160));
        assert_eq!(ladder[0].label(), "1080");
        assert_eq!(ladder[1].label(), "720");
        assert_eq!(plan_renditions(Some(360))[0].label(), "src");
    }

    fn no_tracks() -> TrackSelection {
        TrackSelection {
            audio: None,
            subtitle: None,
        }
    }

    fn test_session(exit_failed: bool) -> HlsSession {
        HlsSession {
            media_path: String::from("/mediakraken/metadata/mov/a.mkv"),
            players: 1,
            children: Vec::new(),
            exit_failed,
            idle_since: None,
        }
    }

    #[tokio::test]
    async fn last_stop_marks_session_idle_instead_of_killing() {
        // The resume flow: the last player leaves mid-movie (Back, or a
        // channel restart that never sent a stop). The session must survive
        // the stop so a resume inside the grace reuses the segments already
        // on disk — tearing it down would force a fresh transcode from zero
        // and the resume seek would land on segments that do not exist yet.
        let mut manager = HlsManager::new();
        let guid = uuid::Uuid::now_v7();
        manager
            .sessions
            .insert((guid, no_tracks()), test_session(false));
        let torn_down = manager.stop(&guid, no_tracks()).await;
        assert!(!torn_down);
        let session = manager
            .sessions
            .get(&(guid, no_tracks()))
            .expect("session survives the last stop");
        assert_eq!(session.players, 0);
        assert!(session.idle_since.is_some());
    }

    #[tokio::test]
    async fn stop_with_remaining_players_keeps_session_active() {
        // Two players on one session (the web page and the Roku at once):
        // one leaving must not idle the session the other still plays.
        let mut manager = HlsManager::new();
        let guid = uuid::Uuid::now_v7();
        let mut session = test_session(false);
        session.players = 2;
        manager.sessions.insert((guid, no_tracks()), session);
        manager.stop(&guid, no_tracks()).await;
        let session = manager.sessions.get(&(guid, no_tracks())).unwrap();
        assert_eq!(session.players, 1);
        assert!(session.idle_since.is_none());
    }

    #[test]
    fn session_with_dead_encoders_is_not_reusable() {
        // The children already died and were reaped out (exit_failed
        // recorded): a player handed the session would play the stale
        // playlists until the never-written segment and fail, so start()
        // must respawn instead of reusing it.
        let mut session = test_session(true);
        assert!(!session.is_reusable());
    }

    #[test]
    fn cleanly_finished_session_stays_reusable() {
        // Every encoder exited with success (end of media) and was
        // reaped out: the whole file is on disk and the variant
        // playlists carry ENDLIST, so the session can still serve a
        // player without re-transcoding.
        let mut session = test_session(false);
        assert!(session.is_reusable());
    }

    #[test]
    fn ffmpeg_args_build_scale_and_output_paths() {
        let dir = Path::new("/mediakraken/hls/guid");
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            no_tracks(),
            None,
            AudioCapability::default(),
        );
        let joined = args.join(" ");
        assert!(joined.contains(r"scale=-2:min(1080\,ih)"));
        assert!(joined.contains("/mediakraken/hls/guid/1080_seg_%05d.ts"));
        assert!(joined.ends_with("/mediakraken/hls/guid/1080.m3u8"));
        assert!(joined.contains("-map 0:a?"));
        // No client capability declared: the audio defaults to stereo AAC.
        assert!(joined.contains("-c:a aac"));
        assert!(joined.contains("-ac 2"));
        assert!(joined.contains("independent_segments"));
        // Closed-GOP cadence aligned to the 4s segment target, and VBV
        // capping the peak at the declared video bitrate (5000k = the
        // 1080p rendition's BANDWIDTH minus the 128k audio track).
        assert!(joined.contains("-g 60"));
        assert!(joined.contains("-keyint_min 60"));
        assert!(joined.contains("-sc_threshold 0"));
        assert!(joined.contains("-hls_time 4"));
        assert!(joined.contains("-maxrate 5000k"));
        assert!(joined.contains("-bufsize 10000k"));

        let native = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(360))[0],
            no_tracks(),
            None,
            AudioCapability::default(),
        );
        assert!(!native.iter().any(|arg| arg == "-vf"));
        assert!(native.join(" ").ends_with("/mediakraken/hls/guid/src.m3u8"));
        // The native rendition declares 2628k: 2500k video + 128k audio,
        // with the same VBV cap shape.
        assert!(native.join(" ").contains("-maxrate 2500k"));
        assert!(native.join(" ").contains("-bufsize 5000k"));
    }

    #[test]
    fn ffmpeg_args_maps_selected_tracks() {
        let dir = Path::new("/mediakraken/hls/guid");
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            TrackSelection {
                audio: Some(1),
                subtitle: Some(2),
            },
            Some("subrip"),
            AudioCapability::default(),
        );
        let joined = args.join(" ");
        // The selected streams are mapped, the best-audio default is not.
        assert!(joined.contains("-map 0:a:1?"));
        assert!(!joined.contains("-map 0:a? "));
        assert!(joined.contains("-map 0:s:2?"));
        assert!(joined.contains("-c:s webvtt"));

        // Audio only: no subtitle map.
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            TrackSelection {
                audio: Some(0),
                subtitle: None,
            },
            None,
            AudioCapability::default(),
        );
        let joined = args.join(" ");
        assert!(joined.contains("-map 0:a:0?"));
        assert!(!joined.contains("0:s:"));
        // No subtitle mapped, no WebVTT codec.
        assert!(!joined.contains("-c:s webvtt"));

        // No selection: the historical defaults.
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            no_tracks(),
            None,
            AudioCapability::default(),
        );
        let joined = args.join(" ");
        assert!(joined.contains("-map 0:a? "));
        assert!(!joined.contains("0:s:"));
    }

    #[test]
    fn ffmpeg_args_follows_audio_capability() {
        let dir = Path::new("/mediakraken/hls/guid");
        // The Roku channel's declaration drives the encoder and downmix.
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            no_tracks(),
            None,
            AudioCapability {
                codec: Some("aac"),
                channels: Some(2),
            },
        );
        let joined = args.join(" ");
        assert!(joined.contains("-c:a aac"));
        assert!(joined.contains("-ac 2"));
        // An unmapped codec name and an out-of-range channel count fall
        // back to the defaults instead of failing the transcode.
        let fallback = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            no_tracks(),
            None,
            AudioCapability {
                codec: Some("dts"),
                channels: Some(99),
            },
        );
        let joined = fallback.join(" ");
        assert!(joined.contains("-c:a aac"));
        assert!(joined.contains("-ac 2"));
    }

    #[test]
    fn ffmpeg_args_burns_unconvertible_subtitle() {
        let dir = Path::new("/mediakraken/hls/guid");
        let tracks = TrackSelection {
            audio: Some(0),
            subtitle: Some(0),
        };
        // Bitmap subtitles cannot be converted to WebVTT: the selection
        // stays in the session label, is not mapped as a stream, and is
        // burned into the video by an `overlay` filtergraph instead — the
        // video and the subtitle canvas are scaled to the rendition height
        // by the same factor, composited into the `[v]` pad (which replaces
        // the source video mapping), with no `-c:s` and no subtitle map.
        for codec in ["dvd_subtitle", "dvb_subtitle", "xsub", "hdmv_pgs_subtitle"] {
            let args = ffmpeg_args(
                "/mediakraken/metadata/mov/a.mkv",
                dir,
                &plan_renditions(Some(2160))[0],
                tracks,
                Some(codec),
                AudioCapability::default(),
            );
            let joined = args.join(" ");
            assert!(joined.contains("-map 0:a:0?"));
            // The subtitle is consumed by the filtergraph, not mapped as a
            // stream (`-map 0:s:N`); the `[0:s:N]` graph reference is fine.
            assert!(!joined.contains("-map 0:s:"));
            assert!(!joined.contains("-c:s webvtt"));
            // The burned video replaces the source video mapping.
            assert!(!joined.contains("-map 0:v:0"));
            assert!(joined.contains("-map [v]"));
            assert!(joined.contains(
                "-filter_complex [0:v]scale=-2:min(1080\\,ih)[v0];[0:s:0]scale=-2:min(1080\\,ih)[v1];[v0][v1]overlay[v]"
            ));
        }
        // A native rendition (no scale) composites without scaling.
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(360))[0],
            tracks,
            Some("dvd_subtitle"),
            AudioCapability::default(),
        );
        assert!(
            args.join(" ")
                .contains("-filter_complex [0:v][0:s:0]overlay[v]")
        );
        // The other subtitle track keeps its index in the filtergraph.
        let tracks = TrackSelection {
            audio: Some(0),
            subtitle: Some(1),
        };
        let args = ffmpeg_args(
            "/mediakraken/metadata/mov/a.mkv",
            dir,
            &plan_renditions(Some(2160))[0],
            tracks,
            Some("dvd_subtitle"),
            AudioCapability::default(),
        );
        assert!(args.join(" ").contains("[0:s:1]"));
        // Text subtitles, unknown codecs and missing codec info (older
        // web app builds) keep the historical behavior: mapped and
        // encoded to WebVTT, no burn filtergraph.
        for codec in [
            None,
            Some("subrip"),
            Some("ass"),
            Some("mov_text"),
            Some("ttml"),
        ] {
            let args = ffmpeg_args(
                "/mediakraken/metadata/mov/a.mkv",
                dir,
                &plan_renditions(Some(2160))[0],
                TrackSelection {
                    audio: Some(0),
                    subtitle: Some(0),
                },
                codec,
                AudioCapability::default(),
            );
            let joined = args.join(" ");
            assert!(joined.contains("-map 0:s:0?"));
            assert!(joined.contains("-c:s webvtt"));
            assert!(!joined.contains("overlay"));
            assert!(!joined.contains("-filter_complex"));
        }
    }

    #[test]
    fn subtitle_unconvertible_codecs() {
        for codec in ["dvd_subtitle", "dvb_subtitle", "xsub", "hdmv_pgs_subtitle"] {
            assert!(subtitle_is_unconvertible(codec), "{codec}");
        }
        for codec in ["webvtt", "subrip", "ass", "ssa", "mov_text", "ttml", "text"] {
            assert!(!subtitle_is_unconvertible(codec), "{codec}");
        }
    }

    #[test]
    fn selection_labels() {
        assert_eq!(
            selection_label(TrackSelection {
                audio: None,
                subtitle: None
            }),
            "default"
        );
        assert_eq!(
            selection_label(TrackSelection {
                audio: Some(1),
                subtitle: None
            }),
            "a1"
        );
        assert_eq!(
            selection_label(TrackSelection {
                audio: None,
                subtitle: Some(2)
            }),
            "s2"
        );
        assert_eq!(
            selection_label(TrackSelection {
                audio: Some(1),
                subtitle: Some(2)
            }),
            "a1s2"
        );
    }

    #[test]
    fn track_index_parsing() {
        let message = json!({
            "Audio Track": 1,
            "Subtitle Track": 0,
            "Negative": -1,
            "NotANumber": "2",
            "TooBig": u64::MAX,
        });
        assert_eq!(track_index_from_message(&message, "Audio Track"), Some(1));
        assert_eq!(
            track_index_from_message(&message, "Subtitle Track"),
            Some(0)
        );
        assert_eq!(track_index_from_message(&message, "Missing"), None);
        assert_eq!(track_index_from_message(&message, "Negative"), None);
        assert_eq!(track_index_from_message(&message, "NotANumber"), None);
        assert_eq!(track_index_from_message(&message, "TooBig"), None);
        assert_eq!(track_index_from_message(&json!({}), "Audio Track"), None);
    }

    #[test]
    fn master_playlist_lists_all_renditions() {
        let body = master_playlist_body(&plan_renditions(Some(2160)), Some((3840, 2160)));
        assert!(body.starts_with("#EXTM3U"));
        assert!(body.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
        assert!(body.contains("RESOLUTION=1920x1080"));
        assert!(body.contains("RESOLUTION=1280x720"));
        assert!(body.contains("1080.m3u8"));
        assert!(body.contains("720.m3u8"));
    }

    #[test]
    fn master_playlist_single_rendition_without_dimensions() {
        let body = master_playlist_body(&plan_renditions(None), None);
        assert!(!body.contains("RESOLUTION"));
        assert!(body.contains("src.m3u8"));
    }
}
