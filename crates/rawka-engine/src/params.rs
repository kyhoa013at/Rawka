//! Tham số chỉnh sửa (không phá huỷ): chỉ lưu tham số, ảnh gốc không bao giờ bị ghi đè.
//!
//! Tham số được lưu cạnh file RAW dưới dạng sidecar JSON `<tên file>.rawka.json`.

use crate::history::PackedHistory;
use crate::masks::{Mask, MAX_MASKS};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// v2: thêm lịch sử chỉnh sửa (`history`, `history_index`).
/// v3: thêm thông tin thư viện (`library`: sao, nhãn màu).
/// v4: thêm mặt nạ chỉnh cục bộ (`params.masks`).
/// v5: lịch sử dạng nén (mỗi nét cọ lưu một lần, xem `history.rs`), JSON gọn. Đọc được v1–v4.
pub const SIDECAR_VERSION: u32 = 5;
/// Số bước lịch sử tối đa lưu trong sidecar.
pub const HISTORY_MAX: usize = 200;

/// Số dải màu của HSL: đỏ, cam, vàng, lục, lơ (aqua), lam, tím, đỏ tía (magenta).
pub const HSL_BANDS: usize = 8;
/// Số điểm tối đa trên một đường cong tông.
pub const CURVE_MAX_POINTS: usize = 16;

/// Đường cong tông dạng điểm, toạ độ (vào, ra) trong 0..1 theo thang cảm nhận
/// (gần với giá trị hiển thị trên màn hình). Nội suy bằng spline đơn điệu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToneCurve {
    /// Đường cong chung cho cả ba kênh.
    pub rgb: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        ToneCurve { rgb: identity_curve(), red: identity_curve(), green: identity_curve(), blue: identity_curve() }
    }
}

pub fn identity_curve() -> Vec<[f32; 2]> {
    vec![[0.0, 0.0], [1.0, 1.0]]
}

/// Làm sạch danh sách điểm: bỏ giá trị lỗi, kẹp về 0..1, sắp xếp theo trục vào,
/// bỏ điểm trùng hoành độ, giới hạn số điểm, luôn có điểm đầu (x=0) và cuối (x=1).
pub fn sanitize_curve(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = points
        .iter()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
        .collect();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
    pts.dedup_by(|b, a| (b[0] - a[0]).abs() < 1e-3);
    if pts.first().is_none_or(|p| p[0] > 0.0) {
        pts.insert(0, [0.0, 0.0]);
    }
    if pts.last().is_none_or(|p| p[0] < 1.0) {
        pts.push([1.0, 1.0]);
    }
    if pts.len() > CURVE_MAX_POINTS {
        let last = pts[pts.len() - 1];
        pts.truncate(CURVE_MAX_POINTS - 1);
        pts.push(last);
    }
    pts
}

impl ToneCurve {
    pub fn sanitized(&self) -> Self {
        ToneCurve {
            rgb: sanitize_curve(&self.rgb),
            red: sanitize_curve(&self.red),
            green: sanitize_curve(&self.green),
            blue: sanitize_curve(&self.blue),
        }
    }
}

/// Chỉnh màu theo từng dải sắc (giống bảng HSL của Lightroom). Mỗi giá trị -100..+100.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hsl {
    /// Xoay sắc độ (±100 ~ ±30°).
    pub hue: [f32; HSL_BANDS],
    /// Độ bão hoà (-100 = xám hoàn toàn).
    pub saturation: [f32; HSL_BANDS],
    /// Độ sáng của riêng dải màu đó (xám không bị ảnh hưởng).
    pub luminance: [f32; HSL_BANDS],
}

