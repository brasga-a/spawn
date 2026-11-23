#![allow(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use proptest::prelude::*;
use spawn_assets::{AssetCatalog, AssetKind, AssetMeta, TextureEncoding, decode_cooked_asset};
use spawn_io::MemorySource;
use spawn_render::{CookedMesh, NO_TEXTURE_SLOT, TextureDescriptor, TextureFormat};

use super::*;

static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "spawn-cli-assets-{}-{}-{name}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(rgba).unwrap();
    }
    out
}

/// Binary data of a unit quad: positions, normals, uvs (4 vertices) and 6 u16 indices.
fn quad_bin() -> Vec<u8> {
    let mut bin = Vec::new();
    for p in [
        [0.0_f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    ] {
        for v in p {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    for _ in 0..4 {
        for v in [0.0_f32, 0.0, 1.0] {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    for uv in [[0.0_f32, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]] {
        for v in uv {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    for i in [0_u16, 1, 2, 2, 1, 3] {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    bin
}

/// glTF JSON for the quad. `buffer_uri` is `None` for GLB; `image` is the
/// image object JSON; `translation_x` and `scale_x` set the node transform.
fn quad_json(buffer_uri: Option<&str>, bin_len: usize, image: &str, scale_x: f32) -> String {
    let uri = buffer_uri.map_or_else(String::new, |uri| format!(r#""uri":"{uri}","#));
    format!(
        r#"{{
  "asset": {{"version": "2.0"}},
  "scene": 0,
  "scenes": [{{"nodes": [0]}}],
  "nodes": [{{"mesh": 0, "name": "root", "translation": [10, 0, 0], "scale": [{scale_x}, 1, 1]}}],
  "meshes": [{{"name": "quad", "primitives": [{{
    "attributes": {{"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}},
    "indices": 3, "material": 0
  }}]}}],
  "materials": [{{"pbrMetallicRoughness": {{
    "baseColorFactor": [1, 0.5, 0.25, 1],
    "baseColorTexture": {{"index": 0}}
  }}}}],
  "textures": [{{"source": 0}}],
  "images": [{image}],
  "buffers": [{{{uri}"byteLength": {bin_len}}}],
  "bufferViews": [
    {{"buffer": 0, "byteOffset": 0, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": 48, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": 96, "byteLength": 32}},
    {{"buffer": 0, "byteOffset": 128, "byteLength": 12}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0,0,0], "max": [1,1,0]}},
    {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}},
    {{"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"}},
    {{"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}}
  ]
}}"#
    )
}

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2_u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

/// A GLB quad with a 2x2 PNG embedded through buffer view 4.
fn quad_glb() -> Vec<u8> {
    let texture = png(
        2,
        2,
        &[
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ],
    );
    let mut bin = quad_bin();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let image_offset = bin.len();
    bin.extend_from_slice(&texture);
    let json = quad_json(
        None,
        bin.len(),
        r#"{"bufferView": 4, "mimeType": "image/png", "name": "checker"}"#,
        1.0,
    )
    .replace(
        r#"{"buffer": 0, "byteOffset": 128, "byteLength": 12}"#,
        &format!(
            r#"{{"buffer": 0, "byteOffset": 128, "byteLength": 12}},
    {{"buffer": 0, "byteOffset": {image_offset}, "byteLength": {}}}"#,
            texture.len()
        ),
    );
    glb(&json, &bin)
}

fn write_gltf_project(dir: &std::path::Path, scale_x: f32) {
    fs::create_dir_all(dir.join("models/textures")).unwrap();
    let bin = quad_bin();
    fs::write(dir.join("models/quad.bin"), &bin).unwrap();
    fs::write(
        dir.join("models/textures/base color.png"),
        png(4, 4, &[200_u8, 100, 50, 255].repeat(16)),
    )
    .unwrap();
    fs::write(
        dir.join("models/quad.gltf"),
        quad_json(
            Some("quad.bin"),
            bin.len(),
            r#"{"uri": "textures/base%20color.png", "name": "base"}"#,
            scale_x,
        ),
    )
    .unwrap();
}

fn options(source: &std::path::Path, out: &std::path::Path) -> AssetCookOptions {
    AssetCookOptions {
        source_dir: source.to_path_buf(),
        out_dir: out.to_path_buf(),
    }
}

#[test]
fn cooks_gltf_mesh_and_texture_then_hits_the_cache() {
    let root = temp_dir("cook");
    let (src, out) = (root.join("src"), root.join("out"));
    write_gltf_project(&src, 1.0);

    let report = cook_assets(&options(&src, &out)).unwrap();
    assert_eq!(
        report.created_meta,
        vec!["models/quad.gltf.meta".to_owned()]
    );
    assert_eq!(report.assets.len(), 2);
    assert!(report.assets.iter().all(|asset| asset.cooked));

    let meta_text = fs::read_to_string(src.join("models/quad.gltf.meta")).unwrap();
    let meta = AssetMeta::parse("quad.gltf.meta", &meta_text).unwrap();
    let mesh_record = report
        .assets
        .iter()
        .find(|a| a.kind == AssetKind::Mesh)
        .unwrap();
    let texture_record = report
        .assets
        .iter()
        .find(|a| a.kind == AssetKind::Texture)
        .unwrap();
    assert_eq!(mesh_record.id, meta.id);
    assert_eq!(mesh_record.name, "quad");
    assert_eq!(texture_record.id, meta.id.derive(AssetKind::Texture, 0));
    assert_eq!(texture_record.name, "base");

    // Mesh: transform baked, texture slot 0 -> dependency 0 -> the texture.
    let mesh_bytes = fs::read(&mesh_record.output_path).unwrap();
    let mesh_view = decode_cooked_asset("mesh", &mesh_bytes).unwrap();
    assert_eq!(mesh_view.header.kind, AssetKind::Mesh);
    assert_eq!(mesh_view.header.dependencies, vec![texture_record.id]);
    let mesh = CookedMesh::decode("mesh", mesh_view.payload).unwrap();
    assert_eq!(mesh.vertices.len(), 4);
    assert_eq!(mesh.indices, vec![0, 1, 2, 2, 1, 3]);
    assert_eq!(mesh.submeshes.len(), 1);
    assert_eq!(mesh.submeshes[0].texture_slot, 0);
    assert_eq!(
        mesh.submeshes[0].base_color.to_array(),
        [1.0, 0.5, 0.25, 1.0]
    );
    assert_eq!(mesh.bounds_min.to_array(), [10.0, 0.0, 0.0]);
    assert_eq!(mesh.bounds_max.to_array(), [11.0, 1.0, 0.0]);
    assert_eq!(mesh.vertices[0].uv, [0.0, 1.0]);

    // Texture: BC7 sRGB, full mip chain (4x4, 2x2, 1x1).
    let texture_bytes = fs::read(&texture_record.output_path).unwrap();
    let texture_view = decode_cooked_asset("texture", &texture_bytes).unwrap();
    let texture = TextureDescriptor::decode_cooked("texture", texture_view.payload).unwrap();
    assert_eq!(texture.format, TextureFormat::Bc7Srgb);
    assert_eq!(
        (texture.width, texture.height, texture.mip_level_count),
        (4, 4, 3)
    );

    let catalog_text = fs::read_to_string(&report.catalog_path).unwrap();
    let catalog = AssetCatalog::parse("catalog.ron", &catalog_text).unwrap();
    assert_eq!(catalog.find("models/quad.gltf", AssetKind::Mesh).count(), 1);
    assert_eq!(
        catalog.find("models/quad.gltf", AssetKind::Texture).count(),
        1
    );

    // Second run: the sidecar is reused and every output is current.
    let again = cook_assets(&options(&src, &out)).unwrap();
    assert!(again.created_meta.is_empty());
    assert!(again.assets.iter().all(|asset| !asset.cooked));
    assert_eq!(
        fs::read_to_string(src.join("models/quad.gltf.meta")).unwrap(),
        meta_text
    );

    // Editing a referenced image invalidates the cache; IDs stay stable.
    fs::write(
        src.join("models/textures/base color.png"),
        png(4, 4, &[1_u8, 2, 3, 255].repeat(16)),
    )
    .unwrap();
    let edited = cook_assets(&options(&src, &out)).unwrap();
    assert!(edited.assets.iter().all(|asset| asset.cooked));
    assert_eq!(edited.assets, report.assets);

    // Changing the sidecar settings also invalidates it.
    let rgba_meta = AssetMeta::new(
        meta.id,
        ImporterSettings::Gltf(GltfImportSettings {
            texture_encoding: TextureEncoding::Rgba8,
            generate_mipmaps: false,
        }),
    );
    fs::write(
        src.join("models/quad.gltf.meta"),
        rgba_meta.to_ron().unwrap(),
    )
    .unwrap();
    let rgba = cook_assets(&options(&src, &out)).unwrap();
    assert!(rgba.assets.iter().all(|asset| asset.cooked));
    let texture_bytes = fs::read(&texture_record.output_path).unwrap();
    let texture_view = decode_cooked_asset("texture", &texture_bytes).unwrap();
    let texture = TextureDescriptor::decode_cooked("texture", texture_view.payload).unwrap();
    assert_eq!(texture.format, TextureFormat::Rgba8Srgb);
    assert_eq!(texture.mip_level_count, 1);
    assert_eq!(&texture.data[..4], &[1, 2, 3, 255]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mirrored_nodes_keep_counter_clockwise_winding() {
    let root = temp_dir("mirror");
    let (src, out) = (root.join("src"), root.join("out"));
    write_gltf_project(&src, -1.0);
    let report = cook_assets(&options(&src, &out)).unwrap();
    let mesh_record = report
        .assets
        .iter()
        .find(|a| a.kind == AssetKind::Mesh)
        .unwrap();
    let bytes = fs::read(&mesh_record.output_path).unwrap();
    let mesh =
        CookedMesh::decode("mesh", decode_cooked_asset("m", &bytes).unwrap().payload).unwrap();
    assert_eq!(mesh.indices, vec![0, 2, 1, 2, 3, 1]);
    assert_eq!(mesh.bounds_min.to_array(), [9.0, 0.0, 0.0]);
    // The normal stays +Z: the inverse-transpose of a mirror in X keeps Z.
    assert_eq!(mesh.vertices[0].normal.to_array(), [0.0, 0.0, 1.0]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn glb_with_embedded_image_cooks() {
    let source_path = VirtualPath::new("quad.glb").unwrap();
    let source = MemorySource::new("mem");
    let bytes = quad_glb();
    let imported = gltf_import::import_gltf(&source, &source_path, &bytes).unwrap();
    assert_eq!(imported.images.len(), 1);
    assert_eq!(imported.images[0].name, "checker");
    assert!(imported.external_files.is_empty());
    let (_, decoded) = image::decode_image(&imported.images[0].encoded).unwrap();
    assert_eq!(&decoded.pixels[..4], &[255, 0, 0, 255]);
}

fn import_error(json: &str, files: &[(&str, &[u8])]) -> CliError {
    let mut source = MemorySource::new("mem");
    for (name, data) in files {
        source.insert(VirtualPath::new(name).unwrap(), data.to_vec());
    }
    let path = VirtualPath::new("models/quad.gltf").unwrap();
    gltf_import::import_gltf(&source, &path, json.as_bytes()).unwrap_err()
}

#[test]
fn malformed_sources_name_file_field_and_reason() {
    let bin = quad_bin();
    let image = r#"{"uri": "t.png"}"#;
    let png_bytes = png(1, 1, &[1, 2, 3, 4]);
    let files: [(&str, &[u8]); 2] = [("models/quad.bin", &bin), ("models/t.png", &png_bytes)];

    // Not glTF at all.
    let error = import_error("{ nope", &files);
    assert_eq!(error.code(), "CLI-0007");
    assert_eq!(error.file(), Some("models/quad.gltf"));

    // Missing external buffer.
    let error = import_error(
        &quad_json(Some("missing.bin"), bin.len(), image, 1.0),
        &files,
    );
    assert_eq!(error.code(), "CLI-0007");
    assert_eq!(error.field(), Some("buffers[0].uri"));

    // A reference that leaves the source root.
    let error = import_error(
        &quad_json(Some("../../secret.bin"), bin.len(), image, 1.0),
        &files,
    );
    assert_eq!(error.field(), Some("buffers[0].uri"));

    // Accessor overrunning its buffer view.
    let json = quad_json(Some("quad.bin"), bin.len(), image, 1.0).replace(
        r#""count": 4, "type": "VEC3", "min""#,
        r#""count": 5, "type": "VEC3", "min""#,
    );
    let error = import_error(&json, &files);
    assert_eq!(
        error.field(),
        Some("meshes[0].primitives[0].attributes.POSITION")
    );
    assert!(error.detail().unwrap().contains("overrun"), "{error}");

    // Index out of range.
    let mut bad_bin = bin.clone();
    let last = bad_bin.len() - 2;
    bad_bin[last..].copy_from_slice(&9_u16.to_le_bytes());
    let bad_files: [(&str, &[u8]); 2] =
        [("models/quad.bin", &bad_bin), ("models/t.png", &png_bytes)];
    let error = import_error(
        &quad_json(Some("quad.bin"), bin.len(), image, 1.0),
        &bad_files,
    );
    assert_eq!(error.field(), Some("meshes[0].primitives[0].indices"));

    // Declared buffer longer than the file.
    let error = import_error(
        &quad_json(Some("quad.bin"), bin.len() + 4, image, 1.0),
        &files,
    );
    assert_eq!(error.field(), Some("buffers[0].byteLength"));

    // Unsupported required extension.
    let json = quad_json(Some("quad.bin"), bin.len(), image, 1.0).replacen(
        "\"scene\": 0,",
        "\"scene\": 0, \"extensionsUsed\": [\"KHR_draco_mesh_compression\"], \"extensionsRequired\": [\"KHR_draco_mesh_compression\"],",
        1,
    );
    // `gltf`'s validation already rejects it; the report names the extension.
    let error = import_error(&json, &files);
    assert_eq!(error.code(), "CLI-0007");
    assert!(error.to_string().contains("extensionsRequired"), "{error}");
}

#[test]
fn invalid_meta_and_image_fail_the_cook_with_located_errors() {
    let root = temp_dir("badmeta");
    let (src, out) = (root.join("src"), root.join("out"));
    write_gltf_project(&src, 1.0);
    fs::write(src.join("models/quad.gltf.meta"), "(version: 1, id: \"x\")").unwrap();
    let error = cook_assets(&options(&src, &out)).unwrap_err();
    assert_eq!(error.code(), "CLI-0007");
    assert_eq!(error.file(), Some("models/quad.gltf.meta"));

    fs::remove_file(src.join("models/quad.gltf.meta")).unwrap();
    fs::write(src.join("models/textures/base color.png"), b"not an image").unwrap();
    let error = cook_assets(&options(&src, &out)).unwrap_err();
    assert_eq!(error.code(), "CLI-0007");
    assert_eq!(error.file(), Some("models/textures/base color.png"));
    assert_eq!(error.field(), Some("images[0]"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn primitives_without_texture_or_normals_import() {
    let bin = quad_bin();
    let json = quad_json(Some("quad.bin"), bin.len(), r#"{"uri": "t.png"}"#, 1.0)
        .replace(r#""NORMAL": 1, "#, "")
        .replace(
            r#",
    "baseColorTexture": {"index": 0}"#,
            "",
        );
    let mut source = MemorySource::new("mem");
    source.insert(VirtualPath::new("models/quad.bin").unwrap(), bin);
    let path = VirtualPath::new("models/quad.gltf").unwrap();
    let imported = gltf_import::import_gltf(&source, &path, json.as_bytes()).unwrap();
    assert!(imported.images.is_empty());
    assert_eq!(imported.mesh.submeshes[0].texture_slot, NO_TEXTURE_SLOT);
    assert!(
        imported
            .warnings
            .iter()
            .any(|w| w.contains("generated smooth normals"))
    );
    for vertex in &imported.mesh.vertices {
        assert_eq!(vertex.normal.to_array(), [0.0, 0.0, 1.0]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Untrusted glTF input never panics (`SPN-INV-034`).
    #[test]
    fn import_never_panics_on_corrupted_glb(
        flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..16),
        cut in any::<prop::sample::Index>(),
    ) {
        let mut bytes = quad_glb();
        for (index, value) in flips {
            let at = index.index(bytes.len());
            bytes[at] = value;
        }
        bytes.truncate(cut.index(bytes.len() + 1));
        let source = MemorySource::new("mem");
        let path = VirtualPath::new("fuzz.glb").unwrap();
        if let Ok(imported) = gltf_import::import_gltf(&source, &path, &bytes) {
            for used in &imported.images {
                let _ = image::decode_image(&used.encoded);
            }
            let _ = imported.mesh.encode("fuzz");
        }
    }

    #[test]
    fn import_never_panics_on_arbitrary_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let source = MemorySource::new("mem");
        let path = VirtualPath::new("fuzz.gltf").unwrap();
        let _ = gltf_import::import_gltf(&source, &path, &bytes);
        let _ = image::decode_image(&bytes);
    }
}
