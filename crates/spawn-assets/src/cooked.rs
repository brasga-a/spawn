//! Cooked asset envelope (ADR-0015 decisions 4 and 5) and cooking cache keys.
//!
//! Every cooked file starts with this little-endian header:
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 8 | magic `SPNASSET` |
//! | 8 | 4 | envelope version ([`COOKED_ASSET_VERSION`]) |
//! | 12 | 4 | [`AssetKind`] wire value |
//! | 16 | 16 | [`AssetId`] |
//! | 32 | 32 | [`CacheKey`] of the inputs it was cooked from |
//! | 64 | 4 | dependency count `n` |
//! | 68 | 4 | reserved, zero |
//! | 72 | 8 | payload byte length |
//! | 80 | 16·n | dependency [`AssetId`]s |
//! | … | | payload (format owned by the domain crate, e.g. `spawn-render`) |
//!
//! The payload starts 16-byte aligned within the file, so a loader that reads
//! the file into a 16-byte aligned buffer can hand GPU-ready data on without
//! restructuring it.

use crate::error::{AssetError, AssetErrorKind};
use crate::id::{AssetId, AssetKind};

/// Magic bytes at the start of every cooked asset file.
pub const COOKED_ASSET_MAGIC: [u8; 8] = *b"SPNASSET";

/// Current cooked envelope version.
pub const COOKED_ASSET_VERSION: u32 = 1;

/// File extension of cooked asset files (`<asset-id>.asset`).
///
/// Other engines use the same extension (Unity's `.asset` is YAML); such a
/// file fails the [`COOKED_ASSET_MAGIC`] check with `AST-0002` and is never
/// interpreted.
pub const COOKED_ASSET_EXTENSION: &str = "asset";

/// Largest cooked asset file accepted, in bytes.
pub const MAX_COOKED_ASSET_BYTES: usize = 512 * 1024 * 1024;

/// Most dependencies one cooked asset may declare.
pub const MAX_ASSET_DEPENDENCIES: usize = 4096;

const FIXED_HEADER_BYTES: usize = 80;
const PAYLOAD_ALIGNMENT: usize = 16;

/// Content hash keying the cooking cache (ADR-0015 decision 4): a cooked file
/// whose key equals the key of the current inputs is up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey([u8; 32]);

impl CacheKey {
    /// The key with these bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The key's bytes.
    pub const fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    /// Hashes every source file the asset is cooked from (in a fixed order),
    /// the `.meta` text, and the cooker version (BLAKE3).
    ///
    /// Each part is length-prefixed, so moving bytes between parts changes the key.
    pub fn compute(sources: &[&[u8]], meta: &[u8], cooker_version: u32) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key("spawn-assets 2026 cooking cache key");
        hasher.update(&cooker_version.to_le_bytes());
        hasher.update(&(meta.len() as u64).to_le_bytes());
        hasher.update(meta);
        hasher.update(&(sources.len() as u64).to_le_bytes());
        for source in sources {
            hasher.update(&(source.len() as u64).to_le_bytes());
            hasher.update(source);
        }
        Self(*hasher.finalize().as_bytes())
    }
}

/// Header fields of a cooked asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookedAssetHeader {
    /// What the payload holds.
    pub kind: AssetKind,
    /// The asset's identity.
    pub id: AssetId,
    /// Key of the inputs it was cooked from.
    pub cache_key: CacheKey,
    /// Assets the payload refers to, in the order the payload indexes them.
    pub dependencies: Vec<AssetId>,
}

/// A decoded cooked asset borrowing its payload from the file bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookedAssetView<'a> {
    /// Header fields.
    pub header: CookedAssetHeader,
    /// Domain-defined payload bytes.
    pub payload: &'a [u8],
}

/// The cooked file name of asset `id` (`<id>.asset`).
pub fn cooked_file_name(id: AssetId) -> String {
    format!("{id}.{COOKED_ASSET_EXTENSION}")
}