impl Hsl {
    pub fn is_neutral(&self) -> bool {
        self.hue.iter().chain(&self.saturation).chain(&self.luminance).all(|v| *v == 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditParams {
    /// Phơi sáng, đơn vị EV (-5..+5).
    pub exposure: f32,
    /// Nhiệt độ màu: độ lệch mired so với nguồn sáng lúc chụp (`pipeline::TEMPERATURE_MIN..MAX`).
    /// Dương = ấm hơn. Giao diện hiển thị dạng Kelvin tuyệt đối (`pipeline::temperature_to_kelvin`)
    /// khi biết nhiệt độ lúc chụp.
    pub temperature: f32,
    /// Tint tương đối (-100..+100). Dương = hồng/magenta, âm = xanh lá.
    pub tint: f32,
    /// Tương phản của đường cong sigmoid (-100..+100).
    pub contrast: f32,
    /// Vùng sáng (-100..+100). Âm = kéo vùng sáng xuống, lấy lại chi tiết.
    pub highlights: f32,
    /// Vùng tối (-100..+100). Dương = nâng vùng tối.
    pub shadows: f32,
    /// Điểm trắng (-100..+100). Âm = thêm khoảng trống cho vùng cháy (cứu chi tiết thật
    /// từ dữ liệu RAW trên mức trắng), dương = đẩy vùng rất sáng lên trắng.
    pub whites: f32,
    /// Điểm đen (-100..+100). Âm = đen sâu hơn, dương = nâng đen.
    pub blacks: f32,
    /// Đường cong tông.
    pub curve: ToneCurve,
    /// HSL theo 8 dải màu.
    pub hsl: Hsl,
    /// Bão hoà chung (-100..+100; -100 = đen trắng).
    pub saturation: f32,
    /// Vibrance (-100..+100): tăng/giảm bão hoà, mạnh hơn ở màu nhạt, nhẹ ở tông da.
    pub vibrance: f32,
    /// Texture (-100..+100): tăng/làm mịn chi tiết cỡ vừa (da, lá, vải), không đụng cạnh lớn.
    pub texture: f32,
    /// Clarity (-100..+100): tương phản cục bộ ở thang lớn (giữ cạnh, không quầng).
    pub clarity: f32,
    /// Dehaze (-100..+100): khử sương mù (dark channel prior); âm = thêm sương.
    pub dehaze: f32,
    /// Color Grading: màu cho vùng tối, trung tính, vùng sáng và toàn ảnh.
    pub grading: ColorGrading,
    /// Hiệu chỉnh màu máy (Calibration): sắc độ/bão hoà của ba màu cơ bản, tint vùng tối.
    pub calibration: Calibration,
    /// Làm tối/sáng góc sau khi cắt (theo khung ảnh đầu ra).
    pub vignette: PostVignette,
    /// Hạt film.
    pub grain: Grain,
    /// Giữ sắc độ khi nén tông sigmoid (0..100). 0 = áp sigmoid từng kênh như trước (màu rất sáng
    /// ngả về vàng/lơ), 100 = giữ nguyên sắc độ theo từng điểm ảnh. Sidecar cũ không có trường này
    /// thì là 0 (ảnh đã chỉnh giữ nguyên); ảnh mới mặc định 100.
    #[serde(default)]
    pub hue_preserve: f32,
    /// Làm nét (unsharp mask trên độ sáng, 0..150). Sidecar cũ: 0; ảnh mới: `SHARPEN_DEFAULT`.
    #[serde(default)]
    pub sharpen: f32,
    /// Bán kính làm nét theo điểm ảnh gốc (0.5..3).
    #[serde(default = "default_sharpen_radius")]
    pub sharpen_radius: f32,
    /// Che mép (0..100): chỉ làm nét ở vùng có cạnh, bỏ qua vùng phẳng (trời, da).
    pub sharpen_masking: f32,
    /// Sửa lỗi ống kính bằng Lensfun (méo, TCA, tối góc).
    pub lens_correction: bool,
    /// Thành phần hiệu chỉnh ống kính được bật (khi `lens_correction`).
    pub lens_distortion: bool,
    pub lens_tca: bool,
    pub lens_vignetting: bool,
    /// Chỉnh ống kính bằng tay (khi không có hồ sơ, hoặc thêm vào hồ sơ).
    pub lens_manual: LensManual,
    /// Khử viền tím / viền lục (quang sai màu dọc) quanh cạnh tương phản cao.
    pub defringe: Defringe,
    /// Cắt, xoay, lật.
    pub geometry: Geometry,
    /// Giảm nhiễu độ sáng (0..100).
    pub nr_luma: f32,
    /// Giảm nhiễu màu (0..100).
    pub nr_chroma: f32,
    /// Thuật toán demosaic (đổi thì phải giải mã lại).
    pub demosaic: DemosaicMethod,
    /// Dựng lại kênh bị cắt ở vùng cháy khi giải mã (đổi thì phải giải mã lại). Ảnh mới mặc định
    /// bật; sidecar cũ không có trường này thì là tắt, để ảnh đã chỉnh giữ nguyên như trước.
    #[serde(default)]
    pub highlight_reconstruction: bool,
    /// Tên hồ sơ màu DCP của máy (xem `dcp`); rỗng = ma trận màu của LibRaw. Đổi thì giải mã lại.
    pub profile: String,
    /// Mặt nạ chỉnh cục bộ (tối đa `MAX_MASKS`).
    pub masks: Vec<Mask>,
    /// Vết xoá (healing / clone), áp dụng theo thứ tự (tối đa `MAX_SPOTS`).
    pub spots: Vec<Spot>,
}

impl Default for EditParams {
    fn default() -> Self {
        EditParams {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            curve: ToneCurve::default(),
            hsl: Hsl::default(),
            saturation: 0.0,
            vibrance: 0.0,
            texture: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            grading: ColorGrading::default(),
            calibration: Calibration::default(),
            vignette: PostVignette::default(),
            grain: Grain::default(),
            hue_preserve: 100.0,
            sharpen: SHARPEN_DEFAULT,
            sharpen_radius: default_sharpen_radius(),
            sharpen_masking: 0.0,
            lens_correction: false,
            lens_distortion: true,
            lens_tca: true,
            lens_vignetting: true,
            lens_manual: LensManual::default(),
            defringe: Defringe::default(),
            geometry: Geometry::default(),
            nr_luma: 0.0,
            nr_chroma: 25.0,
            demosaic: DemosaicMethod::default(),
            highlight_reconstruction: true,
            profile: String::new(),
            masks: Vec::new(),
            spots: Vec::new(),
        }
    }
}

/// Một bánh xe màu của Color Grading.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GradeWheel {
    /// Sắc độ (độ, 0..360), theo góc sắc Oklch (0 ≈ hồng đỏ, 30 đỏ, 110 vàng, 145 lục, 260 lam).
    pub hue: f32,
    /// Độ đậm màu thêm vào (0..100).
    pub saturation: f32,
    /// Độ sáng của vùng (-100..+100).
    pub luminance: f32,
}

impl GradeWheel {
    fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
        GradeWheel {
            hue: if self.hue.is_finite() { self.hue.rem_euclid(360.0) } else { 0.0 },
            saturation: f(self.saturation, 0.0, 100.0),
            luminance: f(self.luminance, -100.0, 100.0),
        }
    }

    pub fn is_neutral(&self) -> bool {
        self.saturation == 0.0 && self.luminance == 0.0
    }
}

/// Color Grading (giống bảng Color Grading của Lightroom).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorGrading {
    pub shadows: GradeWheel,
    pub midtones: GradeWheel,
    pub highlights: GradeWheel,
    pub global: GradeWheel,
    /// Độ chồng lấn giữa ba vùng (0..100, mặc định 50).
    pub blending: f32,
    /// Cân bằng (-100..+100): dương = vùng sáng rộng hơn, âm = vùng tối rộng hơn.
    pub balance: f32,
}

