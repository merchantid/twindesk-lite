// TwinDesk Lite. GPL-3.0.
//! The settings page: only for this computer (127.0.0.1), and only with the key that Lite itself gives the
//! browser in the address after '#'. The page sends it as a header, so no other website can act here.
use crate::app::*;
use crate::kvm::{Mode, Side};
use crate::{files, net, setup, update, win};
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

type A = State<Arc<App>>;

pub async fn listen(app: &App) -> std::io::Result<tokio::net::TcpListener> {
    let want = env("UI_PORT").and_then(|p| p.parse().ok()).unwrap_or(47890);
    let l = match tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, want)).await { Ok(l) => l, Err(_) => tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await? };
    let port = l.local_addr()?.port();
    app.ui_port.store(port, Ordering::Relaxed);
    std::fs::write(app.dir.join("ui.port"), port.to_string())?;
    Ok(l)
}

pub async fn serve(app: Arc<App>, l: tokio::net::TcpListener) {
    let api = Router::new().route("/state", get(state)).route("/do", post(act)).route("/send", post(send)).layer(from_fn_with_state(app.clone(), key));
    let r = Router::new().route("/", get(page)).nest("/api", api).layer(from_fn_with_state(app.clone(), host)).with_state(app);
    if let Err(e) = axum::serve(l, r).await { crate::log!("page: {e}"); }
}

/// Opens the settings page in its own window.
pub fn open(app: &App) { win::browse(&url(app.ui_port.load(Ordering::Relaxed), &app.cfg().ui_key)); }
pub fn url(port: u16, key: &str) -> String { format!("http://127.0.0.1:{port}/#{key}") }

async fn host(State(app): A, r: Request, next: Next) -> Response {
    let ok = r.headers().get(header::HOST).and_then(|h| h.to_str().ok()) == Some(&format!("127.0.0.1:{}", app.ui_port.load(Ordering::Relaxed)));
    if ok { next.run(r).await } else { StatusCode::FORBIDDEN.into_response() }
}

async fn key(State(app): A, r: Request, next: Next) -> Response {
    let given = r.headers().get("x-key").map(|k| sha(k.as_bytes()));
    if given == Some(sha(app.cfg().ui_key.as_bytes())) { next.run(r).await } else { StatusCode::UNAUTHORIZED.into_response() }
}

/// The page is its own file, read when the browser asks for it: HTML changes far more often than the
/// Rust does, so editing it and reloading is enough, no rebuild. `TDLITE_UI` points at a folder;
/// otherwise the one this build carries (`Resources/ui` in the Mac app, `ui` beside the exe). The copy
/// inside the binary is the last resort, so a lone exe still has a settings page.
fn ui_page() -> Option<String> {
    let mut dirs: Vec<std::path::PathBuf> = env("UI").map(Into::into).into_iter().collect();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("../Resources/ui"));
            dirs.push(d.join("ui"));
        }
    }
    if cfg!(debug_assertions) { dirs.push("ui".into()); } // cargo run, from the crate's own folder
    dirs.iter().find_map(|d| std::fs::read_to_string(d.join("index.html")).ok())
}

async fn page() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store"), (header::X_FRAME_OPTIONS, "DENY"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
      (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")],
     Html(ui_page().unwrap_or_else(|| include_str!("../ui/index.html").to_string())))
}

