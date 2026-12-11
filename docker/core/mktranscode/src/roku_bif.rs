//! Roku BIF (Base Index Frames) generation.
//!
//! A BIF archive holds still JPEG frames sampled at a fixed interval from a
//! video plus an index mapping every frame to its presentation time and byte
//! offset. Roku players use it for trick-mode (FF/REW) thumbnails.
//!
//! The format follows Roku's published specification (all integers
//! little-endian):
//!
//! - bytes 0..8:   magic `89 42 49 46 0D 0A 1A 0A`
//! - bytes 8..12:  version (0)
//! - bytes 12..16: number of images N
//! - bytes 16..20: timestamp multiplier in milliseconds; a frame's real
//!   timestamp is `multiplier * index_entry` (0 means 1000)
//! - bytes 20..64: reserved, zero
//! - index: N+1 entries of two u32s — (timestamp entry, absolute offset of
//!   the frame). The final entry is `(0xffffffff, last data byte + 1)`.
//! - data: the JPEG frames, adjacent and in index order; each frame's size
//!   is the next entry's offset minus its own.
//!
//! Sampling and quality choices follow the community `bifgen` tool: one
//! frame every [`INTERVAL_SECS`] seconds, SD height 136 px / HD height
//! 180 px with the width derived from the source aspect ratio. Roku's docs
//! recommend generating an SD and an HD archive per title.
//!
//! Generated archives are returned in memory; persistence is deferred until
//! a storage location is chosen (see TODO.md).

use std::process::Stdio;
use std::time::Duration;

use mk_lib_common::mk_lib_common_ffmpeg;
use tokio::process::Command;
use tokio::time::timeout;

/// Seconds between sampled frames (bifgen's default interval).
pub const INTERVAL_SECS: u32 = 10;

/// JPEG quality for the mjpeg encoder (`-q:v`, 2 best .. 31 worst). bifgen
/// saved with PIL's default quality (75); q:v 5 lands in the same ballpark.
const JPEG_QUALITY: &str = "5";

/// Cap for the single ffmpeg sampling pass. A full decode of a long film can
/// legitimately run for minutes; individual frames are never decoded twice.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(60 * 30);

/// BIF quality presets. Heights match bifgen's `sd`/`hd` modes; the frame
/// width is derived from the source aspect ratio by the scale filter (forced
/// even for the pixel formats mjpeg requires).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BifMode {
    Sd,
    Hd,
}

impl BifMode {
    fn frame_height(&self) -> u32 {
        match self {
            BifMode::Sd => 136,
            BifMode::Hd => 180,
        }
    }

    /// Short label for log lines.
    pub fn label(&self) -> &'static str {
        match self {
            BifMode::Sd => "SD",
            BifMode::Hd => "HD",
        }
    }
}

/// A generated BIF archive, held in memory.
#[derive(Debug)]
pub struct RokuBif {
    /// Complete archive bytes, ready to persist wherever storage decides.
    pub bytes: Vec<u8>,
    /// Number of JPEG frames in the archive.
    pub image_count: usize,
    /// Source duration in seconds, as reported by ffprobe.
    pub source_duration_secs: f64,
}

/// Generate a BIF archive for `media_path` at the given quality.
///
/// The video is decoded in a single ffmpeg pass: frames are sampled every
/// [`INTERVAL_SECS`] seconds, scaled to the mode's height (lanczos, matching
/// bifgen), JPEG-encoded, and piped out as an `image2pipe` stream. The
/// concatenated JPEGs are split on their SOI/EOI markers and assembled with
/// the index header.
pub async fn generate(media_path: &str, mode: BifMode) -> Result<RokuBif, String> {
    validate_media_path(media_path)?;

    let source_duration_secs = probe_duration_secs(media_path).await?;
    let frames = extract_jpeg_frames(media_path, mode).await?;
    let bytes = assemble_bif(&frames, INTERVAL_SECS)?;

    Ok(RokuBif {
        bytes,
        image_count: frames.len(),
        source_duration_secs,
    })
}

fn validate_media_path(media_path: &str) -> Result<(), String> {
    if media_path.is_empty() {
        return Err("media path must not be empty".to_string());
    }
    if media_path.starts_with('-') {
        return Err("media path must not start with '-' (potential option injection)".to_string());
    }
    Ok(())
}

