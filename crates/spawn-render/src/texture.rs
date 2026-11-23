//! Sampled 2D texture formats, upload descriptors, and the versioned cooked
//! texture payload (`SPNTEXR\0`, ADR-0015 decision 5).
//!
//! Always compiled (`default-features = false`), GPU-free, `#![forbid(unsafe_code)]`,
//! and `#![deny(clippy::indexing_slicing)]`. Cooked payloads are untrusted: every
//! size is checked before it is used and decoding borrows the input without
//! copying pixel data (`SPN-INV-034`).
//!
//! Cooked texture layout (little-endian, `32`-byte header, then the mip chain):
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 8 | magic `SPNTEXR\0` |
//! | 8 | 4 | format version ([`TEXTURE_FORMAT_VERSION`]) |
//! | 12 | 4 | [`TextureFormat`] wire value |
//! | 16 | 4 | width in texels |
//! | 20 | 4 | height in texels |
//! | 24 | 4 | mip level count |
//! | 28 | 4 | reserved, zero |
//! | 32 | … | mip levels `0..count`, tightly packed, largest first |

#![forbid(unsafe_code)]
#![deny(clippy::indexing_slicing)]

use std::fmt;

use crate::error::{RenderError, RenderErrorKind};

/// Magic bytes of a cooked texture payload.
pub const TEXTURE_MAGIC: [u8; 8] = *b"SPNTEXR\0";

/// Current cooked texture payload version.
pub const TEXTURE_FORMAT_VERSION: u32 = 1;

/// Largest texture width or height accepted (`16384`, the Vulkan 1.3
/// `maxImageDimension2D` most desktop GPUs report).
pub const MAX_TEXTURE_DIMENSION: u32 = 16_384;

/// Most mip levels a texture can have (`log2(16384) + 1`).
pub const MAX_TEXTURE_MIP_LEVELS: u32 = 15;

/// Largest mip chain accepted, in bytes (`256 MiB`; `SPN-INV-034`).
pub const MAX_TEXTURE_BYTES: u64 = 256 * 1024 * 1024;

const TEXTURE_HEADER_BYTES: usize = 32;

/// GPU format of a sampled texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextureFormat {
    /// 8-bit linear RGBA (`R8G8B8A8_UNORM`): masks, normal maps, debugging.
    Rgba8Unorm,
    /// 8-bit sRGB-encoded RGBA (`R8G8B8A8_SRGB`): uncompressed color.
    Rgba8Srgb,
    /// BC7 blocks, linear (`BC7_UNORM_BLOCK`).
    Bc7Unorm,
    /// BC7 blocks, sRGB-encoded (`BC7_SRGB_BLOCK`): compressed color (ADR-0015).
    Bc7Srgb,
}

impl TextureFormat {
    const fn to_wire(self) -> u32 {
        match self {
            Self::Rgba8Unorm => 1,
            Self::Rgba8Srgb => 2,
            Self::Bc7Unorm => 3,
            Self::Bc7Srgb => 4,
        }
    }

    const fn from_wire(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Rgba8Unorm),
            2 => Some(Self::Rgba8Srgb),
            3 => Some(Self::Bc7Unorm),
            4 => Some(Self::Bc7Srgb),
            _ => None,
        }
    }

    /// Width and height of one block in texels (`1` for uncompressed formats).
    pub const fn block_extent(self) -> u32 {
        match self {
            Self::Rgba8Unorm | Self::Rgba8Srgb => 1,
            Self::Bc7Unorm | Self::Bc7Srgb => 4,
        }
    }

    /// Bytes per block (per texel for uncompressed formats).
    pub const fn block_bytes(self) -> u32 {
        match self {
            Self::Rgba8Unorm | Self::Rgba8Srgb => 4,
            Self::Bc7Unorm | Self::Bc7Srgb => 16,
        }
    }

    /// Whether the GPU decodes texels from sRGB when sampling.
    pub const fn is_srgb(self) -> bool {
        matches!(self, Self::Rgba8Srgb | Self::Bc7Srgb)
    }

    /// Whether the format is block-compressed (needs `textureCompressionBC`).
    pub const fn is_block_compressed(self) -> bool {
        matches!(self, Self::Bc7Unorm | Self::Bc7Srgb)
    }

    /// Byte size of one `width x height` level (whole blocks).
    pub const fn level_bytes(self, width: u32, height: u32) -> u64 {
        let block = self.block_extent();
        let blocks_x = width.div_ceil(block) as u64;
        let blocks_y = height.div_ceil(block) as u64;
        blocks_x * blocks_y * self.block_bytes() as u64
    }

    /// Stable name for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rgba8Unorm => "Rgba8Unorm",
            Self::Rgba8Srgb => "Rgba8Srgb",
            Self::Bc7Unorm => "Bc7Unorm",
            Self::Bc7Srgb => "Bc7Srgb",
        }
    }
}

