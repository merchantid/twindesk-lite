// TwinDesk Lite. GPL-3.0. Follows windows-helper/src/Capture.cs, Inject.cs, ParkPad.cs of TwinDesk.
//! Windows: one thread with a message loop has the hooks, raw mouse, injection and clipboard watch.
//! Hooks exist only while connected, so an idle Lite costs nothing.
use crate::flash::{self, Flash};
use crate::keys;
use crate::kvm::{Kvm, Mode, Mon, Os, Side};
use serde_json::Value;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::StationsAndDesktops::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Input::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const MARK: usize = 0x4D53_0000; // our own injected input (TwinDesk's mark, so its helper skips it too)
const WM_WAKE: u32 = WM_APP + 1;
const PAD: i32 = 64;
const CF_UNICODETEXT: u32 = 13;
const T_TICK: usize = 1;
const T_CLIP: usize = 2;

pub enum In { Connected { swap: bool }, Closed, Net(Value), Config { side: Option<Side>, mouse: bool, clip: bool }, SetClip(String), AskClip, Quit }
pub enum Out { Send(Value), Mode(Mode, String), Clip(String) }

pub struct Input { tx: Sender<In>, thread: u32 }
impl Input {
    pub fn send(&self, m: In) {
        let _ = self.tx.send(m);
        unsafe { PostThreadMessageW(self.thread, WM_WAKE, 0, 0) };
    }
}

pub struct Hooks { pub out: Box<dyn Fn(Out)>, pub silent_ms: Box<dyn Fn() -> u64> }

struct W { kvm: Kvm, os: WinOs, rx: Receiver<In>, clip: bool, connected: bool, clip_last: String, clip_tries: u8, side: Option<Side>, mouse: bool }

struct WinOs {
    hooks: Hooks, hwnd: HWND, mouse_hook: HHOOK, key_hook: HHOOK, mons: Vec<Mon>,
    flash: Sender<Flash>, parked: (i32, i32), parked_at: u32, back: (i32, i32), stopped_at: Option<u32>, wheel: (f64, f64),
}

thread_local! { static THE: RefCell<Option<W>> = const { RefCell::new(None) }; }

/// Runs `f` unless we're already inside (SendInput and window calls come back into our own callbacks).
fn with<R>(f: impl FnOnce(&mut W) -> R) -> Option<R> {
    THE.with(|c| c.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

fn ticks() -> u32 { unsafe { GetTickCount64() as u32 } }

pub fn start(side: Option<Side>, mouse: bool, clip: bool, make: impl FnOnce() -> Hooks + Send + 'static) -> Input {
    let (tx, rx) = channel();
    let (id_tx, id_rx) = channel();
    std::thread::spawn(move || unsafe {
        let mut m: MSG = zeroed();
        PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE); // makes this thread's queue
        let hwnd = window();
        let os = WinOs { hooks: make(), hwnd, mouse_hook: null_mut(), key_hook: null_mut(), mons: monitors(), flash: flash::start(), parked: (0, 0), parked_at: 0, back: (0, 0), stopped_at: None, wheel: (0.0, 0.0) };
        THE.with(|c| *c.borrow_mut() = Some(W { kvm: Kvm::new(side, mouse), os, rx, clip, connected: false, clip_last: String::new(), clip_tries: 0, side, mouse }));
        AddClipboardFormatListener(hwnd);
        let _ = id_tx.send(GetCurrentThreadId());
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_WAKE && m.hwnd.is_null() { if !with(drain).unwrap_or(true) { break; } }
            else { DispatchMessageW(&m); }
        }
        with(|w| { w.kvm.home(&mut w.os, ""); w.os.listen(false); });
        RemoveClipboardFormatListener(hwnd);
        DestroyWindow(hwnd);
    });
    Input { tx, thread: id_rx.recv().expect("input thread") }
}

