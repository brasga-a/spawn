//! Versioned cooked static mesh payload (`SPNMESH\0`, ADR-0015 decision 5).
//!
//! Always compiled, GPU-free, `#![forbid(unsafe_code)]` and
//! `#![deny(clippy::indexing_slicing)]`. Payloads are untrusted: counts are
//! bounded before allocating and every vertex, index and submesh is validated.
//!
//! Layout (little-endian):
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 8 | magic `SPNMESH\0` |
//! | 8 | 4 | format version ([`MESH_FORMAT_VERSION`]) |
//! | 12 | 4 | vertex count `v` |
//! | 16 | 4 | index count `i` |
//! | 20 | 4 | submesh count `s` |
//! | 24 | 24 | bounds: `min.xyz`, `max.xyz` (`f32`) |
//! | 48 | 32·s | submeshes: `first_index`, `index_count`, `texture_slot` (`u32::MAX`: none), reserved, `base_color` (4 × `f32`) |
//! | … | 48·v | [`TexturedMeshVertex`]es (12 × `f32`) |
//! | … | 4·i | `u32` indices |
//!
//! `texture_slot` indexes the dependency list of the asset envelope that
//! carries the payload (`spawn-assets`), so this format never names asset IDs.

#![forbid(unsafe_code)]
#![deny(clippy::indexing_slicing)]

use spawn_math::{Vec3, Vec4};

use crate::error::{RenderError, RenderErrorKind};
use crate::mesh::{
    MAX_MESH_INDICES, MAX_MESH_VERTICES, TEXTURED_MESH_VERTEX_STRIDE, TexturedMeshDescriptor,
    TexturedMeshVertex,
};

/// Magic bytes of a cooked mesh payload.
pub const MESH_MAGIC: [u8; 8] = *b"SPNMESH\0";

/// Current cooked mesh payload version.
pub const MESH_FORMAT_VERSION: u32 = 1;

/// Most submeshes one cooked mesh may have.
pub const MAX_SUBMESHES: usize = 4096;

/// `texture_slot` value of a submesh without a base color texture.
pub const NO_TEXTURE_SLOT: u32 = u32::MAX;

const HEADER_BYTES: usize = 48;
const SUBMESH_BYTES: usize = 32;

/// One draw range of a cooked mesh and its material parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CookedSubmesh {
    /// First index of the range.
    pub first_index: u32,
    /// Number of indices (a multiple of 3).
    pub index_count: u32,
    /// Dependency slot of the base color texture, or [`NO_TEXTURE_SLOT`].
    pub texture_slot: u32,
    /// Linear RGBA base color factor multiplied with the texture.
    pub base_color: Vec4,
}

/// A decoded, validated cooked mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedMesh {
    /// Vertices shared by every submesh.
    pub vertices: Vec<TexturedMeshVertex>,
    /// Triangle-list indices.
    pub indices: Vec<u32>,
    /// Draw ranges with their materials.
    pub submeshes: Vec<CookedSubmesh>,
    /// Smallest corner of the local-space bounding box.
    pub bounds_min: Vec3,
    /// Largest corner of the local-space bounding box.
    pub bounds_max: Vec3,
}

impl CookedMesh {
    /// Builds a mesh and computes its bounds from the vertices.
    pub fn new(
        vertices: Vec<TexturedMeshVertex>,
        indices: Vec<u32>,
        submeshes: Vec<CookedSubmesh>,
    ) -> Self {
        let mut bounds_min = Vec3::splat(f32::INFINITY);
        let mut bounds_max = Vec3::splat(f32::NEG_INFINITY);
        for vertex in &vertices {
            bounds_min = bounds_min.min(vertex.position);
            bounds_max = bounds_max.max(vertex.position);
        }
        if vertices.is_empty() {
            bounds_min = Vec3::ZERO;
            bounds_max = Vec3::ZERO;
        }
        Self {
            vertices,
            indices,
            submeshes,
            bounds_min,
            bounds_max,
        }
    }

    /// Upload descriptor of the whole vertex and index buffer.
    pub fn descriptor<'a>(&'a self, label: &'a str) -> TexturedMeshDescriptor<'a> {
        TexturedMeshDescriptor::new(label, &self.vertices, &self.indices)
    }

