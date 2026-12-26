// TwinDesk Lite. GPL-3.0. Files in the session's own messages (file.offer … file.done), as every TwinDesk takes them.
use crate::app::*;
use crate::net::Sess;
use crate::win;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const CHUNK: usize = 64 * 1024;
const MAX_SIZE: u64 = 1 << 53;

// ---- receiving ----

struct Batch { n: u64, count: u64, offered: u64, done: u64, ok: u64, bytes: u64, tops: HashMap<String, PathBuf>, paths: HashSet<String>, first: Option<PathBuf>, error: String }
struct InFile { batch: String, size: u64, got: u64, seq: u64, hash: Sha256, out: File, tmp: PathBuf, to: PathBuf }

pub struct Recv { app: Arc<App>, s: Arc<Sess>, dir: PathBuf, batches: HashMap<String, Batch>, files: HashMap<String, InFile> }

impl Recv {
    pub fn new(app: Arc<App>, s: Arc<Sess>) -> Recv { Recv { app, s, dir: win::downloads(), batches: HashMap::new(), files: HashMap::new() } }

    pub fn offer(&mut self, m: &Value) {
        let id = m["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() || id.len() > 128 || self.files.contains_key(&id) || m["drop"] == "drag" { return; }
        match self.take(&id, m) {
            Ok(()) => self.s.send(json!({"t": "file.accept", "id": id})),
            Err(why) => {
                self.s.send(json!({"t": "file.refuse", "id": id, "why": why}));
                if why == "failed" || why == "no_space" { let b = m["batch"].as_str().unwrap_or("").to_string(); self.step(&b, false, "Tidak bisa disimpan di sini"); }
            }
        }
    }

    fn take(&mut self, id: &str, m: &Value) -> Result<(), &'static str> {
        if m["drop"] != "send" || !self.app.cfg().files { return Err("not_allowed"); }
        let batch = m["batch"].as_str().filter(|b| !b.is_empty() && b.len() <= 128).ok_or("bad_message")?;
        let count = m["count"].as_u64().filter(|c| (1..=10000).contains(c)).ok_or("bad_message")?;
        let size = m["size"].as_u64().filter(|s| *s < MAX_SIZE).ok_or("too_big")?;
        let rel = safe_rel(m["rel"].as_str().or(m["name"].as_str()).unwrap_or("")).ok_or("bad_message")?;
        if !self.batches.contains_key(batch) {
            let bytes = m["bytes"].as_u64().unwrap_or(size);
            let n = self.app.new_xfer(batch, false, rel[0].clone(), count, bytes);
            self.batches.insert(batch.into(), Batch { n, count, offered: 0, done: 0, ok: 0, bytes: 0, tops: HashMap::new(), paths: HashSet::new(), first: None, error: String::new() });
        }
        let b = self.batches.get_mut(batch).unwrap();
        if b.count != count || b.offered >= count { return Err("bad_message"); }
        b.offered += 1;
        // "Foto 2" when Foto is already there; the rest of the folder follows it.
        let top = b.tops.entry(rel[0].clone()).or_insert_with(|| unique(&self.dir, &rel[0], &b.paths)).clone();
        let mut to = top.clone();
        for r in &rel[1..] { to.push(r); }
        if b.paths.contains(&key(&to)) || to.exists() { to = unique(to.parent().unwrap(), &rel[rel.len() - 1], &b.paths); }
        b.paths.insert(key(&to));
        b.first.get_or_insert(top);
        let tmp = PathBuf::from(format!("{}.{}.part", to.display(), hex(6)));
        let out = fs::create_dir_all(to.parent().unwrap()).and_then(|_| OpenOptions::new().write(true).create_new(true).open(&tmp)).map_err(|e| { log(&e.to_string()); "failed" })?;
        self.files.insert(id.into(), InFile { batch: batch.into(), size, got: 0, seq: 0, hash: Sha256::new(), out, tmp, to });
        Ok(())
    }

