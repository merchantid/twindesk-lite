// TwinDesk Lite. GPL-3.0.
//! What everything shares: settings on disk, this computer's identity, and what's going on now.
use crate::kvm::{Mode, Side};
use crate::net::Sess;
use crate::win::{self, In, Input};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Notify};

#[macro_export]
macro_rules! log { ($($a:tt)*) => { $crate::app::write_log(&format!($($a)*)) } }

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub os: String,
    /// We connect to it (we have the token), or it connects to us (we have the token's hash).
    pub guest: bool,
    pub secret: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub fp: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Cfg {
    pub id: String,
    pub name: String,
    pub ui_key: String,
    pub cert: String,
    pub key: String,
    /// Where the other computer is.
    pub side: Option<Side>,
    pub mouse: bool,
    pub clip: bool,
    pub files: bool,
    pub firewall: bool,
    pub peer: Option<Peer>,
}

impl Default for Cfg {
    fn default() -> Cfg {
        Cfg { id: String::new(), name: String::new(), ui_key: String::new(), cert: String::new(), key: String::new(), side: Some(Side::Right), mouse: true, clip: true, files: true, firewall: false, peer: None }
    }
}

#[derive(Clone)]
pub struct Found { pub name: String, pub os: String, pub address: IpAddr, pub port: u16, pub seen: Instant }

#[derive(Clone)]
pub struct Pair { pub host: bool, pub phase: &'static str, pub name: String, pub code: String, pub error: String, pub answer: Option<mpsc::UnboundedSender<bool>> }

#[derive(Clone, Serialize)]
pub struct Xfer { pub n: u64, pub batch: String, pub out: bool, pub name: String, pub files: u64, pub bytes: u64, pub done: u64, pub state: &'static str, pub error: String, #[serde(skip)] pub path: Option<PathBuf> }

#[derive(Default)]
pub struct Live {
    pub stopped: bool,
    pub takeover: bool,
    pub note: String,
    /// Connect pressed here, and the other computer is the one that connects: our beacon asks it, until then.
    pub want: Option<(String, Instant)>,
    pub pair: Option<Pair>,
    pub found: HashMap<String, Found>,
    pub mode: Option<Mode>,
    pub kvm_note: String,
    pub rtt: Option<u64>,
    pub xfers: Vec<Xfer>,
    pub fails: HashMap<IpAddr, (u32, Instant)>,
    pub page_seen: Option<Instant>,
}

pub struct App {
    pub dir: PathBuf,
    pub cfg: Mutex<Cfg>,
    pub live: Mutex<Live>,
    pub sess: Mutex<Option<Arc<Sess>>>,
    pub input: OnceLock<Input>,
    pub port: AtomicU16,
    pub ui_port: AtomicU16,
    pub fp: OnceLock<String>,
    /// Something changed for the connecting loop: look again now.
    pub poke: Notify,
    pub quit: Notify,
}

impl App {
    pub fn load() -> App {
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = own_only(&dir);
        let mut cfg = read_cfg().unwrap_or_default();
        if cfg.id.is_empty() {
            cfg.id = hex(16);
            cfg.ui_key = hex(32);
            cfg.name = this_computer();
        }
        App { dir, cfg: Mutex::new(cfg), live: Default::default(), sess: Mutex::new(None), input: OnceLock::new(), port: AtomicU16::new(0), ui_port: AtomicU16::new(0), fp: OnceLock::new(), poke: Notify::new(), quit: Notify::new() }
    }

    pub fn cfg(&self) -> MutexGuard<'_, Cfg> { self.cfg.lock().unwrap_or_else(|e| e.into_inner()) }
    pub fn live(&self) -> MutexGuard<'_, Live> { self.live.lock().unwrap_or_else(|e| e.into_inner()) }
    pub fn sess(&self) -> Option<Arc<Sess>> { self.sess.lock().unwrap_or_else(|e| e.into_inner()).clone() }
    pub fn input(&self, m: In) { if let Some(i) = self.input.get() { i.send(m); } }
    pub fn fp(&self) -> &str { self.fp.get().map_or("", |s| s) }

