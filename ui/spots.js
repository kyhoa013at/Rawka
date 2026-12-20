// Xoá vết (healing / clone). Nạp sau main.js và masks.js (dùng geom, screenToSrc, srcToScreen, evPos).
//
// Vết nằm trong state.params.spots (khớp params.rs: Spot). Toạ độ chuẩn hoá theo ảnh nguồn như
// mặt nạ, bán kính theo cạnh dài, nên cắt/xoay/phối cảnh sau đó vết vẫn bám đúng chỗ.
'use strict';

const sp = {
  on: false,
  sel: -1,
  mode: 'heal',
  size: 0.012,      // bán kính cho vết mới, theo cạnh dài
  feather: 50,
  opacity: 100,
  show: true,
  pointer: null,
  hover: null,      // { i, part: 'dest' | 'src' }
  drag: null,
  panKey: false,
};

const spotCanvas = $('spot-overlay');
const sctx = spotCanvas.getContext('2d');
const spots = () => state.params.spots || [];

function setSpots(list) {
  state.params = { ...state.params, spots: list };
}

function setSpotTool(on) {
  on = !!on && !!state.info;
  if (sp.on === on) return;
  sp.on = on;
  if (on) {
    if (state.cropMode) setCropMode(false);
    if (typeof selectMask === 'function' && mk.sel >= 0) selectMask(-1);
  } else {
    sp.sel = -1;
    sp.drag = null;
  }
  syncSpots();
}

// ---------- Bảng điều khiển ----------
const sSliders = {};
for (const el of document.querySelectorAll('.sslider')) {
  const k = el.dataset.k;
  el.classList.add('slider');
  el.innerHTML = `<div class="row"><span>${el.dataset.label}</span><span class="value"></span></div>
    <input type="range" min="${el.dataset.min}" max="${el.dataset.max}" step="${el.dataset.step}" value="0" />`;
  const input = el.querySelector('input'), value = el.querySelector('.value');
  const fmt = (v) => (k === 'size' ? Number(v).toFixed(1) : String(Math.round(v))) + (el.dataset.unit || '');
  // Có vết đang chọn thì thanh trượt sửa vết đó, không thì đặt giá trị cho vết mới.
  const read = () => {
    const s = spots()[sp.sel];
    if (k === 'size') return (s ? s.radius : sp.size) * 100;
    return s ? s[k] : sp[k];
  };
  sSliders[k] = { set(v) { input.value = v; value.textContent = fmt(v); }, read };
  input.addEventListener('input', () => {
    const v = Number(input.value);
    value.textContent = fmt(v);
    if (k === 'size') sp.size = v / 100; else sp[k] = v;
    if (sp.sel >= 0) {
      const list = spots().slice();
      list[sp.sel] = { ...list[sp.sel], [k === 'size' ? 'radius' : k]: k === 'size' ? round5(v / 100) : v };
      setSpots(list);
      requestRender();
    }
    drawSpots();
  });
  input.addEventListener('change', () => {
    if (sp.sel >= 0) commit(`Xoá vết: ${el.dataset.label.toLowerCase()} ${fmt(input.value)}`);
  });
}

for (const b of document.querySelectorAll('#spot-mode button')) {
  b.onclick = () => {
    sp.mode = b.dataset.mode;
    if (sp.sel >= 0) {
      const list = spots().slice();
      list[sp.sel] = { ...list[sp.sel], mode: sp.mode };
      setSpots(list);
      requestRender();
      commit(`Xoá vết: ${sp.mode === 'heal' ? 'Heal' : 'Clone'}`);
    }
    syncSpots();
  };
}
$('spot-toggle').onclick = () => setSpotTool(!sp.on);
$('btn-spot').onclick = () => setSpotTool(!sp.on);
$('spot-show').onchange = (e) => { sp.show = e.target.checked; drawSpots(); };
$('spot-clear').onclick = () => {
  if (!spots().length) return;
  setSpots([]);
  sp.sel = -1;
  syncSpots();
  requestRender();
  commit('Xoá vết: xoá tất cả');
};

function syncSpots() {
  const n = spots().length;
  if (sp.sel >= n) sp.sel = -1;
  const s = spots()[sp.sel];
  if (s) { sp.mode = s.mode || 'heal'; }
  $('spot-toggle').classList.toggle('active', sp.on);
  $('spot-toggle').textContent = sp.on ? 'Tắt công cụ' : 'Bật công cụ';
  $('btn-spot').classList.toggle('active', sp.on);
  spotCanvas.classList.toggle('active', sp.on);
  for (const b of document.querySelectorAll('#spot-mode button')) b.classList.toggle('active', b.dataset.mode === sp.mode);
  for (const k of Object.keys(sSliders)) sSliders[k].set(sSliders[k].read());
  $('spot-count').textContent = n ? `${n} vết` : '';
  $('spot-clear').classList.toggle('hidden', !n);
  drawSpots();
}
window.syncSpots = syncSpots;