impl Default for ColorGrading {
    fn default() -> Self {
        ColorGrading {
            shadows: GradeWheel::default(),
            midtones: GradeWheel::default(),
            highlights: GradeWheel::default(),
            global: GradeWheel::default(),
            blending: 50.0,
            balance: 0.0,
        }
    }
}

impl ColorGrading {
    pub fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        ColorGrading {
            shadows: self.shadows.sanitized(),
            midtones: self.midtones.sanitized(),
            highlights: self.highlights.sanitized(),
            global: self.global.sanitized(),
            blending: f(self.blending, 0.0, 100.0, 50.0),
            balance: f(self.balance, -100.0, 100.0, 0.0),
        }
    }

    pub fn is_neutral(&self) -> bool {
        [self.shadows, self.midtones, self.highlights, self.global].iter().all(GradeWheel::is_neutral)
    }
}

/// Hiệu chỉnh màu máy: dịch sắc độ / bão hoà của từng màu cơ bản (đỏ, lục, lam) của ảnh, và tint
/// lục–hồng của vùng tối. Mọi giá trị -100..+100.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Calibration {
    pub shadow_tint: f32,
    pub red_hue: f32,
    pub red_saturation: f32,
    pub green_hue: f32,
    pub green_saturation: f32,
    pub blue_hue: f32,
    pub blue_saturation: f32,
}

impl Calibration {
    pub fn sanitized(mut self) -> Self {
        for v in [
            &mut self.shadow_tint,
            &mut self.red_hue,
            &mut self.red_saturation,
            &mut self.green_hue,
            &mut self.green_saturation,
            &mut self.blue_hue,
            &mut self.blue_saturation,
        ] {
            *v = if v.is_finite() { v.clamp(-100.0, 100.0) } else { 0.0 };
        }
        self
    }

    /// Ma trận ba màu cơ bản có trung tính (không kể tint vùng tối).
    pub fn primaries_neutral(&self) -> bool {
        [self.red_hue, self.red_saturation, self.green_hue, self.green_saturation, self.blue_hue, self.blue_saturation]
            .iter()
            .all(|v| *v == 0.0)
    }
}

/// Làm tối góc sau khi cắt (Lightroom "Post-Crop Vignetting").
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostVignette {
    /// -100..+100: âm = tối góc, dương = sáng góc.
    pub amount: f32,
    /// 0..100: khoảng cách từ tâm nơi bắt đầu tối.
    pub midpoint: f32,
    /// -100..+100: âm = vuông hơn, 0 = elip theo khung, + = tròn.
    pub roundness: f32,
    /// 0..100: độ mềm của vùng chuyển.
    pub feather: f32,
    /// 0..100: giữ vùng sáng (chỗ rất sáng tối đi ít hơn).
    pub highlights: f32,
}

impl Default for PostVignette {
    fn default() -> Self {
        PostVignette { amount: 0.0, midpoint: 50.0, roundness: 0.0, feather: 50.0, highlights: 0.0 }
    }
}

impl PostVignette {
    fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        PostVignette {
            amount: f(self.amount, -100.0, 100.0, 0.0),
            midpoint: f(self.midpoint, 0.0, 100.0, 50.0),
            roundness: f(self.roundness, -100.0, 100.0, 0.0),
            feather: f(self.feather, 0.0, 100.0, 50.0),
            highlights: f(self.highlights, 0.0, 100.0, 0.0),
        }
    }
}

/// Hạt film.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grain {
    /// 0..100
    pub amount: f32,
    /// 0..100: cỡ hạt.
    pub size: f32,
    /// 0..100: độ thô (trộn thêm hạt nhỏ hơn, kém đều).
    pub roughness: f32,
}

impl Default for Grain {
    fn default() -> Self {
        Grain { amount: 0.0, size: 25.0, roughness: 50.0 }
    }
}

impl Grain {
    fn sanitized(self) -> Self {
        let f = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 100.0) } else { d };
        Grain { amount: f(self.amount, 0.0), size: f(self.size, 25.0), roughness: f(self.roughness, 50.0) }
    }
}

pub const MAX_SPOTS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpotMode {
    /// Lấy kết cấu từ nguồn, khớp màu/độ sáng với xung quanh đích.
    #[default]
    Heal,
    /// Chép y nguyên từ nguồn.
    Clone,
}

/// Một vết xoá. Toạ độ chuẩn hoá theo rộng/cao ảnh nguồn (như mặt nạ), bán kính theo cạnh dài.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub sx: f32,
    pub sy: f32,
    pub radius: f32,
    /// 0..100
    pub feather: f32,
    /// 0..100
    pub opacity: f32,
    pub mode: SpotMode,
}

