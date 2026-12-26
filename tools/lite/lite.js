// TwinDesk Lite: turns an installed TwinDesk (Windows or macOS) into mouse, keyboard, clipboard and files
// only, through its own General › Modules setting. The app itself isn't changed, so updates keep working.
//   node lite.js            preview, changes nothing
//   node lite.js --apply    apply (quit TwinDesk first)
//   node lite.js --undo     put back what --apply changed
//   --dir <folder>          another settings folder (tests)
// GPL-3.0, like TwinDesk.
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');

// Stays: home, cursor, keyboard, clipboard, files, multi (Multi-device) and fullkvm (Login & UAC:
// the same mouse and keyboard on the lock screen). Ids: shared/modules.js.
const OFF = ['explore', 'share', 'receive', 'apps', 'remote', 'activity', 'notifications', 'mount', 'audio', 'camera',
  'rezume', 'terminal', 'calls', 'messages', 'media', 'pfiles', 'papps', 'mirror', 'deck', 'drop', 'debug', 'web',
  'airplay', 'iossign', 'phoneunlock'];

// A module that's off only loses its page: the feature's own switches go off too, or it would keep
// running unseen. Both apps' names; one a file doesn't have is skipped.
const SWITCHES = {
  apps: ['macApps.on', 'pcApps.allow', 'apps.offer', 'papps.on'],
  remote: ['remote.allow', 'remote.pad'],
  notifications: ['notifs.send', 'notifs.receive'],
  mount: ['mount.on'],
  audio: ['audio.send', 'audio.receive', 'audio.micSend', 'audio.micReceive', 'audio.phoneMedia', 'audio.phoneBt'],
  camera: ['camera.on', 'camera.share', 'camera.virtual', 'pads.on', 'pads.share', 'pads.receive'],
  rezume: ['rezume.on'],
  terminal: ['terminal.enabled', 'terminal.allowMac', 'terminal.allowPc', 'terminal.connectPc'],
  calls: ['hub.calls'], messages: ['hub.messages'], media: ['hub.media'], pfiles: ['hub.files'],
  deck: ['deck.on'], drop: ['drop.on'], web: ['web.on'], airplay: ['web.airplay'],
};

const args = process.argv.slice(2);
const has = (a) => args.includes(a);
const fail = (msg) => { console.error(msg); process.exit(1); };
const at = args.indexOf('--dir');
if (at >= 0 && !args[at + 1]) fail('--dir needs a folder.');
for (let i = 0; i < args.length; i++) {
  if (i !== at + 1 || at < 0) if (!['--apply', '--undo', '--dir'].includes(args[i])) fail(`Unknown option ${args[i]}`);
}
if (has('--apply') && has('--undo')) fail('Use --apply or --undo, not both.');
if (at < 0 && !['win32', 'darwin'].includes(process.platform)) fail('Windows and macOS only.');

const DIR = at >= 0 ? path.resolve(args[at + 1]) : process.platform === 'win32'
  ? path.join(process.env.APPDATA, 'MacShare') : path.join(os.homedir(), 'Library', 'Application Support', 'MacShare');
const FILE = path.join(DIR, 'settings.json');
const UNDO = path.join(DIR, 'lite-undo.json');

const readJson = (f) => JSON.parse(fs.readFileSync(f, 'utf8'));
function writeJson(f, v) {
  fs.writeFileSync(f + '.lite.tmp', JSON.stringify(v, null, 2));
  fs.renameSync(f + '.lite.tmp', f);
}

// TwinDesk writes its settings back while it runs, over ours.
function running() {
  if (process.platform === 'win32') {
    return /TwinDesk\.exe/i.test(execFileSync('tasklist', ['/fi', 'imagename eq TwinDesk.exe', '/fo', 'csv', '/nh'], { encoding: 'utf8' }));
  }
  try { execFileSync('pgrep', ['-f', 'TwinDesk.app/Contents/MacOS/TwinDesk$']); return true; } catch (e) {
    if (e.status === 1) return false; // none found
    throw e;
  }
}

if (!fs.existsSync(FILE)) fail(`No TwinDesk settings in ${DIR}. Open TwinDesk once, quit it, then run this again.`);
if ((has('--apply') || has('--undo')) && at < 0 && running()) fail('TwinDesk is running. Quit it from its tray or menu bar icon, then run this again.');

const s = readJson(FILE);
const list = (v) => (Array.isArray(v) ? v : []);

if (has('--undo')) {
  if (!fs.existsSync(UNDO)) fail('Nothing to undo.');
  const u = readJson(UNDO);
  // Only what --apply changed: a module turned off or on by hand since then stays so.
  const m = s.modules || {};
  s.modules = { ...m, off: list(m.off).filter((id) => !u.off.includes(id)) };
  for (const p of u.switches) { const [a, b] = p.split('.'); if (s[a]) s[a][b] = true; }
  writeJson(FILE, s);
  fs.unlinkSync(UNDO);
  console.log(`Undone: ${u.off.length} modules and ${u.switches.length} switches are back. Start TwinDesk.`);
} else {
  const m = s.modules || {};
  const off = OFF.filter((id) => !list(m.off).includes(id));
  const switches = Object.values(SWITCHES).flat().filter((p) => { const [a, b] = p.split('.'); return s[a] && s[a][b] === true; });
  console.log(`Settings:            ${FILE}`);
  console.log(`Modules to turn off: ${off.join(', ') || 'none, already Lite'}`);
  console.log(`Switches to stop:    ${switches.join(', ') || 'none'}`);
  if (!has('--apply')) console.log('Preview only. Quit TwinDesk and run again with --apply.');
  else if (!off.length && !switches.length) console.log('Nothing to change.');
  else {
    const u = fs.existsSync(UNDO) ? readJson(UNDO) : { off: [], switches: [] };
    writeJson(UNDO, { off: [...new Set([...u.off, ...off])], switches: [...new Set([...u.switches, ...switches])] });
    s.modules = { ...m, off: [...list(m.off), ...off], was: list(m.was) };
    for (const p of switches) { const [a, b] = p.split('.'); s[a][b] = false; }
    writeJson(FILE, s);
    console.log('Done. Start TwinDesk.');
  }
}
