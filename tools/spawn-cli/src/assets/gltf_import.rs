//! glTF 2.0 import: one static mesh (every triangle primitive of the default
//! scene, node transforms baked in) plus the base-color images its materials
//! use (ADR-0015).
//!
//! The `gltf` crate parses and validates the JSON and GLB container; buffers,
//! images and accessors are resolved here with every offset, stride and count
//! checked against the bytes actually present, so a malformed file returns
//! `CLI-0007` instead of panicking or allocating without bound (`SPN-INV-034`).
//!
//! Coordinate system: glTF is right-handed, +Y up, metres, like Spawn
//! (ADR-0010), so positions are not converted. glTF's `uv (0, 0)` is the
//! image's top-left texel, which is also where the cooked texture starts.

use gltf::Gltf;
use gltf::accessor::{Accessor, DataType, Dimensions};
use gltf::mesh::{Mode, Semantic};
use spawn_io::{ByteSource, VirtualPath};
use spawn_math::{Mat4, Vec3, Vec4};
use spawn_render::{
    CookedMesh, CookedSubmesh, MAX_MESH_INDICES, MAX_MESH_VERTICES, MAX_SUBMESHES, NO_TEXTURE_SLOT,
    TexturedMeshVertex,
};

use super::uri::{GltfUri, parse_gltf_uri};
use crate::error::{CliError, CliErrorKind};

/// Largest `.gltf` / `.glb` file read.
pub(crate) const MAX_GLTF_BYTES: usize = 512 * 1024 * 1024;
/// Largest external or embedded buffer read.
pub(crate) const MAX_BUFFER_BYTES: usize = 512 * 1024 * 1024;
/// Largest encoded image read.
pub(crate) const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;

/// A base-color image used by the mesh, in texture-slot order.
#[derive(Debug, Clone)]
pub(crate) struct UsedImage {
    /// glTF image index (stable across re-imports of the same file).
    pub image_index: usize,
    /// Image name, or `image<index>`.
    pub name: String,
    /// Where the encoded bytes came from (for diagnostics).
    pub origin: String,
    /// Encoded PNG/JPEG bytes.
    pub encoded: Vec<u8>,
}

/// Everything imported from one glTF file.
#[derive(Debug)]
pub(crate) struct ImportedGltf {
    /// Name of the first mesh, or the file stem.
    pub mesh_name: String,
    /// The baked static mesh; `texture_slot` indexes `images`.
    pub mesh: CookedMesh,
    /// Base-color images, one per texture slot.
    pub images: Vec<UsedImage>,
    /// Bytes of every external file read, in read order (cache key input).
    pub external_files: Vec<(String, Vec<u8>)>,
    /// Non-fatal findings (skipped primitives, generated normals, ...).
    pub warnings: Vec<String>,
}

fn invalid(file: &str, field: impl Into<String>, detail: impl Into<String>) -> CliError {
    CliError::new(CliErrorKind::InvalidAssetSource)
        .with_file(file)
        .with_field(field)
        .with_detail(detail)
}

/// Reads the file `uri` names relative to the glTF at `gltf_path`.
fn read_relative(
    source: &dyn ByteSource,
    gltf_path: &VirtualPath,
    file: &str,
    field: &str,
    relative: &str,
    max_bytes: usize,
    external_files: &mut Vec<(String, Vec<u8>)>,
) -> Result<Vec<u8>, CliError> {
    let path = VirtualPath::resolve(gltf_path.parent().as_ref(), relative).map_err(|error| {
        invalid(file, field, format!("cannot resolve `{relative}`")).with_cause(&error)
    })?;
    let bytes = source.read(&path, max_bytes).map_err(|error| {
        invalid(file, field, format!("cannot read `{}`", path.as_str())).with_cause(&error)
    })?;
    external_files.push((path.as_str().to_owned(), bytes.clone()));
    Ok(bytes)
}

