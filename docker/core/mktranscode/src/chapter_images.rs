//! Chapter image generation.
//!
//! Extracts one still frame per chapter of a media file (PNG bytes, matching
//! the legacy worker's `.png` output) using ffmpeg input seeking. Images are
//! returned in memory; where they will be stored is deliberately undecided
//! (see TODO.md) — persistence and the `ChapterImages` media-JSON update are
//! deferred until a placement is chosen.

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command;
use tokio::time::timeout;

/// Cap for a single chapter's frame grab. Input seeking makes this fast; the
/// generous bound only catches hung processes.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(120);

/// One chapter as carried in the message's `Data.chapters` (ffprobe shape:
/// `start_time` plus `tags.title`).
#[derive(Debug)]
pub struct Chapter {
    /// Chapter title from ffprobe's `tags.title`; empty when absent.
    pub title: String,
    /// Chapter start, in seconds from the beginning of the media.
    pub start_time_secs: f64,
}

/// A generated chapter still, held in memory.
#[derive(Debug)]
pub struct ChapterImage {
    /// The chapter title this frame belongs to.
    pub title: String,
    /// The chapter start time this frame was grabbed at.
    pub start_time_secs: f64,
    /// Complete PNG file bytes for the frame.
    pub png: Vec<u8>,
}

/// Parse ffprobe-style chapters from a message's `Data` object. Entries
/// without a usable, non-negative `start_time` are skipped (ffprobe reports
/// `start_time` as a string, but tolerate numbers too).
pub fn parse_chapters(data: &Value) -> Vec<Chapter> {
    let Some(chapters) = data.get("chapters").and_then(Value::as_array) else {
        return Vec::new();
    };
    chapters
        .iter()
        .filter_map(|chapter| {
            let start_time = chapter["start_time"]
                .as_str()
                .and_then(|raw| raw.parse::<f64>().ok())
                .or_else(|| chapter["start_time"].as_f64())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)?;
            let title = chapter["tags"]["title"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            Some(Chapter {
                title,
                start_time_secs: start_time,
            })
        })
        .collect()
}

/// Grab one full-resolution PNG frame at each chapter's start time.
///
/// `-ss` before `-i` seeks the input directly instead of decoding from the
/// start. A chapter whose extraction fails is skipped and reported on
/// stderr; the remaining chapters still produce images. Fails only when no
/// chapter at all could be extracted.
pub async fn generate(media_path: &str, chapters: &[Chapter]) -> Result<Vec<ChapterImage>, String> {
    if media_path.is_empty() {
        return Err("media path must not be empty".to_string());
    }
    if media_path.starts_with('-') {
        return Err("media path must not start with '-' (potential option injection)".to_string());
    }
    if chapters.is_empty() {
        return Err("no chapters to extract".to_string());
    }

    let mut images = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        match extract_frame(media_path, chapter.start_time_secs).await {
            Ok(png) => images.push(ChapterImage {
                title: chapter.title.clone(),
                start_time_secs: chapter.start_time_secs,
                png,
            }),
            Err(reason) => eprintln!(
                "mktranscode: chapter image '{}' @ {:.3}s skipped ({reason})",
                chapter.title, chapter.start_time_secs
            ),
        }
    }

    if images.is_empty() {
        return Err(format!(
            "no chapter images could be extracted from '{media_path}'"
        ));
    }
    Ok(images)
}

/// One ffmpeg invocation: seek to `start_time_secs` and pipe out a single
/// PNG frame.
async fn extract_frame(media_path: &str, start_time_secs: f64) -> Result<Vec<u8>, String> {
    let timestamp = format!("{start_time_secs:.3}");
    let output = timeout(
        FFMPEG_TIMEOUT,
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                &timestamp,
                "-i",
                media_path,
                "-map",
                "0:v:0",
                "-frames:v",
                "1",
                "-c:v",
                "png",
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
    if output.stdout.is_empty() {
        return Err("ffmpeg produced no frame".to_string());
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ffprobe_style_chapters() {
        let data = json!({
            "chapters": [
                {"start_time": "0.000", "tags": {"title": "Chapter 1"}},
                {"start_time": "1234.500", "tags": {"title": "The One"}},
                {"start_time": 60.0, "tags": {}},
            ]
        });
        let chapters = parse_chapters(&data);
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0].title, "Chapter 1");
        assert_eq!(chapters[0].start_time_secs, 0.0);
        assert_eq!(chapters[1].start_time_secs, 1234.5);
        assert_eq!(chapters[2].title, "");
        assert_eq!(chapters[2].start_time_secs, 60.0);
    }

    #[test]
    fn skips_chapters_without_usable_start_time() {
        let data = json!({
            "chapters": [
                {"start_time": "not-a-number", "tags": {"title": "bad"}},
                {"start_time": "-5", "tags": {"title": "negative"}},
                {"tags": {"title": "missing"}},
                {"start_time": "10", "tags": {"title": "good"}},
            ]
        });
        let chapters = parse_chapters(&data);
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "good");
    }

    #[test]
    fn missing_chapters_key_yields_empty_list() {
        assert!(parse_chapters(&json!({})).is_empty());
        assert!(parse_chapters(&json!({"chapters": "nope"})).is_empty());
    }

    #[test]
    fn generate_rejects_invalid_inputs_without_spawning_ffmpeg() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let chapters = vec![Chapter {
            title: String::new(),
            start_time_secs: 0.0,
        }];

        let error = rt
            .block_on(generate("", &chapters))
            .expect_err("empty path should be rejected");
        assert!(error.contains("must not be empty"));

        let error = rt
            .block_on(generate("--help", &chapters))
            .expect_err("dash paths should be rejected");
        assert!(error.contains("option injection"));

        let error = rt
            .block_on(generate("/some/media.mkv", &[]))
            .expect_err("empty chapter list should be rejected");
        assert!(error.contains("no chapters"));
    }
}
