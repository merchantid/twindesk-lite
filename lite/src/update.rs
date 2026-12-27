// TwinDesk Lite. GPL-3.0. The shape of team-agent/server-rs/src/update.rs.
//! Updates: the newest `lite-v…` release of the repository on GitHub, the file for this system, checked
//! against the `SHA256SUMS` of that same release. Downloaded by itself, installed only on a click —
//! installing starts Lite again, which nobody wants in the middle of a crossing.
//!
//! `TDLITE_NO_UPDATE=1` leaves it alone; `TDLITE_UPDATE_REPO=owner/name` points it somewhere else.
use crate::app;
use crate::win;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const REPO: &str = "merchantid/twindesk-lite";
/// The full TwinDesk is released from the same repository with `v3…` tags; Lite takes its own prefix.
const TAG: &str = "lite-v";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const FIRST: u64 = 15;
const EVERY: u64 = 6 * 60 * 60;

#[cfg(windows)]
const CURL: &str = "curl.exe"; // Windows 10 1803 and newer carry it
#[cfg(not(windows))]
const CURL: &str = "/usr/bin/curl";

/// The version waiting in the data folder, and its file.
static READY: Mutex<Option<(String, PathBuf)>> = Mutex::new(None);

fn ready_lock() -> std::sync::MutexGuard<'static, Option<(String, PathBuf)>> {
    READY.lock().unwrap_or_else(|e| e.into_inner())
}

/// For the settings page: the version that is downloaded and ready, if any.
pub fn ready() -> Option<String> {
    ready_lock().as_ref().map(|(v, _)| v.clone())
}

/// "0.1.9" < "0.1.10" < "0.2.0"
fn newer(a: &str, b: &str) -> bool {
    let n = |v: &str| -> Vec<u64> { v.split(['.', '-']).map(|p| p.parse().unwrap_or(0)).collect() };
    n(a) > n(b)
}

/// What this system's file is called in the release. The Windows one has to end in "Setup": that is
/// how setup.rs knows a double click should install (its exe is its own installer).
fn asset_name(version: &str) -> String {
    if cfg!(windows) { format!("TwinDeskLite-{version}-Setup.exe") } else { format!("TwinDeskLite-{version}-universal.zip") }
}

/// curl, so no HTTP client has to be carried: both systems bring one, and ours is a plain GET.
fn get(url: &str, secs: &str, to: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut c = win::quiet(CURL);
    c.args(["-fsSL", "--max-time", secs, url]);
    if let Some(p) = to { c.arg("-o").arg(p); }
    let out = c.output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("{}: curl {}", url.rsplit('/').next().unwrap_or(url), out.status));
    }
    match to { Some(p) => std::fs::read(p).map_err(|e| e.to_string()), None => Ok(out.stdout) }
}

fn asset<'a>(release: &'a Value, name: &str) -> Option<&'a str> {
    release["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))?["browser_download_url"].as_str()
}