/// Imports the glTF `bytes` read from `path` in `source`.
pub(crate) fn import_gltf(
    source: &dyn ByteSource,
    path: &VirtualPath,
    bytes: &[u8],
) -> Result<ImportedGltf, CliError> {
    let file = path.as_str();
    let Gltf { document, blob } = Gltf::from_slice(bytes).map_err(|error| {
        invalid(file, "document", "not a valid glTF 2.0 file").with_cause(&error)
    })?;
    if let Some(required) = document.extensions_required().next() {
        return Err(invalid(
            file,
            "extensionsRequired",
            format!("required extension `{required}` is not supported"),
        ));
    }
    let mut external_files = Vec::new();
    let mut warnings = Vec::new();

    // Buffers.
    let mut buffers = Vec::with_capacity(document.buffers().len());
    let mut blob = blob;
    for buffer in document.buffers() {
        let field = format!("buffers[{}]", buffer.index());
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => blob.take().ok_or_else(|| {
                invalid(file, &field, "refers to a GLB `BIN` chunk that is missing")
            })?,
            gltf::buffer::Source::Uri(uri) => match parse_gltf_uri(uri, MAX_BUFFER_BYTES)
                .map_err(|reason| invalid(file, format!("{field}.uri"), reason))?
            {
                GltfUri::Data(data) => data,
                GltfUri::Relative(relative) => read_relative(
                    source,
                    path,
                    file,
                    &format!("{field}.uri"),
                    &relative,
                    MAX_BUFFER_BYTES,
                    &mut external_files,
                )?,
            },
        };
        if data.len() < buffer.length() {
            return Err(invalid(
                file,
                format!("{field}.byteLength"),
                format!(
                    "declares {} bytes but only {} are present",
                    buffer.length(),
                    data.len()
                ),
            ));
        }
        buffers.push(data);
    }
    let ctx = Ctx {
        file,
        buffers: &buffers,
    };

    // Scene graph: the default scene, else the first, else every mesh at the origin.
    let mut instances: Vec<(gltf::Mesh<'_>, Mat4)> = Vec::new();
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next());
    if let Some(scene) = scene {
        let mut visited = vec![false; document.nodes().len()];
        let mut stack: Vec<(gltf::Node<'_>, Mat4)> =
            scene.nodes().map(|node| (node, Mat4::IDENTITY)).collect();
        stack.reverse();
        while let Some((node, parent)) = stack.pop() {
            let field = format!("nodes[{}]", node.index());
            match visited.get_mut(node.index()) {
                Some(seen) if !*seen => *seen = true,
                _ => {
                    return Err(invalid(
                        file,
                        field,
                        "node appears more than once in the scene (the hierarchy must be a tree)",
                    ));
                }
            }
            let local = Mat4::from_cols_array_2d(&node.transform().matrix());
            let world = parent.mul_mat4(&local);
            if !world.is_finite() {
                return Err(invalid(file, field, "transform is not finite"));
            }
            if let Some(mesh) = node.mesh() {
                instances.push((mesh, world));
            }
            // Reversed so the depth-first walk visits children in file order.
            let children: Vec<_> = node.children().collect();
            for child in children.into_iter().rev() {
                stack.push((child, world));
            }
        }
    } else {
        for mesh in document.meshes() {
            instances.push((mesh, Mat4::IDENTITY));
        }
    }

    let mut vertices: Vec<TexturedMeshVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut submeshes: Vec<CookedSubmesh> = Vec::new();
    let mut images: Vec<UsedImage> = Vec::new();
    let mut generated_normals = false;
    let mut mesh_name = None;

    for (mesh, world) in &instances {
        if mesh_name.is_none() {
            mesh_name = mesh.name().map(str::to_owned);
        }
        for primitive in mesh.primitives() {
            let field = format!("meshes[{}].primitives[{}]", mesh.index(), primitive.index());
            if primitive.mode() != Mode::Triangles {
                warnings.push(format!(
                    "{file}: {field}: skipped `{:?}` primitive (only triangle lists are imported)",
                    primitive.mode()
                ));
                continue;
            }
            let material = primitive.material();
            let pbr = material.pbr_metallic_roughness();
            let base_color = Vec4::from_array(pbr.base_color_factor());
            let (texture_slot, uv_set) = match pbr.base_color_texture() {
                Some(info) => {
                    let image = info.texture().source();
                    let slot = match images
                        .iter()
                        .position(|used| used.image_index == image.index())
                    {
                        Some(slot) => slot,
                        None => {
                            images.push(load_image(
                                &ctx,
                                source,
                                path,
                                &image,
                                &mut external_files,
                            )?);
                            images.len() - 1
                        }
                    };
                    (
                        u32::try_from(slot).unwrap_or(NO_TEXTURE_SLOT),
                        Some(info.tex_coord()),
                    )
                }
                None => (NO_TEXTURE_SLOT, None),
            };

            let positions = primitive
                .get(&Semantic::Positions)
                .ok_or_else(|| invalid(file, format!("{field}.attributes"), "has no POSITION"))?;
            let positions = read_vec3(&ctx, &positions, &format!("{field}.attributes.POSITION"))?;
            let count = positions.len();
            if vertices.len() + count > MAX_MESH_VERTICES {
                return Err(invalid(
                    file,
                    &field,
                    format!("the mesh would exceed {MAX_MESH_VERTICES} vertices"),
                ));
            }
            let normals = match primitive.get(&Semantic::Normals) {
                Some(accessor) => Some(read_vec3(
                    &ctx,
                    &accessor,
                    &format!("{field}.attributes.NORMAL"),
                )?),
                None => None,
            };
            let uvs = match uv_set {
                Some(set) => match primitive.get(&Semantic::TexCoords(set)) {
                    Some(accessor) => read_floats::<2>(
                        &ctx,
                        &accessor,
                        &format!("{field}.attributes.TEXCOORD_{set}"),
                    )?,
                    None => {
                        warnings.push(format!(
                            "{file}: {field}: base color texture uses TEXCOORD_{set}, which is missing; using (0, 0)"
                        ));
                        vec![[0.0; 2]; count]
                    }
                },
                None => vec![[0.0; 2]; count],
            };
            let colors = match primitive.get(&Semantic::Colors(0)) {
                Some(accessor) => {
                    read_colors(&ctx, &accessor, &format!("{field}.attributes.COLOR_0"))?
                }
                None => vec![[1.0; 4]; count],
            };
            for (name, len) in [
                ("NORMAL", normals.as_ref().map_or(count, Vec::len)),
                ("TEXCOORD", uvs.len()),
                ("COLOR_0", colors.len()),
            ] {
                if len != count {
                    return Err(invalid(
                        file,
                        format!("{field}.attributes.{name}"),
                        format!("has {len} elements but POSITION has {count}"),
                    ));
                }
            }

            let mut local_indices = match primitive.indices() {
                Some(accessor) => read_indices(&ctx, &accessor, &format!("{field}.indices"))?,
                None => (0..u32::try_from(count).unwrap_or(u32::MAX)).collect(),
            };
            if local_indices.is_empty() {
                continue;
            }
            if !local_indices.len().is_multiple_of(3) {
                return Err(invalid(
                    file,
                    format!("{field}.indices"),
                    format!(
                        "{} indices is not a whole number of triangles",
                        local_indices.len()
                    ),
                ));
            }
            if let Some(bad) = local_indices.iter().find(|&&index| index as usize >= count) {
                return Err(invalid(
                    file,
                    format!("{field}.indices"),
                    format!("index {bad} is out of range for {count} vertices"),
                ));
            }
            // A mirroring transform flips the winding; keep triangles counter-clockwise.
            if world.determinant() < 0.0 {
                for triangle in local_indices.as_chunks_mut::<3>().0 {
                    triangle.swap(1, 2);
                }
            }
            let normal_matrix = world.to_mat3().inverse().map(|m| m.transpose());
            let world_positions: Vec<Vec3> = positions
                .iter()
                .map(|&p| world.transform_point3(Vec3::from_array(p)))
                .collect();
            let world_normals: Vec<Vec3> = match &normals {
                Some(normals) => normals
                    .iter()
                    .map(|&n| {
                        let n = Vec3::from_array(n);
                        let transformed = match &normal_matrix {
                            Some(m) => m.mul_vec3(n),
                            None => world.transform_vector3(n),
                        };
                        transformed.normalize_or(Vec3::Y)
                    })
                    .collect(),
                None => {
                    generated_normals = true;
                    smooth_normals(&world_positions, &local_indices)
                }
            };
            let base_vertex = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
            for i in 0..count {
                let (Some(&position), Some(&normal), Some(&uv), Some(&color)) = (
                    world_positions.get(i),
                    world_normals.get(i),
                    uvs.get(i),
                    colors.get(i),
                ) else {
                    break;
                };
                vertices.push(TexturedMeshVertex::new(
                    position,
                    normal,
                    uv,
                    Vec4::from_array(color),
                ));
            }
            let first_index = u32::try_from(indices.len()).unwrap_or(u32::MAX);
            if indices.len() + local_indices.len() > MAX_MESH_INDICES {
                return Err(invalid(
                    file,
                    &field,
                    format!("the mesh would exceed {MAX_MESH_INDICES} indices"),
                ));
            }
            indices.extend(local_indices.iter().map(|&index| index + base_vertex));
            if submeshes.len() == MAX_SUBMESHES {
                return Err(invalid(
                    file,
                    &field,
                    format!("the mesh would exceed {MAX_SUBMESHES} primitives"),
                ));
            }
            submeshes.push(CookedSubmesh {
                first_index,
                index_count: u32::try_from(local_indices.len()).unwrap_or(u32::MAX),
                texture_slot,
                base_color,
            });
        }
    }
    if submeshes.is_empty() {
        return Err(invalid(
            file,
            "meshes",
            "the scene has no triangle primitives to import",
        ));
    }
    if generated_normals {
        warnings.push(format!(
            "{file}: some primitives have no NORMAL; generated smooth normals"
        ));
    }
    let mesh_name = mesh_name.unwrap_or_else(|| {
        let name = path.file_name();
        name.rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .to_owned()
    });
    Ok(ImportedGltf {
        mesh_name,
        mesh: CookedMesh::new(vertices, indices, submeshes),
        images,
        external_files,
        warnings,
    })
}

