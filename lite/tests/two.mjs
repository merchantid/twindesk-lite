// Two Lites on this computer: pairing, session, files, disconnecting, forgetting. No mouse, no clipboard, no browser.
// node tests/two.mjs [path to the exe]
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync, readFileSync, readdirSync, statSync, writeFileSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { randomBytes } from 'node:crypto';
import http from 'node:http';
import assert from 'node:assert/strict';

const exe = resolve(process.argv[2] || ('target/debug/twindesk-lite' + (process.platform === 'win32' ? '.exe' : '')));
const root = mkdtempSync(join(tmpdir(), 'tdlite-'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const procs = [];

class Lite {
  constructor(name, port, ui) { Object.assign(this, { name, port, ui, dir: join(root, name), down: join(root, name + '-downloads') }); }
  start() {
    this.p = spawn(exe, ['run'], { env: { ...process.env, COMPUTERNAME: this.name, TDLITE_DIR: this.dir, TDLITE_PORT: this.port, TDLITE_UI_PORT: this.ui, TDLITE_DOWNLOADS: this.down, TDLITE_NO_INPUT: '1', TDLITE_QUIET: '1', TDLITE_NO_UPDATE: '1', TDLITE_SHOW_SELF: '1', TDLITE_PRINT_KEY: '1' }, stdio: ['ignore', 'pipe', 'inherit'] });
    procs.push(this.p);
    return new Promise((y) => this.p.stdout.on('data', (d) => { const m = /key ([0-9a-f]{64})/.exec(d); if (m) { this.key = m[1]; y(); } }));
  }
  req(path, { method = 'GET', body, headers = {} } = {}) {
    return new Promise((y, n) => {
      const r = http.request({ host: '127.0.0.1', port: this.ui, path, method, headers: { 'x-key': this.key, ...headers } }, (res) => { let t = ''; res.on('data', (d) => { t += d; }); res.on('end', () => y({ status: res.statusCode, text: t, json: (() => { try { return JSON.parse(t); } catch { return null; } })() })); });
      r.on('error', n); r.end(body);
    });
  }
  async state() { return (await this.req('/api/state')).json; }
  do(o) { return this.req('/api/do', { method: 'POST', body: JSON.stringify(o), headers: { 'content-type': 'application/json' } }); }
  async until(what, f, ms = 12000) { const end = Date.now() + ms; let s; while (Date.now() < end) { s = await this.state(); if (f(s)) return s; await sleep(80); } throw new Error(`${this.name}: ${what}\n${JSON.stringify(s, null, 1)}`); }
  async send(files) {
    const bytes = files.reduce((s, f) => s + f.data.length, 0);
    const { json: { n } } = await this.do({ do: 'begin', files: files.length, bytes, name: 'tes' });
    let r;
    for (let i = 0; i < files.length; i++) { r = await this.req('/api/send?' + new URLSearchParams({ n, i, size: files[i].size ?? files[i].data.length, rel: files[i].rel }), { method: 'POST', body: files[i].data }); if (r.status !== 200) break; }
    return { n, r };
  }
}
const ok = (t) => console.log('ok  ' + t);

const a = new Lite('MEJA', 47931, 47941), b = new Lite('LAPTOP', 47932, 47942);
try {
  await Promise.all([a.start(), b.start()]);
  // the page's door
  assert.equal((await a.req('/')).status, 200);
  assert.equal((await a.req('/api/state', { headers: { 'x-key': 'salah' } })).status, 401);
  assert.equal((await a.req('/api/state', { headers: { host: 'evil.example' } })).status, 403);
  ok('page needs the key and the right host');

  const seen = await a.until('sees LAPTOP', (s) => s.near.some((d) => d.name === 'LAPTOP'));
  const id = seen.near.find((d) => d.name === 'LAPTOP').id;
  ok('finds the other one on the network');

  // refused
  await a.do({ do: 'pair', id });
  let [pa, pb] = await Promise.all([a, b].map((x) => x.until('code', (s) => s.pair?.phase === 'code')));
  assert.match(pa.pair.code, /^\d{6}$/); assert.equal(pa.pair.code, pb.pair.code); assert.equal(pb.pair.name, 'MEJA');
  await b.do({ do: 'answer', ok: false });
  await a.until('refused', (s) => s.pair?.phase === 'failed'); await a.do({ do: 'answer', ok: false });
  await a.until('closed', (s) => !s.pair && !s.peer);
  ok('same code on both, and a refusal is one');

  // one side alone is not enough
  await a.do({ do: 'pair', id });
  await Promise.all([a, b].map((x) => x.until('code', (s) => s.pair?.phase === 'code')));
  await b.do({ do: 'answer', ok: true }); await sleep(500);
  assert.equal((await b.state()).peer, null);
  await a.do({ do: 'answer', ok: true });
  await Promise.all([a, b].map((x) => x.until('connected', (s) => s.link === 'connected' && s.rtt !== null)));
  ok('pairs after both agree, connects');

  // side
  await b.do({ do: 'set', side: 'top' }); await a.until('side', (s) => s.side === 'bottom');
  await a.do({ do: 'set', side: 'left' }); await b.until('side', (s) => s.side === 'right');
  ok('the side follows on the other computer');

  // files
  const big = randomBytes(40 * 1024 * 1024 + 7), t0 = Date.now();
  let s = await a.send([{ rel: 'besar.bin', data: big }]); assert.equal(s.r.status, 200, s.r.text);
  console.log(`    40 MB in ${Date.now() - t0} ms`);
  assert.ok(readFileSync(join(b.down, 'besar.bin')).equals(big));
  s = await b.send([{ rel: 'foto/a.txt', data: Buffer.from('A') }, { rel: 'foto/dalam/b.txt', data: Buffer.from('B') }, { rel: 'foto/kosong', data: Buffer.alloc(0) }]); assert.equal(s.r.status, 200, s.r.text);
  s = await b.send([{ rel: 'foto/a.txt', data: Buffer.from('C') }]); assert.equal(s.r.status, 200, s.r.text);
  assert.equal(readFileSync(join(a.down, 'foto/dalam/b.txt'), 'utf8'), 'B'); assert.equal(readFileSync(join(a.down, 'foto/kosong')).length, 0);
  assert.equal(readFileSync(join(a.down, 'foto/a.txt'), 'utf8'), 'A'); assert.equal(readFileSync(join(a.down, 'foto 2/a.txt'), 'utf8'), 'C');
  s = await b.send([{ rel: '../keluar.txt', data: Buffer.from('x') }]); assert.equal(s.r.status, 400); assert.ok(!existsSync(join(root, 'keluar.txt')));
  s = await b.send([{ rel: 'kurang.txt', size: 99, data: Buffer.from('x') }]); assert.equal(s.r.status, 400);
  await b.do({ do: 'set', files: false });
  s = await a.send([{ rel: 'tidak.txt', data: Buffer.from('x') }]); assert.equal(s.r.status, 400); assert.match(s.r.text, /belum mengizinkan/);
  await b.do({ do: 'set', files: true });
  await sleep(200);
  assert.deepEqual(readdirSync(a.down).sort(), ['foto', 'foto 2']); assert.deepEqual(readdirSync(b.down), ['besar.bin']);
  ok('files and folders arrive whole, never over others, never outside, no leftovers');

  // disconnect and back, from either side
  await b.do({ do: 'disconnect' }); await a.until('stopped', (x) => x.link === 'stopped'); await sleep(1500);
  assert.equal((await a.state()).link, 'stopped');
  await b.do({ do: 'connect' }); await a.until('invited', (x) => x.link === 'connected');
  await a.do({ do: 'disconnect' }); await b.until('bye', (x) => x.link !== 'connected');
  await a.do({ do: 'connect' }); await b.until('back', (x) => x.link === 'connected');
  ok('disconnects and connects from both sides');

  // crash and restart
  b.p.kill(); await a.until('lost', (x) => x.link === 'connecting');
  await b.start(); await a.until('again', (x) => x.link === 'connected', 15000);
  ok('comes back by itself after the other one restarted');
  // Windows seals the settings for its user (DPAPI); a Mac keeps them in a file only its owner reads.
  if (process.platform === 'win32') assert.ok(!readFileSync(join(a.dir, 'config.bin')).includes('LAPTOP'));
  else assert.equal(statSync(join(a.dir, 'config.bin')).mode & 0o777, 0o600);

  await b.do({ do: 'forget' }); await a.until('forgotten', (x) => x.link === 'none' && !x.peer);
  ok('forgetting ends it on both');
  await Promise.all([a.do({ do: 'quit' }), b.do({ do: 'quit' })]); await sleep(1200);
  assert.ok(a.p.exitCode === 0 && b.p.exitCode === 0);
  ok('quits');
} catch (e) { console.error('FAIL', e); for (const n of ['MEJA', 'LAPTOP']) try { console.error(n, readFileSync(join(root, n, 'lite.log'), 'utf8')); } catch { /* none */ } process.exitCode = 1; }
for (const p of procs) p.kill();
await sleep(200);
rmSync(root, { recursive: true, force: true });