/// Encodes `header` and `payload` as a cooked asset file.
#[track_caller]
pub fn encode_cooked_asset(
    header: &CookedAssetHeader,
    payload: &[u8],
) -> Result<Vec<u8>, AssetError> {
    if header.dependencies.len() > MAX_ASSET_DEPENDENCIES {
        return Err(invalid(header.id, "dependencies").with_detail(format!(
            "{} dependencies exceeds the limit of {MAX_ASSET_DEPENDENCIES}",
            header.dependencies.len()
        )));
    }
    let payload_offset = payload_offset(header.dependencies.len());
    let total = payload_offset
        .checked_add(payload.len())
        .filter(|total| *total <= MAX_COOKED_ASSET_BYTES)
        .ok_or_else(|| {
            invalid(header.id, "payload").with_detail(format!(
                "cooked file would exceed {MAX_COOKED_ASSET_BYTES} bytes"
            ))
        })?;
    let dependency_count = u32::try_from(header.dependencies.len()).unwrap_or(u32::MAX);

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&COOKED_ASSET_MAGIC);
    out.extend_from_slice(&COOKED_ASSET_VERSION.to_le_bytes());
    out.extend_from_slice(&header.kind.to_wire().to_le_bytes());
    out.extend_from_slice(&header.id.to_bytes());
    out.extend_from_slice(&header.cache_key.to_bytes());
    out.extend_from_slice(&dependency_count.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    for dependency in &header.dependencies {
        out.extend_from_slice(&dependency.to_bytes());
    }
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes the cooked asset file `bytes` read from `file` (named in errors).
///
/// Every length is checked against the buffer before use, so truncated,
/// oversized or corrupt input returns `AST-0002` and never panics or
/// allocates more than its dependency table (`SPN-INV-034`).
#[track_caller]
pub fn decode_cooked_asset<'a>(
    file: &str,
    bytes: &'a [u8],
) -> Result<CookedAssetView<'a>, AssetError> {
    let corrupt = |field: &str, detail: String| {
        AssetError::new(AssetErrorKind::InvalidCookedAsset)
            .with_file(file)
            .with_field(field)
            .with_detail(detail)
    };
    if bytes.len() > MAX_COOKED_ASSET_BYTES {
        return Err(corrupt(
            "length",
            format!("{} bytes exceeds {MAX_COOKED_ASSET_BYTES}", bytes.len()),
        ));
    }
    let mut reader = Reader { bytes, offset: 0 };
    let magic = reader.take(8);
    if magic != Some(&COOKED_ASSET_MAGIC[..]) {
        return Err(corrupt(
            "magic",
            "not a cooked asset (expected `SPNASSET`)".to_owned(),
        ));
    }
    let header_error = || corrupt("header", format!("truncated: {} bytes", bytes.len()));
    let version = reader.u32().ok_or_else(header_error)?;
    if version != COOKED_ASSET_VERSION {
        return Err(corrupt(
            "version",
            format!("unsupported version {version} (expected {COOKED_ASSET_VERSION})"),
        ));
    }
    let raw_kind = reader.u32().ok_or_else(header_error)?;
    let kind = AssetKind::from_wire(raw_kind)
        .ok_or_else(|| corrupt("kind", format!("unknown asset kind {raw_kind}")))?;
    let id = reader.id().ok_or_else(header_error)?;
    let cache_key = reader
        .take(32)
        .and_then(|key| <[u8; 32]>::try_from(key).ok())
        .map(CacheKey)
        .ok_or_else(header_error)?;
    let dependency_count = reader.u32().ok_or_else(header_error)?;
    let reserved = reader.u32().ok_or_else(header_error)?;
    let payload_len = reader.u64().ok_or_else(header_error)?;
    if reserved != 0 {
        return Err(corrupt(
            "reserved",
            format!("must be zero, found {reserved}"),
        ));
    }
    let dependency_count = usize::try_from(dependency_count).unwrap_or(usize::MAX);
    if dependency_count > MAX_ASSET_DEPENDENCIES {
        return Err(corrupt(
            "dependencies",
            format!("{dependency_count} exceeds the limit of {MAX_ASSET_DEPENDENCIES}"),
        ));
    }
    let offset = payload_offset(dependency_count);
    let payload_len = usize::try_from(payload_len).unwrap_or(usize::MAX);
    if offset.checked_add(payload_len) != Some(bytes.len()) {
        return Err(corrupt(
            "payload",
            format!(
                "header declares {dependency_count} dependencies and a {payload_len}-byte payload, \
                 but the file has {} bytes",
                bytes.len()
            ),
        ));
    }
    let mut dependencies = Vec::with_capacity(dependency_count);
    for _ in 0..dependency_count {
        dependencies.push(reader.id().ok_or_else(header_error)?);
    }
    // The fixed header and each dependency are multiples of 16 bytes, so the
    // payload follows the dependency table directly (`payload_offset`).
    let payload = bytes.get(offset..).unwrap_or(&[]);
    Ok(CookedAssetView {
        header: CookedAssetHeader {
            kind,
            id,
            cache_key,
            dependencies,
        },
        payload,
    })
}

const fn payload_offset(dependency_count: usize) -> usize {
    FIXED_HEADER_BYTES + dependency_count * 16
}

const _: () = assert!(FIXED_HEADER_BYTES.is_multiple_of(PAYLOAD_ALIGNMENT));