    /// Checks the mesh as [`CookedMesh::decode`] would (`REND-0016`).
    #[track_caller]
    pub fn validate(&self, label: &str) -> Result<(), RenderError> {
        let corrupt = |detail: String| {
            RenderError::new(RenderErrorKind::InvalidCookedAsset)
                .with_detail(format!("cooked mesh `{label}`: {detail}"))
        };
        self.descriptor(label)
            .validate()
            .map_err(|error| corrupt(error.detail().unwrap_or_default().to_owned()))?;
        if self.submeshes.is_empty() || self.submeshes.len() > MAX_SUBMESHES {
            return Err(corrupt(format!(
                "submesh count {} must be within 1..={MAX_SUBMESHES}",
                self.submeshes.len()
            )));
        }
        let index_count = self.indices.len() as u64;
        for (i, submesh) in self.submeshes.iter().enumerate() {
            let end = u64::from(submesh.first_index) + u64::from(submesh.index_count);
            if submesh.index_count == 0
                || !submesh.index_count.is_multiple_of(3)
                || !submesh.first_index.is_multiple_of(3)
                || end > index_count
            {
                return Err(corrupt(format!(
                    "submesh[{i}] range {}..{end} is not a non-empty triangle range within {index_count} indices",
                    submesh.first_index
                )));
            }
            if !submesh.base_color.is_finite() {
                return Err(corrupt(format!("submesh[{i}] base color is not finite")));
            }
        }
        if !self.bounds_min.is_finite()
            || !self.bounds_max.is_finite()
            || self.bounds_min.x > self.bounds_max.x
            || self.bounds_min.y > self.bounds_max.y
            || self.bounds_min.z > self.bounds_max.z
        {
            return Err(corrupt("bounds are not finite or min > max".to_owned()));
        }
        Ok(())
    }

