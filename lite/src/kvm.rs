// TwinDesk Lite. GPL-3.0. Follows windows/kvm.js and windows-helper/src/Capture.cs of TwinDesk.
//! Who has the mouse and keyboard, and when they cross. No OS calls here: everything goes through
//! `Os`, so the rules are tested without moving anybody's pointer.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const ACCEPT_MS: u64 = 1000; // no kvm.accept by then: the input comes home
const RESISTANCE: f64 = 120.0; // px pushed through the edge before crossing
const DWELL_MS: u64 = 150; // ... and for at least this long: a quick flick doesn't cross
const COOLDOWN_MS: u64 = 250;
const GUARD_MS: u64 = 500;
const GUARD_PX: f64 = 8.0;
const LOCAL_PX: f64 = 6.0; // our own mouse moved this much while driven: it takes this computer back
const LOCAL_GRACE_MS: u64 = 300;
const DOUBLE_TAP_MS: u64 = 400;
const HOTKEY: &str = "AltRight";

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side { Left, Right, Top, Bottom }

impl Side {
    pub fn parse(s: &str) -> Option<Side> {
        Some(match s { "left" => Side::Left, "right" => Side::Right, "top" => Side::Top, "bottom" => Side::Bottom, _ => return None })
    }
    pub fn name(self) -> &'static str {
        match self { Side::Left => "left", Side::Right => "right", Side::Top => "top", Side::Bottom => "bottom" }
    }
    pub fn opposite(self) -> Side {
        match self { Side::Left => Side::Right, Side::Right => Side::Left, Side::Top => Side::Bottom, Side::Bottom => Side::Top }
    }
    fn outward(self, dx: f64, dy: f64) -> f64 {
        match self { Side::Left => -dx, Side::Right => dx, Side::Top => -dy, Side::Bottom => dy }
    }
    fn vertical(self) -> bool { matches!(self, Side::Left | Side::Right) }
}

/// A monitor in physical pixels; right and bottom are exclusive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mon { pub l: i32, pub t: i32, pub r: i32, pub b: i32, pub scale: f64 }

impl Mon {
    fn has(&self, x: i32, y: i32) -> bool { x >= self.l && x < self.r && y >= self.t && y < self.b }
    fn outer(&self, s: Side) -> i32 { match s { Side::Left => -self.l, Side::Right => self.r, Side::Top => -self.t, Side::Bottom => self.b } }
}

fn bounds(m: &[Mon]) -> (i32, i32, i32, i32) {
    m.iter().fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |a, m| (a.0.min(m.l), a.1.min(m.t), a.2.max(m.r), a.3.max(m.b)))
}

fn on_outer_edge(ms: &[Mon], x: i32, y: i32, s: Side) -> bool {
    let Some(m) = ms.iter().find(|m| m.has(x, y)) else { return false };
    let any = |x, y| ms.iter().any(|m| m.has(x, y));
    match s {
        Side::Left => x <= m.l + 1 && !any(m.l - 1, y),
        Side::Right => x >= m.r - 2 && !any(m.r, y),
        Side::Top => y <= m.t + 1 && !any(x, m.t - 1),
        Side::Bottom => y >= m.b - 2 && !any(x, m.b),
    }
}

/// 0..1 along a side, on the box around all monitors.
fn offset(ms: &[Mon], x: i32, y: i32, s: Side) -> f64 {
    if ms.is_empty() { return 0.5; }
    let (l, t, r, b) = bounds(ms);
    let v = if s.vertical() { (y - t) as f64 / (b - t - 1).max(1) as f64 } else { (x - l) as f64 / (r - l - 1).max(1) as f64 };
    v.clamp(0.0, 1.0)
}

/// A point just inside the outer edge of `s` at `off`.
fn edge_point(ms: &[Mon], s: Side, off: f64) -> (i32, i32) {
    if ms.is_empty() { return (0, 0); }
    let (l, t, r, b) = bounds(ms);
    let along = if s.vertical() { t + (off * (b - t - 1) as f64).round() as i32 } else { l + (off * (r - l - 1) as f64).round() as i32 };
    let span = |m: &Mon| if s.vertical() { (m.t, m.b - 1) } else { (m.l, m.r - 1) };
    let m = ms.iter().min_by_key(|m| {
        let (lo, hi) = span(m);
        ((lo - along).max(along - hi).max(0), -(m.outer(s) as i64))
    }).unwrap();
    let (lo, hi) = span(m);
    let a = along.clamp(lo, hi);
    match s { Side::Left => (m.l + 2, a), Side::Right => (m.r - 3, a), Side::Top => (a, m.t + 2), Side::Bottom => (a, m.b - 3) }
}

