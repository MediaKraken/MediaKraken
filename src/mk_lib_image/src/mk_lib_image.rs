use std::error::Error;
use std::path::Path;

pub async fn mk_image_file_resize(
    base_image_path: &str,
    image_save_path: &str,
    width: u32,
    height: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    if width == 0 || height == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "width and height must be greater than zero",
        )
        .into());
    }

    let image_data = image::open(base_image_path)?;

    let resized_image = if image_data.width() == width && image_data.height() == height {
        image_data
    } else {
        image_data.resize(width, height, image::imageops::FilterType::Lanczos3)
    };

    resized_image.save_with_format(image_save_path, image::ImageFormat::Png)?;

    Ok(())
}

pub async fn mk_image_file_thumb(image_save_path: &str) -> Result<(), Box<dyn Error>> {
    let img = image::open(image_save_path)?;
    let resized = img.resize(300, 200, image::imageops::FilterType::Lanczos3);
    let input_path = Path::new(image_save_path);
    let parent = input_path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Unable to determine parent directory",
        )
    })?;
    let stem = input_path
        .file_stem()
        .ok_or("missing file stem")?
        .to_string_lossy();
    let ext = input_path
        .extension()
        .ok_or("missing file extension")?
        .to_string_lossy();
    let thumb_path = parent.join(format!("{}_thumb.{}", stem, ext));
    resized.save(&thumb_path)?;
    Ok(())
}

/// JPEG quality for [`mk_image_file_resize_width`] output. Posters and
/// backdrops are opaque photographs shown at small sizes on constrained
/// devices (the Roku channel), so 85 is the sweet spot between file size
/// and visual quality.
const JPEG_QUALITY: u8 = 85;

/// Resizes `base_image_path` to `width` pixels wide, preserving the aspect
/// ratio, and saves the result as JPEG to `image_save_path`.
///
/// Returns `Ok(false)` when the source is already at most `width` pixels
/// wide — nothing is written in that case and the caller should serve the
/// original; `Ok(true)` when a resized JPEG was written. The parent
/// directory of `image_save_path` is created when missing.
///
/// Decoding, resizing and encoding are CPU-heavy, so they run on a blocking
/// thread (`spawn_blocking`) and the function is safe to call from async
/// handlers.
pub async fn mk_image_file_resize_width(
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
        let image_data = image::open(&base_image_path)?;
        if image_data.width() <= width {
            return Ok(false);
        }
        // Preserve the aspect ratio: scale the height by the same factor
        // as the width.
        let height = ((image_data.height() as f64 * width as f64) / image_data.width() as f64)
            .round()
            .max(1.0) as u32;
        let resized_image = image_data.resize(width, height, image::imageops::FilterType::Lanczos3);
        // JPEG carries no alpha channel: flatten to RGB (posters and
        // backdrops are opaque photographs anyway).
        let rgb_image = resized_image.to_rgb8();
        if let Some(parent) = Path::new(&image_save_path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::File::create(&image_save_path)?;
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, JPEG_QUALITY);
        encoder.encode_image(&rgb_image)?;
        Ok(true)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mk_image_file_resize_zero_width_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_resize("test.png", "out.png", 0, 100));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_resize_zero_height_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_resize("test.png", "out.png", 100, 0));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_resize_nonexistent_file_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_resize("nonexistent.png", "out.png", 100, 100));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_thumb_nonexistent_file_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_thumb("nonexistent.png"));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_thumb_no_parent() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_thumb("just_a_filename.png"));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_resize_width_resizes_preserving_aspect() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        // A 200x100 source resized to 100 wide must come out 100x50; the
        // output path also exercises the missing-parent-directory creation.
        image::DynamicImage::new_rgb8(200, 100)
            .save("resize_width_in.png")
            .unwrap();
        let result = rt.block_on(mk_image_file_resize_width(
            "resize_width_in.png",
            "resize_width_out/sub/out.jpg",
            100,
        ));
        assert!(result.unwrap());
        let output = image::open("resize_width_out/sub/out.jpg").unwrap();
        assert_eq!(output.width(), 100);
        assert_eq!(output.height(), 50);
        std::fs::remove_dir_all("resize_width_out").unwrap();
        std::fs::remove_file("resize_width_in.png").unwrap();
    }

    #[test]
    fn test_mk_image_file_resize_width_narrow_source_returns_false() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        // A source narrower than the target width is not upscaled: the
        // function reports false and writes nothing.
        image::DynamicImage::new_rgb8(50, 50)
            .save("resize_width_small_in.png")
            .unwrap();
        let result = rt.block_on(mk_image_file_resize_width(
            "resize_width_small_in.png",
            "resize_width_small_out.jpg",
            100,
        ));
        assert!(!result.unwrap());
        assert!(!Path::new("resize_width_small_out.jpg").exists());
        std::fs::remove_file("resize_width_small_in.png").unwrap();
    }

    #[test]
    fn test_mk_image_file_resize_width_zero_width_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_resize_width("test.png", "out.jpg", 0));
        assert!(result.is_err());
    }

    #[test]
    fn test_mk_image_file_resize_width_nonexistent_file_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(mk_image_file_resize_width(
            "resize_width_missing.png",
            "out.jpg",
            100,
        ));
        assert!(result.is_err());
    }
}
