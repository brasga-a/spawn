//! Loading cooked assets by ID from a [`ByteSource`], with deduplication,
//! dependency ordering, reference-counted handles and a memory budget.

use std::collections::BTreeMap;
use std::sync::Arc;

use spawn_io::{ByteSource, IoError, IoErrorKind, VirtualPath};

use crate::cooked::{CacheKey, MAX_COOKED_ASSET_BYTES, cooked_file_name, decode_cooked_asset};
use crate::error::{AssetError, AssetErrorKind};
use crate::id::{AssetId, AssetKind};

/// Default largest cooked file one load accepts (256 MiB).
pub const DEFAULT_MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;

/// Default budget for all resident cooked assets (1 GiB).
pub const DEFAULT_MAX_RESIDENT_BYTES: usize = 1024 * 1024 * 1024;

/// Limits of an [`AssetStore`] (explicit budgets, ADR-0015 decision 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetStoreConfig {
    /// Largest cooked file one load reads (capped at `MAX_COOKED_ASSET_BYTES`).
    pub max_asset_bytes: usize,
    /// Largest total size of the cooked files resident in the store at once.
    pub max_resident_bytes: usize,
}

impl Default for AssetStoreConfig {
    fn default() -> Self {
        Self {
            max_asset_bytes: DEFAULT_MAX_ASSET_BYTES,
            max_resident_bytes: DEFAULT_MAX_RESIDENT_BYTES,
        }
    }
}

/// A cooked asset held in memory, shared through `Arc` handles.
///
/// Callers only ever see fully decoded and validated assets.
#[derive(Debug)]
pub struct LoadedAsset {
    id: AssetId,
    kind: AssetKind,
    cache_key: CacheKey,
    dependencies: Vec<AssetId>,
    bytes: Vec<u8>,
    payload_offset: usize,
}

impl LoadedAsset {
    /// The asset's identity.
    pub fn id(&self) -> AssetId {
        self.id
    }

    /// What the payload holds.
    pub fn kind(&self) -> AssetKind {
        self.kind
    }

    /// Key of the inputs the asset was cooked from.
    pub fn cache_key(&self) -> CacheKey {
        self.cache_key
    }

    /// Assets the payload refers to, in the order the payload indexes them.
    pub fn dependencies(&self) -> &[AssetId] {
        &self.dependencies
    }

    /// The domain-defined payload (for example a cooked texture).
    pub fn payload(&self) -> &[u8] {
        self.bytes.get(self.payload_offset..).unwrap_or(&[])
    }

    /// Size of the cooked file held in memory.
    pub fn resident_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Returns `AST-0004` unless this asset is of kind `kind`.
    #[track_caller]
    pub fn expect_kind(&self, kind: AssetKind) -> Result<(), AssetError> {
        if self.kind == kind {
            return Ok(());
        }
        Err(AssetError::new(AssetErrorKind::AssetMismatch)
            .with_file(cooked_file_name(self.id))
            .with_field("kind")
            .with_detail(format!("expected a {kind} asset, found a {}", self.kind)))
    }
}

/// Loads cooked assets by ID from `<id>.spnasset` files in a [`ByteSource`].
///
/// Each asset is read and decoded once while resident; later loads of the same
/// ID return the same handle. Loading is synchronous in this version (async
/// loading on background jobs waits for `spawn-jobs`, ADR-0012).
pub struct AssetStore<S: ByteSource> {
    source: S,
    config: AssetStoreConfig,
    resident: BTreeMap<AssetId, Arc<LoadedAsset>>,
    resident_bytes: usize,
}

impl<S: ByteSource> AssetStore<S> {
    /// A store reading from `source` with `config` limits.
    pub fn new(source: S, config: AssetStoreConfig) -> Self {
        Self {
            source,
            config,
            resident: BTreeMap::new(),
            resident_bytes: 0,
        }
    }

    /// The source assets are read from.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Total size of the resident cooked files.
    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    /// Whether asset `id` is resident.
    pub fn is_resident(&self, id: AssetId) -> bool {
        self.resident.contains_key(&id)
    }