fn clamp_to(ms: &[Mon], x: i32, y: i32) -> (i32, i32) {
    if ms.is_empty() || ms.iter().any(|m| m.has(x, y)) { return (x, y); }
    ms.iter().map(|m| (x.clamp(m.l, m.r - 1), y.clamp(m.t, m.b - 1)))
        .min_by_key(|p| { let (dx, dy) = ((p.0 - x) as i64, (p.1 - y) as i64); dx * dx + dy * dy }).unwrap()
}

pub trait Os {
    fn now(&self) -> u64;
    fn send(&mut self, m: Value);
    fn monitors(&self) -> Vec<Mon>;
    fn cursor(&self) -> (i32, i32);
    /// Put the pointer somewhere (coming home, landing).
    fn warp(&mut self, x: i32, y: i32);
    /// Our own mouse and keyboard go to the other computer: hide and park the pointer, or bring it back.
    fn capture(&mut self, on: bool, back: (i32, i32));
    /// The crossing animation: the pointer leaves or arrives at `at`, through `side` if it went over an edge.
    fn flash(&mut self, at: (i32, i32), side: Option<Side>, leaving: bool);
    fn button(&mut self, b: u8, down: bool);
    fn wheel(&mut self, dx: f64, dy: f64, pixel: bool);
    fn key(&mut self, code: &str, down: bool);
    /// The mode or the note changed: for the settings page.
    fn changed(&mut self, mode: Mode, note: &str);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode { Home, Driving, Driven }

#[derive(Default)]
struct Push { sum: f64, last: u64, since: u64 }

impl Push {
    fn feed(&mut self, out: f64, now: u64) -> bool {
        if now.saturating_sub(self.last) > 300 { self.sum = 0.0; }
        if self.sum == 0.0 { self.since = now; }
        self.last = now;
        self.sum += out;
        self.sum >= RESISTANCE && now - self.since >= DWELL_MS
    }
}

pub struct Kvm {
    pub mode: Mode,
    side: Option<Side>, // where the other computer is
    on: bool,           // sharing on here
    linked: bool,       // ... and not switched off by the other side for now
    connected: bool,
    swap: bool, // Ctrl <-> Cmd: the other computer is a Mac and we aren't (or the reverse)
    route: u64,
    peer_route: u64,
    accept_by: Option<u64>,
    saved: (i32, i32),
    push: Push,
    arrival: Option<(Side, u64, f64)>,
    local: (u64, u64, f64), // driven since, last own move, how far
    frac: (f64, f64),
    keys_in: HashSet<String>, // held here for the other computer
    buttons_in: HashSet<u8>,
    keys_out: HashSet<String>, // held over there by our keyboard
    buttons_out: HashSet<u8>,
    keys_here: HashSet<String>, // pressed at home, so released at home too
    swallow: HashMap<String, u64>, // still held when the input came home: their release stays unseen
    swallow_buttons: HashSet<u8>,
    hot_down: bool,
    hot_tap: Option<u64>,
    hot_pending: bool,
}

impl Kvm {
    pub fn new(side: Option<Side>, on: bool) -> Kvm {
        Kvm {
            mode: Mode::Home, side, on, linked: true, connected: false, swap: false, route: 0, peer_route: 0, accept_by: None,
            saved: (0, 0), push: Push::default(), arrival: None, local: (0, 0, 0.0), frac: (0.0, 0.0),
            keys_in: HashSet::new(), buttons_in: HashSet::new(), keys_out: HashSet::new(), buttons_out: HashSet::new(),
            keys_here: HashSet::new(), swallow: HashMap::new(), swallow_buttons: HashSet::new(),
            hot_down: false, hot_tap: None, hot_pending: false,
        }
    }

