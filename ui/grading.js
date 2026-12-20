// Color Grading: bánh xe màu cho vùng tối / trung tính / vùng sáng / toàn ảnh (params.grading).
// Góc trên bánh xe = góc sắc Oklch (giống engine, pipeline::grade), khoảng cách tới tâm = độ đậm.
// Dùng chung `$`, `state`, `getParam`, `setParam`, `sliders`, `requestRender`, `commit`, `DEFAULTS`,
// `clone`, `syncControls` của main.js.
'use strict';

(function () {
  const ZONE_NAMES = { shadows: 'vùng tối', midtones: 'trung tính', highlights: 'vùng sáng', global: 'toàn ảnh' };
  let zone = 'shadows';
  const wheel = $('grading-wheel');
  const g = wheel.getContext('2d');
  const W = wheel.width, R = W / 2 - 6;

  // Oklab (L, a, b) -> sRGB 8-bit, để vẽ đúng màu engine sẽ thêm vào.
  function oklabToSrgb(L, a, b) {
    const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
    const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
    const s_ = L - 0.0894841775 * a - 1.2914855480 * b;
    const l = l_ ** 3, m = m_ ** 3, s = s_ ** 3;
    const lin = [
      4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
      -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
      -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ];
    return lin.map((v) => {
      const x = Math.min(1, Math.max(0, v));
      return Math.round(255 * (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055));
    });
  }
  const hueColor = (h, c = 0.13, L = 0.72) => {
    const [r, gg, b] = oklabToSrgb(L, c * Math.cos((h * Math.PI) / 180), c * Math.sin((h * Math.PI) / 180));
    return `rgb(${r},${gg},${b})`;
  };

  // Nền bánh xe (vẽ một lần).
  const base = (() => {
    const img = g.createImageData(W, W);
    for (let y = 0; y < W; y++) {
      for (let x = 0; x < W; x++) {
        const dx = x - W / 2, dy = W / 2 - y;
        const r = Math.hypot(dx, dy);
        const i = (y * W + x) * 4;
        if (r > R + 1) { img.data[i + 3] = 0; continue; }
        const h = Math.atan2(dy, dx);
        const c = 0.15 * Math.min(1, r / R);
        const [cr, cg, cb] = oklabToSrgb(0.7, c * Math.cos(h), c * Math.sin(h));
        img.data[i] = cr; img.data[i + 1] = cg; img.data[i + 2] = cb;
        img.data[i + 3] = r > R ? Math.round(255 * (R + 1 - r)) : 255;
      }
    }
    return img;
  })();

  // Thanh Sắc độ: dải màu theo góc Oklch.
  for (const el of document.querySelectorAll('.grading-hue')) {
    const stops = [];
    for (let h = 0; h <= 360; h += 30) stops.push(hueColor(h));
    el.style.setProperty('--track', `linear-gradient(90deg, ${stops.join(', ')})`);
  }

  const wheelOf = (z) => getParam(`grading.${z}`) || { hue: 0, saturation: 0, luminance: 0 };

  function draw() {
    g.putImageData(base, 0, 0);
    const w = wheelOf(zone);
    const a = (w.hue * Math.PI) / 180, r = (w.saturation / 100) * R;
    const x = W / 2 + r * Math.cos(a), y = W / 2 - r * Math.sin(a);
    g.strokeStyle = 'rgba(0,0,0,.35)';
    g.lineWidth = 2;
    g.beginPath(); g.moveTo(W / 2, W / 2); g.lineTo(x, y); g.stroke();
    g.beginPath();
    g.arc(x, y, 9, 0, Math.PI * 2);
    g.fillStyle = w.saturation > 0 ? hueColor(w.hue, 0.15 * w.saturation / 100) : '#888';
    g.fill();
    g.lineWidth = 3;
    g.strokeStyle = '#fff';
    g.stroke();
    // Tab có màu thì gạch chân bằng màu đó.
    for (const b of $('grading-tabs').children) {
      const zw = wheelOf(b.dataset.zone);
      b.classList.toggle('tinted', zw.saturation > 0);
      b.style.setProperty('--zone-color', hueColor(zw.hue));
    }
    // Thanh Độ đậm theo sắc độ đang chọn.
    const sat = document.querySelector(`.grading-group[data-zone="${zone}"] .grading-sat`);
    if (sat) sat.style.setProperty('--track', `linear-gradient(90deg, #808080, ${hueColor(w.hue)})`);
  }

  function setZone(z) {
    zone = z;
    for (const b of $('grading-tabs').children) b.classList.toggle('active', b.dataset.zone === z);
    for (const el of document.querySelectorAll('.grading-group')) el.classList.toggle('hidden', el.dataset.zone !== z);
    draw();
  }
  $('grading-tabs').addEventListener('click', (e) => { if (e.target.dataset.zone) setZone(e.target.dataset.zone); });

  // Kéo trên bánh xe.
  let dragging = false;
  function pick(e) {
    const rc = wheel.getBoundingClientRect();
    const k = W / rc.width;
    const dx = (e.clientX - rc.left) * k - W / 2, dy = W / 2 - (e.clientY - rc.top) * k;
    let hue = (Math.atan2(dy, dx) * 180) / Math.PI;
    if (hue < 0) hue += 360;
    const sat = Math.min(100, (Math.hypot(dx, dy) / R) * 100);
    const cur = wheelOf(zone);
    // Shift: chỉ đổi độ đậm, giữ sắc độ.
    setParam(`grading.${zone}`, { ...cur, hue: e.shiftKey ? cur.hue : Math.round(hue), saturation: Math.round(sat) });
    sliders[`grading.${zone}.hue`].set(getParam(`grading.${zone}.hue`));
    sliders[`grading.${zone}.saturation`].set(getParam(`grading.${zone}.saturation`));
    draw();
    requestRender();
  }
  wheel.addEventListener('pointerdown', (e) => {
    if (!state.info) return;
    dragging = true;
    wheel.setPointerCapture(e.pointerId);
    pick(e);
  });
  wheel.addEventListener('pointermove', (e) => { if (dragging) pick(e); });
  const end = () => {
    if (!dragging) return;
    dragging = false;
    const w = wheelOf(zone);
    commit(`Color Grading ${ZONE_NAMES[zone]}: ${w.hue}°, ${w.saturation}`);
  };
  wheel.addEventListener('pointerup', end);
  wheel.addEventListener('pointercancel', end);
  wheel.addEventListener('dblclick', () => {
    if (!state.info) return;
    setParam(`grading.${zone}`, { ...wheelOf(zone), hue: 0, saturation: 0 });
    syncControls();
    requestRender();
    commit(`Color Grading ${ZONE_NAMES[zone]} mặc định`);
  });

  // Thanh trượt trong thẻ đổi thì vẽ lại bánh xe.
  $('grading-card').addEventListener('input', draw);

  $('grading-reset').onclick = () => {
    if (!state.info) return;
    setParam('grading', clone(DEFAULTS.grading));
    syncControls();
    requestRender();
    commit('Đặt lại Color Grading');
  };
  $('calib-reset').onclick = () => {
    if (!state.info) return;
    setParam('calibration', clone(DEFAULTS.calibration));
    syncControls();
    requestRender();
    commit('Đặt lại hiệu chỉnh màu máy');
  };

  window.syncGrading = draw;
  draw();
})();