async fn probe_duration_secs(media_path: &str) -> Result<f64, String> {
    let info = mk_lib_common_ffmpeg::mk_common_ffmpeg_get_info(media_path)
        .await
        .map_err(|error| format!("ffprobe failed for '{media_path}' ({error})"))?;
    let duration = info["format"]["duration"]
        .as_str()
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .ok_or_else(|| format!("ffprobe reported no usable duration for '{media_path}'"))?;
    Ok(duration)
}

/// One ffmpeg pass: sample a frame every [`INTERVAL_SECS`], scale to the
/// mode height, encode JPEG to stdout as a concatenated image2pipe stream.
async fn extract_jpeg_frames(media_path: &str, mode: BifMode) -> Result<Vec<Vec<u8>>, String> {
    let video_filter = format!(
        "fps=1/{INTERVAL_SECS},scale=-2:{}:flags=lanczos",
        mode.frame_height()
    );
    let output = timeout(
        FFMPEG_TIMEOUT,
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                media_path,
                "-map",
                "0:v:0",
                "-vf",
                &video_filter,
                "-c:v",
                "mjpeg",
                "-q:v",
                JPEG_QUALITY,
                "-f",
                "image2pipe",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| format!("ffmpeg timed out after {FFMPEG_TIMEOUT:?}"))?
    .map_err(|error| format!("failed to spawn ffmpeg ({error})"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg failed with status {} ({})",
            output.status,
            stderr.trim()
        ));
    }

    let frames = split_jpeg_frames(&output.stdout);
    if frames.is_empty() {
        return Err(format!(
            "ffmpeg produced no decodable JPEG frames for '{media_path}'"
        ));
    }
    Ok(frames)
}