    pub fn driving(&self) -> bool { self.mode == Mode::Driving }

    pub fn connected(&mut self, os: &mut dyn Os, swap: bool) {
        self.closed(os);
        self.connected = true;
        self.linked = true;
        self.swap = swap;
        self.route = 0;
        self.peer_route = 0;
    }

    pub fn closed(&mut self, os: &mut dyn Os) {
        self.connected = false;
        match self.mode {
            Mode::Driving => self.come_home(os, None, "Koneksi terputus"),
            Mode::Driven => self.driven_end(os, "Koneksi terputus"),
            Mode::Home => {}
        }
    }

    pub fn configure(&mut self, os: &mut dyn Os, side: Option<Side>, on: bool) {
        if !on || side != self.side { self.home(os, ""); }
        if on && !self.on { self.linked = true; }
        self.side = side;
        self.on = on;
    }

    /// Everything home, by the user's choice.
    pub fn home(&mut self, os: &mut dyn Os, note: &str) {
        match self.mode {
            Mode::Driving => {
                self.route += 1;
                os.send(json!({"t": "kvm.release", "route": self.route}));
                self.come_home(os, None, note);
            }
            Mode::Driven => self.send_home(os, None, note),
            Mode::Home => {}
        }
    }

    pub fn tick(&mut self, os: &mut dyn Os, silent_ms: u64) {
        if self.accept_by.is_some_and(|t| os.now() > t) {
            os.send(json!({"t": "kvm.release", "route": self.route + 1}));
            self.route += 1;
            self.come_home(os, None, "Komputer lain tidak menjawab");
        } else if self.mode != Mode::Home && silent_ms > 2000 {
            // The link may only have hiccupped: tell the other side as well.
            self.home(os, "Komputer lain berhenti menjawab");
        }
    }

    // ---- our own input ----

    /// Raw motion of our own mouse while it isn't captured. `buttons`: any button is held.
    pub fn local_move(&mut self, os: &mut dyn Os, dx: f64, dy: f64, buttons: bool) {
        let now = os.now();
        match self.mode {
            Mode::Driving => {}
            Mode::Driven => {
                if now - self.local.0 < LOCAL_GRACE_MS { return; }
                if now - self.local.1 > 300 { self.local.2 = 0.0; }
                self.local.1 = now;
                self.local.2 += dx.abs() + dy.abs();
                if self.local.2 >= LOCAL_PX { self.send_home(os, None, ""); }
            }
            Mode::Home => {
                let Some(side) = self.side.filter(|_| self.connected && self.on && self.linked && !buttons) else { self.push.sum = 0.0; return };
                let (x, y) = os.cursor();
                if let Some(off) = self.pushed(os, side, x, y, dx, dy) { self.take(os, side, off); }
            }
        }
    }

    /// A click of our own while driven takes this computer back.
    pub fn local_click(&mut self, os: &mut dyn Os) {
        if self.mode == Mode::Driven && os.now() - self.local.0 >= LOCAL_GRACE_MS { self.send_home(os, None, ""); }
    }

    pub fn drive_move(&mut self, os: &mut dyn Os, dx: f64, dy: f64) {
        let r = |v: f64| (v * 100.0).round() / 100.0;
        os.send(json!({"t": "k.mm", "dx": r(dx), "dy": r(dy)}));
    }

    /// A button of our mouse. True: it isn't for this computer.
    pub fn on_button(&mut self, os: &mut dyn Os, b: u8, down: bool) -> bool {
        if !down && self.swallow_buttons.remove(&b) { return true; }
        if self.mode != Mode::Driving {
            if down { self.local_click(os); }
            return false;
        }
        if down { self.flush_hotkey(os); self.buttons_out.insert(b); }
        else if !self.buttons_out.remove(&b) { return false; } // pressed here before crossing
        os.send(json!({"t": if down { "k.md" } else { "k.mu" }, "b": b}));
        true
    }

    pub fn on_wheel(&mut self, os: &mut dyn Os, dx: f64, dy: f64) -> bool {
        if self.mode != Mode::Driving { return false; }
        os.send(json!({"t": "k.wh", "dx": dx, "dy": dy, "mode": "line"}));
        true
    }