fn load_image(
    ctx: &Ctx<'_>,
    source: &dyn ByteSource,
    path: &VirtualPath,
    image: &gltf::Image<'_>,
    external_files: &mut Vec<(String, Vec<u8>)>,
) -> Result<UsedImage, CliError> {
    let field = format!("images[{}]", image.index());
    let (origin, encoded) = match image.source() {
        gltf::image::Source::View { view, .. } => {
            let buffer = ctx.buffers.get(view.buffer().index()).ok_or_else(|| {
                invalid(
                    ctx.file,
                    format!("{field}.bufferView"),
                    "refers to a missing buffer",
                )
            })?;
            let end = view.offset().checked_add(view.length());
            let bytes = end
                .and_then(|end| buffer.get(view.offset()..end))
                .ok_or_else(|| {
                    invalid(
                        ctx.file,
                        format!("{field}.bufferView"),
                        "buffer view lies outside its buffer",
                    )
                })?;
            if bytes.len() > MAX_IMAGE_BYTES {
                return Err(invalid(
                    ctx.file,
                    &field,
                    format!("encoded image exceeds {MAX_IMAGE_BYTES} bytes"),
                ));
            }
            (format!("{} {field}", ctx.file), bytes.to_vec())
        }
        gltf::image::Source::Uri { uri, .. } => match parse_gltf_uri(uri, MAX_IMAGE_BYTES)
            .map_err(|reason| invalid(ctx.file, format!("{field}.uri"), reason))?
        {
            GltfUri::Data(data) => (format!("{} {field}", ctx.file), data),
            GltfUri::Relative(relative) => {
                let bytes = read_relative(
                    source,
                    path,
                    ctx.file,
                    &format!("{field}.uri"),
                    &relative,
                    MAX_IMAGE_BYTES,
                    external_files,
                )?;
                let origin = external_files
                    .last()
                    .map_or_else(|| relative.clone(), |(name, _)| name.clone());
                (origin, bytes)
            }
        },
    };
    Ok(UsedImage {
        image_index: image.index(),
        name: image
            .name()
            .map_or_else(|| format!("image{}", image.index()), str::to_owned),
        origin,
        encoded,
    })
}

