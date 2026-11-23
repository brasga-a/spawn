//! Opt-in GPU verification of sampled textures and textured meshes (ADR-0015):
//! cooked texture/mesh payloads decoded and uploaded, `vkCmdCopyBufferToImage2`
//! mip uploads, the shared trilinear sampler, per-texture descriptor sets, submesh
//! index ranges, BC7 sampling when `textureCompressionBC` is available, negative
//! handle/descriptor checks, and leak-free teardown.
//!
//! Self-contained: synthesizes SPIR-V 1.6 shaders equivalent to the unlit path of
//! `shaders/mesh_textured.slang` in memory. Run with:
//! `VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation cargo test -p spawn-render --features vulkan --test textured_mesh_gpu -- --ignored`

#![cfg(feature = "vulkan")]
#![forbid(unsafe_code)]

use std::error::Error;

use spawn_math::{Mat4, Quat, Vec3, Vec4};
use spawn_render::{
    CameraRelativeView, ClearColor, CookedMesh, CookedShader, CookedSubmesh, CullMode,
    DescriptorBinding, GraphicsPipelineDescriptor, MESH_PUSH_CONSTANT_RANGE,
    MESH_VERTEX_ATTRIBUTES, MESH_VERTEX_STRIDE, MeshDescriptor, MeshDraw, MeshVertex,
    NO_TEXTURE_SLOT, OffscreenReadback, PipelineHandle, PipelineTarget, PresentModePreference,
    PushConstantRange, RenderError, RenderErrorKind, Renderer, RendererDescriptor,
    SHADER_FORMAT_VERSION, SPIRV_MAGIC, ShaderStage, SurfaceSize,
    TEXTURED_MESH_DESCRIPTOR_BINDINGS, TEXTURED_MESH_VERTEX_ATTRIBUTES, TextureDescriptor,
    TextureFormat, TextureHandle, TexturedMeshVertex, Validation,
};

type TestResult = Result<(), Box<dyn Error>>;

// --- Minimal SPIR-V assembler -------------------------------------------------------------

#[derive(Default)]
struct Spirv {
    next_id: u32,
    header: Vec<u32>,
    entry_points: Vec<u32>,
    exec_modes: Vec<u32>,
    decorations: Vec<u32>,
    globals: Vec<u32>,
    code: Vec<u32>,
}

impl Spirv {
    fn new() -> Self {
        let mut s = Self {
            next_id: 1,
            ..Self::default()
        };
        op(&mut s.header, 17, &[1]); // OpCapability Shader
        op(&mut s.header, 14, &[0, 1]); // OpMemoryModel Logical GLSL450
        s
    }

    fn id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Emits a global instruction whose first operand list starts with `pre`, then
    /// the new result id, then `post`, returning the id.
    fn global(&mut self, opcode: u16, pre: &[u32], post: &[u32]) -> u32 {
        let id = self.id();
        let mut operands = pre.to_vec();
        operands.push(id);
        operands.extend_from_slice(post);
        op(&mut self.globals, opcode, &operands);
        id
    }

    /// Emits a function-body instruction `result_type result operands...`.
    fn inst(&mut self, opcode: u16, result_type: u32, operands: &[u32]) -> u32 {
        let id = self.id();
        let mut all = vec![result_type, id];
        all.extend_from_slice(operands);
        op(&mut self.code, opcode, &all);
        id
    }

    fn decorate(&mut self, target: u32, decoration: &[u32]) {
        let mut operands = vec![target];
        operands.extend_from_slice(decoration);
        op(&mut self.decorations, 71, &operands);
    }

    fn finish(self) -> Vec<u32> {
        let mut words = vec![SPIRV_MAGIC, 0x0001_0600, 0, self.next_id, 0];
        for section in [
            self.header,
            self.entry_points,
            self.exec_modes,
            self.decorations,
            self.globals,
            self.code,
        ] {
            words.extend(section);
        }
        words
    }
}

fn op(section: &mut Vec<u32>, opcode: u16, operands: &[u32]) {
    section.push(((1 + operands.len() as u32) << 16) | u32::from(opcode));
    section.extend_from_slice(operands);
}

fn spirv_str(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect()
}

const IN: u32 = 1;
const OUT: u32 = 3;
const PUSH: u32 = 9;
const UNIFORM_CONSTANT: u32 = 0;

