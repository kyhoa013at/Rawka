// Thư viện ảnh: duyệt thư mục, lưới thumbnail (ảnh JPEG nhúng trong RAW), sao, nhãn màu, lọc,
// mở ảnh vào trình chỉnh sửa. Dùng chung `T`, `invoke`, `$`, `state`, `openPath`, `saveNow`,
// `RAW_EXTS`, `showError` của main.js (script thường, cùng phạm vi toàn cục).
'use strict';

window.Library = (() => {
  const LABEL_COLORS = [
    { id: 'red', name: 'Đỏ', color: '#e0474c', key: '6' },
    { id: 'yellow', name: 'Vàng', color: '#e6c229', key: '7' },
    { id: 'green', name: 'Lục', color: '#4cb050', key: '8' },
    { id: 'blue', name: 'Lam', color: '#3d7fe0', key: '9' },
    { id: 'purple', name: 'Tím', color: '#9a5ae0', key: null },
  ];
  const THUMB_EDGE = 512;
  const MAX_PARALLEL = 4;
  const RECENT_KEY = 'rawka.library.recent';
  const LAST_KEY = 'rawka.library.last';

  const lib = {
    active: false,
    folder: null,          // FolderListing hiện tại
    photos: [],            // tất cả ảnh trong thư mục
    view: [],              // ảnh sau lọc + sắp xếp
    selected: new Set(),
    focus: null,           // đường dẫn ảnh đang chọn chính (neo cho Shift)
    filter: { minRating: 0, labels: new Set(), edited: 'all', text: '' },
    sort: 'name',
    thumbs: new Map(),     // path -> { url, info } | { error }
    pending: new Map(),    // path -> Promise
    queue: [],
    running: 0,
    cells: new Map(),      // path -> phần tử ô lưới
    scanToken: 0,
  };

  const grid = $('lib-grid');
  const isRaw = (p) => RAW_EXTS.includes((p.split('.').pop() || '').toLowerCase());
  const baseName = (p) => p.split(/[\\/]/).pop();
  const dirName = (p) => p.replace(/[\\/][^\\/]*$/, '') || p;
  const byPath = (p) => lib.photos.find((x) => x.path === p);

  // ---------- Thumbnail ----------
  function loadThumb(path, priority = false) {
    const have = lib.thumbs.get(path);
    if (have) return Promise.resolve(have);
    if (lib.pending.has(path)) return lib.pending.get(path);
    const p = new Promise((resolve) => {
      const job = { path, resolve };
      if (priority) lib.queue.unshift(job); else lib.queue.push(job);
      pump();
    });
    lib.pending.set(path, p);
    return p;
  }

  function pump() {
    while (lib.running < MAX_PARALLEL && lib.queue.length) {
      const job = lib.queue.shift();
      lib.running++;
      invoke('library_thumb', { path: job.path, edge: THUMB_EDGE })
        .then((buf) => {
          const dv = new DataView(buf);
          const n = dv.getUint32(0, true);
          const info = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 4, n)));
          const url = URL.createObjectURL(new Blob([new Uint8Array(buf, 4 + n)], { type: 'image/jpeg' }));
          return { url, info };
        })
        .catch((e) => ({ error: String(e) }))
        .then((t) => {
          lib.running--;
          lib.pending.delete(job.path);
          lib.thumbs.set(job.path, t);
          job.resolve(t);
          applyThumb(job.path, t);
          pump();
        });
    }
  }

  function dropThumb(path) {
    const t = lib.thumbs.get(path);
    if (t && t.url) URL.revokeObjectURL(t.url);
    lib.thumbs.delete(path);
  }

  function clearThumbs() {
    lib.queue.length = 0;
    for (const p of [...lib.thumbs.keys()]) dropThumb(p);
  }

  function applyThumb(path, t) {
    const cell = lib.cells.get(path);
    if (cell) {
      const img = cell.querySelector('img');
      if (t.url) { img.src = t.url; cell.classList.remove('loading'); }
      else { cell.classList.remove('loading'); cell.classList.add('broken'); cell.title = `${baseName(path)}\n${t.error}`; }
    }
    if (path === lib.focus) renderInfo();
    for (const el of document.querySelectorAll('.film .thumb[data-path]')) {
      if (el.dataset.path === path && t.url) el.querySelector('img').src = t.url;
    }
    if (lib.sort === 'date' && t.info) scheduleResort();
  }

  let resortTimer = null;
  function scheduleResort() {
    clearTimeout(resortTimer);
    resortTimer = setTimeout(() => refreshView(), 400);
  }

  const observer = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      const path = e.target.dataset.path;
      observer.unobserve(e.target);
      loadThumb(path);
    }
  }, { root: grid, rootMargin: '400px 0px' });

  // ---------- Thư mục ----------
  async function openFolder(path, selectPath = null) {
    if (!path) return;
    const token = ++lib.scanToken;
    $('lib-path').textContent = baseName(path) || path;
    $('lib-path').title = path;
    let listing;
    try {
      listing = await invoke('library_scan', { path });
    } catch (e) {
      showError('Không đọc được thư mục', e);
      return;
    }
    if (token !== lib.scanToken) return;
    const same = lib.folder && lib.folder.path === listing.path;
    if (!same) {
      clearThumbs();
      lib.selected.clear();
      lib.focus = null;
    }
    lib.folder = listing;
    lib.photos = listing.photos;
    const keep = new Set(lib.photos.map((p) => p.path));
    for (const p of [...lib.selected]) if (!keep.has(p)) lib.selected.delete(p);
    if (lib.focus && !keep.has(lib.focus)) lib.focus = null;
    if (selectPath && keep.has(selectPath)) { lib.selected = new Set([selectPath]); lib.focus = selectPath; }
    localStorage.setItem(LAST_KEY, listing.path);
    addRecent(listing.path);
    renderFolders();
    refreshView();
    if (lib.focus) scrollToFocus();
  }

  function renderFolders() {
    const f = lib.folder;
    $('lib-up').disabled = !f || !f.parent;
    const ul = $('lib-folders');
    ul.innerHTML = '';
    if (!f) return;
    if (!f.folders.length) {
      const li = document.createElement('li');
      li.className = 'none';
      li.textContent = 'Không có thư mục con';
      ul.appendChild(li);
    }
    for (const d of f.folders) {
      const li = document.createElement('li');
      li.innerHTML = '<span class="name"></span><span class="n"></span>';
      li.querySelector('.name').textContent = d.name;
      li.querySelector('.n').textContent = d.photo_count || '';
      li.title = d.path;
      li.onclick = () => openFolder(d.path);
      ul.appendChild(li);
    }
  }

  function addRecent(path) {
    let r = JSON.parse(localStorage.getItem(RECENT_KEY) || '[]').filter((x) => x !== path);
    r.unshift(path);
    r = r.slice(0, 8);
    localStorage.setItem(RECENT_KEY, JSON.stringify(r));
    renderRecent();
  }

  function renderRecent() {
    const ul = $('lib-recent');
    ul.innerHTML = '';
    for (const p of JSON.parse(localStorage.getItem(RECENT_KEY) || '[]')) {
      const li = document.createElement('li');
      li.innerHTML = '<span class="name"></span>';
      li.querySelector('.name').textContent = baseName(p) || p;
      li.title = p;
      if (lib.folder && lib.folder.path === p) li.classList.add('current');
      li.onclick = () => openFolder(p);
      ul.appendChild(li);
    }
  }

  async function pickFolder() {
    if (!T) return;
    const dir = await T.dialog.open({ directory: true, multiple: false, defaultPath: lib.folder ? lib.folder.path : undefined });
    if (dir) openFolder(dir);
  }

  // ---------- Lọc, sắp xếp, lưới ----------
  function captureTime(p) {
    const t = lib.thumbs.get(p.path);
    return (t && t.info && t.info.timestamp) || p.modified;
  }

  function computeView() {
    const f = lib.filter;
    const text = f.text.trim().toLowerCase();
    let v = lib.photos.filter((p) =>
      p.rating >= f.minRating &&
      (!f.labels.size || f.labels.has(p.label || 'none')) &&
      (f.edited === 'all' || (f.edited === 'edited') === p.edited) &&
      (!text || p.file_name.toLowerCase().includes(text)));
    const byName = (a, b) => a.file_name.localeCompare(b.file_name, undefined, { numeric: true, sensitivity: 'base' });
    if (lib.sort === 'date') v.sort((a, b) => captureTime(a) - captureTime(b) || byName(a, b));
    else if (lib.sort === 'rating') v.sort((a, b) => b.rating - a.rating || byName(a, b));
    else v.sort(byName);
    return v;
  }

  // Tính lại danh sách sau lọc/sắp xếp. Thứ tự không đổi thì chỉ cập nhật huy hiệu từng ô,
  // ngược lại dựng lại lưới (thumbnail đã tải được dùng lại).
  function refreshView() {
    const v = computeView();
    const same = v.length === lib.view.length && lib.cells.size === v.length && v.every((p, i) => p.path === lib.view[i].path);
    lib.view = v;
    if (same) {
      for (const p of v) updateCell(p);
    } else {
      const scroll = grid.scrollTop;
      observer.disconnect();
      lib.cells.clear();
      const frag = document.createDocumentFragment();
      for (const p of v) frag.appendChild(makeCell(p));
      grid.innerHTML = '';
      grid.appendChild(frag);
      grid.scrollTop = scroll;
    }
    renderAfterView();
  }

  function renderAfterView() {
    const total = lib.photos.length;
    $('lib-count').textContent = lib.folder
      ? (lib.view.length === total ? `${total} ảnh` : `${lib.view.length} / ${total} ảnh`)
      : '';
    $('lib-empty').classList.toggle('hidden', !!(lib.folder && lib.view.length));
    $('lib-empty').querySelector('p').textContent = !lib.folder
      ? 'Chọn một thư mục chứa ảnh RAW để xem dạng lưới.'
      : total ? 'Không có ảnh nào khớp bộ lọc.' : 'Thư mục này không có ảnh RAW.';
    $('lib-pick-2').classList.toggle('hidden', !!lib.folder);
    renderInfo();
    if (state.info) renderFilm();
  }

  function starsHtml(n) {
    return n ? '★'.repeat(n) : '';
  }

  function makeCell(p) {
    const d = document.createElement('div');
    d.className = 'lib-cell loading';
    d.dataset.path = p.path;
    d.innerHTML = '<div class="img"><img alt="" draggable="false" /></div>' +
      '<div class="cap"><span class="label-dot"></span><span class="name"></span><span class="stars"></span><span class="edited" title="Đã chỉnh sửa">✎</span></div>';
    d.querySelector('.name').textContent = p.file_name;
    d.title = p.file_name;
    lib.cells.set(p.path, d);
    updateCell(p);
    const t = lib.thumbs.get(p.path);
    if (t) applyThumb(p.path, t); else observer.observe(d);
    return d;
  }

  function updateCell(p) {
    const d = lib.cells.get(p.path);
    if (!d) return;
    d.classList.toggle('selected', lib.selected.has(p.path));
    d.classList.toggle('focus', lib.focus === p.path);
    d.classList.toggle('is-edited', p.edited);
    d.querySelector('.stars').textContent = starsHtml(p.rating);
    const lc = LABEL_COLORS.find((l) => l.id === p.label);
    d.style.setProperty('--label', lc ? lc.color : 'transparent');
    d.classList.toggle('has-label', !!lc);
  }

  function updateSelectionClasses() {
    for (const p of lib.view) updateCell(p);
    renderInfo();
  }

  // ---------- Chọn ảnh ----------
  function select(path, mode = 'single') {
    if (mode === 'toggle') {
      if (lib.selected.has(path)) lib.selected.delete(path); else lib.selected.add(path);
      lib.focus = path;
    } else if (mode === 'range' && lib.focus) {
      const idx = lib.view.map((p) => p.path);
      const a = idx.indexOf(lib.focus), b = idx.indexOf(path);
      if (a >= 0 && b >= 0) {
        const [lo, hi] = a < b ? [a, b] : [b, a];
        for (let i = lo; i <= hi; i++) lib.selected.add(idx[i]);
      }
    } else {
      lib.selected = new Set([path]);
      lib.focus = path;
    }
    updateSelectionClasses();
  }

  function scrollToFocus() {
    const c = lib.cells.get(lib.focus);
    if (!c) return;
    const top = c.offsetTop - grid.offsetTop, bottom = top + c.offsetHeight;
    if (top < grid.scrollTop) grid.scrollTop = top - 12;
    else if (bottom > grid.scrollTop + grid.clientHeight) grid.scrollTop = bottom - grid.clientHeight + 12;
  }

  function columns() {
    const cells = grid.children;
    if (cells.length < 2) return 1;
    const top = cells[0].offsetTop;
    let n = 0;
    while (n < cells.length && cells[n].offsetTop === top) n++;
    return Math.max(1, n);
  }

  function moveFocus(delta, extend) {
    if (!lib.view.length) return;
    const idx = lib.view.findIndex((p) => p.path === lib.focus);
    const next = idx < 0 ? 0 : Math.min(lib.view.length - 1, Math.max(0, idx + delta));
    const path = lib.view[next].path;
    if (extend) { lib.selected.add(path); lib.focus = path; updateSelectionClasses(); } else select(path);
    scrollToFocus();
  }

  grid.addEventListener('click', (e) => {
    const cell = e.target.closest('.lib-cell');
    if (!cell) return;
    const mode = e.shiftKey ? 'range' : (e.ctrlKey || e.metaKey) ? 'toggle' : 'single';
    select(cell.dataset.path, mode);
    grid.focus({ preventScroll: true });
  });
  grid.addEventListener('dblclick', (e) => {
    const cell = e.target.closest('.lib-cell');
    if (cell) openInEditor(cell.dataset.path);
  });

  // ---------- Sao, nhãn ----------
  function targets() {
    if (lib.selected.size) return [...lib.selected];
    return lib.focus ? [lib.focus] : [];
  }

  async function setMeta(paths, { rating, label }) {
    if (!paths.length) return;
    const args = { paths };
    if (rating !== undefined) args.rating = rating;
    if (label !== undefined) args.label = label || '';
    // Cập nhật giao diện trước, ghi sidecar sau; ghi lỗi thì đọc lại thư mục.
    for (const p of paths) {
      const ph = byPath(p);
      if (!ph) continue;
      if (rating !== undefined) ph.rating = rating;
      if (label !== undefined) ph.label = label || null;
    }
    refreshView();
    try {
      const failed = await invoke('library_set_meta', args);
      if (failed.length) {
        showError(`Không ghi được ${failed.length} file`, failed.map(([p, e]) => `${baseName(p)}: ${e}`).join('; '));
        if (lib.folder) openFolder(lib.folder.path);
      }
    } catch (e) {
      showError('Không ghi được sao/nhãn', e);
      if (lib.folder) openFolder(lib.folder.path);
    }
  }

  function toggleLabel(id) {
    const paths = targets();
    if (!paths.length) return;
    const all = paths.every((p) => (byPath(p) || {}).label === id);
    setMeta(paths, { label: all ? null : id });
  }

  // ---------- Bảng phải ----------
  function buildRateControls() {
    const stars = $('lib-rate-stars');
    for (let i = 1; i <= 5; i++) {
      const b = document.createElement('button');
      b.textContent = '★';
      b.title = `${i} sao (phím ${i}); nhấp lại để bỏ`;
      b.onclick = () => {
        const ph = byPath(lib.focus);
        setMeta(targets(), { rating: ph && ph.rating === i ? 0 : i });
      };
      stars.appendChild(b);
    }
    const labels = $('lib-rate-labels');
    for (const l of LABEL_COLORS) {
      const b = document.createElement('button');
      b.className = 'chip';
      b.style.setProperty('--c', l.color);
      b.dataset.label = l.id;
      b.title = `Nhãn ${l.name}${l.key ? ` (phím ${l.key})` : ''}`;
      b.onclick = () => toggleLabel(l.id);
      labels.appendChild(b);
    }

    const fStars = $('lib-f-stars');
    for (let i = 1; i <= 5; i++) {
      const b = document.createElement('button');
      b.textContent = '★';
      b.title = `Từ ${i} sao trở lên`;
      b.onclick = () => { lib.filter.minRating = lib.filter.minRating === i ? 0 : i; renderFilterBar(); refreshView(); };
      fStars.appendChild(b);
    }
    const fLabels = $('lib-f-labels');
    for (const l of [...LABEL_COLORS, { id: 'none', name: 'Không nhãn', color: 'transparent' }]) {
      const b = document.createElement('button');
      b.className = 'chip' + (l.id === 'none' ? ' none' : '');
      b.style.setProperty('--c', l.color);
      b.dataset.label = l.id;
      b.title = l.id === 'none' ? 'Ảnh không có nhãn' : `Nhãn ${l.name}`;
      b.onclick = () => {
        const s = lib.filter.labels;
        if (s.has(l.id)) s.delete(l.id); else s.add(l.id);
        renderFilterBar();
        refreshView();
      };
      fLabels.appendChild(b);
    }
  }

  function renderFilterBar() {
    [...$('lib-f-stars').children].forEach((b, i) => b.classList.toggle('on', i < lib.filter.minRating));
    for (const b of $('lib-f-labels').children) b.classList.toggle('on', lib.filter.labels.has(b.dataset.label));
  }

  function fmtShutter(s) {
    if (!(s > 0)) return '–';
    return s >= 1 ? `${s.toFixed(1)} s` : `1/${Math.round(1 / s)} s`;
  }

  function renderInfo() {
    const ph = lib.focus && byPath(lib.focus);
    const t = ph && lib.thumbs.get(ph.path);
    const img = $('lib-preview');
    if (t && t.url) { img.src = t.url; img.classList.remove('hidden'); } else { img.removeAttribute('src'); img.classList.add('hidden'); }
    if (ph && !t) loadThumb(ph.path, true);
    $('lib-open').disabled = !ph;
    $('lib-export').disabled = !targets().length;
    $('lib-export').textContent = lib.selected.size > 1 ? `Xuất ${lib.selected.size} ảnh…` : 'Xuất ảnh đã chọn…';
    [...$('lib-rate-stars').children].forEach((b, i) => {
      b.classList.toggle('on', !!ph && i < ph.rating);
      b.disabled = !ph;
    });
    for (const b of $('lib-rate-labels').children) {
      b.classList.toggle('on', !!ph && ph.label === b.dataset.label);
      b.disabled = !ph;
    }
    const dl = $('lib-meta');
    dl.innerHTML = '';
    const rows = [];
    if (!ph) rows.push(['Chưa chọn ảnh', '']);
    else {
      const i = (t && t.info) || null;
      if (lib.selected.size > 1) rows.push(['Đã chọn', `${lib.selected.size} ảnh`]);
      rows.push(['File', ph.file_name]);
      if (i) {
        rows.push(['Máy ảnh', `${i.make} ${i.model}`.trim() || '–']);
        rows.push(['Ống kính', i.lens || '–']);
        rows.push(['Thông số', `ISO ${Math.round(i.iso) || '–'} · ${fmtShutter(i.shutter_s)} · f/${i.aperture ? i.aperture.toFixed(1) : '–'} · ${i.focal_mm ? Math.round(i.focal_mm) + ' mm' : '–'}`]);
        if (i.timestamp) rows.push(['Chụp lúc', new Date(i.timestamp * 1000).toLocaleString('vi-VN')]);
        if (i.width) rows.push(['Kích thước', `${i.width} × ${i.height}`]);
      } else if (t && t.error) {
        rows.push(['Lỗi', t.error]);
      }
      rows.push(['Dung lượng', `${(ph.size / 1048576).toFixed(1)} MB`]);
      rows.push(['Trạng thái', ph.edited ? 'Đã chỉnh sửa' : 'Chưa chỉnh']);
    }
    for (const [k, v] of rows) {
      const dt = document.createElement('dt'); dt.textContent = k;
      const dd = document.createElement('dd'); dd.textContent = v; dd.title = v;
      dl.append(dt, dd);
    }
  }

  // ---------- Chuyển chế độ ----------
  async function setActive(on) {
    if (lib.active === on) return;
    lib.active = on;
    document.body.classList.toggle('lib-mode', on);
    $('library').classList.toggle('hidden', !on);
    document.querySelector('main.workspace').classList.toggle('hidden', on);
    $('mod-library').classList.toggle('active', on);
    $('mod-develop').classList.toggle('active', !on);
    if (!on) { if (state.info) renderFilm(); return; }
    grid.focus({ preventScroll: true });
    // Ghi nốt sidecar của ảnh đang chỉnh rồi đọc lại thư mục: huy hiệu "đã chỉnh" và
    // thumbnail (xoay/cắt) cập nhật theo.
    const cur = state.info && state.info.path;
    if (cur) { await saveNow(); dropThumb(cur); }
    if (lib.folder && (!cur || dirName(cur) === lib.folder.path)) {
      openFolder(lib.folder.path, cur);
    } else if (cur) {
      openFolder(dirName(cur), cur);
    } else if (!lib.folder) {
      const last = localStorage.getItem(LAST_KEY) || (await invoke('library_home').catch(() => null));
      if (last) openFolder(last);
    }
  }

  async function openInEditor(path) {
    if (!path) return;
    await setActive(false);
    if (!state.info || state.info.path !== path) await openPath(path);
  }

  // ---------- Filmstrip của trình chỉnh sửa ----------
  // Khi ảnh đang mở nằm trong thư mục của thư viện: filmstrip hiện các ảnh (đã lọc) của thư mục.
  function renderFilmInto(film, current) {
    if (!lib.folder || !current || !lib.view.some((p) => p.path === current)) return false;
    for (const p of lib.view) {
      const d = document.createElement('div');
      d.className = 'thumb has-img' + (p.path === current ? ' active' : '');
      d.dataset.path = p.path;
      d.title = p.file_name;
      d.innerHTML = '<img alt="" draggable="false" /><span class="stars"></span>';
      d.querySelector('.stars').textContent = starsHtml(p.rating);
      const t = lib.thumbs.get(p.path);
      if (t && t.url) d.querySelector('img').src = t.url;
      else filmObserver.observe(d);
      d.onclick = () => { lib.selected = new Set([p.path]); lib.focus = p.path; openPath(p.path); };
      film.appendChild(d);
    }
    // Chỉ cuộn filmstrip; scrollIntoView sẽ cuộn cả trang (body) và làm lệch bố cục.
    const a = film.querySelector('.active');
    if (a) requestAnimationFrame(() => { film.scrollLeft = a.offsetLeft - film.offsetLeft - (film.clientWidth - a.offsetWidth) / 2; });
    return true;
  }

  const filmObserver = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      filmObserver.unobserve(e.target);
      loadThumb(e.target.dataset.path);
    }
  }, { root: $('film'), rootMargin: '0px 600px' });

  // Kéo thả: thư mục -> mở trong thư viện; file RAW khi đang ở thư viện -> mở thư mục chứa nó.
  function handleDrop(path) {
    if (!isRaw(path)) { setActive(true).then(() => openFolder(path)); return true; }
    if (lib.active) { openFolder(dirName(path), path); return true; }
    return false;
  }

  // ---------- Sự kiện ----------
  $('mod-library').onclick = () => setActive(true);
  $('mod-develop').onclick = () => setActive(false);
  $('lib-pick').onclick = pickFolder;
  $('lib-pick-2').onclick = pickFolder;
  $('lib-up').onclick = () => lib.folder && lib.folder.parent && openFolder(lib.folder.parent);
  $('lib-open').onclick = () => openInEditor(lib.focus);
  $('lib-f-edited').onchange = (e) => { lib.filter.edited = e.target.value; refreshView(); };
  $('lib-f-text').oninput = (e) => { lib.filter.text = e.target.value; refreshView(); };
  $('lib-sort').onchange = (e) => { lib.sort = e.target.value; refreshView(); };
  $('lib-size').oninput = (e) => { grid.style.setProperty('--cell', `${e.target.value}px`); localStorage.setItem('rawka.library.size', e.target.value); };
  const savedSize = localStorage.getItem('rawka.library.size');
  if (savedSize) { $('lib-size').value = savedSize; grid.style.setProperty('--cell', `${savedSize}px`); }

  window.addEventListener('keydown', (e) => {
    const t = e.target;
    const typing = (t instanceof HTMLInputElement && (t.type === 'text' || t.type === 'search')) || t instanceof HTMLTextAreaElement;
    if (typing) { if (e.key === 'Escape') t.blur(); return; }
    const plain = !e.ctrlKey && !e.metaKey && !e.altKey;
    const k = e.key.toLowerCase();
    if (plain && k === 'g' && !lib.active) { e.preventDefault(); setActive(true); return; }
    if (plain && k === 'd' && lib.active) { e.preventDefault(); setActive(false); return; }
    if (!lib.active) return;
    // Phím của trình chỉnh sửa không được chạy khi đang ở thư viện.
    e.stopImmediatePropagation();
    if ((e.ctrlKey || e.metaKey) && k === 'a') {
      e.preventDefault();
      lib.selected = new Set(lib.view.map((p) => p.path));
      if (!lib.focus && lib.view.length) lib.focus = lib.view[0].path;
      updateSelectionClasses();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && k === 'o') { e.preventDefault(); pickFolder(); return; }
    if (!plain && !e.shiftKey) return;
    if (/^[0-5]$/.test(e.key) && plain) { e.preventDefault(); setMeta(targets(), { rating: Number(e.key) }); return; }
    const lc = LABEL_COLORS.find((l) => l.key === e.key);
    if (lc && plain) { e.preventDefault(); toggleLabel(lc.id); return; }
    switch (e.key) {
      case 'ArrowRight': e.preventDefault(); moveFocus(1, e.shiftKey); break;
      case 'ArrowLeft': e.preventDefault(); moveFocus(-1, e.shiftKey); break;
      case 'ArrowDown': e.preventDefault(); moveFocus(columns(), e.shiftKey); break;
      case 'ArrowUp': e.preventDefault(); moveFocus(-columns(), e.shiftKey); break;
      case 'Home': e.preventDefault(); moveFocus(-1e9, e.shiftKey); break;
      case 'End': e.preventDefault(); moveFocus(1e9, e.shiftKey); break;
      case 'Enter': e.preventDefault(); openInEditor(lib.focus); break;
      case 'Backspace': e.preventDefault(); $('lib-up').click(); break;
      case 'Escape': lib.selected = new Set(lib.focus ? [lib.focus] : []); updateSelectionClasses(); break;
      default:
    }
  }, true);

  buildRateControls();
  renderFilterBar();
  renderRecent();
  renderAfterView();

  $('lib-export').onclick = () => Exporter.openBatch(targets());

  return { setActive, openFolder, renderFilmInto, handleDrop, isActive: () => lib.active, selection: targets };
})();
