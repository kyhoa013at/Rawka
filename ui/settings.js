// Sao chép / dán thiết lập, "Như ảnh trước", đồng bộ thiết lập trong Thư viện.
//
// Thiết lập sao chép là một phần tham số theo nhóm (GROUPS/groupOf của main.js, giống preset),
// giữ trong localStorage nên còn sau khi khởi động lại. Dán = ghép vào tham số ảnh đích (như áp
// preset): ảnh đang mở được áp trong giao diện (có bước lịch sử, Ctrl+Z được), ảnh khác chỉ ghi
// sidecar qua engine. Dùng chung `invoke`, `$`, `state`, `clone`, `mergeParams`, `groupOf`,
// `commit`, `syncControls`, `requestRender`, `saveNow`, `setBusy`, `showError` của main.js.
'use strict';

window.Settings = (() => {
  const CLIP_KEY = 'rawka.settings.clipboard';
  const GROUPS_KEY = 'rawka.settings.groups';
  // Mặc định như Lightroom: không chép cắt/xoay và mặt nạ (gắn với bố cục từng ảnh).
  const DEFAULT_GROUPS = ['wb', 'tone', 'detail', 'lens', 'effects'];
  const GROUP_NAMES = { wb: 'cân trắng', tone: 'tông & màu', detail: 'chi tiết', lens: 'ống kính', effects: 'hiệu ứng', geometry: 'cắt & xoay', masks: 'mặt nạ', spots: 'xoá vết' };

  let clip = null; // { params, groups, source }
  let previous = null; // tham số đầy đủ (trừ mặt nạ) của ảnh vừa rời
  try {
    clip = JSON.parse(localStorage.getItem(CLIP_KEY) || 'null');
  } catch {
    clip = null;
  }

  const fileName = (p) => p.split(/[\\/]/).pop();

  function pick(params, groups) {
    const g = new Set(groups);
    const out = {};
    for (const [k, v] of Object.entries(params)) if (g.has(groupOf(k))) out[k] = clone(v);
    return out;
  }

  function savedGroups() {
    try {
      const g = JSON.parse(localStorage.getItem(GROUPS_KEY) || 'null');
      return Array.isArray(g) ? g : DEFAULT_GROUPS;
    } catch {
      return DEFAULT_GROUPS;
    }
  }

  // Hộp thoại chọn nhóm; trả về danh sách nhóm hoặc null nếu huỷ.
  function askGroups(title, sub, okLabel) {
    const dlg = $('copy-dialog');
    const boxes = [...dlg.querySelectorAll('.copy-groups input')];
    const sel = new Set(savedGroups());
    for (const b of boxes) b.checked = sel.has(b.dataset.group);
    $('copy-title').textContent = title;
    $('copy-sub').textContent = sub;
    $('copy-ok').textContent = okLabel;
    const sync = () => { $('copy-ok').disabled = !boxes.some((b) => b.checked); };
    sync();
    dlg.oninput = sync;
    $('copy-all').onclick = () => { boxes.forEach((b) => { b.checked = true; }); sync(); };
    $('copy-none').onclick = () => { boxes.forEach((b) => { b.checked = false; }); sync(); };
    return new Promise((resolve) => {
      const finish = (groups) => {
        $('copy-ok').onclick = null;
        $('copy-cancel').onclick = null;
        dlg.oncancel = null;
        dlg.onkeydown = null;
        if (dlg.open) dlg.close();
        if (groups) localStorage.setItem(GROUPS_KEY, JSON.stringify(groups));
        resolve(groups);
      };
      $('copy-ok').onclick = () => finish(boxes.filter((b) => b.checked).map((b) => b.dataset.group));
      $('copy-cancel').onclick = () => finish(null);
      dlg.oncancel = (e) => { e.preventDefault(); finish(null); }; // Esc
      dlg.onkeydown = (e) => {
        if (e.key === 'Enter' && !$('copy-ok').disabled) { e.preventDefault(); $('copy-ok').click(); }
      };
      dlg.showModal();
    });
  }

  function describe(groups) {
    return groups.map((g) => GROUP_NAMES[g] || g).join(', ');
  }

  function renderHint() {
    const has = !!state.info;
    $('btn-copy').disabled = !has;
    $('btn-paste').disabled = !has || !clip;
    $('btn-previous').disabled = !has || !previous;
    $('clip-hint').textContent = clip ? `Đã sao chép từ ${clip.source}: ${describe(clip.groups)}.` : '';
    if (window.Library) window.Library.refreshActions();
  }

  // Tham số đã lưu của một file (ảnh đang mở: tham số hiện tại trong giao diện).
  async function paramsOf(path) {
    if (state.info && state.info.path === path) return clone(state.params);
    return { ...clone(DEFAULTS), ...(await invoke('read_params', { path })) };
  }

  async function copyFrom(path) {
    if (!path) return false;
    let params;
    try {
      params = await paramsOf(path);
    } catch (e) {
      showError('Không đọc được thiết lập', e);
      return false;
    }
    const groups = await askGroups('Sao chép thiết lập', fileName(path), 'Sao chép');
    if (!groups) return false;
    clip = { params: pick(params, groups), groups, source: fileName(path) };
    localStorage.setItem(CLIP_KEY, JSON.stringify(clip));
    renderHint();
    $('status-render').textContent = `Đã sao chép thiết lập (${describe(groups)})`;
    return true;
  }

  // Ghép `partial` vào ảnh đang mở, thành một bước lịch sử.
  function applyHere(label, partial) {
    if (!state.info) return;
    state.params = mergeParams(state.params, partial);
    cropBase = null;
    syncControls();
    requestRender();
    commit(label);
  }

  // Ghép `partial` vào nhiều file. Ảnh đang mở áp trong giao diện để lịch sử và sidecar không bị
  // ghi đè lẫn nhau; các ảnh khác ghi sidecar qua engine.
  async function applyToPaths(label, partial, paths) {
    if (!paths.length) return;
    const current = !!state.info && paths.includes(state.info.path);
    const others = paths.filter((x) => !state.info || x !== state.info.path);
    if (current) {
      applyHere(label, partial);
      // Ghi sidecar ngay để thumbnail trong Thư viện dựng lại theo thiết lập mới.
      await saveNow();
      if (window.Library) window.Library.refreshThumbs([state.info.path]);
    }
    if (!others.length) {
      $('status-render').textContent = `${label}: 1 ảnh`;
      return;
    }
    setBusy(true, `${label} cho ${others.length} ảnh…`);
    try {
      const res = await invoke('apply_params_to_files', { label, params: partial, paths: others });
      const failed = res.failed || [];
      $('status-render').textContent = `${label}: ${res.applied + (current ? 1 : 0)} ảnh` +
        (failed.length ? ` · lỗi ${failed.length}: ${failed.map((f) => fileName(f[0])).join(', ')}` : '');
      if (window.Library) window.Library.refreshThumbs(others);
    } catch (e) {
      showError(`${label} thất bại`, e);
    } finally {
      setBusy(false);
    }
  }

  function paste(paths) {
    if (!clip) {
      $('status-render').textContent = 'Chưa sao chép thiết lập nào (Ctrl+Shift+C)';
      return;
    }
    return applyToPaths('Dán thiết lập', clip.params, paths);
  }

  // Thư viện: chép thiết lập của ảnh nguồn sang các ảnh còn lại (Sync Settings của Lightroom).
  async function sync(source, paths) {
    const targets = paths.filter((p) => p !== source);
    if (!source || !targets.length) return;
    let params;
    try {
      params = await paramsOf(source);
    } catch (e) {
      showError('Không đọc được thiết lập', e);
      return;
    }
    const groups = await askGroups('Đồng bộ thiết lập', `Từ ${fileName(source)} sang ${targets.length} ảnh`, 'Đồng bộ');
    if (!groups) return;
    await applyToPaths(`Đồng bộ từ ${fileName(source)}`, pick(params, groups), targets);
  }

  // Gọi khi rời một ảnh (trước khi mở ảnh khác): nhớ tham số cho "Như ảnh trước".
  function leaving() {
    if (!state.info) return;
    const p = clone(state.params);
    delete p.masks;
    delete p.spots;
    previous = { params: p, source: fileName(state.info.path) };
  }

  function applyPrevious() {
    if (!state.info || !previous) return;
    applyHere(`Như ảnh trước (${previous.source})`, previous.params);
  }

  $('btn-copy').onclick = () => state.info && copyFrom(state.info.path);
  $('btn-paste').onclick = () => state.info && paste([state.info.path]);
  $('btn-previous').onclick = applyPrevious;

  // Phím trong trình chỉnh sửa; Thư viện chặn phím riêng của nó (library.js, capture).
  window.addEventListener('keydown', (e) => {
    const t = e.target;
    if ((t instanceof HTMLInputElement && t.type === 'text') || t instanceof HTMLTextAreaElement) return;
    if (!state.info || !(e.ctrlKey || e.metaKey)) return;
    const k = e.key.toLowerCase();
    if (e.shiftKey && !e.altKey && k === 'c') { e.preventDefault(); copyFrom(state.info.path); }
    if (e.shiftKey && !e.altKey && k === 'v') { e.preventDefault(); paste([state.info.path]); }
    if (e.altKey && !e.shiftKey && k === 'v') { e.preventDefault(); applyPrevious(); }
  });

  renderHint();
  return { copyFrom, paste, sync, leaving, renderHint, hasClip: () => !!clip };
})();