/// Asks GitHub, and downloads the new version if there is one. Ok(()) with nothing done is the usual
/// answer: no newer release, or this one is already waiting. Also the settings page's own button, so
/// nobody has to wait out the six hours after a release.
pub fn check() -> Result<(), String> {
    let repo = app::env("UPDATE_REPO").unwrap_or_else(|| REPO.into());
    let body = get(&format!("https://api.github.com/repos/{repo}/releases?per_page=20"), "30", None)?;
    let releases: Value = serde_json::from_slice(&body).map_err(|e| format!("releases: {e}"))?;
    let release = releases.as_array().ok_or("releases: not a list")?.iter().find(|r| {
        r["tag_name"].as_str().is_some_and(|t| t.starts_with(TAG)) && r["draft"] != true && r["prerelease"] != true
    });
    let Some(release) = release else { return Ok(()) }; // nothing released for Lite yet
    let version = release["tag_name"].as_str().unwrap_or("").trim_start_matches(TAG).to_string();
    if !newer(&version, VERSION) || ready().as_deref() == Some(&version) { return Ok(()); }

    let name = asset_name(&version);
    let url = asset(release, &name).ok_or(format!("{name}: not in the release"))?.to_string();
    let sums = asset(release, "SHA256SUMS").ok_or("SHA256SUMS: not in the release")?.to_string();
    let sums = String::from_utf8_lossy(&get(&sums, "30", None)?).to_string();
    let want = sums
        .lines()
        .find_map(|l| {
            let (hash, file) = l.split_once(char::is_whitespace)?;
            (file.trim().trim_start_matches('*') == name).then(|| hash.to_lowercase())
        })
        .ok_or(format!("SHA256SUMS: {name} is not listed"))?;

    let dir = app::data_dir().join("update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(&name);
    let bytes = get(&url, "600", Some(&file))?;
    if app::sha(&bytes) != want {
        let _ = std::fs::remove_file(&file);
        return Err(format!("{name}: sha256 does not match"));
    }
    crate::log!("update {version} is ready to install");
    *ready_lock() = Some((version, file));
    Ok(())
}

/// Checks a little after the start, then twice a day. Without internet this fails every time, which
/// is no reason to say anything beyond the log.
pub async fn run() {
    if app::env("NO_UPDATE").is_some() { return; }
    tokio::time::sleep(Duration::from_secs(FIRST)).await;
    loop {
        match tokio::task::spawn_blocking(check).await {
            Ok(Err(e)) => crate::log!("update: {e}"),
            Err(e) => crate::log!("update: {e}"),
            Ok(Ok(())) => {}
        }
        tokio::time::sleep(Duration::from_secs(EVERY)).await;
    }
}

/// Puts the downloaded version in place and starts it. The caller quits right after: the new one waits
/// a moment for this one's lock, so only one Lite is ever running.
pub fn install() -> Result<(), String> {
    let Some((version, file)) = ready_lock().take() else { return Err("Belum ada pembaruan yang siap".into()) };
    let started = swap(&file).inspect_err(|_| *ready_lock() = Some((version.clone(), file.clone())))?;
    let _ = std::fs::remove_file(&file);
    crate::log!("update {version} installed, starting it");
    later(&started);
    Ok(())
}

/// This program as something that can be started again: the app folder on Mac, the exe on Windows.
#[cfg(not(windows))]
fn me() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .map(|p| p.to_path_buf())
        .ok_or_else(|| "Yang jalan bukan TwinDesk Lite.app, jadi harus dijalankan ulang sendiri".into())
}

#[cfg(windows)]
fn me() -> Result<PathBuf, String> { std::env::current_exe().map_err(|e| e.to_string()) }

/// The settings page's own button: Lite stops and comes back, which is also its quickest way to look
/// for a release (it checks a few seconds after every start).
pub fn restart() -> Result<(), String> {
    later(&me()?);
    Ok(())
}

/// Starts the new copy once this one is gone: it holds the single-instance lock until it exits.
#[cfg(not(windows))]
fn later(app: &Path) {
    let line = format!("sleep 2; exec /usr/bin/open -a {:?} --args --hidden", app);
    let _ = win::quiet("/bin/sh").args(["-c", &line]).spawn();
}

#[cfg(windows)]
fn later(exe: &Path) {
    // ping stands in for sleep, which Windows has no command for.
    // raw_cmd, as cmd doesn't read the \" that Command puts for a quote: it then never started again.
    if let Err(e) = win::raw_cmd(&restart_line(exe)) { crate::log!("update: not started again: {e}"); }
}

#[cfg(windows)]
fn restart_line(exe: &Path) -> String { format!("/c ping -n 3 127.0.0.1 >nul & start \"\" \"{}\" --hidden", exe.display()) }

/// After an update: the program before it goes, and the list of apps in Windows says the new version.
#[cfg(windows)]
pub fn tidy() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = std::fs::remove_file(exe.with_extension("old"));
    crate::setup::say_version(&exe);
}
#[cfg(not(windows))]
pub fn tidy() {}

