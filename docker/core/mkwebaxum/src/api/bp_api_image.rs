//! On-the-fly resized images for memory-constrained clients (the Roku
//! channel).
//!
//! `GET /thumbs/{width}/{*path}` serves `metadata/{path}` resized to
//! `width` pixels wide (aspect preserved) as a JPEG, through libvips's
//! shrink-on-load thumbnail pipeline (`mk_lib_image_vips`). The Roku grid
//! (`basePosterSize` [240, 340]) and detail backdrop (1920x1080) decode
//! every image they load into RAM at full size — TMDB originals (posters
//! up to ~2000px, backdrops up to 3840px) are heavy on a Roku with
//! 128-256 MB of memory, so the catalog hands out device-sized URLs
//! instead. Resized variants are cached on disk under `thumbs_cache/`, so
//! each (path, width) pair is decoded exactly once; a cached variant older
//! than its source (re-downloaded artwork) is regenerated.
//!
//! The route is unauthenticated like the `/metadata` and `/static` mounts
//! it sits beside: roSGNode's `Poster`/`PosterGrid` fetches images with its
//! own internal HTTP client, which does not send the session cookie. The
//! underlying files are already public under `/metadata`, so resizing them
//! leaks nothing new.

use axum::extract::Path as AxumPath;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Directory the resized variants are cached in, relative to the app's
/// working directory (the same convention as the `metadata` ServeDir
/// mount). Created on the first cache miss.
const THUMB_CACHE_DIR: &str = "thumbs_cache";

/// The image tree `/thumbs/{width}/{path}` maps onto (the `/metadata`
/// ServeDir mount).
const METADATA_DIR: &str = "metadata";

/// Bounds on the width a client may request.
const MIN_THUMB_WIDTH: u32 = 32;
const MAX_THUMB_WIDTH: u32 = 1920;

/// Cache lifetime for the resized variants, same as the `/metadata` mount.
const THUMB_CACHE_CONTROL: &str = "public, max-age=3600";

/// Poster width the catalog hands out. The Roku grid's `basePosterSize` is
/// [240, 340] and the detail `Poster`'s `loadWidth` is 300; 512 covers both
/// with headroom and keeps the decoded bitmap around 1 MB.
pub const POSTER_THUMB_WIDTH: u32 = 512;

/// Backdrop width the catalog hands out: the Roku detail view renders the
/// backdrop at 1920x1080 (`loadWidth` 1920).
pub const BACKDROP_THUMB_WIDTH: u32 = 1920;

/// `GET /thumbs/{width}/{path}`: `metadata/{path}` resized to `width`
/// pixels wide (aspect preserved), served as a JPEG.
///
/// Answers 400 when `width` is outside [32, 1920] and 404 when the path has
/// traversal segments or the source file does not exist. A source already
/// narrower than `width` is served as-is (no upscaling).
pub async fn api_image_thumbed(
    AxumPath((width, path)): AxumPath<(u32, String)>,
) -> impl IntoResponse {
    if !(MIN_THUMB_WIDTH..=MAX_THUMB_WIDTH).contains(&width) {
        return (StatusCode::BAD_REQUEST, "width out of range").into_response();
    }

    // Sanitize the relative path the way ServeDir does: no empty segments
    // (leading/trailing/double slashes) and no "." or ".." — the wildcard
    // arrives percent-decoded, so encoded traversal is caught too.
    let segments: Vec<&str> = path.split('/').collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let joined = segments.join("/");
    let source = format!("{METADATA_DIR}/{joined}");
    let cached = format!("{THUMB_CACHE_DIR}/{width}/{joined}");

    let Ok(source_meta) = tokio::fs::metadata(&source).await else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };

    // Fresh cached variant: serve it without touching the original. A
    // source newer than its cached variant means the artwork was replaced
    // (re-download), so the variant has to be regenerated.
    if let Ok(cached_meta) = tokio::fs::metadata(&cached).await
        && let Ok(cached_mtime) = cached_meta.modified()
        && let Ok(source_mtime) = source_meta.modified()
        && cached_mtime >= source_mtime
    {
        return respond_file(&cached, "image/jpeg").await;
    }

    // Cache miss or stale: regenerate on a blocking thread (the library
    // function does the decode itself). Written to a unique temp path and
    // renamed into place, so concurrent readers never see a half-written
    // JPEG. The temp name ends in `.jpg`: the libvips engine picks its
    // encoder from the extension, and the cache always holds JPEG (it is
    // served as `image/jpeg` regardless of the source's extension).
    let temp = format!("{cached}.{}.tmp.jpg", uuid::Uuid::now_v7().as_simple());
    match mk_lib_image::mk_lib_image_vips::mk_lib_image_resize_width_vips(&source, &temp, width)
        .await
    {
        Ok(true) => {
            if tokio::fs::rename(&temp, &cached).await.is_ok() {
                return respond_file(&cached, "image/jpeg").await;
            }
            tracing::warn!(cached = %cached, "api_image_thumbed: cache rename failed");
            let _ = tokio::fs::remove_file(&temp).await;
        }
        // The source is already narrower than the requested width: fall
        // through and serve the original (small by definition).
        Ok(false) => {}
        Err(error) => {
            tracing::error!(%error, source = %source, "api_image_thumbed: resize failed");
            let _ = tokio::fs::remove_file(&temp).await;
        }
    }

    // No usable variant: serve the original file (also the answer for
    // sources narrower than the target and for undecodable files that
    // still exist on disk).
    respond_file(&source, content_type_for(&source)).await
}

/// Reads `path` and serves it with the given content type and the same
/// cache lifetime as the `/metadata` mount. 404 when unreadable (a race
/// with a concurrent delete, since callers stat first).
async fn respond_file(path: &str, content_type: &'static str) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, THUMB_CACHE_CONTROL),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, path = %path, "api_image_thumbed: read failed");
            (StatusCode::NOT_FOUND, "not found").into_response()
        }
    }
}

/// The content type for a source file, by extension. TMDB artwork is JPEG;
/// the fallback keeps a mislabeled image viewable instead of guessing wrong.
fn content_type_for(path: &str) -> &'static str {
    match std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        _ => "image/jpeg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_for_maps_known_extensions() {
        assert_eq!(content_type_for("metadata/image/Movie/x.jpg"), "image/jpeg");
        assert_eq!(
            content_type_for("metadata/image/Movie/x.JPEG"),
            "image/jpeg"
        );
        assert_eq!(content_type_for("metadata/image/Movie/x.png"), "image/png");
        assert_eq!(
            content_type_for("metadata/image/Movie/x.webp"),
            "image/webp"
        );
        // Unknown and missing extensions fall back to JPEG.
        assert_eq!(content_type_for("metadata/image/Movie/x"), "image/jpeg");
    }
}
