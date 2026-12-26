// TwinDesk Lite. GPL-3.0. The look of windows-helper/src/Flash.cs of TwinDesk.
//! The crossing animation: a glow along the edge the pointer goes through, and a ring where it leaves (closing in)
//! or arrives (spreading out). On a thread of its own, so drawing never holds up the mouse; between crossings it
//! only waits, without a window. Not shown when Windows' animation effects are off.
use crate::kvm::{Mon, Side};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmFlush, DwmGetColorizationColor};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const SECONDS: f64 = 0.72;

pub struct Flash { pub at: (i32, i32), pub side: Option<Side>, pub leaving: bool, pub mon: Mon }

pub fn start() -> Sender<Flash> {
    let (tx, rx) = channel();
    std::thread::spawn(move || unsafe {
        let class = crate::win::wide("TwinDeskLiteFlash");
        let mut c: WNDCLASSW = zeroed();
        c.lpfnWndProc = Some(DefWindowProcW);
        c.hInstance = GetModuleHandleW(null());
        c.lpszClassName = class.as_ptr();
        RegisterClassW(&c);
        let mut next = rx.recv().ok();
        while let Some(f) = next { next = play(&class, f, &rx).or_else(|| rx.recv().ok()); }
    });
    tx
}

/// Plays one; Some: the pointer crossed again meanwhile, that one instead.
unsafe fn play(class: &[u16], f: Flash, rx: &Receiver<Flash>) -> Option<Flash> {
    let mut on: BOOL = 1;
    SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut _ as _, 0);
    if on == 0 { return None; }
    let (mut argb, mut opaque) = (0u32, 0);
    let rgb = if DwmGetColorizationColor(&mut argb, &mut opaque) == 0 { argb & 0xFF_FFFF } else { 0x0078D7 };
    let half = (200.0 * f.mon.scale) as i32;
    let (l, t) = ((f.at.0 - half).max(f.mon.l), (f.at.1 - half).max(f.mon.t));
    let (w, h) = ((f.at.0 + half).min(f.mon.r) - l, (f.at.1 + half).min(f.mon.b) - t);
    if w <= 0 || h <= 0 { return None; }

    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..zeroed() };
    let mut bits = null_mut();
    let bmp = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() { return None; }
    let dc = CreateCompatibleDC(null_mut());
    let old = SelectObject(dc, bmp as _);
    // Clicks go through it, it is never activated, and it isn't in recordings or shared screens.
    let hwnd = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, class.as_ptr(), null(), WS_POPUP, l, t, w, h, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
    let art = Art { w, h, at: ((f.at.0 - l) as f64, (f.at.1 - t) as f64), side: f.side, leaving: f.leaving, k: f.mon.scale, rgb };
    let (start, mut shown, mut next) = (Instant::now(), false, None);
    loop {
        let s = start.elapsed().as_secs_f64();
        if s > SECONDS { break; }
        if let Ok(n) = rx.try_recv() { next = Some(n); break; }
        art.draw(px, s);
        let (dst, size, src) = (POINT { x: l, y: t }, SIZE { cx: w, cy: h }, POINT { x: 0, y: 0 });
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        UpdateLayeredWindow(hwnd, null_mut(), &dst, &size, dc, &src, 0, &blend, ULW_ALPHA);
        if !shown { ShowWindow(hwnd, SW_SHOWNOACTIVATE); shown = true; }
        let mut m: MSG = zeroed();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 { DispatchMessageW(&m); }
        let before = Instant::now();
        DwmFlush(); // the screen's own pace
        if before.elapsed() < Duration::from_millis(4) { std::thread::sleep(Duration::from_millis(8)); }
    }
    DestroyWindow(hwnd);
    SelectObject(dc, old);
    DeleteDC(dc);
    DeleteObject(bmp as _);
    next
}

/// One picture of it, w × h px; `at`: the pointer in it, k: the monitor's scale.
struct Art { w: i32, h: i32, at: (f64, f64), side: Option<Side>, leaving: bool, k: f64, rgb: u32 }

impl Art {
    fn draw(&self, px: &mut [u32], t: f64) {
        px.fill(0);
        // In over 0.14 s, out by 0.7 s; strong at the edge, a soft bell along it, 180 px each way.
        let a = if t < 0.14 { t / 0.14 } else { (1.0 - (t - 0.35) / 0.35).clamp(0.0, 1.0) };
        let (len, thick) = (180.0 * self.k, 26.0 * self.k);
        if let Some(side) = self.side.filter(|_| a > 0.0) {
            let deep = thick.ceil() as i32;
            let (x, y) = match side { Side::Left => (0..deep, 0..self.h), Side::Right => (self.w - deep..self.w, 0..self.h), Side::Top => (0..self.w, 0..deep), Side::Bottom => (0..self.w, self.h - deep..self.h) };
            for y in y.start.max(0)..y.end.min(self.h) {
                for x in x.start.max(0)..x.end.min(self.w) {
                    let (across, along) = match side {
                        Side::Left => (x, y as f64 - self.at.1), Side::Right => (self.w - 1 - x, y as f64 - self.at.1),
                        Side::Top => (y, x as f64 - self.at.0), Side::Bottom => (self.h - 1 - y, x as f64 - self.at.0),
                    };
                    let v = 0.85 * (1.0 - across as f64 / thick).max(0.0).powi(2) * (1.0 - (along / len).powi(2)).max(0.0);
                    self.put(px, x, y, v * a);
                }
            }
        }
        // Leaving: from 44 to 6 px in 0.4 s. Arriving: from 6 to 56 px in 0.55 s.
        let d = if self.leaving { 0.4 } else { 0.55 };
        if t >= d { return; }
        let q = t / d;
        let e = 1.0 - (1.0 - q).powi(3);
        let r = self.k * if self.leaving { 44.0 - 38.0 * e } else { 6.0 + 50.0 * e };
        let a = 0.9 * if self.leaving { 0.35 + 0.65 * (1.0 - q * q) } else { 1.0 - q };
        let half = 1.5 * self.k;
        let reach = (r + half + 1.0).ceil();
        for y in ((self.at.1 - reach) as i32).max(0)..((self.at.1 + reach) as i32 + 1).min(self.h) {
            for x in ((self.at.0 - reach) as i32).max(0)..((self.at.0 + reach) as i32 + 1).min(self.w) {
                let off = ((x as f64 - self.at.0).hypot(y as f64 - self.at.1) - r).abs();
                self.put(px, x, y, a * (half + 0.5 - off).clamp(0.0, 1.0));
            }
        }
    }