impl fmt::Display for TextureFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Number of levels in a full mip chain for `width x height` (down to `1x1`).
pub const fn full_mip_level_count(width: u32, height: u32) -> u32 {
    let largest = if width > height { width } else { height };
    if largest == 0 {
        0
    } else {
        u32::BITS - largest.leading_zeros()
    }
}

/// Extent of mip `level` of a `width x height` texture (never below `1`).
pub const fn mip_extent(width: u32, height: u32, level: u32) -> (u32, u32) {
    let w = if level >= u32::BITS {
        0
    } else {
        width >> level
    };
    let h = if level >= u32::BITS {
        0
    } else {
        height >> level
    };
    (if w == 0 { 1 } else { w }, if h == 0 { 1 } else { h })
}

/// Location and size of one mip level inside [`TextureDescriptor::data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MipLevel {
    /// Level index (`0` is the full-size image).
    pub level: u32,
    /// Width in texels.
    pub width: u32,
    /// Height in texels.
    pub height: u32,
    /// Byte offset in the packed mip chain.
    pub offset: u64,
    /// Byte size (whole blocks).
    pub bytes: u64,
}

/// CPU-side sampled 2D texture upload descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDescriptor<'a> {
    /// Debug label attached via `VK_EXT_debug_utils` (`spawn.texture.<label>`).
    pub label: &'a str,
    /// Width of level 0 in texels (`1..=MAX_TEXTURE_DIMENSION`).
    pub width: u32,
    /// Height of level 0 in texels (`1..=MAX_TEXTURE_DIMENSION`).
    pub height: u32,
    /// GPU format of every level.
    pub format: TextureFormat,
    /// Number of mip levels (`1..=full_mip_level_count(width, height)`).
    pub mip_level_count: u32,
    /// Every level, tightly packed, level 0 first (see [`TextureDescriptor::mip_levels`]).
    pub data: &'a [u8],
}

impl<'a> TextureDescriptor<'a> {
    /// Creates a texture upload descriptor.
    pub const fn new(
        label: &'a str,
        width: u32,
        height: u32,
        format: TextureFormat,
        mip_level_count: u32,
        data: &'a [u8],
    ) -> Self {
        Self {
            label,
            width,
            height,
            format,
            mip_level_count,
            data,
        }
    }

    /// Validates extent, level count and data size before any allocation
    /// (`REND-0014`) and returns the layout of every level.
    #[track_caller]
    pub fn mip_levels(&self) -> Result<Vec<MipLevel>, RenderError> {
        let invalid = |detail: String| {
            RenderError::new(RenderErrorKind::InvalidResourceDescriptor)
                .with_detail(format!("texture `{}`: {detail}", self.label))
        };
        if self.width == 0
            || self.height == 0
            || self.width > MAX_TEXTURE_DIMENSION
            || self.height > MAX_TEXTURE_DIMENSION
        {
            return Err(invalid(format!(
                "extent {}x{} must be within 1..={MAX_TEXTURE_DIMENSION}",
                self.width, self.height
            )));
        }
        let full = full_mip_level_count(self.width, self.height);
        if self.mip_level_count == 0 || self.mip_level_count > full {
            return Err(invalid(format!(
                "mip level count {} must be within 1..={full} for {}x{}",
                self.mip_level_count, self.width, self.height
            )));
        }
        let mut levels = Vec::with_capacity(self.mip_level_count as usize);
        let mut offset = 0_u64;
        for level in 0..self.mip_level_count {
            let (width, height) = mip_extent(self.width, self.height, level);
            let bytes = self.format.level_bytes(width, height);
            levels.push(MipLevel {
                level,
                width,
                height,
                offset,
                bytes,
            });
            offset += bytes;
        }
        if offset > MAX_TEXTURE_BYTES {
            return Err(invalid(format!(
                "mip chain of {offset} bytes exceeds {MAX_TEXTURE_BYTES}"
            )));
        }
        if self.data.len() as u64 != offset {
            return Err(invalid(format!(
                "{} {}x{} with {} level(s) needs {offset} bytes, data has {}",
                self.format,
                self.width,
                self.height,
                self.mip_level_count,
                self.data.len()
            )));
        }
        Ok(levels)
    }

