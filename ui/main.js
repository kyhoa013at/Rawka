// Giao diện Rawka (JS thuần, không cần bundler). Giao tiếp với Rust qua Tauri invoke.
'use strict';

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : null;

const RAW_EXTS = ['cr2', 'cr3', 'crw', 'nef', 'nrw', 'arw', 'srf', 'sr2', 'raf', 'orf', 'rw2', 'pef', 'dng',
  'srw', 'x3f', '3fr', 'iiq', 'mos', 'erf', 'kdc', 'mrw', 'rwl'];

const DEFAULTS = { exposure: 0, temperature: 0, tint: 0, contrast: 0, lens_correction: false };
const LABELS = { exposure: 'Phơi sáng', temperature: 'Nhiệt độ', tint: 'Tint', contrast: 'Tương phản', lens_correction: 'Ống kính' };

// Cắt/xoay, ống kính, chi tiết (giảm nhiễu, demosaic).
const GEOMETRY_DEFAULT = { rotate90: 0, flip_h: false, angle: 0, crop: { x: 0, y: 0, w: 1, h: 1 } };
Object.assign(DEFAULTS, {
  lens_distortion: true, lens_tca: true, lens_vignetting: true,
  geometry: GEOMETRY_DEFAULT, nr_luma: 0, nr_chroma: 25, demosaic: 'rcd',
});
Object.assign(LABELS, {
  angle: 'Thẳng ảnh', nr_luma: 'Giảm nhiễu', nr_chroma: 'Giảm nhiễu màu', demosaic: 'Demosaic',
  lens_distortion: 'Méo hình', lens_tca: 'Quang sai màu', lens_vignetting: 'Tối góc',
});
const clone = (o) => JSON.parse(JSON.stringify(o));

// Tham số có thể lồng nhau ("geometry.angle"): thanh trượt đọc/ghi qua hai hàm này.
function getParam(key) {
  return key === 'angle' ? state.params.geometry.angle : state.params[key];
}
function setParam(key, v) {
  if (key === 'angle') setAngle(v);
  else state.params[key] = v;
}
function defaultOf(key) { return key === 'angle' ? 0 : DEFAULTS[key]; }

const state = {
  info: null,
  params: { ...DEFAULTS },
  showBefore: false,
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
const sliders = {};
for (const el of document.querySelectorAll('.slider')) {
  const key = el.dataset.key;
  if (el.dataset.class) el.classList.add(el.dataset.class);
  el.innerHTML = `<div class="row"><span>${el.dataset.label}</span><span class="value"></span></div>
    <input type="range" min="${el.dataset.min}" max="${el.dataset.max}" step="${el.dataset.step}" value="0" />`;
  const input = el.querySelector('input');
  const value = el.querySelector('.value');
  const unit = el.dataset.unit || '';
  const fmt = (v) => {
    const n = Number(v);
    const decimals = el.dataset.step.includes('.') ? el.dataset.step.split('.')[1].length : 0;
    const s = decimals ? n.toFixed(Math.max(decimals, key === 'exposure' ? 2 : 1)) : String(Math.round(n));
    return (n > 0 && Number(el.dataset.min) < 0 ? '+' : '') + s + unit;
  };
  sliders[key] = {
    set(v) { input.value = v; value.textContent = fmt(v); },
  };
  input.addEventListener('input', () => {
    setParam(key, Number(input.value));
    value.textContent = fmt(input.value);
    requestRender();
  });
  input.addEventListener('change', () => commit(`${LABELS[key]} ${fmt(input.value)}`));
  // Nhấp đúp để đặt lại, giống Lightroom.
  el.addEventListener('dblclick', () => {
    setParam(key, defaultOf(key));
    sliders[key].set(defaultOf(key));
    requestRender();
    commit(`${LABELS[key]} mặc định`);
  });
}

function syncControls() {
  for (const k of Object.keys(sliders)) sliders[k].set(getParam(k));
  $('lens').checked = !!state.params.lens_correction;
  syncDetailControls();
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
    const buf = await invoke('render_preview', { params });
    const dv = new DataView(buf);
    const w = dv.getUint32(0, true), h = dv.getUint32(4, true);
    const pixels = new Uint8ClampedArray(buf, 8, w * h * 4);
    const resized = canvas.width !== w || canvas.height !== h;
    if (resized) { canvas.width = w; canvas.height = h; }
    ctx.putImageData(new ImageData(pixels, w, h), 0, 0);
    const [ow, oh] = outputDims(params);
    const dimsChanged = ow !== view.outW || oh !== view.outH;
    view.outW = ow; view.outH = oh;
    if (dimsChanged || view.needsFit) fitView(); else applyView();
    drawHistogram(pixels);
    drawNavigator();
    $('status-render').textContent = `Xem trước ${w}×${h} · ${Math.round(performance.now() - t0)} ms`;
    if (resized) canvas.style.display = 'block';
    scheduleDetail(0);
  } catch (e) {
    showError('Lỗi xem trước', e);
  } finally {
    state.rendering = false;
    if (state.dirty) requestAnimationFrame(render);
  }
}