    pub fn chunk(&mut self, m: &Value) {
        let Some(id) = m["id"].as_str() else { return };
        let Some(f) = self.files.get_mut(id) else { return };
        if m["seq"].as_u64() != Some(f.seq) { return; }
        let Some(b) = m["data"].as_str().and_then(|d| B64.decode(d).ok()) else { return self.lose(id, "data rusak") };
        if b.len() as u64 > f.size - f.got { return self.lose(id, "size mismatch"); }
        f.seq += 1;
        f.got += b.len() as u64;
        f.hash.update(&b);
        if let Err(e) = f.out.write_all(&b) { return self.lose(id, &e.to_string()); }
        if let Some(bt) = self.batches.get_mut(&f.batch) {
            bt.bytes += b.len() as u64;
            let (n, done) = (bt.n, bt.bytes);
            self.app.xfer(n, |x| x.done = done);
        }
    }

    pub fn end(&mut self, m: &Value) {
        let Some(id) = m["id"].as_str() else { return };
        let Some(f) = self.files.get(id) else { return };
        if f.got != f.size { return self.lose(id, "size mismatch"); }
        if m["sha256"].as_str() != Some(&to_hex(&f.hash.clone().finalize())) { return self.lose(id, "checksum mismatch"); }
        let f = self.files.remove(id).unwrap();
        drop(f.out);
        match place(&f.tmp, &f.to) {
            Ok(()) => {
                self.s.send(json!({"t": "file.done", "id": id, "ok": true, "path": f.to.to_string_lossy()}));
                self.step(&f.batch, true, "");
            }
            Err(e) => {
                let _ = fs::remove_file(&f.tmp);
                self.s.send(json!({"t": "file.done", "id": id, "ok": false, "error": e.to_string()}));
                self.step(&f.batch, false, &e.to_string());
            }
        }
    }

    /// One file didn't make it here.
    fn lose(&mut self, id: &str, why: &str) {
        let Some(f) = self.files.remove(id) else { return };
        drop(f.out);
        let _ = fs::remove_file(&f.tmp);
        self.s.send(json!({"t": "file.done", "id": id, "ok": false, "error": why}));
        self.step(&f.batch, false, why);
    }

    /// The sender stopped: a file, or the whole batch.
    pub fn cancel(&mut self, m: &Value) {
        let of = m["id"].as_str().and_then(|id| self.files.get(id)).map(|f| f.batch.clone()).or(m["batch"].as_str().map(String::from));
        if let Some(b) = of { self.abandon(&b, "Dibatalkan pengirim"); }
    }

    fn abandon(&mut self, batch: &str, why: &str) {
        let ids: Vec<String> = self.files.iter().filter(|(_, f)| f.batch == batch).map(|(i, _)| i.clone()).collect();
        for f in ids.iter().filter_map(|i| self.files.remove(i)) { drop(f.out); let _ = fs::remove_file(&f.tmp); }
        if let Some(b) = self.batches.remove(batch) {
            self.app.xfer(b.n, |x| { x.state = "failed"; x.error = why.into(); if b.ok > 0 { x.path = b.first; } });
        }
    }

    fn step(&mut self, batch: &str, ok: bool, why: &str) {
        let Some(b) = self.batches.get_mut(batch) else { return };
        b.done += 1;
        b.ok += ok as u64;
        if !ok { b.error = why.into(); }
        if b.done < b.count { return; }
        let b = self.batches.remove(batch).unwrap();
        let all = b.ok == b.count;
        self.s.send(json!({"t": "files.done", "batch": batch, "ok": all, "where": self.dir.to_string_lossy(), "files": b.ok}));
        self.app.xfer(b.n, |x| {
            x.state = if all { "done" } else { "failed" };
            x.error = if all { String::new() } else { format!("{} dari {} gagal: {}", b.count - b.ok, b.count, b.error) };
            if b.ok > 0 { x.path = b.first.clone(); }
        });
        if b.ok > 0 { if let Some(p) = b.first { win::reveal(&p); } }
    }
}