/// `vs_main`: `clip = mvp * vec4(position, 1)`, passes `uv` (location 0) and
/// `color * base_color` (location 1); reads all four `TexturedMeshVertex` inputs.
fn encode_textured_vs() -> Result<Vec<u8>, RenderError> {
    let mut s = Spirv::new();
    let void = s.global(19, &[], &[]);
    let fn_void = s.global(33, &[], &[void]);
    let u32_t = s.global(21, &[], &[32, 0]);
    let f32_t = s.global(22, &[], &[32]);
    let v2 = s.global(23, &[], &[f32_t, 2]);
    let v3 = s.global(23, &[], &[f32_t, 3]);
    let v4 = s.global(23, &[], &[f32_t, 4]);
    let mat4 = s.global(24, &[], &[v4, 4]);
    let pc_struct = s.global(30, &[], &[mat4, v4, v4, v4, v4]);
    s.decorate(pc_struct, &[2]); // Block
    for (member, offset) in [(0_u32, 0_u32), (1, 64), (2, 80), (3, 96), (4, 112)] {
        op(&mut s.decorations, 72, &[pc_struct, member, 35, offset]);
    }
    op(&mut s.decorations, 72, &[pc_struct, 0, 5]); // ColMajor
    op(&mut s.decorations, 72, &[pc_struct, 0, 7, 16]); // MatrixStride 16

    let p_pc = s.global(32, &[], &[PUSH, pc_struct]);
    let p_pc_mat4 = s.global(32, &[], &[PUSH, mat4]);
    let p_pc_v4 = s.global(32, &[], &[PUSH, v4]);
    let p_in_v2 = s.global(32, &[], &[IN, v2]);
    let p_in_v3 = s.global(32, &[], &[IN, v3]);
    let p_in_v4 = s.global(32, &[], &[IN, v4]);
    let p_out_v2 = s.global(32, &[], &[OUT, v2]);
    let p_out_v4 = s.global(32, &[], &[OUT, v4]);

    let pc = s.global(59, &[p_pc], &[PUSH]);
    let in_pos = s.global(59, &[p_in_v3], &[IN]);
    let in_norm = s.global(59, &[p_in_v3], &[IN]);
    let in_uv = s.global(59, &[p_in_v2], &[IN]);
    let in_col = s.global(59, &[p_in_v4], &[IN]);
    let out_pos = s.global(59, &[p_out_v4], &[OUT]);
    let out_uv = s.global(59, &[p_out_v2], &[OUT]);
    let out_col = s.global(59, &[p_out_v4], &[OUT]);
    for (var, location) in [(in_pos, 0), (in_norm, 1), (in_uv, 2), (in_col, 3)] {
        s.decorate(var, &[30, location]);
    }
    s.decorate(out_pos, &[11, 0]); // BuiltIn Position
    s.decorate(out_uv, &[30, 0]);
    s.decorate(out_col, &[30, 1]);
    let c0 = s.global(43, &[u32_t], &[0]);
    let c4 = s.global(43, &[u32_t], &[4]);
    let one = s.global(43, &[f32_t], &[1.0_f32.to_bits()]);

    let main = s.id();
    op(&mut s.code, 54, &[void, main, 0, fn_void]);
    let label = s.id();
    op(&mut s.code, 248, &[label]);
    let pos = s.inst(61, v3, &[in_pos]);
    let _norm = s.inst(61, v3, &[in_norm]);
    let uv = s.inst(61, v2, &[in_uv]);
    let col = s.inst(61, v4, &[in_col]);
    let px = s.inst(81, f32_t, &[pos, 0]);
    let py = s.inst(81, f32_t, &[pos, 1]);
    let pz = s.inst(81, f32_t, &[pos, 2]);
    let pos4 = s.inst(80, v4, &[px, py, pz, one]);
    let p_mvp = s.inst(65, p_pc_mat4, &[pc, c0]);
    let mvp = s.inst(61, mat4, &[p_mvp]);
    let clip = s.inst(145, v4, &[mvp, pos4]);
    op(&mut s.code, 62, &[out_pos, clip]);
    op(&mut s.code, 62, &[out_uv, uv]);
    let p_base = s.inst(65, p_pc_v4, &[pc, c4]);
    let base = s.inst(61, v4, &[p_base]);
    let tinted = s.inst(133, v4, &[col, base]);
    op(&mut s.code, 62, &[out_col, tinted]);
    op(&mut s.code, 253, &[]);
    op(&mut s.code, 56, &[]);

    let mut entry = vec![0, main];
    entry.extend(spirv_str("vs_main"));
    entry.extend([pc, in_pos, in_norm, in_uv, in_col, out_pos, out_uv, out_col]);
    op(&mut s.entry_points, 15, &entry);

    CookedShader {
        version: SHADER_FORMAT_VERSION,
        stage: ShaderStage::Vertex,
        entry_point: "vs_main".to_owned(),
        push_constants: MESH_PUSH_CONSTANT_RANGE,
        descriptor_bindings: Vec::new(),
        vertex_inputs: TEXTURED_MESH_VERTEX_ATTRIBUTES.to_vec(),
        spirv_words: s.finish(),
    }
    .encode()
}

