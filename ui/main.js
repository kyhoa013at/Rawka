// Giao diện Rawka (JS thuần, không cần bundler). Giao tiếp với Rust qua Tauri invoke.
'use strict';

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : null;
// Hồ sơ màu DCP cho máy của ảnh đang mở: [{ name, path }] (xem refreshProfiles).
const PROFILE_DIRS_KEY = 'rawka.profile.dirs';
let profiles = [];
let autoWb = null; // { path, temperature, tint }: kết quả cân trắng tự động gần nhất, để hiện "Tự động"

const RAW_EXTS = ['cr2', 'cr3', 'crw', 'nef', 'nrw', 'arw', 'srf', 'sr2', 'raf', 'orf', 'rw2', 'pef', 'dng',
  'srw', 'x3f', '3fr', 'iiq', 'mos', 'erf', 'kdc', 'mrw', 'rwl'];

const HSL_BANDS = [
  { name: 'Đỏ', color: '#e04040' }, { name: 'Cam', color: '#f08a24' }, { name: 'Vàng', color: '#e6d23a' },
  { name: 'Lục', color: '#3fb54a' }, { name: 'Lơ', color: '#2fc0c8' }, { name: 'Lam', color: '#3a6fe0' },
  { name: 'Tím', color: '#8a4ae0' }, { name: 'Đỏ tía', color: '#d040c0' },
];
const HSL_TABS = { hue: 'Sắc độ', saturation: 'Bão hoà', luminance: 'Độ sáng' };
const zeros8 = () => [0, 0, 0, 0, 0, 0, 0, 0];
const identityCurve = () => [[0, 0], [1, 1]];

// Mọi object lồng nhau trong params được coi là bất biến: khi sửa luôn tạo object/mảng mới,
// nên các bản sao nông trong lịch sử ({ ...params }) không bao giờ bị thay đổi theo.
const DEFAULTS = Object.freeze({
  exposure: 0, temperature: 0, tint: 0, contrast: 0,
  highlights: 0, shadows: 0, whites: 0, blacks: 0,
  curve: { rgb: identityCurve(), red: identityCurve(), green: identityCurve(), blue: identityCurve() },
  hsl: { hue: zeros8(), saturation: zeros8(), luminance: zeros8() },
  // Bão hoà chung, vibrance, giữ sắc độ khi nén tông (sidecar cũ: 0 = như trước).
  saturation: 0, vibrance: 0, hue_preserve: 100,
  // Hiện diện, Color Grading, hiệu chỉnh màu máy (params.rs).
  texture: 0, clarity: 0, dehaze: 0,
  grading: {
    shadows: { hue: 0, saturation: 0, luminance: 0 }, midtones: { hue: 0, saturation: 0, luminance: 0 },
    highlights: { hue: 0, saturation: 0, luminance: 0 }, global: { hue: 0, saturation: 0, luminance: 0 },
    blending: 50, balance: 0,
  },
  vignette: { amount: 0, midpoint: 50, roundness: 0, feather: 50, highlights: 0 },
  grain: { amount: 0, size: 25, roughness: 50 },
  calibration: { shadow_tint: 0, red_hue: 0, red_saturation: 0, green_hue: 0, green_saturation: 0, blue_hue: 0, blue_saturation: 0 },
  // Làm nét (khớp params::SHARPEN_DEFAULT).
  sharpen: 40, sharpen_radius: 1, sharpen_masking: 0,
  lens_correction: false,
  // Cắt/xoay, ống kính, chi tiết (giảm nhiễu, demosaic).
  lens_distortion: true, lens_tca: true, lens_vignetting: true,
  lens_manual: { distortion: 0, vignetting: 0, vignetting_midpoint: 50 },
  defringe: { purple_amount: 0, purple_hue_lo: 280, purple_hue_hi: 340, green_amount: 0, green_hue_lo: 110, green_hue_hi: 170 },
  geometry: {
    rotate90: 0, flip_h: false, angle: 0, crop: { x: 0, y: 0, w: 1, h: 1 },
    perspective: { vertical: 0, horizontal: 0, aspect: 0, scale: 100, x_offset: 0, y_offset: 0, constrain: true },
  },
  nr_luma: 0, nr_chroma: 25, demosaic: 'rcd', highlight_reconstruction: true, profile: '',
  // Mặt nạ chỉnh cục bộ (xem masks.js).
  masks: [],
  // Vết xoá (xem spots.js).
  spots: [],
});
const LABELS = { exposure: 'Phơi sáng', temperature: 'Nhiệt độ', tint: 'Tint', contrast: 'Tương phản',
  highlights: 'Vùng sáng', shadows: 'Vùng tối', whites: 'Trắng', blacks: 'Đen', lens_correction: 'Ống kính' };

// Đọc/ghi tham số theo đường dẫn "a.b.0". Ghi theo kiểu bất biến (sao chép dọc đường dẫn).
function getParam(path, p = state.params) {
  return path.split('.').reduce((o, k) => (o == null ? o : o[k]), p);
}
function setParam(path, value) {
  // Thẳng ảnh: khung cắt phải co lại theo góc (xem setAngle).
  if (path === 'geometry.angle') { setAngle(value); return; }
  const keys = path.split('.');
  const put = (obj, i) => {
    const copy = Array.isArray(obj) ? obj.slice() : { ...obj };
    copy[keys[i]] = i === keys.length - 1 ? value : put(obj[keys[i]], i + 1);
    return copy;
  };
  state.params = put(state.params, 0);
}

const GEOMETRY_DEFAULT = DEFAULTS.geometry;
Object.assign(LABELS, {
  nr_luma: 'Giảm nhiễu', nr_chroma: 'Giảm nhiễu màu', demosaic: 'Demosaic',
  highlight_reconstruction: 'Khôi phục vùng cháy', profile: 'Hồ sơ màu',
  saturation: 'Bão hoà', vibrance: 'Vibrance', hue_preserve: 'Giữ sắc độ',
  texture: 'Texture', clarity: 'Clarity', dehaze: 'Dehaze',
  'grading.blending': 'Color Grading: hoà trộn', 'grading.balance': 'Color Grading: cân bằng',
  'calibration.shadow_tint': 'Tint vùng tối',
  sharpen: 'Độ nét', sharpen_radius: 'Bán kính làm nét', sharpen_masking: 'Che mép',
  lens_distortion: 'Méo hình', lens_tca: 'Quang sai màu', lens_vignetting: 'Tối góc',
});
const clone = (o) => JSON.parse(JSON.stringify(o));

// Nét cọ được coi là bất biến: mọi chỗ sửa đều tạo mảng/đối tượng mới (xem masks.js), nên các
// bản sao tham số (lịch sử, setMask) dùng chung mảng `strokes` thay vì sao chép từng điểm.
function cloneMask(m) {
  const { strokes, ...rest } = m;
  return { ...clone(rest), strokes: strokes || [] };
}
function snapshot(p) {
  const { masks, ...rest } = p;
  const out = clone(rest);
  if (masks) out.masks = masks.map(cloneMask);
  return out;
}

// Lịch sử gửi/nhận dạng nén (sidecar v5, rawka_engine::history): mỗi nét cọ một lần trong
// `strokes`, các bước trỏ tới nét theo chỉ số (`refs[i]` cho mặt nạ thứ i).
const strokeKeys = new WeakMap();
function strokeKey(s) {
  let k = strokeKeys.get(s);
  if (k === undefined) { k = JSON.stringify(s); strokeKeys.set(s, k); }
  return k;
}
function packHistory(history) {
  const strokes = [], index = new Map();
  const intern = (s) => {
    const k = strokeKey(s);
    let i = index.get(k);
    if (i === undefined) { i = strokes.length; strokes.push(s); index.set(k, i); }
    return i;
  };
  const entries = history.map(({ label, params }) => {
    const ms = params.masks || [];
    if (!ms.some((m) => m.strokes && m.strokes.length)) return { label, params };
    const refs = ms.map((m) => (m.strokes || []).map(intern));
    return { label, params: { ...params, masks: ms.map((m) => ({ ...m, strokes: [] })) }, refs };
  });
  return { strokes, entries };
}
function unpackHistory(h) {
  if (!h) return [];
  if (Array.isArray(h)) return h;
  const pool = h.strokes || [];
  return (h.entries || []).map(({ label, params, refs }) => {
    if (!refs || !refs.length) return { label, params };
    const masks = (params.masks || []).map((m, i) =>
      (refs[i] ? { ...m, strokes: refs[i].map((k) => pool[k]).filter(Boolean) } : m));
    return { label, params: { ...params, masks } };
  });
}

const state = {
  info: null,
  params: { ...DEFAULTS },
  showBefore: false,
  compare: 'off', // 'off' | 'split' (chia đôi) | 'side' (cạnh nhau)
  split: 0.5,     // vị trí vạch chia (tỉ lệ bề rộng vùng xem)
  rendering: false,
  dirty: false,
  history: [],
  histIndex: 0,
  recent: [],
  cropMode: false,
  presets: [],
  saveTimer: null,
};

const $ = (id) => document.getElementById(id);
const canvas = $('canvas');
const ctx = canvas.getContext('2d');

// ---------- Thanh trượt ----------
// Thanh trượt HSL: 3 nhóm × 8 dải, sinh tự động.
(function buildHslSliders() {
  const box = $('hsl-sliders');
  for (const [tab, tabLabel] of Object.entries(HSL_TABS)) {
    const group = document.createElement('div');
    group.className = 'hsl-group' + (tab === 'hue' ? '' : ' hidden');
    group.dataset.tab = tab;
    HSL_BANDS.forEach((b, i) => {
      const prev = HSL_BANDS[(i + 7) % 8].color, next = HSL_BANDS[(i + 1) % 8].color;
      const track = {
        hue: `linear-gradient(90deg, ${prev}, ${b.color}, ${next})`,
        saturation: `linear-gradient(90deg, #808080, ${b.color})`,
        luminance: `linear-gradient(90deg, #111, ${b.color}, #fafafa)`,
      }[tab];
      const d = document.createElement('div');
      d.className = 'slider grad compact';
      Object.assign(d.dataset, { key: `hsl.${tab}.${i}`, min: -100, max: 100, step: 1, label: b.name,
        history: `${tabLabel} ${b.name.toLowerCase()}` });
      d.style.setProperty('--track', track);
      group.appendChild(d);
    });
    box.appendChild(group);
  }
})();

const sliders = {};
for (const el of document.querySelectorAll('.slider')) {
  const key = el.dataset.key;
  if (el.dataset.class) el.classList.add(el.dataset.class);
  el.innerHTML = `<div class="row"><span>${el.dataset.label}</span><span class="value"></span></div>
    <input type="range" min="${el.dataset.min}" max="${el.dataset.max}" step="${el.dataset.step}" value="0" />`;
  const input = el.querySelector('input');
  const value = el.querySelector('.value');
  const unit = el.dataset.unit || '';
  const histLabel = el.dataset.history || LABELS[key] || el.dataset.label;
  const fmt = (v) => {
    const n = Number(v);
    if (key === 'temperature' && asShotKelvin()) return `${Math.round(tempToKelvin(n) / 10) * 10} K`;
    const decimals = el.dataset.step.includes('.') ? el.dataset.step.split('.')[1].length : 0;
    const s = decimals ? n.toFixed(Math.max(decimals, key === 'exposure' ? 2 : 1)) : String(Math.round(n));
    return (n > 0 && Number(el.dataset.min) < 0 ? '+' : '') + s + unit;
  };
  sliders[key] = {
    set(v) { input.value = v; value.textContent = fmt(v); },
    setRange(min, max) { input.min = min; input.max = max; this.min = min; this.max = max; },
    min: Number(el.dataset.min), max: Number(el.dataset.max), step: Number(el.dataset.step),
    commit() { commit(`${histLabel} ${fmt(getParam(key))}`); },
  };
  input.addEventListener('input', () => {
    setParam(key, Number(input.value));
    value.textContent = fmt(input.value);
    if (key === 'temperature' || key === 'tint') syncWbPreset();
    requestRender();
  });
  input.addEventListener('change', () => sliders[key].commit());
  // Nhấp đúp để đặt lại, giống Lightroom.
  el.addEventListener('dblclick', () => {
    setParam(key, getParam(key, DEFAULTS));
    sliders[key].set(getParam(key));
    requestRender();
    commit(`${histLabel} mặc định`);
  });
}

