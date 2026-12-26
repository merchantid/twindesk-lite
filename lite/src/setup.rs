// TwinDesk Lite. GPL-3.0.
//! Installing for this Windows user, without an installer program: the setup file is this same exe.
//! On a Mac the app bundle is the install (build-mac.sh), so only autostart and stopping are here.
use crate::app::{data_dir, env, read_cfg};
use std::io::{Read, Write};
use std::time::Duration;
#[cfg(windows)]
use crate::win;
#[cfg(windows)]
use std::path::PathBuf;

#[cfg(windows)]
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const GONE: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\TwinDeskLite";
#[cfg(windows)]
const EXE: &str = "TwinDeskLite.exe";
#[cfg(windows)]
const RULE: &str = "TwinDesk Lite";

#[cfg(windows)]
fn home() -> PathBuf { PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("Programs").join("TwinDeskLite") }
#[cfg(windows)]
fn link() -> PathBuf { PathBuf::from(std::env::var("APPDATA").unwrap_or_default()).join(r"Microsoft\Windows\Start Menu\Programs\TwinDesk Lite.lnk") }

/// Named …Setup.exe: a double click installs.
#[cfg(windows)]
pub fn is_setup() -> bool {
    std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase())).is_some_and(|s| s.split([' ', '(']).next().unwrap_or("").ends_with("setup"))
}

#[cfg(windows)]
pub fn autostart() -> bool { win::reg_get(RUN, "TwinDeskLite").is_some() }
#[cfg(windows)]
pub fn set_autostart(on: bool) -> bool {
    if env("QUIET").is_some() { return true; }
    let Ok(exe) = std::env::current_exe() else { return false };
    if on { win::reg_set(RUN, "TwinDeskLite", &format!("\"{}\" run --hidden", exe.display())) } else { win::reg_drop(RUN, "TwinDeskLite") }
}

/// Only for the installed copy, whose entry it is.
#[cfg(windows)]
pub fn say_version(exe: &std::path::Path) {
    if exe == home().join(EXE) && win::reg_get(GONE, "DisplayVersion").is_some_and(|v| v != env!("CARGO_PKG_VERSION")) {
        win::reg_set(GONE, "DisplayVersion", env!("CARGO_PKG_VERSION"));
    }
}

/// One request to the Lite that is running. None: none is.
pub fn tell(body: &str) -> Option<()> {
    let port: u16 = std::fs::read_to_string(data_dir().join("ui.port")).ok()?.trim().parse().ok()?;
    let mut s = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    write!(s, "POST /api/do HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Key: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", read_cfg()?.ui_key, body.len()).ok()?;
    let mut r = String::new();
    let _ = s.read_to_string(&mut r);
    r.starts_with("HTTP/1.1 200").then_some(())
}

