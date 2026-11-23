//! End-to-end check of the ADR-0015 pipeline on the CPU: `spawn assets cook`
//! through the CLI entry point, then the runtime side (`spawn-assets`
//! `AssetStore` over a `spawn-io` `DirectorySource`) loading the mesh with its
//! texture dependencies and decoding both payloads with `spawn-render`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::fs;
use std::path::PathBuf;

use spawn_assets::{AssetCatalog, AssetKind, AssetStore, AssetStoreConfig, CATALOG_FILE_NAME};
use spawn_io::DirectorySource;
use spawn_render::{CookedMesh, TextureDescriptor, TextureFormat};

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

/// A single triangle with an embedded (data URI) buffer and texture, plus a
/// second untextured primitive sharing the vertices.
fn triangle_gltf() -> String {
    let mut bin = Vec::new();
    for v in [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    for v in [0.0_f32, 1.0, 1.0, 1.0, 0.0, 0.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    let texture = png_rgba(8, 8, &[10_u8, 20, 30, 255].repeat(64));
    format!(
        r#"{{
  "asset": {{"version": "2.0"}},
  "scenes": [{{"nodes": [0]}}],
  "nodes": [{{"mesh": 0}}],
  "meshes": [{{"name": "tri", "primitives": [
    {{"attributes": {{"POSITION": 0, "TEXCOORD_0": 1}}, "material": 0}},
    {{"attributes": {{"POSITION": 0}}}}
  ]}}],
  "materials": [{{"pbrMetallicRoughness": {{"baseColorTexture": {{"index": 0}}}}}}],
  "textures": [{{"source": 0}}],
  "images": [{{"uri": "data:image/png;base64,{}", "name": "albedo"}}],
  "buffers": [{{"uri": "data:application/octet-stream;base64,{}", "byteLength": {}}}],
  "bufferViews": [
    {{"buffer": 0, "byteOffset": 0, "byteLength": 36}},
    {{"buffer": 0, "byteOffset": 36, "byteLength": 24}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [1,1,0]}},
    {{"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2"}}
  ]
}}"#,
        base64(&texture),
        base64(&bin),
        bin.len()
    )
}

#[test]
fn cli_cook_then_runtime_store_loads_mesh_with_texture_dependencies() {
    let root = std::env::temp_dir().join(format!("spawn-cli-asset-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (src, out): (PathBuf, PathBuf) = (root.join("assets"), root.join("cooked"));
    fs::create_dir_all(src.join("props")).unwrap();
    fs::write(src.join("props/tri.gltf"), triangle_gltf()).unwrap();

    let mut stdout = Vec::new();
    spawn_cli::run_cli(
        [
            "spawn",
            "assets",
            "cook",
            "--source-dir",
            src.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        &mut stdout,
    )
    .unwrap();
    let text = String::from_utf8(stdout).unwrap();
    assert!(text.contains("created props/tri.gltf.meta"), "{text}");
    assert!(
        text.contains("spawn assets cook: 2 asset(s), 2 cooked"),
        "{text}"
    );
    assert!(src.join("props/tri.gltf.meta").is_file());

    let catalog_text = fs::read_to_string(out.join(CATALOG_FILE_NAME)).unwrap();
    let catalog = AssetCatalog::parse(CATALOG_FILE_NAME, &catalog_text).unwrap();
    let mesh_entry = catalog
        .find("props/tri.gltf", AssetKind::Mesh)
        .next()
        .unwrap();
    assert_eq!(mesh_entry.name, "tri");

    let mut store = AssetStore::new(
        DirectorySource::new(&out).unwrap(),
        AssetStoreConfig::default(),
    );
    let loaded = store.load_with_dependencies(mesh_entry.id).unwrap();
    assert_eq!(loaded.len(), 2, "texture first, then the mesh");
    let (texture_asset, mesh_asset) = (&loaded[0], &loaded[1]);
    assert_eq!(texture_asset.kind(), AssetKind::Texture);
    assert_eq!(mesh_asset.kind(), AssetKind::Mesh);
    assert_eq!(mesh_asset.dependencies(), &[texture_asset.id()]);

    let mesh = CookedMesh::decode("tri", mesh_asset.payload()).unwrap();
    assert_eq!(mesh.submeshes.len(), 2);
    assert_eq!(mesh.submeshes[0].texture_slot, 0);
    assert_eq!(
        mesh.submeshes[1].texture_slot,
        spawn_render::NO_TEXTURE_SLOT
    );
    assert_eq!(mesh.indices, vec![0, 1, 2, 3, 4, 5]);
    let texture = TextureDescriptor::decode_cooked("albedo", texture_asset.payload()).unwrap();
    assert_eq!(texture.format, TextureFormat::Bc7Srgb);
    assert_eq!(
        (texture.width, texture.height, texture.mip_level_count),
        (8, 8, 4)
    );

    // A second cook is a cache hit for both assets.
    let mut stdout = Vec::new();
    spawn_cli::run_cli(
        [
            "spawn",
            "assets",
            "cook",
            "--source-dir",
            src.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        &mut stdout,
    )
    .unwrap();
    let text = String::from_utf8(stdout).unwrap();
    assert!(text.contains("2 asset(s), 0 cooked"), "{text}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cook_rejects_missing_source_directory() {
    let error = spawn_cli::cook_assets(&spawn_cli::AssetCookOptions {
        source_dir: PathBuf::from("/nonexistent/spawn-assets-source"),
        out_dir: std::env::temp_dir().join("spawn-cli-asset-missing-out"),
    })
    .unwrap_err();
    assert_eq!(error.code(), "CLI-0001");
}
