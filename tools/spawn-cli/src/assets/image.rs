//! Image decoding (PNG, JPEG), sRGB-correct mip generation and BC7/RGBA8
//! encoding into the cooked `SPNTEXR\0` payload (ADR-0015).

use std::io::Cursor;

use intel_tex_2::{RgbaSurface, bc7};
use spawn_assets::TextureEncoding;
use spawn_render::{
    MAX_TEXTURE_BYTES, MAX_TEXTURE_DIMENSION, TextureDescriptor, TextureFormat,
    full_mip_level_count, mip_extent,
};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
const JPEG_SIGNATURE: [u8; 3] = [0xff, 0xd8, 0xff];

/// Encoded image container, detected from the leading bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageContainer {
    Png,
    Jpeg,
}

impl ImageContainer {
    pub(crate) fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&PNG_SIGNATURE) {
            Some(Self::Png)
        } else if bytes.starts_with(&JPEG_SIGNATURE) {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

/// Decoded 8-bit RGBA image, rows top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Largest decoded image accepted: what one cooked texture level may hold.
const MAX_DECODED_BYTES: u64 = MAX_TEXTURE_BYTES;

fn check_extent(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!("image has an empty extent {width}x{height}"));
    }
    if width > MAX_TEXTURE_DIMENSION || height > MAX_TEXTURE_DIMENSION {
        return Err(format!(
            "image extent {width}x{height} exceeds the texture limit of {MAX_TEXTURE_DIMENSION}"
        ));
    }
    if u64::from(width) * u64::from(height) * 4 > MAX_DECODED_BYTES {
        return Err(format!(
            "image {width}x{height} decodes to more than {MAX_DECODED_BYTES} bytes"
        ));
    }
    Ok(())
}

/// Decodes a PNG or JPEG into RGBA8. Errors are reasons; the caller names the file.
pub(crate) fn decode_image(bytes: &[u8]) -> Result<(ImageContainer, RgbaImage), String> {
    match ImageContainer::detect(bytes) {
        Some(ImageContainer::Png) => decode_png(bytes).map(|image| (ImageContainer::Png, image)),
        Some(ImageContainer::Jpeg) => decode_jpeg(bytes).map(|image| (ImageContainer::Jpeg, image)),
        None => Err("not a PNG or JPEG image (unrecognized signature)".to_owned()),
    }
}

fn decode_png(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: usize::try_from(MAX_DECODED_BYTES).unwrap_or(usize::MAX),
    });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("PNG header: {error}"))?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    check_extent(width, height)?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG output size overflows".to_owned())?;
    let mut buffer = vec![0_u8; size];
    let frame = reader
        .next_frame(&mut buffer)
        .map_err(|error| format!("PNG data: {error}"))?;
    let data = buffer.get(..frame.buffer_size()).unwrap_or(&buffer);
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err("PNG palette was not expanded".to_owned());
        }
    };
    if frame.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "PNG bit depth {:?} was not normalized to 8 bits",
            frame.bit_depth
        ));
    }
    let pixel_count = (frame.width as usize) * (frame.height as usize);
    let row_bytes = frame.width as usize * channels;
    let mut pixels = Vec::with_capacity(pixel_count * 4);
    for row in 0..frame.height as usize {
        let start = row * frame.line_size;
        let line = data
            .get(start..start + row_bytes)
            .ok_or_else(|| "PNG frame is shorter than its extent".to_owned())?;
        for texel in line.chunks_exact(channels) {
            match *texel {
                [g] => pixels.extend_from_slice(&[g, g, g, 255]),
                [g, a] => pixels.extend_from_slice(&[g, g, g, a]),
                [r, g, b] => pixels.extend_from_slice(&[r, g, b, 255]),
                [r, g, b, a] => pixels.extend_from_slice(&[r, g, b, a]),
                _ => return Err("PNG texel has an unexpected channel count".to_owned()),
            }
        }
    }
    Ok(RgbaImage {
        width: frame.width,
        height: frame.height,
        pixels,
    })
}

