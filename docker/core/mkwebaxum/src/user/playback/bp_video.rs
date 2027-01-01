use crate::AppState;
use crate::mk_lib_database;
use crate::user_playback::hls_token;
use askama::Template;
use axum::{
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::{Html, IntoResponse, Json, Response},
};
use axum_session_auth::*;
use axum_session_sqlx::SessionPgPool;
use chrono::Utc;
use futures::Stream;
use serde::Deserialize;
use serde_json::json;
use sqlx::postgres::PgPool;
use std::collections::HashMap;
use std::io::SeekFrom;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncSeekExt, ReadBuf};

/// Media files are streamed to the browser in 1 MiB chunks.
const STREAM_CHUNK_SIZE: usize = 1024 * 1024;
/// ffprobe `format.format_name` values (the demuxer names) of the
/// containers the browser can demux natively. The Matroska family needs
/// the WebM-restricted codec check below: ffprobe reports the same
/// `format_name` for WebM and MKV, so the codecs separate them.
const MP4_FAMILY_FORMAT_NAME: &str = "mov,mp4,m4a,3gp,3g2,mj2";
const MATROSKA_FORMAT_NAME: &str = "matroska,webm";
const OGG_FORMAT_NAME: &str = "Ogg";
/// WebM-restricted codecs: the subset the browser decodes in Matroska.
const WEBM_VIDEO_CODECS: [&str; 3] = ["vp8", "vp9", "av1"];
const WEBM_AUDIO_CODECS: [&str; 2] = ["opus", "vorbis"];
/// Root of the shared HLS working volume (see k8s chart): mktranscode
/// writes segments here, the web app serves them read-only.
const HLS_ROOT: &str = "/mediakraken/hls";
/// Segment/playlist names are restricted to this length.
const HLS_SEGMENT_NAME_MAX_LEN: usize = 128;

#[derive(Template)]
#[template(path = "bss_error/bss_error_401.html")]
struct TemplateError401Context {
    signed_in: bool,
}

#[derive(Template)]
#[template(path = "bss_user/playback/bss_user_playback_video.html")]
struct UserPlaybackVideoTemplate {
    page_title: Option<String>,
    media_name: Option<String>,
    /// `mm_media_guid` of the file to play; `None` on the parameter-less
    /// shell.
    media_guid: Option<String>,
    /// `direct` = native `<video>` stream, `hls` = mktranscode ABR ladder.
    playback_mode: Option<String>,
    media_source: Option<String>,
    media_mime: Option<String>,
    /// Query string with the validated track selection for the transcode
    /// start request (`&audio=<n>&sub=<n>`), empty when none is set.
    /// Direct mode ignores it: the browser player has no track API for a
    /// single-file source.
    track_query: String,
    is_admin: bool,
}

#[derive(Debug, Deserialize)]
pub struct PlaybackVideoQuery {
    /// media guid (`mm_media_guid`) of the file to play in the browser
    media: Option<uuid::Uuid>,
    /// 0-based index of the audio stream to play, from the scanner's
    /// ffprobe document; ignored when absent or out of range.
    audio: Option<i32>,
    /// 0-based index of the subtitle stream to play, from the scanner's
    /// ffprobe document; ignored when absent or out of range.
    sub: Option<i32>,
    /// Audio codec the starting player can decode (the Roku channel sends
    /// "aac"); allow-listed by `hls/start`, absent = the transcode's
    /// default. Ignored by the browser endpoints.
    acodec: Option<String>,
    /// Maximum audio channel count the starting player can decode (the
    /// Roku channel sends 2 — stereo); clamped by `hls/start`, absent =
    /// the transcode's default. Ignored by the browser endpoints.
    achannels: Option<i32>,
    /// The starting player's device model number (the Roku channel sends
    /// `roDeviceInfo.GetModel()`, e.g. "4630X"); `hls/start` maps known
    /// models to their audio capability, overriding `achannels`. Absent =
    /// no mapping (the browser sends nothing).
    model: Option<String>,
}

/// Audio channel count a known device model can decode, overriding the
/// baseline `achannels` a client declares. The Roku channel declares
/// stereo for every device (the floor all models share); models that can
/// decode a 5.1 downmix are listed here — the model number is the same key
/// the hardware scanner records in `mm_hardware_device` (ECP
/// `/query/device-info` / `roDeviceInfo.GetModel()`). Extend as hardware
/// is confirmed on real devices.
fn model_audio_channels(model: &str) -> Option<u32> {
    match model {
        // Roku Premiere+ (4630X): 5.1-capable.
        "4630X" => Some(6),
        _ => None,
    }
}

/// Query string of one HLS playlist/segment fetch. The optional `token` is
/// the short-lived signed token `user_playback_hls_start` hands a
/// cookie-less client (Roku); when present and valid it authorizes the
/// request in place of the session cookie.
#[derive(Debug, Deserialize)]
pub struct HlsSegmentQuery {
    token: Option<String>,
}

pub async fn user_playback_video(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<PlaybackVideoQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        let template = TemplateError401Context {
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        return (StatusCode::UNAUTHORIZED, Html(reply_html).into_response());
    }

    let (media_name, media_guid, playback_mode, media_source, media_mime, track_query) =
        match query.media {
            Some(media_guid) => {
                // The share header (smb:// / nfs://) is reconstructed from the
                // share row so the playback mode matches the path the
                // transcoder will actually open.
                let (media_path, probe) = match resolve_media_path(&state, media_guid).await {
                    Ok(value) => value,
                    Err((status, body)) => return (status, body.into_response()),
                };
                let file_name = media_path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&media_path)
                    .to_string();
                // The track selection is validated against the probe so a
                // stale or hand-edited link degrades to "no selection"
                // instead of naming a stream that does not exist.
                let (audio_count, subtitle_count) = probe_stream_counts(probe.as_ref());
                let audio_track = validate_track_index(query.audio, audio_count);
                let subtitle_track = validate_track_index(query.sub, subtitle_count);
                (
                    Some(file_name),
                    Some(media_guid.to_string()),
                    Some(playback_mode_for_media(&media_path, probe.as_ref())),
                    Some(media_source_for_media(
                        &media_path,
                        probe.as_ref(),
                        media_guid,
                        &hls_selection_label(audio_track, subtitle_track),
                    )),
                    direct_mime_for_probe(probe.as_ref()).map(str::to_string),
                    track_query_for_selection(audio_track, subtitle_track),
                )
            }
            // the parameter-less form keeps working: plain player shell
            None => (None, None, None, None, None, String::new()),
        };

    let template = UserPlaybackVideoTemplate {
        is_admin: current_user.is_authenticated()
            && current_user.permissions.contains("Admin::View"),
        page_title: Some("MediaKraken Video Playback".to_string()),
        media_name,
        media_guid,
        playback_mode,
        media_source,
        media_mime,
        track_query,
    };
    let reply_html = template.render().unwrap();
    (StatusCode::OK, Html(reply_html).into_response())
}

/// `direct` when the browser can decode the probed container natively,
/// `hls` when it must be transcoded into an ABR ladder first. The probed
/// format is authoritative — the file extension is never consulted, so a
/// mislabelled file (e.g. Matroska in an `.mp4` name) takes the transcode
/// path. Network-share paths (`smb://` / `nfs://`) are not local files the
/// web app can open, so they always transcode — ffmpeg reaches them
/// directly, the same way the ffprobe pass does.
fn playback_mode_for_media(media_path: &str, probe: Option<&serde_json::Value>) -> String {
    if media_path.starts_with("smb://") || media_path.starts_with("nfs://") {
        return "hls".to_string();
    }
    if direct_mime_for_probe(probe).is_some() {
        "direct".to_string()
    } else {
        "hls".to_string()
    }
}

/// The player source URL for a media file, by playback mode. `selection`
/// is the validated track selection's directory label; it only matters in
/// HLS mode, where the segment route serves one transcode per selection.
fn media_source_for_media(
    media_path: &str,
    probe: Option<&serde_json::Value>,
    media_guid: uuid::Uuid,
    selection: &str,
) -> String {
    if playback_mode_for_media(media_path, probe) == "hls" {
        format!("/user/playback/hls/{media_guid}/{selection}/master.m3u8")
    } else {
        format!("/user/playback/stream/{media_guid}")
    }
}

