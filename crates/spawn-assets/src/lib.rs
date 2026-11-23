//! `spawn-assets`: Asset identity, loading, caching, dependencies, hot reload.
//!
//! Implements the runtime half of ADR-0015 and the contracts the offline
//! cooker (`spawn-cli`) writes against:
//!
//! - Identity: [`AssetId`] (a UUID per asset, kept in a [`AssetMeta`] `.meta`
//!   sidecar next to the source) and [`AssetKind`]; sub-assets of an import get
//!   deterministic IDs through [`AssetId::derive`].
//! - Cooked files: the versioned [`CookedAssetHeader`] envelope (magic, version,
//!   kind, ID, [`CacheKey`], dependencies) around a payload whose layout the
//!   domain crate owns ([`encode_cooked_asset`], [`decode_cooked_asset`]).
//! - Cooking cache: [`CacheKey::compute`] over the sources, `.meta` and cooker
//!   version.
//! - Cook output index: [`AssetCatalog`].
//! - Runtime loading: [`AssetStore`] reads `<id>.spnasset` files through a
//!   `spawn-io` [`spawn_io::ByteSource`], deduplicates by ID, orders
//!   dependencies, hands out `Arc` handles and enforces a memory budget.
//!
//! Ownership, boundaries and rules are in this crate's `AGENTS.md`.

#![forbid(unsafe_code)]

mod catalog;
mod cooked;
mod error;
mod id;
mod meta;
mod store;

pub use catalog::{
    AssetCatalog, CATALOG_FILE_NAME, CATALOG_VERSION, CatalogEntry, MAX_CATALOG_BYTES,
};
pub use cooked::{
    COOKED_ASSET_EXTENSION, COOKED_ASSET_MAGIC, COOKED_ASSET_VERSION, CacheKey, CookedAssetHeader,
    CookedAssetView, MAX_ASSET_DEPENDENCIES, MAX_COOKED_ASSET_BYTES, cooked_file_name,
    decode_cooked_asset, encode_cooked_asset,
};
pub use error::{AssetError, AssetErrorKind};
pub use id::{AssetId, AssetKind};
pub use meta::{
    AssetMeta, GltfImportSettings, ImporterSettings, MAX_META_BYTES, META_EXTENSION, META_VERSION,
    TextureEncoding,
};
pub use store::{
    AssetStore, AssetStoreConfig, DEFAULT_MAX_ASSET_BYTES, DEFAULT_MAX_RESIDENT_BYTES, LoadedAsset,
};