/// Split a concatenated image2pipe JPEG stream into individual frames.
///
/// JPEG scan data byte-stuffs every 0xFF (as `0xFF 0x00`), so an `0xFF 0xD9`
/// sequence can only ever be a genuine end-of-image marker and frames can be
/// delimited unambiguously.
fn split_jpeg_frames(stream: &[u8]) -> Vec<Vec<u8>> {
    const SOI: [u8; 2] = [0xFF, 0xD8];
    const EOI: [u8; 2] = [0xFF, 0xD9];

    let mut frames = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative_start) = find_subslice(&stream[cursor..], &SOI) {
        let start = cursor + relative_start;
        match find_subslice(&stream[start + SOI.len()..], &EOI) {
            Some(relative_end) => {
                let end = start + SOI.len() + relative_end + EOI.len();
                frames.push(stream[start..end].to_vec());
                cursor = end;
            }
            // Trailing garbage without an EOI: stop, keeping earlier frames.
            None => break,
        }
    }
    frames
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Assemble the complete BIF archive: 64-byte header, N+1 index entries,
/// then the JPEG frames back to back.
///
/// Timestamp entries are the 0-based image indices (as bifgen writes them);
/// with `multiplier = 1000 * interval_secs`, a frame's real timestamp is
/// `index * 1000 * interval` milliseconds.
fn assemble_bif(frames: &[Vec<u8>], interval_secs: u32) -> Result<Vec<u8>, String> {
    let count = u32::try_from(frames.len())
        .map_err(|_| format!("too many frames to index ({} > u32::MAX)", frames.len()))?;
    if count == 0 {
        return Err("no frames were extracted from the media".to_string());
    }
    let multiplier = 1000u32
        .checked_mul(interval_secs)
        .ok_or_else(|| "timestamp multiplier overflows u32".to_string())?;

    let data_start = 64usize + 8 * (count as usize + 1);
    let total_data: u64 = frames.iter().map(|frame| frame.len() as u64).sum();
    if data_start as u64 + total_data > u64::from(u32::MAX) {
        return Err("BIF archive would exceed the 4 GiB index offset limit".to_string());
    }

    let mut bytes = Vec::with_capacity(data_start + total_data as usize);
    bytes.extend_from_slice(&[0x89, 0x42, 0x49, 0x46, 0x0D, 0x0A, 0x1A, 0x0A]);
    bytes.extend_from_slice(&0u32.to_le_bytes()); // version
    bytes.extend_from_slice(&count.to_le_bytes()); // number of images
    bytes.extend_from_slice(&multiplier.to_le_bytes()); // timestamp multiplier
    bytes.extend_from_slice(&[0u8; 44]); // reserved

    let mut offset = data_start as u32;
    for (index, frame) in frames.iter().enumerate() {
        let index =
            u32::try_from(index).map_err(|_| format!("frame index {index} overflows u32"))?;
        bytes.extend_from_slice(&index.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        offset += frame.len() as u32;
    }
    bytes.extend_from_slice(&u32::MAX.to_le_bytes()); // terminator timestamp
    bytes.extend_from_slice(&offset.to_le_bytes()); // last data byte + 1

    for frame in frames {
        bytes.extend_from_slice(frame);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a fake JPEG: SOI + payload + EOI.
    fn fake_jpeg(payload: &[u8]) -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend_from_slice(payload);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn splits_concatenated_jpegs() {
        let mut stream = Vec::new();
        stream.extend(fake_jpeg(b"first frame bytes"));
        stream.extend(fake_jpeg(b"")); // empty payload frame
        stream.extend(fake_jpeg(b"third"));

        let frames = split_jpeg_frames(&stream);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], fake_jpeg(b"first frame bytes"));
        assert_eq!(frames[1], fake_jpeg(b""));
        assert_eq!(frames[2], fake_jpeg(b"third"));
    }

    #[test]
    fn split_stops_at_truncated_frame() {
        let mut stream = Vec::new();
        stream.extend(fake_jpeg(b"complete"));
        stream.extend_from_slice(&[0xFF, 0xD8, 0x01, 0x02]); // no EOI

        let frames = split_jpeg_frames(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], fake_jpeg(b"complete"));
    }

    #[test]
    fn split_empty_stream_yields_no_frames() {
        assert!(split_jpeg_frames(&[]).is_empty());
    }

    #[test]
    fn assembles_header_index_and_data() {
        let frames = vec![fake_jpeg(b"aa"), fake_jpeg(b"bbbb")];
        let bif = assemble_bif(&frames, 10).expect("assembly should succeed");

        // Header: magic, version 0, N=2, multiplier 10000, 44 reserved bytes.
        assert_eq!(
            &bif[0..8],
            &[0x89, 0x42, 0x49, 0x46, 0x0D, 0x0A, 0x1A, 0x0A]
        );
        assert_eq!(&bif[8..12], &0u32.to_le_bytes());
        assert_eq!(&bif[12..16], &2u32.to_le_bytes());
        assert_eq!(&bif[16..20], &10_000u32.to_le_bytes());
        assert!(bif[20..64].iter().all(|byte| *byte == 0));

        // Data begins right after the 64-byte header + 3 index entries.
        let data_start = 64 + 8 * 3;
        assert_eq!(u32::from_le_bytes(bif[64..68].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(bif[68..72].try_into().unwrap()) as usize,
            data_start
        );
        assert_eq!(u32::from_le_bytes(bif[72..76].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_le_bytes(bif[76..80].try_into().unwrap()) as usize,
            data_start + frames[0].len()
        );
        assert_eq!(
            u32::from_le_bytes(bif[80..84].try_into().unwrap()),
            u32::MAX
        );
        assert_eq!(
            u32::from_le_bytes(bif[84..88].try_into().unwrap()) as usize,
            data_start + frames[0].len() + frames[1].len()
        );

        // Data section holds the frames back to back.
        assert_eq!(&bif[data_start..], frames.concat());
        assert_eq!(bif.len(), data_start + frames[0].len() + frames[1].len());
    }

    #[test]
    fn rejects_empty_frame_list() {
        let error = assemble_bif(&[], 10).expect_err("empty frames should fail");
        assert!(error.contains("no frames"));
    }

    #[test]
    fn rejects_media_paths_starting_with_dash() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let error = rt
            .block_on(generate("--help", BifMode::Hd))
            .expect_err("dash paths should be rejected");
        assert!(error.contains("option injection"));
    }

    #[test]
    fn rejects_empty_media_path() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let error = rt
            .block_on(generate("", BifMode::Sd))
            .expect_err("empty paths should be rejected");
        assert!(error.contains("must not be empty"));
    }
}