/// Area-weighted vertex normals of an indexed triangle list.
fn smooth_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut normals = vec![Vec3::ZERO; positions.len()];
    for triangle in indices.as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|i| i as usize);
        let (Some(&pa), Some(&pb), Some(&pc)) =
            (positions.get(a), positions.get(b), positions.get(c))
        else {
            continue;
        };
        let face = (pb - pa).cross(pc - pa);
        for i in [a, b, c] {
            if let Some(n) = normals.get_mut(i) {
                *n += face;
            }
        }
    }
    normals
        .into_iter()
        .map(|n| n.normalize_or(Vec3::Y))
        .collect()
}

struct Ctx<'a> {
    file: &'a str,
    buffers: &'a [Vec<u8>],
}

/// A bounds-checked view of an accessor's elements.
struct Elements<'a> {
    data: &'a [u8],
    start: usize,
    stride: usize,
    count: usize,
    components: usize,
    data_type: DataType,
    normalized: bool,
}

impl Elements<'_> {
    fn raw(&self, element: usize, component: usize) -> Option<&[u8]> {
        let size = self.data_type.size();
        let at = self.start + element * self.stride + component * size;
        self.data.get(at..at + size)
    }

    fn float(&self, element: usize, component: usize) -> f32 {
        let Some(raw) = self.raw(element, component) else {
            return 0.0;
        };
        match (self.data_type, raw) {
            (DataType::F32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]),
            (DataType::U8, &[a]) if self.normalized => f32::from(a) / 255.0,
            (DataType::U8, &[a]) => f32::from(a),
            (DataType::I8, &[a]) if self.normalized => (f32::from(a as i8) / 127.0).max(-1.0),
            (DataType::I8, &[a]) => f32::from(a as i8),
            (DataType::U16, &[a, b]) if self.normalized => {
                f32::from(u16::from_le_bytes([a, b])) / 65535.0
            }
            (DataType::U16, &[a, b]) => f32::from(u16::from_le_bytes([a, b])),
            (DataType::I16, &[a, b]) if self.normalized => {
                (f32::from(i16::from_le_bytes([a, b])) / 32767.0).max(-1.0)
            }
            (DataType::I16, &[a, b]) => f32::from(i16::from_le_bytes([a, b])),
            (DataType::U32, &[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]) as f32,
            _ => 0.0,
        }
    }

    fn integer(&self, element: usize) -> Option<u32> {
        match (self.data_type, self.raw(element, 0)?) {
            (DataType::U8, &[a]) => Some(u32::from(a)),
            (DataType::U16, &[a, b]) => Some(u32::from(u16::from_le_bytes([a, b]))),
            (DataType::U32, &[a, b, c, d]) => Some(u32::from_le_bytes([a, b, c, d])),
            _ => None,
        }
    }
}