async fn state(State(app): A) -> Json<Value> {
    let perms = win::permissions(); // Mac: Accessibility and Input Monitoring, both true elsewhere
    let sess = app.sess().is_some();
    let c = app.cfg().clone();
    let mut l = app.live();
    l.page_seen = Some(Instant::now());
    let link = match &c.peer { _ if sess => "connected", None => "none", _ if l.stopped => "stopped", Some(p) if p.guest => "connecting", _ => "waiting" };
    let mut near: Vec<Value> = l.found.iter().map(|(id, f)| json!({"id": id, "name": f.name, "os": f.os, "address": f.address.to_string()})).collect();
    near.sort_by_key(|d| d["name"].as_str().unwrap_or("").to_lowercase());
    Json(json!({
        "name": c.name, "version": env!("CARGO_PKG_VERSION"), "update": update::ready(), "link": link, "note": l.note, "rtt": l.rtt,
        "peer": c.peer.as_ref().map(|p| json!({"id": p.id, "name": p.name, "os": p.os, "near": l.found.contains_key(&p.id)})),
        "pair": l.pair.as_ref().map(|p| json!({"host": p.host, "phase": p.phase, "name": p.name, "code": p.code, "error": p.error})),
        "near": near, "side": c.side, "mouse": c.mouse, "clip": c.clip, "files": c.files, "autostart": setup::autostart(),
        "os": net::OS, "perms": {"ax": perms.0, "input": perms.1},
        "mode": match l.mode { Some(Mode::Driving) => "driving", Some(Mode::Driven) => "driven", _ => "home" }, "kvmNote": l.kvm_note,
        "xfers": l.xfers.iter().map(|x| { let mut v = json!(x); v["open"] = json!(x.path.is_some()); v }).collect::<Vec<_>>(),
    }))
}

fn no(why: &str) -> Response { (StatusCode::BAD_REQUEST, Json(json!({"error": why}))).into_response() }
fn yes() -> Response { Json(json!({"ok": true})).into_response() }

async fn act(State(app): A, Json(m): Json<Value>) -> Response {
    match m["do"].as_str().unwrap_or("") {
        "pair" => {
            let found = m["id"].as_str().and_then(|id| app.live().found.get(id).cloned());
            let (at, name) = match found {
                Some(f) => (SocketAddr::new(f.address, f.port), f.name),
                None => {
                    let a = m["address"].as_str().unwrap_or("").trim().to_string();
                    let at = a.parse::<SocketAddr>().ok().or_else(|| a.parse::<IpAddr>().ok().map(|ip| {
                        let port = app.live().found.values().find(|f| f.address == ip).map_or(net::PORT, |f| f.port);
                        SocketAddr::new(ip, port)
                    }));
                    match at { Some(at) => (at, a), None => return no("Tulis alamat IP, misalnya 192.168.1.20") }
                }
            };
            if !net::pair_with(app.clone(), at, name) { return no("Masih ada penyambungan lain"); }
        }
        "answer" => {
            let mut l = app.live();
            match l.pair.as_ref().and_then(|p| p.answer.clone()) { Some(tx) => { let _ = tx.send(m["ok"] == true); } None => l.pair = None }
        }
        "connect" => {
            { let mut l = app.live(); l.stopped = false; l.takeover = true; l.note.clear(); }
            app.poke.notify_one();
            let host = app.cfg().peer.clone().filter(|p| !p.guest);
            if let Some(p) = host { if !net::invite(&app, &p.id).await { return no("Komputer lain belum terlihat di jaringan ini"); } }
        }
        "disconnect" => {
            app.live().stopped = true;
            let guest = app.cfg().peer.as_ref().is_some_and(|p| p.guest);
            if let Some(s) = app.sess() { s.end(if guest { "bye" } else { "released" }, "Disconnected on the other computer"); }
        }
        "forget" => {
            app.edit(|c| c.peer = None);
            { let mut l = app.live(); l.stopped = false; l.note.clear(); }
            if let Some(s) = app.sess() { s.end("bad_token", "This computer forgot the pairing"); }
            app.poke.notify_one();
        }
        "set" => return set(&app, &m),
        "cancel" => {
            let n = m["n"].as_u64().unwrap_or(0);
            app.xfer(n, |x| if x.out && x.state == "going" { x.state = "failed"; x.error = "Dibatalkan".into(); });
        }
        "begin" => {
            let (files, bytes) = (m["files"].as_u64().unwrap_or(0), m["bytes"].as_u64().unwrap_or(0));
            if app.sess().is_none() { return no("Tidak tersambung"); }
            if !(1..=10000).contains(&files) { return no("Paling banyak 10.000 file sekali kirim"); }
            let batch = hex(16);
            let n = app.new_xfer(&batch, true, m["name"].as_str().unwrap_or("File").chars().take(120).collect(), files, bytes);
            return Json(json!({"n": n})).into_response();
        }
        "reveal" => {
            let p = app.live().xfers.iter().find(|x| Some(x.n) == m["n"].as_u64()).and_then(|x| x.path.clone());
            match p.filter(|p| p.exists()) { Some(p) => win::reveal(&p), None => return no("File sudah dipindah atau dihapus") }
        }
        "privacy" => win::open_privacy(m["which"].as_str().unwrap_or("")),
        "check" => return match tokio::task::spawn_blocking(update::check).await {
            Ok(Ok(())) => Json(json!({"ok": true, "update": update::ready()})).into_response(),
            Ok(Err(e)) => no(&e),
            Err(e) => no(&format!("Pemeriksaan berhenti: {e}")),
        },
        "restart" => return match update::restart() { Ok(()) => { app.quit.notify_one(); yes() } Err(e) => no(&e) },
        "update" => return match update::install() { Ok(()) => { app.quit.notify_one(); yes() } Err(e) => no(&e) },
        "quit" => app.quit.notify_one(),
        _ => return no("?"),
    }
    yes()
}