/// What the network or the settings page said. False: quit.
fn drain(w: &mut W) -> bool {
    while let Ok(m) = w.rx.try_recv() {
        match m {
            In::Connected { swap } => { w.connected = true; w.kvm.connected(&mut w.os, swap); w.os.listen(w.mouse); }
            In::Closed => { w.connected = false; w.kvm.closed(&mut w.os); w.os.listen(false); }
            In::Net(v) => w.kvm.on_net(&mut w.os, &v),
            In::Config { side, mouse, clip } => {
                w.clip = clip; w.side = side; w.mouse = mouse;
                w.kvm.configure(&mut w.os, side, mouse);
                w.os.listen(w.connected && mouse);
            }
            In::SetClip(t) => { if w.clip && write_clip(w.os.hwnd, &t) { w.clip_last = t; } }
            In::AskClip => if w.clip { if let Ok(Some(t)) = read_clip(w.os.hwnd) { w.clip_last = t.clone(); (w.os.hooks.out)(Out::Clip(t)); } },
            In::Quit => return false,
        }
    }
    true
}

unsafe fn window() -> HWND {
    let class = wide("TwinDeskLiteInput");
    let inst = GetModuleHandleW(null());
    let mut c: WNDCLASSW = zeroed();
    c.lpfnWndProc = Some(proc);
    c.hInstance = inst;
    c.lpszClassName = class.as_ptr(); // no cursor: over this window there is no pointer
    RegisterClassW(&c);
    let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, PAD, PAD, null_mut(), null_mut(), inst, null());
    SetLayeredWindowAttributes(h, 0, 1, LWA_ALPHA); // practically invisible, still the window under the pointer
    h
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // The pointer is hidden by being over our own window, never by changing the system's cursors:
        // if Lite dies, the window goes and the pointer is simply back.
        WM_SETCURSOR => { SetCursor(null_mut()); return 1; }
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_INPUT => raw(lp),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => { with(|w| w.os.mons = monitors()); }
        WM_TIMER if wp == T_TICK => {
            with(|w| {
                if secure_desktop() { w.kvm.home(&mut w.os, "Kembali ke sini karena layar kunci atau izin administrator"); }
                let silent = (w.os.hooks.silent_ms)();
                w.kvm.tick(&mut w.os, silent);
            });
        }
        WM_CLIPBOARDUPDATE => { with(|w| w.clip_tries = 0); SetTimer(h, T_CLIP, 60, None); }
        WM_TIMER if wp == T_CLIP => {
            KillTimer(h, T_CLIP);
            with(|w| {
                if !w.clip || !w.connected { return; }
                match read_clip(h) {
                    Ok(Some(t)) if t != w.clip_last => { w.clip_last = t.clone(); (w.os.hooks.out)(Out::Clip(t)); }
                    Ok(_) => {}
                    Err(()) => { w.clip_tries += 1; if w.clip_tries < 10 { SetTimer(h, T_CLIP, 100, None); } }
                }
            });
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

unsafe fn raw(lp: LPARAM) {
    let mut r: RAWINPUT = zeroed();
    let mut size = size_of::<RAWINPUT>() as u32;
    if GetRawInputData(lp as _, RID_INPUT, &mut r as *mut _ as _, &mut size, size_of::<RAWINPUTHEADER>() as u32) == u32::MAX || r.header.dwType != RIM_TYPEMOUSE { return; }
    let m = r.data.mouse;
    if m.usFlags & 1 != 0 || m.ulExtraInformation == MARK as u32 || (m.lLastX == 0 && m.lLastY == 0) { return; }
    let held = [1, 2, 4].iter().any(|k| GetAsyncKeyState(*k) < 0);
    with(|w| w.kvm.local_move(&mut w.os, m.lLastX as f64, m.lLastY as f64, held));
}

unsafe extern "system" fn mouse_proc(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let m = &*(lp as *const MSLLHOOKSTRUCT);
    if n >= 0 && m.dwExtraInfo != MARK && with(|w| on_mouse(w, wp as u32, m)) == Some(true) { return 1; }
    CallNextHookEx(null_mut(), n, wp, lp)
}

fn on_mouse(w: &mut W, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
    let hi = (m.mouseData >> 16) as u16;
    let x = if hi == 1 { 3 } else { 4 };
    let button = match msg {
        WM_LBUTTONDOWN => Some((0, true)), WM_LBUTTONUP => Some((0, false)), WM_RBUTTONDOWN => Some((1, true)), WM_RBUTTONUP => Some((1, false)),
        WM_MBUTTONDOWN => Some((2, true)), WM_MBUTTONUP => Some((2, false)), WM_XBUTTONDOWN => Some((x, true)), WM_XBUTTONUP => Some((x, false)), _ => None,
    };
    if let Some((b, down)) = button { return w.kvm.on_button(&mut w.os, b, down); }
    let near = |a: (i32, i32), b: (i32, i32), px: i32| (a.0 - b.0).abs() <= px && (a.1 - b.1).abs() <= px;
    match msg {
        WM_MOUSEMOVE if w.kvm.driving() => {
            let (dx, dy) = (m.pt.x - w.os.parked.0, m.pt.y - w.os.parked.1);
            // Right after parking, a move worked out from where the pointer was before: not a real one.
            if ticks().wrapping_sub(w.os.parked_at) < 200 && (dx.abs() > 150 || dy.abs() > 150) { return true; }
            if dx != 0 || dy != 0 {
                let s = w.os.scale_at(w.os.parked);
                w.kvm.drive_move(&mut w.os, dx as f64 / s, dy as f64 / s);
            }
            true
        }
        WM_MOUSEMOVE => {
            // The reverse: moves worked out from the parked spot, once the pointer is home.
            let Some(at) = w.os.stopped_at else { return false };
            let age = ticks().wrapping_sub(at);
            if age > 500 { w.os.stopped_at = None; return false; }
            m.time.wrapping_sub(at) as i32 <= 0 || (age <= 150 && !near(w.os.back, w.os.parked, 300) && near((m.pt.x, m.pt.y), w.os.parked, 150))
        }
        WM_MOUSEWHEEL => w.kvm.on_wheel(&mut w.os, 0.0, -(hi as i16 as f64) / 120.0),
        WM_MOUSEHWHEEL => w.kvm.on_wheel(&mut w.os, hi as i16 as f64 / 120.0, 0.0),
        _ => w.kvm.driving(),
    }
}

unsafe extern "system" fn key_proc(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let k = &*(lp as *const KBDLLHOOKSTRUCT);
    if n >= 0 && k.dwExtraInfo != MARK {
        let down = matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let scan = if k.scanCode == 0 { MapVirtualKeyW(k.vkCode, MAPVK_VK_TO_VSC) } else { k.scanCode };
        let eaten = match keys::code(scan, k.flags & LLKHF_EXTENDED != 0) {
            Some(c) => with(|w| w.kvm.on_key(&mut w.os, c, down)),
            None => with(|w| w.kvm.driving()),
        };
        if eaten == Some(true) { return 1; }
    }
    CallNextHookEx(null_mut(), n, wp, lp)
}

impl WinOs {
    fn scale_at(&self, p: (i32, i32)) -> f64 {
        self.mons.iter().find(|m| p.0 >= m.l && p.0 < m.r && p.1 >= m.t && p.1 < m.b).map_or(1.0, |m| m.scale)
    }

    fn unhook(&mut self) {
        for h in [&mut self.mouse_hook, &mut self.key_hook] {
            if !h.is_null() { unsafe { UnhookWindowsHookEx(*h) }; *h = null_mut(); }
        }
    }

    fn hook(&mut self) {
        self.unhook();
        unsafe {
            let inst = GetModuleHandleW(null());
            self.mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), inst, 0);
            self.key_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), inst, 0);
        }
        if self.mouse_hook.is_null() || self.key_hook.is_null() { crate::log!("hooks refused: {}", std::io::Error::last_os_error()); }
    }

    fn listen(&mut self, on: bool) {
        if on == !self.mouse_hook.is_null() { return; }
        let d = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if on { self.hwnd } else { null_mut() } };
        unsafe { RegisterRawInputDevices(&d, 1, size_of::<RAWINPUTDEVICE>() as u32) };
        if on { self.hook() } else { self.unhook() }
    }

    fn mouse(&self, dx: i32, dy: i32, data: i32, flags: u32) {
        let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK } } };
        unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
    }
}