fn decode_jpeg(bytes: &[u8]) -> Result<RgbaImage, String> {
    let max = MAX_TEXTURE_DIMENSION as usize;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(max)
        .set_max_height(max);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|error| format!("JPEG header: {error:?}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "JPEG header has no image information".to_owned())?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    check_extent(width, height)?;
    let pixels = decoder
        .decode()
        .map_err(|error| format!("JPEG data: {error:?}"))?;
    if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(format!(
            "JPEG decoded {} bytes for a {width}x{height} RGBA image",
            pixels.len()
        ));
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

fn srgb_to_linear(value: u8) -> f32 {
    let c = f32::from(value) / 255.0;
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> u8 {
    let c = value.clamp(0.0, 1.0);
    let encoded = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0 + 0.5) as u8
}

/// Halves `src` (`width`x`height`) with a 2x2 box filter that averages color in
/// linear light (the texels are sRGB) and alpha as stored. Odd edges reuse the
/// last row or column.
fn downsample_srgb(src: &[u8], width: u32, height: u32, lut: &[f32; 256]) -> Vec<u8> {
    let (dst_w, dst_h) = ((width / 2).max(1), (height / 2).max(1));
    let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 4);
    let texel = |x: u32, y: u32| -> [u8; 4] {
        let at = ((y.min(height - 1) * width + x.min(width - 1)) * 4) as usize;
        match src.get(at..at + 4) {
            Some(&[r, g, b, a]) => [r, g, b, a],
            _ => [0; 4],
        }
    };
    for y in 0..dst_h {
        for x in 0..dst_w {
            let quad = [
                texel(2 * x, 2 * y),
                texel(2 * x + 1, 2 * y),
                texel(2 * x, 2 * y + 1),
                texel(2 * x + 1, 2 * y + 1),
            ];
            for channel in 0..3 {
                let sum: f32 = quad
                    .iter()
                    .map(|t| lut.get(usize::from(t[channel])).copied().unwrap_or(0.0))
                    .sum();
                out.push(linear_to_srgb(sum * 0.25));
            }
            let alpha: u32 = quad.iter().map(|t| u32::from(t[3])).sum();
            out.push(((alpha + 2) / 4) as u8);
        }
    }
    out
}

/// The mip chain of `image` (level 0 first), or level 0 alone.
pub(crate) fn build_mips(image: &RgbaImage, generate_mipmaps: bool) -> Vec<RgbaImage> {
    let mut lut = [0.0_f32; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        *slot = srgb_to_linear(value as u8);
    }
    let count = if generate_mipmaps {
        full_mip_level_count(image.width, image.height)
    } else {
        1
    };
    let mut levels = vec![image.clone()];
    for level in 1..count {
        let Some(previous) = levels.last() else { break };
        let (width, height) = mip_extent(image.width, image.height, level);
        let pixels = downsample_srgb(&previous.pixels, previous.width, previous.height, &lut);
        levels.push(RgbaImage {
            width,
            height,
            pixels,
        });
    }
    levels
}

/// Copies `image` into a buffer padded to whole 4x4 blocks by repeating the
/// last row and column (block compressors read whole blocks).
fn pad_to_blocks(image: &RgbaImage) -> (u32, u32, Vec<u8>) {
    let (width, height) = (image.width.div_ceil(4) * 4, image.height.div_ceil(4) * 4);
    if width == image.width && height == image.height {
        return (width, height, image.pixels.clone());
    }
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let sy = y.min(image.height - 1);
        let row_start = (sy * image.width * 4) as usize;
        let row = image
            .pixels
            .get(row_start..row_start + image.width as usize * 4)
            .unwrap_or(&[]);
        out.extend_from_slice(row);
        let last = row.get(row.len().saturating_sub(4)..).unwrap_or(&[0; 4]);
        for _ in image.width..width {
            out.extend_from_slice(last);
        }
    }
    (width, height, out)
}