fn set(app: &App, m: &Value) -> Response {
    let sess = app.sess();
    let say = |v: Value| if let Some(s) = &sess { s.send(v); };
    if let Some(side) = m["side"].as_str().and_then(Side::parse) {
        app.edit(|c| c.side = Some(side));
        say(json!({"t": "kvm.layout", "pcSide": side.name(), "along": null}));
    }
    if let Some(on) = m["mouse"].as_bool() { app.edit(|c| c.mouse = on); say(json!({"t": "kvm.link", "on": on})); }
    if let Some(on) = m["clip"].as_bool() { app.edit(|c| c.clip = on); say(json!({"t": "clip.policy", "accept": on, "images": false, "queue": false})); }
    if let Some(on) = m["files"].as_bool() { app.edit(|c| c.files = on); }
    if let Some(on) = m["autostart"].as_bool() { if !setup::set_autostart(on) { return no("Pengaturan ini ditolak"); } }
    if let Some(n) = m["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) { app.edit(|c| c.name = n.chars().filter(|c| !c.is_control()).take(64).collect()); }
    app.apply_input();
    yes()
}

#[derive(Deserialize)]
struct SendQ { n: u64, i: u64, size: u64, rel: String }

async fn send(State(app): A, Query(q): Query<SendQ>, body: Body) -> Response {
    let Some(x) = app.live().xfers.iter().find(|x| x.n == q.n && x.out && x.state == "going").cloned() else { return no("Dibatalkan") };
    let o = files::Out { batch: x.batch, rel: q.rel.trim_start_matches('/').into(), index: q.i, count: x.files, size: q.size, total: x.bytes };
    // The page going away drops this future: Cancel in files.rs tells the other computer, and this the list.
    struct Gone(Arc<App>, u64, bool);
    impl Drop for Gone { fn drop(&mut self) { if self.2 { self.0.xfer(self.1, |x| if x.state == "going" { x.state = "failed"; x.error = "Jendela ditutup saat mengirim".into(); }); } } }
    let mut gone = Gone(app.clone(), q.n, true);
    let r = files::send(&app, q.n, o, body).await;
    gone.2 = false;
    match r {
        Ok(()) => { if q.i + 1 == x.files { app.xfer(q.n, |x| { x.state = "done"; x.done = x.bytes; }); } yes() }
        Err(e) => { app.xfer(q.n, |x| if x.state == "going" { x.state = "failed"; x.error = e.clone(); }); no(&e) }
    }
}