pub fn stop() {
    if tell(r#"{"do":"quit"}"#).is_some() { std::thread::sleep(Duration::from_millis(900)); }
}

#[cfg(windows)]
pub fn install(quiet: bool) -> Result<(), String> {
    if !quiet && !win::message("Pasang TwinDesk Lite di komputer ini?\n\nSetelah ini Windows meminta izin satu kali, supaya komputer lain di jaringan Anda bisa tersambung.", true) { return Ok(()); }
    stop();
    let (dir, me) = (home(), std::env::current_exe().map_err(|e| e.to_string())?);
    let exe = dir.join(EXE);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut r = Ok(0);
    for _ in 0..10 { // the old one may still be closing
        r = std::fs::copy(&me, &exe);
        if r.is_ok() { break; }
        std::thread::sleep(Duration::from_millis(300));
    }
    r.map_err(|e| format!("Tidak bisa menulis {}: {e}", exe.display()))?;
    let shown = exe.display().to_string();
    let _ = win::quiet("powershell").args(["-NoProfile", "-NonInteractive", "-Command", "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:TDL_LINK);$s.TargetPath=$env:TDL_EXE;$s.Save()"]).env("TDL_LINK", link()).env("TDL_EXE", &exe).status();
    for (k, v) in [("DisplayName", "TwinDesk Lite"), ("DisplayVersion", env!("CARGO_PKG_VERSION")), ("DisplayIcon", &shown), ("InstallLocation", &dir.display().to_string()), ("UninstallString", &format!("\"{shown}\" uninstall"))] { win::reg_set(GONE, k, v); }
    if !quiet {
        // Any network kind, as Windows calls many home networks "public", but only from the same network.
        win::shell("runas", "netsh", &format!("advfirewall firewall add rule name=\"{RULE}\" dir=in action=allow program=\"{shown}\" remoteip=localsubnet profile=any"), false);
        std::process::Command::new(&exe).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn uninstall(quiet: bool) {
    if !quiet && !win::message("Hapus TwinDesk Lite dari komputer ini?", true) { return; }
    stop();
    set_autostart(false);
    let _ = std::fs::remove_file(link());
    win::reg_drop_key(GONE);
    if !quiet { win::shell("runas", "netsh", &format!("advfirewall firewall delete rule name=\"{RULE}\""), false); }
    for f in ["config.bin", "config.new", "ui.port", "lite.log", "lite.old.log"] { let _ = std::fs::remove_file(data_dir().join(f)); }
    let _ = std::fs::remove_dir_all(data_dir().join("update")); // a downloaded update that was never installed
    let _ = std::fs::remove_dir(data_dir());
    for f in ["old", "staged"] { let _ = std::fs::remove_file(home().join(EXE).with_extension(f)); }
    if !quiet { win::message("TwinDesk Lite sudah dihapus.", false); }
    // Windows can't delete a running program: a moment after we're gone. Only our file, and its folder if empty.
    let _ = win::raw_cmd(&format!("/c ping -n 3 127.0.0.1 >nul & del /q \"{}\" & rmdir \"{}\"", home().join(EXE).display(), home().display()));
}

// ---- Mac ----

/// The app bundle is the install here; nothing is named "Setup".
#[cfg(not(windows))]
pub fn is_setup() -> bool { false }

#[cfg(not(windows))]
const AGENT: &str = "org.twindesk.lite";

#[cfg(not(windows))]
fn plist() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/LaunchAgents").join(format!("{AGENT}.plist"))
}

#[cfg(not(windows))]
pub fn autostart() -> bool { plist().exists() }

/// A LaunchAgent for this person only, off by default. launchctl so it also takes effect now.
#[cfg(not(windows))]
pub fn set_autostart(on: bool) -> bool {
    if env("QUIET").is_some() { return true; }
    let (p, target) = (plist(), format!("gui/{}", unsafe { libc::getuid() }));
    if !on {
        let _ = std::process::Command::new("/bin/launchctl").args(["bootout", &format!("{target}/{AGENT}")]).status();
        return !p.exists() || std::fs::remove_file(&p).is_ok();
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n  <key>Label</key><string>{AGENT}</string>\n  <key>ProgramArguments</key><array><string>{}</string><string>run</string><string>--hidden</string></array>\n  <key>RunAtLoad</key><true/>\n  <key>ProcessType</key><string>Interactive</string>\n</dict></plist>\n",
        exe.display());
    if std::fs::create_dir_all(p.parent().unwrap_or(&p)).is_err() || std::fs::write(&p, xml).is_err() { return false; }
    let _ = std::process::Command::new("/bin/launchctl").args(["bootout", &format!("{target}/{AGENT}")]).status();
    let _ = std::process::Command::new("/bin/launchctl").args(["bootstrap", &target, &p.display().to_string()]).status();
    true
}

/// Not an installer on a Mac: the person drags the app to Applications.
#[cfg(not(windows))]
pub fn install(_quiet: bool) -> Result<(), String> {
    Err("TwinDesk Lite di Mac dipasang dengan memindahkan aplikasinya ke folder Applications.".into())
}

#[cfg(not(windows))]
pub fn uninstall(quiet: bool) {
    stop();
    set_autostart(false);
    for f in ["config.bin", "config.new", "ui.port", "lite.log", "lite.old.log"] { let _ = std::fs::remove_file(data_dir().join(f)); }
    let _ = std::fs::remove_dir(data_dir());
    if !quiet { crate::win::message("TwinDesk Lite sudah dihapus. Aplikasinya sendiri boleh dibuang ke Tong Sampah.", false); }
}
