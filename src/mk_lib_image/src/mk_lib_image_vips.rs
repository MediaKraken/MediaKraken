//! libvips-backed image resizing (the `vips` crate, houseme/vips-rs).
//!
//! Same job as [`crate::mk_lib_image::mk_image_file_resize_width`] but
//! through libvips's shrink-on-load thumbnail pipeline: large posters and
//! backdrops decode and downscale in one pass, which is substantially
//! faster with much lower peak memory than the pure-Rust `image` path.
//! The output format follows the save path's extension (JPEG uses
//! libvips's default quality of 85, matching the `image` path's
//! [`JPEG_QUALITY`](crate::mk_lib_image) constant).
//!
//! System requirements: the native `libvips` library — build time needs
//! `pkg-config` plus the development package (`libvips-dev` on Debian,
//! `vips-dev` on Alpine), and the runtime image needs the shared library.

use std::error::Error;
use std::path::Path;
use vips::{VipsImage, VipsSize};

/// Resizes `base_image_path` to `width` pixels wide via libvips, preserving
/// the aspect ratio, and writes the result to `image_save_path`.
///
/// Returns `Ok(false)` when the source is already at most `width` pixels
/// wide — nothing is written in that case and the caller should serve the
/// original; `Ok(true)` when a resized image was written. Same contract as
/// [`crate::mk_lib_image::mk_image_file_resize_width`], different engine.
/// The parent directory of `image_save_path` is created when missing.
///
/// Decoding, resizing and encoding are CPU-heavy, so they run on a blocking
/// thread (`spawn_blocking`) and the function is safe to call from async
/// handlers.
pub async fn mk_lib_image_resize_width_vips(
    base_image_path: &str,
    image_save_path: &str,
    width: u32,
) -> Result<bool, Box<dyn Error + Send + Sync>> {
    if width == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "width must be greater than zero",
        )
        .into());
    }

    let base_image_path = base_image_path.to_string();
    let image_save_path = image_save_path.to_string();
    tokio::task::spawn_blocking(move || {
        // Process-wide libvips initialization; idempotent and thread-safe
        // (a repeat call returns immediately once the library is up).
        vips::init(Some("mk_lib_image"))?;

        // Header-only load: read the source dimensions without decoding
        // pixels, so an already-small source short-circuits before any
        // real work.
        let source = VipsImage::from_file(&base_image_path)?;
        if source.width() <= width {
            return Ok(false);
        }

        // Preserve the aspect ratio: scale the height by the same factor
        // as the width (same computation as the `image` path).
        let height = ((source.height() as f64 * width as f64) / source.width() as f64)
            .round()
            .max(1.0) as u32;

        // Shrink-on-load thumbnail: vips_thumbnail decodes and downscales
        // in one pass. VIPS_SIZE_DOWN never enlarges; the source is wider
        // than the target here, so it always scales.
        let resized =
            VipsImage::thumbnail_file(&base_image_path, width, height, VipsSize::VIPS_SIZE_DOWN)?;

        if let Some(parent) = Path::new(&image_save_path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        resized.write_to_file(&image_save_path)?;
        Ok(true)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a source PNG with the `image` crate, resize it through
    /// libvips, and verify the output dimensions, the aspect-ratio
    /// preservation, and the already-small-source contract.
    #[tokio::test]
    async fn resizes_to_width_and_skips_small_sources() {
        let dir = std::env::temp_dir().join(format!(
            "mk_lib_image_vips_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // 64x32 source (2:1): a 32-pixel-wide resize must produce 32x16.
        let source = dir.join("source.png");
        let rgba = image::RgbaImage::from_pixel(64, 32, image::Rgba([10, 20, 30, 255]));
        rgba.save(&source).unwrap();
        let output = dir.join("resized.jpg");
        let resized =
            mk_lib_image_resize_width_vips(source.to_str().unwrap(), output.to_str().unwrap(), 32)
                .await
                .unwrap();
        assert!(resized, "a 64px-wide source must resize to 32px");
        let output_image = image::open(&output).unwrap();
        assert_eq!(output_image.width(), 32);
        assert_eq!(output_image.height(), 16);

        // An 8px source against a 32px target: nothing is written.
        let small = dir.join("small.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]))
            .save(&small)
            .unwrap();
        let skipped = dir.join("skipped.png");
        let resized =
            mk_lib_image_resize_width_vips(small.to_str().unwrap(), skipped.to_str().unwrap(), 32)
                .await
                .unwrap();
        assert!(!resized);
        assert!(!skipped.exists());

        // A zero width is rejected before any file work.
        let error =
            mk_lib_image_resize_width_vips(source.to_str().unwrap(), output.to_str().unwrap(), 0)
                .await
                .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("width must be greater than zero")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
