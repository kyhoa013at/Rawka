// Giao diện Rawka (JS thuần, không cần bundler). Giao tiếp với Rust qua Tauri invoke.
'use strict';

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : null;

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
  lens_correction: false,
});
const LABELS = { exposure: 'Phơi sáng', temperature: 'Nhiệt độ', tint: 'Tint', contrast: 'Tương phản',
  highlights: 'Vùng sáng', shadows: 'Vùng tối', whites: 'Trắng', blacks: 'Đen', lens_correction: 'Ống kính' };

// Đọc/ghi tham số theo đường dẫn "a.b.0". Ghi theo kiểu bất biến (sao chép dọc đường dẫn).
function getParam(path, p = state.params) {
  return path.split('.').reduce((o, k) => (o == null ? o : o[k]), p);
}
function setParam(path, value) {
  const keys = path.split('.');
  const put = (obj, i) => {
    const copy = Array.isArray(obj) ? obj.slice() : { ...obj };
    copy[keys[i]] = i === keys.length - 1 ? value : put(obj[keys[i]], i + 1);
    return copy;
  };
  state.params = put(state.params, 0);
}

const state = {
  info: null,
  params: { ...DEFAULTS },
  showBefore: false,
  rendering: false,
  dirty: false,
  history: [],
  recent: [],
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
    const s = el.dataset.step.includes('.') ? n.toFixed(2) : String(Math.round(n));
    return (n > 0 ? '+' : '') + s + unit;
  };
  sliders[key] = {
    set(v) { input.value = v; value.textContent = fmt(v); },
    min: Number(el.dataset.min), max: Number(el.dataset.max), step: Number(el.dataset.step),
    commit() { commit(`${histLabel} ${fmt(getParam(key))}`); },
  };
  input.addEventListener('input', () => {
    setParam(key, Number(input.value));
    value.textContent = fmt(input.value);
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

function syncControls() {
  for (const k of Object.keys(sliders)) sliders[k].set(getParam(k) ?? 0);
  $('lens').checked = !!state.params.lens_correction;
  drawCurve();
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
    const params = state.showBefore ? { ...DEFAULTS } : state.params;
    const buf = await invoke('render_preview', { params });
    const dv = new DataView(buf);
    const w = dv.getUint32(0, true), h = dv.getUint32(4, true);
    const pixels = new Uint8ClampedArray(buf, 8, w * h * 4);
    const resized = canvas.width !== w || canvas.height !== h;
    if (resized) { canvas.width = w; canvas.height = h; }
    updateHistogram(pixels);
    if (histo.clipView) paintClipping(pixels);
    ctx.putImageData(new ImageData(pixels, w, h), 0, 0);
    if (resized || view.needsFit) fitView();
    drawNavigator();
    $('status-render').textContent = `Xem trước ${w}×${h} · ${Math.round(performance.now() - t0)} ms`;
    updateLensStatus();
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
  if (!view.fit) {
    const r = viewer.getBoundingClientRect();
    const x0 = Math.max(0, -view.tx / view.scale), y0 = Math.max(0, -view.ty / view.scale);
    const x1 = Math.min(canvas.width, (r.width - view.tx) / view.scale);
    const y1 = Math.min(canvas.height, (r.height - view.ty) / view.scale);
    if (x1 > x0 && y1 > y0) {
      g.strokeStyle = '#e8a33d';
      g.lineWidth = 1.5;
      g.strokeRect(ox + x0 * s, oy + y0 * s, (x1 - x0) * s, (y1 - y0) * s);
    }
  }
}

// ---------- Vùng xem: vừa khung, zoom, kéo ----------
// Ảnh nằm trong #viewer, đặt bằng transform translate(tx, ty) scale(scale).
// scale tính theo điểm ảnh xem trước (1 = 100% ảnh xem trước).
const viewer = $('viewer');
const view = { scale: 1, tx: 0, ty: 0, fit: true, needsFit: true };
const MARGIN = 24;
const MAX_SCALE = 8;

function fitScale() {
  const r = viewer.getBoundingClientRect();
  if (!canvas.width || !canvas.height) return 1;
  return Math.min((r.width - 2 * MARGIN) / canvas.width, (r.height - 2 * MARGIN) / canvas.height);
}

function applyView() {
  canvas.style.transform = `translate(${view.tx}px, ${view.ty}px) scale(${view.scale})`;
  // Phóng to quá 100% thì hiện điểm ảnh rõ nét thay vì nhoè.
  canvas.style.imageRendering = view.scale > 1.5 ? 'pixelated' : 'auto';
  $('zoom-label').textContent = canvas.width ? `${Math.round(view.scale * 100)}%` : '';
  drawNavigator();
}

function fitView() {
  const r = viewer.getBoundingClientRect();
  view.scale = Math.max(0.01, fitScale());
  view.tx = (r.width - canvas.width * view.scale) / 2;
  view.ty = (r.height - canvas.height * view.scale) / 2;
  view.fit = true;
  view.needsFit = false;
  applyView();
}

// Không cho ảnh trôi hẳn ra ngoài: luôn giữ lại ít nhất 1/4 vùng xem.
function clampPan() {
  const r = viewer.getBoundingClientRect();
  const w = canvas.width * view.scale, h = canvas.height * view.scale;
  const keepX = Math.min(w, r.width / 4), keepY = Math.min(h, r.height / 4);
  view.tx = Math.min(r.width - keepX, Math.max(keepX - w, view.tx));
  view.ty = Math.min(r.height - keepY, Math.max(keepY - h, view.ty));
}

// Zoom quanh điểm (mx, my) tính theo toạ độ trong #viewer.
function zoomAt(newScale, mx, my) {
  const minScale = Math.min(fitScale(), 1) * 0.5;
  newScale = Math.min(MAX_SCALE, Math.max(minScale, newScale));
  const k = newScale / view.scale;
  view.tx = mx - (mx - view.tx) * k;
  view.ty = my - (my - view.ty) * k;
  view.scale = newScale;
  view.fit = false;
  clampPan();
  applyView();
}

function zoomCenter(newScale) {
  const r = viewer.getBoundingClientRect();
  zoomAt(newScale, r.width / 2, r.height / 2);
}

// Cuộn chuột = zoom. Pinch trên touchpad cũng đến dưới dạng wheel + ctrlKey.
viewer.addEventListener('wheel', (e) => {
  if (!state.info) return;
  e.preventDefault();
  const r = viewer.getBoundingClientRect();
  const speed = e.ctrlKey ? 0.01 : 0.0015;
  zoomAt(view.scale * Math.exp(-e.deltaY * speed), e.clientX - r.left, e.clientY - r.top);
}, { passive: false });

// Kéo để di chuyển.
let drag = null;
canvas.addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return;
  drag = { x: e.clientX, y: e.clientY, tx: view.tx, ty: view.ty };
  canvas.setPointerCapture(e.pointerId);
  canvas.classList.add('dragging');
});
canvas.addEventListener('pointermove', (e) => {
  if (!drag) return;
  view.tx = drag.tx + (e.clientX - drag.x);
  view.ty = drag.ty + (e.clientY - drag.y);
  view.fit = false;
  clampPan();
  applyView();
});
const endDrag = () => { drag = null; canvas.classList.remove('dragging'); };
canvas.addEventListener('pointerup', endDrag);
canvas.addEventListener('pointercancel', endDrag);

