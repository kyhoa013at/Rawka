// Shader "develop" xem trước thời gian thực. PHẢI khớp với pipeline.rs (DevelopConstants::apply).
//
// Đầu vào: ảnh xem trước Rec.2020 tuyến tính (vec4, kênh a bỏ qua).
// Đầu ra: RGBA8 sRGB đóng gói trong u32 (byte thấp = R).

// Một mặt nạ cục bộ, khớp với masks.rs (CompiledMask, Locals::weight, display_adjust).
struct LocalMask {
    // x = loại (0 cọ/trời, 1 thẳng, 2 tròn), y = cờ, z = vị trí raster trong `rasters`
    info: vec4<u32>,
    // x, y = kích thước raster
    rdim: vec4<u32>,
    shape0: vec4<f32>,
    // x, y = 1/rx, 1/ry; z = ngưỡng cứng; w = lượng (amount)
    shape1: vec4<f32>,
    // x = lo, y = hi, z = smooth (thang cảm nhận 0..1)
    range: vec4<f32>,
    // Ma trận cân trắng × phơi sáng cục bộ (hàng trước)
    s0: vec4<f32>,
    s1: vec4<f32>,
    s2: vec4<f32>,
    // x = tương phản, y = vùng sáng, z = vùng tối, w = bão hoà
    disp: vec4<f32>,
};