// ---------- Nhiệt độ màu tuyệt đối (Kelvin) ----------
// Tham số `temperature` là độ lệch mired so với nguồn sáng lúc chụp (pipeline::kelvin_to_temperature).
// Khi biết nhiệt độ lúc chụp, thanh trượt hiển thị Kelvin; kéo theo thang mired nên đều tay ở mọi K.
const TEMP_MIN = -440, TEMP_MAX = 110; // pipeline::TEMPERATURE_MIN/MAX
const KELVIN_MIN = 2000, KELVIN_MAX = 50000;
const asShotKelvin = () => (state.info && state.info.as_shot_kelvin) || 0;
const tempToKelvin = (t) => 1e6 / (1e6 / asShotKelvin() - t);
const kelvinToTemp = (k) => 1e6 / asShotKelvin() - 1e6 / k;

function syncTemperatureRange() {
  const s = sliders.temperature;
  if (asShotKelvin()) {
    s.setRange(Math.ceil(Math.max(TEMP_MIN, kelvinToTemp(KELVIN_MIN))), Math.floor(Math.min(TEMP_MAX, kelvinToTemp(KELVIN_MAX))));
  } else {
    s.setRange(-100, 100);
  }
  // Preset theo Kelvin chỉ có nghĩa khi biết nhiệt độ lúc chụp.
  for (const o of $('wb-preset').options) o.disabled = !asShotKelvin() && /^\d/.test(o.value);
  syncWbPreset();
}

// Chọn trong danh sách cân bằng trắng mục khớp với nhiệt độ/tint hiện tại.
function syncWbPreset() {
  const t = state.params.temperature, tint = state.params.tint;
  let v = 'custom';
  if (t === 0 && tint === 0) v = 'as_shot';
  else if (autoWb && autoWb.path === (state.info && state.info.path) && autoWb.temperature === t && autoWb.tint === tint) v = 'auto';
  else if (asShotKelvin() && tint === 0) {
    const o = [...$('wb-preset').options].find((o) => /^\d/.test(o.value) && Math.abs(kelvinToTemp(parseInt(o.value, 10)) - t) < 0.05);
    if (o) v = o.value;
  }
  $('wb-preset').value = v;
}

// ---------- Tự động ----------
// Engine ước lượng trên ảnh thu nhỏ (crates/rawka-engine/src/auto.rs); chỉ lấy các thanh được
// tự động từ kết quả, các thanh khác giữ giá trị hiện tại (người dùng có thể vừa kéo trong lúc chờ).
const AUTO_TONE_KEYS = ['exposure', 'contrast', 'highlights', 'shadows', 'whites', 'blacks'];
let autoBusy = false;

async function autoAdjust({ tone = false, wb = false }) {
  if (!state.info || autoBusy) return;
  autoBusy = true;
  const path = state.info.path;
  $('status-render').textContent = 'Đang tự động…';
  try {
    const r = await invoke('auto_adjust', { params: state.params, tone, wb });
    if (!state.info || state.info.path !== path) return;
    const keys = [...(wb ? ['temperature', 'tint'] : []), ...(tone ? AUTO_TONE_KEYS : [])];
    const next = { ...state.params };
    for (const k of keys) next[k] = r[k];
    state.params = next;
    if (wb) autoWb = { path, temperature: r.temperature, tint: r.tint };
    syncControls();
    requestRender();
    commit(tone && wb ? 'Tự động' : tone ? 'Tự động: tông' : 'Cân bằng trắng: Tự động');
    $('status-render').textContent = '';
  } catch (e) {
    showError('Không tự động được', e);
    syncWbPreset();
  } finally {
    autoBusy = false;
  }
}

$('btn-auto-tone').onclick = () => autoAdjust({ tone: true });

$('wb-preset').onchange = (e) => {
  const v = e.target.value;
  if (v === 'custom') { syncTemperatureRange(); return; }
  if (v === 'auto') { autoAdjust({ wb: true }); return; }
  const t = v === 'as_shot' ? 0 : kelvinToTemp(parseInt(v, 10));
  state.params.temperature = Math.max(sliders.temperature.min, Math.min(sliders.temperature.max, t));
  state.params.tint = 0;
  sliders.temperature.set(state.params.temperature);
  sliders.tint.set(0);
  requestRender();
  commit(`Cân bằng trắng: ${e.target.selectedOptions[0].textContent}`);
};

// Nhấp vào giá trị nhiệt độ để gõ Kelvin.
(() => {
  const el = document.querySelector('.slider[data-key="temperature"] .value');
  el.title = 'Nhấp để nhập nhiệt độ (K)';
  el.style.cursor = 'text';
  el.addEventListener('click', () => {
    if (!asShotKelvin() || el.querySelector('input')) return;
    const inp = document.createElement('input');
    Object.assign(inp, { type: 'number', min: KELVIN_MIN, max: KELVIN_MAX, step: 50, value: Math.round(tempToKelvin(state.params.temperature)) });
    inp.style.width = '64px';
    el.textContent = '';
    el.appendChild(inp);
    inp.focus();
    inp.select();
    let done = false;
    const finish = (apply) => {
      if (done) return;
      done = true;
      const k = Number(inp.value);
      if (apply && k >= KELVIN_MIN && k <= KELVIN_MAX) {
        const t = kelvinToTemp(k);
        state.params.temperature = Math.max(sliders.temperature.min, Math.min(sliders.temperature.max, t));
        requestRender();
        sliders.temperature.commit();
      }
      sliders.temperature.set(state.params.temperature);
      syncTemperatureRange();
    };
    inp.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Enter') finish(true);
      else if (e.key === 'Escape') finish(false);
    });
    inp.addEventListener('blur', () => finish(true));
  });
})();

function syncControls() {
  syncTemperatureRange();
  for (const k of Object.keys(sliders)) sliders[k].set(getParam(k) ?? 0);
  $('lens').checked = !!state.params.lens_correction;
  if (typeof syncSpots === 'function') syncSpots();
  drawCurve();
  syncDetailControls();
  if (typeof syncMasks === 'function') syncMasks();
  if (typeof syncGrading === 'function') syncGrading();
}

// ---------- Kết xuất xem trước ----------
function requestRender() {
  if (!state.info) return;
  if (state.rendering) { state.dirty = true; return; }
  render();
}

async function render() {
  state.rendering = true;
  state.dirty = false;
  const t0 = performance.now();
  try {
    const params = renderParams();
    const buf = await invoke('render_preview', { params, overlay: maskOverlayIndex() });
    const dv = new DataView(buf);
    const w = dv.getUint32(0, true), h = dv.getUint32(4, true);
    const pixels = new Uint8ClampedArray(buf, 8, w * h * 4);
    const resized = canvas.width !== w || canvas.height !== h;
    if (resized) { canvas.width = w; canvas.height = h; }
    updateHistogram(pixels);
    if (histo.clipView) paintClipping(pixels);
    ctx.putImageData(new ImageData(pixels, w, h), 0, 0);
    const [ow, oh] = outputDims(params);
    const dimsChanged = ow !== view.outW || oh !== view.outH;
    view.outW = ow; view.outH = oh;
    if (dimsChanged || view.needsFit) fitView(); else applyView();
    drawNavigator();
    $('status-render').textContent = `Xem trước ${w}×${h} · ${Math.round(performance.now() - t0)} ms`;
    if (resized) canvas.style.display = 'block';
    // Lớp chi tiết đang hiện là của tham số cũ: ẩn để thấy ngay ảnh xem trước mới, và chỉ
    // kết xuất lại khi người dùng ngừng chỉnh. render_region chạy trên CPU và giữ khoá engine,
    // nên chạy nó sau mỗi khung sẽ làm khung xem trước kế tiếp phải chờ (giật khi phóng to).
    hideDetail();
    scheduleDetail(DETAIL_IDLE_MS);
    if (state.compare !== 'off') renderBefore();
  } catch (e) {
    showError('Lỗi xem trước', e);
  } finally {
    state.rendering = false;
    if (state.dirty) requestAnimationFrame(render);
  }
}

// ---------- Histogram trực tiếp ----------
// Tính từ đúng ảnh xem trước vừa kết xuất (sRGB 8-bit), vẽ lại mỗi lần kéo thanh trượt.
// Kéo ngang trên histogram để chỉnh vùng tông dưới con trỏ (Đen / Vùng tối / Phơi sáng / Vùng sáng / Trắng).
const histo = {
  bins: null, luma: null, clipLo: 0, clipHi: 0, clipView: false,
  hoverZone: null, drag: null,
};
const HISTO_ZONES = [
  { key: 'blacks', from: 0, to: 0.12 },
  { key: 'shadows', from: 0.12, to: 0.38 },
  { key: 'exposure', from: 0.38, to: 0.62 },
  { key: 'highlights', from: 0.62, to: 0.88 },
  { key: 'whites', from: 0.88, to: 1 },
];
const CLIP_WARN = 0.001; // > 0,1% điểm ảnh bị cắt thì bật cảnh báo

function updateHistogram(px) {
  const bins = [new Uint32Array(256), new Uint32Array(256), new Uint32Array(256)];
  const luma = new Uint32Array(256);
  const step = Math.max(1, Math.floor(px.length / 4 / 250000)) * 4;
  let n = 0, lo = 0, hi = 0;
  for (let i = 0; i < px.length; i += step) {
    const r = px[i], g = px[i + 1], b = px[i + 2];
    bins[0][r]++; bins[1][g]++; bins[2][b]++;
    luma[(r * 54 + g * 183 + b * 19) >> 8]++;
    if (r <= 1 && g <= 1 && b <= 1) lo++;
    if (r === 255 || g === 255 || b === 255) hi++;
    n++;
  }
  Object.assign(histo, { bins, luma, clipLo: lo / n, clipHi: hi / n });
  drawHistogram();
  drawCurve();
}

