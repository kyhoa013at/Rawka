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
    // x = số điểm ảnh, y = chiều rộng dispatch, z = kích thước LUT mỗi kênh,
    // w = cờ: bit 0 = có LUT tông, bit 1 = có HSL
    dims: vec4<u32>,
    // HSL trong Oklab: các ma trận (hàng trước, w bỏ qua).
    m1: array<vec4<f32>, 3>,
    m1_inv: array<vec4<f32>, 3>,
    m2: array<vec4<f32>, 3>,
    m2_inv: array<vec4<f32>, 3>,
    // Mỗi dải: x = xoay sắc (rad), y = bão hoà, z = độ sáng, w = tâm dải (độ)
    bands: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;
@group(0) @binding(3) var<storage, read> lut: array<f32>;

const PERCEPTUAL_GAMMA: f32 = 2.2;
const PI: f32 = 3.14159265358979;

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

fn lut_lookup(ch: u32, y: f32) -> f32 {
    let n = params.dims.z;
    let p = pow(clamp(y, 0.0, 1.0), 1.0 / PERCEPTUAL_GAMMA);
    let pos = p * f32(n - 1u);
    let i = min(u32(floor(pos)), n - 2u);
    let t = pos - f32(i);
    let a = lut[ch * n + i];
    let b = lut[ch * n + i + 1u];
    return a + (b - a) * t;
}

fn mrows(m: array<vec4<f32>, 3>, v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(m[0].xyz, v), dot(m[1].xyz, v), dot(m[2].xyz, v));
}

fn cbrt_signed(x: f32) -> f32 {
    if (x < 0.0) {
        return -pow(-x, 1.0 / 3.0);
    }
    return pow(x, 1.0 / 3.0);
}

fn hsl(rgb: vec3<f32>) -> vec3<f32> {
    let l0 = mrows(params.m1, rgb);
    let lab = mrows(params.m2, vec3<f32>(cbrt_signed(l0.x), cbrt_signed(l0.y), cbrt_signed(l0.z)));
    let chroma = sqrt(lab.y * lab.y + lab.z * lab.z);
    var hue = atan2(lab.z, lab.y) * 180.0 / PI;
    if (hue < 0.0) {
        hue += 360.0;
    }
    // Tìm hai dải kề nhau bao quanh sắc độ này.
    var bi = 0u;
    var bj = 1u;
    var t = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let j = (i + 1u) % 8u;
        let c0 = params.bands[i].w;
        var c1 = params.bands[j].w;
        if (c1 < c0) {
            c1 += 360.0;
        }
        var h = hue;
        if (h < c0) {
            h += 360.0;
        }
        if (h >= c0 && h < c1) {
            bi = i;
            bj = j;
            t = smoothstep(0.0, 1.0, (h - c0) / (c1 - c0));
            break;
        }
    }
    let adj = params.bands[bi].xyz * (1.0 - t) + params.bands[bj].xyz * t;
    let k = smoothstep(0.01, 0.08, chroma);
    let l = lab.x * (1.0 + 0.5 * adj.z * k);
    let sat = max(1.0 + adj.y * k, 0.0);
    let sn = sin(adj.x * k);
    let cs = cos(adj.x * k);
    let a = (lab.y * cs - lab.z * sn) * sat;
    let b = (lab.y * sn + lab.z * cs) * sat;
    let lms = mrows(params.m2_inv, vec3<f32>(l, a, b));
    return mrows(params.m1_inv, lms * lms * lms);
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
    var d = vec3<f32>(tone(m.x), tone(m.y), tone(m.z));
    if ((params.dims.w & 1u) != 0u) {
        d = vec3<f32>(lut_lookup(0u, d.x), lut_lookup(1u, d.y), lut_lookup(2u, d.z));
    }
    if ((params.dims.w & 2u) != 0u) {
        d = clamp(hsl(d), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let s = REC2020_TO_SRGB * d;
    let r = u32(srgb_oetf(s.x) * 255.0 + 0.5);
    let g = u32(srgb_oetf(s.y) * 255.0 + 0.5);
    let b = u32(srgb_oetf(s.z) * 255.0 + 0.5);
    dst[idx] = r | (g << 8u) | (b << 16u) | (255u << 24u);
}