function drawHistogram(px) {
  const c = $('histogram'), g = c.getContext('2d');
  const bins = [new Uint32Array(256), new Uint32Array(256), new Uint32Array(256)];
  const step = Math.max(1, Math.floor(px.length / 4 / 200000)) * 4;
  for (let i = 0; i < px.length; i += step) { bins[0][px[i]]++; bins[1][px[i + 1]]++; bins[2][px[i + 2]]++; }
  let max = 1;
  for (const b of bins) for (let i = 1; i < 255; i++) max = Math.max(max, b[i]);
  g.clearRect(0, 0, c.width, c.height);
  g.globalCompositeOperation = 'lighter';
  const colors = ['rgba(220,60,60,.75)', 'rgba(60,200,80,.75)', 'rgba(70,110,230,.75)'];
  bins.forEach((b, ch) => {
    g.fillStyle = colors[ch];
    g.beginPath();
    g.moveTo(0, c.height);
    for (let i = 0; i < 256; i++) g.lineTo((i / 255) * c.width, c.height - Math.min(1, b[i] / max) * (c.height - 4));
    g.lineTo(c.width, c.height);
    g.fill();
  });
  g.globalCompositeOperation = 'source-over';
}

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

// Tham số gửi đi kết xuất: "trước" giữ hình học để khung không nhảy; chế độ cắt hiện cả khung.
function renderParams() {
  let p = state.showBefore
    ? { ...DEFAULTS, geometry: state.params.geometry, demosaic: state.params.demosaic }
    : state.params;
  if (state.cropMode) p = { ...p, geometry: { ...p.geometry, crop: { x: 0, y: 0, w: 1, h: 1 } } };
  return p;
}

function fitScale() {
  const r = viewer.getBoundingClientRect();
  if (!view.outW || !view.outH) return 1;
  return Math.min((r.width - 2 * MARGIN) / view.outW, (r.height - 2 * MARGIN) / view.outH);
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
}

function fitView() {
  const r = viewer.getBoundingClientRect();
  view.scale = Math.max(0.005, fitScale());
  view.tx = (r.width - view.outW * view.scale) / 2;
  view.ty = (r.height - view.outH * view.scale) / 2;
  view.fit = true;
  view.needsFit = false;
  applyView();
  scheduleDetail();
}

// Không cho ảnh trôi hẳn ra ngoài: luôn giữ lại ít nhất 1/4 vùng xem.
function clampPan() {
  const r = viewer.getBoundingClientRect();
  const w = view.outW * view.scale, h = view.outH * view.scale;
  const keepX = Math.min(w, r.width / 4), keepY = Math.min(h, r.height / 4);
  view.tx = Math.min(r.width - keepX, Math.max(keepX - w, view.tx));
  view.ty = Math.min(r.height - keepY, Math.max(keepY - h, view.ty));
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
  const r = viewer.getBoundingClientRect();
  zoomAt(newScale, r.width / 2, r.height / 2);
}
const zoom100 = () => 1 / dpr();

