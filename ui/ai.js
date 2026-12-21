// Tính năng AI: tải gói chạy (ONNX Runtime + GPU) và mô hình khi dùng lần đầu, mặt nạ chủ thể,
// khử nhiễu AI (tạo DNG mới). Mô hình chạy trên máy, không gửi ảnh đi đâu.
'use strict';

window.AI = (() => {
  const $ = (id) => document.getElementById(id);
  const T = window.__TAURI__;
  const invoke = T ? T.core.invoke : null;
  const GPU_DECLINED = 'rawka.ai.gpuDeclined';
  let st = null;
  let busy = false;

  const size = (mb) => (mb >= 1000 ? `${(mb / 1000).toFixed(1)} GB` : `${Math.max(1, Math.round(mb))} MB`);

  async function refresh() {
    st = await invoke('ai_status');
    return st;
  }

  const recommended = () => st.packs.find((p) => p.recommended);
  const runtimeMissing = () => !st.runtime && !st.system_runtime && !st.packs.some((p) => p.ready);

  // ---------------------------------------------------------------- hộp thoại tải

  const dlg = $('ai-dialog');
  let resolveDlg = null;

  function item(id, title, detail, checked, locked) {
    const l = document.createElement('label');
    l.className = 'check';
    l.innerHTML = `<input type="checkbox" data-item="${id}" ${checked ? 'checked' : ''} ${locked ? 'disabled' : ''}/> <span><b></b> <span class="hint-inline"></span></span>`;
    l.querySelector('b').textContent = title;
    l.querySelector('.hint-inline').textContent = detail;
    return l;
  }

  function finish(ok) {
    if (resolveDlg) { const r = resolveDlg; resolveDlg = null; r(ok); }
    if (dlg.open) dlg.close();
  }

  /// Bảo đảm tính năng `feature` ('subject' | 'denoise') dùng được: tải những gì còn thiếu (hỏi
  /// trước). Trả về true khi đã sẵn sàng.
  async function ensure(feature) {
    if (!invoke) return false;
    await refresh();
    const model = st.models.find((m) => m.id === feature);
    const rec = recommended();
    const gpuOffer = rec && rec.id !== 'cpu' && !rec.ready && !localStorage.getItem(GPU_DECLINED);
    const needRuntime = runtimeMissing();
    if (model.ready && !needRuntime && !gpuOffer) return true;
    const list = $('ai-items');
    list.innerHTML = '';
    if (!model.ready) list.appendChild(item(`model:${model.id}`, model.title, `${size(model.size_mb)} · giấy phép ${model.license}`, true, true));
    if (rec && !rec.ready && (gpuOffer || needRuntime)) {
      const gpu = rec.id !== 'cpu';
      list.appendChild(item(`pack:${rec.id}`, gpu ? `Chạy trên ${rec.title}` : 'Thư viện chạy mô hình (CPU)',
        gpu ? `${size(rec.size_mb)} · nhanh hơn CPU khoảng 10 lần` : size(rec.size_mb), true, needRuntime && !gpu));
      if (gpu && needRuntime) {
        const cpu = st.packs.find((p) => p.id === 'cpu');
        if (cpu) list.appendChild(item('pack:cpu', 'Hoặc chỉ chạy CPU', size(cpu.size_mb), false, false));
      }
    }
    $('ai-title').textContent = feature === 'subject' ? 'Mặt nạ chủ thể cần tải mô hình AI' : 'Khử nhiễu AI cần tải mô hình';
    $('ai-sub').textContent = 'Mô hình chạy hoàn toàn trên máy này, ảnh không được gửi đi. Chỉ tải một lần.';
    $('ai-dir').textContent = st.models_dir ? `Lưu tại: ${st.models_dir}` : '';
    $('ai-progress').classList.add('hidden');
    $('ai-go').disabled = false;
    $('ai-go').textContent = 'Tải về';
    dlg.showModal();
    return new Promise((resolve) => { resolveDlg = resolve; });
  }

  async function install() {
    const chosen = [...dlg.querySelectorAll('input[data-item]')].filter((c) => c.checked).map((c) => c.dataset.item);
    const offered = [...dlg.querySelectorAll('input[data-item]')].map((c) => c.dataset.item);
    // Bỏ chọn GPU: không hỏi lại lần sau.
    for (const o of offered) if (o.startsWith('pack:') && o !== 'pack:cpu' && !chosen.includes(o)) localStorage.setItem(GPU_DECLINED, '1');
    // Cần thư viện chạy mà không chọn gói nào: lấy gói CPU.
    if (runtimeMissing() && !chosen.some((c) => c.startsWith('pack:'))) chosen.push('pack:cpu');
    // Gói chạy trước, mô hình sau.
    chosen.sort((a, b) => (a.startsWith('pack:') ? 0 : 1) - (b.startsWith('pack:') ? 0 : 1));
    busy = true;
    $('ai-go').disabled = true;
    $('ai-progress').classList.remove('hidden');
    for (const el of dlg.querySelectorAll('input')) el.disabled = true;
    let current = '';
    const unlisten = await T.event.listen('ai-progress', (ev) => {
      const { done, total } = ev.payload;
      $('ai-bar').max = total || 1;
      $('ai-bar').value = done;
      $('ai-status').textContent = `${current}: ${size(done / 1e6)} / ${size(total / 1e6)}`;
    });
    try {
      for (const c of chosen) {
        const [kind, id] = c.split(':');
        current = kind === 'pack' ? (st.packs.find((p) => p.id === id) || {}).title || id : (st.models.find((m) => m.id === id) || {}).title || id;
        $('ai-status').textContent = `${current}: đang tải…`;
        st = await invoke('ai_install', { kind, id });
      }
      if (st.restart_needed) $('status-render').textContent = 'Đã cài gói GPU: khởi động lại Rawka để AI chạy trên GPU.';
      finish(true);
    } catch (e) {
      if (!String(e).includes('đã huỷ')) { $('ai-status').textContent = `Thất bại: ${friendlyError(e)}`; showError('Tải mô hình AI thất bại', e); }
      finish(false);
    } finally {
      unlisten();
      busy = false;
    }
  }

  $('ai-go').onclick = install;
  $('ai-cancel').onclick = () => { if (busy) invoke('ai_cancel'); else finish(false); };
  dlg.addEventListener('cancel', (e) => { e.preventDefault(); if (busy) invoke('ai_cancel'); else finish(false); });

  // ---------------------------------------------------------------- cài đặt AI

  const setDlg = $('ai-settings');

  async function openSettings() {
    if (!invoke) return;
    await refresh();
    const ul = $('ai-packs');
    ul.innerHTML = '';
    const row = (title, detail, btn) => {
      const li = document.createElement('li');
      const s = document.createElement('span');
      s.innerHTML = '<b></b> <span class="hint-inline"></span>';
      s.querySelector('b').textContent = title;
      s.querySelector('.hint-inline').textContent = detail;
      li.appendChild(s);
      if (btn) li.appendChild(btn);
      ul.appendChild(li);
    };
    for (const p of st.packs) {
      const b = document.createElement('button');
      b.type = 'button';
      if (p.ready) {
        b.textContent = 'Xoá';
        b.onclick = async () => { st = await invoke('ai_remove_pack', { id: p.id }); openSettings(); };
      } else {
        b.textContent = 'Tải';
        b.onclick = async () => {
          localStorage.removeItem(GPU_DECLINED);
          setDlg.close();
          // Hộp thoại tải dùng lại: đề nghị đúng gói này.
          await ensure(st.models.find((m) => !m.ready) ? st.models.find((m) => !m.ready).id : 'denoise');
        };
      }
      row(p.title, `${size(p.size_mb)}${p.ready ? ' · đã cài' : ''}${p.recommended ? ' · nên dùng cho máy này' : ''}`, b);
    }
    for (const m of st.models) row(m.title, `${size(m.size_mb)} · ${m.license}${m.ready ? ' · đã tải' : ' · chưa tải'}`);
    const dev = st.device || (st.runtime ? 'chưa chạy lần nào' : st.system_runtime ? 'CPU (ONNX Runtime của hệ thống)' : 'chưa có thư viện chạy');
    $('ai-device').textContent = `Thiết bị: ${dev}${st.has_nvidia ? ' · có card NVIDIA' : ''}${st.restart_needed ? ' · khởi động lại để dùng gói mới' : ''}`;
    $('ai-settings-dir').textContent = st.models_dir ? `Thư mục: ${st.models_dir}` : '';
    if (!setDlg.open) setDlg.showModal();
  }
  $('ai-settings-close').onclick = () => setDlg.close();

  // ---------------------------------------------------------------- khử nhiễu AI

  const dnDlg = $('denoise-dialog');
  let dnRunning = false;

  function estimate() {
    if (!state.info || !st) return '';
    const mp = (state.info.width * state.info.height) / 1e6;
    const gpu = (st.device && st.device !== 'CPU') || st.packs.some((p) => p.ready && p.id !== 'cpu');
    const s = mp * (gpu ? 3.6 : 40);
    const t = s < 90 ? `${Math.round(s / 5) * 5 || 5} giây` : `${Math.round(s / 60)} phút`;
    return `Ảnh ${mp.toFixed(0)} MP: khoảng ${t} trên ${gpu ? 'GPU' : 'CPU'}.`;
  }

  async function openDenoise() {
    if (!state.info || !invoke) return;
    if (!(await ensure('denoise'))) return;
    await refresh();
    $('dn-est').textContent = estimate();
    $('dn-progress').classList.add('hidden');
    $('dn-go').disabled = false;
    $('dn-amount-val').textContent = $('dn-amount').value;
    dnDlg.showModal();
  }

  async function runDenoise() {
    dnRunning = true;
    $('dn-go').disabled = true;
    $('dn-amount').disabled = true;
    $('dn-progress').classList.remove('hidden');
    $('dn-bar').value = 0;
    $('dn-status').textContent = 'Bắt đầu…';
    await saveNow(); // chỉnh sửa hiện tại đi theo sang file mới
    const t0 = Date.now();
    const unlisten = await T.event.listen('merge-progress', (ev) => {
      const f = ev.payload.frac;
      $('dn-bar').value = f;
      const el = (Date.now() - t0) / 1000;
      const left = f > 0.08 ? Math.max(0, el / f - el) : null;
      $('dn-status').textContent = `${ev.payload.step} · ${Math.round(f * 100)}%${left !== null ? ` · còn khoảng ${left < 60 ? `${Math.round(left)} giây` : `${Math.round(left / 60)} phút`}` : ''}`;
    });
    try {
      const r = await invoke('ai_denoise', { path: state.info.path, strength: Number($('dn-amount').value) });
      dnDlg.close();
      await refresh();
      $('status-render').textContent = `Đã khử nhiễu: ${r.path.split(/[\\/]/).pop()} (${(r.ms / 1000).toFixed(0)} s, ${st.device || ''})`;
      if (window.Library) Library.reload(r.path);
      openPath(r.path);
    } catch (e) {
      if (String(e).includes('đã huỷ')) dnDlg.close();
      else {
        // Báo ngay trong hộp thoại (người dùng đang nhìn vào đó), chi tiết ở thanh trạng thái.
        $('dn-status').textContent = `Thất bại: ${friendlyError(e)}`;
        showError('Khử nhiễu AI thất bại', e);
      }
    } finally {
      unlisten();
      dnRunning = false;
      $('dn-go').disabled = false;
      $('dn-amount').disabled = false;
    }
  }

  $('dn-amount').oninput = () => { $('dn-amount-val').textContent = $('dn-amount').value; };
  $('dn-go').onclick = runDenoise;
  $('dn-cancel').onclick = () => { if (dnRunning) invoke('cancel_merge'); else dnDlg.close(); };
  dnDlg.addEventListener('cancel', (e) => { if (dnRunning) { e.preventDefault(); invoke('cancel_merge'); } });
  $('dn-settings').onclick = openSettings;
  const btn = $('btn-ai-denoise');
  if (btn) btn.onclick = openDenoise;

  return { ensure, openSettings, openDenoise, status: refresh };
})();
