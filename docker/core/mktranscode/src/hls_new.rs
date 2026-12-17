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
//! it: the playlists a player has loaded are only coherent with the
//! on-disk segments while the same ffmpeg children keep writing them, so
//! a mid-playback wipe leaves the player chasing deleted segments. Every
//! start bumps the session's player count and every `HlsStop` lowers it;
//! the ffmpeg children are killed and the segment directory deleted only
//! when the last player goes away, so one client closing cannot cut the
//! stream from the others.
//!
//! All segments live on the shared `mkstack-hls-claim` volume: mktranscode
//! mounts it read-write, the web app mounts it read-only. Segments are a
//! working set, not a store: they are deleted on stop and swept by age when
//! no stop ever arrived (page crash, pod restart).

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
/// (first/best audio stream, no subtitles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TrackSelection {
    pub audio: Option<u32>,
    pub subtitle: Option<u32>,
}

/// The starting client's declared audio capability (additive `HlsStart`
/// message keys the web app validates before publishing). Absent fields
/// keep the defaults — stereo AAC, which Roku and browser MSE decoders
/// play reliably; a declared codec outside the mapped set falls back
/// rather than failing the transcode.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioCapability<'a> {
    /// Codec name the client can decode.
    pub codec: Option<&'a str>,
    /// Maximum channel count the client can decode.
    pub channels: Option<u32>,
}

/// The selection's directory name under `HLS_ROOT/<guid>/` (and the URL
/// path segment the web app uses for the same tree): `default`, `a<n>`,
/// `s<n>`, or `a<n>s<m>`.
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

/// Subtitle codecs ffmpeg can burn into the video stream via `overlay`.
const UNCONVERTIBLE_SUBTITLE_CODECS: [&str; 4] =
    ["dvd_subtitle", "dvb_subtitle", "xsub", "hdmv_pgs_subtitle"];

/// True when a subtitle stream with this codec should be burned into the video.
fn subtitle_is_unconvertible(codec: &str) -> bool {
    UNCONVERTIBLE_SUBTITLE_CODECS.contains(&codec)
}

const HLS_SEGMENT_SECONDS: i32 = 4;
const KEYFRAME_INTERVAL_FRAMES: i32 = 60;
const KEYFRAME_MIN_INTERVAL_FRAMES: i32 = 60;
/// Maximum time to wait for initial variant segment(s) before returning.
const INITIAL_SEGMENT_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const INITIAL_SEGMENT_POLL_INTERVAL: Duration = Duration::from_millis(150);
/// Session directories not written to for this long are deleted.
const HLS_SWEEP_AGE: Duration = Duration::from_hours(24);
/// Minimum time between directory sweeps.
const HLS_SWEEP_INTERVAL: Duration = Duration::from_secs(300);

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
    media_path: String,
    players: u32,
    children: Vec<Child>,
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
    let burn_subtitle =
        tracks.subtitle.is_some() && sub_codec.is_some_and(subtitle_is_unconvertible);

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

    if burn_subtitle {
        args.push("-map".to_string());
        args.push("[v]".to_string());
    } else {
        args.push("-map".to_string());
        args.push("0:v:0".to_string());
    }

    // Require explicit audio stream-class index if given; default to first
    // audio stream if present when `None`.
    args.push("-map".to_string());
    args.push(match tracks.audio {
        Some(index) => format!("0:a:{index}"),
        None => "0:a:0?".to_string(),
    });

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
        "-g".to_string(),
        KEYFRAME_INTERVAL_FRAMES.to_string(),
        "-keyint_min".to_string(),
        KEYFRAME_MIN_INTERVAL_FRAMES.to_string(),
        "-sc_threshold".to_string(),
        "0".to_string(),
    ]);

    let label = rendition.label();
    let video_kbps = (rendition.bandwidth - 128_000) / 1000;
    args.extend([
        "-b:v".to_string(),
        format!("{video_kbps}k"),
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
        "-ac".to_string(),
        audio
            .channels
            .filter(|channels| (1..=8).contains(channels))
            .unwrap_or(2)
            .to_string(),
        "-f".to_string(),
        "hls".to_string(),
        "-hls_time".to_string(),
        HLS_SEGMENT_SECONDS.to_string(),
        "-hls_list_size".to_string(),
        "0".to_string(),
        "-hls_flags".to_string(),
        "independent_segments".to_string(),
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
            let out_width = out_width & !1;
            inf.push_str(&format!(",RESOLUTION={out_width}x{out_height}"));
        }
        inf.push('\n');
        inf.push_str(&format!("{}.m3u8\n", rendition.label()));
        body.push_str(&inf);
    }
    body
}