/// Mac: the whole app folder, because the settings page and the icon live in it too.
#[cfg(not(windows))]
fn swap(file: &Path) -> Result<PathBuf, String> {
    let app = &me()?;
    let staging = app.with_file_name(".twindesk-lite-update"); // beside it: renaming only works on one disk
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("Tidak bisa menulis di {}: {e}", staging.display()))?;
    let out = win::quiet("/usr/bin/ditto").args(["-xk"]).arg(file).arg(&staging).output().map_err(|e| e.to_string())?;
    if !out.status.success() { return Err("Berkas pembaruan tidak bisa dibuka".into()); }
    let new = std::fs::read_dir(&staging).map_err(|e| e.to_string())?
        .flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("Tidak ada aplikasi di dalam berkas pembaruan")?;
    // The same certificate, or macOS would ask for Accessibility and Input Monitoring all over again.
    if requirement(&new)? != requirement(app)? {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("Pembaruan ditandatangani sertifikat lain, jadi tidak dipasang".into());
    }
    let old = app.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(app, &old).map_err(|e| format!("Tidak bisa mengganti aplikasinya: {e}"))?;
    std::fs::rename(&new, app).inspect_err(|_| { let _ = std::fs::rename(&old, app); })
        .map_err(|e| format!("Tidak bisa mengganti aplikasinya: {e}"))?;
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::remove_dir_all(&staging);
    Ok(app.to_path_buf())
}

/// What macOS will accept as this app: identifier and signing certificate.
#[cfg(not(windows))]
fn requirement(app: &Path) -> Result<String, String> {
    let out = win::quiet("/usr/bin/codesign").args(["-d", "-r-"]).arg(app).output().map_err(|e| e.to_string())?;
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    all.lines().find(|l| l.starts_with("designated =>")).map(|l| l.trim().to_string())
        .ok_or_else(|| format!("{}: tidak bertanda tangan", app.display()))
}

/// Windows: one exe, which is also its own installer. It won't be overwritten while it runs, but it
/// can be renamed out of the way.
#[cfg(windows)]
fn swap(file: &Path) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (old, staged) = (exe.with_extension("old"), exe.with_extension("staged"));
    let _ = std::fs::remove_file(&old);
    (|| {
        std::fs::copy(file, &staged)?; // same folder first: the data folder can be on another disk
        std::fs::rename(&exe, &old)?;
        std::fs::rename(&staged, &exe).inspect_err(|_| { let _ = std::fs::rename(&old, &exe); })
    })()
    .map_err(|e| format!("Tidak bisa mengganti programnya: {e}"))?;
    Ok(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The very line that starts Lite again, through the real cmd, with a space in the path as many names have.
    #[cfg(windows)]
    #[test]
    fn starts_again_after_an_update() {
        let dir = std::env::temp_dir().join(format!("tdlite up {}", app::hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let (bat, ran) = (dir.join("lite.cmd"), dir.join("ran.txt"));
        std::fs::write(&bat, "@echo %1>\"%~dp0ran.txt\"\r\n@exit\r\n").unwrap();
        win::raw_cmd(&restart_line(&bat)).unwrap().wait().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(8);
        while std::fs::read_to_string(&ran).unwrap_or_default().is_empty() && std::time::Instant::now() < end { std::thread::sleep(Duration::from_millis(50)); }
        assert_eq!(std::fs::read_to_string(&ran).unwrap_or_default().trim(), "--hidden");
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_versions_as_numbers_not_text() {
        assert!(newer("0.1.10", "0.1.9")); // the one that text would get wrong
        assert!(newer("0.2.0", "0.1.30") && newer("1.0.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("0.1.0", "0.1.1"));
    }

    /// The name has to match what the release carries, and Windows' has to look like an installer to
    /// setup.rs (`is_setup`: the stem ends in "setup").
    #[test]
    fn the_file_is_named_after_the_version() {
        let name = asset_name("0.2.3");
        assert!(name.contains("0.2.3"));
        let stem = name.rsplit_once('.').unwrap().0.to_lowercase();
        assert_eq!(stem.ends_with("setup"), cfg!(windows));
    }

    /// SHA256SUMS as sha256sum writes it, with the two spaces and a star for binary files.
    #[test]
    fn reads_the_hash_of_its_own_file() {
        let sums = "ab12  TwinDeskLite-9.9.9-other.zip\ncd34 *TwinDeskLite-0.2.3-universal.zip\n";
        let want = sums.lines().find_map(|l| {
            let (hash, file) = l.split_once(char::is_whitespace)?;
            (file.trim().trim_start_matches('*') == "TwinDeskLite-0.2.3-universal.zip").then(|| hash.to_lowercase())
        });
        assert_eq!(want.as_deref(), Some("cd34"));
    }
}
