// Lite against the full TwinDesk's own code in this repository (windows/*.js), under Node with a stand-in for Electron.
// NODE_PATH=<folder with ws> node tests/official.cjs [exe]      needs openssl
const Module = require('module'), fs = require('fs'), os = require('os'), path = require('path'), http = require('http'), crypto = require('crypto'), assert = require('assert/strict');
const { spawn, execFileSync } = require('child_process');
const exe = path.resolve(process.argv[2] || 'target/debug/twindesk-lite.exe');
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'tdoff-'));
const dl = path.join(root, 'official-downloads'); fs.mkdirSync(dl);
process.env.MACSHARE_DEV_PORT = '47952';
const load = Module._load;
Module._load = function (r, ...a) {
  if (r === 'electron') return { app: { getPath: (n) => n === 'downloads' ? dl : root, isPackaged: true, getVersion: () => '0' }, shell: {}, powerSaveBlocker: { start: () => 1, stop() {}, isStarted: () => false }, safeStorage: { isEncryptionAvailable: () => false }, powerMonitor: { on() {} }, net: {}, session: {} };
  const m = load.call(this, r, ...a);
  if (r === 'child_process') return { ...m, spawn: (c, ...x) => c === 'explorer.exe' ? { unref() {}, on() {} } : m.spawn(c, ...x) }; // no Explorer windows
  return m;
};
const W = path.join(__dirname, '../../windows/');
const [Server, Link, FileRecv, FileDrop, Pairing] = [['server', 'Server'], ['link', 'Link'], ['filerecv', 'FileRecv'], ['filedrop', 'FileDrop'], ['hostpair', 'Pairing']].map(([f, n]) => { const m = require(W + f + '.js'); return m[n] || m; });
const P = require('../../shared/protocol.js');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (what, f, ms = 10000) => { const e = Date.now() + ms; for (;;) { const r = await f(); if (r) return r; if (Date.now() > e) throw new Error('waited for ' + what); await sleep(60); } };
const ok = (t) => console.log('ok  ' + t);

