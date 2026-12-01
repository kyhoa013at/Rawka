// Giao diện Rawka (JS thuần, không cần bundler). Giao tiếp với Rust qua Tauri invoke.
'use strict';

const T = window.__TAURI__;
const invoke = T ? T.core.invoke : null;

const RAW_EXTS = ['cr2', 'cr3', 'crw', 'nef', 'nrw', 'arw', 'srf', 'sr2', 'raf', 'orf', 'rw2', 'pef', 'dng',
  'srw', 'x3f', '3fr', 'iiq', 'mos', 'erf', 'kdc', 'mrw', 'rwl'];

const DEFAULTS = { exposure: 0, temperature: 0, tint: 0, contrast: 0, lens_correction: false };
const LABELS = { exposure: 'Phơi sáng', temperature: 'Nhiệt độ', tint: 'Tint', contrast: 'Tương phản', lens_correction: 'Ống kính' };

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
    const s = el.dataset.step.includes('.') ? n.toFixed(2) : String(Math.round(n));
    return (n > 0 ? '+' : '') + s + unit;
  };
  sliders[key] = {
    set(v) { input.value = v; value.textContent = fmt(v); },
  };
  input.addEventListener('input', () => {
    state.params[key] = Number(input.value);
    value.textContent = fmt(input.value);
    requestRender();
  });
  input.addEventListener('change', () => commit(`${LABELS[key]} ${fmt(input.value)}`));
  // Nhấp đúp để đặt lại, giống Lightroom.
  el.addEventListener('dblclick', () => {
    state.params[key] = DEFAULTS[key];
    sliders[key].set(DEFAULTS[key]);
    requestRender();
    commit(`${LABELS[key]} mặc định`);
  });
}

function syncControls() {
  for (const k of Object.keys(sliders)) sliders[k].set(state.params[k]);
  $('lens').checked = !!state.params.lens_correction;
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
    if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
    ctx.putImageData(new ImageData(pixels, w, h), 0, 0);
    drawHistogram(pixels);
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
  const s = Math.min(n.width / canvas.width, n.height / canvas.height);
  const w = canvas.width * s, h = canvas.height * s;
  g.clearRect(0, 0, n.width, n.height);
  g.drawImage(canvas, (n.width - w) / 2, (n.height - h) / 2, w, h);
}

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
  const viewer = $('viewer');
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