function drawHistogram() {
  const c = $('histogram'), g = c.getContext('2d');
  const W = c.width, H = c.height;
  g.clearRect(0, 0, W, H);
  // Lưới 1/4.
  g.strokeStyle = 'rgba(255,255,255,.06)';
  g.lineWidth = 1;
  for (let i = 1; i < 4; i++) { g.beginPath(); g.moveTo((i * W) / 4, 0); g.lineTo((i * W) / 4, H); g.stroke(); }
  // Vùng tông đang trỏ.
  if (histo.hoverZone) {
    const z = histo.hoverZone;
    g.fillStyle = 'rgba(255,255,255,.07)';
    g.fillRect(z.from * W, 0, (z.to - z.from) * W, H);
  }
  if (!histo.bins) return;
  let max = 1;
  for (const b of histo.bins) for (let i = 2; i < 254; i++) max = Math.max(max, b[i]);
  const yOf = (v) => H - Math.min(1, v / max) * (H - 6);
  const area = (b, color) => {
    g.fillStyle = color;
    g.beginPath();
    g.moveTo(0, H);
    for (let i = 0; i < 256; i++) g.lineTo((i / 255) * W, yOf(b[i]));
    g.lineTo(W, H);
    g.fill();
  };
  g.globalCompositeOperation = 'lighter';
  ['rgba(210,55,55,.7)', 'rgba(55,185,75,.7)', 'rgba(65,105,225,.7)'].forEach((col, ch) => area(histo.bins[ch], col));
  g.globalCompositeOperation = 'source-over';
  // Đường độ sáng.
  g.strokeStyle = 'rgba(235,235,240,.55)';
  g.lineWidth = 1.5;
  g.beginPath();
  for (let i = 0; i < 256; i++) g[i ? 'lineTo' : 'moveTo']((i / 255) * W, yOf(histo.luma[i]));
  g.stroke();

  $('clip-shadows').classList.toggle('on', histo.clipLo > CLIP_WARN);
  $('clip-highlights').classList.toggle('on', histo.clipHi > CLIP_WARN);
  for (const b of [$('clip-shadows'), $('clip-highlights')]) b.classList.toggle('active', histo.clipView);
  const pct = (v) => (v * 100).toFixed(v < 0.01 ? 2 : 1) + '%';
  $('histo-clip').textContent = histo.clipLo > CLIP_WARN || histo.clipHi > CLIP_WARN
    ? `cắt: tối ${pct(histo.clipLo)} · sáng ${pct(histo.clipHi)}` : '';
}

// Tô vùng bị cắt ngay trên ảnh xem trước: xanh = mất chi tiết tối, đỏ = cháy sáng.
function paintClipping(px) {
  for (let i = 0; i < px.length; i += 4) {
    const r = px[i], g = px[i + 1], b = px[i + 2];
    if (r === 255 || g === 255 || b === 255) { px[i] = 255; px[i + 1] = 30; px[i + 2] = 30; }
    else if (r <= 1 && g <= 1 && b <= 1) { px[i] = 30; px[i + 1] = 90; px[i + 2] = 255; }
  }
}

function setClipView(on) {
  histo.clipView = on;
  drawHistogram();
  requestRender();
}
$('clip-shadows').onclick = () => setClipView(!histo.clipView);
$('clip-highlights').onclick = () => setClipView(!histo.clipView);

function zoneLabel(z) {
  const v = getParam(z.key);
  const s = z.key === 'exposure' ? `${v > 0 ? '+' : ''}${Number(v).toFixed(2)} EV` : `${v > 0 ? '+' : ''}${Math.round(v)}`;
  return `${LABELS[z.key]} ${s}`;
}

(function histogramDrag() {
  const c = $('histogram');
  const zoneAt = (e) => {
    const r = c.getBoundingClientRect();
    const x = (e.clientX - r.left) / r.width;
    return HISTO_ZONES.find((z) => x >= z.from && x < z.to) || HISTO_ZONES[HISTO_ZONES.length - 1];
  };
  c.addEventListener('pointermove', (e) => {
    if (histo.drag) {
      const d = histo.drag, s = sliders[d.zone.key];
      const r = c.getBoundingClientRect();
      const range = s.max - s.min;
      let v = d.start + ((e.clientX - d.x) / r.width) * range * 0.8;
      v = Math.min(s.max, Math.max(s.min, Math.round(v / s.step) * s.step));
      if (v !== getParam(d.zone.key)) {
        setParam(d.zone.key, v);
        s.set(v);
        requestRender();
      }
    } else {
      histo.hoverZone = state.info ? zoneAt(e) : null;
      drawHistogram();
    }
    $('histo-zone').textContent = histo.hoverZone ? zoneLabel(histo.hoverZone) : '\u00a0';
  });
  c.addEventListener('pointerleave', () => {
    if (histo.drag) return;
    histo.hoverZone = null;
    $('histo-zone').textContent = '\u00a0';
    drawHistogram();
  });
  c.addEventListener('pointerdown', (e) => {
    if (!state.info || e.button !== 0) return;
    const zone = zoneAt(e);
    histo.hoverZone = zone;
    histo.drag = { zone, x: e.clientX, start: getParam(zone.key) };
    c.setPointerCapture(e.pointerId);
  });
  const end = () => {
    if (!histo.drag) return;
    const { zone, start } = histo.drag;
    histo.drag = null;
    if (getParam(zone.key) !== start) sliders[zone.key].commit();
  };
  c.addEventListener('pointerup', end);
  c.addEventListener('pointercancel', end);
  c.addEventListener('dblclick', (e) => {
    if (!state.info) return;
    const z = zoneAt(e);
    setParam(z.key, getParam(z.key, DEFAULTS));
    sliders[z.key].set(getParam(z.key));
    requestRender();
    commit(`${LABELS[z.key]} mặc định`);
  });
})();

// ---------- Đường cong tông ----------
// Toạ độ 0..1 theo thang cảm nhận (khớp pipeline.rs: p = y^(1/2.2)). Nội suy spline đơn điệu
// Fritsch–Carlson, cùng thuật toán với MonotoneSpline trong Rust.
const curveUi = { ch: 'rgb', drag: null, hover: null };
const CURVE_COLORS = { rgb: '#e6e6ea', red: '#e05050', green: '#4cc060', blue: '#5a8af0' };
const CURVE_NAMES = { rgb: 'RGB', red: 'đỏ', green: 'lục', blue: 'lam' };
const CURVE_MAX_POINTS = 16;

function monotoneSpline(pts) {
  const n = pts.length, xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
  const d = [];
  for (let i = 0; i < n - 1; i++) d.push((ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]));
  const m = new Array(n).fill(0);
  m[0] = d[0]; m[n - 1] = d[n - 2];
  for (let i = 1; i < n - 1; i++) m[i] = d[i - 1] * d[i] <= 0 ? 0 : (d[i - 1] + d[i]) / 2;
  for (let i = 0; i < n - 1; i++) {
    if (d[i] === 0) { m[i] = 0; m[i + 1] = 0; continue; }
    const a = m[i] / d[i], b = m[i + 1] / d[i], s = a * a + b * b;
    if (s > 9) { const t = 3 / Math.sqrt(s); m[i] = t * a * d[i]; m[i + 1] = t * b * d[i]; }
  }
  return (x) => {
    x = Math.min(1, Math.max(0, x));
    let i = 0;
    while (i < n - 2 && x >= xs[i + 1]) i++;
    const h = xs[i + 1] - xs[i], t = (x - xs[i]) / h, t2 = t * t, t3 = t2 * t;
    const y = (2 * t3 - 3 * t2 + 1) * ys[i] + (t3 - 2 * t2 + t) * h * m[i] + (-2 * t3 + 3 * t2) * ys[i + 1] + (t3 - t2) * h * m[i + 1];
    return Math.min(1, Math.max(0, y));
  };
}

const curvePoints = () => getParam(`curve.${curveUi.ch}`) || identityCurve();

function drawCurve() {
  const c = $('curve'), g = c.getContext('2d');
  const W = c.width, H = c.height, pad = 8;
  const X = (x) => pad + x * (W - 2 * pad), Y = (y) => H - pad - y * (H - 2 * pad);
  g.clearRect(0, 0, W, H);
  // Histogram nền của kênh đang chọn.
  if (histo.bins) {
    const b = { rgb: histo.luma, red: histo.bins[0], green: histo.bins[1], blue: histo.bins[2] }[curveUi.ch];
    let max = 1;
    for (let i = 2; i < 254; i++) max = Math.max(max, b[i]);
    g.fillStyle = 'rgba(255,255,255,.07)';
    g.beginPath();
    g.moveTo(X(0), Y(0));
    for (let i = 0; i < 256; i++) g.lineTo(X(i / 255), Y(Math.min(1, b[i] / max) * 0.9));
    g.lineTo(X(1), Y(0));
    g.fill();
  }
  g.strokeStyle = 'rgba(255,255,255,.08)';
  g.lineWidth = 1;
  for (let i = 0; i <= 4; i++) {
    g.beginPath(); g.moveTo(X(i / 4), Y(0)); g.lineTo(X(i / 4), Y(1)); g.stroke();
    g.beginPath(); g.moveTo(X(0), Y(i / 4)); g.lineTo(X(1), Y(i / 4)); g.stroke();
  }
  g.strokeStyle = 'rgba(255,255,255,.18)';
  g.setLineDash([6, 6]);
  g.beginPath(); g.moveTo(X(0), Y(0)); g.lineTo(X(1), Y(1)); g.stroke();
  g.setLineDash([]);
  // Đường cong của các kênh khác vẽ mờ phía sau.
  for (const ch of Object.keys(CURVE_COLORS)) {
    const pts = getParam(`curve.${ch}`);
    if (ch === curveUi.ch || !pts || (pts.length === 2 && pts[0][1] === 0 && pts[1][1] === 1)) continue;
    const f = monotoneSpline(pts);
    g.strokeStyle = CURVE_COLORS[ch] + '55';
    g.lineWidth = 2;
    g.beginPath();
    for (let i = 0; i <= 128; i++) g[i ? 'lineTo' : 'moveTo'](X(i / 128), Y(f(i / 128)));
    g.stroke();
  }
  const pts = curvePoints(), f = monotoneSpline(pts);
  g.strokeStyle = CURVE_COLORS[curveUi.ch];
  g.lineWidth = 3;
  g.beginPath();
  for (let i = 0; i <= 256; i++) g[i ? 'lineTo' : 'moveTo'](X(i / 256), Y(f(i / 256)));
  g.stroke();
  pts.forEach((p, i) => {
    const hot = curveUi.drag ? curveUi.drag.i === i : curveUi.hover === i;
    g.fillStyle = hot ? '#e8a33d' : '#1b1b1d';
    g.strokeStyle = CURVE_COLORS[curveUi.ch];
    g.lineWidth = 2.5;
    g.beginPath(); g.arc(X(p[0]), Y(p[1]), hot ? 9 : 7, 0, Math.PI * 2); g.fill(); g.stroke();
  });
}

