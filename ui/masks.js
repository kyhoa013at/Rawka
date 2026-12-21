// Mặt nạ chỉnh cục bộ: cọ vẽ, gradient thẳng, gradient tròn, bầu trời tự động, chủ thể (AI).
//
// Nạp sau main.js và dùng chung các biến toàn cục của nó (state, view, requestRender, commit, ...).
// Mặt nạ nằm trong state.params.masks (khớp rawka-engine/src/masks.rs). Toạ độ lưu trong không gian
// ảnh nguồn (trước xoay/cắt), chuẩn hoá theo rộng/cao; bán kính theo cạnh dài. Nhờ vậy cắt, xoay
// sau khi vẽ thì mặt nạ vẫn bám đúng chỗ.
'use strict';

const MASK_MAX = 8;
const MASK_KINDS = {
  brush: { name: 'Cọ', color: '#e8a33d' },
  linear: { name: 'Gradient thẳng', color: '#5a8af0' },
  radial: { name: 'Gradient tròn', color: '#4cc060' },
  sky: { name: 'Bầu trời', color: '#2fc0c8' },
  subject: { name: 'Chủ thể', color: '#d65fd0' },
};
const MASK_ADJUST_DEFAULT = Object.freeze({
  exposure: 0, temperature: 0, tint: 0, contrast: 0, highlights: 0, shadows: 0, saturation: 0,
});

const MASK_SHAPE_HINTS = {
  linear: 'Kéo trên ảnh để đặt gradient mới, kéo các chấm để chỉnh. Tác dụng đủ ở vạch liền, hết ở vạch đứt.',
  radial: 'Kéo trên ảnh để vẽ vùng tròn mới. Kéo tâm để di chuyển, kéo chấm ở mép để đổi cỡ và xoay.',
};

const mk = {
  sel: -1,          // mặt nạ đang chọn (-1 = không)
  tool: 'paint',    // 'shape' | 'paint' | 'erase'
  size: 0.03,       // bán kính cọ theo cạnh dài
  feather: 50,
  flow: 100,
  overlay: true,    // tô lớp phủ đỏ cho mặt nạ đang chọn
  drag: null,
  pointer: null,    // vị trí con trỏ (toạ độ trong #viewer) để vẽ vòng cọ
  panKey: false,    // đang giữ Space: kéo ảnh thay vì vẽ
  path: null,       // ảnh đang mở (đổi ảnh thì bỏ chọn)
};

const maskCanvas = $('mask-overlay');
const mctx = maskCanvas.getContext('2d');
const masks = () => state.params.masks || [];
const selMask = () => (mk.sel >= 0 ? masks()[mk.sel] : null);

// Chỉ số mặt nạ cần tô lớp phủ khi kết xuất (main.js gửi kèm render_preview / render_region).
function maskOverlay() {
  return mk.sel >= 0 && mk.overlay && !state.showBefore && selMask() ? mk.sel : null;
}