/// `fs_main`: `out = texture(base_color_texture, uv) * color` (set 0, binding 0).
fn encode_textured_fs() -> Result<Vec<u8>, RenderError> {
    let mut s = Spirv::new();
    let void = s.global(19, &[], &[]);
    let fn_void = s.global(33, &[], &[void]);
    let f32_t = s.global(22, &[], &[32]);
    let v2 = s.global(23, &[], &[f32_t, 2]);
    let v4 = s.global(23, &[], &[f32_t, 4]);
    // OpTypeImage float 2D depth=0 arrayed=0 ms=0 sampled=1 Unknown
    let image = s.global(25, &[], &[f32_t, 1, 0, 0, 0, 1, 0]);
    let sampled = s.global(27, &[], &[image]);
    let p_sampled = s.global(32, &[], &[UNIFORM_CONSTANT, sampled]);
    let p_in_v2 = s.global(32, &[], &[IN, v2]);
    let p_in_v4 = s.global(32, &[], &[IN, v4]);
    let p_out_v4 = s.global(32, &[], &[OUT, v4]);
    let tex = s.global(59, &[p_sampled], &[UNIFORM_CONSTANT]);
    let in_uv = s.global(59, &[p_in_v2], &[IN]);
    let in_col = s.global(59, &[p_in_v4], &[IN]);
    let out_color = s.global(59, &[p_out_v4], &[OUT]);
    s.decorate(tex, &[34, 0]); // DescriptorSet 0
    s.decorate(tex, &[33, 0]); // Binding 0
    s.decorate(in_uv, &[30, 0]);
    s.decorate(in_col, &[30, 1]);
    s.decorate(out_color, &[30, 0]);

    let main = s.id();
    op(&mut s.code, 54, &[void, main, 0, fn_void]);
    let label = s.id();
    op(&mut s.code, 248, &[label]);
    let sampler = s.inst(61, sampled, &[tex]);
    let uv = s.inst(61, v2, &[in_uv]);
    let col = s.inst(61, v4, &[in_col]);
    let texel = s.inst(87, v4, &[sampler, uv]); // OpImageSampleImplicitLod
    let out = s.inst(133, v4, &[texel, col]);
    op(&mut s.code, 62, &[out_color, out]);
    op(&mut s.code, 253, &[]);
    op(&mut s.code, 56, &[]);

    let mut entry = vec![4, main];
    entry.extend(spirv_str("fs_main"));
    entry.extend([tex, in_uv, in_col, out_color]);
    op(&mut s.entry_points, 15, &entry);
    op(&mut s.exec_modes, 16, &[main, 7]); // OriginUpperLeft

    CookedShader {
        version: SHADER_FORMAT_VERSION,
        stage: ShaderStage::Fragment,
        entry_point: "fs_main".to_owned(),
        push_constants: PushConstantRange::NONE,
        descriptor_bindings: TEXTURED_MESH_DESCRIPTOR_BINDINGS.to_vec(),
        vertex_inputs: Vec::new(),
        spirv_words: s.finish(),
    }
    .encode()
}

// --- Fixtures ---------------------------------------------------------------------------

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// Full-target quad in clip space (identity MVP): `(-1, -1)` is the top-left
/// corner (Vulkan NDC) and maps to `uv (0, 0)`. Two submeshes: the top-left
/// triangle (indices `0..3`) and the bottom-right one (`3..6`).
fn quad_mesh() -> CookedMesh {
    let v = |x: f32, y: f32| {
        TexturedMeshVertex::new(
            Vec3::new(x, y, 0.5),
            Vec3::Z,
            [(x + 1.0) * 0.5, (y + 1.0) * 0.5],
            Vec4::ONE,
        )
    };
    CookedMesh::new(
        vec![v(-1.0, -1.0), v(1.0, -1.0), v(-1.0, 1.0), v(1.0, 1.0)],
        vec![0, 1, 2, 2, 1, 3],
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
                base_color: Vec4::ONE,
            },
        ],
    )
}

