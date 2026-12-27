// TwinDesk Lite. GPL-3.0. Follows mac-helper/Sources/macshare-helper/{Capture,Inject,KeyCodes,Pasteboard,Screens}.swift of TwinDesk.
//! macOS: one thread with a run loop has the event tap, the injection and the clipboard watch.
//! The tap exists only while connected, so an idle Lite costs nothing. Everything here answers to
//! the same names as win.rs, so the other modules don't know which system they are on.
use crate::flash::Flash;
use crate::kvm::{Kvm, Mode, Mon, Os, Side};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{c_char, c_void, CString};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;

/// Our own injected input (TwinDesk's mark, so its helper skips it too).
const MARK: i64 = 0x4D53;
const PULSE: f64 = 0.1; // the one timer while connected: tick and the clipboard hang off it
const TICK_MS: u32 = 200;
const CLIP_MS: u32 = 250;

// ---- the bit of macOS we call ----

type Ref = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint { x: f64, y: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect { x: f64, y: f64, w: f64, h: f64 }

type TapCallback = unsafe extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref;

#[repr(C)]
struct SourceContext {
    version: isize, info: *mut c_void,
    retain: *const c_void, release: *const c_void, copy_description: *const c_void,
    equal: *const c_void, hash: *const c_void, schedule: *const c_void, cancel: *const c_void,
    perform: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(r: Ref);
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: Ref);
    fn CFRunLoopAddSource(rl: Ref, src: Ref, mode: Ref);
    fn CFRunLoopRemoveSource(rl: Ref, src: Ref, mode: Ref);
    fn CFMachPortInvalidate(port: Ref);
    fn CFRunLoopSourceCreate(alloc: Ref, order: isize, ctx: *mut SourceContext) -> Ref;
    fn CFRunLoopSourceSignal(src: Ref);
    fn CFRunLoopWakeUp(rl: Ref);
    fn CFRunLoopAddTimer(rl: Ref, t: Ref, mode: Ref);
    fn CFRunLoopTimerCreate(alloc: Ref, fire: f64, interval: f64, flags: u32, order: isize,
                            cb: unsafe extern "C" fn(Ref, *mut c_void), ctx: *mut c_void) -> Ref;
    fn CFRunLoopTimerInvalidate(t: Ref);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFMachPortCreateRunLoopSource(alloc: Ref, port: Ref, order: isize) -> Ref;
    fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, enc: u32) -> Ref;
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDictionaryCreate(alloc: Ref, keys: *const Ref, values: *const Ref, n: isize,
                          key_cb: *const c_void, value_cb: *const c_void) -> Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFBooleanGetValue(b: Ref) -> u8;
    static kCFRunLoopCommonModes: Ref;
    static kCFBooleanTrue: Ref;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, cb: TapCallback, user: *mut c_void) -> Ref;
    fn CGEventTapEnable(port: Ref, enable: bool);
    fn CGEventGetIntegerValueField(e: Ref, field: u32) -> i64;
    fn CGEventSetIntegerValueField(e: Ref, field: u32, v: i64);
    fn CGEventGetDoubleValueField(e: Ref, field: u32) -> f64;
    fn CGEventGetFlags(e: Ref) -> u64;
    fn CGEventSetFlags(e: Ref, flags: u64);
    fn CGEventSetType(e: Ref, ty: u32);
    fn CGEventCreate(source: Ref) -> Ref;
    fn CGEventGetLocation(e: Ref) -> CGPoint;
    fn CGEventPost(tap: u32, e: Ref);
    fn CGEventSourceCreate(state: i32) -> Ref;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventCreateMouseEvent(src: Ref, ty: u32, pos: CGPoint, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(src: Ref, vk: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(src: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
    fn CGWarpMouseCursorPosition(p: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
    fn CGDisplayHideCursor(d: u32) -> i32;
    fn CGDisplayShowCursor(d: u32) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGGetActiveDisplayList(max: u32, ids: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(d: u32) -> CGRect;
    fn CGSessionCopyCurrentDictionary() -> Ref;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> bool;
    static kAXTrustedCheckOptionPrompt: Ref;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDCheckAccess(request: u32) -> u32;
    fn IOHIDRequestAccess(request: u32) -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn LMGetKbdType() -> u8;
    fn KBGetLayoutType(kbd: i16) -> u32;
}

// CGEventType
const EV_LDOWN: u32 = 1; const EV_LUP: u32 = 2; const EV_RDOWN: u32 = 3; const EV_RUP: u32 = 4;
const EV_MOVED: u32 = 5; const EV_LDRAG: u32 = 6; const EV_RDRAG: u32 = 7;
const EV_KEYDOWN: u32 = 10; const EV_KEYUP: u32 = 11; const EV_FLAGS: u32 = 12;
const EV_SCROLL: u32 = 22; const EV_ODOWN: u32 = 25; const EV_OUP: u32 = 26; const EV_ODRAG: u32 = 27;
const EV_TAP_OFF_TIMEOUT: u32 = 0xFFFF_FFFE; const EV_TAP_OFF_INPUT: u32 = 0xFFFF_FFFF;
// CGEventField
const F_BUTTON: u32 = 3; const F_DX: u32 = 4; const F_DY: u32 = 5; const F_KEYCODE: u32 = 9;
const F_WHEEL1: u32 = 11; const F_WHEEL2: u32 = 12; const F_USER_DATA: u32 = 42;
const F_CONTINUOUS: u32 = 88; const F_POINT1: u32 = 96; const F_POINT2: u32 = 97;
// CGEventFlags
const FLAG_CAPS: u64 = 0x1_0000; const FLAG_FN: u64 = 0x80_0000; const FLAG_PAD: u64 = 0x20_0000;
const HID_TAP: u32 = 0; // kCGHIDEventTap
const PX_PER_LINE: f64 = 40.0; // a notch, as win.rs's wheel() reads them back

pub enum In { Connected { swap: bool }, Closed, Net(Value), Config { side: Option<Side>, mouse: bool, clip: bool }, SetClip(String), AskClip, Quit }
pub enum Out { Send(Value), Mode(Mode, String), Clip(String) }

/// The run loop's own wake-up: signalling it is the one thing macOS lets us do from another thread.
struct Wake { rl: Ref, src: Ref }
// SAFETY: CFRunLoopSourceSignal and CFRunLoopWakeUp are made for exactly this (Apple's run loop docs).
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

pub struct Input { tx: Sender<In>, wake: Wake }
impl Input {
    pub fn send(&self, m: In) {
        let _ = self.tx.send(m);
        unsafe {
            CFRunLoopSourceSignal(self.wake.src);
            CFRunLoopWakeUp(self.wake.rl);
        }
    }
}

pub struct Hooks { pub out: Box<dyn Fn(Out)>, pub silent_ms: Box<dyn Fn() -> u64> }

struct W { kvm: Kvm, os: MacOs, rx: Receiver<In>, clip: bool, connected: bool, clip_last: String, clip_count: isize, side: Option<Side>, mouse: bool }

struct MacOs {
    hooks: Hooks, tap: Ref, tap_src: Ref, source: Ref,
    timer: Ref, pulsing: bool, last_tick: u32, last_clip: u32, tick_on: bool,
    hidden: bool, held_mods: HashSet<String>, held_keys: HashSet<u16>, caps: bool, wheel: (f64, f64),
}

thread_local! { static THE: RefCell<Option<W>> = const { RefCell::new(None) }; }

/// Runs `f` unless we're already inside (our own injections come back through the tap).
fn with<R>(f: impl FnOnce(&mut W) -> R) -> Option<R> {
    THE.with(|c| c.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

fn ticks() -> u32 {
    use std::sync::OnceLock;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

pub fn start(side: Option<Side>, mouse: bool, clip: bool, make: impl FnOnce() -> Hooks + Send + 'static) -> Input {
    let (tx, rx) = channel();
    let (wake_tx, wake_rx) = channel();
    std::thread::spawn(move || unsafe {
        let os = MacOs {
            hooks: make(), tap: null_mut(), tap_src: null_mut(), source: CGEventSourceCreate(1),
            timer: null_mut(), pulsing: false, last_tick: 0, last_clip: 0, tick_on: false,
            hidden: false, held_mods: HashSet::new(), held_keys: HashSet::new(), caps: false, wheel: (0.0, 0.0),
        };
        THE.with(|c| *c.borrow_mut() = Some(W { kvm: Kvm::new(side, mouse), os, rx, clip, connected: false, clip_last: String::new(), clip_count: -1, side, mouse }));
        let rl = CFRunLoopGetCurrent();
        let mut ctx: SourceContext = zeroed();
        ctx.perform = Some(woken);
        let src = CFRunLoopSourceCreate(null_mut(), 0, &mut ctx);
        CFRunLoopAddSource(rl, src, kCFRunLoopCommonModes);
        let _ = wake_tx.send(Wake { rl, src });
        CFRunLoopRun();
        with(|w| {
            w.kvm.home(&mut w.os, "");
            w.os.listen(false);
            w.os.pulse(false);
        });
    });
    Input { tx, wake: wake_rx.recv().expect("input thread") }
}

/// Input::send signalled us: what the network or the settings page said.
unsafe extern "C" fn woken(_: *mut c_void) {
    if with(drain) == Some(false) { unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) }; }
}

/// False: quit.
fn drain(w: &mut W) -> bool {
    while let Ok(m) = w.rx.try_recv() {
        match m {
            In::Connected { swap } => {
                w.connected = true;
                w.kvm.connected(&mut w.os, swap);
                w.os.listen(w.mouse);
                w.clip_count = -1; // the text already on the clipboard isn't a new copy
                w.os.pulse(true);
            }
            In::Closed => { w.connected = false; w.kvm.closed(&mut w.os); w.os.listen(false); w.os.pulse(false); }
            In::Net(v) => w.kvm.on_net(&mut w.os, &v),
            In::Config { side, mouse, clip } => {
                w.clip = clip; w.side = side; w.mouse = mouse;
                w.kvm.configure(&mut w.os, side, mouse);
                w.os.listen(w.connected && mouse);
                w.os.pulse(w.connected);
            }
            In::SetClip(t) => if w.clip && write_clip(&t) { w.clip_last = t; w.clip_count = clip_count(); },
            In::AskClip => if w.clip { if let Some(t) = read_clip() { w.clip_last = t.clone(); (w.os.hooks.out)(Out::Clip(t)); } },
            In::Quit => return false,
        }
    }
    true
}

/// Every PULSE while connected: the kvm's own tick, and the clipboard (macOS has nothing to tell us).
unsafe extern "C" fn pulsed(_: Ref, _: *mut c_void) {
    with(|w| {
        let now = ticks();
        if w.os.tick_on && now.wrapping_sub(w.os.last_tick) >= TICK_MS {
            w.os.last_tick = now;
            if screen_locked() { w.kvm.home(&mut w.os, "Kembali ke sini karena layar terkunci"); }
            let silent = (w.os.hooks.silent_ms)();
            w.kvm.tick(&mut w.os, silent);
        }
        if w.clip && w.connected && now.wrapping_sub(w.os.last_clip) >= CLIP_MS {
            w.os.last_clip = now;
            let c = clip_count();
            if c != w.clip_count {
                let first = w.clip_count < 0;
                w.clip_count = c;
                if !first {
                    if let Some(t) = read_clip().filter(|t| *t != w.clip_last) {
                        w.clip_last = t.clone();
                        (w.os.hooks.out)(Out::Clip(t));
                    }
                }
            }
        }
    });
}

// ---- our own input, through the tap ----

unsafe extern "C" fn tapped(_: Ref, ty: u32, e: Ref, _: *mut c_void) -> Ref {
    unsafe {
        if ty == EV_TAP_OFF_TIMEOUT || ty == EV_TAP_OFF_INPUT {
            // macOS switches off a tap that once was slow, and after some input of its own: back on.
            with(|w| if !w.os.tap.is_null() { CGEventTapEnable(w.os.tap, true) });
            return e;
        }
        if CGEventGetIntegerValueField(e, F_USER_DATA) == MARK { return e; }
        if with(|w| on_event(w, ty, e)) == Some(true) { return null_mut(); }
        e
    }
}

/// True: the event is for the other computer, not for this one.
fn on_event(w: &mut W, ty: u32, e: Ref) -> bool {
    unsafe {
        match ty {
            EV_MOVED | EV_LDRAG | EV_RDRAG | EV_ODRAG => {
                let (dx, dy) = (CGEventGetDoubleValueField(e, F_DX), CGEventGetDoubleValueField(e, F_DY));
                if w.kvm.driving() {
                    if dx != 0.0 || dy != 0.0 { w.kvm.drive_move(&mut w.os, dx, dy); }
                    return true;
                }
                if dx != 0.0 || dy != 0.0 {
                    let held = (0..5).any(|b| CGEventSourceButtonState(0, b));
                    w.kvm.local_move(&mut w.os, dx, dy, held);
                }
                w.kvm.driving() // it just crossed: this move belongs over there
            }
            EV_LDOWN | EV_RDOWN | EV_ODOWN => { let b = CGEventGetIntegerValueField(e, F_BUTTON) as u8; w.kvm.on_button(&mut w.os, b, true) }
            EV_LUP | EV_RUP | EV_OUP => { let b = CGEventGetIntegerValueField(e, F_BUTTON) as u8; w.kvm.on_button(&mut w.os, b, false) }
            EV_SCROLL => {
                // DOM sign: positive dy means the content goes down, the other way round from macOS.
                let (dx, dy) = if CGEventGetIntegerValueField(e, F_CONTINUOUS) != 0 {
                    (-CGEventGetDoubleValueField(e, F_POINT2) / PX_PER_LINE, -CGEventGetDoubleValueField(e, F_POINT1) / PX_PER_LINE)
                } else {
                    (-CGEventGetDoubleValueField(e, F_WHEEL2), -CGEventGetDoubleValueField(e, F_WHEEL1))
                };
                w.kvm.on_wheel(&mut w.os, dx, dy)
            }
            EV_KEYDOWN | EV_KEYUP => {
                let vk = CGEventGetIntegerValueField(e, F_KEYCODE) as u16;
                match code_of(vk) {
                    Some(c) => w.kvm.on_key(&mut w.os, c, ty == EV_KEYDOWN),
                    None => w.kvm.driving(),
                }
            }
            EV_FLAGS => {
                let vk = CGEventGetIntegerValueField(e, F_KEYCODE) as u16;
                let flags = CGEventGetFlags(e);
                let Some(code) = code_of(vk) else { return w.kvm.driving() };
                let down = match modifier(code) {
                    Some((_, device)) => flags & device != 0,
                    None if code == "CapsLock" => flags & FLAG_CAPS != 0,
                    None => return w.kvm.driving(),
                };
                w.kvm.on_key(&mut w.os, code, down)
            }
            _ => w.kvm.driving(),
        }
    }
}

impl MacOs {
    /// The tap: made when the mouse and keyboard may cross, gone when they may not.
    fn listen(&mut self, on: bool) {
        if on == !self.tap.is_null() { return; }
        unsafe {
            if !on {
                CGEventTapEnable(self.tap, false);
                // Out of the run loop first: it holds the source, and would keep a dead one forever.
                CFRunLoopRemoveSource(CFRunLoopGetCurrent(), self.tap_src, kCFRunLoopCommonModes);
                CFMachPortInvalidate(self.tap);
                CFRelease(self.tap_src);
                CFRelease(self.tap);
                self.tap = null_mut();
                self.tap_src = null_mut();
                return;
            }
            let mask: u64 = [EV_LDOWN, EV_LUP, EV_RDOWN, EV_RUP, EV_MOVED, EV_LDRAG, EV_RDRAG,
                             EV_KEYDOWN, EV_KEYUP, EV_FLAGS, EV_SCROLL, EV_ODOWN, EV_OUP, EV_ODRAG]
                .iter().fold(0, |a, t| a | 1u64 << t);
            let tap = CGEventTapCreate(HID_TAP, 0, 0, mask, tapped, null_mut());
            if tap.is_null() {
                crate::log!("event tap refused: Accessibility or Input Monitoring not granted");
                return;
            }
            self.tap = tap;
            self.tap_src = CFMachPortCreateRunLoopSource(null_mut(), tap, 0);
            CFRunLoopAddSource(CFRunLoopGetCurrent(), self.tap_src, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            crate::log!("event tap on");
        }
    }

    fn pulse(&mut self, on: bool) {
        if on == self.pulsing { return; }
        self.pulsing = on;
        unsafe {
            if !on {
                CFRunLoopTimerInvalidate(self.timer);
                CFRelease(self.timer);
                self.timer = null_mut();
                return;
            }
            self.timer = CFRunLoopTimerCreate(null_mut(), CFAbsoluteTimeGetCurrent() + PULSE, PULSE, 0, 0, pulsed, null_mut());
            CFRunLoopAddTimer(CFRunLoopGetCurrent(), self.timer, kCFRunLoopCommonModes);
        }
    }

    /// Hidden while the pointer is on the other computer; balanced, one hide for one show.
    fn pointer(&mut self, hidden: bool) {
        if hidden == self.hidden { return; }
        self.hidden = hidden;
        unsafe {
            if hidden { allow_hiding(); CGDisplayHideCursor(CGMainDisplayID()); } else { CGDisplayShowCursor(CGMainDisplayID()); }
        }
    }

    /// The flags a Mac keyboard's own events carry, from the modifiers the other computer holds down.
    fn flags(&self) -> u64 {
        let mut f = if self.caps { FLAG_CAPS } else { 0 };
        for c in &self.held_mods {
            if let Some((mask, device)) = modifier(c) { f |= mask | device; }
        }
        f
    }

    fn post(&self, e: Ref) { self.post_with(e, self.flags()) }

    fn post_with(&self, e: Ref, flags: u64) {
        if e.is_null() { return; }
        unsafe {
            CGEventSetIntegerValueField(e, F_USER_DATA, MARK);
            CGEventSetFlags(e, flags);
            CGEventPost(HID_TAP, e);
            CFRelease(e);
        }
    }
}

impl Os for MacOs {
    fn now(&self) -> u64 { ticks() as u64 }
    fn send(&mut self, m: Value) { (self.hooks.out)(Out::Send(m)) }
    // Dibaca ulang setiap kali: macOS tidak punya pesan seperti WM_DISPLAYCHANGE, jadi daftar yang
    // disimpan jadi basi begitu layar dicabut, dipasang, atau resolusinya diganti.
    fn monitors(&self) -> Vec<Mon> { monitors() }

    fn cursor(&self) -> (i32, i32) {
        unsafe {
            let e = CGEventCreate(null_mut());
            if e.is_null() { return (0, 0); }
            let p = CGEventGetLocation(e);
            CFRelease(e);
            (px(p.x), px(p.y))
        }
    }

    fn warp(&mut self, x: i32, y: i32) {
        unsafe {
            CGWarpMouseCursorPosition(CGPoint { x: x as f64, y: y as f64 });
            // Also ends the ~0.25 s in which macOS holds back local events after a warp.
            CGAssociateMouseAndMouseCursorPosition(1);
        }
    }

    fn capture(&mut self, on: bool, back: (i32, i32)) {
        if on {
            // The pointer stays where it is and stops moving; its deltas still reach the tap.
            unsafe { CGAssociateMouseAndMouseCursorPosition(0) };
            self.pointer(true);
        } else {
            self.pointer(false);
            unsafe { CGAssociateMouseAndMouseCursorPosition(1) };
            self.warp(back.0, back.1);
        }
    }

    fn flash(&mut self, at: (i32, i32), side: Option<Side>, leaving: bool) {
        let Some(mon) = monitors().into_iter().find(|m| at.0 >= m.l && at.0 < m.r && at.1 >= m.t && at.1 < m.b) else { return };
        crate::flash::show(Flash { at, side, leaving, mon });
    }

    fn button(&mut self, b: u8, down: bool) {
        let (x, y) = self.cursor();
        let ty = match (b, down) {
            (0, true) => EV_LDOWN, (0, false) => EV_LUP,
            (1, true) => EV_RDOWN, (1, false) => EV_RUP,
            (_, true) => EV_ODOWN, (_, false) => EV_OUP,
        };
        let cg = match b { 0 => 0, 1 => 1, b => b as u32 };
        unsafe {
            let e = CGEventCreateMouseEvent(self.source, ty, CGPoint { x: x as f64, y: y as f64 }, cg);
            if !e.is_null() { CGEventSetIntegerValueField(e, F_BUTTON, b as i64); }
            self.post(e);
        }
    }

    fn wheel(&mut self, dx: f64, dy: f64, pixel: bool) {
        // Whole units only; the rest is kept for the next one, so slow scrolling still moves.
        self.wheel.0 += dx;
        self.wheel.1 += dy;
        let (h, v) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel.0 -= h;
        self.wheel.1 -= v;
        if h == 0.0 && v == 0.0 { return; }
        let clamp = |f: f64| f.clamp(-10000.0, 10000.0) as i32;
        unsafe {
            let e = CGEventCreateScrollWheelEvent2(self.source, if pixel { 0 } else { 1 }, 2, clamp(-v), clamp(-h), 0);
            self.post(e);
        }
    }

    fn key(&mut self, code: &str, down: bool) {
        let Some(vk) = vk_of(code) else { crate::log!("no Mac key for {code}"); return };
        unsafe {
            if modifier(code).is_some() {
                if down { self.held_mods.insert(code.into()); } else if !self.held_mods.remove(code) { return; }
                let e = CGEventCreateKeyboardEvent(self.source, vk, down);
                if !e.is_null() { CGEventSetType(e, EV_FLAGS); }
                self.post(e);
                return;
            }
            if code == "CapsLock" {
                // ponytail: the flag turns over, the key's light doesn't (that needs IOKit's HID client).
                if !down { return; }
                self.caps = !self.caps;
                let e = CGEventCreateKeyboardEvent(self.source, vk, true);
                if !e.is_null() { CGEventSetType(e, EV_FLAGS); }
                self.post(e);
                return;
            }
            if down { self.held_keys.insert(vk); } else if !self.held_keys.remove(&vk) { return; }
            let e = CGEventCreateKeyboardEvent(self.source, vk, down);
            self.post_with(e, self.flags() | key_flags(vk));
        }
    }

    fn changed(&mut self, mode: Mode, note: &str) {
        self.tick_on = mode != Mode::Home;
        if self.tick_on { self.last_tick = ticks(); }
        if mode == Mode::Home {
            // Nothing of the other computer's is held down here any more.
            self.held_keys.clear();
            self.held_mods.clear();
        }
        (self.hooks.out)(Out::Mode(mode, note.into()));
    }
}

/// Which pixel a point is in. Rounding would put the pointer at the very right of a 1440 wide screen
/// (macOS says 1439.6 there) on 1440, which is outside every screen, and then it never crosses.
fn px(v: f64) -> i32 { v.floor() as i32 }

/// Every screen, in points with the top left of the main one at 0,0 (scale 1: points already).
fn monitors() -> Vec<Mon> {
    unsafe {
        let mut ids = [0u32; 16];
        let mut n = 0u32;
        if CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) != 0 { return vec![]; }
        ids[..n as usize].iter().map(|d| {
            let r = CGDisplayBounds(*d);
            Mon { l: r.x.round() as i32, t: r.y.round() as i32, r: (r.x + r.w).round() as i32, b: (r.y + r.h).round() as i32, scale: 1.0 }
        }).collect()
    }
}

/// The lock screen and the login window: the input belongs to this Mac again.
fn screen_locked() -> bool {
    unsafe {
        let d = CGSessionCopyCurrentDictionary();
        if d.is_null() { return false; }
        let Ok(key) = CString::new("CGSSessionScreenIsLocked") else { CFRelease(d); return false };
        let k = CFStringCreateWithCString(null_mut(), key.as_ptr(), 0x0800_0100); // kCFStringEncodingUTF8
        let v = if k.is_null() { null_mut() } else { CFDictionaryGetValue(d, k) };
        let locked = !v.is_null() && CFBooleanGetValue(v) != 0;
        if !k.is_null() { CFRelease(k); }
        CFRelease(d);
        locked
    }
}

/// Hiding the pointer from a program with no window needs the window server's "SetsCursorInBackground"
/// (private). Looked up at run time: if it ever goes, the pointer only stays visible, standing still.
fn allow_hiding() {
    use std::sync::OnceLock;
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| unsafe {
        let (Ok(a), Ok(b)) = (CString::new("_CGSDefaultConnection"), CString::new("CGSSetConnectionProperty")) else { return };
        let conn = libc::dlsym(libc::RTLD_DEFAULT, a.as_ptr());
        let set = libc::dlsym(libc::RTLD_DEFAULT, b.as_ptr());
        if conn.is_null() || set.is_null() { crate::log!("no SetsCursorInBackground: the pointer stays visible"); return; }
        let conn: extern "C" fn() -> i32 = std::mem::transmute(conn);
        let set: extern "C" fn(i32, i32, Ref, Ref) -> i32 = std::mem::transmute(set);
        let Ok(key) = CString::new("SetsCursorInBackground") else { return };
        let k = CFStringCreateWithCString(null_mut(), key.as_ptr(), 0x0800_0100);
        if k.is_null() { return; }
        let cid = conn();
        set(cid, cid, k, kCFBooleanTrue);
        CFRelease(k);
    });
}

// ---- keys ----

/// DOM KeyboardEvent.code <-> macOS virtual key (kVK_*), the table of KeyCodes.swift.
#[rustfmt::skip]
const TABLE: &[(&str, u16)] = &[
    ("KeyA",0x00),("KeyS",0x01),("KeyD",0x02),("KeyF",0x03),("KeyH",0x04),("KeyG",0x05),("KeyZ",0x06),
    ("KeyX",0x07),("KeyC",0x08),("KeyV",0x09),("IntlBackslash",0x0A),("KeyB",0x0B),("KeyQ",0x0C),
    ("KeyW",0x0D),("KeyE",0x0E),("KeyR",0x0F),("KeyY",0x10),("KeyT",0x11),
    ("Digit1",0x12),("Digit2",0x13),("Digit3",0x14),("Digit4",0x15),("Digit6",0x16),("Digit5",0x17),
    ("Equal",0x18),("Digit9",0x19),("Digit7",0x1A),("Minus",0x1B),("Digit8",0x1C),("Digit0",0x1D),
    ("BracketRight",0x1E),("KeyO",0x1F),("KeyU",0x20),("BracketLeft",0x21),("KeyI",0x22),("KeyP",0x23),
    ("Enter",0x24),("KeyL",0x25),("KeyJ",0x26),("Quote",0x27),("KeyK",0x28),("Semicolon",0x29),
    ("Backslash",0x2A),("Comma",0x2B),("Slash",0x2C),("KeyN",0x2D),("KeyM",0x2E),("Period",0x2F),
    ("Tab",0x30),("Space",0x31),("Backquote",0x32),("Backspace",0x33),("Escape",0x35),
    ("MetaRight",0x36),("MetaLeft",0x37),("ShiftLeft",0x38),("CapsLock",0x39),("AltLeft",0x3A),
    ("ControlLeft",0x3B),("ShiftRight",0x3C),("AltRight",0x3D),("ControlRight",0x3E),
    ("F17",0x40),("NumpadDecimal",0x41),("NumpadMultiply",0x43),("NumpadAdd",0x45),("NumLock",0x47),
    ("AudioVolumeUp",0x48),("AudioVolumeDown",0x49),("AudioVolumeMute",0x4A),("NumpadDivide",0x4B),
    ("NumpadEnter",0x4C),("NumpadSubtract",0x4E),("F18",0x4F),("F19",0x50),("NumpadEqual",0x51),
    ("Numpad0",0x52),("Numpad1",0x53),("Numpad2",0x54),("Numpad3",0x55),("Numpad4",0x56),
    ("Numpad5",0x57),("Numpad6",0x58),("Numpad7",0x59),("F20",0x5A),("Numpad8",0x5B),("Numpad9",0x5C),
    ("IntlYen",0x5D),("IntlRo",0x5E),("NumpadComma",0x5F),
    ("F5",0x60),("F6",0x61),("F7",0x62),("F3",0x63),("F8",0x64),("F9",0x65),("F11",0x67),("F13",0x69),
    ("F16",0x6A),("F14",0x6B),("F10",0x6D),("ContextMenu",0x6E),("F12",0x6F),("F15",0x71),
    ("Insert",0x72),("Home",0x73),("PageUp",0x74),("Delete",0x75),("F4",0x76),("End",0x77),
    ("F2",0x78),("PageDown",0x79),("F1",0x7A),("ArrowLeft",0x7B),("ArrowRight",0x7C),
    ("ArrowDown",0x7D),("ArrowUp",0x7E),
    // PC keys without a Mac key, onto the spare F keys, as macOS does for PC keyboards.
    ("PrintScreen",0x69),("ScrollLock",0x6B),("Pause",0x71),
];

/// Modifier -> (the flag macOS shows everyone, the bit that says which side it was).
fn modifier(code: &str) -> Option<(u64, u64)> {
    Some(match code {
        "ShiftLeft" => (0x2_0000, 0x02), "ShiftRight" => (0x2_0000, 0x04),
        "ControlLeft" => (0x4_0000, 0x01), "ControlRight" => (0x4_0000, 0x2000),
        "AltLeft" => (0x8_0000, 0x20), "AltRight" => (0x8_0000, 0x40),
        "MetaLeft" => (0x10_0000, 0x08), "MetaRight" => (0x10_0000, 0x10),
        _ => return None,
    })
}

/// Apple's ISO keyboards (German, French, British…) have the keys left of 1 and left of Z the other
/// way round from the ANSI names above, so there the two swap (as Chromium does).
fn iso_swap(vk: u16) -> u16 {
    let iso = unsafe { KBGetLayoutType(LMGetKbdType() as i16) } == 1; // kKeyboardISO
    if !iso { return vk; }
    match vk { 0x0A => 0x32, 0x32 => 0x0A, v => v }
}

/// The code for a key this Mac's keyboard sent.
fn code_of(vk: u16) -> Option<&'static str> {
    let vk = iso_swap(vk);
    // First name wins, so Insert beats the F13 that shares 0x69, as KeyCodes.fromMac does.
    TABLE.iter().find(|e| e.1 == vk).map(|e| e.0)
}

/// This Mac's key for a code.
fn vk_of(code: &str) -> Option<u16> { TABLE.iter().find(|e| e.0 == code).map(|e| iso_swap(e.1)) }

/// What a Mac keyboard's own events carry for a key: Fn for the arrows, navigation and F keys,
/// the numeric pad for the arrows and the keypad. Carbon hot keys match only with them.
fn key_flags(vk: u16) -> u64 {
    const ARROWS: [u16; 4] = [0x7B, 0x7C, 0x7D, 0x7E];
    const NAV: [u16; 6] = [0x72, 0x73, 0x74, 0x75, 0x77, 0x79];
    const FKEYS: [u16; 20] = [0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40, 0x4F, 0x50, 0x5A];
    const PAD: [u16; 18] = [0x41, 0x43, 0x45, 0x47, 0x4B, 0x4C, 0x4E, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5B, 0x5C];
    let mut f = 0;
    if ARROWS.contains(&vk) || NAV.contains(&vk) || FKEYS.contains(&vk) { f |= FLAG_FN; }
    if ARROWS.contains(&vk) || PAD.contains(&vk) { f |= FLAG_PAD; }
    f
}

// ---- clipboard ----

/// Items a password manager marks, and another Apple device's (reading that one asks the person).
const PRIVATE: &[&str] = &[
    "org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType",
    "org.nspasteboard.AutoGeneratedType", "com.agilebits.onepassword", "com.apple.is-remote-clipboard",
];

fn clip_count() -> isize {
    objc2_app_kit::NSPasteboard::generalPasteboard().changeCount()
}

/// The text on the clipboard; None: no text, or a secret.
fn read_clip() -> Option<String> {
    unsafe {
        let pb = objc2_app_kit::NSPasteboard::generalPasteboard();
        if let Some(types) = pb.types() {
            if types.iter().any(|t| PRIVATE.contains(&t.to_string().as_str())) { return None; }
        }
        pb.stringForType(objc2_app_kit::NSPasteboardTypeString).map(|s| s.to_string()).filter(|s| !s.is_empty())
    }
}

fn write_clip(t: &str) -> bool {
    unsafe {
        let pb = objc2_app_kit::NSPasteboard::generalPasteboard();
        pb.clearContents();
        pb.setString_forType(&objc2_foundation::NSString::from_str(t), objc2_app_kit::NSPasteboardTypeString)
    }
}

// ---- the rest of macOS ----

/// Windows seals these bytes for its user; here the file's own permissions do that (app.rs own_only).
pub fn seal(data: &[u8], _on: bool) -> Option<Vec<u8>> { Some(data.to_vec()) }

/// (Accessibility, Input Monitoring): what the event tap needs. The settings page shows what's missing.
pub fn permissions() -> (bool, bool) {
    // kIOHIDRequestTypeListenEvent: 0 granted, 1 denied, 2 not asked yet.
    unsafe { (AXIsProcessTrusted(), IOHIDCheckAccess(1) == 0) }
}

/// Asks for a permission, then opens System Settings at its page. The asking matters: macOS lists
/// only programs that have asked, so without it TwinDesk Lite isn't even in the list to switch on.
pub fn open_privacy(which: &str) {
    let input = which == "input";
    unsafe {
        if input {
            IOHIDRequestAccess(1); // kIOHIDRequestTypeListenEvent
        } else {
            // AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true}): the one way in.
            let (k, v) = (kAXTrustedCheckOptionPrompt, kCFBooleanTrue);
            let opts = CFDictionaryCreate(null_mut(), &k, &v, 1,
                &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
                &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void);
            AXIsProcessTrustedWithOptions(opts);
            if !opts.is_null() { CFRelease(opts); }
        }
    }
    let pane = if input { "Privacy_ListenEvent" } else { "Privacy_Accessibility" };
    let _ = quiet("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).status();
}

pub fn message(text: &str, ask: bool) -> bool {
    if crate::app::env("QUIET").is_some() { return false; }
    let buttons = if ask { r#"{"Tidak", "Ya"} default button "Ya""# } else { r#"{"OK"} default button "OK""# };
    let script = format!(
        "display dialog {} with title \"TwinDesk Lite\" buttons {buttons} with icon note",
        applescript_string(text));
    let out = quiet("/usr/bin/osascript").args(["-e", &script]).output();
    out.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("button returned:Ya"))
}

fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
}

pub fn quiet(program: &str) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.stdin(std::process::Stdio::null());
    c
}

/// Only one Lite per data folder: a lock on a file in it, held until this program ends.
pub fn only_one(name: &str) -> Option<isize> {
    let dir = crate::app::data_dir();
    let _ = std::fs::create_dir_all(&dir); // we run before App::load() makes it
    let _ = crate::app::own_only(&dir);
    let path = dir.join(format!("lock-{name}"));
    let f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path).ok()?;
    let _ = crate::app::own_only(&path);
    use std::os::fd::IntoRawFd;
    let fd = f.into_raw_fd(); // kept open on purpose: the lock lasts as long as we do
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        unsafe { libc::close(fd) };
        return None;
    }
    Some(fd as isize)
}