impl Default for Spot {
    fn default() -> Self {
        Spot { x: 0.5, y: 0.5, sx: 0.6, sy: 0.5, radius: 0.01, feather: 50.0, opacity: 100.0, mode: SpotMode::Heal }
    }
}

impl Spot {
    fn sanitized(self) -> Option<Self> {
        let ok =
            [self.x, self.y, self.sx, self.sy, self.radius, self.feather, self.opacity].iter().all(|v| v.is_finite());
        ok.then(|| Spot {
            x: self.x.clamp(-0.5, 1.5),
            y: self.y.clamp(-0.5, 1.5),
            sx: self.sx.clamp(-0.5, 1.5),
            sy: self.sy.clamp(-0.5, 1.5),
            radius: self.radius.clamp(0.0005, 0.25),
            feather: self.feather.clamp(0.0, 100.0),
            opacity: self.opacity.clamp(0.0, 100.0),
            mode: self.mode,
        })
    }
}

/// Chỉnh ống kính bằng tay.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LensManual {
    /// -100..+100: dương = sửa méo thùng (đường thẳng cong ra), âm = sửa méo gối.
    pub distortion: f32,
    /// -100..+100: dương = làm sáng góc (bù tối góc của ống kính), âm = tối thêm.
    pub vignetting: f32,
    /// 0..100: bán kính bắt đầu bù tối góc.
    pub vignetting_midpoint: f32,
}

impl Default for LensManual {
    fn default() -> Self {
        LensManual { distortion: 0.0, vignetting: 0.0, vignetting_midpoint: 50.0 }
    }
}

impl LensManual {
    fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        LensManual {
            distortion: f(self.distortion, -100.0, 100.0, 0.0),
            vignetting: f(self.vignetting, -100.0, 100.0, 0.0),
            vignetting_midpoint: f(self.vignetting_midpoint, 0.0, 100.0, 50.0),
        }
    }
}

/// Khử viền màu. Sắc độ theo góc Oklch (độ): viền tím thường 280–340, viền lục 110–170.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defringe {
    /// 0..100
    pub purple_amount: f32,
    pub purple_hue_lo: f32,
    pub purple_hue_hi: f32,
    /// 0..100
    pub green_amount: f32,
    pub green_hue_lo: f32,
    pub green_hue_hi: f32,
}

impl Default for Defringe {
    fn default() -> Self {
        Defringe {
            purple_amount: 0.0,
            purple_hue_lo: 280.0,
            purple_hue_hi: 340.0,
            green_amount: 0.0,
            green_hue_lo: 110.0,
            green_hue_hi: 170.0,
        }
    }
}

impl Defringe {
    fn sanitized(self) -> Self {
        let a = |v: f32| if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 };
        let h = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 360.0) } else { d };
        let (plo, phi) = (h(self.purple_hue_lo, 280.0), h(self.purple_hue_hi, 340.0));
        let (glo, ghi) = (h(self.green_hue_lo, 110.0), h(self.green_hue_hi, 170.0));
        Defringe {
            purple_amount: a(self.purple_amount),
            purple_hue_lo: plo.min(phi),
            purple_hue_hi: plo.max(phi),
            green_amount: a(self.green_amount),
            green_hue_lo: glo.min(ghi),
            green_hue_hi: glo.max(ghi),
        }
    }
}

/// Lượng làm nét mặc định cho ảnh mới (giống mặc định của các trình RAW khác).
pub const SHARPEN_DEFAULT: f32 = 40.0;

fn default_sharpen_radius() -> f32 {
    1.0
}

/// Thuật toán demosaic, lưu trong sidecar dạng chuỗi ("rcd", "ahd", ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemosaicMethod {
    #[default]
    Rcd,
    Ahd,
    Dht,
    Dcb,
    Aahd,
}

impl DemosaicMethod {
    pub fn to_core(self) -> rawka_sys::Demosaic {
        match self {
            DemosaicMethod::Rcd => rawka_sys::Demosaic::Rcd,
            DemosaicMethod::Ahd => rawka_sys::Demosaic::Ahd,
            DemosaicMethod::Dht => rawka_sys::Demosaic::Dht,
            DemosaicMethod::Dcb => rawka_sys::Demosaic::Dcb,
            DemosaicMethod::Aahd => rawka_sys::Demosaic::Aahd,
        }
    }
}

/// Vùng cắt, chuẩn hoá 0..1 theo khung ảnh đã xoay 90°/lật (trước khi cắt).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        CropRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }
    }
}

/// Hình học: xoay 90° theo chiều kim đồng hồ `rotate90` lần, lật ngang, xoay tinh
/// `angle` độ (dương = theo chiều kim đồng hồ) quanh tâm, rồi cắt `crop`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Geometry {
    pub rotate90: u8,
    pub flip_h: bool,
    pub angle: f32,
    pub crop: CropRect,
    /// Chỉnh phối cảnh (Upright / Transform).
    pub perspective: Perspective,
}