(function curveEditor() {
  const c = $('curve');
  const pad = 8;
  const toUnit = (e) => {
    const r = c.getBoundingClientRect();
    const sx = c.width / r.width, sy = c.height / r.height;
    return [((e.clientX - r.left) * sx - pad) / (c.width - 2 * pad), 1 - ((e.clientY - r.top) * sy - pad) / (c.height - 2 * pad)];
  };
  const hit = (u) => {
    const r = c.getBoundingClientRect();
    const tol = 12 / Math.min(r.width, r.height);
    let best = -1, bestD = tol;
    curvePoints().forEach((p, i) => {
      const d = Math.hypot(p[0] - u[0], p[1] - u[1]);
      if (d < bestD) { best = i; bestD = d; }
    });
    return best;
  };
  const setPoints = (pts) => { setParam(`curve.${curveUi.ch}`, pts); drawCurve(); requestRender(); };
  const readout = (p) => {
    $('curve-readout').textContent = p
      ? `Vào ${Math.round(p[0] * 100)}% → Ra ${Math.round(p[1] * 100)}%`
      : 'Nhấp để thêm điểm, kéo để uốn, nhấp đúp để xoá điểm.';
  };

  c.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    const u = toUnit(e);
    const before = JSON.stringify(curvePoints());
    let pts = curvePoints().map((p) => p.slice());
    let i = hit(u);
    if (i < 0) {
      if (pts.length >= CURVE_MAX_POINTS) return;
      const x = Math.min(0.99, Math.max(0.01, u[0]));
      if (pts.some((p) => Math.abs(p[0] - x) < 0.02)) return;
      // Điểm mới đặt đúng lên đường cong hiện tại để ảnh không nhảy.
      const y = monotoneSpline(pts)(x);
      pts.push([x, y]);
      pts.sort((a, b) => a[0] - b[0]);
      i = pts.findIndex((p) => p[0] === x);
      setPoints(pts);
    }
    curveUi.drag = { i, before };
    c.setPointerCapture(e.pointerId);
    drawCurve();
  });
  c.addEventListener('pointermove', (e) => {
    const u = toUnit(e);
    if (!curveUi.drag) {
      const h = hit(u);
      if (h !== curveUi.hover) { curveUi.hover = h; drawCurve(); }
      c.style.cursor = h >= 0 ? 'grab' : 'crosshair';
      readout(h >= 0 ? curvePoints()[h] : (u[0] >= 0 && u[0] <= 1 ? [u[0], monotoneSpline(curvePoints())(u[0])] : null));
      return;
    }
    const pts = curvePoints().map((p) => p.slice());
    const { i } = curveUi.drag;
    const last = pts.length - 1;
    let x = u[0];
    if (i === 0) x = 0;
    else if (i === last) x = 1;
    else x = Math.min(pts[i + 1][0] - 0.02, Math.max(pts[i - 1][0] + 0.02, x));
    const y = Math.min(1, Math.max(0, u[1]));
    pts[i] = [x, y];
    readout(pts[i]);
    setPoints(pts);
  });
  const end = () => {
    if (!curveUi.drag) return;
    const changed = curveUi.drag.before !== JSON.stringify(curvePoints());
    curveUi.drag = null;
    drawCurve();
    if (changed) commit(`Đường cong ${CURVE_NAMES[curveUi.ch]}`);
  };
  c.addEventListener('pointerup', end);
  c.addEventListener('pointercancel', end);
  c.addEventListener('pointerleave', () => { if (!curveUi.drag) { curveUi.hover = null; readout(null); drawCurve(); } });
  c.addEventListener('dblclick', (e) => {
    const i = hit(toUnit(e));
    const pts = curvePoints();
    if (i <= 0 || i >= pts.length - 1) return; // không xoá hai điểm đầu/cuối
    setPoints(pts.filter((_, k) => k !== i));
    commit(`Đường cong ${CURVE_NAMES[curveUi.ch]}: xoá điểm`);
  });

  for (const b of document.querySelectorAll('#curve-tabs button')) {
    b.onclick = () => {
      curveUi.ch = b.dataset.ch;
      for (const o of document.querySelectorAll('#curve-tabs button')) o.classList.toggle('active', o === b);
      drawCurve();
    };
  }
  $('curve-reset').onclick = () => {
    setPoints(identityCurve());
    commit(`Đường cong ${CURVE_NAMES[curveUi.ch]} mặc định`);
  };
})();

// ---------- HSL ----------
for (const b of document.querySelectorAll('#hsl-tabs button')) {
  b.onclick = () => {
    for (const o of document.querySelectorAll('#hsl-tabs button')) o.classList.toggle('active', o === b);
    for (const g of document.querySelectorAll('.hsl-group')) g.classList.toggle('hidden', g.dataset.tab !== b.dataset.tab);
  };
}
$('hsl-reset').onclick = () => {
  state.params = { ...state.params, hsl: DEFAULTS.hsl };
  syncControls();
  requestRender();
  commit('HSL mặc định');
};

function drawNavigator() {
  const n = $('navigator'), g = n.getContext('2d');
  if (!canvas.width) return;
  const s = Math.min(n.width / canvas.width, n.height / canvas.height);
  const w = canvas.width * s, h = canvas.height * s;
  const ox = (n.width - w) / 2, oy = (n.height - h) / 2;
  g.clearRect(0, 0, n.width, n.height);
  g.drawImage(canvas, ox, oy, w, h);
  // Khung vùng đang nhìn thấy (khi đã phóng to).
  // (toạ độ vùng xem tính theo điểm ảnh gốc, quy về điểm ảnh xem trước bằng k)
  if (!view.fit && view.outW) {
    const r = viewer.getBoundingClientRect();
    const k = canvas.width / view.outW;
    const x0 = Math.max(0, -view.tx / view.scale) * k, y0 = Math.max(0, -view.ty / view.scale) * k;
    const x1 = Math.min(canvas.width, ((r.width - view.tx) / view.scale) * k);
    const y1 = Math.min(canvas.height, ((r.height - view.ty) / view.scale) * k);
    if (x1 > x0 && y1 > y0) {
      g.strokeStyle = '#e8a33d';
      g.lineWidth = 1.5;
      g.strokeRect(ox + x0 * s, oy + y0 * s, (x1 - x0) * s, (y1 - y0) * s);
    }
  }
}

// ---------- Vùng xem: vừa khung, zoom, kéo, chi tiết 100% ----------
// Toạ độ ảnh = điểm ảnh gốc của ảnh đầu ra (sau cắt/xoay), kích thước view.outW × view.outH.
// view.scale = điểm CSS trên một điểm ảnh gốc; 100% nghĩa là một điểm ảnh gốc trên một điểm
// thiết bị (màn hình HiDPI: scale = 1 / devicePixelRatio).
// Ảnh xem trước (#canvas, cạnh dài ≤ 2048) được kéo giãn bằng transform; khi phóng to quá độ
// phân giải của nó, #detail phủ lên vùng đang nhìn thấy một bản kết xuất từ ảnh gốc.
const viewer = $('viewer');
const detail = $('detail');
const dctx = detail.getContext('2d');
const view = { scale: 1, tx: 0, ty: 0, fit: true, needsFit: true, outW: 0, outH: 0 };
const MARGIN = 24;
const MAX_ZOOM = 8; // theo điểm thiết bị
const dpr = () => window.devicePixelRatio || 1;

// Giống geometry::output_dims bên Rust.
function outputDims(params) {
  if (!state.info) return [0, 0];
  const g = params.geometry || GEOMETRY_DEFAULT;
  const odd = (g.rotate90 % 2) === 1;
  const W = odd ? state.info.height : state.info.width, H = odd ? state.info.width : state.info.height;
  const c = g.crop || GEOMETRY_DEFAULT.crop;
  return [Math.min(W, Math.max(1, Math.round(c.w * W))), Math.min(H, Math.max(1, Math.round(c.h * H)))];
}

// Mặt nạ đang tô lớp phủ (masks.js nạp sau main.js).
const maskOverlayIndex = () => (typeof maskOverlay === 'function' ? maskOverlay() : null);

// Tuỳ chọn giải mã của ảnh đang mở: giữ nguyên khi xem "trước"/đặt lại, để khỏi giải mã lại.
const decodeParams = () => ({
  demosaic: state.params.demosaic,
  highlight_reconstruction: !!state.params.highlight_reconstruction,
  profile: state.params.profile || '',
});

// Tham số gửi đi kết xuất: "trước" giữ hình học để khung không nhảy; chế độ cắt hiện cả khung.
function renderParams() {
  let p = state.showBefore
    ? { ...DEFAULTS, geometry: state.params.geometry, ...decodeParams() }
    : state.params;
  if (state.cropMode) p = { ...p, geometry: { ...p.geometry, crop: { x: 0, y: 0, w: 1, h: 1 } } };
  return p;
}

// Chế độ cạnh nhau: ảnh "sau" nằm ở nửa phải; view.tx vẫn tính theo toàn vùng xem.
const sideBySide = () => state.compare === 'side' && !!state.info;
function viewArea() {
  const r = viewer.getBoundingClientRect();
  return sideBySide() ? { x: r.width / 2, w: r.width / 2, h: r.height } : { x: 0, w: r.width, h: r.height };
}

function fitScale() {
  const a = viewArea();
  if (!view.outW || !view.outH) return 1;
  return Math.min((a.w - 2 * MARGIN) / view.outW, (a.h - 2 * MARGIN) / view.outH);
}

function applyView() {
  if (!canvas.width || !view.outW) return;
  const k = view.scale * view.outW / canvas.width; // điểm CSS trên một điểm ảnh xem trước
  canvas.style.transform = `translate(${view.tx}px, ${view.ty}px) scale(${k})`;
  // Phóng to quá 100% thì hiện điểm ảnh rõ nét thay vì nhoè.
  const pix = view.scale * dpr() > 1.5 ? 'pixelated' : 'auto';
  canvas.style.imageRendering = pix;
  detail.style.imageRendering = pix;
  placeDetail();
  $('zoom-label').textContent = `${Math.round(view.scale * dpr() * 100)}%`;
  drawNavigator();
  if (state.cropMode) placeCropBox();
  if (typeof drawMaskOverlay === 'function') drawMaskOverlay();
  if (typeof drawSpots === 'function') drawSpots();
  placeCompare();
}

function fitView() {
  const a = viewArea();
  view.scale = Math.max(0.005, fitScale());
  view.tx = a.x + (a.w - view.outW * view.scale) / 2;
  view.ty = (a.h - view.outH * view.scale) / 2;
  view.fit = true;
  view.needsFit = false;
  applyView();
  scheduleDetail();
}

// Không cho ảnh trôi hẳn ra ngoài: luôn giữ lại ít nhất 1/4 vùng xem.
function clampPan() {
  const a = viewArea();
  const w = view.outW * view.scale, h = view.outH * view.scale;
  const keepX = Math.min(w, a.w / 4), keepY = Math.min(h, a.h / 4);
  view.tx = Math.min(a.x + a.w - keepX, Math.max(a.x + keepX - w, view.tx));
  view.ty = Math.min(a.h - keepY, Math.max(keepY - h, view.ty));
}

// Zoom quanh điểm (mx, my) tính theo toạ độ trong #viewer.
function zoomAt(newScale, mx, my) {
  const minScale = Math.min(fitScale(), 1) * 0.5;
  newScale = Math.min(MAX_ZOOM / dpr(), Math.max(minScale, newScale));
  const k = newScale / view.scale;
  view.tx = mx - (mx - view.tx) * k;
  view.ty = my - (my - view.ty) * k;
  view.scale = newScale;
  view.fit = false;
  clampPan();
  applyView();
  scheduleDetail();
}

function zoomCenter(newScale) {
  const a = viewArea();
  zoomAt(newScale, a.x + a.w / 2, a.h / 2);
}
const zoom100 = () => 1 / dpr();

// ----- Lớp chi tiết từ ảnh gốc -----
// detailState: vùng đang vẽ trên #detail (toạ độ ảnh gốc) và mật độ s (điểm kết quả / điểm gốc).
const detailState = { x: 0, y: 0, s: 1, visible: false, seq: 0, timer: null, busy: false, again: false };
// Thời gian ngừng chỉnh trước khi kết xuất lại lớp chi tiết.
const DETAIL_IDLE_MS = 200;

function placeDetail() {
  if (!detailState.visible) return;
  const k = view.scale / detailState.s;
  const x = view.tx + detailState.x * view.scale, y = view.ty + detailState.y * view.scale;
  detail.style.transform = `translate(${x}px, ${y}px) scale(${k})`;
}

function hideDetail() {
  detailState.seq++; // bỏ kết quả của lần kết xuất đang chạy (nếu có)
  detailState.visible = false;
  detail.style.display = 'none';
}

// Cần lớp chi tiết khi màn hình hiển thị dày hơn ảnh xem trước.
function wantDetail() {
  if (!state.info || state.cropMode || !canvas.width || !view.outW) return false;
  return view.scale * dpr() > (canvas.width / view.outW) * 1.15;
}

function scheduleDetail(delay = 140) {
  clearTimeout(detailState.timer);
  if (!wantDetail()) { hideDetail(); return; }
  detailState.timer = setTimeout(renderDetail, delay);
}

