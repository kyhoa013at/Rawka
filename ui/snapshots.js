// Snapshot và bản sao ảo trong trình chỉnh sửa.
//
// Snapshot: trạng thái chỉnh sửa có tên, lưu trong sidecar của ảnh (độc lập với lịch sử, không
// bị cắt khi lịch sử dài). Áp snapshot = một bước lịch sử mới, nên Ctrl+Z quay lại được.
// Bản sao ảo: bộ chỉnh sửa thứ hai (thứ ba…) cho cùng file RAW, tên `ANH#n.EXT` (xem
// crates/rawka-engine/src/vcopy.rs); thư viện, xuất, preset coi nó như một ảnh riêng.
// Dùng chung `invoke`, `$`, `state`, `DEFAULTS`, `clone`, `commit`, `syncControls`,
// `requestRender`, `saveNow`, `openPath`, `showError` của main.js.
'use strict';

window.Snapshots = (() => {
  let list = [];
  let path = null;

  const fileName = (p) => p.split(/[\\/]/).pop();

  function load(info) {
    path = info ? info.path : null;
    list = info && Array.isArray(info.snapshots) ? info.snapshots : [];
    $('snap-form').classList.add('hidden');
    $('btn-snap-add').disabled = !info;
    $('btn-vcopy').disabled = !info;
    render();
  }

  async function persist() {
    if (!path) return;
    try {
      await invoke('save_snapshots', { path, snapshots: list });
    } catch (e) {
      showError('Không lưu được snapshot', e);
    }
  }

  function apply(s) {
    if (!state.info || state.info.path !== path) return;
    state.params = { ...clone(DEFAULTS), ...clone(s.params) };
    cropBase = null;
    syncControls();
    requestRender();
    commit(`Snapshot: ${s.name}`);
  }

  function render() {
    const ul = $('snapshots');
    ul.innerHTML = '';
    for (const s of list) {
      const li = document.createElement('li');
      const name = document.createElement('span');
      name.className = 'name';
      name.textContent = s.name;
      name.title = s.created ? `Tạo lúc ${new Date(s.created * 1000).toLocaleString()}` : s.name;
      name.onclick = () => apply(s);
      const upd = document.createElement('button');
      upd.className = 'link';
      upd.textContent = '↻';
      upd.title = 'Ghi đè bằng chỉnh sửa hiện tại';
      upd.onclick = () => {
        if (upd.dataset.confirm !== '1') { upd.dataset.confirm = '1'; upd.textContent = 'Ghi đè?'; return; }
        s.params = clone(state.params);
        s.created = Math.floor(Date.now() / 1000);
        persist();
        render();
      };
      const del = document.createElement('button');
      del.className = 'link';
      del.textContent = '×';
      del.title = 'Xoá snapshot';
      del.onclick = () => {
        if (del.dataset.confirm !== '1') { del.dataset.confirm = '1'; del.textContent = 'Xoá?'; return; }
        list = list.filter((x) => x !== s);
        persist();
        render();
      };
      li.append(name, upd, del);
      ul.appendChild(li);
    }
    $('snap-hint').classList.toggle('hidden', list.length === 0);
  }

  function defaultName() {
    const d = new Date();
    const pad = (n) => String(n).padStart(2, '0');
    return `Snapshot ${list.length + 1} · ${pad(d.getDate())}/${pad(d.getMonth() + 1)} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  $('btn-snap-add').onclick = () => {
    const f = $('snap-form');
    f.classList.toggle('hidden');
    if (!f.classList.contains('hidden')) {
      $('snap-name').value = defaultName();
      $('snap-name').select();
    }
  };
  $('snap-cancel').onclick = () => $('snap-form').classList.add('hidden');
  $('snap-form').addEventListener('submit', (e) => {
    e.preventDefault();
    const name = $('snap-name').value.trim();
    if (!name || !state.info) return;
    list = [...list, { name, params: clone(state.params), created: Math.floor(Date.now() / 1000) }];
    $('snap-form').classList.add('hidden');
    persist();
    render();
    $('status-render').textContent = `Đã lưu snapshot "${name}"`;
  });

  // Tạo bản sao ảo của `src` rồi mở nó. Ảnh đang mở: bắt đầu từ chỉnh sửa hiện tại.
  async function createCopy(src = state.info && state.info.path) {
    if (!src) return null;
    const current = state.info && state.info.path === src;
    if (current) await saveNow();
    try {
      const id = await invoke('create_virtual_copy', { path: src, params: current ? state.params : null });
      $('status-render').textContent = `Đã tạo bản sao ảo ${fileName(id)}`;
      return id;
    } catch (e) {
      showError('Không tạo được bản sao ảo', e);
      return null;
    }
  }

  $('btn-vcopy').onclick = async () => {
    const id = await createCopy();
    if (!id) return;
    if (window.Library) window.Library.reload(id);
    openPath(id);
  };

  window.addEventListener('keydown', (e) => {
    const t = e.target;
    if ((t instanceof HTMLInputElement && t.type === 'text') || t instanceof HTMLTextAreaElement) return;
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key === "'" && state.info) {
      e.preventDefault();
      $('btn-vcopy').click();
    }
  });

  load(null);
  return { load, createCopy };
})();