// Nhấp đúp: chuyển giữa Vừa khung và 100% tại vị trí nhấp.
canvas.addEventListener('dblclick', (e) => {
  if (!view.fit) return fitView();
  const r = viewer.getBoundingClientRect();
  zoomAt(1, e.clientX - r.left, e.clientY - r.top);
});

$('btn-fit').onclick = fitView;
$('btn-100').onclick = () => zoomCenter(1);

// Đổi kích thước cửa sổ: giữ vừa khung nếu đang ở chế độ đó.
new ResizeObserver(() => { if (view.fit && canvas.width) fitView(); else if (canvas.width) { clampPan(); applyView(); } })
  .observe(viewer);

// ---------- Lịch sử & sidecar ----------
function commit(label) {
  state.history.push({ label, params: { ...state.params } });
  renderHistory();
  clearTimeout(state.saveTimer);
  state.saveTimer = setTimeout(() => {
    invoke('save_params', { params: state.params }).catch((e) => showError('Không lưu được sidecar', e));
  }, 400);
}

function renderHistory() {
  const ol = $('history');
  ol.innerHTML = '';
  state.history.forEach((h, i) => {
    const li = document.createElement('li');
    li.textContent = h.label;
    li.title = 'Nhấp để quay lại bước này';
    li.style.cursor = 'pointer';
    li.onclick = () => {
      state.params = { ...h.params };
      state.history = state.history.slice(0, i + 1);
      syncControls();
      renderHistory();
      requestRender();
      invoke('save_params', { params: state.params }).catch(() => {});
    };
    ol.appendChild(li);
  });
  ol.scrollTop = ol.scrollHeight;
}

// ---------- Mở / xuất ----------
async function openPath(path) {
  if (!path) return;
  setBusy(true, 'Đang giải mã RAW…');
  try {
    const info = await invoke('open_raw', { path });
    state.info = info;
    state.params = { ...DEFAULTS, ...info.params };
    state.history = [{ label: 'Mở ảnh', params: { ...state.params } }];
    if (!state.recent.includes(path)) state.recent.unshift(path);
    syncControls();
    renderHistory();
    renderMeta(info);
    renderFilm();
    $('empty').classList.add('hidden');
    canvas.style.display = 'block';
    view.needsFit = true;
    $('btn-export').disabled = false;
    $('lens-status').textContent = '';
    await render();
  } catch (e) {
    showError('Không mở được ảnh', e);
  } finally {
    setBusy(false);
  }
}

