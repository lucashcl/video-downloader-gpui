use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Result, ensure};
use gpui_kit::RenderImage;
use image::{Frame, ImageFormat, ImageReader, Limits};
use reqwest::{Client, Url};

const MAX_BYTES: usize = 2 * 1024 * 1024;

pub async fn load(client: &Client, source: &str) -> Result<Arc<RenderImage>> {
    let url = Url::parse(source)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "Endereço de miniatura inválido."
    );
    let mut response = client.get(url).send().await?.error_for_status()?;
    ensure!(
        response
            .content_length()
            .is_none_or(|len| len <= MAX_BYTES as u64),
        "Miniatura muito grande."
    );
    let capacity = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map_or(0, |len| len.min(MAX_BYTES));
    let mut bytes = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_BYTES - bytes.len(),
            "Miniatura muito grande."
        );
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || decode(&bytes)).await?
}

fn decode(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
        ),
        "Formato de miniatura incompatível."
    );
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);

    let image = reader.decode()?;
    ensure!(
        image.width() > 0 && image.height() > 0,
        "Miniatura sem dimensões válidas."
    );
    let (x, y, width, height) = crop_16_9(image.width(), image.height());
    // Cropping here, rather than relying on the layout, removes the letterbox bars that
    // 4:3 thumbnails (such as YouTube's hqdefault) carry around 16:9 videos.
    let mut pixels = image
        .crop_imm(x, y, width, height)
        .thumbnail(480, 270)
        .into_rgba8();
    // GPUI uploads BGRA pixels to its texture atlas.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(pixels)])))
}

/// Recorte central com proporção 16:9: `(x, y, largura, altura)`.
fn crop_16_9(width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (w, h) = (u64::from(width), u64::from(height));
    if w * 9 > h * 16 {
        let cropped = u32::try_from(h * 16 / 9).unwrap_or(width).max(1).min(width);
        (width.saturating_sub(cropped) / 2, 0, cropped, height)
    } else {
        let cropped = u32::try_from(w * 9 / 16)
            .unwrap_or(height)
            .max(1)
            .min(height);
        (0, height.saturating_sub(cropped) / 2, width, cropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgba, RgbaImage};

    #[test]
    fn decodes_and_resizes_thumbnails_for_gpui() -> Result<()> {
        let pixels = RgbaImage::from_pixel(640, 360, Rgba([255, 10, 20, 255]));
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(pixels).write_to(&mut png, ImageFormat::Png)?;
        let image = decode(png.get_ref())?;
        assert_eq!(image.as_bytes(0).map(<[u8]>::len), Some(480 * 270 * 4));
        assert_eq!(
            image.as_bytes(0).and_then(|pixels| pixels.get(..4)),
            Some(&[20, 10, 255, 255][..])
        );
        assert!(decode(b"<html>Missing image</html>").is_err());
        Ok(())
    }

    #[test]
    fn crops_letterboxed_thumbnails_to_16_9() -> Result<()> {
        assert_eq!(crop_16_9(480, 360), (0, 45, 480, 270));
        assert_eq!(crop_16_9(1000, 270), (260, 0, 480, 270));
        assert_eq!(crop_16_9(1280, 720), (0, 0, 1280, 720));
        assert_eq!(crop_16_9(0, 0), (0, 0, 0, 0));

        // A 4:3 frame with black bars above and below a red 16:9 picture.
        let mut pixels = RgbaImage::from_pixel(480, 360, Rgba([0, 0, 0, 255]));
        for y in 45..315 {
            for x in 0..480 {
                pixels.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(pixels).write_to(&mut png, ImageFormat::Png)?;
        let image = decode(png.get_ref())?;
        let bytes = image.as_bytes(0).unwrap_or_default();
        assert_eq!(bytes.len(), 480 * 270 * 4);
        // First and last rows are red (BGRA), not black.
        assert_eq!(bytes.get(..4), Some(&[0, 0, 255, 255][..]));
        assert_eq!(bytes.get(bytes.len() - 4..), Some(&[0, 0, 255, 255][..]));
        Ok(())
    }
}