/// The content type the browser can demux natively for the probed
/// container, or `None` when the file must take the mktranscode HLS path.
/// This is the single direct-vs-HLS decision: the mode is `direct` exactly
/// when this returns `Some`, so the `<source type>` and the stream
/// `content-type` can never name a container the browser rejects.
///
/// ffprobe's `format.format_name` is the demuxer name; the Matroska family
/// is only directly playable when its streams use the WebM-restricted
/// codecs, because ffprobe cannot tell WebM from MKV by name. No probe
/// (or no `format_name` / `streams`) means the container is unknown, so
/// the safe answer is `None` (transcode).
fn direct_mime_for_probe(probe: Option<&serde_json::Value>) -> Option<&'static str> {
    let probe = probe?;
    let format_name = probe.get("format")?.get("format_name")?.as_str()?;
    if format_name.eq_ignore_ascii_case(MP4_FAMILY_FORMAT_NAME) {
        return Some("video/mp4");
    }
    if format_name.eq_ignore_ascii_case(MATROSKA_FORMAT_NAME) {
        return is_webm_subset(probe.get("streams")?).then_some("video/webm");
    }
    if format_name.eq_ignore_ascii_case(OGG_FORMAT_NAME) {
        return Some("video/ogg");
    }
    None
}

/// True when there is at least one video stream and every video/audio
/// stream uses a WebM-restricted codec — the subset the browser decodes
/// in Matroska. Subtitle/data streams are ignored.
fn is_webm_subset(streams: &serde_json::Value) -> bool {
    let Some(streams) = streams.as_array() else {
        return false;
    };
    let mut has_video = false;
    for stream in streams {
        let codec_name = stream
            .get("codec_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        match stream.get("codec_type").and_then(serde_json::Value::as_str) {
            Some("video") => {
                has_video = true;
                if !WEBM_VIDEO_CODECS
                    .iter()
                    .any(|codec| codec_name.eq_ignore_ascii_case(codec))
                {
                    return false;
                }
            }
            Some("audio")
                if !WEBM_AUDIO_CODECS
                    .iter()
                    .any(|codec| codec_name.eq_ignore_ascii_case(codec)) =>
            {
                return false;
            }
            _ => {}
        }
    }
    has_video
}

/// Only the playlist/segment names the transcode pod generates are served:
/// `master.m3u8`, `<height>.m3u8` and `<height>_seg_%05d.ts`.
fn valid_hls_segment_name(name: &str) -> bool {
    (1..=HLS_SEGMENT_NAME_MAX_LEN).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && (name.ends_with(".m3u8") || name.ends_with(".ts"))
}

/// The directory name the transcode pod writes each selection's segments
/// under `HLS_ROOT/<guid>/` and that the segment route carries as a path
/// segment: `default`, `a<n>`, `s<n>`, or `a<n>s<m>`. The web app is the
/// single source of this format for the URL; mktranscode keeps its own
/// copy of it (`hls::selection_label`) and the two must stay in sync.
/// pub(crate) so the cast handler can name the same session directory the
/// HlsStart flow creates (the label must match mktranscode's
/// `selection_label` for identical inputs).
pub(crate) fn hls_selection_label(audio: Option<i32>, sub: Option<i32>) -> String {
    match (audio, sub) {
        (None, None) => "default".to_string(),
        (Some(audio), None) => format!("a{audio}"),
        (None, Some(sub)) => format!("s{sub}"),
        (Some(audio), Some(sub)) => format!("a{audio}s{sub}"),
    }
}

/// Only the selection labels `hls_selection_label` can produce are served:
/// `default`, `a<n>`, `s<n>`, or `a<n>s<m>`.
fn valid_hls_selection(selection: &str) -> bool {
    if selection == "default" {
        return true;
    }
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit());
    let single = |part: &str| {
        let Some((letter, index)) = part.split_at_checked(1) else {
            return false;
        };
        (letter == "a" || letter == "s") && digits(index)
    };
    if single(selection) {
        return true;
    }
    // `a<n>s<m>`: split at the first `s`; the index before it must be
    // non-empty, which `s_pos >= 2` enforces.
    let Some(s_pos) = selection.find('s') else {
        return false;
    };
    s_pos >= 2 && single(&selection[..s_pos]) && single(&selection[s_pos..])
}

/// Appends `?token=<token>` (or `&token=<token>` when the URI already
/// carries a query string) to one playlist URI. The token is hex plus a
/// single `.`, all URL-safe characters, so no escaping is needed.
fn append_token_to_uri(uri: &str, token: &str) -> String {
    let separator = if uri.contains('?') { '&' } else { '?' };
    format!("{uri}{separator}token={token}")
}

/// Rewrites a `URI="..."` attribute (as used by `#EXT-X-KEY` and similar
/// tags) in place, or `None` when the line carries no such attribute.
fn rewrite_uri_attribute(line: &str, token: &str) -> Option<String> {
    let attribute = "URI=\"";
    let start = line.find(attribute)? + attribute.len();
    let remainder = &line[start..];
    let end = remainder.find('"')?;
    let uri = &remainder[..end];
    Some(format!(
        "{}{}{}",
        &line[..start],
        append_token_to_uri(uri, token),
        &remainder[end..]
    ))
}

/// True when `text` looks like a fully written HLS playlist: the `#EXTM3U`
/// header plus a trailing newline after the last line. A read that caught
/// ffmpeg mid-rewrite (it truncates and rewrites the whole file on every
/// segment close — see `read_complete_playlist`) fails one of the two.
fn playlist_looks_complete(text: &str) -> bool {
    text.starts_with("#EXTM3U") && text.ends_with('\n')
}

/// One cached playlist: the text plus the session it was read from. The
/// session is identified by the mtime of that session's `master.m3u8`
/// (written once per session by the transcode pod). A cached variant
/// playlist may only stand in for a mid-rewrite live read while the
/// marker still matches: a path is reused by every later session of the
/// same title, and an entry cached from an *earlier* session lists
/// segments the new session has not written yet — a player that
/// prefetches them gets a 404 and fails the level.
#[derive(Clone)]
struct CachedPlaylist {
    session_marker: Option<std::time::SystemTime>,
    text: String,
}

/// Last known-good content of every playlist path this pod has read
/// completely, so a read that caught ffmpeg mid-rewrite can serve a valid
/// (slightly stale) playlist instead of an empty or truncated one. A Roku
/// player handed a broken playlist fails the level with "no valid
/// bitrates" instead of retrying the way hls.js does — and a single-variant
/// stream (sources at or below 720p) has no other level to fall back to.
/// The cache is per pod (the webapp runs several replicas; each builds its
/// own) and keyed by file path, never by request.
static LAST_GOOD_PLAYLISTS: OnceLock<Mutex<HashMap<String, CachedPlaylist>>> = OnceLock::new();

/// Playlist paths are one per live session (master + variants), so the cap
/// is far beyond any real concurrency; exceeding it drops the whole cache
/// rather than tracking access order.
const LAST_GOOD_PLAYLISTS_MAX: usize = 256;

fn last_good_playlists() -> &'static Mutex<HashMap<String, CachedPlaylist>> {
    LAST_GOOD_PLAYLISTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Insertion rule for the cache, split out so it is testable without the
/// shared static: evict everything once the cap is reached.
fn playlist_cache_insert(
    cache: &mut HashMap<String, CachedPlaylist>,
    path: &str,
    session_marker: Option<std::time::SystemTime>,
    text: &str,
) {
    if cache.len() >= LAST_GOOD_PLAYLISTS_MAX {
        cache.clear();
    }
    cache.insert(
        path.to_string(),
        CachedPlaylist {
            session_marker,
            text: text.to_string(),
        },
    );
}

fn playlist_cache_store(path: &str, session_marker: Option<std::time::SystemTime>, text: &str) {
    // A poisoned guard still holds usable data: recover rather than fail.
    let mut cache = last_good_playlists()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    playlist_cache_insert(&mut cache, path, session_marker, text);
}

/// The cached text for `path`, but only while the session marker matches:
/// an entry from a different (earlier) session of the same path is stale
/// and never served.
fn playlist_cache_lookup(
    path: &str,
    session_marker: Option<&std::time::SystemTime>,
) -> Option<String> {
    let cache = last_good_playlists()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache
        .get(path)
        .filter(|entry| entry.session_marker.as_ref() == session_marker)
        .map(|entry| entry.text.clone())
}

/// The session marker for a playlist path: the mtime of that session's
/// `master.m3u8`, which lives in the same directory and is written once
/// per session. `None` when it cannot be read — such an entry is then
/// only servable while the caller's marker is also `None`.
async fn playlist_session_marker(playlist_path: &str) -> Option<std::time::SystemTime> {
    let master = std::path::Path::new(playlist_path)
        .parent()?
        .join("master.m3u8");
    tokio::fs::metadata(&master).await.ok()?.modified().ok()
}