impl Drop for Recv {
    fn drop(&mut self) { for b in self.batches.keys().cloned().collect::<Vec<_>>() { self.abandon(&b, "Sambungan terputus"); } }
}

fn log(s: &str) { crate::log!("files: {s}"); }
fn key(p: &Path) -> String { p.to_string_lossy().to_lowercase() }

/// Moves it into place, never over something that's there.
fn place(tmp: &Path, to: &Path) -> std::io::Result<()> {
    if fs::hard_link(tmp, to).is_err() {
        if to.exists() { return Err(std::io::ErrorKind::AlreadyExists.into()); }
        let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
        if let Err(e) = std::io::copy(&mut File::open(tmp)?, &mut out) { drop(out); let _ = fs::remove_file(to); return Err(e); }
    }
    let _ = fs::remove_file(tmp);
    Ok(())
}

fn unique(dir: &Path, name: &str, not: &HashSet<String>) -> PathBuf {
    let free = |p: &PathBuf| !p.exists() && !not.contains(&key(p));
    let first = dir.join(name);
    if free(&first) { return first; }
    let (stem, ext) = match name.rfind('.') { Some(i) if i > 0 => name.split_at(i), _ => (name, "") };
    (2..).map(|n| dir.join(format!("{stem} {n}{ext}"))).find(free).unwrap()
}

/// The parts of a path from the other computer, made safe: no way out of Downloads, no names Windows can't have.
pub fn safe_rel(rel: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = rel.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 32 || parts.iter().any(|p| *p == "." || *p == "..") { return None; }
    Some(parts.into_iter().map(|p| {
        let mut n: String = p.chars().map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c }).take(180).collect();
        n.truncate(n.trim_end_matches(['.', ' ']).len());
        let base = n.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
        let numbered = base.len() == 4 && (base.starts_with("com") || base.starts_with("lpt")) && base.as_bytes()[3].is_ascii_digit();
        if n.is_empty() || numbered || matches!(base.as_str(), "con" | "prn" | "aux" | "nul") { n.insert(0, '_'); }
        n
    }).collect())
}

// ---- sending: straight from the browser's upload to the other computer, nothing kept here ----

pub struct Out { pub batch: String, pub rel: String, pub index: u64, pub count: u64, pub size: u64, pub total: u64 }