    /// Encodes this texture as a cooked `SPNTEXR\0` payload.
    #[track_caller]
    pub fn encode_cooked(&self) -> Result<Vec<u8>, RenderError> {
        self.mip_levels()?;
        let mut out = Vec::with_capacity(TEXTURE_HEADER_BYTES + self.data.len());
        out.extend_from_slice(&TEXTURE_MAGIC);
        out.extend_from_slice(&TEXTURE_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.format.to_wire().to_le_bytes());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.mip_level_count.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out.extend_from_slice(self.data);
        Ok(out)
    }

    /// Decodes and validates a cooked `SPNTEXR\0` payload, borrowing its texel
    /// data (`REND-0016` on any corruption). `label` names the texture in
    /// errors and debug labels.
    #[track_caller]
    pub fn decode_cooked(label: &'a str, bytes: &'a [u8]) -> Result<Self, RenderError> {
        let corrupt = |detail: String| {
            RenderError::new(RenderErrorKind::InvalidCookedAsset)
                .with_detail(format!("cooked texture `{label}`: {detail}"))
        };
        let header = bytes
            .get(..TEXTURE_HEADER_BYTES)
            .ok_or_else(|| corrupt(format!("truncated header ({} bytes)", bytes.len())))?;
        let word = |index: usize| -> u32 {
            let start = 8 + index * 4;
            header
                .get(start..start + 4)
                .and_then(|b| b.try_into().ok())
                .map_or(0, u32::from_le_bytes)
        };
        if header.get(..8) != Some(&TEXTURE_MAGIC[..]) {
            return Err(corrupt("bad magic (expected `SPNTEXR\\0`)".to_owned()));
        }
        let version = word(0);
        if version != TEXTURE_FORMAT_VERSION {
            return Err(corrupt(format!(
                "unsupported version {version} (expected {TEXTURE_FORMAT_VERSION})"
            )));
        }
        let format = TextureFormat::from_wire(word(1))
            .ok_or_else(|| corrupt(format!("unknown texture format {}", word(1))))?;
        if word(5) != 0 {
            return Err(corrupt("reserved header word must be zero".to_owned()));
        }
        let descriptor = Self {
            label,
            width: word(2),
            height: word(3),
            format,
            mip_level_count: word(4),
            data: bytes.get(TEXTURE_HEADER_BYTES..).unwrap_or(&[]),
        };
        descriptor
            .mip_levels()
            .map_err(|error| corrupt(error.detail().unwrap_or_default().to_owned()))?;
        Ok(descriptor)
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn mip_math_matches_vulkan_rules() {
        assert_eq!(full_mip_level_count(1, 1), 1);
        assert_eq!(full_mip_level_count(256, 64), 9);
        assert_eq!(full_mip_level_count(300, 5), 9);
        assert_eq!(full_mip_level_count(16_384, 16_384), MAX_TEXTURE_MIP_LEVELS);
        assert_eq!(mip_extent(300, 5, 0), (300, 5));
        assert_eq!(mip_extent(300, 5, 3), (37, 1));
        assert_eq!(mip_extent(300, 5, 8), (1, 1));
        assert_eq!(mip_extent(4, 4, 40), (1, 1));
        assert_eq!(TextureFormat::Rgba8Srgb.level_bytes(3, 2), 24);
        assert_eq!(TextureFormat::Bc7Srgb.level_bytes(1, 1), 16);
        assert_eq!(TextureFormat::Bc7Srgb.level_bytes(5, 8), 64);
    }

    #[test]
    fn validates_layouts_and_round_trips_cooked_payloads() {
        // 8x4 RGBA8 with 4 levels: 8x4 (128) + 4x2 (32) + 2x1 (8) + 1x1 (4).
        let data: Vec<u8> = (0..172).map(|i| i as u8).collect();
        let texture = TextureDescriptor::new("t", 8, 4, TextureFormat::Rgba8Srgb, 4, &data);
        let levels = texture.mip_levels().unwrap();
        let summary: Vec<_> = levels
            .iter()
            .map(|l| (l.width, l.height, l.offset, l.bytes))
            .collect();
        assert_eq!(
            summary,
            [
                (8, 4, 0, 128),
                (4, 2, 128, 32),
                (2, 1, 160, 8),
                (1, 1, 168, 4)
            ]
        );

        let cooked = texture.encode_cooked().unwrap();
        assert_eq!(cooked.len(), 32 + 172);
        let decoded = TextureDescriptor::decode_cooked("t", &cooked).unwrap();
        assert_eq!(decoded, texture);

        // BC7 5x5 with 3 levels: 2x2 blocks (64) + 1 block + 1 block.
        let bc7 = vec![0_u8; 96];
        let texture = TextureDescriptor::new("b", 5, 5, TextureFormat::Bc7Srgb, 3, &bc7);
        assert_eq!(texture.mip_levels().unwrap().len(), 3);
    }

    #[test]
    fn rejects_invalid_descriptors_and_corrupt_payloads() {
        let data = vec![0_u8; 16];
        for (w, h, mips, len) in [
            (0, 2, 1, 0),
            (2, 2, 0, 16),
            (2, 2, 3, 20),
            (2, 2, 1, 15),
            (20_000, 1, 1, 16),
        ] {
            let texture = TextureDescriptor::new(
                "bad",
                w,
                h,
                TextureFormat::Rgba8Unorm,
                mips,
                &data[..len.min(16)],
            );
            let error = texture.mip_levels().unwrap_err();
            assert_eq!(
                error.kind(),
                RenderErrorKind::InvalidResourceDescriptor,
                "{w}x{h} {mips} {len}"
            );
        }

        let good = TextureDescriptor::new("t", 2, 2, TextureFormat::Rgba8Unorm, 1, &data)
            .encode_cooked()
            .unwrap();
        let mut cases: Vec<Vec<u8>> = Vec::new();
        cases.push(good[..31].to_vec());
        let mut bad = good.clone();
        bad[0] = b'X';
        cases.push(bad);
        let mut bad = good.clone();
        bad[8] = 2;
        cases.push(bad);
        let mut bad = good.clone();
        bad[12] = 99;
        cases.push(bad);
        let mut bad = good.clone();
        bad[28] = 1;
        cases.push(bad);
        cases.push(good[..good.len() - 1].to_vec());
        let mut longer = good.clone();
        longer.push(0);
        cases.push(longer);
        for case in cases {
            let error = TextureDescriptor::decode_cooked("t", &case).unwrap_err();
            assert_eq!(error.kind(), RenderErrorKind::InvalidCookedAsset);
            assert!(error.detail().unwrap().starts_with("cooked texture `t`"));
        }
    }

    proptest! {
        #[test]
        fn decoding_arbitrary_payloads_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = TextureDescriptor::decode_cooked("fuzz", &bytes);
        }

        #[test]
        fn decoding_huge_declared_extents_never_allocates_or_panics(
            w in any::<u32>(), h in any::<u32>(), mips in any::<u32>(), format in 0_u32..6,
        ) {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&TEXTURE_MAGIC);
            for word in [TEXTURE_FORMAT_VERSION, format, w, h, mips, 0] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes.extend_from_slice(&[0; 64]);
            let _ = TextureDescriptor::decode_cooked("fuzz", &bytes);
        }
    }
}