fn identity_view() -> CameraRelativeView {
    CameraRelativeView::new(Mat4::IDENTITY, Quat::IDENTITY)
}

fn clear() -> ClearColor {
    ClearColor::new(0.0, 0.0, 0.0, 0.0)
}

fn assert_px(
    readback: &OffscreenReadback,
    x: u32,
    y: u32,
    expected: [u8; 4],
    tol: u8,
    what: &str,
) -> TestResult {
    let actual = readback.pixel_rgba(x, y).ok_or("pixel out of range")?;
    for ch in 0..4 {
        assert!(
            actual[ch].abs_diff(expected[ch]) <= tol,
            "{what}: pixel ({x}, {y}) expected {expected:?} ±{tol}, got {actual:?}"
        );
    }
    Ok(())
}

fn assert_no_validation_errors(renderer: &mut Renderer<'_>) {
    let mut messages = Vec::new();
    let dropped = renderer.drain_validation_messages(&mut messages);
    for msg in &messages {
        eprintln!("validation {:?}: {}", msg.severity, msg.text);
    }
    assert_eq!(
        renderer.validation_error_count(),
        0,
        "expected 0 Vulkan validation errors (dropped={dropped})"
    );
}

/// Packs a BC7 mode-6 block whose two endpoints are both `rgba7 << 1 | pbit`,
/// so every texel decodes to that color regardless of the indices.
fn bc7_mode6_solid_block(rgba7: [u8; 4], pbit: u8) -> [u8; 16] {
    let mut bits: u128 = 0;
    let mut cursor = 0;
    let mut put = |value: u128, width: u32| {
        bits |= value << cursor;
        cursor += width;
    };
    put(1 << 6, 7); // mode 6 (bit 6 set)
    for channel in rgba7 {
        put(u128::from(channel & 0x7f), 7);
        put(u128::from(channel & 0x7f), 7);
    }
    put(u128::from(pbit & 1), 1);
    put(u128::from(pbit & 1), 1);
    // 63 index bits stay zero.
    bits.to_le_bytes()
}

struct Setup {
    pipeline: PipelineHandle,
}

fn create_textured_pipeline(renderer: &mut Renderer<'_>) -> Result<Setup, Box<dyn Error>> {
    let vs = renderer.load_shader_named("textured.vs", &encode_textured_vs()?)?;
    let fs = renderer.load_shader_named("textured.fs", &encode_textured_fs()?)?;
    let pipeline = renderer.create_graphics_pipeline(
        &GraphicsPipelineDescriptor::new_textured_mesh_3d("textured", vs, fs)
            .with_target(PipelineTarget::OffscreenRgba8Unorm)
            .with_cull_mode(CullMode::None),
    )?;
    Ok(Setup { pipeline })
}