/// Chỉnh phối cảnh, áp sau xoay 90°/lật và trước xoay tinh, cắt (xem `geometry`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Perspective {
    /// -100..+100: nghiêng quanh trục ngang (âm = mở rộng phần trên, sửa nhà bị chụm đầu).
    pub vertical: f32,
    /// -100..+100: nghiêng quanh trục đứng.
    pub horizontal: f32,
    /// -100..+100: kéo giãn ngang (+) / dọc (−).
    pub aspect: f32,
    /// 50..150 (%)
    pub scale: f32,
    /// -100..+100: dời ngang / dọc (±25% khung).
    pub x_offset: f32,
    pub y_offset: f32,
    /// Giữ trong ảnh: tự phóng để không lộ góc trống.
    pub constrain: bool,
}

impl Default for Perspective {
    fn default() -> Self {
        Perspective {
            vertical: 0.0,
            horizontal: 0.0,
            aspect: 0.0,
            scale: 100.0,
            x_offset: 0.0,
            y_offset: 0.0,
            constrain: true,
        }
    }
}

impl Perspective {
    pub fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Perspective {
            vertical: f(self.vertical, -100.0, 100.0, 0.0),
            horizontal: f(self.horizontal, -100.0, 100.0, 0.0),
            aspect: f(self.aspect, -100.0, 100.0, 0.0),
            scale: f(self.scale, 50.0, 150.0, 100.0),
            x_offset: f(self.x_offset, -100.0, 100.0, 0.0),
            y_offset: f(self.y_offset, -100.0, 100.0, 0.0),
            constrain: self.constrain,
        }
    }
}

impl Geometry {
    pub fn sanitized(mut self) -> Self {
        fn f(v: f32, lo: f32, hi: f32, d: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                d
            }
        }
        self.rotate90 %= 4;
        self.angle = f(self.angle, -45.0, 45.0, 0.0);
        let c = &mut self.crop;
        c.w = f(c.w, 0.01, 1.0, 1.0);
        c.h = f(c.h, 0.01, 1.0, 1.0);
        c.x = f(c.x, 0.0, 1.0 - c.w, 0.0);
        c.y = f(c.y, 0.0, 1.0 - c.h, 0.0);
        self.perspective = self.perspective.sanitized();
        self
    }

    pub fn is_identity(&self) -> bool {
        *self == Geometry::default()
    }
}

impl EditParams {
    /// Kẹp tham số về khoảng hợp lệ (dữ liệu từ UI/sidecar không đáng tin).
    pub fn sanitized(&self) -> Self {
        let mut s = self.clone();
        fn c(v: f32, lo: f32, hi: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                0.0
            }
        }
        s.exposure = c(s.exposure, -5.0, 5.0);
        s.temperature = c(s.temperature, crate::pipeline::TEMPERATURE_MIN, crate::pipeline::TEMPERATURE_MAX);
        for v in [
            &mut s.tint,
            &mut s.contrast,
            &mut s.highlights,
            &mut s.shadows,
            &mut s.whites,
            &mut s.blacks,
            &mut s.saturation,
            &mut s.vibrance,
            &mut s.texture,
            &mut s.clarity,
            &mut s.dehaze,
        ] {
            *v = c(*v, -100.0, 100.0);
        }
        for v in s.hsl.hue.iter_mut().chain(&mut s.hsl.saturation).chain(&mut s.hsl.luminance) {
            *v = c(*v, -100.0, 100.0);
        }
        s.curve = s.curve.sanitized();
        s.grading = s.grading.sanitized();
        s.calibration = s.calibration.sanitized();
        s.vignette = s.vignette.sanitized();
        s.grain = s.grain.sanitized();
        s.hue_preserve = c(s.hue_preserve, 0.0, 100.0);
        s.sharpen = c(s.sharpen, 0.0, 150.0);
        s.sharpen_radius = if s.sharpen_radius.is_finite() { s.sharpen_radius.clamp(0.5, 3.0) } else { 1.0 };
        s.sharpen_masking = c(s.sharpen_masking, 0.0, 100.0);
        s.nr_luma = c(s.nr_luma, 0.0, 100.0);
        s.nr_chroma = c(s.nr_chroma, 0.0, 100.0);
        s.geometry = s.geometry.sanitized();
        s.lens_manual = s.lens_manual.sanitized();
        s.defringe = s.defringe.sanitized();
        s.spots.truncate(MAX_SPOTS);
        s.spots = std::mem::take(&mut s.spots).into_iter().filter_map(Spot::sanitized).collect();
        s.masks.truncate(MAX_MASKS);
        s.masks = std::mem::take(&mut s.masks).into_iter().map(Mask::into_sanitized).collect();
        s
    }

    /// Chưa chỉnh gì: bằng mặc định của ảnh mới, hoặc bằng mặc định của sidecar cũ (các trường
    /// thêm sau như khôi phục vùng cháy, làm nét, giữ sắc độ đọc ra giá trị "tắt").
    pub fn is_unedited(&self) -> bool {
        let d = EditParams::default();
        // Mỗi trường mới có thể vắng mặt độc lập (sidecar của các phiên bản khác nhau).
        // `highlight_reconstruction` chỉ có hai giá trị (tắt = sidecar cũ), nên không cần kiểm tra.
        let legacy_or_default = (self.hue_preserve == 0.0 || self.hue_preserve == d.hue_preserve)
            && (self.sharpen == 0.0 || self.sharpen == d.sharpen);
        legacy_or_default
            && EditParams {
                highlight_reconstruction: d.highlight_reconstruction,
                hue_preserve: d.hue_preserve,
                sharpen: d.sharpen,
                ..self.clone()
            } == d
    }
}