// ---------- Toạ độ: màn hình <-> ảnh đầu ra <-> ảnh nguồn (giống geometry.rs: GeomMap) ----------
// Cả chuỗi đầu ra -> nguồn là một phép chiếu 3×3 (có chỉnh phối cảnh), tính y hệt bên Rust.
const Geo = (() => {
  const mul = (a, b) => [0, 1, 2].map((i) => [0, 1, 2].map((j) => a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j]));
  function inv(m) {
    const [[a, b, c], [d, e, f], [g, h, i]] = m;
    const det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g), k = 1 / det;
    return [
      [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
      [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
      [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ];
  }
  function project(m, x, y) {
    let w = m[2][0] * x + m[2][1] * y + m[2][2];
    if (Math.abs(w) < 1e-12) w = w < 0 ? -1e-12 : 1e-12;
    return [(m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w];
  }
  const translate = (x, y) => [[1, 0, x], [0, 1, y], [0, 0, 1]];
  const PERSPECTIVE_MAX_DEG = 30;
  const DEF = { vertical: 0, horizontal: 0, aspect: 0, scale: 100, x_offset: 0, y_offset: 0, constrain: true };
  function rawHomography(p, w, h) {
    const cx = w / 2, cy = h / 2, f = Math.max(w, h);
    const tv = (-p.vertical / 100 * PERSPECTIVE_MAX_DEG) * Math.PI / 180;
    const th = (p.horizontal / 100 * PERSPECTIVE_MAX_DEG) * Math.PI / 180;
    const sv = Math.sin(tv), cv = Math.cos(tv), sh = Math.sin(th), ch = Math.cos(th);
    const rx = [[1, 0, 0], [0, cv, -sv], [0, sv, cv]];
    const ry = [[ch, 0, sh], [0, 1, 0], [-sh, 0, ch]];
    const r = mul(ry, rx);
    const k = [[f, 0, cx], [0, f, cy], [0, 0, 1]];
    const kinv = [[1 / f, 0, -cx / f], [0, 1 / f, -cy / f], [0, 0, 1]];
    let hm = mul(k, mul(r, kinv));
    const [pcx, pcy] = project(hm, cx, cy);
    hm = mul(translate(cx - pcx, cy - pcy), hm);
    const a = p.aspect / 100;
    const sx = Math.sqrt(2 ** (a * 0.5)), sy = 1 / Math.sqrt(2 ** (a * 0.5));
    const s = p.scale / 100;
    const ox = p.x_offset / 100 * w * 0.25, oy = p.y_offset / 100 * h * 0.25;
    const post = [[sx * s, 0, cx + ox - sx * s * cx], [0, sy * s, cy + oy - sy * s * cy], [0, 0, 1]];
    return mul(post, hm);
  }
  function constrainZoom(hm, w, h) {
    const cx = w / 2, cy = h / 2;
    const inside = (z) => {
      const m = inv(mul([[z, 0, cx - z * cx], [0, z, cy - z * cy], [0, 0, 1]], hm));
      for (let k = 0; k <= 16; k++) {
        const t = k / 16;
        for (const [x, y] of [[t * w, 0], [t * w, h], [0, t * h], [w, t * h]]) {
          const [sx, sy] = project(m, x, y);
          if (!(sx >= -0.5 && sy >= -0.5 && sx <= w + 0.5 && sy <= h + 0.5)) return false;
        }
      }
      return true;
    };
    let lo = 0.25, hi = 8;
    if (inside(lo)) hi = lo;
    for (let i = 0; i < 40; i++) {
      const mid = 0.5 * (lo + hi);
      if (inside(mid)) hi = mid; else lo = mid;
    }
    return hi;
  }
  function homography(p0, w, h) {
    const p = { ...DEF, ...(p0 || {}) };
    const hm = rawHomography(p, w, h);
    const shapeIdentity = p.vertical === 0 && p.horizontal === 0 && p.aspect === 0 && p.x_offset === 0 && p.y_offset === 0;
    if (!p.constrain || shapeIdentity) return hm;
    const z = constrainZoom(hm, w, h), cx = w / 2, cy = h / 2;
    return mul([[z, 0, cx - z * cx], [0, z, cy - z * cy], [0, 0, 1]], hm);
  }
  function orientToSource(W, H, OW, rot, flip) {
    const f = flip ? [[-1, 0, OW], [0, 1, 0], [0, 0, 1]] : [[1, 0, 0], [0, 1, 0], [0, 0, 1]];
    const r = rot === 1 ? [[0, 1, 0], [-1, 0, H], [0, 0, 1]]
      : rot === 2 ? [[-1, 0, W], [0, -1, H], [0, 0, 1]]
        : rot === 3 ? [[0, -1, W], [1, 0, 0], [0, 0, 1]] : [[1, 0, 0], [0, 1, 0], [0, 0, 1]];
    return mul(r, f);
  }
  // Ma trận đầu ra -> nguồn cho ảnh W×H và tham số hình học g (crop có thể thay bằng { x, y }).
  function matrix(W, H, g, crop) {
    const rot = (g.rotate90 || 0) % 4, odd = rot % 2 === 1;
    const OW = odd ? H : W, OH = odd ? W : H, cx = OW / 2, cy = OH / 2;
    const t = ((g.angle || 0) * Math.PI) / 180, sn = Math.sin(t), cs = Math.cos(t);
    const cr = translate(crop.x * OW, crop.y * OH);
    const ro = [[cs, sn, cx - cs * cx - sn * cy], [-sn, cs, cy + sn * cx - cs * cy], [0, 0, 1]];
    const persp = inv(homography(g.perspective, OW, OH));
    return mul(orientToSource(W, H, OW, rot, !!g.flip_h), mul(persp, mul(ro, cr)));
  }
  return { matrix, inv, project, homography };
})();

function geom() {
  const g = state.params.geometry || GEOMETRY_DEFAULT;
  const W = state.info.width, H = state.info.height;
  const odd = (g.rotate90 % 2) === 1;
  const OW = odd ? H : W, OH = odd ? W : H;
  const crop = state.cropMode ? { x: 0, y: 0 } : g.crop;
  const M = Geo.matrix(W, H, g, crop);
  return { W, H, OW, OH, M, Minv: Geo.inv(M), L: Math.max(W, H) };
}

function toSource(m, u, v) { return Geo.project(m.M, u, v); }
function fromSource(m, sx, sy) { return Geo.project(m.Minv, sx, sy); }

// Màn hình (toạ độ trong #viewer) <-> điểm ảnh nguồn.
function screenToSrc(m, X, Y) { return toSource(m, (X - view.tx) / view.scale, (Y - view.ty) / view.scale); }
function srcToScreen(m, sx, sy) {
  const [u, v] = fromSource(m, sx, sy);
  return [view.tx + u * view.scale, view.ty + v * view.scale];
}
const round5 = (v) => Math.round(v * 1e5) / 1e5;
const evPos = (e) => { const r = viewer.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; };

// ---------- Sửa tham số mặt nạ (bất biến, giống setParam) ----------
function setMask(i, fn) {
  const list = masks().slice();
  // Không sao chép từng điểm của nét cọ ở mỗi lần kéo chuột (cloneMask dùng chung `strokes`).
  list[i] = fn(cloneMask(list[i]));
  state.params = { ...state.params, masks: list };
}
function getPath(o, path) { return path.split('.').reduce((a, k) => (a == null ? a : a[k]), o); }
function setPath(o, path, v) {
  const keys = path.split('.');
  let cur = o;
  for (let i = 0; i < keys.length - 1; i++) cur = cur[keys[i]];
  cur[keys[keys.length - 1]] = v;
  return o;
}

function newMask(kind) {
  const n = masks().length;
  if (!state.info || n >= MASK_MAX) return;
  if (state.cropMode) setCropMode(false);
  const m = geom();
  const [W, H] = outputDims(state.params);
  const norm = (u, v) => { const [x, y] = toSource(m, u, v); return [round5(x / m.W), round5(y / m.H)]; };
  const mask = {
    name: `${MASK_KINDS[kind].name} ${masks().filter((x) => x.kind === kind).length + 1}`,
    kind, enabled: true, invert: false, amount: 100,
    linear: { x0: 0.5, y0: 0.1, x1: 0.5, y1: 0.5 },
    radial: { cx: 0.5, cy: 0.5, rx: 0.2, ry: 0.14, angle: 0, feather: 50 },
    strokes: [],
    range: { lo: 0, hi: 100, smooth: 10 },
    adjust: { ...MASK_ADJUST_DEFAULT },
  };
  if (kind === 'linear') {
    // Mặc định: tác dụng đủ ở mép trên của khung đang xem, nhạt dần tới giữa ảnh (kiểu làm tối trời).
    const [x0, y0] = norm(W / 2, H * 0.1), [x1, y1] = norm(W / 2, H * 0.5);
    mask.linear = { x0, y0, x1, y1 };
  }
  if (kind === 'radial') {
    const [cx, cy] = norm(W / 2, H / 2);
    const r = Math.min(W, H) / m.L;
    mask.radial = { ...mask.radial, cx, cy, rx: round5(r * 0.35), ry: round5(r * 0.25) };
  }
  state.params = { ...state.params, masks: [...masks(), mask] };
  mk.overlay = true;
  selectMask(masks().length - 1);
  requestRender();
  commit(`Mặt nạ: thêm ${MASK_KINDS[kind].name.toLowerCase()}`);
}

function deleteMask(i) {
  const name = masks()[i].name;
  state.params = { ...state.params, masks: masks().filter((_, k) => k !== i) };
  if (mk.sel === i) mk.sel = -1; else if (mk.sel > i) mk.sel--;
  syncMasks();
  requestRender();
  commit(`Mặt nạ: xoá ${name}`);
}

function selectMask(i) {
  if (i >= 0 && state.cropMode) setCropMode(false);
  if (i >= 0 && typeof setSpotTool === 'function') setSpotTool(false);
  mk.sel = i;
  const m = selMask();
  if (m) mk.tool = m.kind === 'linear' || m.kind === 'radial' ? 'shape' : 'paint';
  syncMasks();
  requestRender();
}

// ---------- Bảng điều khiển ----------
const mSliders = {};
for (const el of document.querySelectorAll('.mslider')) {
  const key = el.dataset.key;
  el.classList.add('slider');
  if (el.dataset.class) el.classList.add(el.dataset.class);
  el.innerHTML = `<div class="row"><span>${el.dataset.label}</span><span class="value"></span></div>
    <input type="range" min="${el.dataset.min}" max="${el.dataset.max}" step="${el.dataset.step}" value="0" />`;
  const input = el.querySelector('input'), value = el.querySelector('.value');
  const unit = el.dataset.unit || '';
  const tool = el.dataset.tool; // thanh trượt của cọ (không phải tham số mặt nạ)
  const signed = Number(el.dataset.min) < 0;
  const fmt = (v) => {
    const n = Number(v);
    const dec = el.dataset.step.includes('.') ? el.dataset.step.split('.')[1].length : 0;
    return (n > 0 && signed ? '+' : '') + (dec ? n.toFixed(dec) : String(Math.round(n))) + unit;
  };
  const read = () => (tool ? (tool === 'size' ? mk.size * 100 : mk[tool]) : getPath(selMask(), key));
  mSliders[key || tool] = { set(v) { input.value = v; value.textContent = fmt(v); }, read };
  input.addEventListener('input', () => {
    const v = Number(input.value);
    value.textContent = fmt(v);
    if (tool) { mk[tool] = tool === 'size' ? v / 100 : v; drawMaskOverlay(); return; }
    if (mk.sel < 0) return;
    // Kéo thanh chỉnh thì tắt lớp phủ để thấy kết quả (giống Lightroom).
    if (mk.overlay && key.startsWith('adjust.')) { mk.overlay = false; $('mask-overlay-toggle').checked = false; }
    setMask(mk.sel, (m) => setPath(m, key, v));
    requestRender();
  });
  input.addEventListener('change', () => {
    if (tool || mk.sel < 0) return;
    commit(`${selMask().name}: ${el.dataset.label} ${fmt(input.value)}`);
  });
  el.addEventListener('dblclick', () => {
    if (tool || mk.sel < 0) return;
    const def = Number(el.dataset.default ?? 0);
    setMask(mk.sel, (m) => setPath(m, key, def));
    mSliders[key].set(def);
    requestRender();
    commit(`${selMask().name}: ${el.dataset.label} mặc định`);
  });
}

function syncMasks() {
  if (state.info && mk.path !== state.info.path) { mk.path = state.info.path; mk.sel = -1; }
  if (mk.sel >= masks().length) mk.sel = -1;
  const ul = $('mask-list');
  ul.innerHTML = '';
  masks().forEach((m, i) => {
    const li = document.createElement('li');
    li.className = (i === mk.sel ? 'active' : '') + (m.enabled ? '' : ' off');
    const dot = document.createElement('span');
    dot.className = 'dot';
    dot.style.background = MASK_KINDS[m.kind]?.color || '#888';
    const name = document.createElement('span');
    name.className = 'name';
    name.textContent = m.name || MASK_KINDS[m.kind]?.name;
    name.title = 'Nhấp để chọn / bỏ chọn; nhấp đúp để đổi tên';
    name.onclick = () => selectMask(mk.sel === i ? -1 : i);
    name.ondblclick = () => renameMask(i, name);
    const eye = document.createElement('button');
    eye.className = 'link';
    eye.textContent = m.enabled ? '◉' : '○';
    eye.title = m.enabled ? 'Tắt mặt nạ' : 'Bật mặt nạ';
    eye.onclick = () => {
      setMask(i, (x) => ({ ...x, enabled: !x.enabled }));
      syncMasks();
      requestRender();
      commit(`${m.name}: ${m.enabled ? 'tắt' : 'bật'}`);
    };
    const del = document.createElement('button');
    del.className = 'link';
    del.textContent = '×';
    del.title = 'Xoá mặt nạ';
    del.onclick = () => deleteMask(i);
    li.append(dot, name, eye, del);
    ul.appendChild(li);
  });
  for (const b of document.querySelectorAll('#mask-add button')) b.disabled = !state.info || masks().length >= MASK_MAX;
  $('mask-empty').classList.toggle('hidden', masks().length > 0);

  const m = selMask();
  $('mask-edit').classList.toggle('hidden', !m);
  maskCanvas.classList.toggle('active', !!m && !state.cropMode);
  if (m) {
    const shape = m.kind === 'linear' || m.kind === 'radial';
    for (const b of document.querySelectorAll('#mask-tools button')) {
      b.classList.toggle('hidden', b.dataset.tool === 'shape' && !shape);
      b.classList.toggle('active', b.dataset.tool === mk.tool);
    }
    $('mask-brush').classList.toggle('hidden', mk.tool === 'shape');
    $('mask-radial').classList.toggle('hidden', m.kind !== 'radial' || mk.tool !== 'shape');
    $('mask-invert').checked = !!m.invert;
    $('mask-overlay-toggle').checked = mk.overlay;
    const brushHint = 'Kéo trên ảnh để vẽ. Giữ Alt để xoá, phím [ ] đổi cỡ cọ, giữ Space để kéo ảnh.';
    $('mask-shape-hint').textContent = mk.tool === 'shape' ? MASK_SHAPE_HINTS[m.kind]
      : m.kind === 'sky' ? `Bầu trời được nhận diện tự động; dùng Vẽ/Xoá để sửa chỗ chưa đúng. ${brushHint}`
      : m.kind === 'subject' ? `Chủ thể được AI nhận diện; dùng Vẽ/Xoá để sửa chỗ chưa đúng, Đảo để chỉnh nền. ${brushHint}` : brushHint;
  }
  for (const s of Object.values(mSliders)) s.set(s.read() ?? 0);
  drawMaskOverlay();
}

function renameMask(i, el) {
  const input = document.createElement('input');
  input.type = 'text';
  input.value = masks()[i].name;
  input.maxLength = 80;
  el.replaceWith(input);
  input.focus();
  input.select();
  const done = (save) => {
    const v = input.value.trim();
    if (save && v && v !== masks()[i].name) {
      setMask(i, (m) => ({ ...m, name: v }));
      commit(`Mặt nạ: đổi tên thành ${v}`);
    }
    syncMasks();
  };
  input.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') done(true); if (e.key === 'Escape') done(false); };
  input.onblur = () => done(true);
}

for (const b of document.querySelectorAll('#mask-add button')) {
  b.onclick = async () => {
    const kind = b.dataset.add;
    // Chủ thể: cần mô hình AI (tải lần đầu, có hỏi).
    if (kind === 'subject' && !(window.AI && await AI.ensure('subject'))) return;
    newMask(kind);
  };
}
for (const b of document.querySelectorAll('#mask-tools button')) {
  b.onclick = () => { mk.tool = b.dataset.tool; syncMasks(); };
}
$('mask-invert').onchange = (e) => {
  if (mk.sel < 0) return;
  setMask(mk.sel, (m) => ({ ...m, invert: e.target.checked }));
  requestRender();
  commit(`${selMask().name}: ${e.target.checked ? 'đảo ngược' : 'bỏ đảo ngược'}`);
};
$('mask-overlay-toggle').onchange = (e) => { mk.overlay = e.target.checked; requestRender(); };
$('mask-reset').onclick = () => {
  if (mk.sel < 0) return;
  setMask(mk.sel, (m) => ({ ...m, adjust: { ...MASK_ADJUST_DEFAULT }, amount: 100 }));
  syncMasks();
  requestRender();
  commit(`${selMask().name}: đặt lại chỉnh`);
};

// ---------- Lớp vẽ trên ảnh: tay nắm gradient, vòng cọ ----------
function resizeMaskCanvas() {
  const r = viewer.getBoundingClientRect(), d = dpr();
  const w = Math.round(r.width * d), h = Math.round(r.height * d);
  if (maskCanvas.width !== w || maskCanvas.height !== h) { maskCanvas.width = w; maskCanvas.height = h; }
}

// Các điểm điều khiển (toạ độ màn hình) của mặt nạ đang chọn.
function handles(mask, m) {
  if (mask.kind === 'linear') {
    const l = mask.linear;
    const a = srcToScreen(m, l.x0 * m.W, l.y0 * m.H), b = srcToScreen(m, l.x1 * m.W, l.y1 * m.H);
    return { a, b, mid: [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2] };
  }
  if (mask.kind === 'radial') {
    const r = mask.radial, t = (r.angle * Math.PI) / 180;
    const c = [r.cx * m.W, r.cy * m.H], rx = r.rx * m.L, ry = r.ry * m.L;
    const ax = [Math.cos(t), Math.sin(t)], ay = [-Math.sin(t), Math.cos(t)];
    const at = (k1, k2) => srcToScreen(m, c[0] + ax[0] * k1 + ay[0] * k2, c[1] + ax[1] * k1 + ay[1] * k2);
    return { c: srcToScreen(m, c[0], c[1]), px: at(rx, 0), nx: at(-rx, 0), py: at(0, ry), ny: at(0, -ry), at, rx, ry };
  }
  return {};
}

function drawMaskOverlay() {
  resizeMaskCanvas();
  const g = mctx, d = dpr();
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.clearRect(0, 0, maskCanvas.width, maskCanvas.height);
  const mask = selMask();
  if (!mask || !state.info || state.cropMode || state.showBefore) return;
  g.setTransform(d, 0, 0, d, 0, 0);
  const m = geom();
  const dot = (p, hot) => {
    g.beginPath(); g.arc(p[0], p[1], hot ? 7 : 5.5, 0, Math.PI * 2);
    g.fillStyle = hot ? '#e8a33d' : '#fff'; g.fill();
    g.lineWidth = 1.5; g.strokeStyle = '#111'; g.stroke();
  };
  const hot = mk.drag?.handle || mk.hover;
  g.lineWidth = 1.5;
  g.shadowColor = 'rgba(0,0,0,.8)'; g.shadowBlur = 2;
  if (mk.tool === 'shape' && mask.kind === 'linear') {
    const { a, b, mid } = handles(mask, m);
    const dx = b[0] - a[0], dy = b[1] - a[1], len = Math.hypot(dx, dy) || 1;
    const nx = -dy / len, ny = dx / len, far = 4000;
    const line = (p, dash) => {
      g.setLineDash(dash); g.strokeStyle = '#fff';
      g.beginPath(); g.moveTo(p[0] - nx * far, p[1] - ny * far); g.lineTo(p[0] + nx * far, p[1] + ny * far); g.stroke();
    };
    line(a, []); line(b, [6, 5]); line(mid, [2, 6]);
    g.setLineDash([]);
    g.beginPath(); g.moveTo(a[0], a[1]); g.lineTo(b[0], b[1]); g.stroke();
    dot(a, hot === 'a'); dot(b, hot === 'b'); dot(mid, hot === 'mid');
  } else if (mk.tool === 'shape' && mask.kind === 'radial') {
    const h = handles(mask, m);
    const ring = (k, dash) => {
      g.setLineDash(dash); g.strokeStyle = '#fff'; g.beginPath();
      for (let i = 0; i <= 96; i++) {
        const t = (i / 96) * Math.PI * 2;
        const p = h.at(Math.cos(t) * h.rx * k, Math.sin(t) * h.ry * k);
        g[i ? 'lineTo' : 'moveTo'](p[0], p[1]);
      }
      g.stroke();
    };
    ring(1, []);
    const hard = 1 - Math.max(mask.radial.feather / 100, 0.01);
    if (hard > 0.02) ring(hard, [4, 5]);
    g.setLineDash([]);
    for (const k of ['px', 'nx', 'py', 'ny']) dot(h[k], hot === k);
    dot(h.c, hot === 'c');
  } else if (mk.tool !== 'shape' && mk.pointer && !mk.panKey) {
    // Vòng cọ: ngoài = cỡ cọ, trong = phần cứng (không mềm).
    const r = mk.size * m.L * view.scale;
    const [x, y] = mk.pointer;
    g.strokeStyle = '#fff';
    g.beginPath(); g.arc(x, y, r, 0, Math.PI * 2); g.stroke();
    const hard = 1 - Math.max(mk.feather / 100, 0.01);
    if (hard > 0.05) { g.setLineDash([3, 4]); g.beginPath(); g.arc(x, y, r * hard, 0, Math.PI * 2); g.stroke(); g.setLineDash([]); }
    g.beginPath(); g.moveTo(x - 4, y); g.lineTo(x + 4, y); g.moveTo(x, y - 4); g.lineTo(x, y + 4); g.stroke();
    if (mk.tool === 'erase' || mk.altKey) {
      g.beginPath(); g.moveTo(x + r * 0.7 - 5, y - r * 0.7); g.lineTo(x + r * 0.7 + 5, y - r * 0.7); g.stroke();
    }
  }
  g.shadowBlur = 0;
}

function hitHandle(mask, m, p) {
  if (mk.tool !== 'shape') return null;
  const h = handles(mask, m);
  let best = null, bestD = 11;
  for (const [k, q] of Object.entries(h)) {
    if (!Array.isArray(q) || typeof q[0] !== 'number') continue;
    const d = Math.hypot(q[0] - p[0], q[1] - p[1]);
    if (d < bestD) { best = k; bestD = d; }
  }
  return best;
}

maskCanvas.addEventListener('pointerdown', (e) => {
  const mask = selMask();
  if (!mask || e.button !== 0 || mk.panKey) return;
  e.preventDefault();
  maskCanvas.setPointerCapture(e.pointerId);
  const m = geom(), p = evPos(e);
  const [sx, sy] = screenToSrc(m, p[0], p[1]);
  const before = JSON.stringify(mask);
  if (mk.tool === 'shape') {
    const handle = hitHandle(mask, m, p);
    mk.drag = { kind: 'shape', handle: handle || 'new', start: [sx, sy], orig: clone(mask), before };
    return;
  }
  const stroke = {
    erase: mk.tool === 'erase' || e.altKey, radius: round5(mk.size), feather: mk.feather, flow: mk.flow,
    points: [[round5(sx / m.W), round5(sy / m.H)]],
  };
  setMask(mk.sel, (x) => ({ ...x, strokes: [...x.strokes, stroke] }));
  mk.drag = { kind: 'paint', last: p, before, erase: stroke.erase };
  requestRender();
});

maskCanvas.addEventListener('pointermove', (e) => {
  const mask = selMask();
  if (!mask) return;
  const m = geom(), p = evPos(e);
  mk.pointer = p;
  mk.altKey = e.altKey;
  const d = mk.drag;
  if (!d) {
    const h = hitHandle(mask, m, p);
    if (h !== mk.hover) mk.hover = h;
    maskCanvas.style.cursor = mk.tool === 'shape' ? (h ? 'grab' : 'crosshair') : 'none';
    drawMaskOverlay();
    return;
  }
  const [sx, sy] = screenToSrc(m, p[0], p[1]);
  if (d.kind === 'paint') {
    if (Math.hypot(p[0] - d.last[0], p[1] - d.last[1]) < 2) { drawMaskOverlay(); return; }
    d.last = p;
    setMask(mk.sel, (x) => {
      const strokes = x.strokes.slice();
      const s = strokes[strokes.length - 1];
      strokes[strokes.length - 1] = { ...s, points: [...s.points, [round5(sx / m.W), round5(sy / m.H)]] };
      return { ...x, strokes };
    });
  } else {
    const o = d.orig;
    const nx = round5(sx / m.W), ny = round5(sy / m.H);
    const [ox, oy] = d.start;
    const ddx = (sx - ox) / m.W, ddy = (sy - oy) / m.H;
    if (mask.kind === 'linear') {
      const l = { ...o.linear };
      if (d.handle === 'a') Object.assign(l, { x0: nx, y0: ny });
      else if (d.handle === 'b') Object.assign(l, { x1: nx, y1: ny });
      else if (d.handle === 'mid') Object.assign(l, { x0: o.linear.x0 + ddx, y0: o.linear.y0 + ddy, x1: o.linear.x1 + ddx, y1: o.linear.y1 + ddy });
      else Object.assign(l, { x0: round5(ox / m.W), y0: round5(oy / m.H), x1: nx, y1: ny });
      setMask(mk.sel, (x) => ({ ...x, linear: l }));
    } else if (mask.kind === 'radial') {
      const r = { ...o.radial };
      const c = [o.radial.cx * m.W, o.radial.cy * m.H];
      const vx = sx - c[0], vy = sy - c[1], dist = Math.hypot(vx, vy) / m.L;
      const t = (o.radial.angle * Math.PI) / 180;
      if (d.handle === 'c') Object.assign(r, { cx: o.radial.cx + ddx, cy: o.radial.cy + ddy });
      else if (d.handle === 'px' || d.handle === 'nx') {
        // Kéo chấm trục ngang: đổi bán trục và xoay theo hướng kéo.
        let a = (Math.atan2(vy, vx) * 180) / Math.PI;
        if (d.handle === 'nx') a += 180;
        if (a > 180) a -= 360;
        Object.assign(r, { rx: Math.max(0.002, dist), angle: Math.round(a * 10) / 10 });
      } else if (d.handle === 'py' || d.handle === 'ny') {
        const proj = Math.abs(-Math.sin(t) * vx + Math.cos(t) * vy) / m.L;
        r.ry = Math.max(0.002, proj);
      } else {
        // Kéo từ chỗ trống: vùng tròn mới tâm tại điểm bắt đầu.
        const rad = Math.max(0.005, Math.hypot(sx - ox, sy - oy) / m.L);
        Object.assign(r, { cx: round5(ox / m.W), cy: round5(oy / m.H), rx: rad, ry: rad, angle: 0 });
      }
      for (const k of ['cx', 'cy', 'rx', 'ry']) r[k] = round5(r[k]);
      setMask(mk.sel, (x) => ({ ...x, radial: r }));
    }
  }
  drawMaskOverlay();
  requestRender();
});

function endMaskDrag() {
  const d = mk.drag;
  if (!d) return;
  mk.drag = null;
  const mask = selMask();
  if (!mask || JSON.stringify(mask) === d.before) { drawMaskOverlay(); return; }
  if (d.kind === 'paint') commit(`${mask.name}: ${d.erase ? 'xoá' : 'vẽ'} cọ`);
  else commit(`${mask.name}: chỉnh ${mask.kind === 'linear' ? 'gradient' : 'vùng tròn'}`);
  drawMaskOverlay();
}
maskCanvas.addEventListener('pointerup', endMaskDrag);
maskCanvas.addEventListener('pointercancel', endMaskDrag);
maskCanvas.addEventListener('pointerleave', () => { mk.pointer = null; drawMaskOverlay(); });
// Nhấp đúp vẫn chuyển Vừa khung / 100% như trên ảnh.
maskCanvas.addEventListener('dblclick', (e) => {
  if (mk.tool !== 'shape') return;
  if (!view.fit) return fitView();
  const p = evPos(e);
  zoomAt(zoom100(), p[0], p[1]);
});

window.addEventListener('keydown', (e) => {
  if (!state.info || e.ctrlKey || e.metaKey || document.body.classList.contains('lib-mode')) return;
  if (e.target instanceof HTMLInputElement && e.target.type === 'text') return;
  if (e.key === ' ' && mk.sel >= 0) {
    e.preventDefault();
    if (!mk.panKey) { mk.panKey = true; maskCanvas.classList.add('pan'); drawMaskOverlay(); }
    return;
  }
  if (mk.sel < 0) return;
  const k = e.key.toLowerCase();
  if (k === 'o') { mk.overlay = !mk.overlay; $('mask-overlay-toggle').checked = mk.overlay; requestRender(); }
  if (e.key === 'Escape' && !state.cropMode) selectMask(-1);
  if (mk.tool !== 'shape' && (e.key === '[' || e.key === ']')) {
    mk.size = Math.min(0.2, Math.max(0.002, mk.size * (e.key === ']' ? 1.2 : 1 / 1.2)));
    mSliders.size.set(Math.round(mk.size * 1000) / 10);
    drawMaskOverlay();
  }
  if (e.key === 'Alt') { mk.altKey = true; drawMaskOverlay(); }
});
window.addEventListener('keyup', (e) => {
  if (e.key === ' ' && mk.panKey) { mk.panKey = false; maskCanvas.classList.remove('pan'); drawMaskOverlay(); }
  if (e.key === 'Alt') { mk.altKey = false; drawMaskOverlay(); }
});

new ResizeObserver(() => drawMaskOverlay()).observe(viewer);
syncMasks();
