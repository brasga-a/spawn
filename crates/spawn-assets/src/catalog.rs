//! Cook output catalog: which assets a cook produced and where they came from.

use serde::{Deserialize, Serialize};

use crate::error::{AssetError, AssetErrorKind};
use crate::id::{AssetId, AssetKind};

/// Current catalog format version.
pub const CATALOG_VERSION: u32 = 1;

/// File name of the catalog in a cook output directory.
pub const CATALOG_FILE_NAME: &str = "catalog.ron";

/// Largest catalog accepted, in bytes.
pub const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;

/// Index of the assets in a cook output directory.
///
/// Game data references assets by ID (`SPN-INV-082`); the catalog exists for
/// tools and development views that start from a source name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetCatalog {
    /// Format version; must equal [`CATALOG_VERSION`].
    pub version: u32,
    /// Every cooked asset, sorted by source then ID.
    pub assets: Vec<CatalogEntry>,
}

/// One cooked asset.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogEntry {
    /// Source path (relative to the source root) the asset was imported from.
    pub source: String,
    /// The asset's identity.
    pub id: AssetId,
    /// What it is.
    pub kind: AssetKind,
    /// Human-readable name (for example the glTF image or mesh name).
    pub name: String,
}

impl Default for AssetCatalog {
    fn default() -> Self {
        Self {
            version: CATALOG_VERSION,
            assets: Vec::new(),
        }
    }
}

impl AssetCatalog {
    /// Parses RON `text` read from `file` (`AST-0001` on failure).
    #[track_caller]
    pub fn parse(file: &str, text: &str) -> Result<Self, AssetError> {
        if text.len() > MAX_CATALOG_BYTES {
            return Err(AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_detail(format!("larger than {MAX_CATALOG_BYTES} bytes")));
        }
        let catalog: Self = ron::from_str(text).map_err(|error| {
            AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_detail(error.to_string())
        })?;
        if catalog.version != CATALOG_VERSION {
            return Err(AssetError::new(AssetErrorKind::InvalidMeta)
                .with_file(file)
                .with_field("version")
                .with_detail(format!(
                    "unsupported version {} (expected {CATALOG_VERSION})",
                    catalog.version
                )));
        }
        Ok(catalog)
    }

    /// Serializes the catalog as pretty RON (ends with a newline).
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

    /// The assets imported from `source` of kind `kind`.
    pub fn find<'a>(
        &'a self,
        source: &'a str,
        kind: AssetKind,
    ) -> impl Iterator<Item = &'a CatalogEntry> + 'a {
        self.assets
            .iter()
            .filter(move |entry| entry.source == source && entry.kind == kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_finds_entries() {
        let mesh = AssetId::from_entropy(b"mesh");
        let catalog = AssetCatalog {
            version: CATALOG_VERSION,
            assets: vec![
                CatalogEntry {
                    source: "crate.glb".to_owned(),
                    id: mesh,
                    kind: AssetKind::Mesh,
                    name: "Crate".to_owned(),
                },
                CatalogEntry {
                    source: "crate.glb".to_owned(),
                    id: mesh.derive(AssetKind::Texture, 0),
                    kind: AssetKind::Texture,
                    name: "albedo".to_owned(),
                },
            ],
        };
        let text = catalog.to_ron().unwrap();
        let parsed = AssetCatalog::parse(CATALOG_FILE_NAME, &text).unwrap();
        assert_eq!(parsed, catalog);
        let meshes: Vec<_> = parsed.find("crate.glb", AssetKind::Mesh).collect();
        assert_eq!(meshes.len(), 1);
        assert_eq!(meshes[0].id, mesh);
        assert_eq!(parsed.find("other.glb", AssetKind::Mesh).count(), 0);

        let error = AssetCatalog::parse("c.ron", "(version: 2, assets: [])").unwrap_err();
        assert_eq!(error.field(), Some("version"));
        let error = AssetCatalog::parse("c.ron", "(version: 1, assets: [], x: 1)").unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::InvalidMeta);
    }
}
