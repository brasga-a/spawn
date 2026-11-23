// Textured camera-relative 3D mesh shader (ADR-0004, ADR-0010, ADR-0014, ADR-0015).
//
// Same conventions and 128-byte `MeshPushConstants` as `mesh_3d.slang`
// (SPN-INV-050..053); see that file for the push-constant layout. Differences:
// - Vertex input adds `uv` at location 2, so the stride is 48 bytes
//   (`TEXTURED_MESH_VERTEX_STRIDE`): position (0), normal (1), uv (2), color (3).
// - The fragment stage samples `base_color_texture` at `(set = 0, binding = 0)`
//   (`TEXTURED_MESH_DESCRIPTOR_BINDINGS`): one combined image sampler per texture,
//   bound by the renderer from the draw's `TextureHandle`.
// - The texel multiplies the vertex color and `base_color`. sRGB textures are
//   decoded to linear by the sampler, so the math stays linear.
// - `uv (0, 0)` is the top-left texel (glTF convention); no V flip happens here.

struct MeshPushConstants {
    float4x4 mvp_camera_relative;
    float4 normal_col0;
    float4 normal_col1;
    float4 normal_col2;
    float4 base_color;
};

[[vk::push_constant]]
MeshPushConstants pc;

[[vk::binding(0, 0)]]
Sampler2D base_color_texture;

struct VertexInput {
    [[vk::location(0)]] float3 position : POSITION;
    [[vk::location(1)]] float3 normal : NORMAL;
    [[vk::location(2)]] float2 uv : TEXCOORD0;
    [[vk::location(3)]] float4 color : COLOR0;
};

struct VertexOutput {
    float4 clip_position : SV_Position;
    [[vk::location(0)]] float3 world_normal : NORMAL;
    [[vk::location(1)]] float2 uv : TEXCOORD0;
    [[vk::location(2)]] float4 color : COLOR0;
    [[vk::location(3)]] nointerpolation float shade_weight : TEXCOORD1;
};

[shader("vertex")]
VertexOutput vs_main(VertexInput input) {
    VertexOutput out_vertex;
    out_vertex.clip_position = mul(pc.mvp_camera_relative, float4(input.position, 1.0));
    out_vertex.world_normal =
        pc.normal_col0.xyz * input.normal.x +
        pc.normal_col1.xyz * input.normal.y +
        pc.normal_col2.xyz * input.normal.z;
    out_vertex.uv = input.uv;
    out_vertex.color = input.color * pc.base_color;
    out_vertex.shade_weight = saturate(pc.normal_col0.w);
    return out_vertex;
}

[shader("fragment")]
float4 fs_main(VertexOutput input) : SV_Target0 {
    float4 albedo = base_color_texture.Sample(input.uv) * input.color;
    float len_sq = dot(input.world_normal, input.world_normal);
    float3 unit_normal =
        (len_sq > 1e-12) ? (input.world_normal * rsqrt(len_sq)) : float3(0.0, 1.0, 0.0);
    float3 light_dir = normalize(float3(0.45, 0.80, 0.39));
    float lit = lerp(0.35, 1.0, saturate(dot(unit_normal, light_dir)));
    float shade = lerp(1.0, lit, input.shade_weight);
    return float4(albedo.rgb * shade, albedo.a);
}
