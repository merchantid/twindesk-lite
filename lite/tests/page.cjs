// The settings page in a headless Chrome, with real clicks, against two Lites. Screenshots go to the folder given.
// NODE_PATH=<folder with ws> node tests/page.cjs <exe> <folder>
const { spawn } = require('child_process'), fs = require('fs'), os = require('os'), path = require('path'), http = require('http'), assert = require('assert/strict'), WebSocket = require('ws');
const exe = path.resolve(process.argv[2]), out = path.resolve(process.argv[3]); fs.mkdirSync(out, { recursive: true });
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'tdpage-')), procs = [];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const chrome = ['C:/Program Files/Google/Chrome/Application/chrome.exe', 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
  '/Applications/Chromium.app/Contents/MacOS/Chromium'].find((p) => fs.existsSync(p));
const lite = (name, port, ui) => new Promise((y) => {
  const p = spawn(exe, ['run'], { env: { ...process.env, COMPUTERNAME: name, TDLITE_DIR: path.join(root, name), TDLITE_PORT: port, TDLITE_UI_PORT: ui, TDLITE_DOWNLOADS: path.join(root, name + '-dl'), TDLITE_NO_INPUT: '1', TDLITE_QUIET: '1', TDLITE_NO_UPDATE: '1', TDLITE_SHOW_SELF: '1', TDLITE_PRINT_KEY: '1' }, stdio: ['ignore', 'pipe', 'ignore'] });
  procs.push(p); p.stdout.on('data', (d) => { const m = /key ([0-9a-f]{64})/.exec(d); if (m) y(`http://127.0.0.1:${ui}/#${m[1]}`); });
});
const get = (u, method = 'GET') => new Promise((y, n) => http.request(u, { method }, (r) => { let t = ''; r.on('data', (d) => { t += d; }); r.on('end', () => y(JSON.parse(t))); }).on('error', n).end());
async function tab(url) {
  const t = await get('http://127.0.0.1:47999/json/new?about:blank', 'PUT'), ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((y) => ws.on('open', y));
  let n = 0; const wait = new Map(), T = { errors: [] };
  ws.on('message', (d) => { const m = JSON.parse(d); if (m.id) { wait.get(m.id)(m.result || m.error); } else if (m.method === 'Runtime.exceptionThrown' || (m.method === 'Log.entryAdded' && m.params.entry.level === 'error')) T.errors.push(JSON.stringify(m.params).slice(0, 400)); });
  T.cmd = (method, params = {}) => new Promise((y) => { wait.set(++n, y); ws.send(JSON.stringify({ id: n, method, params })); });
  T.js = async (e) => { const r = await T.cmd('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(e + ': ' + JSON.stringify(r.exceptionDetails).slice(0, 300)); return r.result.value; };
  T.until = async (e, ms = 12000) => { const end = Date.now() + ms; while (!(await T.js(e))) { if (Date.now() > end) throw new Error('waited: ' + e + '\n' + await T.js('document.body.innerText')); await sleep(80); } };
  T.click = async (sel, words) => { // a real click where it is
    const p = await T.js(`(()=>{const e=[...document.querySelectorAll(${JSON.stringify(sel)})].find(e=>e.offsetParent&&(!${JSON.stringify(words || '')}||e.closest('.row')?.innerText.includes(${JSON.stringify(words || '')})||e.innerText.includes(${JSON.stringify(words || '')})));if(!e)return null;e.scrollIntoView({block:'center'});const r=e.getBoundingClientRect();return[r.x+r.width/2,r.y+r.height/2]})()`);
    assert.ok(p, 'no ' + sel); for (const type of ['mousePressed', 'mouseReleased']) await T.cmd('Input.dispatchMouseEvent', { type, x: p[0], y: p[1], button: 'left', clickCount: 1 });
  };
  T.look = async (dark, width = 460) => { await T.cmd('Emulation.setDeviceMetricsOverride', { width, height: 800, deviceScaleFactor: 1, mobile: false }); await T.cmd('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: dark ? 'dark' : 'light' }] }); };
  T.shot = async (name) => { await T.js('scrollTo(0,0)'); await sleep(250); const h = await T.js('document.documentElement.scrollHeight'); const r = await T.cmd('Page.captureScreenshot', { captureBeyondViewport: true, clip: { x: 0, y: 0, width: 460, height: Math.max(h, 500), scale: 1 } }); fs.writeFileSync(path.join(out, name + '.png'), Buffer.from(r.data, 'base64')); assert.ok(await T.js('document.documentElement.scrollWidth<=innerWidth'), 'scrolls sideways: ' + name); };
  await T.cmd('Runtime.enable'); await T.cmd('Log.enable'); await T.cmd('Page.enable'); await T.look(false); await T.cmd('Page.navigate', { url }); return T;
}
(async () => {
  const [ua, ub] = await Promise.all([lite('PC-MEJA', 47971, 47981), lite('LAPTOP-KANTOR', 47972, 47982)]);
  procs.push(spawn(chrome, ['--headless=new', '--remote-debugging-port=47999', '--user-data-dir=' + path.join(root, 'chrome'), '--no-first-run', 'about:blank'], { stdio: 'ignore' }));
  for (let i = 0; i < 100; i++) { try { await get('http://127.0.0.1:47999/json/version'); break; } catch { await sleep(100); } }
  const a = await tab(ua), b = await tab(ub);
  await a.until(`document.querySelector('#near').innerText.includes('LAPTOP-KANTOR')`);
  assert.equal(await a.js('location.hash'), '');
  await a.shot('1-cari');
  await a.click('#near button', 'LAPTOP-KANTOR');
  await a.until(`/\\d{3} \\d{3}/.test(document.querySelector('#code').textContent)`); await b.until(`/\\d{3} \\d{3}/.test(document.querySelector('#code').textContent)`);
  assert.equal(await a.js(`document.querySelector('#code').textContent`), await b.js(`document.querySelector('#code').textContent`));
  await b.shot('2-kode');
  await a.click('#pairYes'); await a.until(`document.querySelector('#pairP').textContent.includes('setujui')`); await b.click('#pairYes');
  await Promise.all([a, b].map((t) => t.until(`document.querySelector('#haveT').textContent.startsWith('Tersambung')`)));
  await a.click('[data-side=left]'); await b.until(`document.querySelector('[data-side=right]').getAttribute('aria-pressed')==='true'`);
  // choosing files, a folder's paths included
  await a.js(`send([{file:new File([new Uint8Array(3e6)],'laporan.pdf'),rel:'laporan.pdf'}]); send([{file:new File(['a'],'a.jpg'),rel:'Foto/a.jpg'},{file:new File(['b'],'b.jpg'),rel:'Foto/b.jpg'}])`);
  await b.until(`document.querySelector('#xfers').innerText.includes('Foto') && document.querySelector('#xfers').innerText.includes('laporan.pdf')`);
  await a.until(`!sending`);
  assert.ok(fs.existsSync(path.join(root, 'LAPTOP-KANTOR-dl', 'Foto', 'b.jpg')));
  await b.click('[data-set=files]'); await b.until('S.files===false');
  await a.js(`send([{file:new File(['x'],'ditolak.txt'),rel:'ditolak.txt'}])`); await a.until(`document.querySelector('#xfers').innerText.includes('belum mengizinkan')`);
  await a.js(`document.querySelector('#say').hidden=true`);
  await a.click('#more summary'); await a.shot('3-tersambung'); await b.look(true); await b.shot('4-gelap');
  await a.look(false, 320); await sleep(200); assert.ok(await a.js('document.documentElement.scrollWidth<=innerWidth'), 'narrow'); await a.look(false);
  await a.click('#disconnect'); await a.until(`document.querySelector('#haveT').textContent.startsWith('Terputus')`); await a.shot('5-terputus');
  await a.click('#connect'); await a.until(`document.querySelector('#haveT').textContent.startsWith('Tersambung')`);
  await b.click('#more summary'); await b.click('#quit'); await b.until(`document.querySelector('#offT').textContent.includes('dimatikan')`);
  const bad = [...a.errors, ...b.errors].filter((e) => !/400|ERR_CONNECTION_REFUSED/.test(e)); assert.deepEqual(bad, []);
  console.log('ok  the page: find, compare, connect, place, send, refuse, disconnect, connect, quit');
})().then(() => 0, (e) => { console.error('FAIL', e); return 1; }).then(async (c) => { for (const p of procs) p.kill(); await sleep(800); try { fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }); } catch { /* Chrome still closing */ } process.exit(c); });
