//! `.meta` sidecar files (ADR-0015 decision 3, ADR-0013): asset identity and
//! import settings, stored as RON next to each source file and committed with it.

use serde::{Deserialize, Serialize};

use crate::error::{AssetError, AssetErrorKind};
use crate::id::AssetId;

/// Current `.meta` format version.
pub const META_VERSION: u32 = 1;

/// Suffix of a sidecar file (`crate.glb` → `crate.glb.meta`).
pub const META_EXTENSION: &str = ".meta";

/// Largest `.meta` file accepted, in bytes.
pub const MAX_META_BYTES: usize = 64 * 1024;

/// Contents of a `.meta` sidecar.
///
/// ```ron
/// (
///     version: 1,
///     id: "8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12",
///     importer: Gltf((
///         texture_encoding: Bc7,
///         generate_mipmaps: true,
///     )),
/// )
/// ```
///
/// Every field is required and unknown fields are errors (`SPN-INV-080`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetMeta {
    /// Format version; must equal [`META_VERSION`].
    pub version: u32,
    /// Identity of the asset imported from the source file.
    pub id: AssetId,
    /// Which importer runs and its settings.
    pub importer: ImporterSettings,
}

/// Importer selection and settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub enum ImporterSettings {
    /// glTF 2.0 (`.gltf` / `.glb`) scene: one mesh asset plus one texture
    /// asset per image its materials use.
    Gltf(GltfImportSettings),
}

/// Settings of the glTF importer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GltfImportSettings {
    /// GPU encoding of the textures the materials use.
    pub texture_encoding: TextureEncoding,
    /// Whether full mip chains are generated for those textures.
    pub generate_mipmaps: bool,
}

impl Default for GltfImportSettings {
    fn default() -> Self {
        Self {
            texture_encoding: TextureEncoding::Bc7,
            generate_mipmaps: true,
        }
    }
}

/// GPU encoding chosen for color textures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextureEncoding {
    /// BC7 block compression (ADR-0015 default for color).
    Bc7,
    /// Uncompressed 8-bit RGBA (for debugging and tiny textures).
    Rgba8,
}

impl AssetMeta {
    /// A version-[`META_VERSION`] sidecar for a new asset.
    pub const fn new(id: AssetId, importer: ImporterSettings) -> Self {
        Self {
            version: META_VERSION,
            id,
            importer,
        }
    }

    /// Parses RON `text` read from `file` (named in errors, `AST-0001`).
    #[track_caller]
    pub fn parse(file: &str, text: &str) -> Result<Self, AssetError> {
        if text.len() > MAX_META_BYTES {
            return Err(AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_detail(format!("larger than {MAX_META_BYTES} bytes")));
        }
        let meta: Self = ron::from_str(text).map_err(|error| {
            AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_detail(error.to_string())
        })?;
        if meta.version != META_VERSION {
            return Err(AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_field("version")
                .with_detail(format!(
                    "unsupported version {} (expected {META_VERSION})",
                    meta.version
                )));
        }
        Ok(meta)
    }

    /// Serializes this sidecar as pretty RON (ends with a newline).
    #[track_caller]
    pub fn to_ron(&self) -> Result<String, AssetError> {
        // `\n` on every OS (the default is the platform newline), so sidecars and
        // catalogs are byte-identical across machines and cache keys agree.
        let config = ron::ser::PrettyConfig::new()
            .indentor("    ".to_owned())
            .new_line("\n".to_owned());
        let mut text = ron::ser::to_string_pretty(self, config).map_err(|error| {
            AssetError::new(AssetErrorKind::InvalidMeta).with_detail(error.to_string())
        })?;
        text.push('\n');
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"(
    version: 1,
    id: "8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12",
    importer: Gltf((
        texture_encoding: Bc7,
        generate_mipmaps: true,
    )),
)
"#;

    #[test]
    fn parses_and_round_trips_the_documented_sample() {
        let meta = AssetMeta::parse("crate.glb.meta", SAMPLE).unwrap();
        assert_eq!(meta.version, 1);
        assert_eq!(meta.id.to_string(), "8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12");
        assert_eq!(
            meta.importer,
            ImporterSettings::Gltf(GltfImportSettings::default())
        );
        let written = meta.to_ron().unwrap();
        assert_eq!(written, SAMPLE);
        assert_eq!(AssetMeta::parse("x", &written).unwrap(), meta);
    }

    #[test]
    fn rejects_unknown_fields_missing_fields_and_other_versions() {
        let unknown = SAMPLE.replace("version: 1,", "version: 1,\n    colour: 3,");
        let error = AssetMeta::parse("a.meta", &unknown).unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::InvalidMeta);
        assert_eq!(error.file(), Some("a.meta"));
        assert!(error.detail().unwrap().contains("colour"), "{error}");

        let missing = SAMPLE.replace("        generate_mipmaps: true,\n", "");
        let error = AssetMeta::parse("a.meta", &missing).unwrap_err();
        assert!(
            error.detail().unwrap().contains("generate_mipmaps"),
            "{error}"
        );

        let future = SAMPLE.replace("version: 1", "version: 2");
        let error = AssetMeta::parse("a.meta", &future).unwrap_err();
        assert_eq!(error.field(), Some("version"));

        let bad_id = SAMPLE.replace("8c0a3b5e-", "zz");
        let error = AssetMeta::parse("a.meta", &bad_id).unwrap_err();
        assert!(error.detail().unwrap().contains("not a UUID"), "{error}");

        let huge = " ".repeat(MAX_META_BYTES + 1);
        assert!(AssetMeta::parse("a.meta", &huge).is_err());
    }
}