/// Live-read retry budget. ffmpeg rewrites the whole playlist on every
/// segment close — truncate, then write — and on the shared volume a
/// rewrite can keep a reader inside the window far longer than a local
/// filesystem would; ~2 s of retries covers every realistic window (a
/// file still incomplete after that belongs to an encoder that died
/// mid-write).
const PLAYLIST_READ_ATTEMPTS: usize = 20;
const PLAYLIST_READ_RETRY: std::time::Duration = std::time::Duration::from_millis(100);

/// Segment wait budget. A segment can be "not there yet" while the
/// session is perfectly healthy: the transcode pod is still writing it,
/// or the shared RWX volume has not made the write visible to this
/// replica yet. hls.js retries failed fetches on its own; the Roku
/// player gives up after a few tries and surfaces "no valid bitrate",
/// so the segment route holds the request open briefly instead of
/// answering 404 right away. ~10 s covers visibility lag and encoder
/// jitter; a session further behind than that starves the player's
/// buffer on its own, and the client recovers by restarting playback.
const SEGMENT_WAIT_ATTEMPTS: usize = 20;
const SEGMENT_WAIT_RETRY: std::time::Duration = std::time::Duration::from_millis(500);

/// Reads an HLS playlist the transcode pod may still be writing. ffmpeg
/// rewrites the whole playlist on every segment close — truncate, then
/// write — so a reader can land inside that window and see an empty or
/// half-written file; with a fast transcode the rewrites come every second
/// or two, and the player's reloads are correlated with segment closes
/// (it reloads right when it needs the next segment). A Roku player handed
/// such a playlist fails its only level with "no valid bitrates" instead
/// of retrying the way hls.js does.
///
/// Order of defense: retry the live read for up to ~2 s (most rewrite
/// windows are shorter); on exhaustion serve the last complete playlist
/// this pod saw **from the same session** — stale by at most a segment or
/// two, which the player recovers from on its next reload — instead of a
/// broken file; with no same-session cache (the very first read of a
/// session), report not-found rather than serving an empty or truncated
/// body with a 200, which the Roku player fails the level on outright.
/// A read error (the variant playlist not written yet) propagates as
/// before.
async fn read_complete_playlist(path: &str) -> std::io::Result<String> {
    let mut last_error: Option<std::io::Error> = None;
    for attempt in 0..PLAYLIST_READ_ATTEMPTS {
        match tokio::fs::read(path).await {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if playlist_looks_complete(&text) {
                    let marker = playlist_session_marker(path).await;
                    playlist_cache_store(path, marker, &text);
                    return Ok(text);
                }
                tracing::debug!(
                    path,
                    attempt,
                    "HLS playlist read caught mid-rewrite; retrying"
                );
            }
            Err(error) => {
                // The shared volume can fail a read transiently: the
                // encoder's temp-file rename leaves this replica's NFS
                // client a stale handle for one operation (ESTALE), and a
                // busy volume answers EIO. The player reloads the playlist
                // right at segment closes, so it lands inside that window
                // far more often than a random fetch does — retrying like
                // the mid-rewrite case below is what keeps the bare 404
                // (which aborts the whole play on the Roku player) out of
                // the failure path. Only a file that never appears, or
                // keeps failing for the whole budget, exhausts the retries.
                tracing::debug!(
                    path,
                    attempt,
                    error = %error,
                    "HLS playlist read failed; retrying"
                );
                last_error = Some(error);
            }
        }
        if attempt + 1 < PLAYLIST_READ_ATTEMPTS {
            tokio::time::sleep(PLAYLIST_READ_RETRY).await;
        }
    }
    let marker = playlist_session_marker(path).await;
    if let Some(cached) = playlist_cache_lookup(path, marker.as_ref()) {
        tracing::warn!(
            path,
            "serving cached HLS playlist; the live file was still incomplete after retries"
        );
        return Ok(cached);
    }
    tracing::warn!(
        path,
        "HLS playlist unreadable after retries with no same-session cache; reporting not found"
    );
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "playlist mid-rewrite with no same-session cache",
        )
    }))
}

/// Opens a transcode segment for streaming. "Not visible yet" — the file
/// missing, or present but still empty (the muxer created it and has not
/// flushed) — is reported as `NotFound` so the caller's wait loop can
/// retry. Once the segment exists with a non-zero length its size is
/// final (the muxer closes it before listing it in the playlist, and
/// `temp_file` on the transcode side makes that close an atomic
/// rename), so the length read here is the length served.
async fn open_hls_segment(path: &str) -> std::io::Result<(u64, MediaFileStream)> {
    let metadata = tokio::fs::metadata(path).await?;
    if metadata.len() == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "segment exists but is empty",
        ));
    }
    let stream = MediaFileStream::open(path, 0, metadata.len()).await?;
    Ok((metadata.len(), stream))
}

/// Rewrites every URI in an HLS playlist so a token-authed client can fetch
/// the nested playlists and segments without a session cookie: bare URI
/// lines (the rendition/segment paths mktranscode writes) and any
/// `URI="..."` attribute each get the token appended. Tag and comment lines
/// without a URI pass through unchanged.
fn rewrite_playlist_uris(playlist: &str, token: &str) -> String {
    let mut output = String::with_capacity(playlist.len());
    for (index, line) in playlist.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        if let Some(rewritten) = rewrite_uri_attribute(line, token) {
            output.push_str(&rewritten);
            continue;
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            output.push_str(&append_token_to_uri(trimmed, token));
            continue;
        }
        output.push_str(line);
    }
    output
}

/// Resolves the stored path and the scanner's ffprobe document for
/// `media_guid`, or a ready-made error response. `mm_media_path` is stored
/// relative to the share root; the connection header (`smb://` / `nfs://`)
/// is rebuilt from the share row so the returned path is the exact string
/// the transcoder hands to ffmpeg. The ffprobe document
/// (`mm_media_ffprobe_json`) carries the probed container the playback
/// routing decides on and the source dimensions the transcode pod plans
/// from, so neither has to probe the source over the share again.
///
/// pub(crate) so the cast handler publishes the same fully-resolved
/// (share-headered) path the browser playback flow publishes.
pub(crate) async fn resolve_media_path(
    state: &AppState,
    media_guid: uuid::Uuid,
) -> Result<(String, Option<serde_json::Value>), (StatusCode, Json<serde_json::Value>)> {
    let row: (String, Option<serde_json::Value>, uuid::Uuid) =
        match mk_lib_database::database_media::mk_lib_database_media::
            mk_lib_database_media_path_probe_share_by_guid(&state.sqlx_pool_ro, media_guid)
                .await
        {
            Ok(row) => row,
            Err(sqlx::Error::RowNotFound) => {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "Media not found"})),
                ));
            }
            Err(error) => {
                tracing::error!(%error, media_guid = ?media_guid, "playback media path query failed");
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": "Internal server error"})),
                ));
            }
        };
    let media_path = match resolve_share_media_path(state, &row.0, row.2).await {
        Ok(path) => path,
        Err(response) => return Err(response),
    };
    Ok((media_path, row.1))
}

/// Rebuilds the connection header the scanner's `mk_media_path_prefix`
/// attaches to its messages: `mm_media_path` is stored relative to the
/// share root, and the header comes from the share row — the protocol
/// from `mm_network_share_version`, the host from `mm_network_share_ip`.
/// Paths that already carry a header pass through unchanged.
async fn resolve_share_media_path(
    state: &AppState,
    media_path: &str,
    share_guid: uuid::Uuid,
) -> Result<String, (StatusCode, Json<serde_json::Value>)> {
    if media_path.starts_with("smb://") || media_path.starts_with("nfs://") {
        return Ok(media_path.to_string());
    }
    let share =
        match mk_lib_database::mk_lib_database_network_share::mk_lib_database_network_share_detail(
            &state.sqlx_pool_ro,
            share_guid,
        )
        .await
        {
            Ok(share) => share,
            Err(sqlx::Error::RowNotFound) => {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "Media share not found"})),
                ));
            }
            Err(_) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": "Internal server error"})),
                ));
            }
        };
    match share_media_path(
        share.mm_network_share_version,
        share.mm_network_share_ip,
        &share.mm_network_share_path,
        media_path,
    ) {
        Ok(path) => Ok(path),
        Err(error) => {
            eprintln!(
                "mkwebaxum: media share header resolution failed for share {share_guid} \
                 (path {media_path}): {error}"
            );
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "Unsupported media share path"})),
            ))
        }
    }
}

