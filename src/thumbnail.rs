use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Result, ensure};
use gpui_kit::RenderImage;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, Frame, ImageFormat, ImageReader, Limits};
use reqwest::{Client, Url};

const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Miniaturas acima deste tamanho são re-codificadas em JPEG 480×270 antes de ir ao `SQLite`.
const COMPACT_THRESHOLD: usize = 64 * 1024;
const MAX_WIDTH: u32 = 480;
const MAX_HEIGHT: u32 = 270;
const CACHE_JPEG_QUALITY: u8 = 82;

/// Baixa a miniatura, decodifica para `RenderImage` e devolve também os bytes compactos para cache.
pub async fn fetch(client: &Client, source: &str) -> Result<(Arc<RenderImage>, Vec<u8>)> {
    let url = Url::parse(source)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "Endereço de miniatura inválido."
    );
    let response = client.get(url).send().await?.error_for_status()?;
    let bytes = crate::http::read_bounded(response, MAX_BYTES, "Miniatura muito grande.").await?;
    tokio::task::spawn_blocking(move || decode_and_compact(bytes)).await?
}

/// Decodifica bytes já presentes no cache local do `SQLite`, sem acesso à rede.
pub async fn decode_cached(bytes: Vec<u8>) -> Result<Arc<RenderImage>> {
    tokio::task::spawn_blocking(move || decode(&bytes)).await?
}

fn decode_and_compact(bytes: Vec<u8>) -> Result<(Arc<RenderImage>, Vec<u8>)> {
    let cropped = decode_cropped(&bytes)?;
    let cached = if bytes.len() <= COMPACT_THRESHOLD {
        bytes
    } else {
        encode_jpeg(&cropped)
            .ok()
            .filter(|encoded| encoded.len() < bytes.len())
            .unwrap_or(bytes)
    };
    Ok((to_render_image(cropped), cached))
}

fn decode(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    Ok(to_render_image(decode_cropped(bytes)?))
}

fn decode_cropped(bytes: &[u8]) -> Result<DynamicImage> {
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
    let cropped = image.crop_imm(x, y, width, height);
    if width <= MAX_WIDTH && height <= MAX_HEIGHT {
        Ok(cropped)
    } else {
        Ok(cropped.thumbnail(MAX_WIDTH, MAX_HEIGHT))
    }
}

fn encode_jpeg(image: &DynamicImage) -> Result<Vec<u8>> {
    let rgb = image.to_rgb8();
    let mut out = Vec::with_capacity(24 * 1024);
    let mut encoder = JpegEncoder::new_with_quality(&mut out, CACHE_JPEG_QUALITY);
    encoder.encode_image(&rgb)?;
    Ok(out)
}

fn to_render_image(image: DynamicImage) -> Arc<RenderImage> {
    let mut pixels = image.into_rgba8();
    // GPUI uploads BGRA pixels to its texture atlas.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(pixels)]))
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

    #[test]
    fn compacts_large_thumbnails_into_cacheable_jpeg() -> Result<()> {
        // Smooth gradients with subtle detail: large as 720p PNG, tiny as 480×270 JPEG.
        let mut pixels = RgbaImage::new(1280, 720);
        for (x, y, pixel) in pixels.enumerate_pixels_mut() {
            let r = u8::try_from((x * 255 / 1280).wrapping_add((y / 8) % 19) & 0xFF).unwrap_or(0);
            let g = u8::try_from((y * 255 / 720).wrapping_add((x / 16) % 13) & 0xFF).unwrap_or(0);
            let b = u8::try_from(((x + y) / 10) & 0xFF).unwrap_or(0);
            *pixel = Rgba([r, g, b, 255]);
        }
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(pixels).write_to(&mut png, ImageFormat::Png)?;
        let raw = png.into_inner();
        let raw_len = raw.len();
        assert!(raw_len > COMPACT_THRESHOLD);

        let (render_img, cached) = decode_and_compact(raw)?;
        assert!(cached.len() < COMPACT_THRESHOLD);
        assert!(cached.len() < raw_len);
        assert_eq!(cached.get(..2), Some(&[0xFF, 0xD8][..]));
        assert_eq!(render_img.as_bytes(0).map(<[u8]>::len), Some(480 * 270 * 4));
        let roundtrip = decode(&cached)?;
        assert_eq!(roundtrip.as_bytes(0).map(<[u8]>::len), Some(480 * 270 * 4));
        Ok(())
    }
}
