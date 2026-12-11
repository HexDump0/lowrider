//! The loading screen of a first launch: a window of its own, shown by
//! `victory warm --screen` while it makes the pipelines before the game (no
//! game window exists yet). The art: `docs/art/lowrider/loading.html`; the
//! background is baked without text (`assets/lowrider/loading-bg.png`) and
//! the text, count, time left and bar are drawn live.
//!
//! Closing the window stops the preparation (what is made is kept: the next
//! start resumes it).

use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::brand::{self, Weight};

/// The art's canvas: positions below are on a 1920x1080 screen.
const ART_W: f32 = 1920.0;

struct Shared {
    total: AtomicUsize,
    done: AtomicUsize,
    /// When the first pipeline was made: the time-left estimate starts there.
    first: Mutex<Option<Instant>>,
    hwnd: AtomicIsize,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

const WM_FINISHED: u32 = WM_APP + 1;
const TIMER: usize = 1;

/// The open loading screen; dropping it closes the window.
pub struct Screen {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Opens the loading screen for `total` pipelines to make. `None` when a
/// window cannot be made (the preparation goes on without one).
pub fn show(total: usize) -> Option<Screen> {
    let shared = SHARED
        .get_or_init(|| {
            Arc::new(Shared {
                total: AtomicUsize::new(0),
                done: AtomicUsize::new(0),
                first: Mutex::new(None),
                hwnd: AtomicIsize::new(0),
            })
        })
        .clone();
    shared.total.store(total, Ordering::Relaxed);
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("loading screen".into())
        .spawn(move || window_thread(tx))
        .ok()?;
    if !rx.recv().unwrap_or(false) {
        let _ = thread.join();
        return None;
    }
    Some(Screen {
        shared,
        thread: Some(thread),
    })
}

impl Screen {
    /// `done` of the total are made.
    pub fn set(&self, done: usize) {
        if done > 0 {
            let mut first = self.shared.first.lock().unwrap_or_else(|e| e.into_inner());
            first.get_or_insert_with(Instant::now);
        }
        self.shared.done.store(done, Ordering::Relaxed);
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let hwnd = self.shared.hwnd.load(Ordering::Relaxed);
        if hwnd != 0 {
            // SAFETY: a window of ours; its thread destroys it.
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as _)), WM_FINISHED, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn window_thread(ready: std::sync::mpsc::Sender<bool>) {
    // SAFETY: plain Win32 window creation and message loop on this thread.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            let _ = ready.send(false);
            return;
        };
        let class = w!("LowriderLoading");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(module.into()), PCWSTR_RES(1)).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // 1280x720, or 960x540 on a screen under 800 lines.
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let (cw, ch) = if screen_h > 0 && screen_h < 800 { (960, 540) } else { (1280, 720) };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        let _ = AdjustWindowRectEx(&mut r, style, false, WINDOW_EX_STYLE(0));
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Lowrider"),
            style | WS_VISIBLE,
            ((screen_w - ww) / 2).max(0),
            ((screen_h - wh) / 2).max(0),
            ww,
            wh,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            let _ = ready.send(false);
            return;
        };
        if let Some(shared) = SHARED.get() {
            shared.hwnd.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        SetTimer(Some(hwnd), TIMER, 500, None);
        let _ = ready.send(true);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(shared) = SHARED.get() {
            shared.hwnd.store(0, Ordering::Relaxed);
        }
    }
}