/// Nhãn màu (giống Lightroom: phím 6–9 cho đỏ, vàng, lục, lam).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorLabel {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

/// Cờ chọn/loại (phím P / X, U để bỏ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Flag {
    Pick,
    Reject,
}

/// Thông tin thư viện của một ảnh. Không phải tham số chỉnh sửa: không vào lịch sử, không
/// vào preset, và được giữ nguyên khi ghi tham số.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryMeta {
    /// Số sao 0..5.
    pub rating: u8,
    pub label: Option<ColorLabel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flag: Option<Flag>,
    /// Đã đặt sao/nhãn/cờ trong Rawka. Chưa thì thư viện dùng sao/nhãn có sẵn trong file `.xmp`
    /// đi kèm hoặc trong chính file RAW (xem `xmp`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub manual: bool,
}

impl LibraryMeta {
    pub fn sanitized(self) -> Self {
        LibraryMeta { rating: self.rating.min(5), ..self }
    }
}

/// Một bước trong lịch sử chỉnh sửa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub label: String,
    pub params: EditParams,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub version: u32,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub params: EditParams,
    #[serde(default)]
    pub history: PackedHistory,
    /// Bước đang chọn trong `history` (các bước sau nó là "làm lại").
    #[serde(default)]
    pub history_index: usize,
    /// Sao, nhãn màu (v3).
    #[serde(default)]
    pub library: LibraryMeta,
    /// Snapshot: các trạng thái có tên do người dùng lưu, độc lập với lịch sử.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<Snapshot>,
    /// Từ khoá đặt trong Rawka. `None` = chưa đặt (thư viện dùng `dc:subject` của file XMP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
}

/// Một trạng thái chỉnh sửa có tên ("Snapshot" của Lightroom).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub name: String,
    pub params: EditParams,
    /// Thời điểm tạo, giây Unix.
    #[serde(default)]
    pub created: i64,
}

/// Số snapshot tối đa mỗi ảnh.
pub const SNAPSHOTS_MAX: usize = 50;

impl Sidecar {
    pub fn new(params: EditParams, mut history: PackedHistory, history_index: usize) -> Self {
        // Giữ bước đầu ("Mở ảnh") và các bước mới nhất.
        history.trim(HISTORY_MAX);
        let history_index = history_index.min(history.len().saturating_sub(1));
        Sidecar {
            version: SIDECAR_VERSION,
            app: format!("rawka {}", env!("CARGO_PKG_VERSION")),
            params,
            history,
            history_index,
            library: LibraryMeta::default(),
            snapshots: Vec::new(),
            keywords: None,
        }
    }

    pub fn with_keywords(mut self, keywords: Option<Vec<String>>) -> Self {
        self.keywords = keywords;
        self
    }

    pub fn with_library(mut self, library: LibraryMeta) -> Self {
        self.library = library;
        self
    }

    pub fn with_snapshots(mut self, snapshots: Vec<Snapshot>) -> Self {
        self.snapshots = snapshots;
        self
    }
}

/// Đường dẫn sidecar cho một ảnh: `IMG_0001.CR3` -> `IMG_0001.CR3.rawka.json`. Bản sao ảo
/// `IMG_0001#2.CR3` (xem `vcopy`) có sidecar riêng `IMG_0001#2.CR3.rawka.json`.
pub fn sidecar_path(raw_path: &Path) -> PathBuf {
    let mut s = raw_path.as_os_str().to_owned();
    s.push(".rawka.json");
    PathBuf::from(s)
}

/// Đọc toàn bộ sidecar (tham số + lịch sử). `None` nếu chưa có hoặc hỏng.
pub fn load_sidecar_full(raw_path: &Path) -> Option<Sidecar> {
    let text = std::fs::read_to_string(sidecar_path(raw_path)).ok()?;
    let mut sc: Sidecar = serde_json::from_str(&text).ok()?;
    sc.params = sc.params.clone().sanitized();
    sc.library = sc.library.sanitized();
    sc.snapshots.truncate(SNAPSHOTS_MAX);
    for s in &mut sc.snapshots {
        s.params = s.params.sanitized();
    }
    Some(sc)
}

pub fn load_sidecar(raw_path: &Path) -> Option<EditParams> {
    load_sidecar_full(raw_path).map(|sc| sc.params)
}

/// Ghi sidecar (ghi file tạm rồi đổi tên để không làm hỏng sidecar nếu bị ngắt giữa chừng).
pub fn write_sidecar(raw_path: &Path, sc: &Sidecar) -> std::io::Result<()> {
    // JSON gọn: bản "pretty" đặt mỗi toạ độ nét cọ trên một dòng, lớn gấp ~5 lần.
    let text = serde_json::to_string(sc).map_err(std::io::Error::other)?;
    let path = sidecar_path(raw_path);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

/// Ghi tham số, giữ nguyên lịch sử và thông tin thư viện đã có trong sidecar.
pub fn save_sidecar(raw_path: &Path, params: &EditParams) -> std::io::Result<()> {
    let (history, idx, lib, snaps, kw) = load_sidecar_full(raw_path)
        .map(|s| (s.history, s.history_index, s.library, s.snapshots, s.keywords))
        .unwrap_or_default();
    write_sidecar(
        raw_path,
        &Sidecar::new(params.clone(), history, idx).with_library(lib).with_snapshots(snaps).with_keywords(kw),
    )
}

/// Ghi tham số kèm lịch sử (giữ nguyên thông tin thư viện).
pub fn save_sidecar_with_history(
    raw_path: &Path,
    params: &EditParams,
    history: PackedHistory,
    history_index: usize,
) -> std::io::Result<()> {
    let (lib, snaps, kw) = load_extras(raw_path);
    write_sidecar(
        raw_path,
        &Sidecar::new(params.clone(), history, history_index).with_library(lib).with_snapshots(snaps).with_keywords(kw),
    )
}

/// Phần sidecar giữ nguyên khi ghi tham số + lịch sử.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SidecarExtras {
    library: LibraryMeta,
    snapshots: Vec<Snapshot>,
    keywords: Option<Vec<String>>,
}