// ---------- Vẽ ----------
function resizeSpotCanvas() {
  const r = viewer.getBoundingClientRect(), d = dpr();
  const w = Math.round(r.width * d), h = Math.round(r.height * d);
  if (spotCanvas.width !== w || spotCanvas.height !== h) { spotCanvas.width = w; spotCanvas.height = h; }
}

// Vòng tròn bán kính r (điểm ảnh nguồn) quanh (x, y) nguồn, vẽ qua hình học để đúng hình dạng.
function ringPath(g, m, x, y, r) {
  g.beginPath();
  for (let i = 0; i <= 48; i++) {
    const t = (i / 48) * Math.PI * 2;
    const p = srcToScreen(m, x + Math.cos(t) * r, y + Math.sin(t) * r);
    g[i ? 'lineTo' : 'moveTo'](p[0], p[1]);
  }
}

function drawSpots() {
  resizeSpotCanvas();
  const g = sctx, d = dpr();
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.clearRect(0, 0, spotCanvas.width, spotCanvas.height);
  if (!sp.on || !state.info || state.cropMode || state.showBefore) return;
  g.setTransform(d, 0, 0, d, 0, 0);
  const m = geom();
  g.shadowColor = 'rgba(0,0,0,.85)';
  g.shadowBlur = 2;
  g.lineWidth = 1.5;
  if (sp.show) {
    spots().forEach((s, i) => {
      const sel = i === sp.sel, hot = sp.hover && sp.hover.i === i;
      const r = s.radius * m.L;
      const dx = s.x * m.W, dy = s.y * m.H, sx = s.sx * m.W, sy = s.sy * m.H;
      g.strokeStyle = sel ? '#fff' : hot ? '#e8a33d' : 'rgba(255,255,255,.7)';
      g.setLineDash([]);
      ringPath(g, m, dx, dy, r); g.stroke();
      if (sel || hot) {
        g.setLineDash([5, 4]);
        ringPath(g, m, sx, sy, r); g.stroke();
        // Mũi tên từ nguồn tới đích.
        const a = srcToScreen(m, sx, sy), b = srcToScreen(m, dx, dy);
        const len = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
        const rs = r * view.scale;
        if (len > 2 * rs) {
          const ux = (b[0] - a[0]) / len, uy = (b[1] - a[1]) / len;
          const p0 = [a[0] + ux * rs, a[1] + uy * rs], p1 = [b[0] - ux * rs, b[1] - uy * rs];
          g.setLineDash([]);
          g.beginPath(); g.moveTo(p0[0], p0[1]); g.lineTo(p1[0], p1[1]);
          g.lineTo(p1[0] - ux * 7 - uy * 4, p1[1] - uy * 7 + ux * 4);
          g.moveTo(p1[0], p1[1]); g.lineTo(p1[0] - ux * 7 + uy * 4, p1[1] - uy * 7 - ux * 4);
          g.stroke();
        }
      }
    });
  }
  // Vòng cọ cho vết mới.
  if (sp.pointer && !sp.hover && !sp.drag && !sp.panKey) {
    const [x, y] = sp.pointer;
    const r = sp.size * m.L * view.scale;
    g.setLineDash([]);
    g.strokeStyle = '#fff';
    g.beginPath(); g.arc(x, y, r, 0, Math.PI * 2); g.stroke();
    g.beginPath(); g.moveTo(x - 4, y); g.lineTo(x + 4, y); g.moveTo(x, y - 4); g.lineTo(x, y + 4); g.stroke();
  }
  g.shadowBlur = 0;
}
window.drawSpots = drawSpots;

// Vết dưới con trỏ (ưu tiên vết chọn, rồi vết thêm sau cùng).
function hitSpot(m, p) {
  const [px, py] = screenToSrc(m, p[0], p[1]);
  const list = spots();
  const order = [...list.keys()].reverse();
  if (sp.sel >= 0) order.unshift(sp.sel);
  for (const i of order) {
    const s = list[i], r = s.radius * m.L;
    if (i === sp.sel && Math.hypot(px - s.sx * m.W, py - s.sy * m.H) <= r) return { i, part: 'src' };
    if (sp.show && Math.hypot(px - s.x * m.W, py - s.y * m.H) <= r) return { i, part: 'dest' };
  }
  return null;
}

async function autoSource(i) {
  const s = spots()[i];
  if (!s || !invoke) return;
  const path = state.info.path;
  try {
    const [sx, sy] = await invoke('heal_source', { params: state.params, x: s.x, y: s.y, radius: s.radius });
    if (!state.info || state.info.path !== path) return;
    const list = spots().slice();
    const k = list.indexOf(s);
    if (k < 0) return;
    list[k] = { ...s, sx: round5(sx), sy: round5(sy) };
    setSpots(list);
    requestRender();
    drawSpots();
    commit('Xoá vết: thêm');
  } catch (e) {
    showError('Không tìm được chỗ lấy mẫu', e);
  }
}