#[allow(non_snake_case)]
fn PCWSTR_RES(id: u16) -> windows::core::PCWSTR {
    windows::core::PCWSTR(id as usize as *const u16)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: called by the system for our window.
    unsafe {
        match msg {
            WM_TIMER => {
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                paint(dc, r.right - r.left, r.bottom - r.top);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_FINISHED => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_CLOSE => {
                // The player closed it: stop. What is made stays made.
                println!("loading screen closed: preparation stopped; it resumes at the next start");
                std::process::exit(1);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// "31 MIN LEFT", or what is known so far.
fn time_left(done: usize, total: usize, first: Option<Instant>) -> String {
    let Some(first) = first else {
        return "STARTING".to_owned();
    };
    let secs = first.elapsed().as_secs_f64();
    if done >= total {
        return "DONE".to_owned();
    }
    if done < 50 || secs < 20.0 {
        return "ESTIMATING".to_owned();
    }
    let left = (total - done) as f64 * secs / done as f64;
    let min = (left / 60.0).ceil() as u64;
    match min {
        0 | 1 => "UNDER 1 MIN LEFT".to_owned(),
        m if m >= 90 => format!("{} H {} MIN LEFT", m / 60, m % 60),
        m => format!("{m} MIN LEFT"),
    }
}

fn commas(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn paint(target: HDC, w: i32, h: i32) {
    let Some(shared) = SHARED.get() else { return };
    let total = shared.total.load(Ordering::Relaxed);
    let done = shared.done.load(Ordering::Relaxed).min(total);
    let first = *shared.first.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: an off-screen bitmap of the client's size, drawn and copied.
    unsafe {
        let dc = CreateCompatibleDC(Some(target));
        let bmp = CreateCompatibleBitmap(target, w, h);
        let old = SelectObject(dc, bmp.into());
        match brand::loading_bg() {
            Some(img) => brand::draw_image(dc, img, 0, 0, w, h),
            None => brand::fill(dc, 0, 0, w, h, brand::COL_BG),
        }
        let k = w as f32 / ART_W;
        let s = |v: f32| (v * k).round() as i32;
        let mut fonts = Vec::new();
        let mut font = |size: f32, weight| {
            let f = brand::font(s(size), weight);
            fonts.push(f);
            f
        };
        let sp = |size: f32, em: f32| (size * em * k).round() as i32;
        let (x, right) = (1068.0, 1828.0);
        let room = s(right - x);
        let f = font(26.0, Weight::Semi);
        brand::text(dc, f, s(x), s(836.0), room, "BUILDING SHADERS", brand::WARN, sp(26.0, 0.06));
        let line1 = if total >= 50_000 {
            "ABOUT 50 MIN, FIRST LAUNCH ONLY"
        } else {
            "ONCE, AFTER AN UPDATE"
        };
        let f = font(24.0, Weight::Regular);
        brand::text(dc, f, s(x), s(879.0), room, line1, brand::INK, 0);
        brand::text(dc, f, s(x), s(912.0), room, "RESUMES IF STOPPED", brand::INK, 0);
        let f = font(19.0, Weight::Medium);
        let count = format!("{} / {}", commas(done), commas(total));
        brand::text(dc, f, s(x), s(961.0), room, &count, brand::SOFT, sp(19.0, 0.05));
        brand::text_right(dc, f, s(right), s(961.0), &time_left(done, total, first), brand::SOFT, sp(19.0, 0.05));
        let (bx0, bx1, by0, by1) = (s(x), s(right), s(983.0), s(991.0));
        brand::fill(dc, bx0, by0, bx1, by1, brand::BAR_TRACK);
        let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
        brand::sunset_bar(dc, bx0, by0, bx0 + ((bx1 - bx0) as f32 * frac) as i32, by1, bx1 - bx0);
        let _ = BitBlt(target, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        for f in fonts {
            let _ = DeleteObject(f.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_reads_plainly() {
        assert_eq!(time_left(0, 100, None), "STARTING");
        assert_eq!(commas(109_444), "109,444");
        assert_eq!(commas(980), "980");
    }

    /// Shows the loading screen for 20 s with made-up progress:
    /// `cargo test -p victory-gpu loading::tests::demo -- --ignored`.
    #[test]
    #[ignore]
    fn demo() {
        let screen = show(109_444).expect("a window");
        for i in 0..40 {
            screen.set(i * 2_700);
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}