impl Os for WinOs {
    fn now(&self) -> u64 { unsafe { GetTickCount64() } }
    fn send(&mut self, m: Value) { (self.hooks.out)(Out::Send(m)) }
    fn monitors(&self) -> Vec<Mon> { self.mons.clone() }
    fn cursor(&self) -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        (p.x, p.y)
    }
    fn warp(&mut self, x: i32, y: i32) {
        unsafe {
            let (l, t) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2), GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2));
            let to = |v: i32, o: i32, n: i32| ((v - o) as f64 * 65535.0 / (n - 1) as f64).round() as i32;
            self.mouse(to(x, l, w), to(y, t, h), 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
            SetCursorPos(x, y); // so the next cursor() already says so
        }
    }
    fn capture(&mut self, on: bool, back: (i32, i32)) {
        unsafe {
            if on {
                self.hook(); // Windows drops a hook that once was slow, without a word: fresh ones now
                // Parked in the middle, so motion isn't cut off by a screen edge.
                // Not under one of Windows' own dialogs: those stay above our window, and would show the pointer.
                let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                for (x, y) in [(2, 2), (1, 2), (3, 2), (2, 1), (2, 3), (1, 1), (3, 3), (2, 2)] {
                    self.parked = (w * x / 4, h * y / 4);
                    SetWindowPos(self.hwnd, HWND_TOPMOST, self.parked.0 - PAD / 2, self.parked.1 - PAD / 2, PAD, PAD, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    if WindowFromPoint(POINT { x: self.parked.0, y: self.parked.1 }) == self.hwnd { break; }
                }
                self.parked_at = ticks();
                SetCursorPos(self.parked.0, self.parked.1);
            } else {
                self.back = back;
                self.stopped_at = Some(ticks());
                ShowWindow(self.hwnd, SW_HIDE);
                SetCursorPos(back.0, back.1);
            }
        }
    }
    fn flash(&mut self, at: (i32, i32), side: Option<Side>, leaving: bool) {
        let Some(mon) = self.mons.iter().find(|m| at.0 >= m.l && at.0 < m.r && at.1 >= m.t && at.1 < m.b) else { return };
        let _ = self.flash.send(Flash { at, side, leaving, mon: *mon });
    }
    fn button(&mut self, b: u8, down: bool) {
        let (d, u, data) = match b {
            0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0), 1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0), b => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, b as i32 - 2),
        };
        self.mouse(0, 0, data, if down { d } else { u });
    }
    fn wheel(&mut self, dx: f64, dy: f64, pixel: bool) {
        let k = if pixel { 3.0 } else { 120.0 };
        self.wheel.0 += dx * k;
        self.wheel.1 -= dy * k;
        let (h, v) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel.0 -= h;
        self.wheel.1 -= v;
        if v != 0.0 { self.mouse(0, 0, v as i32, MOUSEEVENTF_WHEEL); }
        if h != 0.0 { self.mouse(0, 0, h as i32, MOUSEEVENTF_HWHEEL); }
    }
    fn key(&mut self, code: &str, down: bool) {
        let Some(scan) = keys::scan(code) else { return };
        let up = if down { 0 } else { KEYEVENTF_KEYUP };
        let ext = if scan & 0xE000 != 0 { KEYEVENTF_EXTENDEDKEY } else { 0 };
        // Num Lock works only by its virtual key.
        let (vk, sc, flags) = if code == "NumLock" { (VK_NUMLOCK, 0x45, ext | up) } else { (0, scan & 0xFF, KEYEVENTF_SCANCODE | ext | up) };
        let i = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: sc, dwFlags: flags, time: 0, dwExtraInfo: MARK } } };
        unsafe { SendInput(1, &i, size_of::<INPUT>() as i32) };
    }
    fn changed(&mut self, mode: Mode, note: &str) {
        unsafe { if mode == Mode::Home { KillTimer(self.hwnd, T_TICK); } else { SetTimer(self.hwnd, T_TICK, 200, None); } }
        (self.hooks.out)(Out::Mode(mode, note.into()));
    }
}