function lite(name, port, ui) {
  const L = { down: path.join(root, name + '-dl') };
  L.p = spawn(exe, ['run'], { env: { ...process.env, COMPUTERNAME: name, TDLITE_DIR: path.join(root, name), TDLITE_PORT: port, TDLITE_UI_PORT: ui, TDLITE_DOWNLOADS: L.down, TDLITE_NO_INPUT: '1', TDLITE_QUIET: '1', TDLITE_NO_UPDATE: '1', TDLITE_PRINT_KEY: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
  L.ready = new Promise((y) => L.p.stdout.on('data', (d) => { const m = /key ([0-9a-f]{64})/.exec(d); if (m) { L.key = m[1]; y(); } }));
  L.req = (p, method = 'GET', body) => new Promise((y, n) => { const r = http.request({ host: '127.0.0.1', port: ui, path: p, method, headers: { 'x-key': L.key, 'content-type': 'application/json' } }, (s) => { let t = ''; s.on('data', (d) => { t += d; }); s.on('end', () => { try { y(JSON.parse(t)); } catch { y(t); } }); }); r.on('error', n); r.end(body); });
  L.state = () => L.req('/api/state');
  L.do = (o) => L.req('/api/do', 'POST', JSON.stringify(o));
  return L;
}

(async () => {
  const L = lite('LITE', 47951, 47961); await L.ready;

  // --- the full TwinDesk is the guest: its Link pairs with Lite, then files both ways ---
  let saved = null;
  const link = new Link({ device: { id: 'official-1', name: 'RESMI' }, store: { load: () => saved, save: (p) => { saved = p; }, clear: () => { saved = null; } }, resolveAddress: () => null });
  const settings = { files: { acceptFromMac: true } };
  const recv = new FileRecv({ link, helper: { request: async () => ({}) }, settings, onChange() {} });
  link.startPairing({ address: '127.0.0.1', port: 47951, macName: 'LITE' });
  await until('code there', () => link.pairState && link.pairState.phase === 'code');
  const s = await until('code here', async () => { const x = await L.state(); return x.pair && x.pair.code && x; });
  assert.equal(link.pairState.code, s.pair.code);
  const heard = []; for (const t of ['kvm.layout', 'kvm.link', 'clip.policy', 'clip']) link.on(t, (m) => heard.push(m));
  link.confirmCode(); await L.do({ do: 'answer', ok: true });
  await until('session', () => link.status.state === 'connected');
  await until('layout', () => heard.length >= 3);
  assert.deepEqual(heard.map((m) => m.t), ['kvm.layout', 'kvm.link', 'clip.policy']);
  ok('the full TwinDesk pairs with Lite: same code, connected');
  link.send({ t: 'kvm.layout', pcSide: 'top', along: null });
  await until('side', async () => (await L.state()).side === 'bottom');
  ok('… and says where the computers are');

  const data = crypto.randomBytes(5 * 1024 * 1024 + 3);
  const b = await L.do({ do: 'begin', files: 1, bytes: data.length, name: 'dari-lite.bin' });
  const r = await L.req('/api/send?' + new URLSearchParams({ n: b.n, i: 0, size: data.length, rel: 'dari-lite.bin' }), 'POST', data);
  assert.equal(r.ok, true, JSON.stringify(r));
  assert.ok(fs.readFileSync(path.join(dl, 'dari-lite.bin')).equals(data));
  ok('a file from Lite is saved by the full TwinDesk');

  const src = path.join(root, 'Foto'); fs.mkdirSync(path.join(src, 'dalam'), { recursive: true });
  fs.writeFileSync(path.join(src, 'a.bin'), data); fs.writeFileSync(path.join(src, 'dalam', 'b.txt'), 'halo');
  const drop = new FileDrop({ link, settings, helper: { request: async () => ({}) }, onChange() {}, onProgress() {}, notify() {} });
  assert.ok(drop.sendBatch([src], 'send'));
  await until('folder', () => fs.existsSync(path.join(L.down, 'Foto', 'dalam', 'b.txt')) && fs.existsSync(path.join(L.down, 'Foto', 'a.bin')));
  assert.ok(fs.readFileSync(path.join(L.down, 'Foto', 'a.bin')).equals(data));
  await until('done', async () => (await L.state()).xfers[0].state === 'done');
  ok('a folder from the full TwinDesk is saved by Lite');
  link.disconnect(); await until('bye', async () => (await L.state()).link !== 'connected');
  link.connect(); await until('back', () => link.status.state === 'connected');
  ok('it disconnects and comes back with its token');
  await L.do({ do: 'forget' }); await until('forgotten', () => link.status.state !== 'connected' && !saved);
  ok('Lite forgets it, and it knows');

  // --- the full TwinDesk is the host: Lite pairs with it, by address ---
  // Homebrew's openssl.cnf, and Git for Windows', put v3 extensions on every certificate, which
  // -x509v1 then can't undo: with an empty config it comes out version 1, as the ones Macs make are.
  const conf = path.join(root, 'empty.cnf'); fs.writeFileSync(conf, '');
  const env = { ...process.env, MSYS_NO_PATHCONV: '1', OPENSSL_CONF: conf };
  // A Mac's own /usr/bin/openssl is LibreSSL, which has no -x509v1: take an OpenSSL 3 if one is about.
  const openssl = ['openssl', '/opt/homebrew/bin/openssl', '/usr/local/opt/openssl/bin/openssl']
    .find((o) => { try { return /^OpenSSL/.test(execFileSync(o, ['version'], { encoding: 'utf8', env })); } catch { return false; } });
  assert.ok(openssl, 'needs OpenSSL 3 (on a Mac: brew install openssl)');
  execFileSync(openssl, ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-x509v1', '-days', '2', '-subj', '/CN=t', '-keyout', path.join(root, 'k.pem'), '-out', path.join(root, 'c.pem')], { stdio: 'ignore', env });
  execFileSync(openssl, ['pkcs12', '-export', '-inkey', path.join(root, 'k.pem'), '-in', path.join(root, 'c.pem'), '-out', path.join(root, 'i.pfx'), '-passout', 'pass:x'], { stdio: 'ignore', env });
  assert.equal(fs.readFileSync(path.join(root, 'c.pem'), 'utf8').length > 0 && /Version: 1 /.test(execFileSync(openssl, ['x509', '-in', path.join(root, 'c.pem'), '-noout', '-text'], { env })), true, 'a certificate like the ones Macs make');
  const fp = P.normFingerprint(new crypto.X509Certificate(fs.readFileSync(path.join(root, 'c.pem'))).fingerprint256);
  const server = new Server({ pfx: fs.readFileSync(path.join(root, 'i.pfx')), passphrase: 'x' });
  const pairing = new Pairing(server, { id: 'official-2', name: 'TUAN', fp });
  await new Promise((y) => server.once('listening', y));
  await L.do({ do: 'pair', address: '127.0.0.1:47952' });
  const c = await until('code', async () => { const x = await L.state(); return x.pair && x.pair.phase === 'code' && x; });
  assert.equal(pairing.pendingView().code, c.pair.code); assert.equal(pairing.pendingView().name, 'LITE');
  const got = []; server.on('message', (m) => got.push(m));
  await L.do({ do: 'answer', ok: true }); await until('confirmed', () => pairing.pendingView().confirmed); pairing.respond(true);
  await until('session', () => server.current && server.current.authed);
  await until('connected', async () => (await L.state()).link === 'connected');
  server.sendToClient({ t: 'kvm.layout', pcSide: 'left', along: null });
  await until('side', async () => (await L.state()).side === 'right');
  await until('rtt', async () => (await L.state()).rtt !== null && server.current.rttMs !== null);
  ok('Lite pairs with the full TwinDesk and connects');
  await L.do({ do: 'set', mouse: false }); await until('switch', () => got.some((m) => m.t === 'kvm.link' && m.on === false));
  pairing.forget(server.current.deviceId);
  await until('forgotten', async () => { const x = await L.state(); return x.link === 'none' && x.note; });
  ok('forgotten there, Lite says so and is ready to pair again');
  await L.do({ do: 'quit' });
})().then(() => 0, (e) => { console.error('FAIL', e); try { console.error(fs.readFileSync(path.join(root, 'LITE/lite.log'), 'utf8')); } catch { /* none */ } return 1; })
  .then(async (code) => { await sleep(700); fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }); process.exit(code); });