    /// Loads asset `id` (or returns the resident handle).
    ///
    /// Errors: `AST-0003` if its file cannot be read, `AST-0002` if it is not a
    /// valid cooked asset, `AST-0004` if the file holds another asset, and
    /// `AST-0006` if keeping it would exceed the resident budget.
    #[track_caller]
    pub fn load(&mut self, id: AssetId) -> Result<Arc<LoadedAsset>, AssetError> {
        if let Some(asset) = self.resident.get(&id) {
            return Ok(Arc::clone(asset));
        }
        let file = cooked_file_name(id);
        let path = VirtualPath::new(&file).map_err(|error| read_error(&file, &error))?;
        let limit = self.config.max_asset_bytes.min(MAX_COOKED_ASSET_BYTES);
        let bytes = self
            .source
            .read(&path, limit)
            .map_err(|error| read_error(&file, &error))?;
        if self.resident_bytes.saturating_add(bytes.len()) > self.config.max_resident_bytes {
            return Err(AssetError::new(AssetErrorKind::BudgetExceeded)
                .with_file(file)
                .with_detail(format!(
                    "{} resident + {} new bytes exceeds the budget of {} bytes",
                    self.resident_bytes,
                    bytes.len(),
                    self.config.max_resident_bytes
                )));
        }
        let view = decode_cooked_asset(&file, &bytes)?;
        if view.header.id != id {
            return Err(AssetError::new(AssetErrorKind::AssetMismatch)
                .with_file(file)
                .with_field("id")
                .with_detail(format!("file holds asset {}", view.header.id)));
        }
        let payload_offset = bytes.len() - view.payload.len();
        let header = view.header;
        let asset = Arc::new(LoadedAsset {
            id,
            kind: header.kind,
            cache_key: header.cache_key,
            dependencies: header.dependencies,
            bytes,
            payload_offset,
        });
        self.resident_bytes += asset.resident_bytes();
        self.resident.insert(id, Arc::clone(&asset));
        Ok(asset)
    }

    /// Loads asset `id` and everything it depends on, transitively.
    ///
    /// Returns every asset once, dependencies before the assets that use them,
    /// with `id` last. A failing dependency fails the whole load (its error is
    /// the cause), and a dependency cycle returns `AST-0005`.
    #[track_caller]
    pub fn load_with_dependencies(
        &mut self,
        id: AssetId,
    ) -> Result<Vec<Arc<LoadedAsset>>, AssetError> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Mark {
            Visiting,
            Done,
        }
        let mut marks: BTreeMap<AssetId, Mark> = BTreeMap::new();
        let mut ordered: Vec<Arc<LoadedAsset>> = Vec::new();
        // Explicit stack of (asset, index of the next dependency to visit), so
        // deep chains in untrusted data cannot overflow the call stack.
        let mut stack: Vec<(Arc<LoadedAsset>, usize)> = vec![(self.load(id)?, 0)];
        marks.insert(id, Mark::Visiting);

        while let Some((asset, next)) = stack.last_mut() {
            let Some(dependency) = asset.dependencies().get(*next).copied() else {
                if let Some((finished, _)) = stack.pop() {
                    marks.insert(finished.id(), Mark::Done);
                    ordered.push(finished);
                }
                continue;
            };
            *next += 1;
            let parent = asset.id();
            match marks.get(&dependency) {
                Some(Mark::Done) => continue,
                Some(Mark::Visiting) => {
                    return Err(AssetError::new(AssetErrorKind::DependencyCycle)
                        .with_file(cooked_file_name(parent))
                        .with_field("dependencies")
                        .with_detail(format!(
                            "{parent} depends on {dependency}, which depends back on it"
                        )));
                }
                None => {}
            }
            let loaded = self.load(dependency).map_err(|error| {
                AssetError::new(error.kind())
                    .with_file(cooked_file_name(parent))
                    .with_field("dependencies")
                    .with_detail(format!("dependency {dependency} failed to load"))
                    .with_cause(&error)
            })?;
            marks.insert(dependency, Mark::Visiting);
            stack.push((loaded, 0));
        }
        Ok(ordered)
    }

    /// Drops every resident asset no handle outside the store refers to and
    /// returns how many were dropped.
    pub fn evict_unused(&mut self) -> usize {
        let before = self.resident.len();
        let mut freed = 0_usize;
        self.resident.retain(|_, asset| {
            let keep = Arc::strong_count(asset) > 1;
            if !keep {
                freed += asset.resident_bytes();
            }
            keep
        });
        self.resident_bytes -= freed;
        before - self.resident.len()
    }
}