// ----- Lớp chi tiết từ ảnh gốc -----
// detailState: vùng đang vẽ trên #detail (toạ độ ảnh gốc) và mật độ s (điểm kết quả / điểm gốc).
const detailState = { x: 0, y: 0, s: 1, visible: false, seq: 0, timer: null, busy: false, again: false };

function placeDetail() {
  if (!detailState.visible) return;
  const k = view.scale / detailState.s;
  const x = view.tx + detailState.x * view.scale, y = view.ty + detailState.y * view.scale;
  detail.style.transform = `translate(${x}px, ${y}px) scale(${k})`;
}

function hideDetail() {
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
    const buf = await invoke('render_region', { params: renderParams(), x: x0, y: y0, w, h, scale: s });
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
  zoomAt(view.scale * Math.exp(-e.deltaY * speed), e.clientX - r.left, e.clientY - r.top);
}, { passive: false });

// Kéo để di chuyển (trên ảnh xem trước hoặc lớp chi tiết).
let drag = null;
for (const el of [canvas, detail]) {
  el.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    drag = { x: e.clientX, y: e.clientY, tx: view.tx, ty: view.ty, el };
    el.setPointerCapture(e.pointerId);
    canvas.classList.add('dragging');
    detail.classList.add('dragging');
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
    scheduleDetail(0);
  };
  el.addEventListener('pointerup', endDrag);
  el.addEventListener('pointercancel', endDrag);
  // Nhấp đúp: chuyển giữa Vừa khung và 100% tại vị trí nhấp.
  el.addEventListener('dblclick', (e) => {
    if (!view.fit) return fitView();
    const r = viewer.getBoundingClientRect();
    zoomAt(zoom100(), e.clientX - r.left, e.clientY - r.top);
  });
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
  state.history.push({ label, params: clone(state.params) });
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
  return invoke('save_params', { params: state.params, history: state.history, historyIndex: state.histIndex })
    .catch((e) => showError('Không lưu được sidecar', e));
}

function gotoHistory(i) {
  if (i < 0 || i >= state.history.length || !state.info) return;
  state.histIndex = i;
  state.params = { ...DEFAULTS, ...clone(state.history[i].params) };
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
}