/// The full media path from the share row's protocol and host.
///
/// `mm_network_share_version` is authoritative (protocol table in
/// `mk_lib_network_share`): 0-2 is SMB, where the share path is a UNC
/// name and only the share segment is used (host comes from
/// `mm_network_share_ip`); 5-9 is NFS, where the share path is
/// server-relative. Any other value is rejected rather than guessed.
fn share_media_path(
    share_version: i16,
    share_ip: std::net::IpAddr,
    share_path: &str,
    media_path: &str,
) -> Result<String, String> {
    let header = match share_version {
        0..=2 => {
            let share_name =
                mk_lib_database::mk_lib_database_network_share::parse_share_name(share_path)
                    .ok_or_else(|| format!("share path '{share_path}' is not a valid UNC path"))?;
            format!("smb://{share_ip}/{share_name}")
        }
        5..=9 => {
            let share_root = share_path.trim_start_matches('/');
            format!("nfs://{share_ip}/{share_root}")
        }
        version => return Err(format!("unsupported share protocol version {version}")),
    };
    Ok(format!("{header}{media_path}"))
}

/// First video stream dimensions from a scanner ffprobe document.
fn source_dimensions_from_probe(probe: Option<&serde_json::Value>) -> Option<(u32, u32)> {
    let streams = probe?.get("streams")?.as_array()?;
    for stream in streams {
        if stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
            && let Some(width) = stream.get("width").and_then(serde_json::Value::as_u64)
            && let Some(height) = stream.get("height").and_then(serde_json::Value::as_u64)
        {
            return match (width.try_into(), height.try_into()) {
                (Ok(width), Ok(height)) => Some((width, height)),
                _ => None,
            };
        }
    }
    None
}

/// The audio/subtitle stream counts of a scanner ffprobe document, both
/// zero when the document is missing or malformed.
fn probe_stream_counts(probe: Option<&serde_json::Value>) -> (usize, usize) {
    let Some(streams) = probe
        .and_then(|probe| probe.get("streams"))
        .and_then(serde_json::Value::as_array)
    else {
        return (0, 0);
    };
    let mut audio = 0;
    let mut subtitle = 0;
    for stream in streams {
        match stream.get("codec_type").and_then(serde_json::Value::as_str) {
            Some("audio") => audio += 1,
            Some("subtitle") => subtitle += 1,
            _ => {}
        }
    }
    (audio, subtitle)
}

/// The `codec_name` of the Nth subtitle stream (probe order, the same
/// numbering `-map 0:s:N` uses), `None` when the probe has no such stream
/// or the stream carries no codec name.
fn subtitle_codec_from_probe(probe: Option<&serde_json::Value>, index: i32) -> Option<String> {
    let streams = probe?
        .get("streams")
        .and_then(serde_json::Value::as_array)?;
    let mut seen = 0;
    for stream in streams {
        if stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("subtitle") {
            if seen == index {
                return stream
                    .get("codec_name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
            }
            seen += 1;
        }
    }
    None
}

/// The requested track index, or `None` when absent, negative, or beyond
/// the number of that kind of stream the probe declares — a stale or
/// hand-edited link then degrades to "no selection".
fn validate_track_index(index: Option<i32>, stream_count: usize) -> Option<i32> {
    let index = index?;
    if index < 0 || index >= i32::try_from(stream_count).unwrap_or(i32::MAX) {
        return None;
    }
    Some(index)
}

/// The query fragment for a validated track selection, one
/// `&audio=<n>` / `&sub=<n>` per selection that is set, empty when
/// neither is. Values are validated `i32`s, so nothing needs escaping.
fn track_query_for_selection(audio: Option<i32>, sub: Option<i32>) -> String {
    let mut query = String::new();
    if let Some(audio) = audio {
        query.push_str(&format!("&audio={audio}"));
    }
    if let Some(sub) = sub {
        query.push_str(&format!("&sub={sub}"));
    }
    query
}

/// Publishes an `FFMPEG/HlsStart` message to the mktranscode queue, asking
/// the running consumer to begin (or restart) the HLS transcode session.
pub async fn user_playback_hls_start(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<PlaybackVideoQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Not authorized"})),
        )
            .into_response();
    }
    let Some(media_guid) = query.media else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing media guid"})),
        )
            .into_response();
    };
    let (media_path, probe) = match resolve_media_path(&state, media_guid).await {
        Ok(value) => value,
        Err(response) => return response.into_response(),
    };
    // The source dimensions come from the scanner's ffprobe pass, so the
    // transcode pod plans the ladder without probing the share itself.
    let source_dimensions = source_dimensions_from_probe(probe.as_ref());
    // The track selection is validated against the probe so a stale or
    // hand-edited link degrades to "no selection" instead of naming a
    // stream that does not exist.
    let (audio_count, subtitle_count) = probe_stream_counts(probe.as_ref());
    let audio_track = validate_track_index(query.audio, audio_count);
    let subtitle_track = validate_track_index(query.sub, subtitle_count);
    // Client-declared audio capability (the Roku channel; the browser
    // sends nothing): allow-listed codec and sane channel count. Anything
    // else falls back to the transcode's defaults (stereo AAC), which
    // every current player handles.
    let audio_codec = match query.acodec.as_deref() {
        Some("aac") => Some("aac"),
        _ => None,
    };
    // A known device model overrides the declared channel count: the
    // channel declares the stereo baseline every Roku can do; the model
    // number names the actual hardware, and 5.1-capable models get the
    // 5.1 downmix target. Unknown/absent models keep the declared value.
    let audio_channels = query
        .model
        .as_deref()
        .and_then(model_audio_channels)
        .or_else(|| {
            query
                .achannels
                .and_then(|channels| u32::try_from(channels).ok())
        })
        .filter(|channels| (1..=8).contains(channels));

    let (rabbit_connection, rabbit_channel) =
        match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
            Ok(connection) => connection,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": "Transcoder unavailable"})),
                )
                    .into_response();
            }
        };
    let mut message = json!({
        "Type": "FFMPEG",
        "Subtype": "HlsStart",
        "Media UUID": media_guid,
        "Media Path": media_path,
    });
    if let Some((width, height)) = source_dimensions {
        message["Source Width"] = json!(width);
        message["Source Height"] = json!(height);
    }
    // Additive keys: existing mktranscode builds ignore them.
    if let Some(audio_track) = audio_track {
        message["Audio Track"] = json!(audio_track);
    }
    // The client's audio capability: the transcode downmixes/encodes to
    // what the starting player can decode (a multichannel or otherwise
    // unidentifiable AAC track surfaces as the Roku player's "no valid
    // bitrates" error). Absent keeps the transcode's stereo-AAC default.
    if let Some(codec) = audio_codec {
        message["Audio Codec"] = json!(codec);
    }
    if let Some(channels) = audio_channels {
        message["Audio Channels"] = json!(channels);
    }
    if let Some(subtitle_track) = subtitle_track {
        message["Subtitle Track"] = json!(subtitle_track);
        // The transcoder can only convert text-based subtitles to WebVTT;
        // bitmap codecs (DVD/Blu-ray/DVB) would make ffmpeg exit, so the
        // codec is sent along and the transcoder drops an unconvertible
        // selection instead of failing the whole transcode.
        if let Some(codec) = subtitle_codec_from_probe(probe.as_ref(), subtitle_track) {
            message["Subtitle Codec"] = json!(codec);
        }
    }
    // Collapse the publish result before the next await: the error type
    // (Box<dyn std::error::Error>) is not Send and must not live across it.
    let publish_ok = matches!(
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
            &rabbit_connection,
            "mktranscode",
            message.to_string(),
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    if !publish_ok {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "Unable to queue the transcode"})),
        )
            .into_response();
    }
    let mut body = json!({"ok": true});
    // Hand cookie-less clients (Roku) a signed playlist URL: the token lets
    // their Video node fetch the master playlist and every nested
    // playlist/segment without a session cookie. The path is server-relative
    // so the client only prepends its configured server base; the token is
    // bound to this exact (media, selection). Disabled — no `playlist_url` —
    // when MKWEBAPP_SIGNING_KEY is unset.
    if let Some(key) = state.hls_token_key.as_ref() {
        let selection = hls_selection_label(audio_track, subtitle_track);
        let expiry = Utc::now().timestamp() + state.hls_token_ttl_secs;
        let token = hls_token::sign(key, media_guid, &selection, expiry);
        body["playlist_url"] = json!(format!(
            "/user/playback/hls/{media_guid}/{selection}/master.m3u8?token={token}"
        ));
    }
    (StatusCode::OK, Json(body)).into_response()
}

