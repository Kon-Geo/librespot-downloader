// Headless UI check. Builds a scratch library, starts `serve --offline` against it and clicks through the panel.
// Usage: cargo build && cd tests/ui && npm install && node check.mjs [path-to-chrome]
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import puppeteer from 'puppeteer-core';

const CHROME = process.argv[2] || ['C:/Program Files/Google/Chrome/Application/chrome.exe', 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'].find(fs.existsSync);
const EXE = path.resolve('../../target/debug/librespot-downloader' + (process.platform === 'win32' ? '.exe' : ''));
const PORT = 20000 + Math.floor(Math.random() * 30000); // random so a leftover server can't be mistaken for ours
const A = '4uLU6hMCjMI75M1A2tKUQC', B = '5uLU6hMCjMI75M1A2tKUQC', C = '6uLU6hMCjMI75M1A2tKUQC';

const work = fs.mkdtempSync(path.join(os.tmpdir(), 'lsd-ui-'));
const lib = path.join(work, 'lib');
const put = (rel, body = 'x') => { const p = path.join(lib, rel); fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(p, body); };
put(`Rock/Band/Big Album/Band - Song One (${A}).flac`);
put(`Rock/Band/Big Album/Band - Song Two (${B}).mp3`);
put(`Rock/Band/Big Album/foreign file.webm`);
put(`Rock/Band/Singles/Band - Alone (${C}).mp3`);
put(`Generic/New Artist/Album One/New Artist - T (${A}).ogg`);
put('Λαικά/Οικονομόπουλος/Nikos & Co - Song [39X1].m4a');
const vdjPath = path.join(work, 'vdj.xml');
fs.writeFileSync(vdjPath, `<?xml version="1.0" encoding="UTF-8"?>
<VirtualDJ_Database Version="2025">
 <Song FilePath="${lib}\\Rock\\Band\\Big Album\\Band - Song One (${A}).flac" FileSize="1"><Infos SongLength="200.5" Bitrate="900" PlayCount="3"/><Scan Bpm="0.5" Key="Am"/><Poi Type="cue" Num="1"/><Poi Type="cue" Num="2"/></Song>
 <Song FilePath="${lib}\\Rock\\Old Place\\Gone (${B}).mp3" FileSize="1"><Scan Bpm="0.5"/></Song>
</VirtualDJ_Database>`);
const NEW_ID = 'NNNNNNNNNNNNNNNNNNNNNN', BAND_ID = 'AAAAAAAAAAAAAAAAAAAAAA';
fs.writeFileSync(path.join(work, 'config.json'), JSON.stringify({
  root_folder: lib, singles_folder: 'Singles', default_genre: 'Generic', exclude: {},
  artist_genres: { [BAND_ID]: ['Rock'] }, artist_names: { [BAND_ID]: 'Band' }, vdj_database: vdjPath,
}));
fs.mkdirSync(path.join(work, '.cache'));
fs.writeFileSync(path.join(work, '.cache', 'jobs.json'), JSON.stringify([{ id: 1, kind: { type: 'download', url: 'https://open.spotify.com/album/' + A }, label: 'album ' + A, status: 'queued', created: Math.floor(Date.now() / 1000), started: null, finished: null, progress: '', steps: [], error: null }]));
fs.writeFileSync(path.join(work, '.cache', 'artist_index.json'), JSON.stringify({ [NEW_ID]: { name: 'New Artist', folder: 'New Artist' } }));

const server = spawn(EXE, ['serve', '--offline', '--port', String(PORT)], { cwd: work, stdio: 'ignore' });
let failures = 0;
const check = (name, ok, extra = '') => { console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : '  ' + extra}`); if (!ok) failures++; };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const exists = (rel) => fs.existsSync(path.join(lib, rel));

let browser, page;
try {
  for (let i = 0; i < 50; i++) { try { if ((await fetch(`http://127.0.0.1:${PORT}/api/state`)).ok) break; } catch (_) { await sleep(200); } }
  browser = await puppeteer.launch({ executablePath: CHROME, headless: true, args: ['--no-sandbox'] });
  page = await browser.newPage();
  await page.setViewport({ width: 1400, height: 900 });
  const errors = [];
  page.on('pageerror', (e) => errors.push('pageerror: ' + e.message));
  page.on('console', (m) => { if (m.type() === 'error') errors.push('console: ' + m.text()); });
  page.on('requestfailed', (r) => errors.push('requestfailed: ' + r.url()));
  const shot = (n) => page.screenshot({ path: path.join(work, n + '.png') });
  const text = (sel) => page.$eval(sel, (e) => e.innerText);
  const click = async (sel) => {
    for (let i = 0; ; i++) { // the panel re-renders on a timer; retry if the node vanished mid-click
      try {
        if (!/askOk|pickConfirm/.test(sel)) await page.waitForFunction(() => !document.querySelector('.modal-backdrop') && !document.querySelector('.modal.show'), { timeout: 5000 }); // wait for a closing dialog's backdrop to go
        await page.waitForSelector(sel, { visible: true }); await page.click(sel); return;
      } catch (e) { if (i >= 3 || !/detached|not clickable|not find/i.test(e.message)) throw e; await sleep(300); }
    }
  };
  const tab = async (name) => { await click(`[data-tab=${name}]`); await sleep(400); };
  const rowsText = () => page.$$eval('tbody tr', (rs) => rs.filter((r) => r.offsetParent).map((r) => r.innerText.replace(/\s+/g, ' ').trim()));
  const waitToast = async (re) => { await page.waitForFunction((src) => [...document.querySelectorAll('#toasts .alert')].some((a) => new RegExp(src).test(a.textContent)), { timeout: 5000 }, re.source); };

  await page.goto(`http://127.0.0.1:${PORT}/`);
  await page.waitForFunction(() => document.querySelector('#rootLabel').textContent.length > 0);
  check('page loads and polls state', true);
  check('Bootstrap is applied (offline vendored copy)', await page.evaluate(() => typeof bootstrap !== 'undefined' && getComputedStyle(document.querySelector('.navbar')).display === 'flex'));

  // --- Queue (offline mode: nothing can run, and the panel must say so)
  await page.waitForFunction(() => !document.querySelector('#offlineBanner').classList.contains('d-none'), { timeout: 5000 });
  check('offline mode is announced in a banner', true);
  await page.type('#urls', 'https://open.spotify.com/album/' + A);
  await click('[data-act=queueDownload]');
  await waitToast(/offline mode/);
  check('queue: adding a job in offline mode is refused with an explanation', true);
  let rows = await rowsText();
  check('queue: a job restored from a previous session is listed as queued', rows.some((r) => /album .*queued/.test(r)), rows.join(' | '));
  await click('[data-act=cancelJob]');
  await page.waitForFunction(() => document.querySelector('#jobsBody').innerText.includes('cancelled'), { timeout: 5000 });
  check('queue: queued job can be cancelled', true);
  await shot('1-queue');

  // --- Library with VirtualDJ data
  await tab('library');
  rows = await rowsText();
  check('library: root lists genre folders incl. Greek name', ['Generic', 'Rock', 'Λαικά'].every((g) => rows.some((r) => r.includes(g))), rows.join(' | '));
  for (const part of ['Rock', 'Band', 'Big Album']) {
    await page.waitForFunction((p) => [...document.querySelectorAll('#libBody a[data-act=nav]')].some((a) => a.textContent === p), { timeout: 8000 }, part);
    await page.evaluate((p) => [...document.querySelectorAll('#libBody a[data-act=nav]')].find((a) => a.textContent === p).click(), part);
  }
  await page.waitForFunction(() => document.querySelector('#libBody').innerText.includes('Song One'), { timeout: 8000 });
  rows = await rowsText();
  const one = rows.find((r) => r.includes('Song One')) || '';
  check('library: VirtualDJ BPM/key/length/bitrate/cues shown', /120\.0/.test(one) && /Am/.test(one) && /3:20/.test(one) && /900/.test(one) && /analysed/.test(one), one);
  check('library: file missing from VirtualDJ is flagged', (rows.find((r) => r.includes('Song Two')) || '').includes('not in VDJ'));
  check('library: foreign (non-downloader) file still listed', rows.some((r) => r.includes('foreign file.webm')));
  await shot('2-library');

  // --- Artists / genres / tracking
  await tab('artists');
  rows = await rowsText();
  check('artists: configured and discovered artists listed', rows.some((r) => r.includes('Band') && r.includes('Rock')) && rows.some((r) => r.includes('New Artist') && r.includes('Generic')), rows.join(' | '));
  check('artists: unsorted badge shown', !(await page.$eval('#unsortedBadge', (e) => e.classList.contains('d-none'))));
  await click(`.art-sel[data-id=${NEW_ID}]`);
  await page.type('#bulkGenre', 'Pop');
  await click('[data-act=bulkGenre]');
  await waitToast(/Genre set to Pop/);
  check('artists: assigning a genre re-files the folder on disk', exists('Pop/New Artist/Album One/New Artist - T (' + A + ').ogg') && !exists('Generic/New Artist'));
  await page.waitForFunction((id) => { const r = document.querySelector(`.art-sel[data-id=${id}]`)?.closest('tr'); return r && r.innerText.includes('Pop'); }, { timeout: 5000 }, NEW_ID); // the list refreshes after the toast
  await sleep(500);
  await click(`[data-act=toggleTrack][data-id=${NEW_ID}]`);
  await waitToast(/Tracking 1 artist/);
  check('artists: star marks an artist as tracked (saved to config.json)', Object.keys(JSON.parse(fs.readFileSync(path.join(work, 'config.json'), 'utf8')).tracked_artists || {}).includes(NEW_ID));
  check('config.json was backed up before the first write', fs.existsSync(path.join(work, 'config.json.bak')));
  await shot('3-artists');

  await tab('tracked');
  rows = await rowsText();
  check('tracked: tracked artist listed with its genre', rows.some((r) => r.includes('New Artist') && r.includes('Pop')), rows.join(' | '));
  await click('[data-act=runTracked]');
  await waitToast(/offline mode/);
  check('tracked: "Download all tracked" is refused in offline mode', true);
  await page.select('#schedule', '12');
  await waitToast(/Auto-update saved/);
  await page.waitForFunction(() => document.querySelector('#nextRun').textContent.startsWith('next:') || document.querySelector('#nextRun').textContent.includes('queued'), { timeout: 5000 });
  check('tracked: auto-update schedule is saved to config.json', JSON.parse(fs.readFileSync(path.join(work, 'config.json'), 'utf8')).tracked_schedule_hours === 12);
  await shot('4-tracked');

  // --- Library file management
  const libHas = (t, yes = true) => page.waitForFunction((t, yes) => document.querySelector('#libBody').innerText.includes(t) === yes, { timeout: 6000 }, t, yes);
  await tab('library');
  await page.evaluate(() => document.querySelector('#crumbs a[data-path=""]').click());
  await libHas('Rock');
  await click('[data-act=mkdir]');
  await page.waitForSelector('#askInput', { visible: true }); await sleep(500);
  await page.type('#askInput', 'Archive');
  await click('#askOk');
  await libHas('Archive');
  check('library: new folder is created', exists('Archive'));
  await sleep(700); // let the post-create reload finish before selecting
  await click('.lib-sel[data-path="Λαικά"]');
  await click('#btnMove'); await page.waitForSelector('#pickList a', { visible: true }); await sleep(500);
  await page.evaluate(() => [...document.querySelectorAll('#pickList a')].find((a) => a.textContent.includes('Archive')).click()); await sleep(600);
  await click('[data-act=pickConfirm]');
  await libHas('Λαικά', false);
  check('library: move via folder picker', exists('Archive/Λαικά/Οικονομόπουλος') && !exists('Λαικά'));
  await page.evaluate(() => [...document.querySelectorAll('#libBody a[data-act=nav]')].find((a) => a.textContent === 'Archive').click());
  await libHas('Λαικά');
  await click('[data-act=rename][data-name="Λαικά"]');
  await page.waitForSelector('#askInput', { visible: true }); await sleep(500);
  await page.click('#askInput', { clickCount: 3 }); await page.type('#askInput', 'Laika');
  await click('#askOk');
  await libHas('Laika');
  check('library: rename', exists('Archive/Laika') && !exists('Archive/Λαικά'));
  await click('.lib-sel[data-path="Archive/Laika"]');
  await click('#btnDelete'); await page.waitForSelector('#askOk', { visible: true }); await sleep(500);
  check('library: delete asks for confirmation', (await text('#askTitle')).includes('Delete'));
  await click('#askOk');
  await libHas('Laika', false);
  check('library: delete removes it (Recycle Bin)', !exists('Archive/Laika'));
  await shot('5-library-after');

  // --- VirtualDJ + log
  await tab('vdj');
  await page.waitForFunction(() => document.querySelector('#vdjInfo').innerText.includes('vdj.xml'), { timeout: 5000 }).catch(() => {});
  check('vdj: database path and song count shown', /2/.test(await text('#vdjInfo')) && (await text('#vdjInfo')).includes('vdj.xml'), await text('#vdjInfo'));
  await click('[data-act=vdjPlan]');
  await page.waitForFunction(() => document.querySelector('#vdjStale').innerText.includes('no longer exists'), { timeout: 8000 });
  const plan = await text('#vdjStale');
  check('vdj: stale entry found and matched to its new file by track id', plan.includes('Gone') && plan.includes('Song Two') && plan.includes('track id'), plan);
  const running = await page.evaluate(async () => (await (await fetch('/api/vdj/repair')).json()).vdj_running);
  if (running === false) {
    await click('[data-act=vdjApply]');
    await page.waitForSelector('#askOk', { visible: true }); await sleep(500);
    check('vdj: repair asks for confirmation naming the database', (await text('#askText')).includes('vdj.xml'));
    await click('#askOk');
    await waitToast(/Repaired 1 entries/);
    const xml = fs.readFileSync(vdjPath, 'utf8');
    check('vdj: database rewritten to the new path', xml.includes('Band - Song Two') && !xml.includes('Old Place'));
    check('vdj: timestamped backup of the original exists', fs.readdirSync(work).some((f) => f.startsWith('vdj.xml.lsd-backup-')));
    await page.waitForFunction(() => document.querySelector('#vdjStale').innerText.includes('Every VirtualDJ entry'), { timeout: 8000 });
    check('vdj: plan is clean after repair', true);
  } else {
    check('vdj: apply is disabled while VirtualDJ is running (or its state is unknown)', await page.$eval('[data-act=vdjApply]', (b) => b.disabled));
  }
  await tab('log');
  check('log tab opens', await page.$eval('#log', (e) => !!e));

  const bad = errors.filter((e) => !/Failed to load resource.*(409|400)/.test(e));
  check('no JS errors or failed requests', bad.length === 0, bad.join(' | '));
  console.log('screenshots + scratch data:', work);
} catch (e) {
  console.log('FAIL  script error:', e.stack);
  try { await page.screenshot({ path: path.join(work, 'failure.png') }); console.log('state:', await page.evaluate(() => JSON.stringify({ sel: [...lib.sel], tab, btn: document.querySelector('#btnMove').disabled, modals: [...document.querySelectorAll('.modal.show')].map((m) => m.id), pick: document.querySelector('#pickList').innerText }))); console.log('failure screenshot in', work); } catch (_) {}
  failures++;
} finally {
  await browser?.close();
  server.kill();
}
console.log(failures ? `\n${failures} check(s) failed` : '\nAll UI checks passed');
process.exit(failures ? 1 : 0);
