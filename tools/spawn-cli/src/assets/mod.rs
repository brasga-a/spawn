//! `spawn assets cook`: offline import of authored sources into cooked
//! `.spnasset` files and a `catalog.ron` index (ADR-0015).
//!
//! For every `.gltf` / `.glb` under the source directory:
//!
//! 1. Read its `<file>.meta` sidecar, or create one with a new [`AssetId`]
//!    (sidecars are authored data and belong in version control).
//! 2. Import the default scene into one static mesh with node transforms baked
//!    in, plus one texture per base-color image (`gltf_import`).
//! 3. Compute the [`CacheKey`] over the glTF, every file it references, the
//!    `.meta` text and [`ASSET_COOKER_VERSION`]. When every output already
//!    carries that key, skip the expensive work (cooking cache).
//! 4. Otherwise decode PNG/JPEG, build sRGB-correct mips, encode BC7 (or
//!    RGBA8) and write the texture assets, then the mesh asset whose dependency
//!    list is its texture slots.
//!
//! The mesh asset's ID is the sidecar's ID; texture IDs are derived from it
//! with [`AssetId::derive`] and the glTF image index, so they are stable
//! across re-cooks without their own sidecars.

#![forbid(unsafe_code)]

mod gltf_import;
mod image;
mod uri;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use spawn_assets::{
    AssetCatalog, AssetId, AssetKind, AssetMeta, CATALOG_FILE_NAME, COOKED_ASSET_MAGIC,
    COOKED_ASSET_VERSION, CacheKey, CatalogEntry, CookedAssetHeader, GltfImportSettings,
    ImporterSettings, MAX_META_BYTES, META_EXTENSION, cooked_file_name, encode_cooked_asset,
};
use spawn_io::{ByteSource, DirectorySource, VirtualPath};

use gltf_import::MAX_GLTF_BYTES;

use crate::error::{CliError, CliErrorKind};

/// Default authored asset source directory (relative to the working directory).
pub const DEFAULT_ASSET_SOURCE_DIR: &str = "assets";
/// Default uncommitted cooked asset output directory.
pub const DEFAULT_ASSET_OUT_DIR: &str = "target/assets";
/// Version of the cook logic; bumping it invalidates every cached output.
pub const ASSET_COOKER_VERSION: u32 = 1;

/// Options of `spawn assets cook`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetCookOptions {
    /// Directory holding the authored sources and their `.meta` sidecars.
    pub source_dir: PathBuf,
    /// Directory receiving `<id>.spnasset` files and `catalog.ron`.
    pub out_dir: PathBuf,
}

/// One asset written or found up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookedAssetRecord {
    /// Source path relative to the source directory.
    pub source: String,
    /// The asset's identity.
    pub id: AssetId,
    /// What it is.
    pub kind: AssetKind,
    /// Human-readable name (glTF mesh or image name).
    pub name: String,
    /// The cooked file.
    pub output_path: PathBuf,
    /// Whether it was cooked in this run (`false`: the cached output was current).
    pub cooked: bool,
}

/// Result of `spawn assets cook`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetCookReport {
    /// Every asset, sorted by source then ID.
    pub assets: Vec<CookedAssetRecord>,
    /// `.meta` sidecars created in this run (paths relative to the source directory).
    pub created_meta: Vec<String>,
    /// Non-fatal findings, for example a JPEG color texture.
    pub warnings: Vec<String>,
    /// The written catalog.
    pub catalog_path: PathBuf,
}

fn is_importable(path: &VirtualPath) -> bool {
    matches!(
        path.extension().map(str::to_ascii_lowercase).as_deref(),
        Some("gltf" | "glb")
    )
}

/// Runs `spawn assets cook`.
///
/// Errors: `CLI-0001` for unusable directories, `CLI-0007` for an unreadable
/// or malformed source or sidecar (naming file, field and reason), `CLI-0008`
/// when encoding or writing an output fails.
pub fn cook_assets(options: &AssetCookOptions) -> Result<AssetCookReport, CliError> {
    let source = DirectorySource::new(&options.source_dir).map_err(|error| {
        CliError::new(CliErrorKind::InvalidArguments)
            .with_file(&options.source_dir)
            .with_field("source-dir")
            .with_detail("asset source directory is not readable")
            .with_cause(&error)
    })?;
    fs::create_dir_all(&options.out_dir).map_err(|error| {
        CliError::new(CliErrorKind::InvalidArguments)
            .with_file(&options.out_dir)
            .with_field("out")
            .with_detail("cannot create the output directory")
            .with_cause(&error)
    })?;
    let files = source.list().map_err(|error| {
        CliError::new(CliErrorKind::InvalidAssetSource)
            .with_file(&options.source_dir)
            .with_detail("cannot list the asset source directory")
            .with_cause(&error)
    })?;

    let mut report = AssetCookReport {
        assets: Vec::new(),
        created_meta: Vec::new(),
        warnings: Vec::new(),
        catalog_path: options.out_dir.join(CATALOG_FILE_NAME),
    };
    for path in files.iter().filter(|path| is_importable(path)) {
        cook_gltf_source(&source, path, &options.out_dir, &mut report)?;
    }
    report
        .assets
        .sort_by(|a, b| (&a.source, a.id).cmp(&(&b.source, b.id)));

    let catalog = AssetCatalog {
        assets: report
            .assets
            .iter()
            .map(|record| CatalogEntry {
                source: record.source.clone(),
                id: record.id,
                kind: record.kind,
                name: record.name.clone(),
            })
            .collect(),
        ..AssetCatalog::default()
    };
    let text = catalog.to_ron().map_err(|error| {
        CliError::new(CliErrorKind::AssetCookFailed)
            .with_file(&report.catalog_path)
            .with_detail("cannot serialize the catalog")
            .with_cause(&error)
    })?;
    write_atomically(&report.catalog_path, text.as_bytes())?;
    Ok(report)
}