/// Validates `accessor` and returns its elements, or `None` when it has no
/// buffer view (every element is zero).
fn elements<'a>(
    ctx: &Ctx<'a>,
    accessor: &Accessor<'_>,
    field: &str,
    allowed: &[Dimensions],
    max_count: usize,
) -> Result<Option<Elements<'a>>, CliError> {
    let file = ctx.file;
    if accessor.sparse().is_some() {
        return Err(invalid(file, field, "sparse accessors are not supported"));
    }
    let dimensions = accessor.dimensions();
    if !allowed.contains(&dimensions) {
        return Err(invalid(
            file,
            field,
            format!("has type {dimensions:?}; expected one of {allowed:?}"),
        ));
    }
    let count = accessor.count();
    if count > max_count {
        return Err(invalid(
            file,
            field,
            format!("has {count} elements, more than the limit of {max_count}"),
        ));
    }
    let Some(view) = accessor.view() else {
        return Ok(None);
    };
    let data = ctx
        .buffers
        .get(view.buffer().index())
        .ok_or_else(|| invalid(file, field, "refers to a missing buffer"))?;
    let components = dimensions.multiplicity();
    let element_size = components * accessor.data_type().size();
    let stride = view.stride().unwrap_or(element_size);
    if stride < element_size {
        return Err(invalid(
            file,
            field,
            format!("byteStride {stride} is smaller than the element size {element_size}"),
        ));
    }
    let view_end = view
        .offset()
        .checked_add(view.length())
        .filter(|&end| end <= data.len())
        .ok_or_else(|| invalid(file, field, "buffer view lies outside its buffer"))?;
    let start = view
        .offset()
        .checked_add(accessor.offset())
        .ok_or_else(|| invalid(file, field, "byteOffset overflows"))?;
    if count > 0 {
        let end = (count - 1)
            .checked_mul(stride)
            .and_then(|span| span.checked_add(start))
            .and_then(|last| last.checked_add(element_size));
        if end.is_none_or(|end| end > view_end) {
            return Err(invalid(
                file,
                field,
                format!(
                    "{count} elements of {element_size} bytes (stride {stride}) overrun the buffer view"
                ),
            ));
        }
    }
    Ok(Some(Elements {
        data,
        start,
        stride,
        count,
        components,
        data_type: accessor.data_type(),
        normalized: accessor.normalized(),
    }))
}