// ---------- Preset ----------
// Preset lưu một phần tham số (theo nhóm) trong thư mục cấu hình của ứng dụng. Áp preset =
// ghép các khoá của preset vào tham số hiện có, nên preset cũ vẫn dùng được khi có thêm tham số mới.
const GROUPS = {
  wb: ['temperature', 'tint'],
  detail: ['nr_luma', 'nr_chroma', 'demosaic'],
  lens: ['lens_correction', 'lens_distortion', 'lens_tca', 'lens_vignetting'],
  geometry: ['geometry'],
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

// ---------- Ống kính, chi tiết ----------
function syncDetailControls() {
  const p = state.params;
  $('lens-distortion').checked = !!p.lens_distortion;
  $('lens-tca').checked = !!p.lens_tca;
  $('lens-vignetting').checked = !!p.lens_vignetting;
  for (const id of ['lens-distortion', 'lens-tca', 'lens-vignetting']) $(id).disabled = !p.lens_correction || $('lens').disabled;
  $('demosaic').value = p.demosaic || 'rcd';
}

for (const [id, key] of [['lens-distortion', 'lens_distortion'], ['lens-tca', 'lens_tca'], ['lens-vignetting', 'lens_vignetting']]) {
  $(id).onchange = (e) => {
    state.params[key] = e.target.checked;
    requestRender();
    commit(`${LABELS[key]} ${e.target.checked ? 'bật' : 'tắt'}`);
  };
}

$('demosaic').onchange = async (e) => {
  state.params.demosaic = e.target.value;
  setBusy(true, 'Đang giải mã lại với thuật toán demosaic mới…');
  commit(`${LABELS.demosaic} ${e.target.selectedOptions[0].textContent}`);
  await render();
  setBusy(false);
};

// ---------- Mở / xuất ----------
async function openPath(path) {
  if (!path) return;
  // Ghi nốt sidecar của ảnh trước khi chuyển ảnh.
  if (state.info) await saveNow();
  setBusy(true, 'Đang giải mã RAW…');
  try {
    const info = await invoke('open_raw', { path });
    if (state.cropMode) { state.cropMode = false; cropBox.classList.add('hidden'); $('btn-crop').classList.remove('active'); $('btn-crop-done').classList.add('hidden'); }
    state.info = info;
    state.params = { ...DEFAULTS, ...info.params };
    if (info.history && info.history.length) {
      state.history = info.history;
      state.histIndex = Math.min(info.history_index ?? info.history.length - 1, info.history.length - 1);
    } else {
      state.history = [{ label: 'Mở ảnh', params: clone(state.params) }];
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
    $('empty').classList.add('hidden');
    view.needsFit = true;
    view.outW = 0;
    $('btn-export').disabled = false;
    $('btn-preset-save').disabled = false;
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
  $('status-render').textContent = `${title}: ${e}`;
}

// ---------- Sự kiện ----------
$('btn-open').onclick = pickAndOpen;
$('btn-open-2').onclick = pickAndOpen;
$('btn-export').onclick = exportJpeg;
$('btn-reset').onclick = () => {
  state.params = { ...clone(DEFAULTS), demosaic: state.params.demosaic };
  syncControls();
  requestRender();
  commit('Đặt lại tất cả');
};
$('lens').onchange = (e) => {
  state.params.lens_correction = e.target.checked;
  syncDetailControls();
  requestRender();
  commit(`${LABELS.lens_correction} ${e.target.checked ? 'bật' : 'tắt'}`);
};

const before = (on) => { if (state.showBefore !== on) { state.showBefore = on; requestRender(); } };
$('btn-before').addEventListener('pointerdown', () => before(true));
$('btn-before').addEventListener('pointerup', () => before(false));
$('btn-before').addEventListener('pointerleave', () => before(false));
window.addEventListener('keydown', (e) => {
  if (e.key === '\\') before(true);
  const typing = e.target instanceof HTMLInputElement && e.target.type !== 'range' && e.target.type !== 'checkbox';
  const textInput = e.target instanceof HTMLInputElement && e.target.type === 'text';
  if (!typing && state.info && !e.ctrlKey && !e.metaKey && !e.altKey) {
    if (e.key === '0') fitView();
    if (e.key === '1') zoomCenter(zoom100());
    if (e.key === '+' || e.key === '=') zoomCenter(view.scale * 1.25);
    if (e.key === '-') zoomCenter(view.scale / 1.25);
    if (e.key.toLowerCase() === 'z') (view.fit ? zoomCenter(zoom100()) : fitView());
    if (e.key.toLowerCase() === 'r') setCropMode(!state.cropMode);
    if (state.cropMode && (e.key === 'Enter' || e.key === 'Escape')) setCropMode(false);
  }
  if (!textInput && state.info && (e.ctrlKey || e.metaKey)) {
    const k = e.key.toLowerCase();
    if (k === 'z' && !e.shiftKey) { e.preventDefault(); gotoHistory(state.histIndex - 1); }
    if ((k === 'z' && e.shiftKey) || k === 'y') { e.preventDefault(); gotoHistory(state.histIndex + 1); }
    if (e.key === '[') { e.preventDefault(); rotate90(-1); }
    if (e.key === ']') { e.preventDefault(); rotate90(1); }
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
  loadPresets();
  // Đóng cửa sổ khi còn thay đổi chưa ghi: ghi ngay.
  window.addEventListener('beforeunload', () => { if (state.info) saveNow(); });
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