/// Reads or creates the `.meta` sidecar of `path`. Returns the sidecar and its text.
fn load_or_create_meta(
    source: &DirectorySource,
    path: &VirtualPath,
    report: &mut AssetCookReport,
) -> Result<(AssetMeta, String), CliError> {
    let meta_path = path.with_appended(META_EXTENSION).map_err(|error| {
        CliError::new(CliErrorKind::InvalidAssetSource)
            .with_file(path.as_str())
            .with_detail("cannot name the `.meta` sidecar")
            .with_cause(&error)
    })?;
    let exists = source.exists(&meta_path).map_err(|error| {
        CliError::new(CliErrorKind::InvalidAssetSource)
            .with_file(meta_path.as_str())
            .with_cause(&error)
    })?;
    if exists {
        let bytes = source.read(&meta_path, MAX_META_BYTES).map_err(|error| {
            CliError::new(CliErrorKind::InvalidAssetSource)
                .with_file(meta_path.as_str())
                .with_detail("cannot read the `.meta` sidecar")
                .with_cause(&error)
        })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            CliError::new(CliErrorKind::InvalidAssetSource)
                .with_file(meta_path.as_str())
                .with_detail("the `.meta` sidecar is not UTF-8")
        })?;
        let meta = AssetMeta::parse(meta_path.as_str(), &text).map_err(|error| {
            CliError::new(CliErrorKind::InvalidAssetSource)
                .with_file(meta_path.as_str())
                .with_field(error.field().unwrap_or("meta"))
                .with_detail(
                    error
                        .detail()
                        .unwrap_or("invalid `.meta` sidecar")
                        .to_owned(),
                )
                .with_cause(&error)
        })?;
        return Ok((meta, text));
    }
    let meta = AssetMeta::new(
        new_asset_id(path),
        ImporterSettings::Gltf(GltfImportSettings::default()),
    );
    let text = meta.to_ron().map_err(|error| {
        CliError::new(CliErrorKind::AssetCookFailed)
            .with_file(meta_path.as_str())
            .with_cause(&error)
    })?;
    write_atomically(&source.disk_path(&meta_path), text.as_bytes())?;
    report.created_meta.push(meta_path.as_str().to_owned());
    Ok((meta, text))
}

/// A fresh random-looking ID for a new sidecar: hashed source path, wall
/// clock and process ID (unique enough for authored assets without pulling
/// an OS randomness crate).
fn new_asset_id(path: &VirtualPath) -> AssetId {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut entropy = Vec::with_capacity(path.as_str().len() + 32);
    entropy.extend_from_slice(path.as_str().as_bytes());
    entropy.extend_from_slice(&nanos.to_le_bytes());
    entropy.extend_from_slice(&std::process::id().to_le_bytes());
    AssetId::from_entropy(&entropy)
}

/// Whether `file` is a cooked asset of `kind`/`id` carrying `cache_key`.
/// Reads only the fixed 64-byte header prefix.
fn is_up_to_date(file: &Path, kind: AssetKind, id: AssetId, cache_key: CacheKey) -> bool {
    let mut expected = Vec::with_capacity(64);
    expected.extend_from_slice(&COOKED_ASSET_MAGIC);
    expected.extend_from_slice(&COOKED_ASSET_VERSION.to_le_bytes());
    expected.extend_from_slice(&kind.to_wire().to_le_bytes());
    expected.extend_from_slice(&id.to_bytes());
    expected.extend_from_slice(&cache_key.to_bytes());
    let mut actual = vec![0_u8; expected.len()];
    fs::File::open(file)
        .and_then(|mut handle| handle.read_exact(&mut actual))
        .is_ok_and(|()| actual == expected)
}