    /// A key of our keyboard. True: it isn't for this computer.
    pub fn on_key(&mut self, os: &mut dyn Os, code: &str, down: bool) -> bool {
        let now = os.now();
        let tapped_twice = self.hotkey(code, down, now);
        let driving = self.mode == Mode::Driving;
        if !driving {
            if let Some(last) = self.swallow.get_mut(code) {
                // Its repeats and its release stay unseen; a press long after is a new one.
                if !down { self.swallow.remove(code); return true; }
                if now - *last < 1500 { *last = now; return true; }
                self.swallow.remove(code);
            }
            if down { self.keys_here.insert(code.into()); } else { self.keys_here.remove(code); }
            if tapped_twice { self.home(os, ""); }
            return false;
        }
        if self.keys_here.contains(code) {
            if down { return true; }
            self.keys_here.remove(code);
            return false;
        }
        if code == HOTKEY {
            // A plain tap never goes over; held for a shortcut it does (flush_hotkey).
            if down { if !self.keys_out.contains(code) { self.hot_pending = true; } }
            else if self.keys_out.remove(code) { os.send(json!({"t": "k.ku", "code": code})); }
            else { self.hot_pending = false; }
            if tapped_twice { self.home(os, ""); }
            return true;
        }
        if down { self.flush_hotkey(os); self.keys_out.insert(code.into()); } else { self.keys_out.remove(code); }
        os.send(json!({"t": if down { "k.kd" } else { "k.ku" }, "code": code}));
        true
    }

    fn flush_hotkey(&mut self, os: &mut dyn Os) {
        if !std::mem::take(&mut self.hot_pending) { return; }
        self.keys_out.insert(HOTKEY.into());
        os.send(json!({"t": "k.kd", "code": HOTKEY}));
    }

    fn hotkey(&mut self, code: &str, down: bool, now: u64) -> bool {
        if code != HOTKEY { if down { self.hot_tap = None; self.hot_down = false; } return false; }
        if down { self.hot_down = true; return false; }
        if !std::mem::take(&mut self.hot_down) { return false; }
        if self.hot_tap.take().is_some_and(|t| now - t <= DOUBLE_TAP_MS) { return true; }
        self.hot_tap = Some(now);
        false
    }

    // ---- crossing ----

    /// A push at (x, y) towards `side`: Some(offset) once it goes through.
    fn pushed(&mut self, os: &mut dyn Os, side: Side, x: i32, y: i32, dx: f64, dy: f64) -> Option<f64> {
        let (now, out) = (os.now(), side.outward(dx, dy));
        if let Some((s, at, inward)) = &mut self.arrival {
            if *s == side {
                if out < 0.0 { *inward -= out; }
                let age = now - *at;
                if (out > 0.0 && age < COOLDOWN_MS) || (*inward < GUARD_PX && age < GUARD_MS) { self.push.sum = 0.0; return None; }
            }
            if out > 0.0 { self.arrival = None; }
        }
        let ms = os.monitors();
        if out <= 0.0 || !on_outer_edge(&ms, x, y, side) { self.push.sum = 0.0; return None; }
        if !self.push.feed(out, now) { return None; }
        self.push.sum = 0.0;
        Some(offset(&ms, x, y, side))
    }

    fn take(&mut self, os: &mut dyn Os, side: Side, off: f64) {
        self.saved = os.cursor();
        self.route += 1;
        self.accept_by = Some(os.now() + ACCEPT_MS);
        self.hot_pending = false;
        self.mode = Mode::Driving;
        os.capture(true, self.saved);
        os.flash(self.saved, Some(side), true);
        os.send(json!({"t": "kvm.take", "route": self.route, "side": side.opposite().name(), "offset": (off * 1e4).round() / 1e4, "mouse": true, "keyboard": true}));
        os.changed(self.mode, "");
    }

    fn come_home(&mut self, os: &mut dyn Os, off: Option<f64>, note: &str) {
        let now = os.now();
        self.accept_by = None;
        self.hot_pending = false;
        for k in self.keys_out.drain() { self.swallow.insert(k, now); }
        self.swallow_buttons.extend(self.buttons_out.drain());
        let back = match (off, self.side) { (Some(o), Some(s)) => edge_point(&os.monitors(), s, o.clamp(0.0, 1.0)), _ => self.saved };
        self.mode = Mode::Home;
        self.arrived(now);
        os.capture(false, back);
        os.flash(back, self.side.filter(|s| off.is_some() || on_outer_edge(&os.monitors(), back.0, back.1, *s)), false);
        os.changed(self.mode, note);
    }