fn monitors() -> Vec<Mon> {
    unsafe extern "system" fn each(h: HMONITOR, _: HDC, r: *mut RECT, out: LPARAM) -> BOOL {
        let (mut dx, mut dy) = (96, 96);
        GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r = &*r;
        (*(out as *mut Vec<Mon>)).push(Mon { l: r.left, t: r.top, r: r.right, b: r.bottom, scale: dx as f64 / 96.0 });
        1
    }
    let mut v: Vec<Mon> = vec![];
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(each), &mut v as *mut _ as LPARAM) };
    v
}

fn secure_desktop() -> bool {
    unsafe {
        let d = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if d.is_null() { return true; }
        CloseDesktop(d);
        false
    }
}

// ---- clipboard ----

/// The text on the clipboard; None: no text, or a password manager's secret. Err: busy, try again.
fn read_clip(h: HWND) -> Result<Option<String>, ()> {
    unsafe {
        if OpenClipboard(h) == 0 { return Err(()); }
        let r = (|| {
            for f in ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"] {
                if IsClipboardFormatAvailable(RegisterClipboardFormatW(wide(f).as_ptr())) != 0 { return None; }
            }
            let hist = GetClipboardData(RegisterClipboardFormatW(wide("CanIncludeInClipboardHistory").as_ptr()));
            if !hist.is_null() && GlobalSize(hist) >= 4 {
                let p = GlobalLock(hist) as *const u32;
                let no = !p.is_null() && p.read_unaligned() == 0;
                GlobalUnlock(hist);
                if no { return None; }
            }
            let d = GetClipboardData(CF_UNICODETEXT);
            if d.is_null() { return None; }
            let n = GlobalSize(d) / 2;
            let p = GlobalLock(d) as *const u16;
            if p.is_null() { return None; }
            let s = std::slice::from_raw_parts(p, n);
            let t = String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(n)]);
            GlobalUnlock(d);
            (!t.is_empty()).then_some(t)
        })();
        CloseClipboard();
        Ok(r)
    }
}