spotCanvas.addEventListener('pointerdown', (e) => {
  if (!sp.on || e.button !== 0 || sp.panKey) return;
  e.preventDefault();
  spotCanvas.setPointerCapture(e.pointerId);
  const m = geom(), p = evPos(e);
  const [x, y] = screenToSrc(m, p[0], p[1]);
  const hit = hitSpot(m, p);
  if (hit) {
    sp.sel = hit.i;
    sp.drag = { kind: 'move', part: hit.part, start: [x, y], orig: { ...spots()[hit.i] } };
    syncSpots();
    return;
  }
  // Vết mới: nhấp = tự tìm nguồn; kéo = nguồn ở chỗ thả chuột.
  const s = {
    x: round5(x / m.W), y: round5(y / m.H), sx: round5(x / m.W), sy: round5(y / m.H),
    radius: round5(sp.size), feather: sp.feather, opacity: sp.opacity, mode: sp.mode,
  };
  setSpots([...spots(), s]);
  sp.sel = spots().length - 1;
  sp.drag = { kind: 'new', start: p, moved: false };
  syncSpots();
});

spotCanvas.addEventListener('pointermove', (e) => {
  if (!sp.on) return;
  const m = geom(), p = evPos(e);
  sp.pointer = p;
  const d = sp.drag;
  if (!d) {
    sp.hover = hitSpot(m, p);
    spotCanvas.style.cursor = sp.hover ? 'move' : 'none';
    drawSpots();
    return;
  }
  const [x, y] = screenToSrc(m, p[0], p[1]);
  const list = spots().slice();
  const s = { ...list[sp.sel] };
  if (d.kind === 'new') {
    if (!d.moved && Math.hypot(p[0] - d.start[0], p[1] - d.start[1]) < 4) return;
    d.moved = true;
    s.sx = round5(x / m.W); s.sy = round5(y / m.H);
  } else {
    const ddx = (x - d.start[0]) / m.W, ddy = (y - d.start[1]) / m.H;
    if (d.part === 'src') { s.sx = round5(d.orig.sx + ddx); s.sy = round5(d.orig.sy + ddy); }
    else { s.x = round5(d.orig.x + ddx); s.y = round5(d.orig.y + ddy); }
    d.moved = true;
  }
  list[sp.sel] = s;
  setSpots(list);
  drawSpots();
  requestRender();
});

function endSpotDrag() {
  const d = sp.drag;
  if (!d) return;
  sp.drag = null;
  if (d.kind === 'new') {
    if (d.moved) commit('Xoá vết: thêm');
    else autoSource(sp.sel);
  } else if (d.moved) {
    commit(d.part === 'src' ? 'Xoá vết: đổi nguồn' : 'Xoá vết: di chuyển');
  }
  drawSpots();
}
spotCanvas.addEventListener('pointerup', endSpotDrag);
spotCanvas.addEventListener('pointercancel', endSpotDrag);
spotCanvas.addEventListener('pointerleave', () => { sp.pointer = null; drawSpots(); });

function deleteSpot(i) {
  setSpots(spots().filter((_, k) => k !== i));
  sp.sel = -1;
  syncSpots();
  requestRender();
  commit('Xoá vết: bỏ một vết');
}

window.addEventListener('keydown', (e) => {
  if (!state.info || e.ctrlKey || e.metaKey || e.altKey || document.body.classList.contains('lib-mode')) return;
  if (e.target instanceof HTMLInputElement && (e.target.type === 'text' || e.target.type === 'number')) return;
  if (e.target instanceof HTMLTextAreaElement) return;
  const k = e.key.toLowerCase();
  if (k === 'q') { setSpotTool(!sp.on); return; }
  if (!sp.on) return;
  if (e.key === ' ') {
    e.preventDefault();
    if (!sp.panKey) { sp.panKey = true; spotCanvas.classList.add('pan'); drawSpots(); }
    return;
  }
  if (e.key === 'Escape') { if (sp.sel >= 0) { sp.sel = -1; syncSpots(); } else setSpotTool(false); }
  if ((e.key === 'Delete' || e.key === 'Backspace') && sp.sel >= 0) { e.preventDefault(); deleteSpot(sp.sel); }
  if (e.key === '[' || e.key === ']') {
    const f = e.key === ']' ? 1.2 : 1 / 1.2;
    if (sp.sel >= 0) {
      const list = spots().slice();
      list[sp.sel] = { ...list[sp.sel], radius: round5(Math.min(0.15, Math.max(0.002, list[sp.sel].radius * f))) };
      setSpots(list);
      requestRender();
      clearTimeout(sp.sizeTimer);
      sp.sizeTimer = setTimeout(() => commit('Xoá vết: đổi cỡ'), 500);
    } else {
      sp.size = Math.min(0.15, Math.max(0.002, sp.size * f));
    }
    syncSpots();
  }
});
window.addEventListener('keyup', (e) => {
  if (e.key === ' ' && sp.panKey) { sp.panKey = false; spotCanvas.classList.remove('pan'); drawSpots(); }
});

new ResizeObserver(() => drawSpots()).observe(viewer);
syncSpots();