/// Returns true once the primary variant playlist exists and contains at
/// least one `.ts` segment entry.
async fn variant_has_segment(dir: &Path, label: &str) -> bool {
    let variant_path = dir.join(format!("{label}.m3u8"));
    let Ok(content) = tokio::fs::read_to_string(&variant_path).await else {
        return false;
    };
    content.lines().any(|line| line.trim().ends_with(".ts"))
}

async fn directory_age(dir: &Path) -> Option<Duration> {
    let modified = tokio::fs::metadata(dir).await.ok()?.modified().ok()?;
    let now = std::time::SystemTime::now();
    now.duration_since(modified).ok()
}

impl HlsManager {
    pub fn new() -> Self {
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
            let _ = child.start_kill();
        }
    }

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

        if let Some(session) = self.sessions.get_mut(&key)
            && !session.children.is_empty()
            && tokio::fs::metadata(&master_path).await.is_ok()
        {
            session.players += 1;
            eprintln!(
                "mktranscode: hls session reused for {guid} {} (player {}) (input {media_path})",
                selection_label(tracks),
                session.players
            );
            return Ok(master_path.to_string_lossy().into_owned());
        }

        let has_live_session = self
            .sessions
            .get(&key)
            .is_some_and(|s| !s.children.is_empty());
        if !has_live_session {
            self.remove_session(&key).await;
        }

        if let Err(error) = tokio::fs::create_dir_all(&dir).await {
            return Err(format!("create session directory: {error}"));
        }

        let source = match source_dimensions {
            Some(source) => Some(source),
            None => probe_source_dimensions(media_path).await,
        };
        let renditions = plan_renditions(source.map(|(_, height)| height));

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
        };
        for rendition in &renditions {
            let args = ffmpeg_args(media_path, &dir, rendition, tracks, sub_codec, audio);
            let child = Command::new("ffmpeg")
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|error| {
                    for spawned in session.children.iter_mut() {
                        let _ = spawned.start_kill();
                    }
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

        // Wait until at least one variant playlist has a segment or all
        // children exit early, so Roku does not fetch an empty playlist.
        let primary_label = renditions.first().map(|r| r.label()).unwrap_or_else(|| "src".to_string());
        let deadline = Instant::now() + INITIAL_SEGMENT_WAIT_TIMEOUT;
        loop {
            if variant_has_segment(&dir, &primary_label).await {
                break;
            }
            session.children.retain_mut(|child| match child.try_wait() {
                Ok(Some(status)) => {
                    eprintln!(
                        "mktranscode: hls ffmpeg for {guid} {} exited early with {status} \
                         (input {media_path})",
                        selection_label(tracks)
                    );
                    false
                }
                Ok(None) => true,
                Err(_) => true,
            });
            if session.children.is_empty() {
                Self::kill_session(&mut session);
                let _ = tokio::fs::remove_dir_all(&dir).await;
                return Err(format!("ffmpeg exited before producing segments for {guid}"));
            }
            if Instant::now() >= deadline {
                eprintln!(
                    "mktranscode: hls timed out waiting for initial segment of {guid} ({media_path})"
                );
                break;
            }
            tokio::time::sleep(INITIAL_SEGMENT_POLL_INTERVAL).await;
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
        Ok(master_path.to_string_lossy().into_owned())
    }

    pub async fn stop(&mut self, guid: &Uuid, tracks: TrackSelection) -> bool {
        let key = (*guid, tracks);
        let Some(session) = self.sessions.get_mut(&key) else {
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
        let Some(mut session) = self.sessions.remove(&key) else {
            return false;
        };
        Self::kill_session(&mut session);
        let dir = session_dir(guid, tracks);
        if let Err(error) = tokio::fs::remove_dir_all(&dir).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("mktranscode: hls cleanup failed for {guid} ({error})");
        }
        true
    }

    pub async fn reap(&mut self) {
        let mut dead_keys = Vec::new();
        for ((guid, tracks), session) in self.sessions.iter_mut() {
            session.children.retain_mut(|child| match child.try_wait() {
                Ok(Some(status)) => {
                    eprintln!(
                        "mktranscode: hls ffmpeg for {guid} {} exited with {status} \
                         (input {})",
                        selection_label(*tracks),
                        session.media_path
                    );
                    false
                }
                Ok(None) => true,
                Err(error) => {
                    eprintln!("mktranscode: hls wait failed for {guid} ({error})");
                    true
                }
            });
            if session.children.is_empty() {
                dead_keys.push((*guid, *tracks));
            }
        }
        for key in dead_keys {
            self.remove_session(&key).await;
        }
        self.sweep_expired().await;
    }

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