fn write_clip(h: HWND, t: &str) -> bool {
    let w = wide(t);
    unsafe {
        for _ in 0..5 {
            if OpenClipboard(h) != 0 {
                EmptyClipboard();
                let g = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
                let p = if g.is_null() { null_mut() } else { GlobalLock(g) as *mut u16 };
                let mut ok = false;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    GlobalUnlock(g);
                    ok = !SetClipboardData(CF_UNICODETEXT, g).is_null();
                }
                if !ok && !g.is_null() { GlobalFree(g); }
                CloseClipboard();
                return ok;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    false
}

// ---- the rest of Windows ----

pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

/// Sealed for this Windows user (DPAPI): keys and pairing tokens on disk.
pub fn seal(data: &[u8], on: bool) -> Option<Vec<u8>> {
    unsafe {
        let i = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut o: CRYPT_INTEGER_BLOB = zeroed();
        let ok = if on { CryptProtectData(&i, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut o) }
            else { CryptUnprotectData(&i, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut o) };
        if ok == 0 { return None; }
        let v = std::slice::from_raw_parts(o.pbData, o.cbData as usize).to_vec();
        LocalFree(o.pbData as _);
        Some(v)
    }
}

/// Windows asks for nothing of the sort; on a Mac these two are the event tap's permissions.
pub fn permissions() -> (bool, bool) { (true, true) }
pub fn open_privacy(_which: &str) {}

pub fn message(text: &str, ask: bool) -> bool {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide("TwinDesk Lite").as_ptr(), if ask { MB_YESNO | MB_ICONQUESTION } else { MB_OK | MB_ICONINFORMATION } | MB_SETFOREGROUND) == IDYES }
}