/// Publishes an `FFMPEG/HlsStop` message. Best-effort by design: the
/// browser sends this as a `sendBeacon` on page close, so the response is
/// never read. A failed publish only delays cleanup (the transcode pod
/// sweeps stale session directories by age).
pub async fn user_playback_hls_stop(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<PlaybackVideoQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Not authorized"})),
        )
            .into_response();
    }
    let Some(media_guid) = query.media else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing media guid"})),
        )
            .into_response();
    };
    // Resolve the selection the stopping player used, validated exactly
    // the way the start endpoint validates it, so the stop always lowers
    // the count of the session the start bumped. The beacon is
    // best-effort: any resolution failure degrades to "no selection"
    // rather than dropping the beacon.
    let (audio_track, subtitle_track) = match resolve_media_path(&state, media_guid).await {
        Ok((_, probe)) => {
            let (audio_count, subtitle_count) = probe_stream_counts(probe.as_ref());
            (
                validate_track_index(query.audio, audio_count),
                validate_track_index(query.sub, subtitle_count),
            )
        }
        Err(_) => (None, None),
    };

    let (rabbit_connection, rabbit_channel) =
        match mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_connect("mkwebapp").await {
            Ok(connection) => connection,
            Err(_) => return (StatusCode::OK, Json(json!({"ok": false}))).into_response(),
        };
    let mut message = json!({
        "Type": "FFMPEG",
        "Subtype": "HlsStop",
        "Media UUID": media_guid,
    });
    // Additive keys: existing mktranscode builds ignore them.
    if let Some(audio_track) = audio_track {
        message["Audio Track"] = json!(audio_track);
    }
    if let Some(subtitle_track) = subtitle_track {
        message["Subtitle Track"] = json!(subtitle_track);
    }
    let publish_ok = matches!(
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_publish_with_retry(
            &rabbit_connection,
            "mktranscode",
            message.to_string(),
        )
        .await,
        Ok(())
    );
    let _ =
        mk_lib_rabbitmq::mk_lib_rabbitmq::rabbitmq_close(rabbit_channel, rabbit_connection).await;
    (StatusCode::OK, Json(json!({"ok": publish_ok}))).into_response()
}

/// Query of the resume-position endpoints: the media guid plus, for the
/// write, the position in seconds.
#[derive(Debug, Deserialize)]
pub struct PlaybackPositionQuery {
    /// media guid (`mm_media_guid`) of the file being played
    media: Option<uuid::Uuid>,
    /// resume position in seconds (write only)
    position: Option<i64>,
}

/// Sanity cap for a reported position (seven days in seconds), so a bogus
/// client value cannot become the stored resume point.
const PLAYBACK_POSITION_MAX_SECONDS: i64 = 604_800;

/// `GET /user/playback/position?media=<guid>`: the resume position
/// (seconds) saved for the session user, 0 when nothing was reported yet.
/// The web player and the Roku channel fetch this when playback starts and
/// seek back to where the user left off.
pub async fn user_playback_position_read(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<PlaybackPositionQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Not authorized"})),
        )
            .into_response();
    }
    let Some(media_guid) = query.media else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing media guid"})),
        )
            .into_response();
    };
    match mk_lib_database::database_media::mk_lib_database_media::
        mk_lib_database_media_position_read(
            &state.sqlx_pool_ro,
            current_user.id,
            media_guid,
        )
        .await
    {
        Ok(position) => (
            StatusCode::OK,
            Json(json!({"ok": true, "position": position.unwrap_or(0)})),
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, guid = ?media_guid, "playback position read failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "Unable to read the position"})),
            )
                .into_response()
        }
    }
}

/// `POST /user/playback/position?media=<guid>&position=<seconds>`: saves
/// the resume position. Beacon-friendly (query params, empty body) like
/// the hls/stop beacon: the web player reports periodically and on
/// pagehide, the Roku channel reports from its position task. A completed
/// playback resets the position through the mark-watched endpoint, so
/// near-end values mid-playback are normal.
pub async fn user_playback_position_write(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Query(query): Query<PlaybackPositionQuery>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::POST],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Not authorized"})),
        )
            .into_response();
    }
    let Some(media_guid) = query.media else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing media guid"})),
        )
            .into_response();
    };
    let Some(position) = query.position else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Missing position"})),
        )
            .into_response();
    };
    if !(0..=PLAYBACK_POSITION_MAX_SECONDS).contains(&position) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Position out of range"})),
        )
            .into_response();
    }
    match mk_lib_database::database_media::mk_lib_database_media::
        mk_lib_database_media_position_write(
            &state.sqlx_pool_rw,
            current_user.id,
            media_guid,
            position,
        )
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({"ok": true}))).into_response(),
        Err(error) => {
            tracing::error!(%error, guid = ?media_guid, "playback position write failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "Unable to save the position"})),
            )
                .into_response()
        }
    }
}

/// Serves one playlist or segment of an HLS session from the shared
/// working volume. No Range support: hls.js fetches both whole.
pub async fn user_playback_hls_segment(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    Path((media_guid, selection, file_name)): Path<(uuid::Uuid, String, String)>,
    Query(query): Query<HlsSegmentQuery>,
) -> impl IntoResponse {
    // A Roku Video node cannot send the session cookie, so a signed
    // `?token=` is accepted in place of it. A token that is present but
    // invalid is rejected outright (it signals a broken client) rather than
    // silently falling back to the cookie the node does not have.
    let token_authed = match query.token.as_deref() {
        Some(token) => {
            let valid = state.hls_token_key.as_ref().is_some_and(|key| {
                hls_token::verify(key, token, media_guid, &selection, Utc::now().timestamp())
            });
            if !valid {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error": "invalid playback token"})),
                )
                    .into_response();
            }
            true
        }
        None => false,
    };

    // Without a token, fall back to the session-cookie path exactly as
    // before (the browser player sends the cookie, not a token).
    if !token_authed {
        let current_user = auth.current_user.clone().unwrap_or_default();
        if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
            [Method::GET],
            false,
        )
        .requires(Rights::any([Rights::permission("User::View")]))
        .validate(&current_user, &method, None)
        .await
        {
            let template = TemplateError401Context {
                signed_in: current_user.is_authenticated(),
            };
            let reply_html = template.render().unwrap();
            return (StatusCode::UNAUTHORIZED, Html(reply_html)).into_response();
        }
    }

    if !valid_hls_selection(&selection) || !valid_hls_segment_name(&file_name) {
        return (StatusCode::BAD_REQUEST, Html(String::from("Bad request"))).into_response();
    }

    let file_path = format!("{HLS_ROOT}/{media_guid}/{selection}/{file_name}");
    let content_type = if file_name.ends_with(".m3u8") {
        "application/vnd.apple.mpegurl"
    } else {
        "video/mp2t"
    };

    // A token-authed playlist is read whole and every URI rewritten with the
    // token, so the nested playlists/segments stay fetchable without a
    // cookie. Everything else — segments, and playlists for the
    // cookie-authed browser — streams unchanged.
    let (body, content_length) = if file_name.ends_with(".m3u8") && token_authed {
        match read_complete_playlist(&file_path).await {
            Ok(playlist) => {
                let token = query.token.as_deref().unwrap_or_default();
                let rewritten = rewrite_playlist_uris(&playlist, token);
                let length = rewritten.len();
                (Body::from(rewritten.into_bytes()), length as u64)
            }
            Err(_) => {
                return (StatusCode::NOT_FOUND, Html(String::from("Not found"))).into_response();
            }
        }
    } else {
        // Segment grace window: a not-yet-visible segment is the normal
        // state at the write frontier of a live session, and a bare 404
        // there is what makes the Roku player give up ("no valid
        // bitrates"). The first attempt answers immediately when the
        // segment exists, so a healthy session pays no latency; only the
        // failing path waits (see SEGMENT_WAIT_ATTEMPTS).
        let mut opened = None;
        for attempt in 0..SEGMENT_WAIT_ATTEMPTS {
            match open_hls_segment(&file_path).await {
                Ok(candidate) => {
                    opened = Some(candidate);
                    break;
                }
                Err(error) if attempt + 1 < SEGMENT_WAIT_ATTEMPTS => {
                    // Not only "not visible yet": a transient shared-volume
                    // error (EIO under load, a stale NFS handle right after
                    // the encoder's temp-file rename) fails the open the
                    // same way, and the player at the write frontier — the
                    // one place it fetches a segment being swapped — would
                    // abort the whole play on the bare 404. Hold the request
                    // for the whole grace window on any error; deterministic
                    // failures only cost the delay before the 404.
                    tracing::debug!(
                        path = %file_path,
                        attempt,
                        error = %error,
                        "HLS segment not servable yet; waiting"
                    );
                    tokio::time::sleep(SEGMENT_WAIT_RETRY).await;
                }
                Err(_) => {
                    return (StatusCode::NOT_FOUND, Html(String::from("Not found")))
                        .into_response();
                }
            }
        }
        let Some((content_length, stream)) = opened else {
            // Unreachable: the final attempt either opened the segment or
            // took the 404 branch above.
            return (StatusCode::NOT_FOUND, Html(String::from("Not found"))).into_response();
        };
        (Body::from_stream(stream), content_length)
    };

    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        "content-type",
        HeaderValue::from_str(content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert("content-length", HeaderValue::from(content_length));
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    // The Chromecast's default media receiver is a web app hosted on
    // https://www.gstatic.com: it fetches playlists and segments with CORS
    // and discards any response without this header (the HTTP 200 arrives
    // but the player never sees the body — loads fail silently). Apple's
    // own HLS endpoints send `*` for the same reason.
    headers.insert("access-control-allow-origin", HeaderValue::from_static("*"));
    response
}