    fn arrived(&mut self, now: u64) {
        self.push = Push::default();
        self.arrival = self.side.map(|s| (s, now, 0.0));
    }

    fn send_home(&mut self, os: &mut dyn Os, off: Option<f64>, note: &str) {
        let mut m = json!({"t": "kvm.home", "route": self.peer_route});
        if let Some(o) = off {
            m["offset"] = json!((o * 1e4).round() / 1e4);
            os.flash(os.cursor(), self.side, true);
        }
        os.send(m);
        self.driven_end(os, note);
    }

    fn driven_end(&mut self, os: &mut dyn Os, note: &str) {
        self.release_in(os);
        self.mode = Mode::Home;
        self.arrived(os.now());
        os.changed(self.mode, note);
    }

    fn release_in(&mut self, os: &mut dyn Os) {
        for k in std::mem::take(&mut self.keys_in) { os.key(&k, false); }
        for b in std::mem::take(&mut self.buttons_in) { os.button(b, false); }
        self.frac = (0.0, 0.0);
    }

    // ---- the other computer ----

    pub fn on_net(&mut self, os: &mut dyn Os, m: &Value) {
        let num = |k: &str| m[k].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0);
        let route = m["route"].as_u64().unwrap_or(0);
        match m["t"].as_str().unwrap_or("") {
            "kvm.take" => self.on_take(os, m, route),
            "kvm.accept" if self.mode == Mode::Driving && route == self.route => self.accept_by = None,
            "kvm.refuse" if self.mode == Mode::Driving && route == self.route =>
                self.come_home(os, None, if m["why"] == "busy" { "Komputer lain sedang memakai komputer ini" } else { "Komputer lain belum mengizinkan mouse dan keyboard" }),
            "kvm.home" if self.mode == Mode::Driving && route == self.route => self.come_home(os, m["offset"].as_f64(), ""),
            "kvm.release" if self.mode == Mode::Driven && route >= self.peer_route => self.driven_end(os, ""),
            "kvm.link" => {
                let on = m["on"] != json!(false);
                if !on { self.home(os, "Dimatikan dari komputer lain"); }
                self.linked = on;
            }
            "k.mm" if self.mode == Mode::Driven => self.inject_move(os, num("dx"), num("dy")),
            t @ ("k.md" | "k.mu") if self.mode == Mode::Driven => {
                let Some(b) = m["b"].as_u64().filter(|b| *b < 5) else { return };
                let (b, down) = (b as u8, t == "k.md");
                if down { self.buttons_in.insert(b); } else if !self.buttons_in.remove(&b) { return; }
                os.button(b, down);
            }
            "k.wh" if self.mode == Mode::Driven => os.wheel(num("dx").clamp(-1e4, 1e4), num("dy").clamp(-1e4, 1e4), m["mode"] == "pixel"),
            t @ ("k.kd" | "k.ku") if self.mode == Mode::Driven => {
                let Some(code) = m["code"].as_str() else { return };
                let code = if self.swap { swap_key(code) } else { code };
                let down = t == "k.kd";
                if down { self.keys_in.insert(code.into()); } else { self.keys_in.remove(code); }
                os.key(code, down);
            }
            _ => {}
        }
    }

    fn on_take(&mut self, os: &mut dyn Os, m: &Value, route: u64) {
        if self.mode == Mode::Driving || !self.on || !self.linked {
            let why = if self.mode == Mode::Driving { "busy" } else { "not_allowed" };
            return os.send(json!({"t": "kvm.refuse", "route": route, "why": why}));
        }
        if self.mode == Mode::Driven {
            if route <= self.peer_route { return; }
            self.release_in(os);
        }
        self.peer_route = route;
        self.mode = Mode::Driven;
        let now = os.now();
        self.local = (now, now, 0.0);
        self.push = Push::default();
        os.send(json!({"t": "kvm.accept", "route": route}));
        if m["mouse"] != json!(false) {
            if let Some(s) = m["side"].as_str().and_then(Side::parse) {
                let (x, y) = edge_point(&os.monitors(), s, m["offset"].as_f64().unwrap_or(0.5).clamp(0.0, 1.0));
                os.warp(x, y);
                os.flash((x, y), Some(s), false);
                self.arrival = Some((s, now, 0.0));
            }
        }
        os.changed(self.mode, "");
    }

