// The real mouse of this computer, for about two seconds: driven by a peer, and pushed over to it. No clicks, no keys.
// Only when nobody has touched the computer for 30 s. NODE_PATH=<folder with ws> node tests/live.cjs <exe>
const Module = require('module'), fs = require('fs'), os = require('os'), path = require('path'), http = require('http'), assert = require('assert/strict'), { spawn } = require('child_process');
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'tdlive-')), load = Module._load;
Module._load = function (r, ...a) { return r === 'electron' ? { app: { getPath: () => root }, powerMonitor: { on() {} } } : load.call(this, r, ...a); };
const Link = require('../../windows/link.js');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (what, f, ms = 8000) => { const e = Date.now() + ms; for (;;) { const r = await f(); if (r) return r; if (Date.now() > e) throw new Error('waited for ' + what); await sleep(20); } };
const ps = spawn('powershell', ['-NoProfile', '-Command', '-'], { stdio: ['pipe', 'pipe', 'inherit'] }); let buf = '', take = null;
ps.stdout.on('data', (d) => { buf += d; const i = buf.indexOf('\n'); if (i >= 0 && take) { const l = buf.slice(0, i).trim(); buf = buf.slice(i + 1); const t = take; take = null; t(l); } });
const ask = (c) => new Promise((y) => { take = y; ps.stdin.write(c + '\n'); });
ps.stdin.write(`Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;public class M{public struct P{public int x,y;}public struct L{public uint s,t;}[DllImport("user32.dll")]public static extern bool SetProcessDPIAware();[DllImport("user32.dll")]static extern bool GetCursorPos(out P p);[DllImport("user32.dll")]public static extern bool SetCursorPos(int x,int y);[DllImport("user32.dll")]static extern void mouse_event(uint f,int x,int y,uint d,UIntPtr e);[DllImport("user32.dll")]static extern bool GetLastInputInfo(ref L l);public static string Pos(){P p;GetCursorPos(out p);return p.x+","+p.y;}public static uint Idle(){L l=new L();l.s=8;GetLastInputInfo(ref l);return unchecked((uint)Environment.TickCount-l.t);}public static string Push(int dx,int n){for(int i=0;i<n;i++){mouse_event(1,dx,0,0,UIntPtr.Zero);System.Threading.Thread.Sleep(15);}return Pos();}}'\n[void][M]::SetProcessDPIAware()\n`);
const pos = async () => (await ask('[M]::Pos()')).split(',').map(Number);
let p, code = 0, start;
(async () => {
  const idle = Number(await ask('[M]::Idle()'));
  if (idle < 30000) { console.log(`not run: this computer was used ${Math.round(idle / 1000)} s ago`); code = 3; return; }
  start = await pos();
  const ui = 47992; let key;
  p = spawn(path.resolve(process.argv[2]), ['run'], { env: { ...process.env, TDLITE_DIR: path.join(root, 'a'), TDLITE_PORT: 47991, TDLITE_UI_PORT: ui, TDLITE_QUIET: '1', TDLITE_NO_UPDATE: '1', TDLITE_PRINT_KEY: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
  await new Promise((y) => p.stdout.on('data', (d) => { const m = /key ([0-9a-f]{64})/.exec(d); if (m) { key = m[1]; y(); } }));
  const req = (u, body) => new Promise((y, n) => { const r = http.request({ host: '127.0.0.1', port: ui, path: u, method: body ? 'POST' : 'GET', headers: { 'x-key': key, 'content-type': 'application/json' } }, (s) => { let t = ''; s.on('data', (d) => { t += d; }); s.on('end', () => y(JSON.parse(t))); }); r.on('error', n); r.end(body && JSON.stringify(body)); });
  await req('/api/do', { do: 'set', clip: false, side: 'left' }); // the clipboard is left alone
  let saved = null; const got = [];
  const link = new Link({ device: { id: 'peer', name: 'UJI' }, store: { load: () => saved, save: (x) => { saved = x; }, clear() {} }, resolveAddress: () => null });
  for (const t of ['kvm.take', 'kvm.accept', 'kvm.refuse', 'kvm.home', 'kvm.release', 'k.mm', 'kvm.link']) link.on(t, (m) => got.push(m));
  link.startPairing({ address: '127.0.0.1', port: 47991 });
  await until('code', () => link.pairState && link.pairState.phase === 'code'); link.confirmCode(); await req('/api/do', { do: 'answer', ok: true });
  await until('session', () => link.status.state === 'connected'); await sleep(200);
  const mode = async () => (await req('/api/state')).mode;

  link.send({ t: 'kvm.take', route: 1, side: 'left', offset: 0.5, mouse: true });
  await until('accept', () => got.find((m) => m.t === 'kvm.accept')); await sleep(60);
  const at = await pos(); assert.ok(at[0] < 60, 'lands at the left edge: ' + at);
  for (let i = 0; i < 10; i++) { link.send({ t: 'k.mm', dx: 20, dy: 0 }); await sleep(10); }
  await sleep(80); const moved = await pos(); assert.ok(moved[0] - at[0] >= 150, `moved ${at} -> ${moved}`); assert.equal(await mode(), 'driven');
  link.send({ t: 'kvm.release', route: 1 }); await until('home', async () => await mode() === 'home');
  console.log('ok  driven: the pointer lands at the edge and follows');

  await sleep(900); await ask(`[void][M]::SetCursorPos(30, ${at[1]});[M]::Pos()`);
  await ask('[M]::Push(-12, 40)');
  const t = await until('take', () => got.find((m) => m.t === 'kvm.take')); link.send({ t: 'kvm.accept', route: t.route });
  await until('driving', async () => await mode() === 'driving'); const before = got.length;
  await ask('[M]::Push(-8, 15)'); await sleep(80);
  const dx = got.slice(before).filter((m) => m.t === 'k.mm').reduce((s, m) => s + m.dx, 0);
  const parked = await pos(); await ask('[M]::Push(-8, 5)'); assert.deepEqual(await pos(), parked, 'the pointer here stays parked');
  link.send({ t: 'kvm.home', route: t.route, offset: 0.25 }); await until('home', async () => await mode() === 'home'); await sleep(80);
  const back = await pos(); assert.ok(dx < -40, 'moves arrive over there: ' + dx); assert.ok(back[0] < 60 && Math.abs(back[1] - at[1] / 2) < 60, 'comes back at the edge: ' + back);
  console.log(`ok  driving: pushed over the left edge, ${dx} px arrived over there, home at ${back}`);
  await req('/api/do', { do: 'quit' }); await sleep(900); assert.equal(p.exitCode, 0);
})().catch((e) => { console.error('FAIL', e); code = 1; }).finally(async () => { if (p) p.kill(); if (start) await ask(`[void][M]::SetCursorPos(${start});[M]::Pos()`); ps.kill(); await sleep(300); fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }); process.exit(code); });
