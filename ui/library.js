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
  // Ghi sao/nhãn ra file .xmp đi kèm (cho Lightroom, Bridge, darktable…); mặc định bật.
  const WRITE_XMP_KEY = 'rawka.library.writeXmp';

  const lib = {
    active: false,
    folder: null,          // FolderListing hiện tại
    photos: [],            // tất cả ảnh trong thư mục
    view: [],              // ảnh sau lọc + sắp xếp
    selected: new Set(),
    focus: null,           // đường dẫn ảnh đang chọn chính (neo cho Shift)
    filter: { minRating: 0, labels: new Set(), edited: 'all', flag: 'all', text: '' },
    sort: 'name',
    thumbs: new Map(),     // path -> { url, info } | { error }
    pending: new Map(),    // path -> Promise
    queue: [],
    running: 0,
    cells: new Map(),      // path -> phần tử ô lưới
    scanToken: 0,
    roots: [],             // thư mục gốc của catalog
    collections: [],       // bộ sưu tập { id, name, photo_count }
    exif: new Map(),       // path -> { camera, lens, iso, aperture, focal_mm, shutter_s, taken_at }
    exifToken: 0,
    showExif: false,
  };
  // Bộ lọc thông tin chụp + từ khoá (null/'' = không lọc).
  const EXIF_FILTER_DEFAULT = { camera: '', lens: '', keyword: '', isoMin: null, isoMax: null, focalMin: null, focalMax: null, fMin: null, fMax: null, dateFrom: '', dateTo: '' };
  lib.filter.ex = { ...EXIF_FILTER_DEFAULT };
  const COLLECTION = 'collection:';
  const LAST_COL_KEY = 'rawka.library.lastCollection';
  // Xem catalog: lib.folder là thư mục ảo { path: 'catalog:<gốc>|catalog:*', catalog: true, root }.
  const CATALOG = 'catalog:';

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
    if (path.startsWith(CATALOG)) return openCatalog(path.slice(CATALOG.length) === '*' ? null : path.slice(CATALOG.length), selectPath);
    if (path.startsWith(COLLECTION)) return openCollection(Number(path.slice(COLLECTION.length)), selectPath);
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
    showListing(listing, selectPath);
  }

  // Ảnh trong catalog (`root` = null: mọi thư mục gốc).
  async function openCatalog(root, selectPath = null) {
    const token = ++lib.scanToken;
    const title = root ? `Catalog · ${baseName(root)}` : 'Catalog · tất cả ảnh';
    $('lib-path').textContent = title;
    $('lib-path').title = root || 'Mọi thư mục trong catalog';
    let photos;
    try {
      photos = await invoke('catalog_photos', { root });
    } catch (e) {
      showError('Không đọc được catalog', e);
      return;
    }
    if (token !== lib.scanToken) return;
    showListing({ path: CATALOG + (root || '*'), parent: null, folders: [], photos, catalog: true, root }, selectPath);
  }

  // Ảnh của một bộ sưu tập (ảnh ở nhiều thư mục).
  async function openCollection(id, selectPath = null) {
    const token = ++lib.scanToken;
    const c = lib.collections.find((x) => x.id === id);
    $('lib-path').textContent = `Bộ sưu tập · ${c ? c.name : id}`;
    $('lib-path').title = c ? c.name : '';
    let photos;
    try {
      photos = await invoke('collection_photos', { id });
    } catch (e) {
      showError('Không đọc được bộ sưu tập', e);
      return;
    }
    if (token !== lib.scanToken) return;
    showListing({ path: COLLECTION + id, parent: null, folders: [], photos, catalog: true, collection: id }, selectPath);
  }

  function reload(selectPath = null) {
    if (lib.folder) openFolder(lib.folder.path, selectPath);
  }

  function showListing(listing, selectPath) {
    const same = lib.folder && lib.folder.path === listing.path;
    if (!same) {
      clearThumbs();
      lib.selected.clear();
      lib.focus = null;
    }
    lib.folder = listing;
    lib.photos = listing.photos;
    // Ảnh từ catalog/bộ sưu tập đã có thông tin chụp; ảnh trong thư mục thì đọc dần ở nền.
    for (const p of lib.photos) {
      if (p.iso !== undefined) {
        lib.exif.set(p.path, { camera: p.camera, lens: p.lens, iso: p.iso, aperture: p.aperture, focal_mm: p.focal_mm, shutter_s: p.shutter_s, taken_at: p.taken_at });
      } else {
        const ex = lib.exif.get(p.path);
        if (ex && ex.taken_at) p.taken_at = ex.taken_at;
      }
    }
    fetchExif();
    const keep = new Set(lib.photos.map((p) => p.path));
    for (const p of [...lib.selected]) if (!keep.has(p)) lib.selected.delete(p);
    if (lib.focus && !keep.has(lib.focus)) lib.focus = null;
    if (selectPath && keep.has(selectPath)) { lib.selected = new Set([selectPath]); lib.focus = selectPath; }
    localStorage.setItem(LAST_KEY, listing.path);
    if (!listing.catalog) addRecent(listing.path);
    renderFolders();
    renderRoots();
    renderCollections();
    renderExifOptions();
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
      li.textContent = f.catalog ? 'Ảnh từ nhiều thư mục' : 'Không có thư mục con';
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

  // ---------- Catalog ----------
  async function loadRoots() {
    lib.roots = await invoke('catalog_roots').catch(() => []);
    renderRoots();
  }

  function renderRoots() {
    const ul = $('cat-roots');
    ul.innerHTML = '';
    const cur = lib.folder && lib.folder.catalog && !lib.folder.collection ? (lib.folder.root || '*') : null;
    const total = lib.roots.reduce((a, r) => a + r.photo_count, 0);
    const item = (name, n, title, key, onclick, onremove) => {
      const li = document.createElement('li');
      li.innerHTML = '<span class="name"></span><span class="n"></span>';
      li.querySelector('.name').textContent = name;
      li.querySelector('.n').textContent = n || '';
      li.title = title;
      if (cur === key) li.classList.add('current');
      li.onclick = onclick;
      if (onremove) {
        const x = document.createElement('button');
        x.className = 'x';
        x.textContent = '✕';
        x.title = 'Bỏ khỏi catalog (không xoá file)';
        x.onclick = (e) => { e.stopPropagation(); onremove(); };
        li.appendChild(x);
      }
      ul.appendChild(li);
    };
    if (lib.roots.length) item('Tất cả ảnh', total, 'Ảnh trong mọi thư mục của catalog', '*', () => openCatalog(null));
    for (const r of lib.roots) {
      item(baseName(r.path) || r.path, r.photo_count, r.path, r.path, () => openCatalog(r.path), async () => {
        await invoke('catalog_remove', { root: r.path }).catch((e) => showError('Không bỏ được', e));
        await loadRoots();
        if (lib.folder && lib.folder.catalog) openCatalog(lib.folder.root === r.path ? null : lib.folder.root);
      });
    }
    $('cat-status').textContent = lib.roots.length ? '' : 'Chưa có thư mục nào.';
    $('cat-add').disabled = !lib.folder || !!lib.folder.catalog;
    $('cat-sync').disabled = !lib.roots.length;
  }

  async function addToCatalog() {
    if (!lib.folder || lib.folder.catalog) return;
    const path = lib.folder.path;
    $('cat-status').textContent = 'Đang lập chỉ mục…';
    try {
      const [root, st] = await invoke('catalog_add', { path });
      await loadRoots();
      $('status-render').textContent = `Catalog: ${st.total} ảnh trong ${root} (${(st.ms / 1000).toFixed(1)} s)`;
    } catch (e) {
      showError('Không thêm được vào catalog', e);
      renderRoots();
    }
  }

  async function syncCatalog(quiet = false) {
    if (!lib.roots.length) return;
    if (!quiet) $('cat-status').textContent = 'Đang quét…';
    try {
      const st = await invoke('catalog_sync', { root: null });
      await loadRoots();
      if (!quiet || st.updated || st.removed) {
        $('status-render').textContent = `Catalog: ${st.total} ảnh, cập nhật ${st.updated}, bỏ ${st.removed} (${(st.ms / 1000).toFixed(1)} s)`;
      }
      if ((st.updated || st.removed) && lib.folder && lib.folder.catalog) reload(lib.focus);
    } catch (e) {
      showError('Quét catalog lỗi', e);
      renderRoots();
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
    if (p.taken_at) return p.taken_at;
    const t = lib.thumbs.get(p.path);
    return (t && t.info && t.info.timestamp) || p.modified;
  }

  function flagOk(p, f) {
    switch (f) {
      case 'pick': return p.flag === 'pick';
      case 'reject': return p.flag === 'reject';
      case 'none': return !p.flag;
      case 'no-reject': return p.flag !== 'reject';
      default: return true;
    }
  }

  // Tìm theo tên file; ảnh trong catalog tìm cả theo máy, ống kính, thư mục.
  function textOk(p, text) {
    if (!text) return true;
    const ex = lib.exif.get(p.path) || {};
    return [p.file_name, p.camera || ex.camera, p.lens || ex.lens, p.folder, ...(p.keywords || [])]
      .some((s) => s && s.toLowerCase().includes(text));
  }

  const exifActive = () => {
    const f = lib.filter.ex;
    return Object.keys(EXIF_FILTER_DEFAULT).some((k) => k !== 'keyword' && f[k] !== EXIF_FILTER_DEFAULT[k]);
  };
  const dayStart = (d) => new Date(`${d}T00:00:00`).getTime() / 1000;

  // Ảnh chưa có thông tin chụp không khớp bộ lọc EXIF nào.
  function exifOk(p) {
    const f = lib.filter.ex;
    if (f.keyword && !(p.keywords || []).some((k) => k.toLowerCase() === f.keyword.toLowerCase())) return false;
    if (!exifActive()) return true;
    const ex = lib.exif.get(p.path);
    if (!ex) return false;
    const inRange = (v, lo, hi) => (lo == null || v >= lo - 1e-6) && (hi == null || v <= hi + 1e-6);
    if (f.camera && ex.camera !== f.camera) return false;
    if (f.lens && ex.lens !== f.lens) return false;
    if ((f.isoMin != null || f.isoMax != null) && !(ex.iso > 0 && inRange(ex.iso, f.isoMin, f.isoMax))) return false;
    if ((f.focalMin != null || f.focalMax != null) && !(ex.focal_mm > 0 && inRange(ex.focal_mm, f.focalMin, f.focalMax))) return false;
    if ((f.fMin != null || f.fMax != null) && !(ex.aperture > 0 && inRange(ex.aperture, f.fMin, f.fMax))) return false;
    if (f.dateFrom || f.dateTo) {
      if (!ex.taken_at) return false;
      if (f.dateFrom && ex.taken_at < dayStart(f.dateFrom)) return false;
      if (f.dateTo && ex.taken_at >= dayStart(f.dateTo) + 86400) return false;
    }
    return true;
  }

  // Đọc thông tin chụp của ảnh trong thư mục ở nền (từng phần), rồi lọc lại.
  async function fetchExif() {
    const token = ++lib.exifToken;
    const need = lib.photos.filter((p) => !lib.exif.has(p.path)).map((p) => p.path);
    const total = need.length;
    for (let i = 0; i < need.length; i += 200) {
      if (token !== lib.exifToken || !invoke) return;
      $('lf-status').textContent = `Đang đọc thông tin chụp ${i}/${total}…`;
      let rows;
      try {
        rows = await invoke('library_exif', { paths: need.slice(i, i + 200) });
      } catch (e) {
        $('lf-status').textContent = '';
        return;
      }
      if (token !== lib.exifToken) return;
      for (const r of rows) {
        lib.exif.set(r.path, r);
        const ph = byPath(r.path);
        if (ph && r.taken_at && !ph.taken_at) ph.taken_at = r.taken_at;
      }
    }
    if (token !== lib.exifToken) return;
    $('lf-status').textContent = '';
    renderExifOptions();
    if (total && (exifActive() || lib.sort === 'date')) refreshView();
  }

  function fillSelect(sel, values, current, fmt = (v) => v) {
    const keep = current && !values.includes(current) ? [current, ...values] : values;
    sel.innerHTML = '<option value="">Tất cả</option>' + keep.map((v) => `<option></option>`).join('');
    keep.forEach((v, i) => { const o = sel.options[i + 1]; o.value = v; o.textContent = fmt(v); });
    sel.value = current || '';
  }

  // Danh sách máy, ống kính, từ khoá có trong ảnh đang xem.
  function renderExifOptions() {
    const cams = new Set(), lenses = new Set(), kws = new Map();
    for (const p of lib.photos) {
      const ex = lib.exif.get(p.path);
      if (ex && ex.camera) cams.add(ex.camera);
      if (ex && ex.lens) lenses.add(ex.lens);
      for (const k of p.keywords || []) kws.set(k.toLowerCase(), k);
    }
    const sort = (a) => [...a].sort((x, y) => x.localeCompare(y, 'vi'));
    const f = lib.filter.ex;
    fillSelect($('lf-camera'), sort(cams), f.camera);
    fillSelect($('lf-lens'), sort(lenses), f.lens);
    fillSelect($('lf-keyword'), sort(kws.values()), f.keyword);
    $('kw-known').innerHTML = '';
    for (const k of sort(kws.values())) { const o = document.createElement('option'); o.value = k; $('kw-known').appendChild(o); }
    $('lib-f-more').classList.toggle('on', lib.showExif || exifActive() || !!f.keyword);
  }

  function computeView() {
    const f = lib.filter;
    const text = f.text.trim().toLowerCase();
    let v = lib.photos.filter((p) =>
      p.rating >= f.minRating &&
      (!f.labels.size || f.labels.has(p.label || 'none')) &&
      (f.edited === 'all' || (f.edited === 'edited') === p.edited) &&
      flagOk(p, f.flag) &&
      exifOk(p) &&
      textOk(p, text));
    const byName = (a, b) => {
      const [na, ca] = nameKey(a), [nb, cb] = nameKey(b);
      return na.localeCompare(nb, undefined, { numeric: true, sensitivity: 'base' }) || ca - cb;
    };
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
      : total ? 'Không có ảnh nào khớp bộ lọc.' : lib.folder.catalog ? 'Catalog chưa có ảnh nào.' : 'Thư mục này không có ảnh RAW.';
    $('lib-pick-2').classList.toggle('hidden', !!lib.folder);
    renderInfo();
    if (state.info) renderFilm();
  }

  // Bản sao ảo `ANH#n.EXT` xếp ngay sau `ANH.EXT`.
  function nameKey(p) {
    const m = p.virtual_copy && p.file_name.match(/^(.*)#(\d+)(\.[^.]+)$/);
    return m ? [m[1] + m[3], Number(m[2])] : [p.file_name, 0];
  }

  function starsHtml(n) {
    return n ? '★'.repeat(n) : '';
  }

  function makeCell(p) {
    const d = document.createElement('div');
    d.className = 'lib-cell loading';
    d.dataset.path = p.path;
    d.innerHTML = '<div class="img"><img alt="" draggable="false" /></div>' +
      '<div class="cap"><span class="label-dot"></span><span class="flag"></span><span class="name"></span><span class="vcopy" title="Bản sao ảo">⧉</span><span class="stars"></span><span class="edited" title="Đã chỉnh sửa">✎</span></div>';
    d.querySelector('.name').textContent = p.file_name;
    d.title = p.folder ? `${p.file_name}\n${p.folder}` : p.file_name;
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
    d.classList.toggle('is-vcopy', !!p.virtual_copy);
    d.classList.toggle('is-pick', p.flag === 'pick');
    d.classList.toggle('is-reject', p.flag === 'reject');
    d.querySelector('.flag').textContent = p.flag === 'pick' ? '⚑' : p.flag === 'reject' ? '✕' : '';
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

  // ---------- Đồng bộ / dán thiết lập (ui/settings.js) ----------
  function refreshActions() {
    const n = targets().length;
    const fp = lib.focus && byPath(lib.focus);
    $('lib-vcopy').disabled = !fp;
    $('lib-vdel').disabled = !(fp && fp.virtual_copy);
    if ($('lib-vdel').dataset.confirm && $('lib-vdel').dataset.confirm !== lib.focus) resetDelete();
    $('lib-sync').disabled = !(lib.focus && lib.selected.size > 1 && lib.selected.has(lib.focus));
    $('lib-sync').textContent = lib.selected.size > 1 ? `Đồng bộ ${lib.selected.size - 1} ảnh…` : 'Đồng bộ thiết lập…';
    $('lib-paste').disabled = !n || !(window.Settings && Settings.hasClip());
    $('lib-hdr').disabled = lib.selected.size < 2;
    $('lib-pano').disabled = lib.selected.size < 2;
  }

  function resetDelete() {
    delete $('lib-vdel').dataset.confirm;
    $('lib-vdel').textContent = 'Xoá bản sao';
  }

  async function createCopy() {
    if (!lib.focus) return;
    const id = await Snapshots.createCopy(lib.focus);
    if (id) reload(id);
  }

  // Xoá bản sao ảo đang chọn: nhấp hai lần để xác nhận.
  async function deleteCopy() {
    const fp = lib.focus && byPath(lib.focus);
    if (!fp || !fp.virtual_copy) return;
    const b = $('lib-vdel');
    if (b.dataset.confirm !== fp.path) { b.dataset.confirm = fp.path; b.textContent = 'Xoá? Nhấp lần nữa'; return; }
    resetDelete();
    // Đang mở trong trình chỉnh sửa: đóng trước, để lần ghi sidecar sau không tạo lại nó.
    if (state.info && state.info.path === fp.path) {
      clearTimeout(state.saveTimer);
      showEmpty();
    }
    state.recent = state.recent.filter((x) => x !== fp.path);
    try {
      await invoke('delete_virtual_copy', { path: fp.path });
      dropThumb(fp.path);
      $('status-render').textContent = `Đã xoá bản sao ảo ${fp.file_name}`;
    } catch (e) {
      showError('Không xoá được bản sao ảo', e);
    }
    const i = lib.view.findIndex((p) => p.path === fp.path);
    const next = lib.view[i + 1] || lib.view[i - 1];
    reload(next ? next.path : null);
  }

  // Sidecar vừa đổi ngoài trình chỉnh sửa: bỏ thumbnail cũ, tải lại (engine dựng bản áp chỉnh
  // sửa ở nền rồi báo "thumb-updated").
  function refreshThumbs(paths) {
    for (const p of paths) {
      if (!lib.thumbs.has(p)) continue;
      dropThumb(p);
      if (lib.cells.has(p) || p === lib.focus) loadThumb(p, true);
    }
  }

  // ---------- Sao, nhãn ----------
  function targets() {
    if (lib.selected.size) return [...lib.selected];
    return lib.focus ? [lib.focus] : [];
  }

  async function setMeta(paths, { rating, label, flag }) {
    if (!paths.length) return;
    const args = { paths, writeXmp: localStorage.getItem(WRITE_XMP_KEY) !== '0' };
    if (rating !== undefined) args.rating = rating;
    if (label !== undefined) args.label = label || '';
    if (flag !== undefined) args.flag = flag || '';
    // Cập nhật giao diện trước, ghi sidecar sau; ghi lỗi thì đọc lại thư mục.
    for (const p of paths) {
      const ph = byPath(p);
      if (!ph) continue;
      if (rating !== undefined) ph.rating = rating;
      if (label !== undefined) ph.label = label || null;
      if (flag !== undefined) ph.flag = flag || null;
    }
    refreshView();
    try {
      const failed = await invoke('library_set_meta', args);
      if (failed.length) {
        showError(`Không ghi được ${failed.length} file`, failed.map(([p, e]) => `${baseName(p)}: ${e}`).join('; '));
        reload();
      }
    } catch (e) {
      showError('Không ghi được sao/nhãn', e);
      reload();
    }
  }

  function setFlag(flag) {
    const paths = targets();
    if (!paths.length) return;
    // Nhấn lại cờ đang có (cả vùng chọn) thì bỏ cờ.
    const all = flag && paths.every((p) => (byPath(p) || {}).flag === flag);
    setMeta(paths, { flag: all ? null : flag });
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
    $('lib-flag-pick').disabled = !ph;
    $('lib-flag-reject').disabled = !ph;
    $('lib-flag-pick').classList.toggle('on', !!ph && ph.flag === 'pick');
    $('lib-flag-reject').classList.toggle('on', !!ph && ph.flag === 'reject');
    $('lib-export').disabled = !targets().length;
    refreshActions();
    $('lib-export').textContent = lib.selected.size > 1 ? `Xuất ${lib.selected.size} ảnh…` : 'Xuất ảnh đã chọn…';
    [...$('lib-rate-stars').children].forEach((b, i) => {
      b.classList.toggle('on', !!ph && i < ph.rating);
      b.disabled = !ph;
    });
    for (const b of $('lib-rate-labels').children) {
      b.classList.toggle('on', !!ph && ph.label === b.dataset.label);
      b.disabled = !ph;
    }
    renderKeywords();
    $('col-add').disabled = !targets().length;
    $('col-remove').classList.toggle('hidden', !(lib.folder && lib.folder.collection));
    $('col-remove').disabled = !targets().length;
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
      if (ph.folder && lib.folder && lib.folder.catalog) rows.push(['Thư mục', ph.folder]);
    }
    for (const [k, v] of rows) {
      const dt = document.createElement('dt'); dt.textContent = k;
      const dd = document.createElement('dd'); dd.textContent = v; dd.title = v;
      dl.append(dt, dd);
    }
  }

  // ---------- Từ khoá ----------
  function renderKeywords() {
    const paths = targets();
    const box = $('kw-chips');
    box.innerHTML = '';
    $('kw-input').disabled = !paths.length;
    if (!paths.length) return;
    // Từ khoá của các ảnh đã chọn: đậm = mọi ảnh đều có, viền đứt = chỉ một số ảnh.
    const count = new Map();
    for (const p of paths) {
      for (const k of (byPath(p) || {}).keywords || []) {
        const key = k.toLowerCase();
        const c = count.get(key) || { k, n: 0 };
        c.n++;
        count.set(key, c);
      }
    }
    const list = [...count.values()].sort((a, b) => a.k.localeCompare(b.k, 'vi'));
    if (!list.length) {
      box.innerHTML = '<span class="hint-inline">Chưa có từ khoá.</span>';
      return;
    }
    for (const { k, n } of list) {
      const chip = document.createElement('span');
      chip.className = 'kw-chip' + (n < paths.length ? ' partial' : '');
      chip.innerHTML = '<span class="t"></span><button title="Bỏ từ khoá này khỏi các ảnh đã chọn">✕</button>';
      chip.querySelector('.t').textContent = n < paths.length ? `${k} (${n}/${paths.length})` : k;
      chip.querySelector('.t').title = 'Lọc theo từ khoá này';
      chip.querySelector('.t').onclick = () => { lib.filter.ex.keyword = k; renderExifOptions(); refreshView(); };
      chip.querySelector('button').onclick = () => setKeywords(paths, [], [k]);
      box.appendChild(chip);
    }
  }

  async function setKeywords(paths, add, remove) {
    if (!paths.length || (!add.length && !remove.length)) return;
    const rm = new Set(remove.map((k) => k.toLowerCase()));
    for (const p of paths) {
      const ph = byPath(p);
      if (!ph) continue;
      const kw = (ph.keywords || []).filter((k) => !rm.has(k.toLowerCase()));
      for (const k of add) if (!kw.some((x) => x.toLowerCase() === k.toLowerCase())) kw.push(k);
      ph.keywords = kw;
    }
    renderExifOptions();
    refreshView();
    try {
      const failed = await invoke('library_set_keywords', { paths, add, remove, writeXmp: localStorage.getItem(WRITE_XMP_KEY) !== '0' });
      if (failed.length) {
        showError(`Không ghi được từ khoá cho ${failed.length} file`, failed.map(([p, e]) => `${baseName(p)}: ${e}`).join('; '));
        reload();
      }
    } catch (e) {
      showError('Không ghi được từ khoá', e);
      reload();
    }
  }

  $('kw-input').addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Escape') { e.target.blur(); return; }
    if (e.key !== 'Enter') return;
    const add = e.target.value.split(/[,;]/).map((k) => k.trim()).filter(Boolean);
    e.target.value = '';
    setKeywords(targets(), add, []);
  });

  // ---------- Lọc thêm (thông tin chụp, từ khoá) ----------
  $('lib-f-more').onclick = () => {
    lib.showExif = !lib.showExif;
    $('lib-exif').classList.toggle('hidden', !lib.showExif);
    renderExifOptions();
  };
  {
    const num = (id, key) => {
      $(id).oninput = (e) => {
        const v = e.target.value === '' ? null : Number(e.target.value);
        lib.filter.ex[key] = Number.isFinite(v) ? v : null;
        renderExifOptions();
        refreshView();
      };
    };
    num('lf-iso-min', 'isoMin'); num('lf-iso-max', 'isoMax');
    num('lf-focal-min', 'focalMin'); num('lf-focal-max', 'focalMax');
    num('lf-f-min', 'fMin'); num('lf-f-max', 'fMax');
    const str = (id, key) => { $(id).onchange = (e) => { lib.filter.ex[key] = e.target.value; renderExifOptions(); refreshView(); }; };
    str('lf-camera', 'camera'); str('lf-lens', 'lens'); str('lf-keyword', 'keyword');
    str('lf-date-from', 'dateFrom'); str('lf-date-to', 'dateTo');
    // Ô ngày trống của WebKitGTK hiện sẵn ngày hôm nay, trông như đang lọc: để ô là chữ (hiện
    // gợi ý "từ ngày") và chỉ đổi sang ô chọn ngày khi được bấm vào hoặc đã có giá trị.
    for (const el of document.querySelectorAll('.lf-date')) {
      el.addEventListener('focus', () => { el.type = 'date'; });
      el.addEventListener('blur', () => { if (!el.value) el.type = 'text'; });
    }
    $('lf-clear').onclick = () => {
      lib.filter.ex = { ...EXIF_FILTER_DEFAULT };
      for (const id of ['lf-iso-min', 'lf-iso-max', 'lf-focal-min', 'lf-focal-max', 'lf-f-min', 'lf-f-max', 'lf-date-from', 'lf-date-to']) $(id).value = '';
      for (const el of document.querySelectorAll('.lf-date')) el.type = 'text';
      renderExifOptions();
      refreshView();
    };
    for (const el of document.querySelectorAll('#lib-exif input')) el.addEventListener('keydown', (e) => e.stopPropagation());
  }

  // ---------- Bộ sưu tập ----------
  async function loadCollections() {
    if (!invoke) return;
    lib.collections = await invoke('collection_list').catch(() => []);
    renderCollections();
  }

  function renderCollections() {
    const ul = $('col-list');
    ul.innerHTML = '';
    const cur = lib.folder && lib.folder.collection;
    for (const c of lib.collections) {
      const li = document.createElement('li');
      li.innerHTML = '<span class="name"></span><span class="n"></span><button class="ren" title="Đổi tên">✎</button><button class="x" title="Xoá bộ sưu tập (ảnh giữ nguyên)">✕</button>';
      li.querySelector('.name').textContent = c.name;
      li.querySelector('.n').textContent = c.photo_count || '';
      li.title = c.name;
      if (cur === c.id) li.classList.add('current');
      li.onclick = () => openFolder(COLLECTION + c.id);
      li.querySelector('.ren').onclick = (e) => { e.stopPropagation(); nameInput(li, c.name, (v) => invoke('collection_rename', { id: c.id, name: v })); };
      const x = li.querySelector('.x');
      x.onclick = async (e) => {
        e.stopPropagation();
        // Nhấp hai lần để xoá.
        if (!x.classList.contains('confirm')) {
          x.classList.add('confirm');
          x.textContent = 'Xoá?';
          setTimeout(() => { x.classList.remove('confirm'); x.textContent = '✕'; }, 3000);
          return;
        }
        await invoke('collection_delete', { id: c.id }).catch((err) => showError('Không xoá được bộ sưu tập', err));
        await loadCollections();
        if (cur === c.id) openCatalog(null);
      };
      ul.appendChild(li);
    }
    $('col-hint').classList.toggle('hidden', lib.collections.length > 0);
    const sel = $('col-add');
    sel.innerHTML = '<option value="">Thêm vào bộ sưu tập…</option>' + lib.collections.map(() => '<option></option>').join('') + '<option value="new">+ Bộ sưu tập mới…</option>';
    lib.collections.forEach((c, i) => { const o = sel.options[i + 1]; o.value = String(c.id); o.textContent = c.name; });
  }

  // Ô nhập tên tại chỗ; `save(tên)` trả về Promise.
  function nameInput(li, value, save) {
    const input = document.createElement('input');
    input.type = 'text';
    input.value = value;
    input.maxLength = 120;
    li.innerHTML = '';
    li.onclick = null;
    li.appendChild(input);
    input.focus();
    input.select();
    let done = false;
    const finish = async (ok) => {
      if (done) return;
      done = true;
      const v = input.value.trim();
      if (ok && v && v !== value) {
        try { await save(v); } catch (e) { showError('Không lưu được bộ sưu tập', e); }
      }
      await loadCollections();
    };
    input.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') finish(true); if (e.key === 'Escape') finish(false); };
    input.onblur = () => finish(true);
  }

  function newCollection(addPaths = []) {
    const li = document.createElement('li');
    $('col-list').prepend(li);
    $('col-hint').classList.add('hidden');
    nameInput(li, '', async (name) => {
      const id = await invoke('collection_create', { name });
      if (addPaths.length) await addToCollection(id, addPaths);
    });
  }

  async function addToCollection(id, paths) {
    if (!paths.length) return;
    try {
      const n = await invoke('collection_add', { id, paths });
      localStorage.setItem(LAST_COL_KEY, String(id));
      const c = lib.collections.find((x) => x.id === id);
      $('status-render').textContent = `Đã thêm ${n} ảnh vào bộ sưu tập${c ? ` "${c.name}"` : ''}`;
      await loadCollections();
    } catch (e) {
      showError('Không thêm được vào bộ sưu tập', e);
    }
  }

  $('col-new').onclick = () => newCollection();
  $('col-add').onchange = (e) => {
    const v = e.target.value;
    e.target.value = '';
    if (v === 'new') newCollection(targets());
    else if (v) addToCollection(Number(v), targets());
  };
  $('col-remove').onclick = async () => {
    const id = lib.folder && lib.folder.collection;
    if (!id) return;
    await invoke('collection_remove', { id, paths: targets() }).catch((e) => showError('Không bỏ được khỏi bộ sưu tập', e));
    await loadCollections();
    reload();
  };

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
    if (cur) { await saveNow(); await storeEditedThumb(); dropThumb(cur); }
    // Lần đầu vào Thư viện: quét lại catalog ở nền (chỉ đọc file đã đổi).
    if (!catalogSynced) { catalogSynced = true; loadRoots().then(() => syncCatalog(true)); }
    if (lib.folder && (!cur || lib.folder.catalog || dirName(cur) === lib.folder.path)) {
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
  let catalogSynced = false;
  $('lib-open').onclick = () => openInEditor(lib.focus);
  $('lib-f-edited').onchange = (e) => { lib.filter.edited = e.target.value; refreshView(); };
  $('lib-f-flag').onchange = (e) => { lib.filter.flag = e.target.value; refreshView(); };
  $('lib-flag-pick').onclick = () => setFlag('pick');
  $('lib-flag-reject').onclick = () => setFlag('reject');
  $('cat-add').onclick = addToCatalog;
  $('cat-sync').onclick = () => syncCatalog(false);
  // Thumbnail áp chỉnh sửa dựng ở nền xong: tải lại ô đó.
  if (T) T.event.listen('thumb-updated', (ev) => {
    const path = ev.payload;
    if (!lib.thumbs.has(path)) return;
    dropThumb(path);
    if (lib.cells.has(path) || path === lib.focus) loadThumb(path, true);
  });
  $('lib-f-text').oninput = (e) => { lib.filter.text = e.target.value; refreshView(); };
  $('lib-sort').onchange = (e) => { lib.sort = e.target.value; refreshView(); };
  $('lib-write-xmp').checked = localStorage.getItem(WRITE_XMP_KEY) !== '0';
  $('lib-write-xmp').onchange = (e) => localStorage.setItem(WRITE_XMP_KEY, e.target.checked ? '1' : '0');
  $('lib-size').oninput = (e) => { grid.style.setProperty('--cell', `${e.target.value}px`); localStorage.setItem('rawka.library.size', e.target.value); };
  const savedSize = localStorage.getItem('rawka.library.size');
  if (savedSize) { $('lib-size').value = savedSize; grid.style.setProperty('--cell', `${savedSize}px`); }

  window.addEventListener('keydown', (e) => {
    const t = e.target;
    const typing = (t instanceof HTMLInputElement && ['text', 'search', 'number', 'date'].includes(t.type)) || t instanceof HTMLTextAreaElement;
    if (typing) { if (e.key === 'Escape') t.blur(); return; }
    // Hộp thoại (xuất, sao chép thiết lập) đang mở: phím thuộc về hộp thoại.
    if (document.querySelector('dialog[open]')) return;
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
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key === "'") { e.preventDefault(); createCopy(); return; }
    if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && k === 'c') { e.preventDefault(); Settings.copyFrom(lib.focus); return; }
    if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && k === 'v') { e.preventDefault(); Settings.paste(targets()); return; }
    if (!plain && !e.shiftKey) return;
    if (/^[0-5]$/.test(e.key) && plain) { e.preventDefault(); setMeta(targets(), { rating: Number(e.key) }); return; }
    if (plain && k === 'p') { e.preventDefault(); setFlag('pick'); return; }
    if (plain && k === 'x') { e.preventDefault(); setFlag('reject'); return; }
    if (plain && k === 'u') { e.preventDefault(); setMeta(targets(), { flag: null }); return; }
    if (plain && k === 'k' && targets().length) { e.preventDefault(); $('kw-input').focus(); return; }
    if (plain && k === 'b' && targets().length) {
      e.preventDefault();
      const id = Number(localStorage.getItem(LAST_COL_KEY));
      if (lib.collections.some((c) => c.id === id)) addToCollection(id, targets());
      else newCollection(targets());
      return;
    }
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
  loadRoots();
  loadCollections();
  renderAfterView();

  $('lib-export').onclick = () => Exporter.openBatch(targets());
  $('lib-sync').onclick = () => Settings.sync(lib.focus, [...lib.selected]);
  $('lib-paste').onclick = () => Settings.paste(targets());
  $('lib-vcopy').onclick = createCopy;
  $('lib-hdr').onclick = () => window.Merger && Merger.open('hdr', [...lib.selected]);
  $('lib-pano').onclick = () => window.Merger && Merger.open('panorama', [...lib.selected]);
  $('lib-vdel').onclick = deleteCopy;

  return {
    setActive, openFolder, renderFilmInto, handleDrop, isActive: () => lib.active, selection: targets,
    refreshActions, refreshThumbs, reload,
  };
})();