async function renderDetail() {
  if (!wantDetail()) { hideDetail(); return; }
  if (detailState.busy) { detailState.again = true; return; }
  // Xem trước vẫn đang chạy (đang kéo thanh trượt): đợi thêm.
  if (state.rendering || state.dirty) { scheduleDetail(DETAIL_IDLE_MS); return; }
  const r = viewer.getBoundingClientRect();
  const s = Math.min(1, view.scale * dpr());
  // Vùng nhìn thấy (toạ độ ảnh gốc), làm tròn theo lưới 16 điểm để tận dụng cache.
  const snap = (v, f) => f(v / 16) * 16;
  const x0 = Math.max(0, snap(-view.tx / view.scale, Math.floor));
  const y0 = Math.max(0, snap(-view.ty / view.scale, Math.floor));
  const x1 = Math.min(view.outW, snap((r.width - view.tx) / view.scale, Math.ceil));
  const y1 = Math.min(view.outH, snap((r.height - view.ty) / view.scale, Math.ceil));
  if (x1 <= x0 || y1 <= y0) { hideDetail(); return; }
  const w = Math.max(1, Math.round((x1 - x0) * s)), h = Math.max(1, Math.round((y1 - y0) * s));
  const seq = ++detailState.seq;
  detailState.busy = true;
  const t0 = performance.now();
  try {
    const buf = await invoke('render_region', { params: renderParams(), x: x0, y: y0, w, h, scale: s, overlay: maskOverlayIndex() });
    if (seq !== detailState.seq || !wantDetail()) return;
    const dv = new DataView(buf);
    const bw = dv.getUint32(0, true), bh = dv.getUint32(4, true);
    detail.width = bw; detail.height = bh;
    dctx.putImageData(new ImageData(new Uint8ClampedArray(buf, 8, bw * bh * 4), bw, bh), 0, 0);
    Object.assign(detailState, { x: x0, y: y0, s, visible: true });
    detail.style.display = 'block';
    placeDetail();
    $('status-render').textContent = `Chi tiết ${bw}×${bh} từ ảnh gốc · ${Math.round(performance.now() - t0)} ms`;
  } catch (e) {
    showError('Lỗi kết xuất chi tiết', e);
  } finally {
    detailState.busy = false;
    if (detailState.again) { detailState.again = false; scheduleDetail(0); }
  }
}

// Cuộn chuột = zoom. Pinch trên touchpad cũng đến dưới dạng wheel + ctrlKey.
viewer.addEventListener('wheel', (e) => {
  if (!state.info) return;
  e.preventDefault();
  const r = viewer.getBoundingClientRect();
  const speed = e.ctrlKey ? 0.01 : 0.0015;
  let mx = e.clientX - r.left;
  if (sideBySide() && mx < r.width / 2) mx += r.width / 2;
  zoomAt(view.scale * Math.exp(-e.deltaY * speed), mx, e.clientY - r.top);
}, { passive: false });

// Kéo để di chuyển (trên ảnh xem trước hoặc lớp chi tiết).
let drag = null;
const cmpPane = $('cmp-pane'), cmpCanvas = $('cmp-canvas');
for (const el of [canvas, detail, cmpPane]) {
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    drag = { x: e.clientX, y: e.clientY, tx: view.tx, ty: view.ty, el };
    el.setPointerCapture(e.pointerId);
    canvas.classList.add('dragging');
    detail.classList.add('dragging');
    cmpPane.classList.add('dragging');
  });
  el.addEventListener('pointermove', (e) => {
    if (!drag) return;
    view.tx = drag.tx + (e.clientX - drag.x);
    view.ty = drag.ty + (e.clientY - drag.y);
    view.fit = false;
    clampPan();
    applyView();
  });
  const endDrag = () => {
    if (!drag) return;
    drag = null;
    canvas.classList.remove('dragging');
    detail.classList.remove('dragging');
    cmpPane.classList.remove('dragging');
    scheduleDetail(0);
  };
  el.addEventListener('pointerup', endDrag);
  el.addEventListener('pointercancel', endDrag);
  // Nhấp đúp: chuyển giữa Vừa khung và 100% tại vị trí nhấp.
  el.addEventListener('dblclick', (e) => {
    if (!view.fit) return fitView();
    const r = viewer.getBoundingClientRect();
    let mx = e.clientX - r.left;
    if (sideBySide() && mx < r.width / 2) mx += r.width / 2;
    zoomAt(zoom100(), mx, e.clientY - r.top);
  });
}

// ---------- So sánh trước/sau ----------
// Ảnh "trước" (tham số mặc định, giữ hình học) kết xuất một lần vào #cmp-canvas, chỉ làm lại khi
// hình học hoặc tuỳ chọn giải mã đổi. Hai ảnh dùng chung zoom/vị trí.
const cmpCtx = cmpCanvas.getContext('2d');
const cmp = { key: null, busy: false };
const COMPARE_NAMES = { off: 'So sánh', split: 'Chia đôi', side: 'Cạnh nhau' };

const beforeParams = () => ({ ...DEFAULTS, geometry: state.params.geometry, ...decodeParams() });

function setCompare(mode) {
  if (!state.info) mode = 'off';
  if (mode !== 'off' && state.cropMode) setCropMode(false);
  const wasSide = sideBySide();
  state.compare = mode;
  const btn = $('btn-compare');
  btn.textContent = COMPARE_NAMES[mode];
  btn.classList.toggle('active', mode !== 'off');
  if (wasSide !== sideBySide()) fitView(); else applyView();
  if (mode !== 'off') renderBefore();
}

async function renderBefore() {
  if (state.compare === 'off' || !state.info || cmp.busy) return;
  const p = beforeParams();
  const key = JSON.stringify([state.info.path, p.geometry, decodeParams()]);
  if (key === cmp.key) return;
  cmp.busy = true;
  try {
    const buf = await invoke('render_preview', { params: p, overlay: null });
    const dv = new DataView(buf);
    const w = dv.getUint32(0, true), h = dv.getUint32(4, true);
    cmpCanvas.width = w; cmpCanvas.height = h;
    cmpCtx.putImageData(new ImageData(new Uint8ClampedArray(buf, 8, w * h * 4), w, h), 0, 0);
    cmp.key = key;
    placeCompare();
  } catch (e) {
    showError('Lỗi kết xuất ảnh trước', e);
  } finally {
    cmp.busy = false;
  }
  // Tham số đã đổi trong lúc chờ: làm lại cho đúng.
  if (state.compare !== 'off') {
    const again = JSON.stringify([state.info?.path, beforeParams().geometry, decodeParams()]) !== cmp.key;
    if (again) renderBefore();
  }
}

function placeCompare() {
  const on = state.compare !== 'off' && !!state.info && !state.cropMode && !!cmp.key && !!cmpCanvas.width;
  for (const id of ['cmp-pane', 'cmp-label-before', 'cmp-label-after']) $(id).classList.toggle('hidden', !on);
  $('cmp-divider').classList.toggle('hidden', !on || state.compare !== 'split');
  if (!on) return;
  const r = viewer.getBoundingClientRect();
  const side = state.compare === 'side';
  const paneW = side ? r.width / 2 : Math.round(state.split * r.width);
  cmpPane.style.width = `${paneW}px`;
  cmpPane.classList.toggle('side', side);
  const off = side ? r.width / 2 : 0;
  const k = view.scale * view.outW / cmpCanvas.width;
  cmpCanvas.style.transform = `translate(${view.tx - off}px, ${view.ty}px) scale(${k})`;
  cmpCanvas.style.imageRendering = canvas.style.imageRendering;
  $('cmp-divider').style.left = `${paneW}px`;
  $('cmp-label-after').style.left = `${(side ? r.width / 2 : paneW) + 12}px`;
}

$('btn-compare').onclick = () => setCompare({ off: 'split', split: 'side', side: 'off' }[state.compare]);
{
  const div = $('cmp-divider');
  let moving = false;
  div.addEventListener('pointerdown', (e) => { moving = true; div.setPointerCapture(e.pointerId); e.preventDefault(); });
  div.addEventListener('pointermove', (e) => {
    if (!moving) return;
    const r = viewer.getBoundingClientRect();
    state.split = Math.min(0.98, Math.max(0.02, (e.clientX - r.left) / r.width));
    placeCompare();
  });
  const end = () => { moving = false; };
  div.addEventListener('pointerup', end);
  div.addEventListener('pointercancel', end);
}

$('btn-fit').onclick = fitView;
$('btn-100').onclick = () => zoomCenter(zoom100());

// Đổi kích thước cửa sổ: giữ vừa khung nếu đang ở chế độ đó.
new ResizeObserver(() => {
  if (!view.outW) return;
  if (view.fit) fitView(); else { clampPan(); applyView(); scheduleDetail(); }
}).observe(viewer);

// ---------- Cắt & xoay ----------
// Khung cắt chuẩn hoá theo khung đã xoay 90°/lật (OW × OH điểm ảnh gốc). Khi xoay tinh, bốn góc
// khung cắt phải nằm trong ảnh: constrainCrop thu nhỏ/kéo khung về phía tâm nếu cần.
const cropBox = $('crop-box');
let cropBase = null; // khung cắt trước khi bắt đầu kéo thanh "Thẳng ảnh"

function orientedDims(g = state.params.geometry) {
  const odd = (g.rotate90 % 2) === 1;
  return odd ? [state.info.height, state.info.width] : [state.info.width, state.info.height];
}

function cropValid(c, g) {
  const [W, H] = orientedDims(g);
  const t = (g.angle * Math.PI) / 180, cos = Math.cos(t), sin = Math.sin(t);
  const eps = 1e-6;
  for (const [u, v] of [[c.x, c.y], [c.x + c.w, c.y], [c.x, c.y + c.h], [c.x + c.w, c.y + c.h]]) {
    const px = u * W - W / 2, py = v * H - H / 2;
    const x = cos * px + sin * py + W / 2, y = -sin * px + cos * py + H / 2;
    if (x < -eps * W || x > W * (1 + eps) || y < -eps * H || y > H * (1 + eps)) return false;
  }
  return c.x >= -eps && c.y >= -eps && c.x + c.w <= 1 + eps && c.y + c.h <= 1 + eps;
}

// Thu khung về phía tâm ảnh (giữ tỉ lệ) tới khi hợp lệ.
function constrainCrop(c, g) {
  if (cropValid(c, g)) return c;
  const cx = c.x + c.w / 2, cy = c.y + c.h / 2;
  const at = (t) => {
    const w = c.w * t, h = c.h * t;
    const mx = 0.5 + (cx - 0.5) * t, my = 0.5 + (cy - 0.5) * t;
    return { x: mx - w / 2, y: my - h / 2, w, h };
  };
  let lo = 0, hi = 1;
  for (let i = 0; i < 30; i++) { const m = (lo + hi) / 2; if (cropValid(at(m), g)) lo = m; else hi = m; }
  return at(lo);
}

function setAngle(a) {
  const g = state.params.geometry;
  if (!cropBase) cropBase = { ...g.crop };
  state.params.geometry = { ...g, angle: a, crop: constrainCrop(cropBase, { ...g, angle: a }) };
  if (state.cropMode) placeCropBox();
}

function aspectValue() {
  const v = $('crop-aspect').value;
  if (v === 'free') return null;
  const [W, H] = orientedDims();
  if (v === 'orig') return W >= H ? W / H : H / W;
  return Number(v);
}

