// Hộp thoại Xuất: định dạng (JPEG / TIFF 16-bit), chất lượng, không gian màu, kích thước, làm nét
// đầu ra, ghi thông tin chụp (EXIF/XMP).
// Một ảnh (ảnh đang chỉnh, theo tham số hiện tại) hoặc nhiều ảnh (chọn trong Thư viện, theo
// sidecar của từng ảnh) vào một thư mục. Dùng chung `T`, `invoke`, `$`, `state`, `saveNow`,
// `setBusy`, `showError` của main.js.
'use strict';

window.Exporter = (() => {
  const OPTS_KEY = 'rawka.export.options';
  const DEFAULT_OPTS = { format: 'jpeg', quality: 92, color_space: 'srgb', long_edge: 0, output_sharpen: 'none', metadata: true };
  const EXT = { jpeg: 'jpg', tiff16: 'tif' };
  const FILTER = { jpeg: { name: 'JPEG', extensions: ['jpg', 'jpeg'] }, tiff16: { name: 'TIFF', extensions: ['tif', 'tiff'] } };

  const dlg = $('export-dialog');
  let mode = null; // { kind: 'single' } | { kind: 'batch', paths }
  let running = false;

  function loadOpts() {
    try {
      return { ...DEFAULT_OPTS, ...JSON.parse(localStorage.getItem(OPTS_KEY) || '{}') };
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
    };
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
    $('exp-hint').textContent = hints.join(' ');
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