/// Sao/nhãn, snapshot và từ khoá đã lưu (bỏ qua lịch sử khi đọc).
fn load_extras(raw_path: &Path) -> (LibraryMeta, Vec<Snapshot>, Option<Vec<String>>) {
    std::fs::read_to_string(sidecar_path(raw_path))
        .ok()
        .and_then(|t| serde_json::from_str::<SidecarExtras>(&t).ok())
        .map(|e| (e.library.sanitized(), e.snapshots, e.keywords))
        .unwrap_or_default()
}

/// Chuẩn hoá danh sách từ khoá: bỏ khoảng trắng thừa, bỏ rỗng và trùng (không phân biệt hoa thường),
/// giữ thứ tự.
pub fn clean_keywords<I: IntoIterator<Item = S>, S: AsRef<str>>(kw: I) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in kw {
        let k: String = k.as_ref().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect();
        if !k.is_empty() && !out.iter().any(|o| o.to_lowercase() == k.to_lowercase()) {
            out.push(k);
        }
    }
    out.truncate(200);
    out
}

/// Ghi từ khoá, giữ nguyên phần còn lại của sidecar (tạo sidecar nếu chưa có).
pub fn save_keywords(raw_path: &Path, keywords: Vec<String>) -> std::io::Result<()> {
    let kw = Some(clean_keywords(keywords));
    let sc = match load_sidecar_full(raw_path) {
        Some(sc) => sc.with_keywords(kw),
        None => {
            if sidecar_path(raw_path).exists() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "sidecar không đọc được"));
            }
            Sidecar::new(EditParams::default(), PackedHistory::default(), 0).with_keywords(kw)
        }
    };
    write_sidecar(raw_path, &sc)
}

/// Thay danh sách snapshot, giữ nguyên phần còn lại của sidecar (tạo sidecar nếu chưa có).
pub fn save_snapshots(raw_path: &Path, mut snapshots: Vec<Snapshot>) -> std::io::Result<()> {
    snapshots.truncate(SNAPSHOTS_MAX);
    for s in &mut snapshots {
        s.params = s.params.sanitized();
        s.name = s.name.trim().chars().take(80).collect();
    }
    let sc = match load_sidecar_full(raw_path) {
        Some(sc) => sc.with_snapshots(snapshots),
        None => {
            if sidecar_path(raw_path).exists() {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "sidecar không đọc được"));
            }
            Sidecar::new(EditParams::default(), PackedHistory::default(), 0).with_snapshots(snapshots)
        }
    };
    write_sidecar(raw_path, &sc)
}

/// Phần sidecar mà thư viện cần: bỏ qua lịch sử (có thể dài) khi đọc.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SidecarSummary {
    params: EditParams,
    library: LibraryMeta,
    keywords: Option<Vec<String>>,
}

/// Như `load_summary`, kèm từ khoá đặt trong Rawka (`None` = chưa đặt).
pub fn load_listing(raw_path: &Path) -> Option<(LibraryMeta, EditParams, Option<Vec<String>>)> {
    let text = std::fs::read_to_string(sidecar_path(raw_path)).ok()?;
    let s = serde_json::from_str::<SidecarSummary>(&text).ok()?;
    Some((s.library.sanitized(), s.params.sanitized(), s.keywords))
}

/// Sao/nhãn màu và tham số của ảnh, đọc nhanh (bỏ qua lịch sử).
/// `None` nếu chưa có sidecar hoặc sidecar hỏng.
pub fn load_summary(raw_path: &Path) -> Option<(LibraryMeta, EditParams)> {
    let text = std::fs::read_to_string(sidecar_path(raw_path)).ok()?;
    let s = serde_json::from_str::<SidecarSummary>(&text).ok()?;
    Some((s.library.sanitized(), s.params.sanitized()))
}

pub fn load_library_meta(raw_path: &Path) -> LibraryMeta {
    load_summary(raw_path).map(|s| s.0).unwrap_or_default()
}