/// Encodes `levels` as a cooked sRGB color texture payload.
pub(crate) fn encode_color_texture(
    label: &str,
    levels: &[RgbaImage],
    encoding: TextureEncoding,
) -> Result<Vec<u8>, String> {
    let base = levels
        .first()
        .ok_or_else(|| "texture has no mip levels".to_owned())?;
    let (format, data) = match encoding {
        TextureEncoding::Rgba8 => {
            let mut data = Vec::new();
            for level in levels {
                data.extend_from_slice(&level.pixels);
            }
            (TextureFormat::Rgba8Srgb, data)
        }
        TextureEncoding::Bc7 => {
            let has_alpha = base.pixels.as_chunks::<4>().0.iter().any(|t| t[3] != 255);
            let settings = if has_alpha {
                bc7::alpha_basic_settings()
            } else {
                bc7::opaque_basic_settings()
            };
            let mut data = Vec::new();
            for level in levels {
                let (width, height, padded) = pad_to_blocks(level);
                let surface = RgbaSurface {
                    data: &padded,
                    width,
                    height,
                    stride: width * 4,
                };
                data.extend_from_slice(&bc7::compress_blocks(&settings, &surface));
            }
            (TextureFormat::Bc7Srgb, data)
        }
    };
    let mip_count = u32::try_from(levels.len()).map_err(|_| "too many mip levels".to_owned())?;
    TextureDescriptor::new(label, base.width, base.height, format, mip_count, &data)
        .encode_cooked()
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(data).unwrap();
        }
        out
    }

    #[test]
    fn decodes_png_color_types_to_rgba() {
        let rgb = png_bytes(2, 1, png::ColorType::Rgb, &[255, 0, 0, 0, 0, 255]);
        let (container, image) = decode_image(&rgb).unwrap();
        assert_eq!(container, ImageContainer::Png);
        assert_eq!(image.pixels, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        let gray = png_bytes(1, 1, png::ColorType::GrayscaleAlpha, &[9, 7]);
        assert_eq!(decode_image(&gray).unwrap().1.pixels, vec![9, 9, 9, 7]);
    }

    #[test]
    fn rejects_unknown_and_truncated_images() {
        assert!(decode_image(b"GIF89a").is_err());
        let rgb = png_bytes(4, 4, png::ColorType::Rgb, &[7; 48]);
        assert!(decode_image(&rgb[..rgb.len() - 20]).is_err());
        assert!(decode_image(&[0xff, 0xd8, 0xff, 0xe0, 0, 0]).is_err());
    }

    #[test]
    fn srgb_box_filter_averages_in_linear_light() {
        // Black and white average to linear 0.5, which is sRGB 188.
        let image = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 255, 255, 255, 255],
        };
        let mips = build_mips(&image, true);
        assert_eq!(mips.len(), 2);
        assert_eq!((mips[1].width, mips[1].height), (1, 1));
        assert_eq!(mips[1].pixels, vec![188, 188, 188, 255]);
        assert_eq!(build_mips(&image, false).len(), 1);
    }

    #[test]
    fn encodes_rgba8_and_bc7_payloads_that_decode() {
        let image = RgbaImage {
            width: 5,
            height: 3,
            pixels: [10_u8, 20, 30, 255].repeat(15),
        };
        let mips = build_mips(&image, true);
        assert_eq!(mips.len(), 3);
        for encoding in [TextureEncoding::Rgba8, TextureEncoding::Bc7] {
            let payload = encode_color_texture("t", &mips, encoding).unwrap();
            let decoded = TextureDescriptor::decode_cooked("t", &payload).unwrap();
            assert_eq!(
                (decoded.width, decoded.height, decoded.mip_level_count),
                (5, 3, 3)
            );
            let expected = match encoding {
                TextureEncoding::Rgba8 => TextureFormat::Rgba8Srgb,
                TextureEncoding::Bc7 => TextureFormat::Bc7Srgb,
            };
            assert_eq!(decoded.format, expected);
        }
    }

    #[test]
    fn rejects_oversized_extents_before_allocating() {
        assert!(check_extent(MAX_TEXTURE_DIMENSION + 1, 1).is_err());
        assert!(check_extent(0, 4).is_err());
        assert!(check_extent(MAX_TEXTURE_DIMENSION, MAX_TEXTURE_DIMENSION).is_err());
        assert!(check_extent(4096, 4096).is_ok());
    }
}