/// One file of a batch. Err: words for the person, and the batch is over.
pub async fn send(app: &App, n: u64, o: Out, body: axum::body::Body) -> Result<(), String> {
    let s = app.sess().ok_or("Tidak tersambung")?;
    let id = hex(8);
    let (tx, mut rx) = mpsc::unbounded_channel();
    s.waiters.lock().unwrap().insert(id.clone(), tx);
    let mut guard = Cancel { s: s.clone(), id: id.clone(), batch: o.batch.clone(), armed: true };
    let name = o.rel.rsplit('/').next().unwrap_or("file");
    s.send(json!({"t": "file.offer", "id": id, "name": name, "size": o.size, "index": o.index, "count": o.count, "drop": "send", "batch": o.batch, "rel": o.rel, "bytes": o.total}));
    let a = answer(&mut rx, 15).await?;
    if a["t"] != "file.accept" {
        guard.armed = false;
        return Err(match a["why"].as_str() { Some("not_allowed") => "Komputer lain belum mengizinkan menerima file", Some("no_space") => "Komputer lain kehabisan ruang", Some("too_big") => "File terlalu besar", _ => "Dibatalkan di komputer lain" }.into());
    }
    let (mut hash, mut seq, mut sent, mut buf) = (Sha256::new(), 0u64, 0u64, Vec::with_capacity(CHUNK));
    let mut body = body.into_data_stream();
    loop {
        let part = body.next().await;
        let last = part.is_none();
        let part = match part { Some(p) => p.map_err(|_| "Pengiriman terhenti")?, None => Default::default() };
        let mut part = &part[..];
        while !part.is_empty() || (last && !buf.is_empty()) {
            let k = part.len().min(CHUNK - buf.len());
            buf.extend_from_slice(&part[..k]);
            part = &part[k..];
            if buf.len() < CHUNK && !last { break; }
            if let Ok(m) = rx.try_recv() { return Err(m["error"].as_str().unwrap_or("Dibatalkan di komputer lain").into()); }
            if app.live().xfers.iter().any(|x| x.n == n && x.state != "going") { return Err("Dibatalkan".into()); }
            sent += buf.len() as u64;
            hash.update(&buf);
            if !s.send_bulk(json!({"t": "file.chunk", "id": id, "seq": seq, "data": B64.encode(&buf)})).await { return Err("Sambungan terputus".into()); }
            seq += 1;
            let len = buf.len() as u64;
            app.xfer(n, |x| x.done += len);
            buf.clear();
        }
        if last { break; }
    }
    if sent != o.size { return Err("File berubah saat dikirim".into()); }
    s.send_bulk(json!({"t": "file.end", "id": id, "sha256": to_hex(&hash.finalize())})).await; // behind its chunks
    let d = answer(&mut rx, 120).await?;
    guard.armed = false;
    if d["t"] != "file.done" || d["ok"] != true { return Err(d["error"].as_str().unwrap_or("Tidak bisa disimpan di komputer lain").into()); }
    Ok(())
}

async fn answer(rx: &mut mpsc::UnboundedReceiver<Value>, secs: u64) -> Result<Value, String> {
    match tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await { Ok(Some(m)) => Ok(m), Ok(None) => Err("Sambungan terputus".into()), Err(_) => Err("Komputer lain tidak menjawab".into()) }
}

/// Also when the browser window is closed halfway: the other side hears that nothing more comes.
struct Cancel { s: Arc<Sess>, id: String, batch: String, armed: bool }
impl Drop for Cancel {
    fn drop(&mut self) {
        self.s.waiters.lock().unwrap().remove(&self.id);
        if self.armed { self.s.send(json!({"t": "file.cancel", "id": self.id, "batch": self.batch, "end": true})); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_outside_stay_inside() {
        let ok = |s: &str| safe_rel(s).unwrap().join("/");
        for bad in ["", "/", "..", "a/../b", "..\\x", "a\\..\\..\\b", "./a"] { assert_eq!(safe_rel(bad), None, "{bad}"); }
        assert_eq!(ok("/etc/passwd"), "etc/passwd");
        assert_eq!(ok("C:\\Windows\\x.dll"), "C_/Windows/x.dll");
        assert_eq!(ok("a.txt:stream"), "a.txt_stream");
        assert_eq!(ok("nul"), "_nul");
        assert_eq!(ok("COM1.txt"), "_COM1.txt");
        assert_eq!(ok("con .txt"), "_con .txt");
        assert_eq!(ok("foto/liburan. "), "foto/liburan");
        assert_eq!(ok("... "), "_");
        assert_eq!(ok("データ/é.txt"), "データ/é.txt");
    }

    #[test]
    fn never_over_something_that_is_there() {
        let d = std::env::temp_dir().join(format!("tdlite-{}", hex(6)));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.txt"), "old").unwrap();
        assert_eq!(unique(&d, "a.txt", &HashSet::new()), d.join("a 2.txt"));
        assert_eq!(unique(&d, "a.txt", &HashSet::from([key(&d.join("a 2.txt"))])), d.join("a 3.txt"));
        fs::write(d.join("t"), "new").unwrap();
        assert!(place(&d.join("t"), &d.join("a.txt")).is_err());
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "old");
        place(&d.join("t"), &d.join("b.txt")).unwrap();
        assert!(!d.join("t").exists() && d.join("b.txt").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