// Áp tỉ lệ vào khung hiện tại (giữ tâm, giữ hướng ngang/dọc của khung), rồi ràng buộc.
function applyAspect(c, swap = false) {
  const ratio = aspectValue();
  if (!ratio) return c;
  const [W, H] = orientedDims();
  let pw = c.w * W, ph = c.h * H;
  let landscape = pw >= ph;
  if (swap) landscape = !landscape;
  const r = landscape ? ratio : 1 / ratio;
  const area = pw * ph;
  pw = Math.sqrt(area * r); ph = pw / r;
  const k = Math.min(1, W / pw, H / ph);
  pw *= k; ph *= k;
  const cx = c.x + c.w / 2, cy = c.y + c.h / 2;
  const w = pw / W, h = ph / H;
  const n = { x: Math.min(1 - w, Math.max(0, cx - w / 2)), y: Math.min(1 - h, Math.max(0, cy - h / 2)), w, h };
  return constrainCrop(n, state.params.geometry);
}

function placeCropBox() {
  const c = state.params.geometry.crop;
  const [W, H] = orientedDims();
  cropBox.style.left = `${view.tx + c.x * W * view.scale}px`;
  cropBox.style.top = `${view.ty + c.y * H * view.scale}px`;
  cropBox.style.width = `${c.w * W * view.scale}px`;
  cropBox.style.height = `${c.h * H * view.scale}px`;
}

function setCropMode(on) {
  if (!state.info || state.cropMode === on) return;
  state.cropMode = on;
  cropBase = null;
  if (on && typeof selectMask === 'function') selectMask(-1);
  if (on && typeof setSpotTool === 'function') setSpotTool(false);
  if (on && state.compare !== 'off') setCompare('off');
  cropBox.classList.toggle('hidden', !on);
  $('btn-crop').classList.toggle('active', on);
  $('btn-crop-done').classList.toggle('hidden', !on);
  if (!on) commit('Cắt & xoay');
  if (on) hideDetail();
  view.needsFit = true;
  requestRender();
}

function changeGeometry(label, fn) {
  if (!state.info) return;
  const g = clone(state.params.geometry);
  fn(g);
  g.crop = constrainCrop(g.crop, g);
  state.params.geometry = g;
  cropBase = null;
  syncControls();
  requestRender();
  if (state.cropMode) placeCropBox();
  commit(label);
}

// Xoay 90°: khung cắt quay theo. Khi đã lật ngang thì chiều xoay của nguồn đảo lại.
function rotate90(dir) {
  changeGeometry(dir > 0 ? 'Xoay phải 90°' : 'Xoay trái 90°', (g) => {
    const step = g.flip_h ? -dir : dir;
    g.rotate90 = (g.rotate90 + step + 4) % 4;
    const c = g.crop;
    g.crop = dir > 0 ? { x: 1 - c.y - c.h, y: c.x, w: c.h, h: c.w } : { x: c.y, y: 1 - c.x - c.w, w: c.h, h: c.w };
  });
}

$('btn-crop').onclick = () => setCropMode(!state.cropMode);
$('btn-crop-done').onclick = () => setCropMode(false);
$('btn-rot-left').onclick = () => rotate90(-1);
$('btn-rot-right').onclick = () => rotate90(1);
$('btn-flip').onclick = () => changeGeometry('Lật ngang', (g) => {
  g.flip_h = !g.flip_h;
  g.angle = -g.angle;
  g.crop = { ...g.crop, x: 1 - g.crop.x - g.crop.w };
});
$('btn-crop-reset').onclick = () => changeGeometry('Đặt lại cắt & xoay', (g) => Object.assign(g, clone(GEOMETRY_DEFAULT)));
$('crop-aspect').onchange = () => changeGeometry('Tỉ lệ khung cắt', (g) => { g.crop = applyAspect(g.crop); });
$('btn-aspect-swap').onclick = () => changeGeometry('Đổi khung ngang/dọc', (g) => { g.crop = applyAspect(g.crop, true); });

// Kéo khung cắt: tay nắm đổi kích thước, giữa khung để di chuyển.
let cropDrag = null;
cropBox.addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return;
  e.stopPropagation();
  cropDrag = { h: e.target.dataset.h || 'move', x: e.clientX, y: e.clientY, c: { ...state.params.geometry.crop } };
  cropBox.setPointerCapture(e.pointerId);
});
cropBox.addEventListener('pointermove', (e) => {
  if (!cropDrag) return;
  const [W, H] = orientedDims();
  const dx = (e.clientX - cropDrag.x) / (W * view.scale), dy = (e.clientY - cropDrag.y) / (H * view.scale);
  const o = cropDrag.c, h = cropDrag.h, g = state.params.geometry;
  const MIN = 0.02;
  let { x, y, w, h: hh } = o;
  if (h === 'move') {
    x = Math.min(1 - w, Math.max(0, o.x + dx));
    y = Math.min(1 - hh, Math.max(0, o.y + dy));
  } else {
    let x1 = o.x + o.w, y1 = o.y + o.h;
    if (h.includes('w')) x = Math.min(x1 - MIN, Math.max(0, o.x + dx));
    if (h.includes('e')) x1 = Math.max(x + MIN, Math.min(1, x1 + dx));
    if (h.includes('n')) y = Math.min(y1 - MIN, Math.max(0, o.y + dy));
    if (h.includes('s')) y1 = Math.max(y + MIN, Math.min(1, y1 + dy));
    w = x1 - x; hh = y1 - y;
    const ratio = aspectValue();
    if (ratio) {
      // Giữ tỉ lệ (theo hướng ngang/dọc của khung ban đầu); cạnh đối diện tay nắm đứng yên.
      const r = (o.w * W >= o.h * H) ? ratio : 1 / ratio;
      const byWidth = h === 'e' || h === 'w' || (h.length === 2 && Math.abs(dx * W) >= Math.abs(dy * H));
      if (byWidth) hh = (w * W) / r / H; else w = (hh * H * r) / W;
      if (h.includes('w')) x = x1 - w;
      if (h.includes('n')) y = y1 - hh;
      if (h === 'e' || h === 'w') y = o.y + (o.h - hh) / 2;
      if (h === 'n' || h === 's') x = o.x + (o.w - w) / 2;
    }
  }
  let c = { x, y, w, h: hh };
  if (!cropValid(c, g)) {
    // Ra ngoài ảnh (nhất là khi đã xoay tinh): giữ khung hợp lệ gần nhất.
    const fixed = constrainCrop(c, g);
    c = cropValid(fixed, g) && fixed.w > MIN && fixed.h > MIN ? fixed : state.params.geometry.crop;
  }
  state.params.geometry = { ...g, crop: c };
  cropBase = null;
  placeCropBox();
});
const endCropDrag = () => { cropDrag = null; };
cropBox.addEventListener('pointerup', endCropDrag);
cropBox.addEventListener('pointercancel', endCropDrag);

// ---------- Lịch sử & sidecar ----------
// Lịch sử (nhãn + tham số từng bước) được lưu cùng tham số trong sidecar, nên mở lại ảnh vẫn
// quay lại được các bước cũ. Ctrl+Z / Ctrl+Shift+Z đi lùi/tiến; chỉnh mới sau khi lùi sẽ bỏ
// các bước phía sau.
const HISTORY_MAX = 200;

function commit(label) {
  state.history = state.history.slice(0, state.histIndex + 1);
  state.history.push({ label, params: snapshot(state.params) });
  if (state.history.length > HISTORY_MAX) state.history.splice(1, state.history.length - HISTORY_MAX);
  state.histIndex = state.history.length - 1;
  renderHistory();
  scheduleSave();
}

function scheduleSave() {
  clearTimeout(state.saveTimer);
  state.saveTimer = setTimeout(saveNow, 400);
}

function saveNow() {
  clearTimeout(state.saveTimer);
  if (!state.info) return Promise.resolve();
  return invoke('save_params', { params: state.params, history: packHistory(state.history), historyIndex: state.histIndex })
    .catch((e) => showError('Không lưu được sidecar', e));
}

function gotoHistory(i) {
  if (i < 0 || i >= state.history.length || !state.info) return;
  state.histIndex = i;
  state.params = { ...DEFAULTS, ...snapshot(state.history[i].params) };
  cropBase = null;
  syncControls();
  renderHistory();
  requestRender();
  if (state.cropMode) placeCropBox();
  scheduleSave();
}

function renderHistory() {
  const ol = $('history');
  ol.innerHTML = '';
  state.history.forEach((h, i) => {
    const li = document.createElement('li');
    li.textContent = h.label;
    li.title = 'Nhấp để quay lại bước này';
    li.style.cursor = 'pointer';
    if (i === state.histIndex) li.classList.add('current');
    if (i > state.histIndex) li.classList.add('future');
    li.onclick = () => gotoHistory(i);
    ol.appendChild(li);
  });
  const cur = ol.children[state.histIndex];
  if (cur) cur.scrollIntoView({ block: 'nearest' });
  if (typeof syncLearn === 'function') syncLearn();
}

// ---------- Preset ----------
// Preset lưu một phần tham số (theo nhóm) trong thư mục cấu hình của ứng dụng. Áp preset =
// ghép các khoá của preset vào tham số hiện có, nên preset cũ vẫn dùng được khi có thêm tham số mới.
const GROUPS = {
  wb: ['temperature', 'tint'],
  detail: ['nr_luma', 'nr_chroma', 'demosaic', 'highlight_reconstruction', 'sharpen', 'sharpen_radius', 'sharpen_masking'],
  lens: ['lens_correction', 'lens_distortion', 'lens_tca', 'lens_vignetting', 'lens_manual', 'defringe'],
  effects: ['vignette', 'grain'],
  geometry: ['geometry'],
  // Mặt nạ gắn với từng ảnh: không lưu vào preset.
  masks: ['masks'],
  // Xoá vết: chỉ sao chép khi chọn rõ (bụi cảm biến nằm cùng chỗ trên các ảnh).
  spots: ['spots'],
};
const groupOf = (key) => Object.keys(GROUPS).find((g) => GROUPS[g].includes(key)) || 'tone';

async function loadPresets() {
  if (!invoke) return;
  try {
    state.presets = await invoke('list_presets');
  } catch (e) {
    showError('Không đọc được preset', e);
  }
  renderPresets();
}

function renderPresets() {
  const ul = $('presets');
  ul.innerHTML = '';
  for (const p of state.presets) {
    const li = document.createElement('li');
    const name = document.createElement('span');
    name.className = 'name';
    name.textContent = p.name;
    name.title = `Áp cho ảnh đang mở (${Object.keys(p.params).length} tham số)`;
    name.onclick = () => applyPreset(p);
    const multi = document.createElement('button');
    multi.className = 'link';
    multi.textContent = '⧉';
    multi.title = 'Áp cho nhiều file RAW…';
    multi.onclick = () => applyPresetToFiles(p);
    const del = document.createElement('button');
    del.className = 'link';
    del.textContent = '×';
    del.title = 'Xoá preset';
    del.onclick = async () => {
      if (del.dataset.confirm !== '1') { del.dataset.confirm = '1'; del.textContent = 'Xoá?'; return; }
      await invoke('delete_preset', { name: p.name }).catch((e) => showError('Không xoá được preset', e));
      loadPresets();
    };
    li.append(name, multi, del);
    ul.appendChild(li);
  }
  $('preset-hint').classList.toggle('hidden', state.presets.length === 0);
}

function mergeParams(base, partial) {
  const out = clone(base);
  for (const [k, v] of Object.entries(partial)) {
    out[k] = v && typeof v === 'object' && !Array.isArray(v) && out[k] && typeof out[k] === 'object'
      ? mergeParams(out[k], v) : clone(v);
  }
  return out;
}

function applyPreset(p) {
  if (!state.info) return;
  state.params = mergeParams(state.params, p.params);
  cropBase = null;
  syncControls();
  requestRender();
  commit(`Preset: ${p.name}`);
}

