// Hộp thoại Xuất: định dạng (JPEG / TIFF 16-bit), chất lượng, không gian màu, kích thước, làm nét
// đầu ra, ghi thông tin chụp (EXIF/XMP).
// Một ảnh (ảnh đang chỉnh, theo tham số hiện tại) hoặc nhiều ảnh (chọn trong Thư viện, theo
// sidecar của từng ảnh) vào một thư mục. Dùng chung `T`, `invoke`, `$`, `state`, `saveNow`,
// `setBusy`, `showError` của main.js.
'use strict';

window.Exporter = (() => {
  const OPTS_KEY = 'rawka.export.options';
  const DEFAULT_WM = {
    enabled: false, kind: 'text', text: '', font: '', color: '#ffffff', shadow: true, image: '',
    size: 3, opacity: 70, anchor: 'bottom_right', margin: 2.5,
  };
  const DEFAULT_OPTS = {
    format: 'jpeg', quality: 92, color_space: 'srgb', long_edge: 0, output_sharpen: 'none', metadata: true,
    watermark: DEFAULT_WM, name_template: '{name}',
  };
  const ANCHORS = ['top_left', 'top', 'top_right', 'left', 'center', 'right', 'bottom_left', 'bottom', 'bottom_right'];
  const ANCHOR_ARROWS = ['↖', '↑', '↗', '←', '•', '→', '↙', '↓', '↘'];
  // Phần watermark không có ô nhập riêng (chọn qua nút).
  const wm = { kind: 'text', anchor: 'bottom_right', font: '', image: '' };
  const EXT = { jpeg: 'jpg', tiff16: 'tif' };
  const FILTER = { jpeg: { name: 'JPEG', extensions: ['jpg', 'jpeg'] }, tiff16: { name: 'TIFF', extensions: ['tif', 'tiff'] } };

  const dlg = $('export-dialog');
  let mode = null; // { kind: 'single' } | { kind: 'batch', paths }
  let running = false;

  function loadOpts() {
    try {
      const o = { ...DEFAULT_OPTS, ...JSON.parse(localStorage.getItem(OPTS_KEY) || '{}') };
      o.watermark = { ...DEFAULT_WM, ...(o.watermark || {}) };
      return o;
    } catch {
      return { ...DEFAULT_OPTS };
    }
  }

  function readForm() {
    const resize = $('exp-resize').checked;
    return {
      format: $('exp-format').value,
      quality: Math.max(1, Math.min(100, Number($('exp-quality').value) || 92)),
      color_space: $('exp-space').value,
      long_edge: resize ? Math.max(16, Number($('exp-long-edge').value) || 0) : 0,
      output_sharpen: $('exp-sharpen').value,
      metadata: $('exp-metadata').checked,
      name_template: $('exp-name').value.trim() || '{name}',
      watermark: {
        enabled: $('wm-on').checked,
        kind: wm.kind,
        text: $('wm-text').value,
        font: wm.font,
        color: $('wm-color').value,
        shadow: $('wm-shadow').checked,
        image: wm.image,
        size: Number($('wm-size').value),
        opacity: Number($('wm-opacity').value),
        anchor: wm.anchor,
        margin: Number($('wm-margin').value),
      },
    };
  }

  const fileName = (p) => (p ? p.split(/[\\/]/).pop() : '');

  // Ví dụ tên file theo mẫu (gần đúng: dùng thông tin ảnh đang mở nếu có).
  function nameExample(tpl) {
    const now = new Date();
    const pad = (n) => String(n).padStart(2, '0');
    const info = state.info;
    const d = info && info.timestamp ? new Date(info.timestamp * 1000) : now;
    const first = mode && mode.kind === 'batch' ? mode.paths[0] : info && info.path;
    const name = (fileName(first) || 'IMG_0001.CR3').replace(/\.[^.]+$/, '').replace(/#(\d+)$/, '_vc$1');
    const vals = {
      name, date: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`,
      time: `${pad(d.getHours())}-${pad(d.getMinutes())}-${pad(d.getSeconds())}`,
      year: String(d.getFullYear()), month: pad(d.getMonth() + 1), day: pad(d.getDate()),
      camera: info ? `${info.make} ${info.model}`.trim() : 'Canon EOS R6', lens: info ? info.lens : '',
      iso: info && info.iso ? String(Math.round(info.iso)) : '100', rating: '0',
    };
    let out = tpl.replace(/\{(\w+)(?::(\d))?\}/g, (m, k, w) => {
      if (k === 'seq') return String(1).padStart(Number(w || 0), '0');
      return k in vals ? vals[k] : m;
    });
    out = out.replace(/[\\/:*?"<>|#]/g, '_').trim();
    return `${out || name}.${EXT[$('exp-format').value]}`;
  }

  // Xem trước watermark trên khung ảnh thu nhỏ (chữ vẽ bằng phông của trình duyệt: gần đúng).
  let wmImage = null; // { path, img }
  function drawPreview() {
    const c = $('wm-preview'), g = c.getContext('2d');
    const src = mode && mode.kind === 'single' ? $('canvas') : null;
    let W = c.width, H = c.height;
    if (src && src.width) { H = Math.round(W * src.height / src.width); if (c.height !== H) c.height = H; }
    g.clearRect(0, 0, W, H);
    if (src && src.width) g.drawImage(src, 0, 0, W, H);
    else { g.fillStyle = '#55555c'; g.fillRect(0, 0, W, H); }
    const o = readForm().watermark;
    if (!o.enabled) return;
    const short = Math.min(W, H), m = (o.margin / 100) * short;
    let w, h, draw;
    if (o.kind === 'text') {
      if (!o.text.trim()) return;
      const lines = o.text.split('\n');
      const px = Math.max(3, (o.size / 100) * short);
      g.font = `${px * 0.8}px "Noto Sans", "Segoe UI", Arial, sans-serif`;
      w = Math.max(...lines.map((l) => g.measureText(l).width)); h = px * lines.length;
      draw = (x, y) => {
        g.textBaseline = 'top';
        lines.forEach((l, i) => {
          const lx = x + w - g.measureText(l).width;
          if (o.shadow) { g.fillStyle = 'rgba(0,0,0,.5)'; g.fillText(l, lx + px * 0.05, y + i * px + px * 0.05); }
          g.fillStyle = o.color; g.fillText(l, lx, y + i * px);
        });
      };
    } else {
      if (!wmImage || wmImage.path !== o.image || !wmImage.img.complete || !wmImage.img.naturalWidth) return;
      const im = wmImage.img;
      w = (o.size / 100) * W; h = w * im.naturalHeight / im.naturalWidth;
      draw = (x, y) => g.drawImage(im, x, y, w, h);
    }
    const a = ANCHORS.indexOf(o.anchor), col = a % 3, row = Math.floor(a / 3);
    const x = col === 0 ? m : col === 1 ? (W - w) / 2 : W - m - w;
    const y = row === 0 ? m : row === 1 ? (H - h) / 2 : H - m - h;
    g.globalAlpha = o.opacity / 100;
    draw(x, y);
    g.globalAlpha = 1;
  }

  function loadWmImage(path) {
    if (!path) { wmImage = null; return; }
    if (wmImage && wmImage.path === path) return;
    const img = new Image();
    img.onload = drawPreview;
    wmImage = { path, img };
    invoke('watermark_preview', { path })
      .then((buf) => {
        if (!wmImage || wmImage.path !== path) return;
        img.src = URL.createObjectURL(new Blob([buf], { type: 'image/png' }));
      })
      .catch(() => { /* không xem trước được: vẫn xuất bình thường */ });
  }

  function syncWm() {
    const on = $('wm-on').checked;
    $('wm-body').classList.toggle('off', !on);
    for (const b of document.querySelectorAll('#wm-kind button')) b.classList.toggle('active', b.dataset.kind === wm.kind);
    $('wm-text-opts').classList.toggle('hidden', wm.kind !== 'text');
    $('wm-image-opts').classList.toggle('hidden', wm.kind !== 'image');
    for (const b of $('wm-anchor').children) b.classList.toggle('active', b.dataset.anchor === wm.anchor);
    $('wm-font-name').textContent = wm.font ? fileName(wm.font) : 'Phông hệ thống';
    $('wm-font-name').title = wm.font;
    $('wm-font-clear').classList.toggle('hidden', !wm.font);
    $('wm-image-name').textContent = wm.image ? fileName(wm.image) : 'Chưa chọn';
    $('wm-image-name').title = wm.image;
    $('wm-size').min = wm.kind === 'text' ? 0.5 : 2;
    $('wm-size-val').textContent = `${Number($('wm-size').value)}%`;
    $('wm-opacity-val').textContent = `${$('wm-opacity').value}%`;
    $('wm-margin-val').textContent = `${Number($('wm-margin').value)}%`;
    loadWmImage(wm.kind === 'image' ? wm.image : '');
    drawPreview();
  }

  function syncForm() {
    const o = readForm();
    $('exp-quality-row').classList.toggle('hidden', o.format !== 'jpeg');
    $('exp-quality-val').textContent = o.quality;
    $('exp-long-edge').disabled = !$('exp-resize').checked;
    const hints = [];
    if (o.color_space === 'pro_photo' && o.format === 'jpeg')
      hints.push('ProPhoto rất rộng: JPEG 8-bit dễ bị sọc ở vùng chuyển màu, nên dùng TIFF 16-bit.');
    if (o.color_space !== 'srgb')
      hints.push('Ảnh có nhúng hồ sơ màu; trang web và ứng dụng không quản lý màu sẽ hiển thị nhạt hơn.');
    if (o.format === 'tiff16') hints.push('TIFF 16-bit nén không mất dữ liệu, khoảng 6 byte mỗi điểm ảnh.');
    if (o.watermark.enabled && o.watermark.kind === 'image' && !o.watermark.image) hints.push('Chưa chọn ảnh watermark.');
    $('exp-hint').textContent = hints.join(' ');
    $('exp-name-eg').textContent = nameExample(o.name_template);
    syncWm();
  }

  function open(m) {
    if (running) return;
    mode = m;
    const o = loadOpts();
    $('exp-format').value = o.format;
    $('exp-quality').value = o.quality;
    $('exp-space').value = o.color_space;
    $('exp-resize').checked = o.long_edge > 0;
    $('exp-long-edge').value = o.long_edge > 0 ? o.long_edge : 2048;
    $('exp-sharpen').value = o.output_sharpen;
    $('exp-metadata').checked = o.metadata !== false;
    $('exp-name').value = o.name_template || '{name}';
    $('exp-name-row').classList.toggle('hidden', m.kind !== 'batch');
    const w = o.watermark;
    $('wm-on').checked = !!w.enabled;
    $('wm-text').value = w.text;
    $('wm-color').value = w.color;
    $('wm-shadow').checked = !!w.shadow;
    $('wm-size').value = w.size;
    $('wm-opacity').value = w.opacity;
    $('wm-margin').value = w.margin;
    Object.assign(wm, { kind: w.kind, anchor: w.anchor, font: w.font, image: w.image });
    $('exp-title').textContent = m.kind === 'batch' ? `Xuất ${m.paths.length} ảnh` : 'Xuất ảnh';
    $('exp-sub').textContent = m.kind === 'batch'
      ? 'Mỗi ảnh xuất theo chỉnh sửa đã lưu của nó, vào thư mục bạn chọn.'
      : state.info.path.split(/[\\/]/).pop();
    $('exp-go').textContent = m.kind === 'batch' ? 'Chọn thư mục và xuất…' : 'Xuất…';
    $('exp-progress').classList.add('hidden');
    $('exp-go').disabled = false;
    syncForm();
    dlg.showModal();
  }

  async function go() {
    const opts = readForm();
    localStorage.setItem(OPTS_KEY, JSON.stringify(opts));
    if (opts.watermark.enabled && opts.watermark.kind === 'image' && !opts.watermark.image) {
      showError('Thiếu ảnh watermark', 'Chọn file ảnh, hoặc tắt watermark.');
      return;
    }
    if (mode.kind === 'single') {
      // Bản sao ảo ANH#2.CR3 -> ANH_vc2 (như xuất hàng loạt).
      let base = state.info.path.replace(/\.[^./\\]+$/, '');
      if (state.info.original) base = base.replace(/#(\d+)$/, '_vc$1');
      const out = await T.dialog.save({ defaultPath: `${base}.${EXT[opts.format]}`, filters: [FILTER[opts.format]] });
      if (!out) return;
      dlg.close();
      setBusy(true, `Đang xuất ${opts.format === 'tiff16' ? 'TIFF 16-bit' : 'JPEG'}…`);
      try {
        const ms = await invoke('export_image', { params: state.params, outPath: out, options: opts });
        $('status-render').textContent = `Đã xuất ${out} (${(ms / 1000).toFixed(1)} s)`;
      } catch (e) {
        showError('Xuất thất bại', e);
      } finally {
        setBusy(false);
      }
      return;
    }
    const dir = await T.dialog.open({ directory: true, multiple: false, title: 'Thư mục lưu ảnh xuất' });
    if (!dir) return;
    if (state.info) await saveNow(); // ảnh đang chỉnh: ghi nốt sidecar trước khi đọc lại
    running = true;
    $('exp-go').disabled = true;
    $('exp-progress').classList.remove('hidden');
    $('exp-bar').value = 0;
    $('exp-bar').max = mode.paths.length;
    $('exp-status').textContent = `0 / ${mode.paths.length}`;
    const unlisten = await T.event.listen('export-progress', (ev) => {
      const { done, total, path } = ev.payload;
      $('exp-bar').value = done;
      $('exp-status').textContent = `${done} / ${total} · ${path.split(/[\\/]/).pop()}`;
    });
    try {
      const r = await invoke('export_batch', { paths: mode.paths, outDir: dir, options: opts });
      let msg = `Đã xuất ${r.exported.length} ảnh vào ${dir} (${(r.ms / 1000).toFixed(1)} s)`;
      if (r.cancelled) msg += ', đã huỷ phần còn lại';
      if (r.failed.length) {
        msg += `; ${r.failed.length} ảnh lỗi`;
        console.error('Xuất lỗi', r.failed);
      }
      $('status-render').textContent = msg;
      dlg.close();
      if (r.failed.length) showError(`${r.failed.length} ảnh xuất lỗi`, r.failed.map(([p, e]) => `${p.split(/[\\/]/).pop()}: ${e}`).join('; '));
    } catch (e) {
      showError('Xuất thất bại', e);
    } finally {
      unlisten();
      running = false;
      $('exp-go').disabled = false;
    }
  }

  $('exp-form').addEventListener('input', syncForm);
  $('exp-form').addEventListener('change', syncForm);
  ANCHORS.forEach((a, i) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.dataset.anchor = a;
    b.textContent = ANCHOR_ARROWS[i];
    b.onclick = () => { wm.anchor = a; syncForm(); };
    $('wm-anchor').appendChild(b);
  });
  for (const b of document.querySelectorAll('#wm-kind button')) {
    b.onclick = () => {
      wm.kind = b.dataset.kind;
      // Cỡ mặc định hợp lý khi đổi loại: chữ ~3% cạnh ngắn, ảnh ~15% bề rộng.
      $('wm-size').value = wm.kind === 'text' ? 3 : 15;
      syncForm();
    };
  }
  const pick = async (filters) => {
    if (!T) return null;
    const p = await T.dialog.open({ multiple: false, directory: false, filters });
    return typeof p === 'string' ? p : null;
  };
  $('wm-image').onclick = async () => {
    const p = await pick([{ name: 'Ảnh', extensions: ['png', 'jpg', 'jpeg'] }]);
    if (p) { wm.image = p; syncForm(); }
  };
  $('wm-font').onclick = async () => {
    const p = await pick([{ name: 'Phông chữ', extensions: ['ttf', 'otf', 'ttc'] }]);
    if (p) { wm.font = p; syncForm(); }
  };
  $('wm-font-clear').onclick = () => { wm.font = ''; syncForm(); };
  for (const id of ['exp-name', 'wm-text']) $(id).addEventListener('keydown', (e) => e.stopPropagation());
  $('exp-go').onclick = (e) => { e.preventDefault(); go(); };
  $('exp-cancel').onclick = (e) => {
    e.preventDefault();
    if (running) invoke('cancel_export'); else dlg.close();
  };
  dlg.addEventListener('cancel', (e) => {
    // Esc trong lúc xuất hàng loạt: huỷ xuất thay vì đóng hộp thoại.
    if (running) { e.preventDefault(); invoke('cancel_export'); }
  });

  return {
    openSingle: () => state.info && open({ kind: 'single' }),
    openBatch: (paths) => paths.length && open({ kind: 'batch', paths }),
  };
})();