async function pickAndOpen() {
  if (!T) return showError('Cần chạy trong ứng dụng Tauri', 'npm run dev');
  const path = await T.dialog.open({
    multiple: false,
    filters: [{ name: 'Ảnh RAW', extensions: [...RAW_EXTS, ...RAW_EXTS.map((e) => e.toUpperCase())] }],
  });
  if (path) openPath(path);
}

async function exportJpeg() {
  if (!state.info) return;
  const base = state.info.path.replace(/\.[^./\\]+$/, '');
  const out = await T.dialog.save({ defaultPath: `${base}.jpg`, filters: [{ name: 'JPEG', extensions: ['jpg', 'jpeg'] }] });
  if (!out) return;
  setBusy(true, 'Đang xuất JPEG độ phân giải đầy đủ…');
  try {
    const ms = await invoke('export_jpeg', { params: state.params, outPath: out, quality: 92 });
    $('status-render').textContent = `Đã xuất ${out} (${(ms / 1000).toFixed(1)} s)`;
  } catch (e) {
    showError('Xuất thất bại', e);
  } finally {
    setBusy(false);
  }
}

// ---------- Hiển thị phụ ----------
function renderMeta(i) {
  const shutter = i.shutter_s > 0 ? (i.shutter_s >= 1 ? `${i.shutter_s.toFixed(1)} s` : `1/${Math.round(1 / i.shutter_s)} s`) : '–';
  const rows = [
    ['File', i.file_name],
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
  for (const p of state.recent) {
    const d = document.createElement('div');
    d.className = 'thumb' + (state.info && state.info.path === p ? ' active' : '');
    d.textContent = p.split(/[\\/]/).pop();
    d.title = p;
    d.onclick = () => openPath(p);
    film.appendChild(d);
  }
}

async function updateLensStatus() {
  if (!state.params.lens_correction) { $('lens-status').textContent = ''; return; }
  try {
    const s = await invoke('lens_status');
    const msg = {
      available: 'Đã áp dụng hồ sơ ống kính.',
      no_profile: 'Không tìm thấy hồ sơ cho ống kính này trong cơ sở dữ liệu Lensfun.',
      unsupported: 'Bản build này không có Lensfun.',
      unknown: '',
    };
    $('lens-status').textContent = msg[s] ?? '';
  } catch (_) { /* bỏ qua */ }
}

function setBusy(on, text) {
  $('busy').textContent = text || 'Đang xử lý…';
  $('busy').classList.toggle('hidden', !on);
}

function showError(title, e) {
  console.error(title, e);
  $('status-render').textContent = `${title}: ${e}`;
}

// ---------- Sự kiện ----------
$('btn-open').onclick = pickAndOpen;
$('btn-open-2').onclick = pickAndOpen;
$('btn-export').onclick = exportJpeg;
$('btn-reset').onclick = () => {
  state.params = { ...DEFAULTS };
  syncControls();
  requestRender();
  commit('Đặt lại tất cả');
};
$('lens').onchange = (e) => {
  state.params.lens_correction = e.target.checked;
  requestRender();
  commit(`${LABELS.lens_correction} ${e.target.checked ? 'bật' : 'tắt'}`);
};

const before = (on) => { if (state.showBefore !== on) { state.showBefore = on; requestRender(); } };
$('btn-before').addEventListener('pointerdown', () => before(true));
$('btn-before').addEventListener('pointerup', () => before(false));
$('btn-before').addEventListener('pointerleave', () => before(false));
window.addEventListener('keydown', (e) => {
  if (e.key === '\\') before(true);
  if (e.key.toLowerCase() === 'j' && !e.ctrlKey && !e.metaKey && !(e.target instanceof HTMLInputElement && e.target.type === 'text')) {
    setClipView(!histo.clipView);
  }
  const typing = e.target instanceof HTMLInputElement && e.target.type !== 'range' && e.target.type !== 'checkbox';
  if (!typing && state.info && !e.ctrlKey && !e.metaKey) {
    if (e.key === '0') fitView();
    if (e.key === '1') zoomCenter(1);
    if (e.key === '+' || e.key === '=') zoomCenter(view.scale * 1.25);
    if (e.key === '-') zoomCenter(view.scale / 1.25);
    if (e.key.toLowerCase() === 'z') (view.fit ? zoomCenter(1) : fitView());
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'o') { e.preventDefault(); pickAndOpen(); }
  if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === 'e') { e.preventDefault(); exportJpeg(); }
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
  T.event.listen('tauri://drag-enter', () => viewer.classList.add('drop'));
  T.event.listen('tauri://drag-leave', () => viewer.classList.remove('drop'));
  T.event.listen('tauri://drag-drop', (ev) => {
    viewer.classList.remove('drop');
    const p = ev.payload && ev.payload.paths && ev.payload.paths[0];
    if (p) openPath(p);
  });
  const startup = await invoke('startup_file').catch(() => null);
  if (startup) openPath(startup);
}

syncControls();
init();