/// Ghi sao/nhãn màu, giữ nguyên tham số và lịch sử. Tạo sidecar nếu chưa có.
pub fn save_library_meta(raw_path: &Path, library: LibraryMeta) -> std::io::Result<()> {
    let sc = match load_sidecar_full(raw_path) {
        Some(mut sc) => {
            sc.library = library.sanitized();
            sc
        }
        None => {
            if sidecar_path(raw_path).exists() {
                // Sidecar hỏng hoặc của phiên bản mới hơn: không ghi đè.
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "sidecar không đọc được"));
            }
            Sidecar::new(EditParams::default(), PackedHistory::default(), 0).with_library(library.sanitized())
        }
    };
    write_sidecar(raw_path, &sc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_survive_other_writes() {
        let dir = std::env::temp_dir().join(format!("rawka-snap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("IMG_7.NEF");
        let snap =
            Snapshot {
                name: "  Ấm  ".into(), params: EditParams { exposure: 2.0, ..Default::default() }, created: 1
            };
        save_snapshots(&raw, vec![snap]).unwrap();
        let p = EditParams { contrast: 10.0, ..Default::default() };
        save_sidecar_with_history(&raw, &p, PackedHistory::default(), 0).unwrap();
        save_sidecar(&raw, &p).unwrap();
        save_library_meta(&raw, LibraryMeta { rating: 3, ..Default::default() }).unwrap();
        let sc = load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.snapshots.len(), 1);
        assert_eq!(sc.snapshots[0].name, "Ấm");
        assert_eq!(sc.snapshots[0].params.exposure, 2.0);
        assert_eq!((sc.params.contrast, sc.library.rating), (10.0, 3));
        // Không có snapshot thì không ghi khoá rỗng.
        save_snapshots(&raw, Vec::new()).unwrap();
        assert!(!std::fs::read_to_string(sidecar_path(&raw)).unwrap().contains("snapshots"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rawka-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("IMG_0001.CR3");
        let mut p = EditParams {
            exposure: 1.5,
            temperature: 20.0,
            tint: -5.0,
            contrast: 30.0,
            lens_correction: true,
            ..Default::default()
        };
        p.shadows = 40.0;
        p.curve.rgb = vec![[0.0, 0.0], [0.25, 0.2], [0.75, 0.8], [1.0, 1.0]];
        p.hsl.saturation[3] = -50.0;
        p.masks = vec![crate::masks::Mask {
            name: "Trời".into(),
            kind: crate::masks::MaskKind::Linear,
            strokes: vec![crate::masks::Stroke { erase: true, points: vec![[0.25, 0.5]], ..Default::default() }],
            adjust: crate::masks::LocalAdjust { exposure: -0.5, ..Default::default() },
            ..Default::default()
        }];
        save_sidecar(&raw, &p).unwrap();
        assert!(dir.join("IMG_0001.CR3.rawka.json").exists());
        assert_eq!(load_sidecar(&raw), Some(p));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_keeps_history_and_reads_v1() {
        let dir = std::env::temp_dir().join(format!("rawka-test-h-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("A.NEF");
        // v1: chỉ có params.
        std::fs::write(sidecar_path(&raw), r#"{"version":1,"app":"rawka 0.1.0","params":{"exposure":0.5}}"#).unwrap();
        let sc = load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.params.exposure, 0.5);
        assert!(sc.history.is_empty());
        let p1 = EditParams { exposure: 1.0, ..Default::default() };
        let hist: Vec<HistoryEntry> =
            (0..HISTORY_MAX + 10).map(|i| HistoryEntry { label: format!("b{i}"), params: p1.clone() }).collect();
        save_sidecar_with_history(&raw, &p1, PackedHistory::from_entries(&hist), 5).unwrap();
        let sc = load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.version, SIDECAR_VERSION);
        assert_eq!(sc.history.len(), HISTORY_MAX);
        assert_eq!(sc.history.entries[0].label, "b0");
        assert_eq!(sc.history.entries.last().unwrap().label, format!("b{}", HISTORY_MAX + 9));
        // Lưu chỉ tham số thì lịch sử vẫn giữ.
        save_sidecar(&raw, &EditParams::default()).unwrap();
        assert_eq!(load_sidecar_full(&raw).unwrap().history.len(), HISTORY_MAX);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_fields_use_defaults_and_clamp() {
        let p: EditParams = serde_json::from_str(r#"{"exposure": 99}"#).unwrap();
        let p = p.sanitized();
        assert_eq!(p.exposure, 5.0);
        assert_eq!(p.contrast, 0.0);
        assert_eq!(p.curve, ToneCurve::default());
    }

    #[test]
    fn old_sidecar_without_new_fields_loads() {
        let p: EditParams =
            serde_json::from_str(r#"{"exposure": 1, "contrast": 20, "lens_correction": true}"#).unwrap();
        assert_eq!(p.highlights, 0.0);
        assert!(p.hsl.is_neutral());
        // Ảnh đã chỉnh trước khi có khôi phục vùng cháy giữ nguyên như cũ; ảnh mới thì bật.
        assert!(!p.highlight_reconstruction);
        assert!(EditParams::default().highlight_reconstruction);
        let back: EditParams = serde_json::from_str(&serde_json::to_string(&EditParams::default()).unwrap()).unwrap();
        assert!(back.highlight_reconstruction);
    }

    #[test]
    fn curve_sanitize() {
        let c = sanitize_curve(&[[0.8, 0.9], [f32::NAN, 0.0], [0.2, 0.1], [0.2001, 0.5], [2.0, -1.0]]);
        assert_eq!(c, vec![[0.0, 0.0], [0.2, 0.1], [0.8, 0.9], [1.0, 0.0]]);
        let many: Vec<[f32; 2]> = (0..40).map(|i| [i as f32 / 39.0, 0.5]).collect();
        let c = sanitize_curve(&many);
        assert_eq!(c.len(), CURVE_MAX_POINTS);
        assert_eq!(c.last().unwrap()[0], 1.0);
    }
}