fn cook_gltf_source(
    source: &DirectorySource,
    path: &VirtualPath,
    out_dir: &Path,
    report: &mut AssetCookReport,
) -> Result<(), CliError> {
    let file = path.as_str();
    let (meta, meta_text) = load_or_create_meta(source, path, report)?;
    let settings = match meta.importer {
        ImporterSettings::Gltf(settings) => settings,
        _ => {
            return Err(CliError::new(CliErrorKind::InvalidAssetSource)
                .with_file(file)
                .with_field("importer")
                .with_detail("the `.meta` sidecar names an importer this cooker does not have"));
        }
    };
    let bytes = source.read(path, MAX_GLTF_BYTES).map_err(|error| {
        CliError::new(CliErrorKind::InvalidAssetSource)
            .with_file(file)
            .with_detail("cannot read the glTF source")
            .with_cause(&error)
    })?;
    let imported = gltf_import::import_gltf(source, path, &bytes)?;
    report.warnings.extend(imported.warnings.iter().cloned());

    let mut key_inputs: Vec<&[u8]> = vec![&bytes];
    key_inputs.extend(
        imported
            .external_files
            .iter()
            .map(|(_, data)| data.as_slice()),
    );
    let cache_key = CacheKey::compute(&key_inputs, meta_text.as_bytes(), ASSET_COOKER_VERSION);

    let mesh_id = meta.id;
    let texture_ids: Vec<AssetId> = imported
        .images
        .iter()
        .map(|used| {
            mesh_id.derive(
                AssetKind::Texture,
                u32::try_from(used.image_index).unwrap_or(u32::MAX),
            )
        })
        .collect();
    let mesh_path = out_dir.join(cooked_file_name(mesh_id));
    let up_to_date = is_up_to_date(&mesh_path, AssetKind::Mesh, mesh_id, cache_key)
        && texture_ids.iter().all(|&id| {
            is_up_to_date(
                &out_dir.join(cooked_file_name(id)),
                AssetKind::Texture,
                id,
                cache_key,
            )
        });

    for (used, &id) in imported.images.iter().zip(&texture_ids) {
        let output_path = out_dir.join(cooked_file_name(id));
        if !up_to_date {
            let label = format!("{file}#{}", used.name);
            let (container, decoded) = image::decode_image(&used.encoded).map_err(|reason| {
                CliError::new(CliErrorKind::InvalidAssetSource)
                    .with_file(&used.origin)
                    .with_field(format!("images[{}]", used.image_index))
                    .with_detail(reason)
            })?;
            if container == image::ImageContainer::Jpeg {
                report.warnings.push(format!(
                    "{}: JPEG base color; ADR-0015 reserves JPEG for photographic albedo (prefer PNG)",
                    used.origin
                ));
            }
            let levels = image::build_mips(&decoded, settings.generate_mipmaps);
            let payload = image::encode_color_texture(&label, &levels, settings.texture_encoding)
                .map_err(|reason| {
                CliError::new(CliErrorKind::AssetCookFailed)
                    .with_file(&used.origin)
                    .with_field(format!("images[{}]", used.image_index))
                    .with_detail(reason)
            })?;
            write_asset(
                &output_path,
                AssetKind::Texture,
                id,
                cache_key,
                Vec::new(),
                &payload,
            )?;
        }
        report.assets.push(CookedAssetRecord {
            source: file.to_owned(),
            id,
            kind: AssetKind::Texture,
            name: used.name.clone(),
            output_path,
            cooked: !up_to_date,
        });
    }

    if !up_to_date {
        let payload = imported.mesh.encode(file).map_err(|error| {
            CliError::new(CliErrorKind::AssetCookFailed)
                .with_file(file)
                .with_field("meshes")
                .with_detail(
                    error
                        .detail()
                        .unwrap_or("cannot encode the mesh")
                        .to_owned(),
                )
                .with_cause(&error)
        })?;
        write_asset(
            &mesh_path,
            AssetKind::Mesh,
            mesh_id,
            cache_key,
            texture_ids,
            &payload,
        )?;
    }
    report.assets.push(CookedAssetRecord {
        source: file.to_owned(),
        id: mesh_id,
        kind: AssetKind::Mesh,
        name: imported.mesh_name,
        output_path: mesh_path,
        cooked: !up_to_date,
    });
    Ok(())
}

fn write_asset(
    output_path: &Path,
    kind: AssetKind,
    id: AssetId,
    cache_key: CacheKey,
    dependencies: Vec<AssetId>,
    payload: &[u8],
) -> Result<(), CliError> {
    let header = CookedAssetHeader {
        kind,
        id,
        cache_key,
        dependencies,
    };
    let bytes = encode_cooked_asset(&header, payload).map_err(|error| {
        CliError::new(CliErrorKind::AssetCookFailed)
            .with_file(output_path)
            .with_cause(&error)
    })?;
    write_atomically(output_path, &bytes)
}

/// Writes `bytes` to a sibling temporary file, then renames it over `path`,
/// so an interrupted cook never leaves a truncated file under the final name.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    fs::write(&temp, bytes)
        .and_then(|()| fs::rename(&temp, path))
        .map_err(|error| {
            let _ = fs::remove_file(&temp);
            CliError::new(CliErrorKind::AssetCookFailed)
                .with_file(path)
                .with_detail("cannot write the output file")
                .with_cause(&error)
        })
}

#[cfg(test)]
mod tests;