async function applyPresetToFiles(p) {
  if (!T) return;
  const picked = await T.dialog.open({
    multiple: true,
    title: `Áp preset "${p.name}" cho…`,
    filters: [{ name: 'Ảnh RAW', extensions: [...RAW_EXTS, ...RAW_EXTS.map((e) => e.toUpperCase())] }],
  });
  const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
  if (!paths.length) return;
  // Ảnh đang mở: áp trong giao diện để lịch sử và sidecar không bị ghi đè lẫn nhau.
  const current = state.info && paths.includes(state.info.path);
  const others = paths.filter((x) => !state.info || x !== state.info.path);
  if (current) applyPreset(p);
  if (!others.length) return;
  setBusy(true, `Đang áp preset cho ${others.length} ảnh…`);
  try {
    const res = await invoke('apply_preset_to_files', { name: p.name, paths: others });
    const failed = res.failed || [];
    $('status-render').textContent = `Đã áp "${p.name}" cho ${res.applied + (current ? 1 : 0)} ảnh` +
      (failed.length ? ` · lỗi ${failed.length}: ${failed.map((f) => f[0].split(/[\\/]/).pop()).join(', ')}` : '');
    for (const x of others) if (!state.recent.includes(x)) state.recent.push(x);
    renderFilm();
  } catch (e) {
    showError('Không áp được preset', e);
  } finally {
    setBusy(false);
  }
}

$('btn-preset-save').onclick = () => {
  $('preset-form').classList.toggle('hidden');
  $('preset-name').focus();
};
$('preset-cancel').onclick = () => $('preset-form').classList.add('hidden');
$('preset-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const name = $('preset-name').value.trim();
  if (!name || !state.info) return;
  const groups = new Set([...document.querySelectorAll('.preset-groups input:checked')].map((i) => i.dataset.group));
  const params = {};
  for (const [k, v] of Object.entries(state.params)) if (groups.has(groupOf(k))) params[k] = clone(v);
  try {
    await invoke('save_preset', { name, params });
    $('preset-form').classList.add('hidden');
    $('preset-name').value = '';
    loadPresets();
  } catch (err) {
    showError('Không lưu được preset', err);
  }
});

// ---------- Học màu ----------
// Engine trả về tham số học được (100%). Thanh "Lượng" trộn giữa tham số trước khi học và tham số
// học được, sửa ngay bước lịch sử "Học màu" (chỉ khi bước đó vẫn là bước hiện tại, cuối cùng).
const learn = { base: null, learned: null, name: '', amount: 100, entry: null };
const LEARN_KEYS = ['temperature', 'tint', 'saturation', 'vibrance'];

function blendLearned(a) {
  const { base, learned } = learn;
  const lerp = (x, y) => x + (y - x) * a;
  const out = { ...base };
  for (const k of LEARN_KEYS) out[k] = Math.round(lerp(base[k] ?? 0, learned[k] ?? 0));
  out.hsl = {};
  for (const t of Object.keys(HSL_TABS)) out.hsl[t] = learned.hsl[t].map((v, i) => Math.round(lerp(base.hsl[t][i], v)));
  out.curve = {};
  for (const ch of Object.keys(CURVE_NAMES)) {
    const f = monotoneSpline(base.curve[ch] || identityCurve());
    out.curve[ch] = (learned.curve[ch] || identityCurve()).map(([x, y]) => [x, Math.round(lerp(f(x), y) * 1000) / 1000]);
  }
  return out;
}

const learnLabel = () => (learn.name ? `Học màu: ${learn.name}` : 'Màu như máy ảnh') + (learn.amount < 100 ? ` (${learn.amount}%)` : '');
const learnActive = () => learn.entry && state.history[state.histIndex] === learn.entry && state.histIndex === state.history.length - 1;

function syncLearn() {
  $('learn-amount').classList.toggle('hidden', !learnActive());
  $('learn-camera').disabled = $('learn-file').disabled = !state.info;
}

async function learnColor(reference) {
  if (!state.info) return;
  setBusy(true, 'Đang học màu…');
  try {
    const learned = await invoke('learn_color', { params: state.params, reference });
    learn.base = snapshot(state.params);
    learn.learned = learned;
    learn.name = reference ? reference.split(/[\\/]/).pop() : '';
    learn.amount = 100;
    learnAmount.set(100);
    state.params = blendLearned(1);
    syncControls();
    requestRender();
    commit(learnLabel());
    learn.entry = state.history[state.histIndex];
    syncLearn();
  } catch (e) {
    showError('Không học được màu', e);
  } finally {
    setBusy(false);
  }
}

const learnAmount = (() => {
  const el = document.createElement('div');
  el.className = 'slider';
  el.innerHTML = '<div class="row"><span>Lượng</span><span class="value">100%</span></div><input type="range" min="0" max="100" step="1" value="100" />';
  $('learn-amount').appendChild(el);
  const input = el.querySelector('input'), value = el.querySelector('.value');
  const set = (v) => { input.value = v; value.textContent = `${v}%`; };
  input.addEventListener('input', () => {
    if (!learnActive()) { syncLearn(); return; }
    learn.amount = Number(input.value);
    value.textContent = `${learn.amount}%`;
    state.params = blendLearned(learn.amount / 100);
    syncControls();
    requestRender();
  });
  input.addEventListener('change', () => {
    if (!learnActive()) return;
    learn.entry = { label: learnLabel(), params: snapshot(state.params) };
    state.history[state.histIndex] = learn.entry;
    renderHistory();
    scheduleSave();
  });
  return { set };
})();

$('learn-camera').onclick = () => learnColor(null);
$('learn-file').onclick = async () => {
  if (!T || !state.info) return;
  const exts = ['jpg', 'jpeg', 'png', ...RAW_EXTS];
  const path = await T.dialog.open({
    multiple: false,
    title: 'Chọn ảnh mẫu để học màu',
    filters: [{ name: 'Ảnh (JPEG, PNG, RAW)', extensions: [...exts, ...exts.map((e) => e.toUpperCase())] }],
  });
  if (path && path !== state.info.path) learnColor(path);
  else if (path) learnColor(null);
};

// ---------- Ống kính, chi tiết ----------
function syncDetailControls() {
  const p = state.params;
  $('lens-distortion').checked = !!p.lens_distortion;
  $('lens-tca').checked = !!p.lens_tca;
  $('lens-vignetting').checked = !!p.lens_vignetting;
  for (const id of ['lens-distortion', 'lens-tca', 'lens-vignetting']) $(id).disabled = !p.lens_correction || $('lens').disabled;
  $('persp-constrain').checked = !(p.geometry && p.geometry.perspective && p.geometry.perspective.constrain === false);
  $('demosaic').value = p.demosaic || 'rcd';
  $('highlight-reconstruction').checked = !!p.highlight_reconstruction;
  syncProfileSelect();
}

// ---------- Hồ sơ màu DCP ----------

function syncProfileSelect() {
  const sel = $('profile');
  const cur = state.params.profile || '';
  sel.innerHTML = '';
  const add = (value, text) => { const o = document.createElement('option'); o.value = value; o.textContent = text; sel.appendChild(o); };
  add('', 'Mặc định (LibRaw)');
  for (const p of profiles) add(p.name, p.name);
  if (cur && !profiles.some((p) => p.name === cur)) add(cur, `${cur} (không tìm thấy)`);
  sel.value = cur;
  sel.disabled = !state.info;
  $('profile-hint').textContent = !state.info ? ''
    : profiles.length ? `${profiles.length} hồ sơ cho máy này.`
    : 'Không có hồ sơ DCP cho máy này.';
}

async function refreshProfiles() {
  profiles = state.info ? await invoke('list_profiles').catch(() => []) : [];
  syncProfileSelect();
}

async function applyProfileDirs() {
  let extra = [];
  try { extra = JSON.parse(localStorage.getItem(PROFILE_DIRS_KEY) || '[]'); } catch { /* bỏ qua */ }
  return invoke('set_profile_dirs', { extra }).catch(() => []);
}

$('profile').onchange = async (e) => {
  state.params.profile = e.target.value;
  setBusy(true, 'Đang giải mã lại với hồ sơ màu mới…');
  commit(`${LABELS.profile}: ${e.target.value || 'mặc định'}`);
  await render();
  setBusy(false);
};

$('profile-dirs').onclick = async () => {
  const dir = await T.dialog.open({ directory: true, multiple: false, title: 'Thư mục chứa hồ sơ DCP' });
  if (!dir) return;
  let extra = [];
  try { extra = JSON.parse(localStorage.getItem(PROFILE_DIRS_KEY) || '[]'); } catch { /* bỏ qua */ }
  if (!extra.includes(dir)) extra.push(dir);
  localStorage.setItem(PROFILE_DIRS_KEY, JSON.stringify(extra));
  await applyProfileDirs();
  await refreshProfiles();
  $('status-render').textContent = profiles.length
    ? `Tìm thấy ${profiles.length} hồ sơ cho máy này`
    : 'Chưa thấy hồ sơ nào cho máy này trong thư mục đã thêm (tên file hoặc thư mục cần chứa tên máy)';
};

for (const [id, key] of [['lens-distortion', 'lens_distortion'], ['lens-tca', 'lens_tca'], ['lens-vignetting', 'lens_vignetting']]) {
  $(id).onchange = (e) => {
    state.params[key] = e.target.checked;
    requestRender();
    commit(`${LABELS[key]} ${e.target.checked ? 'bật' : 'tắt'}`);
  };
}

$('highlight-reconstruction').onchange = async (e) => {
  state.params.highlight_reconstruction = e.target.checked;
  setBusy(true, 'Đang giải mã lại ảnh…');
  commit(`${LABELS.highlight_reconstruction} ${e.target.checked ? 'bật' : 'tắt'}`);
  await render();
  setBusy(false);
};

$('demosaic').onchange = async (e) => {
  state.params.demosaic = e.target.value;
  setBusy(true, 'Đang giải mã lại với thuật toán demosaic mới…');
  commit(`${LABELS.demosaic} ${e.target.selectedOptions[0].textContent}`);
  await render();
  setBusy(false);
};

// Lưu thumbnail áp chỉnh sửa của ảnh đang mở (từ ảnh xem trước) cho Thư viện.
async function storeEditedThumb() {
  if (!state.info) return;
  await invoke('library_store_edited_thumb', { params: state.params }).catch((e) => console.warn('thumbnail đã chỉnh', e));
}

// ---------- Mở / xuất ----------
async function openPath(path) {
  if (!path) return;
  if (window.Library) window.Library.setActive(false);
  // Ghi nốt sidecar (và thumbnail đã chỉnh) của ảnh trước khi chuyển ảnh.
  if (state.info && state.info.path !== path && window.Settings) window.Settings.leaving();
  if (state.info) { await saveNow(); await storeEditedThumb(); }
  setBusy(true, 'Đang giải mã RAW…');
  try {
    const info = await invoke('open_raw', { path });
    exitCropUi();
    state.info = info;
    state.params = { ...DEFAULTS, ...info.params };
    const history = unpackHistory(info.history);
    if (history.length) {
      state.history = history;
      state.histIndex = Math.min(info.history_index ?? history.length - 1, history.length - 1);
    } else {
      state.history = [{ label: 'Mở ảnh', params: snapshot(state.params) }];
      state.histIndex = 0;
    }
    if (!state.recent.includes(path)) state.recent.unshift(path);
    cropBase = null;
    hideDetail();
    syncControls();
    renderHistory();
    renderMeta(info);
    renderFilm();
    updateLensStatus();
    refreshProfiles();
    $('empty').classList.add('hidden');
    view.needsFit = true;
    view.outW = 0;
    $('btn-export').disabled = false;
    $('btn-preset-save').disabled = false;
    $('btn-auto-tone').disabled = false;
    if (window.Snapshots) window.Snapshots.load(info);
    if (window.Settings) window.Settings.renderHint();
    await render();
  } catch (e) {
    // Engine giải phóng ảnh cũ trước khi giải mã ảnh mới: mở lỗi thì không còn ảnh nào.
    showEmpty();
    showError('Không mở được ảnh', e);
  } finally {
    setBusy(false);
  }
}