    fn inject_move(&mut self, os: &mut dyn Os, dx: f64, dy: f64) {
        let (dx, dy) = (dx.clamp(-1e5, 1e5), dy.clamp(-1e5, 1e5));
        let ms = os.monitors();
        let (cx, cy) = os.cursor();
        let scale = ms.iter().find(|m| m.has(cx, cy)).map_or(1.0, |m| m.scale);
        let (tx, ty) = (cx as f64 + self.frac.0 + dx * scale, cy as f64 + self.frac.1 + dy * scale);
        let want = (tx.round() as i32, ty.round() as i32);
        let p = clamp_to(&ms, want.0, want.1);
        self.frac = if p == want { (tx - want.0 as f64, ty - want.1 as f64) } else { (0.0, 0.0) };
        if p != (cx, cy) { os.warp(p.0, p.1); }
        // The other computer's hand pushes through the edge it came from: the input goes home.
        if let Some(side) = self.side.filter(|_| self.buttons_in.is_empty()) {
            if let Some(off) = self.pushed(os, side, p.0, p.1, dx, dy) { self.send_home(os, Some(off), ""); }
        }
    }
}

fn swap_key(code: &str) -> &str {
    match code {
        "ControlLeft" => "MetaLeft", "ControlRight" => "MetaRight", "MetaLeft" => "ControlLeft", "MetaRight" => "ControlRight", c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake { t: u64, at: (i32, i32), ms: Vec<Mon>, sent: Vec<Value>, did: Vec<String>, flashed: Vec<(Option<Side>, bool)>, note: String }
    impl Os for Fake {
        fn now(&self) -> u64 { self.t }
        fn send(&mut self, m: Value) { self.sent.push(m) }
        fn monitors(&self) -> Vec<Mon> { self.ms.clone() }
        fn cursor(&self) -> (i32, i32) { self.at }
        fn warp(&mut self, x: i32, y: i32) { self.at = (x, y) }
        fn capture(&mut self, on: bool, back: (i32, i32)) { self.did.push(format!("capture {on}")); if !on { self.at = back } }
        fn flash(&mut self, _: (i32, i32), s: Option<Side>, l: bool) { self.flashed.push((s, l)) }
        fn button(&mut self, b: u8, d: bool) { self.did.push(format!("b{b} {d}")) }
        fn wheel(&mut self, dx: f64, dy: f64, _: bool) { self.did.push(format!("w {dx} {dy}")) }
        fn key(&mut self, c: &str, d: bool) { self.did.push(format!("{c} {d}")) }
        fn changed(&mut self, _: Mode, n: &str) { self.note = n.into() }
    }
    const HD: Mon = Mon { l: 0, t: 0, r: 1920, b: 1080, scale: 1.0 };
    fn setup(ms: Vec<Mon>) -> (Kvm, Fake) {
        let mut k = Kvm::new(Some(Side::Right), true);
        let mut o = Fake { t: 10_000, at: (500, 500), ms, sent: vec![], did: vec![], flashed: vec![], note: String::new() };
        k.connected(&mut o, false);
        (k, o)
    }
    fn shove(k: &mut Kvm, o: &mut Fake, dx: f64, n: usize) { for _ in 0..n { o.t += 20; k.local_move(o, dx, 0.0, false); } }
    fn drive() -> (Kvm, Fake) {
        let (mut k, mut o) = setup(vec![HD]);
        o.at = (1919, 540);
        shove(&mut k, &mut o, 20.0, 12);
        assert_eq!(k.mode, Mode::Driving);
        (k, o)
    }
    fn driven() -> (Kvm, Fake) {
        let (mut k, mut o) = setup(vec![HD]);
        k.on_net(&mut o, &json!({"t":"kvm.take","route":4,"side":"right","offset":0.5}));
        assert_eq!(k.mode, Mode::Driven);
        (k, o)
    }

    #[test]
    fn crosses_only_after_a_real_push() {
        let (mut k, mut o) = setup(vec![HD]);
        o.at = (1919, 540);
        o.t += 20;
        k.local_move(&mut o, 900.0, 0.0, false); // a flick into the edge
        assert_eq!(k.mode, Mode::Home);
        o.t += 1000;
        shove(&mut k, &mut o, 20.0, 12);
        let m = o.sent.last().unwrap();
        assert_eq!((m["t"].as_str(), m["side"].as_str(), m["route"].as_u64()), (Some("kvm.take"), Some("left"), Some(1)));
        assert!((m["offset"].as_f64().unwrap() - 0.5).abs() < 0.01);
    }

    #[test]
    fn no_crossing_mid_drag_off_or_between_monitors() {
        let (mut k, mut o) = setup(vec![HD, Mon { l: 1920, r: 3840, ..HD }]);
        o.at = (1919, 540);
        shove(&mut k, &mut o, 20.0, 20);
        assert_eq!(k.mode, Mode::Home, "another monitor continues there");
        o.at = (3839, 540);
        for _ in 0..20 { o.t += 20; k.local_move(&mut o, 20.0, 0.0, true); }
        assert_eq!(k.mode, Mode::Home, "a button is held");
        k.configure(&mut o, Some(Side::Right), false);
        shove(&mut k, &mut o, 20.0, 20);
        assert_eq!(k.mode, Mode::Home, "switched off");
    }

    #[test]
    fn comes_home_when_nobody_answers_or_refuses() {
        let (mut k, mut o) = drive();
        o.t += 1100;
        k.tick(&mut o, 0);
        assert_eq!((k.mode, o.at), (Mode::Home, (1919, 540)));
        let (mut k, mut o) = drive();
        k.on_net(&mut o, &json!({"t":"kvm.refuse","route":1,"why":"not_allowed"}));
        assert_eq!(k.mode, Mode::Home);
        assert!(!o.note.is_empty());
        let (mut k, mut o) = drive();
        k.on_net(&mut o, &json!({"t":"kvm.accept","route":1}));
        o.t += 5000;
        k.tick(&mut o, 100);
        assert_eq!(k.mode, Mode::Driving);
        k.tick(&mut o, 2500);
        assert_eq!(k.mode, Mode::Home, "silent link");
        let (mut k, mut o) = drive();
        k.closed(&mut o);
        assert_eq!((k.mode, o.did.last().unwrap().as_str()), (Mode::Home, "capture false"));
    }

    #[test]
    fn returns_at_the_edge_and_does_not_bounce() {
        let (mut k, mut o) = drive();
        k.on_net(&mut o, &json!({"t":"kvm.home","route":1,"offset":0.25}));
        assert_eq!(k.mode, Mode::Home);
        assert_eq!(o.at, (1917, 270));
        assert_eq!(o.flashed, [(Some(Side::Right), true), (Some(Side::Right), false)]);
        o.at = (1919, 270);
        shove(&mut k, &mut o, 30.0, 10); // 200 ms after landing
        assert_eq!(k.mode, Mode::Home);
        shove(&mut k, &mut o, 30.0, 40);
        assert_eq!(k.mode, Mode::Driving);
    }

    #[test]
    fn keys_never_stick_on_either_side() {
        let (mut k, mut o) = setup(vec![HD]);
        assert!(!k.on_key(&mut o, "ShiftLeft", true)); // held here while crossing
        o.at = (1919, 540);
        shove(&mut k, &mut o, 20.0, 12);
        assert!(k.on_key(&mut o, "ShiftLeft", true), "its repeat goes nowhere");
        assert!(!k.on_key(&mut o, "ShiftLeft", false), "its release stays here");
        assert!(!o.sent.iter().any(|m| m["code"] == "ShiftLeft"));
        assert!(k.on_key(&mut o, "KeyA", true));
        k.home(&mut o, "");
        assert!(k.on_key(&mut o, "KeyA", true), "still held from over there");
        assert!(k.on_key(&mut o, "KeyA", false));
        assert!(!k.on_key(&mut o, "KeyA", true), "a new press is ours");
        let (mut k, mut o) = driven();
        k.on_net(&mut o, &json!({"t":"k.kd","code":"KeyB"}));
        k.on_net(&mut o, &json!({"t":"k.md","b":0}));
        k.closed(&mut o);
        assert!(o.did.contains(&"KeyB false".into()) && o.did.contains(&"b0 false".into()));
    }

    #[test]
    fn double_tap_brings_it_home_and_a_tap_is_not_sent() {
        let (mut k, mut o) = drive();
        let n = o.sent.len();
        for _ in 0..2 { o.t += 60; k.on_key(&mut o, HOTKEY, true); o.t += 60; assert!(k.on_key(&mut o, HOTKEY, false)); }
        assert_eq!(k.mode, Mode::Home);
        assert_eq!(o.sent[n..].iter().map(|m| m["t"].as_str().unwrap()).collect::<Vec<_>>(), ["kvm.release"]);
        let (mut k, mut o) = drive();
        k.on_key(&mut o, HOTKEY, true);
        k.on_key(&mut o, "KeyE", true); // AltGr+E is a shortcut: both go
        let codes: Vec<_> = o.sent.iter().filter(|m| m["t"] == "k.kd").map(|m| m["code"].as_str().unwrap()).collect();
        assert_eq!(codes, [HOTKEY, "KeyE"]);
    }

    #[test]
    fn driven_moves_swaps_and_goes_home() {
        let (mut k, mut o) = driven();
        assert_eq!(o.at, (1917, 540));
        k.on_net(&mut o, &json!({"t":"k.mm","dx":-100.4,"dy":10}));
        k.on_net(&mut o, &json!({"t":"k.mm","dx":-0.4,"dy":0}));
        assert_eq!(o.at, (1816, 550), "fractions add up");
        k.swap = true;
        k.on_net(&mut o, &json!({"t":"k.kd","code":"MetaLeft"}));
        assert_eq!(o.did.last().unwrap(), "ControlLeft true");
        for _ in 0..40 { o.t += 20; k.on_net(&mut o, &json!({"t":"k.mm","dx":20,"dy":0})); }
        assert_eq!(k.mode, Mode::Home);
        let m = o.sent.last().unwrap();
        assert_eq!((m["t"].as_str(), m["route"].as_u64()), (Some("kvm.home"), Some(4)));
        assert!(m["offset"].is_number());
        assert_eq!(o.flashed, [(Some(Side::Right), false), (Some(Side::Right), true)]);
    }

    #[test]
    fn our_own_mouse_takes_the_computer_back() {
        let (mut k, mut o) = driven();
        k.local_move(&mut o, 50.0, 0.0, false);
        assert_eq!(k.mode, Mode::Driven, "just arrived");
        o.t += 400;
        k.local_move(&mut o, 10.0, 0.0, false);
        assert_eq!(k.mode, Mode::Home);
        assert!(o.sent.last().unwrap()["offset"].is_null());
    }

    #[test]
    fn refuses_when_off_and_ignores_strays() {
        let (mut k, mut o) = setup(vec![HD]);
        k.on_net(&mut o, &json!({"t":"k.kd","code":"KeyA"}));
        assert!(o.did.is_empty(), "input without a take is ignored");
        k.on_net(&mut o, &json!({"t":"kvm.link","on":false}));
        k.on_net(&mut o, &json!({"t":"kvm.take","route":1,"side":"right","offset":0.5}));
        assert_eq!(o.sent.last().unwrap()["why"], "not_allowed");
    }

    #[test]
    fn geometry_matches_twindesk() {
        let ms = [HD, Mon { l: 1920, t: 200, r: 3200, b: 1224, scale: 1.0 }];
        assert_eq!(edge_point(&ms, Side::Right, 0.0), (1917, 0));
        assert_eq!(edge_point(&ms, Side::Right, 1.0), (3197, 1223));
        assert_eq!(edge_point(&ms, Side::Left, 0.5), (2, 612));
        assert!(on_outer_edge(&ms, 1919, 100, Side::Right) && !on_outer_edge(&ms, 1919, 300, Side::Right));
        assert_eq!(clamp_to(&ms, 5000, 700), (3199, 700));
    }
}