struct Params {
    // Ma trận develop (WB × phơi sáng), mỗi hàng một vec4 (w bỏ qua).
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
    // x = c (độ dốc sigmoid), y = a, z = k, w = mức giữ sắc độ (0..1)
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
    // x = bão hoà chung, y = vibrance (-1..1)
    color: vec4<f32>,
    // Color Grading (khớp HslConstants::grade): 0..3 = (Δa, Δb, ΔL) vùng tối/trung tính/sáng/toàn ảnh,
    // 4 = (tâm, nửa độ rộng, bật, -)
    grade: array<vec4<f32>, 5>,
    // Hiệu ứng (khớp effects.rs): 0 vig, 1 vig2, 2 grain, 3 out, 4 map
    fx: array<vec4<f32>, 5>,
    // Ánh xạ điểm ảnh (i, j) -> điểm ảnh nguồn: phép chiếu 3×3, mỗi hàng một vec4
    // (map0.w = rộng nguồn, map1.w = cao nguồn)
    map0: vec4<f32>,
    map1: vec4<f32>,
    map2: vec4<f32>,
    // x = chiều rộng ảnh, y = số mặt nạ, z = mặt nạ tô lớp phủ + 1 (0 = không), w = không dùng
    ldims: vec4<u32>,
    masks: array<LocalMask, 8>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;
@group(0) @binding(3) var<storage, read> lut: array<f32>;
@group(0) @binding(4) var<storage, read> rasters: array<f32>;

const PERCEPTUAL_GAMMA: f32 = 2.2;
const PI: f32 = 3.14159265358979;
const SKIN_HUE_DEG: f32 = 55.0;
const VIBRANCE_CHROMA: f32 = 0.2;
const LUMA = vec3<f32>(0.2627, 0.6780, 0.0593);
const OVERLAY_RGB = vec3<f32>(1.0, 0.08, 0.08);
const OVERLAY_ALPHA: f32 = 0.55;

const FLAG_INVERT: u32 = 1u;
const FLAG_RASTER: u32 = 2u;
const FLAG_RASTER_ABS: u32 = 4u;
const FLAG_RANGE: u32 = 8u;
const FLAG_SCENE: u32 = 16u;
const FLAG_DISPLAY: u32 = 32u;
const FLAG_ACTIVE: u32 = 64u;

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

// Chỉ số kênh (lớn nhất, giữa, nhỏ nhất), khớp `order3` trong pipeline.rs.
fn order3(v: vec3<f32>) -> vec3<u32> {
    if (v.x >= v.y) {
        if (v.y >= v.z) {
            return vec3<u32>(0u, 1u, 2u);
        } else if (v.x >= v.z) {
            return vec3<u32>(0u, 2u, 1u);
        }
        return vec3<u32>(2u, 0u, 1u);
    } else if (v.x >= v.z) {
        return vec3<u32>(1u, 0u, 2u);
    } else if (v.y >= v.z) {
        return vec3<u32>(1u, 2u, 0u);
    }
    return vec3<u32>(2u, 1u, 0u);
}

// Sigmoid từng kênh rồi dựng lại kênh giữa để giữ sắc độ (khớp DevelopConstants::tone_rgb).
fn tone_rgb(v: vec3<f32>) -> vec3<f32> {
    var d = vec3<f32>(tone(v.x), tone(v.y), tone(v.z));
    let hp = params.tone.w;
    if (hp <= 0.0) {
        return d;
    }
    let o = order3(v);
    let x_hi = max(v[o.x], 0.0);
    let x_lo = max(v[o.z], 0.0);
    let span = x_hi - x_lo;
    if (span > 1e-9) {
        let r = clamp((max(v[o.y], 0.0) - x_lo) / span, 0.0, 1.0);
        let target_v = d[o.z] + (d[o.x] - d[o.z]) * r;
        d[o.y] += (target_v - d[o.y]) * hp;
    }
    return d;
}

// Hệ số nhân chroma của bão hoà chung + vibrance (khớp global_color_scale trong pipeline.rs).
fn global_color_scale(a: f32, b: f32, hue_deg: f32) -> f32 {
    var v = params.color.y;
    if (v > 0.0) {
        let d = abs((hue_deg - SKIN_HUE_DEG + 540.0) % 360.0 - 180.0);
        v *= 1.0 - 0.6 * (1.0 - smoothstep(10.0, 40.0, d));
    }
    let c = sqrt(a * a + b * b);
    return max((1.0 + params.color.x) * (1.0 + v * (1.0 - smoothstep(0.0, VIBRANCE_CHROMA, c))), 0.0);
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
    let g = global_color_scale(a, b, hue);
    let lab2 = grade(vec3<f32>(l, a * g, b * g));
    let lms = mrows(params.m2_inv, lab2);
    return mrows(params.m1_inv, lms * lms * lms);
}

// Color Grading trên Oklab (khớp `grade` trong pipeline.rs).
fn grade(lab: vec3<f32>) -> vec3<f32> {
    let gc = params.grade[4];
    if (gc.z == 0.0) {
        return lab;
    }
    let l = lab.x;
    let ws = 1.0 - smoothstep(gc.x - 0.18 - gc.y, gc.x - 0.18 + gc.y, l);
    let wh = smoothstep(gc.x + 0.18 - gc.y, gc.x + 0.18 + gc.y, l);
    let wm = max(1.0 - ws - wh, 0.0);
    let k = clamp(l / 0.1, 0.0, 1.0);
    let m = ws * params.grade[0].xyz + wm * params.grade[1].xyz + wh * params.grade[2].xyz + params.grade[3].xyz;
    return vec3<f32>(l + m.z * k, lab.y + m.x * k, lab.z + m.y * k);
}

fn srgb_oetf(x: f32) -> f32 {
    let v = clamp(x, 0.0, 1.0);
    if (v <= 0.0031308) {
        return 12.92 * v;
    }
    return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

fn raster_sample(m: LocalMask, nx: f32, ny: f32) -> f32 {
    let w = m.rdim.x;
    let h = m.rdim.y;
    let x = clamp(nx * f32(w) - 0.5, 0.0, f32(w - 1u));
    let y = clamp(ny * f32(h) - 0.5, 0.0, f32(h - 1u));
    let x0 = u32(floor(x));
    let y0 = u32(floor(y));
    let x1 = min(x0 + 1u, w - 1u);
    let y1 = min(y0 + 1u, h - 1u);
    let fx = x - f32(x0);
    let fy = y - f32(y0);
    let o = m.info.z;
    let a = rasters[o + y0 * w + x0] + (rasters[o + y0 * w + x1] - rasters[o + y0 * w + x0]) * fx;
    let b = rasters[o + y1 * w + x0] + (rasters[o + y1 * w + x1] - rasters[o + y1 * w + x0]) * fx;
    return a + (b - a) * fy;
}

fn mask_weight(m: LocalMask, sx: f32, sy: f32, lum: f32) -> f32 {
    var w = 0.0;
    if (m.info.x == 1u) {
        let t = (sx - m.shape0.x) * m.shape0.z + (sy - m.shape0.y) * m.shape0.w;
        w = 1.0 - smoothstep(0.0, 1.0, t);
    } else if (m.info.x == 2u) {
        let dx = sx - m.shape0.x;
        let dy = sy - m.shape0.y;
        let lx = (m.shape0.z * dx + m.shape0.w * dy) * m.shape1.x;
        let ly = (-m.shape0.w * dx + m.shape0.z * dy) * m.shape1.y;
        let d = sqrt(lx * lx + ly * ly);
        w = 1.0 - smoothstep(m.shape1.z, 1.0, d);
    }
    let f = m.info.y;
    if ((f & FLAG_INVERT) != 0u) {
        w = 1.0 - w;
    }
    if ((f & FLAG_RASTER_ABS) != 0u) {
        if ((f & FLAG_RASTER) != 0u) {
            w = raster_sample(m, sx / params.map0.w, sy / params.map1.w);
        } else {
            w = 0.0;
        }
    } else if ((f & FLAG_RASTER) != 0u) {
        w += raster_sample(m, sx / params.map0.w, sy / params.map1.w);
    }
    w = clamp(w, 0.0, 1.0);
    if ((f & FLAG_RANGE) != 0u) {
        let r = m.range;
        w *= smoothstep(r.x - r.z, r.x, lum) * (1.0 - smoothstep(r.y, r.y + r.z, lum));
    }
    return w * m.shape1.w;
}

fn display_adjust(d0: vec3<f32>, disp: vec4<f32>) -> vec3<f32> {
    var d = d0;
    if (disp.x != 0.0 || disp.y != 0.0 || disp.z != 0.0) {
        let p = pow(clamp(d, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / PERCEPTUAL_GAMMA));
        let q = 1.0 - p;
        let p2 = p + disp.x * (p - 0.5) * 4.0 * p * q + disp.z * p * q * q + disp.y * p * p * q;
        d = pow(clamp(p2, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(PERCEPTUAL_GAMMA));
    }
    if (disp.w != 0.0) {
        let y = dot(d, LUMA);
        d = clamp(y + (d - y) * (1.0 + disp.w), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return d;
}

fn finish(v: vec3<f32>) -> vec3<f32> {
    var d = tone_rgb(v);
    if ((params.dims.w & 1u) != 0u) {
        d = vec3<f32>(lut_lookup(0u, d.x), lut_lookup(1u, d.y), lut_lookup(2u, d.z));
    }
    if ((params.dims.w & 2u) != 0u) {
        d = clamp(hsl(d), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return d;
}

// ----- Hiệu ứng sau cắt (khớp effects.rs) -----
fn hash2(x: u32, y: u32) -> f32 {
    var h = (x * 0x8da6b343u) ^ (y * 0xd8163841u);
    h ^= h >> 16u;
    h *= 0x7feb352du;
    h ^= h >> 15u;
    h *= 0x846ca68bu;
    h ^= h >> 16u;
    return f32(h >> 8u) / 16777215.0 * 2.0 - 1.0;
}

fn value_noise(x: f32, y: f32) -> f32 {
    let fx0 = floor(max(x, 0.0));
    let fy0 = floor(max(y, 0.0));
    let xi = u32(fx0);
    let yi = u32(fy0);
    let tx = x - fx0;
    let ty = y - fy0;
    let sx = tx * tx * (3.0 - 2.0 * tx);
    let sy = ty * ty * (3.0 - 2.0 * ty);
    let a = hash2(xi, yi);
    let b = hash2(xi + 1u, yi);
    let c = hash2(xi, yi + 1u);
    let e = hash2(xi + 1u, yi + 1u);
    let top = a + (b - a) * sx;
    let bot = c + (e - c) * sx;
    return top + (bot - top) * sy;
}

fn effects(d0: vec3<f32>, i: u32, j: u32) -> vec3<f32> {
    var d = d0;
    let vig = params.fx[0];
    let vig2 = params.fx[1];
    let gr = params.fx[2];
    let o = params.fx[3];
    let mp = params.fx[4];
    let ox = mp.x + f32(i) * mp.z;
    let oy = mp.y + f32(j) * mp.z;
    if (vig.x != 0.0) {
        let u = (ox / o.x - 0.5) * 2.0;
        let v = (oy / o.y - 0.5) * 2.0;
        let cu = u * o.x / (2.0 * o.z) * sqrt(2.0);
        let cv = v * o.y / (2.0 * o.z) * sqrt(2.0);
        let x = abs(u + (cu - u) * vig2.x);
        let y = abs(v + (cv - v) * vig2.x);
        let n = vig.w;
        let dist = pow(pow(x, n) + pow(y, n), 1.0 / n) * sqrt(2.0) / pow(2.0, 1.0 / n);
        let t = smoothstep(vig.y, vig.y + vig.z, dist);
        var a = vig.x * t;
        if (a < 0.0 && vig2.y > 0.0) {
            let yl = dot(d, LUMA);
            a *= 1.0 - vig2.y * smoothstep(0.35, 0.9, pow(max(yl, 0.0), 1.0 / 2.2));
        }
        if (a < 0.0) {
            d = d * (1.0 + a);
        } else {
            d = d + (1.0 - d) * a;
        }
    }
    if (gr.x > 0.0) {
        let cs = gr.y;
        let n1 = value_noise(ox / cs, oy / cs);
        let fine = cs * 0.5;
        let n2 = value_noise(ox / fine + 17.31, oy / fine + 5.17);
        let nn = (n1 * (1.0 - 0.6 * gr.z) + n2 * 0.6 * gr.z) * 1.6;
        let amp = gr.x * min(cs / mp.z, 1.0);
        let p = pow(clamp(d, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2));
        let yl = dot(p, LUMA);
        let k = amp * nn * (0.25 + 3.0 * yl * (1.0 - yl));
        d = pow(clamp(p + k, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
    }
    return d;
}

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.y * params.dims.y + gid.x;
    if (gid.x >= params.dims.y || idx >= params.dims.x) {
        return;
    }
    let c = src[idx].xyz;
    let m = vec3<f32>(dot(params.row0.xyz, c), dot(params.row1.xyz, c), dot(params.row2.xyz, c));
    let nm = min(params.ldims.y, 8u);
    var w = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    var v = m;
    if (nm > 0u) {
        let px = f32(idx % params.ldims.x);
        let py = f32(idx / params.ldims.x);
        let pv = vec3<f32>(px, py, 1.0);
        let hw = dot(params.map2.xyz, pv);
        let sx = dot(params.map0.xyz, pv) / hw;
        let sy = dot(params.map1.xyz, pv) / hw;
        let lum = pow(tone(dot(LUMA, m)), 1.0 / PERCEPTUAL_GAMMA);
        for (var k = 0u; k < nm; k++) {
            w[k] = mask_weight(params.masks[k], sx, sy, lum);
        }
        for (var k = 0u; k < nm; k++) {
            let mk = params.masks[k];
            if ((mk.info.y & (FLAG_ACTIVE | FLAG_SCENE)) == (FLAG_ACTIVE | FLAG_SCENE) && w[k] > 0.0) {
                let l = vec3<f32>(dot(mk.s0.xyz, v), dot(mk.s1.xyz, v), dot(mk.s2.xyz, v));
                v = v + (l - v) * w[k];
            }
        }
    }
    var d = finish(v);
    for (var k = 0u; k < nm; k++) {
        let mk = params.masks[k];
        if ((mk.info.y & (FLAG_ACTIVE | FLAG_DISPLAY)) == (FLAG_ACTIVE | FLAG_DISPLAY) && w[k] > 0.0) {
            let a = display_adjust(d, mk.disp);
            d = d + (a - d) * w[k];
        }
    }
    if ((params.dims.w & 4u) != 0u) {
        d = effects(d, idx % params.ldims.x, idx / params.ldims.x);
    }
    var s = REC2020_TO_SRGB * d;
    if (params.ldims.z > 0u) {
        let a = w[min(params.ldims.z - 1u, 7u)] * OVERLAY_ALPHA;
        if (a > 0.0) {
            s = clamp(s, vec3<f32>(0.0), vec3<f32>(1.0));
            s = s + (OVERLAY_RGB - s) * a;
        }
    }
    let r = u32(srgb_oetf(s.x) * 255.0 + 0.5);
    let g = u32(srgb_oetf(s.y) * 255.0 + 0.5);
    let b = u32(srgb_oetf(s.z) * 255.0 + 0.5);
    dst[idx] = r | (g << 8u) | (b << 16u) | (255u << 24u);
}