fn read_floats<const N: usize>(
    ctx: &Ctx<'_>,
    accessor: &Accessor<'_>,
    field: &str,
) -> Result<Vec<[f32; N]>, CliError> {
    let dims = match N {
        2 => Dimensions::Vec2,
        3 => Dimensions::Vec3,
        _ => Dimensions::Vec4,
    };
    let Some(elements) = elements(ctx, accessor, field, &[dims], MAX_MESH_VERTICES)? else {
        return Ok(vec![[0.0; N]; accessor.count()]);
    };
    Ok((0..elements.count)
        .map(|element| std::array::from_fn(|c| elements.float(element, c)))
        .collect())
}

fn read_vec3(
    ctx: &Ctx<'_>,
    accessor: &Accessor<'_>,
    field: &str,
) -> Result<Vec<[f32; 3]>, CliError> {
    let values = read_floats::<3>(ctx, accessor, field)?;
    if values.iter().flatten().any(|v| !v.is_finite()) {
        return Err(invalid(ctx.file, field, "contains a non-finite value"));
    }
    Ok(values)
}

fn read_colors(
    ctx: &Ctx<'_>,
    accessor: &Accessor<'_>,
    field: &str,
) -> Result<Vec<[f32; 4]>, CliError> {
    let Some(elements) = elements(
        ctx,
        accessor,
        field,
        &[Dimensions::Vec3, Dimensions::Vec4],
        MAX_MESH_VERTICES,
    )?
    else {
        return Ok(vec![[0.0, 0.0, 0.0, 1.0]; accessor.count()]);
    };
    Ok((0..elements.count)
        .map(|element| {
            std::array::from_fn(|c| {
                if c < elements.components {
                    elements.float(element, c)
                } else {
                    1.0
                }
            })
        })
        .collect())
}

fn read_indices(ctx: &Ctx<'_>, accessor: &Accessor<'_>, field: &str) -> Result<Vec<u32>, CliError> {
    let Some(elements) = elements(
        ctx,
        accessor,
        field,
        &[Dimensions::Scalar],
        MAX_MESH_INDICES,
    )?
    else {
        return Ok(vec![0; accessor.count()]);
    };
    (0..elements.count)
        .map(|element| {
            elements.integer(element).ok_or_else(|| {
                invalid(
                    ctx.file,
                    field,
                    format!(
                        "component type {:?} is not an index type",
                        elements.data_type
                    ),
                )
            })
        })
        .collect()
}