    /// Changes the settings and saves them.
    pub fn edit<R>(&self, f: impl FnOnce(&mut Cfg) -> R) -> R {
        let mut c = self.cfg();
        let r = f(&mut c);
        let saved = serde_json::to_vec(&*c).ok().and_then(|j| win::seal(&j, true)).map(|s| {
            let tmp = self.dir.join("config.new");
            std::fs::write(&tmp, s).and_then(|_| own_only(&tmp)).and_then(|_| std::fs::rename(&tmp, self.dir.join("config.bin")))
        });
        if !matches!(saved, Some(Ok(()))) { log!("settings not saved: {saved:?}"); }
        r
    }

    pub fn apply_input(&self) {
        let (side, mouse, clip) = { let c = self.cfg(); (c.side, c.mouse, c.clip) };
        self.input(In::Config { side, mouse, clip });
    }

    pub fn xfer(&self, n: u64, f: impl FnOnce(&mut Xfer)) {
        if let Some(x) = self.live().xfers.iter_mut().find(|x| x.n == n) { f(x); }
    }

    pub fn new_xfer(&self, batch: &str, out: bool, name: String, files: u64, bytes: u64) -> u64 {
        static N: AtomicU64 = AtomicU64::new(1);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let mut l = self.live();
        l.xfers.insert(0, Xfer { n, batch: batch.into(), out, name, files, bytes, done: 0, state: "going", error: String::new(), path: None });
        while l.xfers.len() > 8 {
            let Some(i) = l.xfers.iter().rposition(|x| x.state != "going") else { break };
            l.xfers.remove(i);
        }
        n
    }
}

pub fn read_cfg() -> Option<Cfg> {
    let raw = std::fs::read(data_dir().join("config.bin")).ok()?;
    serde_json::from_slice(&win::seal(&raw, false)?).ok()
}

pub fn env(name: &str) -> Option<String> { std::env::var(format!("TDLITE_{name}")).ok().filter(|v| !v.is_empty()) }

/// This computer's name, as the other one will show it.
pub fn this_computer() -> String {
    if let Ok(n) = std::env::var("COMPUTERNAME") { return n; } // Windows, and the tests on both
    #[cfg(not(windows))]
    if let Ok(o) = std::process::Command::new("/usr/sbin/scutil").arg("--get").arg("ComputerName").output() {
        let n = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !n.is_empty() { return n; }
    }
    "Mac".into()
}

pub fn data_dir() -> PathBuf {
    if let Some(d) = env("DIR") { return d.into(); }
    #[cfg(windows)]
    { PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("TwinDeskLite") }
    // Mac: no Keychain (it asks again after every unsigned update); the file is the person's own.
    #[cfg(not(windows))]
    { PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join("Library/Application Support/TwinDeskLite") }
}

/// Only this person may read it: the keys and the pairing token are in there.
pub fn own_only(p: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    { std::fs::set_permissions(p, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(if p.is_dir() { 0o700 } else { 0o600 })) }
    #[cfg(not(unix))]
    { let _ = p; Ok(()) }
}

pub fn write_log(s: &str) {
    use std::io::Write;
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.lock();
    let p = data_dir().join("lite.log");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 512 * 1024) { let _ = std::fs::rename(&p, data_dir().join("lite.old.log")); }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} {s}", now_ms() / 1000);
    }
    if cfg!(debug_assertions) { eprintln!("{s}"); }
}

pub fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }

pub fn to_hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}
pub fn hex(n: usize) -> String {
    let mut b = vec![0; n];
    getrandom::fill(&mut b).expect("random numbers");
    to_hex(&b)
}
pub fn sha(b: &[u8]) -> String { to_hex(&Sha256::digest(b)) }
