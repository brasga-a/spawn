//! Asset identity: a UUID per asset (ADR-0015 decision 3) and asset kinds.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::{Builder, Uuid};

use crate::error::{AssetError, AssetErrorKind};

/// Stable identity of one asset.
///
/// Stored in the `.meta` sidecar next to the source file, so renames and
/// moves keep it; game data references assets by ID, never by path
/// (`SPN-INV-082`). Written as a lowercase hyphenated UUID
/// (`8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetId([u8; 16]);

impl AssetId {
    /// The ID with these 16 bytes (big-endian UUID byte order).
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// The ID's 16 bytes (big-endian UUID byte order).
    pub const fn to_bytes(self) -> [u8; 16] {
        self.0
    }

    /// Parses a hyphenated or simple UUID string (`AST-0007` otherwise).
    #[track_caller]
    pub fn parse(text: &str) -> Result<Self, AssetError> {
        Uuid::try_parse(text)
            .map(|uuid| Self(uuid.into_bytes()))
            .map_err(|error| {
                AssetError::new(AssetErrorKind::InvalidAssetId)
                    .with_detail(format!("`{text}` is not a UUID"))
                    .with_cause(&error)
            })
    }

    /// A new random-format (version 4) ID made from `entropy`.
    ///
    /// The bytes are a BLAKE3 hash of `entropy`, so callers pass data that is
    /// unique to the moment and place of creation (for example the source path,
    /// the time and the process ID). This keeps the runtime crates free of an
    /// operating-system randomness dependency.
    pub fn from_entropy(entropy: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key("spawn-assets 2026 asset id v4");
        hasher.update(entropy);
        Self(
            Builder::from_random_bytes(first_16(&hasher))
                .into_uuid()
                .into_bytes(),
        )
    }

    /// The ID of sub-asset `index` of kind `kind` produced by importing the
    /// asset `self` (for example the second texture embedded in a glTF file).
    ///
    /// Deterministic (a version 8 UUID from a BLAKE3 hash), so re-importing a
    /// source keeps the IDs of its sub-assets.
    pub fn derive(self, kind: AssetKind, index: u32) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key("spawn-assets 2026 sub-asset id v8");
        hasher.update(&self.0);
        hasher.update(&kind.to_wire().to_le_bytes());
        hasher.update(&index.to_le_bytes());
        Self(
            Builder::from_custom_bytes(first_16(&hasher))
                .into_uuid()
                .into_bytes(),
        )
    }
}

fn first_16(hasher: &blake3::Hasher) -> [u8; 16] {
    let hash = hasher.finalize();
    let mut bytes = [0_u8; 16];
    for (dst, src) in bytes.iter_mut().zip(hash.as_bytes()) {
        *dst = *src;
    }
    bytes
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&Uuid::from_bytes(self.0).hyphenated(), f)
    }
}

impl FromStr for AssetId {
    type Err = AssetError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Serialize for AssetId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for AssetId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Uuid::try_parse(&text)
            .map(|uuid| Self(uuid.into_bytes()))
            .map_err(|_| serde::de::Error::custom(format!("`{text}` is not a UUID")))
    }
}

/// What an asset is, recorded in every cooked file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum AssetKind {
    /// A texture with its mip chain (payload defined by `spawn-render`).
    Texture,
    /// A static mesh with its submeshes and materials (payload defined by
    /// `spawn-render`); its dependencies are the textures its materials use.
    Mesh,
}

impl AssetKind {
    /// Value stored in cooked file headers.
    pub const fn to_wire(self) -> u32 {
        match self {
            Self::Texture => 1,
            Self::Mesh => 2,
        }
    }

    /// The kind stored as `raw` in a cooked file header, if known.
    pub const fn from_wire(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Texture),
            2 => Some(Self::Mesh),
            _ => None,
        }
    }

    /// Lowercase name for diagnostics and catalogs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Mesh => "mesh",
        }
    }
}

impl fmt::Display for AssetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_hyphenated_lowercase() {
        let id = AssetId::parse("8C0A3B5E-6F1D-4C2A-9B7E-2D4F6A8C0E12").unwrap();
        assert_eq!(id.to_string(), "8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12");
        assert_eq!(AssetId::from_bytes(id.to_bytes()), id);
        assert_eq!(
            "8c0a3b5e6f1d4c2a9b7e2d4f6a8c0e12"
                .parse::<AssetId>()
                .unwrap(),
            id
        );
        let error = AssetId::parse("not-a-uuid").unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::InvalidAssetId);
    }

    #[test]
    fn entropy_ids_are_version_4_and_differ_by_input() {
        let a = AssetId::from_entropy(b"models/a.glb 1 2");
        let b = AssetId::from_entropy(b"models/a.glb 1 3");
        assert_ne!(a, b);
        let uuid = Uuid::from_bytes(a.to_bytes());
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.get_variant(), uuid::Variant::RFC4122);
    }

    #[test]
    fn derived_ids_are_deterministic_version_8_and_distinct() {
        let parent = AssetId::from_entropy(b"parent");
        let t0 = parent.derive(AssetKind::Texture, 0);
        assert_eq!(t0, parent.derive(AssetKind::Texture, 0));
        assert_ne!(t0, parent.derive(AssetKind::Texture, 1));
        assert_ne!(t0, parent.derive(AssetKind::Mesh, 0));
        assert_ne!(
            t0,
            AssetId::from_entropy(b"other").derive(AssetKind::Texture, 0)
        );
        assert_eq!(Uuid::from_bytes(t0.to_bytes()).get_version_num(), 8);
    }

    #[test]
    fn kinds_round_trip_through_wire_values() {
        for kind in [AssetKind::Texture, AssetKind::Mesh] {
            assert_eq!(AssetKind::from_wire(kind.to_wire()), Some(kind));
        }
        assert_eq!(AssetKind::from_wire(0), None);
        assert_eq!(AssetKind::from_wire(99), None);
    }
}