function exitCropUi() {
  if (!state.cropMode) return;
  state.cropMode = false;
  cropBox.classList.add('hidden');
  $('btn-crop').classList.remove('active');
  $('btn-crop-done').classList.add('hidden');
}

// Về màn hình trống (chưa mở ảnh).
function showEmpty() {
  exitCropUi();
  state.info = null;
  state.params = { ...clone(DEFAULTS), ...decodeParams() };
  state.history = [];
  state.histIndex = 0;
  hideDetail();
  canvas.width = 0;
  canvas.style.display = 'none';
  view.outW = 0;
  $('empty').classList.remove('hidden');
  $('btn-export').disabled = true;
  $('btn-preset-save').disabled = true;
  $('btn-auto-tone').disabled = true;
  if (window.Snapshots) window.Snapshots.load(null);
  if (window.Settings) window.Settings.renderHint();
  $('meta').innerHTML = '<dt>Chưa mở ảnh</dt><dd></dd>';
  profiles = [];
  syncControls();
  renderHistory();
  renderFilm();
}

async function pickAndOpen() {
  if (!T) return showError('Cần chạy trong ứng dụng Tauri', 'npm run dev');
  const path = await T.dialog.open({
    multiple: false,
    filters: [{ name: 'Ảnh RAW', extensions: [...RAW_EXTS, ...RAW_EXTS.map((e) => e.toUpperCase())] }],
  });
  if (path) openPath(path);
}

// Xuất: hộp thoại trong export.js (nạp sau main.js). Ở Thư viện thì xuất các ảnh đã chọn.
function openExport() {
  if (window.Library && Library.isActive()) Exporter.openBatch(Library.selection());
  else Exporter.openSingle();
}

// ---------- Hiển thị phụ ----------
function renderMeta(i) {
  const shutter = i.shutter_s > 0 ? (i.shutter_s >= 1 ? `${i.shutter_s.toFixed(1)} s` : `1/${Math.round(1 / i.shutter_s)} s`) : '–';
  const rows = [
    ['File', i.file_name],
    ...(i.original ? [['Bản sao ảo của', i.original.split(/[\\/]/).pop()]] : []),
    ['Máy ảnh', `${i.make} ${i.model}`.trim() || '–'],
    ['Ống kính', i.lens || '–'],
    ['Thông số', `ISO ${Math.round(i.iso) || '–'} · ${shutter} · f/${i.aperture ? i.aperture.toFixed(1) : '–'} · ${i.focal_mm ? Math.round(i.focal_mm) + ' mm' : '–'}`],
    ['Kích thước', `${i.width} × ${i.height}`],
    ['Giải mã', `${i.decode_ms} ms`],
  ];
  const dl = $('meta');
  dl.innerHTML = '';
  for (const [k, v] of rows) {
    const dt = document.createElement('dt'); dt.textContent = k;
    const dd = document.createElement('dd'); dd.textContent = v; dd.title = v;
    dl.append(dt, dd);
  }
}

function renderFilm() {
  const film = $('film');
  film.innerHTML = '';
  // Ảnh mở từ thư viện: filmstrip hiện các ảnh của thư mục (ui/library.js).
  if (window.Library && window.Library.renderFilmInto(film, state.info && state.info.path)) return;
  for (const p of state.recent) {
    const d = document.createElement('div');
    d.className = 'thumb' + (state.info && state.info.path === p ? ' active' : '');
    d.textContent = p.split(/[\\/]/).pop();
    d.title = p;
    d.onclick = () => openPath(p);
    film.appendChild(d);
  }
}

function updateLensStatus() {
  const i = state.info;
  if (!i) return;
  const msg = {
    available: `Hồ sơ: ${i.lens_profile || i.lens}`,
    no_profile: i.lens ? `Không có hồ sơ Lensfun cho "${i.lens}".` : 'File không ghi thông tin ống kính.',
    unsupported: 'Bản build này không có Lensfun.',
    unknown: '',
  };
  $('lens-status').textContent = msg[i.lens_status] ?? '';
}

function setBusy(on, text) {
  $('busy').textContent = text || 'Đang xử lý…';
  $('busy').classList.toggle('hidden', !on);
}

function showError(title, e) {
  console.error(title, e);
  const full = `${title}: ${e}`;
  $('status-render').textContent = full;
  $('status-render').title = full;
}

/** Lỗi dễ hiểu cho người dùng từ lỗi thư viện (ONNX Runtime, CUDA…); không nhận ra thì giữ nguyên. */
function friendlyError(e) {
  const m = String(e);
  if (/allocate memory|out of memory|E_OUTOFMEMORY/i.test(m)) return 'GPU không đủ bộ nhớ. Đóng bớt ứng dụng dùng GPU rồi thử lại.';
  if (/No space left|EDQUOT|quota/i.test(m)) return 'Ổ đĩa đầy.';
  return m;
}

// ---------- Sự kiện ----------
$('btn-open').onclick = pickAndOpen;
$('btn-open-2').onclick = pickAndOpen;
$('btn-export').onclick = () => Exporter.openSingle();
$('btn-reset').onclick = () => {
  state.params = { ...clone(DEFAULTS), ...decodeParams() };
  syncControls();
  requestRender();
  commit('Đặt lại tất cả');
};
// ---------- Phối cảnh (Upright) ----------
const UPRIGHT_NAMES = { auto: 'Tự động', level: 'Cân bằng', vertical: 'Dọc', full: 'Đầy đủ' };
let uprightBusy = false;
for (const b of document.querySelectorAll('[data-upright]')) {
  b.onclick = async () => {
    if (!state.info || uprightBusy) return;
    uprightBusy = true;
    const path = state.info.path, mode = b.dataset.upright;
    $('status-render').textContent = 'Đang tìm đường thẳng…';
    try {
      const r = await invoke('auto_upright', { params: state.params, mode });
      if (!state.info || state.info.path !== path) return;
      changeGeometry(`Upright: ${UPRIGHT_NAMES[mode]}`, (g) => {
        g.angle = r.geometry.angle;
        g.perspective = { ...r.geometry.perspective };
      });
      $('status-render').textContent = '';
    } catch (e) {
      showError('Không chỉnh phối cảnh tự động được', e);
    } finally {
      uprightBusy = false;
    }
  };
}
$('upright-reset').onclick = () => changeGeometry('Đặt lại phối cảnh', (g) => {
  g.perspective = clone(GEOMETRY_DEFAULT.perspective);
});
$('persp-constrain').onchange = (e) => changeGeometry(e.target.checked ? 'Giữ trong ảnh' : 'Bỏ giữ trong ảnh', (g) => {
  g.perspective = { ...(g.perspective || GEOMETRY_DEFAULT.perspective), constrain: e.target.checked };
});

$('effects-reset').onclick = () => {
  if (!state.info) return;
  state.params = { ...state.params, vignette: clone(DEFAULTS.vignette), grain: clone(DEFAULTS.grain) };
  syncControls();
  requestRender();
  commit('Đặt lại hiệu ứng');
};
$('lens').onchange = (e) => {
  state.params.lens_correction = e.target.checked;
  syncDetailControls();
  requestRender();
  commit(`${LABELS.lens_correction} ${e.target.checked ? 'bật' : 'tắt'}`);
};

const before = (on) => {
  if (state.showBefore === on) return;
  state.showBefore = on;
  requestRender();
  if (typeof drawMaskOverlay === 'function') drawMaskOverlay();
  if (typeof drawSpots === 'function') drawSpots();
};
$('btn-before').addEventListener('pointerdown', () => before(true));
$('btn-before').addEventListener('pointerup', () => before(false));
$('btn-before').addEventListener('pointerleave', () => before(false));
window.addEventListener('keydown', (e) => {
  if (e.key === '\\') before(true);
  if (e.key.toLowerCase() === 'j' && !e.ctrlKey && !e.metaKey && !(e.target instanceof HTMLInputElement && e.target.type === 'text')) {
    setClipView(!histo.clipView);
  }
  const typing = e.target instanceof HTMLInputElement && e.target.type !== 'range' && e.target.type !== 'checkbox';
  const textInput = e.target instanceof HTMLInputElement && e.target.type === 'text';
  if (!typing && state.info && !e.ctrlKey && !e.metaKey && !e.altKey) {
    if (e.key === '0') fitView();
    if (e.key === '1') zoomCenter(zoom100());
    if (e.key === '+' || e.key === '=') zoomCenter(view.scale * 1.25);
    if (e.key === '-') zoomCenter(view.scale / 1.25);
    if (e.key.toLowerCase() === 'z') (view.fit ? zoomCenter(zoom100()) : fitView());
    if (e.key.toLowerCase() === 'r') setCropMode(!state.cropMode);
    if (e.key.toLowerCase() === 'y' && !textInput) setCompare({ off: 'split', split: 'side', side: 'off' }[state.compare]);
    if (state.cropMode && (e.key === 'Enter' || e.key === 'Escape')) setCropMode(false);
  }
  if (!textInput && state.info && (e.ctrlKey || e.metaKey)) {
    const k = e.key.toLowerCase();
    if (k === 'z' && !e.shiftKey) { e.preventDefault(); gotoHistory(state.histIndex - 1); }
    if ((k === 'z' && e.shiftKey) || k === 'y') { e.preventDefault(); gotoHistory(state.histIndex + 1); }
    if (k === 'u' && !e.shiftKey && !e.altKey) { e.preventDefault(); autoAdjust({ tone: true }); }
    if (k === 'u' && e.shiftKey && !e.altKey) { e.preventDefault(); autoAdjust({ wb: true }); }
    if (e.key === '[') { e.preventDefault(); rotate90(-1); }
    if (e.key === ']') { e.preventDefault(); rotate90(1); }
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'o') { e.preventDefault(); pickAndOpen(); }
  if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === 'e') { e.preventDefault(); openExport(); }
});
window.addEventListener('keyup', (e) => { if (e.key === '\\') before(false); });

async function init() {
  if (!T) {
    $('status-backend').textContent = 'Đang chạy ngoài Tauri — hãy dùng "npm run dev".';
    return;
  }
  try {
    const info = await invoke('app_info');
    $('status-backend').textContent = `Rawka ${info.version} · ${info.backend} · ${info.core}`;
    if (!info.has_lensfun) {
      $('lens').disabled = true;
      $('lens-status').textContent = 'Bản build này không có Lensfun.';
    }
  } catch (e) {
    showError('Không lấy được thông tin', e);
  }
  loadPresets();
  await applyProfileDirs();
  // Đóng cửa sổ khi còn thay đổi chưa ghi: ghi ngay.
  window.addEventListener('beforeunload', () => { if (state.info) saveNow(); });
  T.event.listen('tauri://drag-enter', () => viewer.classList.add('drop'));
  T.event.listen('tauri://drag-leave', () => viewer.classList.remove('drop'));
  T.event.listen('tauri://drag-drop', (ev) => {
    viewer.classList.remove('drop');
    const p = ev.payload && ev.payload.paths && ev.payload.paths[0];
    if (p && window.Library && window.Library.handleDrop(p)) return;
    if (p) openPath(p);
  });
  const startup = await invoke('startup_file').catch(() => null);
  if (startup) openPath(startup);
}

syncControls();
init();