    /// Encodes this mesh as a cooked `SPNMESH\0` payload.
    #[track_caller]
    pub fn encode(&self, label: &str) -> Result<Vec<u8>, RenderError> {
        self.validate(label)?;
        let total = HEADER_BYTES
            + self.submeshes.len() * SUBMESH_BYTES
            + self.vertices.len() * TEXTURED_MESH_VERTEX_STRIDE as usize
            + self.indices.len() * 4;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&MESH_MAGIC);
        for word in [
            MESH_FORMAT_VERSION,
            count_u32(self.vertices.len()),
            count_u32(self.indices.len()),
            count_u32(self.submeshes.len()),
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for value in self
            .bounds_min
            .to_array()
            .into_iter()
            .chain(self.bounds_max.to_array())
        {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for submesh in &self.submeshes {
            for word in [
                submesh.first_index,
                submesh.index_count,
                submesh.texture_slot,
                0,
            ] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            for value in submesh.base_color.to_array() {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for vertex in &self.vertices {
            let scalars = vertex
                .position
                .to_array()
                .into_iter()
                .chain(vertex.normal.to_array())
                .chain(vertex.uv)
                .chain(vertex.color.to_array());
            for value in scalars {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for index in &self.indices {
            out.extend_from_slice(&index.to_le_bytes());
        }
        Ok(out)
    }

    /// Decodes and validates a cooked `SPNMESH\0` payload (`REND-0016` on any
    /// corruption). `label` names the mesh in errors.
    #[track_caller]
    pub fn decode(label: &str, bytes: &[u8]) -> Result<Self, RenderError> {
        let corrupt = |detail: String| {
            RenderError::new(RenderErrorKind::InvalidCookedAsset)
                .with_detail(format!("cooked mesh `{label}`: {detail}"))
        };
        let mut reader = Reader { bytes, offset: 0 };
        if reader.take(8) != Some(&MESH_MAGIC[..]) {
            return Err(corrupt("bad magic (expected `SPNMESH\\0`)".to_owned()));
        }
        let truncated = || corrupt(format!("truncated ({} bytes)", bytes.len()));
        let version = reader.u32().ok_or_else(truncated)?;
        if version != MESH_FORMAT_VERSION {
            return Err(corrupt(format!(
                "unsupported version {version} (expected {MESH_FORMAT_VERSION})"
            )));
        }
        let vertex_count = reader.u32().ok_or_else(truncated)? as usize;
        let index_count = reader.u32().ok_or_else(truncated)? as usize;
        let submesh_count = reader.u32().ok_or_else(truncated)? as usize;
        if vertex_count > MAX_MESH_VERTICES
            || index_count > MAX_MESH_INDICES
            || submesh_count > MAX_SUBMESHES
        {
            return Err(corrupt(format!(
                "counts (vertices {vertex_count}, indices {index_count}, submeshes {submesh_count}) exceed limits"
            )));
        }
        // Counts are bounded above, so this cannot overflow.
        let expected = HEADER_BYTES
            + submesh_count * SUBMESH_BYTES
            + vertex_count * TEXTURED_MESH_VERTEX_STRIDE as usize
            + index_count * 4;
        if bytes.len() != expected {
            return Err(corrupt(format!(
                "header declares {expected} bytes, payload has {}",
                bytes.len()
            )));
        }
        let bounds_min = reader.vec3().ok_or_else(truncated)?;
        let bounds_max = reader.vec3().ok_or_else(truncated)?;

        let mut submeshes = Vec::with_capacity(submesh_count);
        for _ in 0..submesh_count {
            let first_index = reader.u32().ok_or_else(truncated)?;
            let index_count = reader.u32().ok_or_else(truncated)?;
            let texture_slot = reader.u32().ok_or_else(truncated)?;
            let reserved = reader.u32().ok_or_else(truncated)?;
            if reserved != 0 {
                return Err(corrupt("submesh reserved word must be zero".to_owned()));
            }
            let base_color = reader.vec4().ok_or_else(truncated)?;
            submeshes.push(CookedSubmesh {
                first_index,
                index_count,
                texture_slot,
                base_color,
            });
        }
        let mut vertices = Vec::with_capacity(vertex_count);
        for _ in 0..vertex_count {
            let position = reader.vec3().ok_or_else(truncated)?;
            let normal = reader.vec3().ok_or_else(truncated)?;
            let uv = [
                reader.f32().ok_or_else(truncated)?,
                reader.f32().ok_or_else(truncated)?,
            ];
            let color = reader.vec4().ok_or_else(truncated)?;
            vertices.push(TexturedMeshVertex::new(position, normal, uv, color));
        }
        let mut indices = Vec::with_capacity(index_count);
        for _ in 0..index_count {
            indices.push(reader.u32().ok_or_else(truncated)?);
        }
        let mesh = Self {
            vertices,
            indices,
            submeshes,
            bounds_min,
            bounds_max,
        };
        mesh.validate(label)?;
        Ok(mesh)
    }
}

fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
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

    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn vec3(&mut self) -> Option<Vec3> {
        Some(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }

    fn vec4(&mut self) -> Option<Vec4> {
        Some(Vec4::new(
            self.f32()?,
            self.f32()?,
            self.f32()?,
            self.f32()?,
        ))
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn quad() -> CookedMesh {
        let v = |x: f32, y: f32, u: f32, w: f32| {
            TexturedMeshVertex::new(Vec3::new(x, y, 0.0), Vec3::Z, [u, w], Vec4::ONE)
        };
        CookedMesh::new(
            vec![
                v(-1.0, -1.0, 0.0, 1.0),
                v(1.0, -1.0, 1.0, 1.0),
                v(1.0, 1.0, 1.0, 0.0),
                v(-1.0, 1.0, 0.0, 0.0),
            ],
            vec![0, 1, 2, 0, 2, 3],
            vec![
                CookedSubmesh {
                    first_index: 0,
                    index_count: 3,
                    texture_slot: 0,
                    base_color: Vec4::ONE,
                },
                CookedSubmesh {
                    first_index: 3,
                    index_count: 3,
                    texture_slot: NO_TEXTURE_SLOT,
                    base_color: Vec4::new(0.5, 0.25, 1.0, 1.0),
                },
            ],
        )
    }

    #[test]
    fn round_trips_and_computes_bounds() {
        let mesh = quad();
        assert_eq!(mesh.bounds_min, Vec3::new(-1.0, -1.0, 0.0));
        assert_eq!(mesh.bounds_max, Vec3::new(1.0, 1.0, 0.0));
        let bytes = mesh.encode("quad").unwrap();
        assert_eq!(bytes.len(), 48 + 2 * 32 + 4 * 48 + 6 * 4);
        assert_eq!(CookedMesh::decode("quad", &bytes).unwrap(), mesh);
    }

    #[test]
    fn rejects_bad_ranges_values_and_corruption() {
        let mut mesh = quad();
        mesh.submeshes[1].index_count = 6;
        assert_eq!(
            mesh.encode("q").unwrap_err().kind(),
            RenderErrorKind::InvalidCookedAsset
        );
        let mut mesh = quad();
        mesh.submeshes.clear();
        assert!(mesh.encode("q").is_err());
        let mut mesh = quad();
        mesh.indices[0] = 9;
        assert!(mesh.encode("q").is_err());
        let mut mesh = quad();
        mesh.vertices[0].uv[0] = f32::NAN;
        assert!(mesh.encode("q").is_err());

        let good = quad().encode("q").unwrap();
        for (index, value) in [(0, b'X'), (8, 2), (12, 0xff), (16, 0xff), (20, 0)] {
            let mut bad = good.clone();
            bad[index] = value;
            let error = CookedMesh::decode("q", &bad).unwrap_err();
            assert_eq!(
                error.kind(),
                RenderErrorKind::InvalidCookedAsset,
                "byte {index}"
            );
        }
        // Reserved submesh word, and an out-of-range index in the index table.
        let mut bad = good.clone();
        bad[48 + 12] = 1;
        assert!(CookedMesh::decode("q", &bad).is_err());
        let mut bad = good.clone();
        let last = bad.len() - 4;
        bad[last] = 200;
        assert!(CookedMesh::decode("q", &bad).is_err());
        assert!(CookedMesh::decode("q", &good[..good.len() - 1]).is_err());
        assert!(CookedMesh::decode("q", &[]).is_err());
    }

    proptest! {
        #[test]
        fn decoding_arbitrary_payloads_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = CookedMesh::decode("fuzz", &bytes);
        }

        #[test]
        fn decoding_mutated_payloads_never_panics(index in 0_usize..400, value in any::<u8>()) {
            let mut bytes = quad().encode("q").unwrap();
            if let Some(byte) = bytes.get_mut(index) {
                *byte = value;
            }
            let _ = CookedMesh::decode("fuzz", &bytes);
        }
    }
}