/// A `Range: bytes=...` request present on the stream endpoint.
enum RangeRequest {
    /// Satisfiable range, inclusive bounds.
    Partial { start: u64, end: u64 },
    /// Header is present but not satisfiable.
    Unsatisfiable,
}

/// Parses a `Range: bytes=start-end` header against a file of `size` bytes.
/// Returns `None` when no (usable) Range header is present. Multiple ranges
/// are collapsed to the first one; the rest are not served.
fn parse_range_header(range: Option<&HeaderValue>, size: u64) -> Option<RangeRequest> {
    let raw = range.and_then(|header| header.to_str().ok())?;
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return Some(RangeRequest::Unsatisfiable);
    };
    let first = spec.split(',').next().unwrap_or(spec).trim();
    let Some((start_raw, end_raw)) = first.split_once('-') else {
        return Some(RangeRequest::Unsatisfiable);
    };
    let start_raw = start_raw.trim();
    let end_raw = end_raw.trim();
    if start_raw.is_empty() {
        // suffix form: `bytes=-N` asks for the last N bytes
        let Ok(suffix) = end_raw.parse::<u64>() else {
            return Some(RangeRequest::Unsatisfiable);
        };
        if suffix == 0 || size == 0 {
            return Some(RangeRequest::Unsatisfiable);
        }
        return Some(RangeRequest::Partial {
            start: size - suffix,
            end: size - 1,
        });
    }
    let Ok(start) = start_raw.parse::<u64>() else {
        return Some(RangeRequest::Unsatisfiable);
    };
    if start >= size {
        return Some(RangeRequest::Unsatisfiable);
    }
    let end = if end_raw.is_empty() {
        size - 1
    } else {
        match end_raw.parse::<u64>() {
            Ok(end) => end.min(size - 1),
            Err(_) => return Some(RangeRequest::Unsatisfiable),
        }
    };
    if start > end {
        return Some(RangeRequest::Unsatisfiable);
    }
    Some(RangeRequest::Partial { start, end })
}

/// Serves the on-disk file of `media_guid` with HTTP Range support so the
/// browser player can seek.
pub async fn user_playback_stream(
    State(state): State<AppState>,
    method: Method,
    auth: AuthSession<mk_lib_database::mk_lib_database_user::User, i64, SessionPgPool, PgPool>,
    headers: HeaderMap,
    Path(media_guid): Path<uuid::Uuid>,
) -> impl IntoResponse {
    let current_user = auth.current_user.clone().unwrap_or_default();
    if !Auth::<mk_lib_database::mk_lib_database_user::User, i64, PgPool>::build(
        [Method::GET],
        false,
    )
    .requires(Rights::any([Rights::permission("User::View")]))
    .validate(&current_user, &method, None)
    .await
    {
        let template = TemplateError401Context {
            signed_in: current_user.is_authenticated(),
        };
        let reply_html = template.render().unwrap();
        return (StatusCode::UNAUTHORIZED, Html(reply_html)).into_response();
    }

    // The ffprobe document selects the content type by probed container,
    // the same way the playback page picks the playback mode.
    let row: Option<(String, Option<serde_json::Value>)> =
        match mk_lib_database::database_media::mk_lib_database_media::
            mk_lib_database_media_path_probe_by_guid(&state.sqlx_pool_ro, media_guid)
                .await
        {
            Ok(row) => row,
            Err(error) => {
                tracing::error!(%error, media_guid = ?media_guid, "playback media stream query failed");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(String::from("Internal server error")),
                )
                    .into_response();
            }
        };
    let Some((media_path, probe)) = row else {
        return (StatusCode::NOT_FOUND, Html(String::from("Not found"))).into_response();
    };

    let Ok(file_metadata) = tokio::fs::metadata(&media_path).await else {
        return (StatusCode::NOT_FOUND, Html(String::from("Not found"))).into_response();
    };
    let file_size = file_metadata.len();
    // Containers the browser cannot demux (or no probe at all) are served
    // as opaque bytes: the playback page never routes them here.
    let mime_type = direct_mime_for_probe(probe.as_ref()).unwrap_or("application/octet-stream");

    let (status, content_range, length, start) =
        match parse_range_header(headers.get("range"), file_size) {
            None => (StatusCode::OK, None, file_size, 0u64),
            Some(RangeRequest::Partial { start, end }) => (
                StatusCode::PARTIAL_CONTENT,
                Some(format!("bytes {start}-{end}/{file_size}")),
                end - start + 1,
                start,
            ),
            Some(RangeRequest::Unsatisfiable) => {
                let mut response = (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    Html(String::from("Range not satisfiable")),
                )
                    .into_response();
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{file_size}")) {
                    response.headers_mut().insert("content-range", value);
                }
                return response;
            }
        };

    let stream = match MediaFileStream::open(&media_path, start, length).await {
        Ok(stream) => stream,
        Err(_) => {
            return (StatusCode::NOT_FOUND, Html(String::from("Not found"))).into_response();
        }
    };

    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        "content-type",
        HeaderValue::from_str(mime_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert("accept-ranges", HeaderValue::from_static("bytes"));
    headers.insert("content-length", HeaderValue::from(length));
    if let Some(content_range) = &content_range
        && let Ok(value) = HeaderValue::from_str(content_range)
    {
        headers.insert("content-range", value);
    }
    response
}

/// Sequential reader streaming `length` bytes of `path` starting at `start`,
/// in fixed-size chunks. `pub(crate)`: the admin torrent download handler
/// reuses it to stream completed files.
pub(crate) struct MediaFileStream {
    file: tokio::fs::File,
    /// bytes left to serve
    remaining: u64,
    buffer: Vec<u8>,
}

impl MediaFileStream {
    pub(crate) async fn open(path: &str, start: u64, length: u64) -> std::io::Result<Self> {
        let mut file = tokio::fs::File::open(path).await?;
        file.seek(SeekFrom::Start(start)).await?;
        Ok(Self {
            file,
            remaining: length,
            buffer: vec![0u8; STREAM_CHUNK_SIZE],
        })
    }
}