#[track_caller]
fn invalid(id: AssetId, field: &str) -> AssetError {
    AssetError::new(AssetErrorKind::InvalidCookedAsset)
        .with_file(id.to_string())
        .with_field(field)
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(len)?;
        let slice = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(slice)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn id(&mut self) -> Option<AssetId> {
        Some(AssetId::from_bytes(self.take(16)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_header(dependencies: usize) -> CookedAssetHeader {
        let parent = AssetId::from_entropy(b"sample");
        CookedAssetHeader {
            kind: AssetKind::Mesh,
            id: parent,
            cache_key: CacheKey::compute(&[b"gltf", b"png"], b"meta", 1),
            dependencies: (0..dependencies)
                .map(|i| parent.derive(AssetKind::Texture, i as u32))
                .collect(),
        }
    }

    #[test]
    fn round_trips_with_aligned_payload() {
        for deps in [0, 1, 2, 5] {
            let header = sample_header(deps);
            let payload: Vec<u8> = (0..37).collect();
            let bytes = encode_cooked_asset(&header, &payload).unwrap();
            let view = decode_cooked_asset("a.asset", &bytes).unwrap();
            assert_eq!(view.header, header);
            assert_eq!(view.payload, &payload[..]);
            assert_eq!((bytes.len() - payload.len()) % 16, 0);
        }
    }

    #[test]
    fn rejects_corruption_with_named_fields() {
        let header = sample_header(1);
        let bytes = encode_cooked_asset(&header, b"payload").unwrap();
        let field_of = |bytes: &[u8]| {
            decode_cooked_asset("x.asset", bytes)
                .unwrap_err()
                .field()
                .map(ToOwned::to_owned)
        };

        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(field_of(&bad).as_deref(), Some("magic"));
        // A Unity `.asset` (YAML text) is rejected by its magic, too.
        let mut foreign = b"%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n".to_vec();
        foreign.resize(bytes.len(), b' ');
        assert_eq!(field_of(&foreign).as_deref(), Some("magic"));
        let mut bad = bytes.clone();
        bad[8] = 9;
        assert_eq!(field_of(&bad).as_deref(), Some("version"));
        let mut bad = bytes.clone();
        bad[12] = 77;
        assert_eq!(field_of(&bad).as_deref(), Some("kind"));
        let mut bad = bytes.clone();
        bad[64] = 0xff;
        bad[65] = 0xff;
        assert_eq!(field_of(&bad).as_deref(), Some("dependencies"));
        let mut bad = bytes.clone();
        bad[68] = 1;
        assert_eq!(field_of(&bad).as_deref(), Some("reserved"));
        let mut bad = bytes.clone();
        bad[72] = 1;
        assert_eq!(field_of(&bad).as_deref(), Some("payload"));
        assert_eq!(
            field_of(&bytes[..bytes.len() - 1]).as_deref(),
            Some("payload")
        );
        assert_eq!(field_of(&bytes[..40]).as_deref(), Some("header"));
        assert_eq!(field_of(&[]).as_deref(), Some("magic"));
    }

    #[test]
    fn cache_key_depends_on_every_input_and_part_boundaries() {
        let base = CacheKey::compute(&[b"ab", b"c"], b"meta", 1);
        assert_eq!(base, CacheKey::compute(&[b"ab", b"c"], b"meta", 1));
        assert_ne!(base, CacheKey::compute(&[b"a", b"bc"], b"meta", 1));
        assert_ne!(base, CacheKey::compute(&[b"ab", b"c"], b"meta2", 1));
        assert_ne!(base, CacheKey::compute(&[b"ab", b"c"], b"meta", 2));
        assert_ne!(base, CacheKey::compute(&[b"abc"], b"meta", 1));
    }

    #[test]
    fn file_name_uses_the_hyphenated_id() {
        let id = AssetId::parse("8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12").unwrap();
        assert_eq!(
            cooked_file_name(id),
            "8c0a3b5e-6f1d-4c2a-9b7e-2d4f6a8c0e12.asset"
        );
    }

    proptest! {
        #[test]
        fn decoding_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = decode_cooked_asset("fuzz", &bytes);
        }

        #[test]
        fn decoding_mutated_files_never_panics(
            index in 0_usize..160,
            value in any::<u8>(),
            cut in 0_usize..160,
        ) {
            let bytes = encode_cooked_asset(&sample_header(3), &[7_u8; 33]).unwrap();
            let mut mutated = bytes.clone();
            if let Some(byte) = mutated.get_mut(index) {
                *byte = value;
            }
            let _ = decode_cooked_asset("fuzz", &mutated);
            let _ = decode_cooked_asset("fuzz", &bytes[..cut.min(bytes.len())]);
        }
    }
}
