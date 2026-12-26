// TwinDesk Lite. GPL-3.0, see LICENSE.
//! One program: mouse, keyboard, clipboard and files between two computers, settings in the browser.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod app;
mod files;
mod flash;
#[cfg(windows)]
mod keys;
mod kvm;
mod net;
mod setup;
mod update;
mod web;
// One name, `win`, for whichever system this is: the modules above call `win::` either way.
#[cfg(windows)]
#[path = "win.rs"]
mod win;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod win;
#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("TwinDesk Lite runs on Windows and macOS");

use std::sync::Arc;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    match args.first().map(String::as_str) {
        Some("install") => return done(setup::install(has("--quiet"))),
        None if setup::is_setup() => return done(setup::install(false)),
        Some("uninstall") => return setup::uninstall(has("--quiet")),
        Some("stop") => return setup::stop(),
        _ => {}
    }
    // Started again while it runs: its window, please.
    let Some(_one) = win::only_one(&app::sha(app::data_dir().to_string_lossy().to_lowercase().as_bytes())[..16]) else {
        if !has("--hidden") { open_page(); }
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let hidden = has("--hidden");
    // macOS keeps its main thread for the crossing animation's window, so Lite itself runs beside it.
    #[cfg(target_os = "macos")]
    {
        std::thread::spawn(move || { serve(rt, hidden); std::process::exit(0) });
        // Clicking the app again doesn't start a second Lite on a Mac: macOS tells this one instead.
        flash::main_loop(open_page);
    }
    #[cfg(windows)]
    serve(rt, hidden);
}

fn serve(rt: tokio::runtime::Runtime, hidden: bool) {
    if let Err(e) = rt.block_on(run(hidden)) {
        log!("{e}");
        win::message(&format!("TwinDesk Lite tidak bisa jalan: {e}"), false);
    }
    rt.shutdown_timeout(Duration::from_millis(300));
}

/// The settings page in the browser, from what the running Lite wrote down: both the copy that was
/// started on top of it and, on a Mac, this one when it is asked to show itself again.
fn open_page() {
    let port = std::fs::read_to_string(app::data_dir().join("ui.port")).ok().and_then(|p| p.trim().parse().ok());
    if let (Some(port), Some(c)) = (port, app::read_cfg()) { win::browse(&web::url(port, &c.ui_key)); }
}

fn done(r: Result<(), String>) {
    if let Err(e) = r { win::message(&e, false); std::process::exit(1); }
}

async fn run(hidden: bool) -> Result<(), String> {
    let a = Arc::new(app::App::load());
    let tls = net::identity(&a)?;
    let l = net::listen(&a).await.map_err(|e| e.to_string())?;
    let ui = web::listen(&a).await.map_err(|e| e.to_string())?;
    log!("TwinDesk Lite {} on port {}", env!("CARGO_PKG_VERSION"), a.port.load(std::sync::atomic::Ordering::Relaxed));
    if app::env("NO_INPUT").is_none() {
        let (side, mouse, clip) = { let c = a.cfg(); (c.side, c.mouse, c.clip) };
        let (o, q) = (a.clone(), a.clone());
        let _ = a.input.set(win::start(side, mouse, clip, move || win::Hooks {
            out: Box::new(move |m| match m {
                win::Out::Send(v) => if let Some(s) = o.sess() { s.send(v); },
                win::Out::Clip(t) => net::send_clip(&o, t),
                win::Out::Mode(m, note) => { let mut l = o.live(); l.mode = Some(m); l.kvm_note = note; }
            }),
            silent_ms: Box::new(move || q.sess().map_or(0, |s| s.silent_ms())),
        }));
    }
    tokio::spawn(net::serve(a.clone(), l, tls));
    tokio::spawn(net::keep_connected(a.clone()));
    tokio::spawn(net::discover(a.clone()));
    tokio::spawn(web::serve(a.clone(), ui));
    update::tidy();
    tokio::spawn(update::run());
    if app::env("PRINT_KEY").is_some() { println!("key {}", a.cfg().ui_key); }
    if !hidden { web::open(&a); }
    a.quit.notified().await;
    a.input(win::In::Quit);
    if let Some(s) = a.sess() { s.end("bye", ""); }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = std::fs::remove_file(a.dir.join("ui.port"));
    Ok(())
}