impl Stream for MediaFileStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.remaining == 0 {
            return Poll::Ready(None);
        }
        let read_limit = std::cmp::min(this.buffer.len(), this.remaining as usize);
        let mut read_buf = ReadBuf::new(&mut this.buffer[..read_limit]);
        let outcome = AsyncRead::poll_read(Pin::new(&mut this.file), cx, &mut read_buf);
        match outcome {
            Poll::Ready(Ok(())) => {
                let filled = read_buf.filled();
                let n = filled.len();
                if n == 0 {
                    return Poll::Ready(None);
                }
                let bytes = Bytes::copy_from_slice(filled);
                this.remaining -= n as u64;
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Err(err)) => Poll::Ready(Some(Err(err))),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_name_validation() {
        assert!(valid_hls_segment_name("master.m3u8"));
        assert!(valid_hls_segment_name("1080.m3u8"));
        assert!(valid_hls_segment_name("720_seg_00001.ts"));
        assert!(valid_hls_segment_name("src_seg_12345.ts"));
        assert!(!valid_hls_segment_name(""));
        assert!(!valid_hls_segment_name("playlist.m3u"));
        assert!(!valid_hls_segment_name("a.ts.bak"));
        assert!(!valid_hls_segment_name("../escape.ts"));
        assert!(!valid_hls_segment_name("a/b.ts"));
        assert!(!valid_hls_segment_name("seg-00001.tsX"));
        assert!(!valid_hls_segment_name(
            &"a".repeat(HLS_SEGMENT_NAME_MAX_LEN + 1)
        ));
    }

    #[test]
    fn selection_labels() {
        assert_eq!(hls_selection_label(None, None), "default");
        assert_eq!(hls_selection_label(Some(1), None), "a1");
        assert_eq!(hls_selection_label(None, Some(2)), "s2");
        assert_eq!(hls_selection_label(Some(1), Some(2)), "a1s2");
    }

    #[test]
    fn selection_validation() {
        for selection in ["default", "a0", "a1", "s0", "s2", "a1s2", "a12s3"] {
            assert!(valid_hls_selection(selection), "{selection} should pass");
        }
        for selection in [
            "", "a", "s", "as", "a1s", "as1", "b1", "a1b2", "a-1", "a 1", "a1.s2", "default/",
            "../", "a1s2s3", "s1a2",
        ] {
            assert!(!valid_hls_selection(selection), "{selection} should fail");
        }
    }

    #[test]
    fn playlist_uri_rewriting() {
        // Master playlist: bare rendition URI lines get the token, tags pass.
        let master =
            "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n720.m3u8\n";
        assert_eq!(
            rewrite_playlist_uris(master, "abc.def"),
            "#EXTM3U\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n720.m3u8?token=abc.def\n"
        );

        // Media playlist: segment URI lines get the token, #EXTINF passes.
        let media = "#EXTM3U\n#EXTINF:6.0,\n720_seg_00001.ts\n#EXTINF:6.0,\n720_seg_00002.ts\n";
        assert_eq!(
            rewrite_playlist_uris(media, "t"),
            "#EXTM3U\n#EXTINF:6.0,\n720_seg_00001.ts?token=t\n#EXTINF:6.0,\n720_seg_00002.ts?token=t\n"
        );

        // A URI that already carries a query string uses '&'.
        assert_eq!(
            rewrite_playlist_uris("seg.ts?existing=1\n", "t"),
            "seg.ts?existing=1&token=t\n"
        );

        // A URI="..." attribute (EXT-X-KEY) is rewritten in place.
        assert_eq!(
            rewrite_playlist_uris("#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n", "t"),
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin?token=t\"\n"
        );

        // Blank lines and pure tags are untouched.
        assert_eq!(rewrite_playlist_uris("#EXTM3U\n\n", "t"), "#EXTM3U\n\n");
    }

    #[test]
    fn playlist_completeness_check() {
        // A fully written playlist: header plus a newline after the last
        // segment line.
        assert!(playlist_looks_complete(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\n720_seg_00001.ts\n"
        ));
        // Caught mid-rewrite: empty file, header without the trailing
        // newline, a missing header, or a truncated last line.
        assert!(!playlist_looks_complete(""));
        assert!(!playlist_looks_complete("#EXTM3U"));
        assert!(!playlist_looks_complete("#EXTINF:4.0,\n720_seg_00001.ts\n"));
        assert!(!playlist_looks_complete(
            "#EXTM3U\n#EXTINF:4.0,\n720_seg_00001.t"
        ));
    }

    #[test]
    fn playlist_cache_insert_and_eviction() {
        // Local map: the eviction rule is testable without the shared
        // static (whose entries other tests may touch).
        let mut cache = HashMap::new();
        playlist_cache_insert(&mut cache, "/hls/a/src.m3u8", None, "#EXTM3U\n");
        assert_eq!(
            cache
                .get("/hls/a/src.m3u8")
                .map(|entry| entry.text.as_str()),
            Some("#EXTM3U\n")
        );
        // Overwrite in place.
        playlist_cache_insert(
            &mut cache,
            "/hls/a/src.m3u8",
            None,
            "#EXTM3U\n#EXTINF:4.0,\n",
        );
        assert_eq!(
            cache
                .get("/hls/a/src.m3u8")
                .map(|entry| entry.text.as_str()),
            Some("#EXTM3U\n#EXTINF:4.0,\n")
        );
        // Reaching the cap drops everything, then the next insert starts
        // fresh.
        for i in 0..LAST_GOOD_PLAYLISTS_MAX - 1 {
            playlist_cache_insert(&mut cache, &format!("/hls/fill{i}"), None, "#EXTM3U\n");
        }
        assert_eq!(cache.len(), LAST_GOOD_PLAYLISTS_MAX);
        playlist_cache_insert(&mut cache, "/hls/one-too-many", None, "#EXTM3U\n");
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key("/hls/one-too-many"));
        assert!(!cache.contains_key("/hls/a/src.m3u8"));
    }

    #[test]
    fn playlist_cache_store_and_lookup() {
        playlist_cache_store("/hls/static-test/src.m3u8", None, "#EXTM3U\n");
        assert_eq!(
            playlist_cache_lookup("/hls/static-test/src.m3u8", None).as_deref(),
            Some("#EXTM3U\n")
        );
        assert_eq!(
            playlist_cache_lookup("/hls/static-test/missing.m3u8", None),
            None
        );
        // Clean up the shared static so other tests are not affected.
        let mut cache = last_good_playlists()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.remove("/hls/static-test/src.m3u8");
    }

    #[test]
    fn playlist_cache_is_bound_to_its_session() {
        // A path is reused by every later session of the same title. An
        // entry cached from an earlier session lists segments the new
        // session has not written yet, so it may only be served while the
        // session marker (the master playlist's mtime) still matches —
        // otherwise a player prefetching those segments gets a 404 and
        // fails the level.
        let session_one = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000);
        let session_two = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(2000);
        let path = "/hls/session-test/src.m3u8";

        playlist_cache_store(path, Some(session_one), "#EXTM3U\nold\n");
        // Same session: served.
        assert_eq!(
            playlist_cache_lookup(path, Some(&session_one)).as_deref(),
            Some("#EXTM3U\nold\n")
        );
        // Later session (marker differs): the stale entry is not served.
        assert_eq!(playlist_cache_lookup(path, Some(&session_two)), None);
        assert_eq!(playlist_cache_lookup(path, None), None);

        // A complete read of the new session rebinds the entry.
        playlist_cache_store(path, Some(session_two), "#EXTM3U\nnew\n");
        assert_eq!(
            playlist_cache_lookup(path, Some(&session_two)).as_deref(),
            Some("#EXTM3U\nnew\n")
        );
        assert_eq!(playlist_cache_lookup(path, Some(&session_one)), None);

        // Clean up the shared static so other tests are not affected.
        let mut cache = last_good_playlists()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.remove(path);
    }

    /// A minimal ffprobe document with the given `format_name` and streams.
    fn probe_with_format(format_name: &str, streams: serde_json::Value) -> serde_json::Value {
        json!({
            "format": { "format_name": format_name },
            "streams": streams,
        })
    }

    fn probe_video_audio(video: &str, audio: &str) -> serde_json::Value {
        json!([
            { "codec_type": "video", "codec_name": video },
            { "codec_type": "audio", "codec_name": audio },
        ])
    }

    #[test]
    fn direct_mime_by_probe() {
        // The MP4/MOV family is demuxed natively.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "mov,mp4,m4a,3gp,3g2,mj2",
                probe_video_audio("h264", "aac")
            ))),
            Some("video/mp4")
        );
        // Matroska family: only the WebM-restricted codec subset is
        // directly playable — ffprobe cannot tell WebM from MKV by name.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "matroska,webm",
                probe_video_audio("vp9", "opus")
            ))),
            Some("video/webm")
        );
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "matroska,webm",
                probe_video_audio("vp8", "vorbis")
            ))),
            Some("video/webm")
        );
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "matroska,webm",
                probe_video_audio("av1", "opus")
            ))),
            Some("video/webm")
        );
        // A typical MKV (H.264 + AC-3) is not a playable WebM.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "matroska,webm",
                probe_video_audio("h264", "ac3")
            ))),
            None
        );
        // WebM video with a non-WebM audio codec is not directly playable.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "matroska,webm",
                probe_video_audio("vp9", "aac")
            ))),
            None
        );
        // Audio-only Matroska has no video to show in the player.
        assert_eq!(
            direct_mime_for_probe(Some(&json!({
                "format": { "format_name": "matroska,webm" },
                "streams": [{ "codec_type": "audio", "codec_name": "opus" }],
            }))),
            None
        );
        // A missing codec name fails the WebM check, never the match.
        assert_eq!(
            direct_mime_for_probe(Some(&json!({
                "format": { "format_name": "matroska,webm" },
                "streams": [{ "codec_type": "video" }],
            }))),
            None
        );
        // Ogg is demuxed natively.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "Ogg",
                probe_video_audio("theora", "vorbis")
            ))),
            Some("video/ogg")
        );
        // Other containers (AVI, MPEG-TS, ...) transcode.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "avi",
                probe_video_audio("mpeg4", "mp3")
            ))),
            None
        );
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "mpegts",
                probe_video_audio("h264", "ac3")
            ))),
            None
        );
        // No probe, no format name, or no streams: the container is
        // unknown, so it transcodes.
        assert_eq!(direct_mime_for_probe(None), None);
        assert_eq!(direct_mime_for_probe(Some(&json!({}))), None);
        assert_eq!(direct_mime_for_probe(Some(&json!({ "format": {} }))), None);
        assert_eq!(
            direct_mime_for_probe(Some(&json!({
                "format": { "format_name": "matroska,webm" },
            }))),
            None
        );
        // Demuxer names are matched case-insensitively.
        assert_eq!(
            direct_mime_for_probe(Some(&probe_with_format(
                "MOV,MP4,M4A,3GP,3G2,MJ2",
                probe_video_audio("h264", "aac")
            ))),
            Some("video/mp4")
        );
    }

    #[test]
    fn playback_mode_by_probe() {
        let mp4 = probe_with_format("mov,mp4,m4a,3gp,3g2,mj2", probe_video_audio("h264", "aac"));
        let mkv = probe_with_format("matroska,webm", probe_video_audio("h264", "ac3"));
        let webm = probe_with_format("matroska,webm", probe_video_audio("vp9", "opus"));

        // The probe decides, not the name: a true MP4 plays direct even
        // under an .mkv name; a Matroska file transcodes under any name.
        assert_eq!(
            playback_mode_for_media("/mediakraken/metadata/m/x.mkv", Some(&mp4)),
            "direct"
        );
        assert_eq!(
            playback_mode_for_media("/mediakraken/metadata/m/x.mp4", Some(&mkv)),
            "hls"
        );
        assert_eq!(
            playback_mode_for_media("/mediakraken/metadata/m/x.webm", Some(&webm)),
            "direct"
        );
        // A .webm-named file that is really a full MKV still transcodes.
        assert_eq!(
            playback_mode_for_media("/mediakraken/metadata/m/x.webm", Some(&mkv)),
            "hls"
        );
        // No probe data: the container is unknown, so it transcodes.
        assert_eq!(
            playback_mode_for_media("/mediakraken/metadata/m/x.mp4", None),
            "hls"
        );
        // Share paths always transcode, even for directly playable
        // containers: the web app cannot open them as local files.
        assert_eq!(
            playback_mode_for_media("smb://192.168.50.50/video/m/x.mp4", Some(&mp4)),
            "hls"
        );
        assert_eq!(
            playback_mode_for_media("nfs://192.168.50.50/media/m/x.mkv", Some(&mkv)),
            "hls"
        );
    }

    #[test]
    fn share_media_path_header() {
        let ip: std::net::IpAddr = "192.168.50.50".parse().unwrap();
        // SMB (version 1 = smb2): UNC share path, only the share segment
        // is used; the host comes from the share row.
        assert_eq!(
            share_media_path(1, ip, "\\\\192.168.50.50\\video", "/movies/a.mkv").unwrap(),
            "smb://192.168.50.50/video/movies/a.mkv"
        );
        // Forward-slash UNC with a deeper subpath: the subpath is dropped.
        assert_eq!(
            share_media_path(2, ip, "//192.168.50.50/video/sub", "/a.mkv").unwrap(),
            "smb://192.168.50.50/video/a.mkv"
        );
        // NFS (version 8 = nfs4.1): server-relative share path.
        assert_eq!(
            share_media_path(8, ip, "/media", "/movies/a.mkv").unwrap(),
            "nfs://192.168.50.50/media/movies/a.mkv"
        );
        // Unknown protocol versions are rejected, never guessed.
        assert!(share_media_path(3, ip, "\\\\h\\video", "/a.mkv").is_err());
        assert!(share_media_path(4, ip, "\\\\h\\video", "/a.mkv").is_err());
        // SMB share paths that do not yield a share name are rejected.
        assert!(share_media_path(1, ip, "192.168.50.50", "/a.mkv").is_err());
    }

    #[test]
    fn media_source_by_mode() {
        let guid = uuid::Uuid::now_v7();
        let mp4 = probe_with_format("mov,mp4,m4a,3gp,3g2,mj2", probe_video_audio("h264", "aac"));
        let mkv = probe_with_format("matroska,webm", probe_video_audio("h264", "ac3"));
        // A .mkv that probes as MP4 plays direct; a .mkv that probes as
        // Matroska transcodes — the extension never decides.
        assert_eq!(
            media_source_for_media(
                "/mediakraken/metadata/m/x.mkv",
                Some(&mp4),
                guid,
                &hls_selection_label(Some(1), Some(2))
            ),
            format!("/user/playback/stream/{guid}")
        );
        assert_eq!(
            media_source_for_media(
                "/mediakraken/metadata/m/x.mkv",
                Some(&mkv),
                guid,
                &hls_selection_label(Some(1), Some(2))
            ),
            format!("/user/playback/hls/{guid}/a1s2/master.m3u8")
        );
        assert_eq!(
            media_source_for_media(
                "/mediakraken/metadata/m/x.mkv",
                Some(&mkv),
                guid,
                &hls_selection_label(None, None)
            ),
            format!("/user/playback/hls/{guid}/default/master.m3u8")
        );
    }

    #[test]
    fn stream_counts_from_probe() {
        let probe = json!({
            "streams": [
                { "codec_type": "video" },
                { "codec_type": "audio" },
                { "codec_type": "audio" },
                { "codec_type": "subtitle" },
                { "codec_type": "data" },
            ],
        });
        assert_eq!(probe_stream_counts(Some(&probe)), (2, 1));
        assert_eq!(probe_stream_counts(None), (0, 0));
        assert_eq!(probe_stream_counts(Some(&json!({}))), (0, 0));
        assert_eq!(
            probe_stream_counts(Some(&json!({ "streams": null }))),
            (0, 0)
        );
    }

    #[test]
    fn subtitle_codec_lookup() {
        // The same layout as a scanner ffprobe document: the index counts
        // subtitle streams only, in probe order.
        let probe = json!({
            "streams": [
                { "codec_type": "video", "codec_name": "mpeg2video" },
                { "codec_type": "audio", "codec_name": "ac3" },
                { "codec_type": "subtitle", "codec_name": "dvd_subtitle" },
                { "codec_type": "subtitle", "codec_name": "ass" },
                { "codec_type": "data" },
            ],
        });
        assert_eq!(
            subtitle_codec_from_probe(Some(&probe), 0).as_deref(),
            Some("dvd_subtitle")
        );
        assert_eq!(
            subtitle_codec_from_probe(Some(&probe), 1).as_deref(),
            Some("ass")
        );
        assert_eq!(subtitle_codec_from_probe(Some(&probe), 2), None);
        assert_eq!(subtitle_codec_from_probe(None, 0), None);
        assert_eq!(subtitle_codec_from_probe(Some(&json!({})), 0), None);
        // A subtitle stream without a codec name yields no codec.
        let no_name = json!({ "streams": [{ "codec_type": "subtitle" }] });
        assert_eq!(subtitle_codec_from_probe(Some(&no_name), 0), None);
    }

    #[test]
    fn track_index_validation() {
        // In-range passes, absent degrades to no selection.
        assert_eq!(validate_track_index(Some(0), 1), Some(0));
        assert_eq!(validate_track_index(Some(1), 3), Some(1));
        assert_eq!(validate_track_index(None, 3), None);
        // Negative, zero-count and out-of-range are ignored.
        assert_eq!(validate_track_index(Some(-1), 3), None);
        assert_eq!(validate_track_index(Some(0), 0), None);
        assert_eq!(validate_track_index(Some(2), 2), None);
    }

    #[test]
    fn track_query_built_from_selection() {
        assert_eq!(
            track_query_for_selection(Some(0), Some(1)),
            "&audio=0&sub=1"
        );
        assert_eq!(track_query_for_selection(Some(2), None), "&audio=2");
        assert_eq!(track_query_for_selection(None, Some(0)), "&sub=0");
        assert_eq!(track_query_for_selection(None, None), "");
    }

    #[test]
    fn model_audio_channels_maps_known_models() {
        // The Premiere+ gets the 5.1 downmix target.
        assert_eq!(model_audio_channels("4630X"), Some(6));
        // Unknown models (and the browser's absent value) keep the
        // client-declared baseline.
        assert_eq!(model_audio_channels("4200X"), None);
        assert_eq!(model_audio_channels(""), None);
    }
}
