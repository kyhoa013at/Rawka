// Ghép ảnh: HDR (bù trừ sáng) và panorama, từ các ảnh đang chọn trong thư viện. Kết quả là một
// file DNG cạnh ảnh đầu tiên (kèm sidecar chỉnh sẵn), được thêm vào thư viện và chọn sẵn.
'use strict';

window.Merger = (() => {
  const $ = (id) => document.getElementById(id);
  const T = window.__TAURI__;
  const invoke = T ? T.core.invoke : null;
  const dlg = $('merge-dialog');
  let kind = 'hdr';
  let paths = [];
  let running = false;

  const name = (p) => p.split(/[\\/]/).pop();

  function open(k, list) {
    if (!invoke || running) return;
    kind = k;
    // Thứ tự theo tên file (thứ tự chụp), bản sao ảo quy về file gốc ở phía Rust.
    paths = [...list].sort((a, b) => name(a).localeCompare(name(b), undefined, { numeric: true }));
    const hdr = kind === 'hdr';
    $('merge-title').textContent = hdr ? 'Ghép HDR' : 'Ghép panorama';
    $('merge-sub').textContent = `${paths.length} ảnh: ${paths.slice(0, 4).map(name).join(', ')}${paths.length > 4 ? ', …' : ''}`;
    $('merge-hdr-opts').classList.toggle('hidden', !hdr);
    $('merge-pano-opts').classList.toggle('hidden', hdr);
    let hint = hdr
      ? 'Các ảnh phải cùng khung, chỉ khác phơi sáng (chân máy hoặc cầm tay chụp liên tiếp). Kết quả là DNG 16-bit tuyến tính, chỉnh tiếp như ảnh RAW.'
      : 'Các ảnh phải cùng tiêu cự, chụp xoay máy quanh một điểm, chồng lên nhau 25–50%. Kết quả là DNG 16-bit tuyến tính, chỉnh tiếp như ảnh RAW.';
    if (hdr && paths.length > 9) hint = 'Tối đa 9 ảnh cho một lần ghép HDR.';
    if (!hdr && paths.length > 20) hint = 'Tối đa 20 ảnh cho một panorama.';
    $('merge-hint').textContent = hint;
    $('merge-go').disabled = (hdr && paths.length > 9) || (!hdr && paths.length > 20);
    $('merge-progress').classList.add('hidden');
    dlg.showModal();
  }

  async function go() {
    running = true;
    $('merge-go').disabled = true;
    $('merge-progress').classList.remove('hidden');
    $('merge-bar').value = 0;
    $('merge-status').textContent = 'Bắt đầu…';
    for (const el of dlg.querySelectorAll('input, select')) el.disabled = true;
    const unlisten = await T.event.listen('merge-progress', (ev) => {
      $('merge-bar').value = ev.payload.frac;
      $('merge-status').textContent = `${ev.payload.step} · ${Math.round(ev.payload.frac * 100)}%`;
    });
    try {
      const args = { kind, paths };
      if (kind === 'hdr') args.hdr = { align: $('merge-align').checked, deghost: $('merge-deghost').checked };
      else args.pano = { projection: $('merge-proj').value, auto_crop: $('merge-crop').checked, lens_correction: $('merge-lens').checked };
      const r = await invoke('merge_photos', args);
      $('status-render').textContent = `Đã ghép ${name(r.path)} (${r.width}×${r.height}, ${(r.ms / 1000).toFixed(1)} s)`;
      dlg.close();
      if (window.Library) Library.reload(r.path);
    } catch (e) {
      const msg = String(e);
      if (!msg.includes('đã huỷ')) showError(kind === 'hdr' ? 'Ghép HDR thất bại' : 'Ghép panorama thất bại', e);
      else dlg.close();
    } finally {
      unlisten();
      running = false;
      $('merge-go').disabled = false;
      for (const el of dlg.querySelectorAll('input, select')) el.disabled = false;
    }
  }

  $('merge-go').onclick = go;
  $('merge-cancel').onclick = () => {
    if (running) invoke('cancel_merge');
    else dlg.close();
  };
  dlg.addEventListener('cancel', (e) => {
    if (running) { e.preventDefault(); invoke('cancel_merge'); }
  });

  return { open };
})();