    /// The accent colour over what is there; premultiplied, all of one colour, so only the alpha adds up.
    fn put(&self, px: &mut [u32], x: i32, y: i32, a: f64) {
        if a <= 0.0 { return; }
        let p = &mut px[(y * self.w + x) as usize];
        let was = (*p >> 24) as f64 / 255.0;
        let a = (a + was * (1.0 - a)).min(1.0);
        let c = |s: u32| ((((self.rgb >> s) & 0xFF) as f64 * a).round() as u32) << s;
        *p = ((a * 255.0).round() as u32) << 24 | c(16) | c(8) | c(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TDLITE_BMP=file: the pictures at 0.05, 0.2 and 0.45 s, leaving above and arriving below, on dark grey.
    #[test]
    #[ignore]
    fn pictures() {
        let Some(file) = crate::app::env("BMP") else { return };
        let mut all = vec![0u32; 1200 * 800];
        for (row, leaving) in [true, false].into_iter().enumerate() {
            for (col, t) in [0.05, 0.2, 0.45].into_iter().enumerate() {
                let mut px = vec![0u32; 400 * 400];
                Art { w: 400, h: 400, at: (if leaving { 399.0 } else { 397.0 }, 200.0), side: Some(Side::Right), leaving, k: 1.0, rgb: 0x3080F0 }.draw(&mut px, t);
                for (i, p) in px.iter().enumerate() {
                    let k = 1.0 - (p >> 24) as f64 / 255.0;
                    let c = |s: u32| ((p >> s & 0xFF) + (38.0 * k) as u32).min(255) << s;
                    all[(row * 400 + i / 400) * 1200 + col * 400 + i % 400] = c(16) | c(8) | c(0);
                }
            }
        }
        let mut b = b"BM".to_vec();
        for v in [54 + 1200 * 800 * 4u32, 0, 54, 40, 1200, (-800i32) as u32, 0x20_0001, 0, 0, 0, 0, 0, 0] { b.extend(v.to_le_bytes()); }
        for p in all { b.extend(p.to_le_bytes()); }
        std::fs::write(file, b).unwrap();
    }

    /// On the screen for real, at the middle of the right edge: leaving, then arriving over it.
    #[test]
    #[ignore]
    fn plays() {
        let mon = Mon { l: 0, t: 0, r: unsafe { GetSystemMetrics(SM_CXSCREEN) }, b: unsafe { GetSystemMetrics(SM_CYSCREEN) }, scale: 1.0 };
        let tx = start();
        let up = || unsafe { !FindWindowW(crate::win::wide("TwinDeskLiteFlash").as_ptr(), null()).is_null() };
        for leaving in [true, false] {
            tx.send(Flash { at: (mon.r - 1, mon.b / 2), side: Some(Side::Right), leaving, mon }).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            assert!(up(), "a window while it plays");
        }
        std::thread::sleep(Duration::from_millis(900));
        assert!(!up(), "none between crossings");
    }

    #[test]
    fn draws_inside_and_fades_away() {
        for side in [None, Some(Side::Left), Some(Side::Right), Some(Side::Top), Some(Side::Bottom)] {
            for (w, h, at, k) in [(200, 400, (0.0, 200.0), 1.0), (5, 3, (4.0, 2.0), 2.5), (600, 300, (599.0, 0.0), 1.5)] {
                for leaving in [true, false] {
                    let a = Art { w, h, at, side, leaving, k, rgb: 0x3080F0 };
                    let mut px = vec![0u32; (w * h) as usize];
                    for i in (0..=72).step_by(4) { a.draw(&mut px, i as f64 / 100.0); assert!(px.iter().all(|p| (p >> 16 & 0xFF) <= p >> 24 && (p >> 8 & 0xFF) <= p >> 24 && (p & 0xFF) <= p >> 24)); }
                    assert!(px.iter().all(|p| *p == 0), "gone at the end");
                }
            }
        }
        // Leaving on the right: strongest at that edge, level with the pointer.
        let a = Art { w: 200, h: 400, at: (199.0, 200.0), side: Some(Side::Right), leaving: true, k: 1.0, rgb: 0xFFFFFF };
        let mut px = vec![0u32; 80000];
        a.draw(&mut px, 0.2);
        let alpha = |x: usize, y: usize| px[y * 200 + x] >> 24;
        assert!(alpha(199, 100) > alpha(185, 100) && alpha(199, 100) > alpha(199, 30) && alpha(100, 100) == 0);
    }
}