#[track_caller]
fn read_error(file: &str, error: &IoError) -> AssetError {
    let detail = match error.kind() {
        IoErrorKind::NotFound => "no cooked file for this asset (was it cooked?)".to_owned(),
        _ => format!("{}: {}", error.code(), error.kind().message()),
    };
    AssetError::new(AssetErrorKind::SourceReadFailed)
        .with_file(file)
        .with_detail(detail)
        .with_cause(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooked::{CookedAssetHeader, encode_cooked_asset};
    use spawn_io::MemorySource;

    fn put(
        source: &mut MemorySource,
        id: AssetId,
        kind: AssetKind,
        deps: &[AssetId],
        payload: &[u8],
    ) {
        let header = CookedAssetHeader {
            kind,
            id,
            cache_key: CacheKey::from_bytes([1; 32]),
            dependencies: deps.to_vec(),
        };
        let bytes = encode_cooked_asset(&header, payload).unwrap();
        source.insert(VirtualPath::new(&cooked_file_name(id)).unwrap(), bytes);
    }

    fn ids(n: u32) -> Vec<AssetId> {
        let root = AssetId::from_entropy(b"store tests");
        (0..n).map(|i| root.derive(AssetKind::Texture, i)).collect()
    }

    #[test]
    fn loads_dedups_and_evicts() {
        let id = ids(1)[0];
        let mut source = MemorySource::new("mem");
        put(&mut source, id, AssetKind::Texture, &[], b"pixels");
        let mut store = AssetStore::new(source, AssetStoreConfig::default());

        let a = store.load(id).unwrap();
        let b = store.load(id).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.payload(), b"pixels");
        assert_eq!(a.kind(), AssetKind::Texture);
        a.expect_kind(AssetKind::Texture).unwrap();
        assert_eq!(
            a.expect_kind(AssetKind::Mesh).unwrap_err().kind(),
            AssetErrorKind::AssetMismatch
        );
        assert!(store.resident_bytes() > 0);

        assert_eq!(store.evict_unused(), 0);
        drop((a, b));
        assert_eq!(store.evict_unused(), 1);
        assert!(!store.is_resident(id));
        assert_eq!(store.resident_bytes(), 0);
    }

    #[test]
    fn missing_mismatched_and_corrupt_files_fail_cleanly() {
        let [a, b, c] = ids(3).try_into().unwrap();
        let mut source = MemorySource::new("mem");
        // `b`'s file holds asset `a`.
        put(&mut source, a, AssetKind::Mesh, &[], b"");
        let a_bytes = source
            .read(&VirtualPath::new(&cooked_file_name(a)).unwrap(), 1024)
            .unwrap();
        source.insert(VirtualPath::new(&cooked_file_name(b)).unwrap(), a_bytes);
        source.insert(
            VirtualPath::new(&cooked_file_name(c)).unwrap(),
            b"garbage".to_vec(),
        );
        let mut store = AssetStore::new(source, AssetStoreConfig::default());

        let missing = store.load(ids(4)[3]).unwrap_err();
        assert_eq!(missing.kind(), AssetErrorKind::SourceReadFailed);
        assert_eq!(
            store.load(b).unwrap_err().kind(),
            AssetErrorKind::AssetMismatch
        );
        assert_eq!(
            store.load(c).unwrap_err().kind(),
            AssetErrorKind::InvalidCookedAsset
        );
        assert_eq!(store.resident_bytes(), 0);
    }

    #[test]
    fn enforces_file_and_resident_budgets() {
        let [a, b] = ids(2).try_into().unwrap();
        let mut source = MemorySource::new("mem");
        put(&mut source, a, AssetKind::Texture, &[], &[0; 100]);
        put(&mut source, b, AssetKind::Texture, &[], &[0; 100]);
        let config = AssetStoreConfig {
            max_asset_bytes: 1024,
            max_resident_bytes: 300,
        };
        let mut store = AssetStore::new(source, config);
        let held = store.load(a).unwrap();
        let error = store.load(b).unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::BudgetExceeded);
        drop(held);
        store.evict_unused();
        store.load(b).unwrap();

        let tiny = AssetStoreConfig {
            max_asset_bytes: 16,
            max_resident_bytes: usize::MAX,
        };
        let mut source = MemorySource::new("mem");
        put(&mut source, a, AssetKind::Texture, &[], &[0; 100]);
        let error = AssetStore::new(source, tiny).load(a).unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::SourceReadFailed);
    }

    #[test]
    fn dependencies_load_first_once_and_cycles_fail() {
        let [mesh, t0, t1, shared] = ids(4).try_into().unwrap();
        let mut source = MemorySource::new("mem");
        put(&mut source, shared, AssetKind::Texture, &[], b"s");
        put(&mut source, t0, AssetKind::Texture, &[shared], b"0");
        put(&mut source, t1, AssetKind::Texture, &[shared], b"1");
        put(&mut source, mesh, AssetKind::Mesh, &[t0, t1, t0], b"m");
        let mut store = AssetStore::new(source, AssetStoreConfig::default());
        let order: Vec<AssetId> = store
            .load_with_dependencies(mesh)
            .unwrap()
            .iter()
            .map(|asset| asset.id())
            .collect();
        assert_eq!(order, [shared, t0, t1, mesh]);

        let mut source = MemorySource::new("mem");
        put(&mut source, t0, AssetKind::Texture, &[t1], b"");
        put(&mut source, t1, AssetKind::Texture, &[t0], b"");
        let error = AssetStore::new(source, AssetStoreConfig::default())
            .load_with_dependencies(t0)
            .unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::DependencyCycle);

        let mut source = MemorySource::new("mem");
        put(&mut source, mesh, AssetKind::Mesh, &[t0], b"");
        let error = AssetStore::new(source, AssetStoreConfig::default())
            .load_with_dependencies(mesh)
            .unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::SourceReadFailed);
        assert_eq!(error.field(), Some("dependencies"));

        let mut source = MemorySource::new("mem");
        put(&mut source, mesh, AssetKind::Mesh, &[mesh], b"");
        let error = AssetStore::new(source, AssetStoreConfig::default())
            .load_with_dependencies(mesh)
            .unwrap_err();
        assert_eq!(error.kind(), AssetErrorKind::DependencyCycle);
    }
}
