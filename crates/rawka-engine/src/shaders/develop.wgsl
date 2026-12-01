// Shader "develop" xem trước thời gian thực. PHẢI khớp với pipeline.rs (DevelopConstants::apply).
//
// Đầu vào: ảnh xem trước Rec.2020 tuyến tính (vec4, kênh a bỏ qua).
// Đầu ra: RGBA8 sRGB đóng gói trong u32 (byte thấp = R).

struct Params {
    // Ma trận develop (WB × phơi sáng), mỗi hàng một vec4 (w bỏ qua).
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
    // x = c (độ dốc sigmoid), y = a, z = k, w = không dùng
    tone: vec4<f32>,
    // x = số điểm ảnh, y = chiều rộng dispatch (điểm ảnh mỗi hàng lưới)
    dims: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

const REC2020_TO_SRGB = mat3x3<f32>(
    // WGSL lưu theo cột: mỗi vec3 dưới đây là một CỘT.
    vec3<f32>(1.6604910, -0.1245505, -0.0181508),
    vec3<f32>(-0.5876411, 1.1328999, -0.1005789),
    vec3<f32>(-0.0728499, -0.0083494, 1.1187297),
);

fn tone(x: f32) -> f32 {
    let xc = pow(max(x, 0.0), params.tone.x);
    return min(params.tone.y * xc / (xc + params.tone.z), 1.0);
}

fn srgb_oetf(x: f32) -> f32 {
    let v = clamp(x, 0.0, 1.0);
    if (v <= 0.0031308) {
        return 12.92 * v;
    }
    return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.y * params.dims.y + gid.x;
    if (gid.x >= params.dims.y || idx >= params.dims.x) {
        return;
    }
    let c = src[idx].xyz;
    let m = vec3<f32>(dot(params.row0.xyz, c), dot(params.row1.xyz, c), dot(params.row2.xyz, c));
    let d = vec3<f32>(tone(m.x), tone(m.y), tone(m.z));
    let s = REC2020_TO_SRGB * d;
    let r = u32(srgb_oetf(s.x) * 255.0 + 0.5);
    let g = u32(srgb_oetf(s.y) * 255.0 + 0.5);
    let b = u32(srgb_oetf(s.z) * 255.0 + 0.5);
    dst[idx] = r | (g << 8u) | (b << 16u) | (255u << 24u);
}