/// The settings page, as a tab in the person's usual browser.
pub fn browse(url: &str) {
    if crate::app::env("QUIET").is_some() { return; }
    if quiet("/usr/bin/open").arg(url).status().is_err() { message(&format!("Buka alamat ini di browser:\n{url}"), false); }
}

pub fn reveal(p: &std::path::Path) {
    if crate::app::env("QUIET").is_some() { return; }
    let _ = quiet("/usr/bin/open").arg("-R").arg(p).status();
}

pub fn downloads() -> std::path::PathBuf {
    if let Some(d) = crate::app::env("DOWNLOADS") { return d.into(); }
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_goes_both_ways() {
        for (code, _) in TABLE {
            let vk = vk_of(code).expect("a key");
            // Two codes may share a key (Insert and F13); the first name in the table wins.
            let back = code_of(vk).expect("a code");
            assert_eq!(vk_of(back), Some(vk), "{code} -> {vk:#x} -> {back}");
        }
        assert_eq!(code_of(0x24), Some("Enter"));
        assert!(vk_of("NoSuchKey").is_none());
    }

    #[test]
    fn the_pointer_at_the_right_edge_is_still_on_the_screen() {
        let screen = crate::kvm::Mon { l: 0, t: 0, r: 1440, b: 900, scale: 1.0 };
        let on = |x: i32, y: i32| x >= screen.l && x < screen.r && y >= screen.t && y < screen.b;
        assert!(on(px(1439.6), px(449.0)), "macOS's last pixel to the right");
        assert!(on(px(0.0), px(899.9)), "and the bottom left corner");
        assert_eq!((px(1439.6), px(-0.4)), (1439, -1)); // a screen to the left keeps its own pixels
    }

    #[test]
    fn modifiers_are_told_apart() {
        let (shift, left) = modifier("ShiftLeft").unwrap();
        let (also_shift, right) = modifier("ShiftRight").unwrap();
        assert_eq!(shift, also_shift);
        assert_ne!(left, right);
        assert!(modifier("KeyA").is_none());
    }

    #[test]
    fn arrows_carry_fn_and_the_pad() {
        assert_eq!(key_flags(0x7E), FLAG_FN | FLAG_PAD); // ArrowUp
        assert_eq!(key_flags(0x7A), FLAG_FN); // F1
        assert_eq!(key_flags(0x00), 0); // KeyA
    }

    #[test]
    fn applescript_text_is_quoted() {
        assert_eq!(applescript_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }
}