/// ShellExecute; `verb` "runas" asks for administrator. False: refused.
pub fn shell(verb: &str, file: &str, args: &str, show: bool) -> bool {
    unsafe { ShellExecuteW(null_mut(), wide(verb).as_ptr(), wide(file).as_ptr(), wide(args).as_ptr(), null(), if show { SW_SHOWNORMAL } else { SW_HIDE }) as isize > 32 }
}

pub fn quiet(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW).stdin(std::process::Stdio::null());
    c
}

/// Only one Lite per data folder. None: another one has it.
pub fn only_one(name: &str) -> Option<isize> {
    unsafe {
        let h = CreateMutexW(null(), 0, wide(&format!("Local\\TwinDeskLite-{name}")).as_ptr());
        if h.is_null() || GetLastError() == ERROR_ALREADY_EXISTS { if !h.is_null() { CloseHandle(h); } return None; }
        Some(h as isize)
    }
}

pub fn raw_cmd(args: &str) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    quiet("cmd").raw_arg(args).spawn()
}

pub fn reg_get(key: &str, name: &str) -> Option<String> {
    let (key, name, mut buf, mut size) = (wide(key), wide(name), [0u16; 1024], 2048u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut size) };
    (r == 0).then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}
pub fn reg_set(key: &str, name: &str, value: &str) -> bool {
    let v = wide(value);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), REG_SZ, v.as_ptr() as _, v.len() as u32 * 2) == 0 }
}
pub fn reg_drop(key: &str, name: &str) -> bool { matches!(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) }, 0 | ERROR_FILE_NOT_FOUND) }
pub fn reg_drop_key(key: &str) { unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(key).as_ptr()) }; }

/// The settings page, as a tab in the person's usual browser.
pub fn browse(url: &str) {
    if crate::app::env("QUIET").is_some() { return; }
    if !shell("open", url, "", true) { message(&format!("Buka alamat ini di browser:\n{url}"), false); }
}

pub fn reveal(p: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    if crate::app::env("QUIET").is_some() { return; }
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
}

pub fn downloads() -> std::path::PathBuf {
    if let Some(d) = crate::app::env("DOWNLOADS") { return d.into(); }
    unsafe {
        let mut p = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut p) == 0 {
            let n = (0..).take_while(|i| *p.add(*i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            CoTaskMemFree(p as _);
            return s.into();
        }
    }
    std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_opens() {
        let s = seal(b"rahasia", true).unwrap();
        assert!(!s.windows(7).any(|w| w == b"rahasia"));
        assert_eq!(seal(&s, false).unwrap(), b"rahasia");
    }

    /// Moves the real pointer for a fraction of a second: cargo test -- --ignored
    #[test]
    #[ignore]
    fn the_pointer_hides_and_comes_back() {
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let mut os = WinOs { hooks: Hooks { out: Box::new(|_| {}), silent_ms: Box::new(|| 0) }, hwnd: window(), mouse_hook: null_mut(), key_hook: null_mut(), mons: monitors(), flash: flash::start(), parked: (0, 0), parked_at: 0, back: (0, 0), stopped_at: None, wheel: (0.0, 0.0) };
            let pump = |ms: u64| {
                let end = GetTickCount64() + ms;
                while GetTickCount64() < end {
                    let mut m: MSG = zeroed();
                    while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 { DispatchMessageW(&m); }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            };
            let shown = || { let mut c: CURSORINFO = zeroed(); c.cbSize = size_of::<CURSORINFO>() as u32; GetCursorInfo(&mut c); c.flags & CURSOR_SHOWING != 0 && !c.hCursor.is_null() };
            let at = os.cursor();
            os.capture(true, at);
            pump(120);
            let hidden = !shown();
            let covered = WindowFromPoint(POINT { x: os.parked.0, y: os.parked.1 }) != os.hwnd;
            os.capture(false, at);
            os.unhook();
            pump(120);
            assert_eq!(os.cursor(), at);
            assert!(!covered, "a dialog of Windows covers the whole screen: close it and run this again");
            assert!(hidden, "hidden while parked");
            assert!(shown(), "back afterwards");
        }
    }
}