#[test]
#[ignore = "requires a Vulkan 1.3 GPU or lavapipe (opt-in GPU verification)"]
fn textured_meshes_sample_uploaded_textures_and_mips_without_validation_errors() -> TestResult {
    let descriptor = RendererDescriptor {
        present_mode: PresentModePreference::Fifo,
        validation: Validation::Required,
    };
    let mut renderer = Renderer::new_headless(SurfaceSize::new(64, 64), &descriptor)?;
    let baseline = renderer.wait_idle_and_reclaim()?;
    let Setup { pipeline } = create_textured_pipeline(&mut renderer)?;

    // Cooked payload round trip -> upload.
    let mesh_payload = quad_mesh().encode("quad")?;
    let mesh_cooked = CookedMesh::decode("quad", &mesh_payload)?;
    let mesh = renderer.upload_textured_mesh(&mesh_cooked.descriptor("quad"))?;

    // 2x2 RGBA8 checker: red, green / blue, white.
    let checker: Vec<u8> = [RED, GREEN, BLUE, WHITE].concat();
    let checker_payload =
        TextureDescriptor::new("checker", 2, 2, TextureFormat::Rgba8Unorm, 1, &checker)
            .encode_cooked()?;
    let checker_tex = renderer.upload_texture(&TextureDescriptor::decode_cooked(
        "checker",
        &checker_payload,
    )?)?;

    // 1. A 2x2 target samples each texel at its center: exact colors.
    let target2 = renderer.create_offscreen_target(SurfaceSize::new(2, 2))?;
    let draw = MeshDraw::new(mesh, Vec3::ZERO).with_texture(checker_tex);
    let out =
        renderer.render_offscreen_meshes(target2, pipeline, clear(), &identity_view(), &[draw])?;
    assert_px(&out, 0, 0, RED, 1, "checker")?;
    assert_px(&out, 1, 0, GREEN, 1, "checker")?;
    assert_px(&out, 0, 1, BLUE, 1, "checker")?;
    assert_px(&out, 1, 1, WHITE, 1, "checker")?;

    // 2. Base color multiplies the texture; an index range draws one submesh only.
    let half = MeshDraw::new(mesh, Vec3::ZERO)
        .with_texture(checker_tex)
        .with_base_color(Vec4::new(0.5, 0.5, 0.5, 1.0))
        .with_index_range(0, 3);
    let out =
        renderer.render_offscreen_meshes(target2, pipeline, clear(), &identity_view(), &[half])?;
    assert_px(&out, 0, 0, [128, 0, 0, 255], 2, "tinted top-left")?;
    assert_px(&out, 1, 1, [0, 0, 0, 0], 0, "bottom-right not drawn")?;

    // 3. Mip chain: 4x4 red, 2x2 green, 1x1 blue. Covering a 1x1 target with the
    //    whole texture selects LOD 2 (blue) and proves every level's offset.
    let mut mips = Vec::new();
    mips.extend(RED.repeat(16));
    mips.extend(GREEN.repeat(4));
    mips.extend(BLUE);
    let mip_tex = renderer.upload_texture(&TextureDescriptor::new(
        "mips",
        4,
        4,
        TextureFormat::Rgba8Unorm,
        3,
        &mips,
    ))?;
    let target1 = renderer.create_offscreen_target(SurfaceSize::new(1, 1))?;
    let out = renderer.render_offscreen_meshes(
        target1,
        pipeline,
        clear(),
        &identity_view(),
        &[MeshDraw::new(mesh, Vec3::ZERO).with_texture(mip_tex)],
    )?;
    assert_px(&out, 0, 0, BLUE, 8, "lod 2")?;
    // On a 4x4 target the same texture samples level 0 (red).
    let target4 = renderer.create_offscreen_target(SurfaceSize::new(4, 4))?;
    let out = renderer.render_offscreen_meshes(
        target4,
        pipeline,
        clear(),
        &identity_view(),
        &[MeshDraw::new(mesh, Vec3::ZERO).with_texture(mip_tex)],
    )?;
    assert_px(&out, 1, 2, RED, 8, "lod 0")?;

    // 4. sRGB textures decode to linear when sampled: sRGB 188 is ~0.5 linear (128).
    let srgb = [188_u8, 188, 188, 255];
    let srgb_tex = renderer.upload_texture(&TextureDescriptor::new(
        "srgb",
        1,
        1,
        TextureFormat::Rgba8Srgb,
        1,
        &srgb,
    ))?;
    let out = renderer.render_offscreen_meshes(
        target2,
        pipeline,
        clear(),
        &identity_view(),
        &[MeshDraw::new(mesh, Vec3::ZERO).with_texture(srgb_tex)],
    )?;
    assert_px(&out, 0, 0, [128, 128, 128, 255], 3, "srgb decode")?;

    // 5. BC7 (when the device supports it): a solid mode-6 block.
    let bc7_tex = if renderer.info().texture_compression_bc {
        let block = bc7_mode6_solid_block([127, 0, 127, 127], 1); // (255, 1, 255, 255)
        let tex = renderer.upload_texture(&TextureDescriptor::new(
            "bc7",
            4,
            4,
            TextureFormat::Bc7Unorm,
            1,
            &block,
        ))?;
        let out = renderer.render_offscreen_meshes(
            target2,
            pipeline,
            clear(),
            &identity_view(),
            &[MeshDraw::new(mesh, Vec3::ZERO).with_texture(tex)],
        )?;
        assert_px(&out, 1, 1, [255, 1, 255, 255], 2, "bc7 solid block")?;
        Some(tex)
    } else {
        eprintln!("textureCompressionBC unsupported: skipping BC7 sampling");
        let block = [0_u8; 16];
        let error = renderer
            .upload_texture(&TextureDescriptor::new(
                "bc7",
                4,
                4,
                TextureFormat::Bc7Unorm,
                1,
                &block,
            ))
            .err()
            .ok_or("expected an error")?;
        assert_eq!(error.kind(), RenderErrorKind::UnsupportedTextureFormat);
        None
    };

    // 6. Negative checks: none of these stop the renderer.
    let no_texture = renderer
        .render_offscreen_meshes(
            target2,
            pipeline,
            clear(),
            &identity_view(),
            &[MeshDraw::new(mesh, Vec3::ZERO)],
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(
        no_texture.kind(),
        RenderErrorKind::InvalidResourceDescriptor
    );
    let forged = renderer
        .render_offscreen_meshes(
            target2,
            pipeline,
            clear(),
            &identity_view(),
            &[MeshDraw::new(mesh, Vec3::ZERO).with_texture(TextureHandle::from_raw(0, 1))],
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(forged.kind(), RenderErrorKind::InvalidResourceHandle);
    let bad_range = renderer
        .render_offscreen_meshes(
            target2,
            pipeline,
            clear(),
            &identity_view(),
            &[MeshDraw::new(mesh, Vec3::ZERO)
                .with_texture(checker_tex)
                .with_index_range(3, 6)],
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(bad_range.kind(), RenderErrorKind::InvalidResourceDescriptor);
    let untextured_vertices = [
        MeshVertex::new(Vec3::new(-1.0, -1.0, 0.5), Vec3::Z, Vec4::ONE),
        MeshVertex::new(Vec3::new(1.0, -1.0, 0.5), Vec3::Z, Vec4::ONE),
        MeshVertex::new(Vec3::new(-1.0, 1.0, 0.5), Vec3::Z, Vec4::ONE),
    ];
    let plain_mesh = renderer.upload_mesh(&MeshDescriptor::new(
        "plain",
        &untextured_vertices,
        &[0, 1, 2],
    ))?;
    let stride_mismatch = renderer
        .render_offscreen_meshes(
            target2,
            pipeline,
            clear(),
            &identity_view(),
            &[MeshDraw::new(plain_mesh, Vec3::ZERO).with_texture(checker_tex)],
        )
        .err()
        .ok_or("expected an error")?;
    assert_eq!(
        stride_mismatch.kind(),
        RenderErrorKind::InvalidResourceDescriptor
    );
    let wrong_size = renderer
        .upload_texture(&TextureDescriptor::new(
            "short",
            2,
            2,
            TextureFormat::Rgba8Unorm,
            1,
            &checker[..15],
        ))
        .err()
        .ok_or("expected an error")?;
    assert_eq!(
        wrong_size.kind(),
        RenderErrorKind::InvalidResourceDescriptor
    );
    let other_bindings = [DescriptorBinding {
        binding: 1,
        ..TEXTURED_MESH_DESCRIPTOR_BINDINGS[0]
    }];
    let vs = renderer.load_shader_named("other.vs", &encode_textured_vs()?)?;
    let fs = renderer.load_shader_named("other.fs", &encode_textured_fs()?)?;
    let unsupported_layout = renderer
        .create_graphics_pipeline(
            &GraphicsPipelineDescriptor::new("other", vs, fs)
                .with_vertex_inputs(MESH_VERTEX_STRIDE, &MESH_VERTEX_ATTRIBUTES)
                .with_descriptor_bindings(&other_bindings),
        )
        .err()
        .ok_or("expected an error")?;
    assert!(
        matches!(
            unsupported_layout.kind(),
            RenderErrorKind::InvalidResourceDescriptor | RenderErrorKind::ShaderLayoutMismatch
        ),
        "{unsupported_layout}"
    );

    // Destroyed textures become stale handles.
    renderer.destroy_texture(srgb_tex)?;
    assert_eq!(
        renderer
            .destroy_texture(srgb_tex)
            .err()
            .ok_or("expected an error")?
            .kind(),
        RenderErrorKind::InvalidResourceHandle
    );

    // 7. Teardown returns the allocator to its baseline.
    for texture in [Some(checker_tex), Some(mip_tex), bc7_tex]
        .into_iter()
        .flatten()
    {
        renderer.destroy_texture(texture)?;
    }
    renderer.destroy_mesh(mesh)?;
    renderer.destroy_mesh(plain_mesh)?;
    for target in [target1, target2, target4] {
        renderer.destroy_offscreen_target(target)?;
    }
    let stats = renderer.wait_idle_and_reclaim()?;
    assert_eq!(
        stats.live_allocations, baseline.live_allocations,
        "{stats:?}"
    );
    assert_eq!(stats.retired_allocations, 0, "{stats:?}");
    assert_no_validation_errors(&mut renderer);
    let closed = renderer.close()?;
    assert_eq!(closed.live_allocations, 0);
    assert_eq!(closed.block_count, 0);
    Ok(())
}
