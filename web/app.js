'use strict';
// ---------- helpers ----------
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = (v) => String(v ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const fmtSize = (n) => n < 1024 ? n + ' B' : n < 1048576 ? (n / 1024).toFixed(0) + ' KB' : n < 1073741824 ? (n / 1048576).toFixed(1) + ' MB' : (n / 1073741824).toFixed(2) + ' GB';
const fmtDur = (s) => s == null ? '' : Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0');
const fmtDate = (t) => t ? new Date(t * 1000).toLocaleString([], { dateStyle: 'short', timeStyle: 'short' }) : '';
const fmtElapsed = (a, b) => { if (!a) return ''; const s = (b || Math.floor(Date.now() / 1000)) - a; return s < 60 ? s + 's' : Math.floor(s / 60) + 'm ' + (s % 60) + 's'; };

async function api(path, method = 'GET', body) {
  const res = await fetch(path, { method, headers: body ? { 'Content-Type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined });
  let data = {};
  try { data = await res.json(); } catch (_) { /* empty body */ }
  if (!res.ok) throw new Error(data.error || res.statusText);
  return data;
}

function toast(msg, kind = 'success') {
  const el = document.createElement('div');
  el.className = `alert alert-${kind} shadow-sm py-2 mb-2`;
  el.textContent = msg;
  $('#toasts').append(el);
  setTimeout(() => el.remove(), kind === 'danger' || kind === 'warning' ? 9000 : 4000);
}
const run = async (fn) => { try { return await fn(); } catch (e) { toast(e.message, 'danger'); } };

function ask({ title, text = '', input = null, ok = 'OK', danger = false }) {
  return new Promise((resolve) => {
    $('#askTitle').textContent = title;
    $('#askText').innerHTML = text;
    const inp = $('#askInput');
    inp.classList.toggle('d-none', input === null);
    inp.value = input ?? '';
    const btn = $('#askOk');
    btn.textContent = ok;
    btn.className = 'btn ' + (danger ? 'btn-danger' : 'btn-primary');
    const modal = bootstrap.Modal.getOrCreateInstance($('#askModal'));
    let done = false;
    const finish = (v) => { if (done) return; done = true; $('#askModal').removeEventListener('hidden.bs.modal', onHide); btn.onclick = null; resolve(v); };
    const onHide = () => finish(null);
    $('#askModal').addEventListener('hidden.bs.modal', onHide);
    btn.onclick = () => { const v = input === null ? true : inp.value.trim(); modal.hide(); finish(v); };
    modal.show();
    if (input !== null) setTimeout(() => inp.focus(), 300);
  });
}

// ---------- tabs ----------
let tab = 'queue';
function showTab(name) {
  tab = name;
  $$('#tabs .nav-link').forEach((b) => b.classList.toggle('active', b.dataset.tab === name));
  $$('section[id^=tab-]').forEach((s) => s.classList.toggle('d-none', s.id !== 'tab-' + name));
  ({ library: loadLibrary, artists: loadArtists, tracked: async () => { await loadTracked(); await run(() => api('/api/seen', 'POST', {})); state.new_count = 0; renderNewBadge(); }, vdj: loadVdj, log: pollLog, queue: () => {} }[name])();
}
$('#tabs').addEventListener('click', (e) => { const b = e.target.closest('[data-tab]'); if (b) showTab(b.dataset.tab); });

// ---------- state polling / queue ----------
let state = { jobs: [], busy: false };
let prevBusy = false;
const statusBadge = { queued: 'secondary', running: 'primary', done: 'success', failed: 'danger', cancelled: 'warning' };

async function pollState() {
  try {
    state = await api('/api/state');
  } catch (e) { $('#busy').className = 'badge text-bg-danger'; $('#busy').textContent = 'server unreachable'; return; }
  $('#rootLabel').textContent = state.root;
  const running = state.jobs.find((j) => j.status === 'running');
  const queued = state.jobs.filter((j) => j.status === 'queued').length;
  $('#busy').className = 'badge text-bg-' + (running ? 'primary' : 'secondary');
  $('#busy').textContent = running ? 'working' : 'idle';
  const qb = $('#queueBadge');
  qb.classList.toggle('d-none', !(running || queued));
  qb.textContent = (running ? 1 : 0) + queued;
  $('#offlineBanner').classList.toggle('d-none', !state.offline);
  renderQueue(running);
  renderNewBadge();
  if (prevBusy && !state.busy) { // a job just finished: refresh whatever is on screen
    ({ library: loadLibrary, artists: loadArtists, tracked: loadTracked }[tab] || (() => {}))();
  }
  prevBusy = state.busy;
  if (tab === 'tracked') refreshReportIfRunning();
}

function renderNewBadge() {
  const nb = $('#newBadge'), n = tab === 'tracked' ? 0 : (state.new_count || 0);
  nb.classList.toggle('d-none', !n);
  nb.textContent = n + ' new';
}

function renderQueue(running) {
  const cur = $('#currentJob');
  cur.innerHTML = running ? `<div class="card border-primary mb-3"><div class="card-body d-flex align-items-center gap-3">
      <div class="spinner-border spinner-border-sm text-primary"></div>
      <div class="flex-grow-1"><div class="fw-semibold">#${running.id} ${esc(running.label)}</div>
      <div class="small text-body-secondary">${esc(running.progress || 'Starting…')} · ${running.downloaded} downloaded, ${running.skipped} skipped, ${running.failed} failed · ${fmtElapsed(running.started)}</div></div>
      <button class="btn btn-sm btn-outline-warning" data-act="cancelJob" data-id="${running.id}">Stop</button></div></div>` : '';
  $('#jobsBody').innerHTML = state.jobs.map((j) => `<tr>
      <td>${j.id}</td><td class="name-cell">${esc(j.label)}${j.error ? `<div class="small text-danger">${esc(j.error)}</div>` : ''}</td>
      <td><span class="badge text-bg-${statusBadge[j.status]}">${j.status}</span></td>
      <td class="num">${j.downloaded}</td><td class="num">${j.skipped}</td><td class="num">${j.failed || ''}</td>
      <td class="small">${fmtDate(j.created)}</td>
      <td class="text-end text-nowrap">
        ${j.status === 'queued' ? `<button class="btn btn-sm btn-outline-warning" data-act="cancelJob" data-id="${j.id}">Cancel</button>` : ''}
        ${j.steps ? `<button class="btn btn-sm btn-outline-secondary" data-act="jobDetails" data-id="${j.id}">Details${j.added ? ' (' + j.added + ' new)' : ''}${j.missing ? ' (' + j.missing + ' missing)' : ''}</button>` : ''}
      </td></tr>`).join('') || '<tr><td colspan="8" class="text-body-secondary">No jobs yet.</td></tr>';
}

// "what got added" (or, for a missing-tracks check, what's missing) for a job's steps: artist -> album -> tracks
function groupByAlbum(list) {
  const by = {};
  list.forEach((a) => { (by[a.artist + ' — ' + a.album] ||= []).push(a); });
  return by;
}
function renderAdded(steps) {
  if (!steps.length) return '<p class="text-body-secondary">Nothing recorded yet.</p>';
  return steps.map((st) => {
    const miss = st.missing || [];
    const isCheck = (st.note || '').includes('on disk');
    const head = `<div class="d-flex flex-wrap gap-2 align-items-baseline"><h6 class="mb-1">${esc(st.label)}</h6>
      ${isCheck ? `<span class="badge text-bg-${miss.length ? 'warning' : 'success'}">${miss.length} missing</span><span class="badge text-bg-secondary">${st.skipped} on disk</span>`
        : `<span class="badge text-bg-${st.added.length ? 'success' : 'secondary'}">${st.added.length} new</span>${st.skipped ? `<span class="badge text-bg-secondary">${st.skipped} already had</span>` : ''}`}
      ${st.failed ? `<span class="badge text-bg-danger">${st.failed} failed</span>` : ''}
      ${miss.length && st.key.length === 22 ? `<button class="btn btn-sm btn-outline-primary py-0" data-act="queueArtist" data-id="${esc(st.key)}">Download this artist</button>` : ''}</div>`;
    const err = st.error ? `<div class="text-danger small">${esc(st.error)}</div>` : '';
    const note = st.note ? `<div class="text-body-secondary small">${esc(st.note)}</div>` : '';
    const albums = Object.entries(groupByAlbum(st.added)).map(([album, tracks]) => `<div class="ms-3 mb-1"><div class="small fw-semibold">${esc(album)}</div>
      ${tracks.map((t) => `<div class="added-track ms-3"><a href="#" data-act="openPath" data-path="${esc(t.path)}">${esc(t.title)}</a> <span class="badge text-bg-dark">${esc(t.format)}</span></div>`).join('')}</div>`).join('');
    const missing = Object.entries(groupByAlbum(miss)).map(([album, tracks]) => `<div class="ms-3 mb-1"><div class="small fw-semibold">${esc(album)}</div>
      ${tracks.map((t) => `<div class="added-track ms-3 text-warning-emphasis">${esc(t.title)}</div>`).join('')}</div>`).join('');
    return `<div class="mb-3">${head}${err}${note}${albums}${missing}</div>`;
  }).join('<hr class="my-2">');
}

async function showJob(id) {
  await run(async () => {
    const j = await api('/api/jobs/' + id);
    $('#jobTitle').textContent = `#${j.id} ${j.label} — ${j.status}`;
    $('#jobBody').innerHTML = (j.error ? `<div class="alert alert-danger">${esc(j.error)}</div>` : '') + renderAdded(j.steps);
    bootstrap.Modal.getOrCreateInstance($('#jobModal')).show();
  });
}

// ---------- library (explorer) ----------
let lib = { path: '', parts: [], entries: [], sel: new Set(), vdj: {} };

let libSeq = 0;
async function loadLibrary(path = lib.path) {
  const seq = ++libSeq;
  await run(async () => {
    const d = await api('/api/fs?path=' + encodeURIComponent(path));
    if (seq !== libSeq) return; // a newer load was started; don't let this older response overwrite it
    lib = { ...lib, path: d.path, parts: d.parts, entries: d.entries, vdj: d.vdj, sel: new Set() };
    renderLibrary();
  });
}

function crumbs(parts, act, el) {
  el.innerHTML = `<li class="breadcrumb-item"><a href="#" data-act="${act}" data-path="">Library</a></li>` + parts.map((p, i) => {
    const acc = parts.slice(0, i + 1);
    return i === parts.length - 1 ? `<li class="breadcrumb-item active">${esc(p)}</li>` : `<li class="breadcrumb-item"><a href="#" data-act="${act}" data-path="${esc(acc.join('/'))}">${esc(p)}</a></li>`;
  }).join('');
}

function renderLibrary() {
  crumbs(lib.parts, 'nav', $('#crumbs'));
  const f = $('#libFilter').value.toLowerCase();
  const rows = lib.entries.filter((e) => !f || e.name.toLowerCase().includes(f));
  const v = lib.vdj;
  $('#libInfo').textContent = v.available ? `VirtualDJ: ${v.songs} songs indexed` : (v.error ? 'VirtualDJ: ' + v.error : '');
  $('#libBody').innerHTML = rows.map((e) => {
    const d = e.vdj;
    const star = e.artist ? `<button class="star ${e.artist.tracked ? 'on' : ''}" title="${e.artist.tracked ? 'Tracked (click to untrack)' : 'Track this artist'}" data-act="toggleTrack" data-id="${esc(e.artist.id)}" data-on="${e.artist.tracked ? 1 : 0}">★</button>` : '';
    const audio = ['mp3', 'flac', 'ogg', 'aac', 'm4a', 'wav'].includes(e.ext);
    const vcell = e.is_dir ? (e.vdj_count != null ? `<span class="text-body-secondary small">${e.vdj_count} in VDJ</span>` : '')
      : d ? `<span class="badge text-bg-${d.analysed ? 'success' : 'secondary'}">${d.analysed ? 'analysed' : 'in VDJ'}</span>${d.play_count ? ` <span class="small text-body-secondary">${d.play_count}▶</span>` : ''}`
        : (v.available && audio ? '<span class="text-body-secondary small">not in VDJ</span>' : '');
    return `<tr>
      <td><input type="checkbox" class="form-check-input lib-sel" data-path="${esc(e.rel)}" ${lib.sel.has(e.rel) ? 'checked' : ''}></td>
      <td class="name-cell">${e.is_dir ? `📁 <a href="#" data-act="nav" data-path="${esc(e.rel)}">${esc(e.name)}</a>` : '🎵 ' + esc(e.name)} ${star}${e.artist ? `<span class="badge text-bg-dark">${esc(e.artist.genre)}</span>` : ''}</td>
      <td class="num">${e.is_dir ? '' : fmtSize(e.size)}</td>
      <td class="num">${d && d.bpm ? d.bpm.toFixed(1) : ''}</td><td>${esc(d?.key)}</td>
      <td class="num">${fmtDur(d?.length)}</td><td class="num">${d?.bitrate ?? ''}</td><td class="num">${d?.cues || ''}</td>
      <td>${vcell}</td>
      <td class="text-end"><button class="btn btn-sm btn-link py-0" data-act="rename" data-path="${esc(e.rel)}" data-name="${esc(e.name)}">rename</button></td></tr>`;
  }).join('') || '<tr><td colspan="10" class="text-body-secondary">Empty.</td></tr>';
  updateSelButtons();
}
function updateSelButtons() {
  $('#btnMove').disabled = $('#btnDelete').disabled = lib.sel.size === 0;
  $('#btnMove').textContent = lib.sel.size ? `Move ${lib.sel.size}…` : 'Move…';
}
$('#libFilter').addEventListener('input', renderLibrary);
$('#libAll').addEventListener('change', (e) => { lib.sel = e.target.checked ? new Set(lib.entries.map((x) => x.rel)) : new Set(); renderLibrary(); });
$('#libBody').addEventListener('change', (e) => {
  if (!e.target.classList.contains('lib-sel')) return;
  e.target.checked ? lib.sel.add(e.target.dataset.path) : lib.sel.delete(e.target.dataset.path);
  updateSelButtons();
});

function vdjWarn(n) {
  if (n > 0) toast(`${n} VirtualDJ entr${n === 1 ? 'y' : 'ies'} pointed at what you just changed. They still hold the old path; re-point them in VirtualDJ or check the VirtualDJ tab.`, 'warning');
}

// folder picker for "Move to…"
let pick = { path: '', parts: [] };
async function pickLoad(path) {
  await run(async () => {
    const d = await api('/api/fs?path=' + encodeURIComponent(path));
    pick = { path: d.path, parts: d.parts };
    crumbs(d.parts, 'pickNav', $('#pickCrumbs'));
    $('#pickList').innerHTML = d.entries.filter((e) => e.is_dir && !lib.sel.has(e.rel)).map((e) => `<a href="#" class="list-group-item list-group-item-action" data-act="pickNav" data-path="${esc(e.rel)}">📁 ${esc(e.name)}</a>`).join('') || '<div class="text-body-secondary small p-2">No subfolders</div>';
    $('#pickTarget').textContent = 'To: /' + d.path;
  });
}

// ---------- artists & genres ----------
let art = { artists: [], genres: [], sel: new Set(), dflt: 'Generic' };
const artFiltered = () => {
  const f = $('#artFilter').value.toLowerCase(), g = $('#artGenre').value, t = $('#artTracked').checked;
  return art.artists.filter((a) => (!f || (a.name || a.id).toLowerCase().includes(f))
    && (!g || (g === '__unsorted' ? !a.configured : a.genre === g)) && (!t || a.tracked));
};

let artSeq = 0;
async function loadArtists() {
  const seq = ++artSeq;
  await run(async () => {
    const d = await api('/api/artists');
    if (seq !== artSeq) return;
    art.artists = d.artists; art.genres = d.genres; art.dflt = d.default_genre;
    const sel = $('#artGenre'), cur = sel.value;
    sel.innerHTML = `<option value="">All genres</option><option value="__unsorted">Unsorted (${esc(d.default_genre)})</option>` + d.genres.map((g) => `<option>${esc(g)}</option>`).join('');
    sel.value = cur;
    $('#genreList').innerHTML = d.genres.map((g) => `<option value="${esc(g)}">`).join('');
    $('#genreChips').innerHTML = d.genres.map((g) => `<button class="btn btn-sm btn-outline-info py-0" data-act="chipGenre" data-g="${esc(g)}">${esc(g)}</button>`).join('');
    const unsorted = d.artists.filter((a) => !a.configured).length;
    const ub = $('#unsortedBadge'); ub.classList.toggle('d-none', !unsorted); ub.textContent = unsorted;
    renderArtists();
  });
}
function renderArtists() {
  $('#artBody').innerHTML = artFiltered().map((a) => `<tr>
    <td><input type="checkbox" class="form-check-input art-sel" data-id="${esc(a.id)}" ${art.sel.has(a.id) ? 'checked' : ''}></td>
    <td>${a.name ? esc(a.name) : `<span class="text-body-secondary">${esc(a.id)}</span>`}</td>
    <td><span class="badge text-bg-${a.configured ? 'info' : 'warning'}">${esc(a.genre)}</span></td>
    <td><button class="star ${a.tracked ? 'on' : ''}" data-act="toggleTrack" data-id="${esc(a.id)}" data-on="${a.tracked ? 1 : 0}">★</button></td>
    <td class="small">${a.folder ? (a.exists ? `<a href="#" data-act="openPath" data-path="${esc(a.folder)}" data-dir="1">${esc(a.folder)}</a>` : `<span class="text-body-secondary">${esc(a.folder)} (no folder)</span>`) : '<span class="text-body-secondary">unknown</span>'}</td></tr>`).join('') || '<tr><td colspan="5" class="text-body-secondary">No artists match.</td></tr>';
  $('#artSel').textContent = art.sel.size;
}
['artFilter', 'artGenre', 'artTracked'].forEach((id) => $('#' + id).addEventListener('input', renderArtists));
$('#artAll').addEventListener('change', (e) => {
  artFiltered().forEach((a) => e.target.checked ? art.sel.add(a.id) : art.sel.delete(a.id));
  renderArtists();
});
$('#artBody').addEventListener('change', (e) => {
  if (!e.target.classList.contains('art-sel')) return;
  e.target.checked ? art.sel.add(e.target.dataset.id) : art.sel.delete(e.target.dataset.id);
  $('#artSel').textContent = art.sel.size;
});
async function assignGenre(genre) {
  if (!art.sel.size) return toast('Select some artists first', 'warning');
  if (!genre) return toast('Pick or type a genre', 'warning');
  await run(async () => {
    const r = await api('/api/genre', 'POST', { ids: [...art.sel], genre });
    toast(r.messages.length > 1 ? `Genre set for ${r.messages.length} artists` : r.messages[0]);
    r.errors.forEach((m) => toast(m, 'danger'));
    art.sel.clear(); $('#bulkGenre').value = '';
    await loadArtists();
  });
}
async function setTracked(ids, on) {
  await run(async () => {
    await api('/api/tracked', 'POST', on ? { add: ids } : { remove: ids });
    toast(on ? `Tracking ${ids.length} artist${ids.length > 1 ? 's' : ''}` : `Stopped tracking ${ids.length}`);
    ({ artists: loadArtists, tracked: loadTracked, library: loadLibrary }[tab] || (() => {}))();
  });
}

// ---------- tracked ----------
let trk = { rows: [], sel: new Set(), shownJob: null };
async function loadTracked() {
  await run(async () => {
    const d = await api('/api/tracked');
    trk.rows = d.tracked;
    const sch = $('#schedule'), want = d.schedule_hours ? String(d.schedule_hours) : '';
    if (![...sch.options].some((o) => o.value === want)) sch.add(new Option(`Every ${want} hours`, want));
    sch.value = want;
    $('#nextRun').textContent = d.schedule_hours ? (d.next_run ? 'next: ' + fmtDate(d.next_run) : (d.tracked.length ? 'update in progress / queued' : 'no tracked artists')) : '';
    $('#trkBody').innerHTML = d.tracked.map((r) => `<tr>
      <td><input type="checkbox" class="form-check-input trk-sel" data-id="${esc(r.id)}" ${trk.sel.has(r.id) ? 'checked' : ''}></td>
      <td>${r.name ? esc(r.name) : `<span class="text-body-secondary">${esc(r.id)}</span>`}<div class="small text-body-secondary">${esc(r.genre)}</div></td>
      <td class="small">${r.last_run ? fmtDate(r.last_run) : '<span class="text-body-secondary">never</span>'}${r.last_error ? ' <span class="badge text-bg-danger">error</span>' : ''}</td>
      <td class="num">${r.last_added ?? ''}</td><td class="num">${r.total_added}</td>
      <td><button class="star on" title="Stop tracking" data-act="toggleTrack" data-id="${esc(r.id)}" data-on="1">★</button></td></tr>`).join('') || '<tr><td colspan="6" class="text-body-secondary">No tracked artists yet.</td></tr>';
    const jobs = state.jobs.filter((j) => ['tracked', 'missing'].includes(j.kind.type));
    const pickEl = $('#runPick'), keep = pickEl.value;
    pickEl.innerHTML = jobs.map((j) => `<option value="${j.id}">#${j.id} · ${j.kind.type === 'missing' ? 'check' : 'update'} · ${fmtDate(j.created)} · ${j.status}${j.added ? ` · ${j.added} new` : ''}${j.missing ? ` · ${j.missing} missing` : ''}</option>`).join('');
    if (keep && jobs.some((j) => String(j.id) === keep)) pickEl.value = keep;
    if (pickEl.value) await showReport(pickEl.value);
  });
}
async function showReport(id) {
  const j = await api('/api/jobs/' + id);
  trk.shownJob = j.id;
  const total = j.steps.reduce((n, s) => n + s.added.length, 0);
  const missingTotal = j.steps.reduce((n, s) => n + (s.missing || []).length, 0);
  const isCheck = j.kind.type === 'missing';
  const running = j.status === 'running' || j.status === 'queued';
  $('#report').innerHTML = `<div class="mb-2 text-body">${running ? `<span class="spinner-border spinner-border-sm"></span> ${esc(j.progress || j.status)}` : `<span class="badge text-bg-${statusBadge[j.status]}">${j.status}</span>`}
    ${isCheck ? `<b class="ms-2">${missingTotal}</b> track${missingTotal === 1 ? '' : 's'} missing across ${j.steps.filter((s) => (s.missing || []).length).length} of ${j.steps.length} artists checked`
      : `<b class="ms-2">${total}</b> new track${total === 1 ? '' : 's'} across ${j.steps.filter((s) => s.added.length).length} of ${j.steps.length} artists checked`}</div>${renderAdded([...j.steps].sort((a, b) => (b.added.length + (b.missing || []).length) - (a.added.length + (a.missing || []).length)))}`;
}
function refreshReportIfRunning() {
  const j = state.jobs.find((x) => x.id === trk.shownJob);
  if (j && (j.status === 'running' || j.status === 'queued')) run(() => showReport(j.id));
}
$('#schedule').addEventListener('change', (e) => run(async () => { await api('/api/schedule', 'POST', { hours: e.target.value ? Number(e.target.value) : null }); toast(e.target.value ? 'Auto-update saved' : 'Auto-update off'); loadTracked(); }));
$('#runPick').addEventListener('change', (e) => run(() => showReport(e.target.value)));
$('#trkAll').addEventListener('change', (e) => { trk.sel = e.target.checked ? new Set(trk.rows.map((r) => r.id)) : new Set(); $$('.trk-sel').forEach((c) => { c.checked = e.target.checked; }); });
$('#trkBody').addEventListener('change', (e) => { if (e.target.classList.contains('trk-sel')) e.target.checked ? trk.sel.add(e.target.dataset.id) : trk.sel.delete(e.target.dataset.id); });
async function queueTracked(ids, kind = 'tracked') {
  await run(async () => {
    const r = await api('/api/queue/' + kind, 'POST', { ids });
    toast(kind === 'missing' ? 'Missing-tracks check queued' : 'Tracked update queued');
    await pollState();
    await loadTracked();
    $('#runPick').value = r.queued[0];
    await showReport(r.queued[0]);
  });
}

// ---------- VirtualDJ ----------
async function loadVdj() {
  await run(async () => {
    const d = await api('/api/fs?path=');
    const v = d.vdj;
    $('#vdjInfo').innerHTML = v.available ? `Reading <code>${esc(v.path)}</code> — <b>${v.songs}</b> songs.` : `<span class="text-danger">${esc(v.error || 'Not available')}</span>`;
  });
}
const shortPath = (p) => esc(p.length > 90 ? '…' + p.slice(-88) : p);
async function vdjPlan() {
  $('#vdjStale').innerHTML = '<div class="spinner-border spinner-border-sm"></div> Scanning…';
  let failed = true;
  await run(async () => {
    const d = await api('/api/vdj/repair');
    failed = false;
    vdjState = d;
    const running = d.vdj_running !== false;
    const warn = d.vdj_running === true ? 'VirtualDJ is running. Close it before repairing.' : d.vdj_running === null ? "Couldn't tell whether VirtualDJ is running. Close it before repairing." : '';
    $('#vdjStale').innerHTML = `<p>${d.total_under_root} VirtualDJ entries are inside the library; <b>${d.repair_count + d.skipped_count}</b> point at a file that no longer exists.</p>
      ${d.repair_count ? `<div class="d-flex align-items-center gap-3 mb-2"><h6 class="mb-0">${d.repair_count} can be re-pointed</h6>
        <button class="btn btn-sm btn-warning" data-act="vdjApply" ${running ? 'disabled' : ''}>Repair ${d.repair_count} entr${d.repair_count === 1 ? 'y' : 'ies'}</button>
        ${warn ? `<span class="text-warning small">${warn}</span>` : ''}</div>
        <div class="table-responsive mb-3"><table class="table table-sm"><thead><tr><th>VirtualDJ has</th><th>Now at</th><th>Matched by</th><th class="num">Cues</th></tr></thead><tbody>
        ${d.repairs.map((r) => `<tr><td class="small">${shortPath(r.from)}</td><td class="small">${shortPath(r.to)}</td><td class="small">${esc(r.how)}</td><td class="num">${r.cues || ''}</td></tr>`).join('')}</tbody></table></div>` : ''}
      ${d.skipped_count ? `<h6>${d.skipped_count} can't be repaired automatically</h6><div class="table-responsive"><table class="table table-sm"><thead><tr><th>VirtualDJ has</th><th>Why</th><th class="num">Cues</th></tr></thead><tbody>
        ${d.skipped.map((r) => `<tr><td class="small">${shortPath(r.path)}</td><td class="small text-body-secondary">${esc(r.reason)}</td><td class="num">${r.cues || ''}</td></tr>`).join('')}</tbody></table></div>` : ''}
      ${!d.repair_count && !d.skipped_count ? '<p class="text-success">Every VirtualDJ entry in the library points at an existing file.</p>' : ''}`;
  });
  if (failed) $('#vdjStale').innerHTML = '';
}
let vdjState = null;
async function vdjApply() {
  const n = vdjState?.repair_count || 0;
  const ok = await ask({ title: 'Repair VirtualDJ database?', ok: `Repair ${n} entries`, danger: true,
    text: `<p>This rewrites the file paths of <b>${n}</b> entr${n === 1 ? 'y' : 'ies'} in <code>${esc(vdjState.database)}</code>. Nothing else in the file changes.</p><p class="mb-0">A timestamped backup is saved next to it first, and the result is checked before it replaces the original. VirtualDJ must stay closed until this is done.</p>` });
  if (!ok) return;
  await run(async () => {
    const r = await api('/api/vdj/repair/apply', 'POST', { confirm: true });
    toast(`Repaired ${r.repaired} entries. Backup: ${r.backup}`, 'success');
    await vdjPlan();
  });
}

// ---------- log ----------
let logNext = 0;
async function pollLog() {
  if (tab !== 'log') return;
  try {
    const d = await api('/api/log?since=' + logNext);
    if (d.lines.length) {
      const box = $('#log'), atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 30;
      box.insertAdjacentHTML('beforeend', d.lines.map((l) => `<div class="log-${esc(l.level)}">${esc(l.level.padEnd(5))} ${esc(l.msg)}</div>`).join(''));
      while (box.childElementCount > 1500) box.firstChild.remove();
      if (atEnd) box.scrollTop = box.scrollHeight;
    }
    logNext = d.next;
  } catch (_) { /* server restarting */ }
}

// ---------- actions (event delegation) ----------
const actions = {
  nav: (el) => loadLibrary(el.dataset.path),
  async openPath(el) {
    const p = el.dataset.path.split('/');
    bootstrap.Modal.getInstance($('#jobModal'))?.hide();
    showTab('library');
    await loadLibrary(el.dataset.dir ? p.join('/') : p.slice(0, -1).join('/'));
  },
  pickNav: (el) => pickLoad(el.dataset.path),
  async queueDownload() {
    const urls = $('#urls').value;
    await run(async () => {
      const r = await api('/api/queue/download', 'POST', { urls });
      toast(`Queued ${r.queued.length} job${r.queued.length > 1 ? 's' : ''}`);
      if (r.invalid.length) toast('Skipped (not Spotify links): ' + r.invalid.join(', '), 'warning');
      $('#urls').value = '';
      pollState();
    });
  },
  cancelJob: (el) => run(async () => { await api(`/api/jobs/${el.dataset.id}/cancel`, 'POST'); toast('Cancel requested', 'warning'); pollState(); }),
  clearJobs: () => run(async () => { await api('/api/jobs/clear', 'POST'); pollState(); }),
  jobDetails: (el) => showJob(el.dataset.id),
  async mkdir() {
    const name = await ask({ title: 'New folder', input: '', ok: 'Create' });
    if (name) await run(async () => { await api('/api/fs/mkdir', 'POST', { parent: lib.path, name }); loadLibrary(); });
  },
  async rename(el) {
    const name = await ask({ title: 'Rename', input: el.dataset.name, ok: 'Rename' });
    if (name && name !== el.dataset.name) await run(async () => { const r = await api('/api/fs/rename', 'POST', { path: el.dataset.path, name }); vdjWarn(r.vdj_affected); loadLibrary(); });
  },
  async moveSel() { await pickLoad(lib.path); bootstrap.Modal.getOrCreateInstance($('#pickModal')).show(); },
  async pickConfirm() {
    const paths = [...lib.sel];
    await run(async () => {
      const r = await api('/api/fs/move', 'POST', { paths, to: pick.path });
      bootstrap.Modal.getInstance($('#pickModal')).hide();
      toast(`Moved ${r.moved} item${r.moved > 1 ? 's' : ''}`);
      r.errors.forEach((m) => toast(m, 'danger'));
      if (r.left_behind.length) toast(`${r.left_behind.length} file(s) already existed at the destination and were left where they were`, 'warning');
      vdjWarn(r.vdj_affected);
      loadLibrary();
    });
  },
  async deleteSel() {
    const names = [...lib.sel].map((p) => p.split('/').pop());
    const ok = await ask({ title: 'Delete?', ok: 'Move to Recycle Bin', danger: true,
      text: `<p>Send ${names.length} item${names.length > 1 ? 's' : ''} to the Recycle Bin (folders with everything inside)?</p><ul class="small">${names.slice(0, 8).map((n) => `<li>${esc(n)}</li>`).join('')}${names.length > 8 ? `<li>…and ${names.length - 8} more</li>` : ''}</ul>` });
    if (ok) await run(async () => {
      const r = await api('/api/fs/delete', 'POST', { paths: [...lib.sel] });
      toast(`Deleted ${r.deleted} item${r.deleted > 1 ? 's' : ''}`);
      r.errors.forEach((m) => toast(m, 'danger'));
      vdjWarn(r.vdj_affected);
      loadLibrary();
    });
  },
  toggleTrack: (el) => setTracked([el.dataset.id], el.dataset.on !== '1'),
  bulkGenre: () => assignGenre($('#bulkGenre').value.trim()),
  chipGenre: (el) => assignGenre(el.dataset.g),
  bulkTrack: () => art.sel.size ? setTracked([...art.sel], true) : toast('Select some artists first', 'warning'),
  bulkUntrack: () => art.sel.size ? setTracked([...art.sel], false) : toast('Select some artists first', 'warning'),
  identify: () => run(async () => { await api('/api/queue/identify', 'POST'); toast('Identify queued (see Queue)'); pollState(); }),
  async addTracked() {
    const v = $('#trackUrl').value.trim();
    if (!v) return;
    await run(async () => { await api('/api/tracked', 'POST', { add: [v] }); $('#trackUrl').value = ''; toast('Now tracking'); loadTracked(); });
  },
  runTracked: () => queueTracked(null),
  checkMissing: () => queueTracked(trk.sel.size ? [...trk.sel] : null, 'missing'),
  queueArtist: (el) => run(async () => { await api('/api/queue/download', 'POST', { urls: 'spotify:artist:' + el.dataset.id }); toast('Artist download queued (existing tracks are skipped)'); pollState(); }),
  runTrackedSel: () => trk.sel.size ? queueTracked([...trk.sel]) : toast('Select tracked artists first', 'warning'),
  vdjPlan,
  vdjApply,
};
document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (!el || !actions[el.dataset.act]) return;
  if (el.tagName === 'A') e.preventDefault();
  actions[el.dataset.act](el);
});
$('#trackUrl').addEventListener('keydown', (e) => { if (e.key === 'Enter') actions.addTracked(); });

// ---------- boot ----------
pollState().then(() => loadArtists());
setInterval(pollState, 1500);
setInterval(pollLog, 1000);
