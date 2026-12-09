//! Live translucent rounded-corner TrueType statistics HUD (`VICTORY_PANEL=1` or
//! `VICTORY_PANEL=compact` or `fps`).
//!
//! Hotkeys (only while the game window has focus):
//! - `F3` (tap): hide / show.
//! - `Shift+F3`: next mode: full, compact, fps (just the frame rate).
//! - `F3` held + arrow key: move to the corner in that direction (no wrap-around).
//! - `F3` held + `+`/`=` or `-` (main row or keypad): one size step up or down
//!   (one pixel of character width: about 7-12 %, the same on both axes).
//! - `F3` held + `0`: back to the default scale (`VICTORY_PANEL_SCALE`, else 1).
//!
//! `F1` opens a settings menu over the panel's place (`VICTORY_MENU=0` turns
//! it off): Up/Down select, Left/Right change, Delete clears, `F10`
//! saves and restarts the game, `F1` or
//! Esc closes. It shows and edits the README's settings in `run.conf`
//! (`VICTORY_MENU_FILE`), saved at once; they apply at the next start. The
//! game still receives the keys while the menu is open.
//!
//! Renders real anti-aliased monospace TrueType text (`DejaVu Sans Mono` via GDI
//! into a 32-bit memory DIB) and alpha-blends it into a corner of the swapchain
//! backbuffer with an analytical SDF rounded rectangle, hairline border, and
//! smoked-glass translucent backdrop (~76% opacity). Every text slot is
//! measured: a value that would not fit is drawn tighter instead of cut.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{PCSTR, PCWSTR, s, w};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ADD, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1, VK_F3, VK_F10, VK_LEFT,
    VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SUBTRACT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Host, HostList, transition};
use victory_core::menu;

const EVERY: Duration = Duration::from_millis(250);
const GRAPH_BARS: usize = 110;
const WINDOW_SAMPLES: usize = 240;
/// A hitch: a frame of at least this long and [`HITCH_TIMES`] the usual one
/// (a steady 8 fps is no hitch, a 300 ms frame in it is).
const HITCH_MS: f64 = 80.0;
const HITCH_TIMES: f64 = 2.0;
const UPLOADS: usize = 4;

const MODE_HIDDEN: u8 = 0;
const MODE_FULL: u8 = 1;
const MODE_COMPACT: u8 = 2;
/// The settings menu (`F1`; `VICTORY_MENU=0` turns it off): drawn instead of
/// the panel.
const MODE_MENU: u8 = 3;
/// Just the frame rate.
const MODE_FPS: u8 = 4;
const FPS_SIZE: (u32, u32) = (170, 30);
/// The first run's notice, a box at the bottom left.
const MODE_NOTICE: u8 = 5;
const NOTICE_SIZE: (u32, u32) = (360, 82);
/// Width in units, and the most setting rows shown at once (more scroll).
const MENU_WIDE: u32 = 660;
const MENU_ROWS: usize = 22;
/// Units: the title, a row, and the description and footer below the rows.
const MENU_HEAD: u32 = 28;
const MENU_ROW: u32 = 15;
const MENU_FOOT: u32 = 104;

/// The character width in pixels that fits the menu in the window: about
/// 62% of its height and 72% of its width, never under the panel's own size.
fn menu_advance(width: u32, height: u32, rows: usize) -> i32 {
    let (wide, tall) = menu_size(rows);
    let by_height = height as f64 * 0.62 * 6.0 / f64::from(tall);
    let by_width = width as f64 * 0.72 * 6.0 / f64::from(wide);
    (by_height.min(by_width).round() as i32).clamp(base_advance(height), ADVANCE_MAX)
}

/// The menu's size in units for `rows` settings.
fn menu_size(rows: usize) -> (u32, u32) {
    (
        MENU_WIDE,
        MENU_HEAD + MENU_ROW * rows.min(MENU_ROWS) as u32 + MENU_FOOT,
    )
}

/// Layout size in units. One unit is a sixth of a regular-font character's
/// width on both axes, so the panel always scales evenly.
const FULL_SIZE: (u32, u32) = (560, 98);
const COMPACT_SIZE: (u32, u32) = (330, 46);
/// Gap to both screen edges of whichever corner the panel sits in.
const MARGIN: i32 = 12;
/// Character width in pixels, the panel's size, from smallest to largest.
const ADVANCE_MIN: i32 = 5;
const ADVANCE_MAX: i32 = 48;
/// Presents a replaced HUD's resources are kept for before release, so no
/// in-flight command list still reads them.
const RETIRE_AFTER: u32 = 64;

const CORNER_RIGHT: u8 = 1;
const CORNER_BOTTOM: u8 = 2;

const BG_R: u8 = 14;
const BG_G: u8 = 16;
const BG_B: u8 = 22;

const SHADER_SRC: &str = r#"
#define RS "RootConstants(num32BitConstants=3, b0, visibility=SHADER_VISIBILITY_PIXEL), DescriptorTable(SRV(t0, numDescriptors=1), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
cbuffer Size : register(b0) { float2 panel_size; float scale; };
Texture2D<float4> hud : register(t0);
SamplerState samp : register(s0);

struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

[RootSignature(RS)]
V vs(uint id : SV_VertexID) {
    V v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.pos = float4(v.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return v;
}

float rounded_box_sdf(float2 p, float2 half_size, float radius) {
    float2 q = abs(p) - half_size + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    float2 px = v.uv * panel_size;
    float2 half_size = panel_size * 0.5;
    float sdf = rounded_box_sdf(px - half_size, half_size - 0.5, 8.0 * scale);
    float mask = 1.0 - smoothstep(-0.75, 0.75, sdf);
    if (mask <= 0.001) discard;

    float3 base_bg = float3(14.0 / 255.0, 16.0 / 255.0, 22.0 / 255.0);
    float3 col = hud.SampleLevel(samp, v.uv, 0).rgb;

    float diff = max(abs(col.r - base_bg.r), max(abs(col.g - base_bg.g), abs(col.b - base_bg.b)));
    float fg = saturate(diff * 8.0);
    float alpha = lerp(0.76, 0.98, fg) * mask;

    float edge = sdf / scale;
    float border = smoothstep(-1.6, -0.6, edge) * (1.0 - smoothstep(-0.4, 0.6, edge));
    col = lerp(col, float3(0.42, 0.46, 0.56), border * 0.55);
    alpha = max(alpha, border * 0.55 * mask);

    return float4(col, alpha);
}
"#;

fn initial_mode() -> u8 {
    match std::env::var("VICTORY_PANEL")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some("compact") | Some("2") => MODE_COMPACT,
        Some("fps") => MODE_FPS,
        Some("0") | Some("off") | Some("false") => MODE_HIDDEN,
        _ => MODE_FULL,
    }
}

/// The mode a `VICTORY_PANEL` value names (`full` for anything else).
fn mode_named(value: &str) -> u8 {
    match value.trim() {
        "compact" | "2" => MODE_COMPACT,
        "fps" => MODE_FPS,
        "0" | "off" | "false" => MODE_HIDDEN,
        _ => MODE_FULL,
    }
}

/// Sets the panel's mode now: what the menu's `VICTORY_PANEL` row chose.
fn set_mode(mode: u8) {
    mode_cell().store(mode, Ordering::Relaxed);
    if mode != MODE_HIDDEN {
        last_visible_cell().store(mode, Ordering::Relaxed);
    }
}

fn asked_scale() -> f64 {
    static ASKED: OnceLock<f64> = OnceLock::new();
    *ASKED.get_or_init(|| {
        std::env::var("VICTORY_PANEL_SCALE")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && (0.25..=4.0).contains(v))
            .unwrap_or(1.0)
    })
}

/// The resolution-only panel scale in thirds, as before the scale hotkeys:
/// `VICTORY_PANEL_SCALE` included, never below 1.
fn base_thirds(height: u32) -> i32 {
    ((f64::from(height) / 900.0 * asked_scale() * 3.0).round() as i32).clamp(3, 18)
}

/// Default character width in pixels for this output height: six units at
/// the resolution scale (10 px at 1440p).
fn base_advance(height: u32) -> i32 {
    base_thirds(height) * 2
}

/// Character width in pixels the panel is drawn at: the default plus the
/// `F3` +/- steps, one pixel each.
fn advance_for(height: u32) -> i32 {
    let base = base_advance(height);
    BASE_ADVANCE.store(base, Ordering::Relaxed);
    (base + SCALE_STEPS.load(Ordering::Relaxed)).clamp(ADVANCE_MIN, ADVANCE_MAX)
}

fn mode_cell() -> &'static AtomicU8 {
    static MODE: OnceLock<AtomicU8> = OnceLock::new();
    MODE.get_or_init(|| AtomicU8::new(initial_mode()))
}

fn last_visible_cell() -> &'static AtomicU8 {
    static LAST: OnceLock<AtomicU8> = OnceLock::new();
    LAST.get_or_init(|| {
        let init = initial_mode();
        AtomicU8::new(match init {
            MODE_COMPACT | MODE_FPS => init,
            _ => MODE_FULL,
        })
    })
}

/// `CORNER_RIGHT | CORNER_BOTTOM` bits; 0 is top-left.
static CORNER: AtomicU8 = AtomicU8::new(0);

/// `F3` +/- steps from the default size, one pixel of character width each.
static SCALE_STEPS: AtomicI32 = AtomicI32::new(0);
/// The last default character width, to keep the steps within range.
static BASE_ADVANCE: AtomicI32 = AtomicI32::new(10);

#[derive(Clone, Copy)]
enum Chord {
    Left,
    Right,
    Up,
    Down,
    Grow,
    Shrink,
    Reset,
}

/// Keys that act while `F3` is held. `+` shares a key with `=` on US-style
/// layouts (`VK_OEM_PLUS` either way); the keypad keys work too.
const CHORDS: [(u16, Chord); 10] = [
    (VK_LEFT, Chord::Left),
    (VK_RIGHT, Chord::Right),
    (VK_UP, Chord::Up),
    (VK_DOWN, Chord::Down),
    (VK_OEM_PLUS, Chord::Grow),
    (VK_ADD, Chord::Grow),
    (VK_OEM_MINUS, Chord::Shrink),
    (VK_SUBTRACT, Chord::Shrink),
    (b'0' as u16, Chord::Reset),
    (VK_NUMPAD0, Chord::Reset),
];

fn key_down(vk: u16) -> bool {
    // SAFETY: plain Windows key-state query.
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

fn foreground_is_ours() -> bool {
    let mut process = 0;
    // SAFETY: plain foreground-window query.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

fn show() {
    if mode_cell().load(Ordering::Relaxed) == MODE_HIDDEN {
        let restore = last_visible_cell().load(Ordering::Relaxed);
        mode_cell().store(restore, Ordering::Relaxed);
    }
}

fn apply(chord: Chord) {
    let corner = CORNER.load(Ordering::Relaxed);
    let steps = SCALE_STEPS.load(Ordering::Relaxed);
    let base = BASE_ADVANCE.load(Ordering::Relaxed);
    let step = |d: i32| {
        let next = (steps + d).clamp(ADVANCE_MIN - base, ADVANCE_MAX - base);
        SCALE_STEPS.store(next, Ordering::Relaxed);
    };
    match chord {
        Chord::Left => CORNER.store(corner & !CORNER_RIGHT, Ordering::Relaxed),
        Chord::Right => CORNER.store(corner | CORNER_RIGHT, Ordering::Relaxed),
        Chord::Up => CORNER.store(corner & !CORNER_BOTTOM, Ordering::Relaxed),
        Chord::Down => CORNER.store(corner | CORNER_BOTTOM, Ordering::Relaxed),
        Chord::Grow => step(1),
        Chord::Shrink => step(-1),
        Chord::Reset => SCALE_STEPS.store(0, Ordering::Relaxed),
    }
}

/// The settings menu while it is open.
static MENU: std::sync::Mutex<Option<menu::Menu>> = std::sync::Mutex::new(None);
/// Set when what the menu shows changed.
static MENU_CHANGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn menu_open() -> bool {
    MENU.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

fn menu_file() -> Option<std::path::PathBuf> {
    std::env::var_os("VICTORY_MENU_FILE").map(Into::into)
}

/// Saves the settings and ends the game; with `restart`, `run.sh` starts it
/// again with them.
fn leave(m: &menu::Menu, restart: bool) {
    leave_with(m, restart.then_some(""));
}

/// `leave`, with what the restart flag is to say: nothing, or a benchmark
/// over the settings (`rt:MINUTES`, `nort:MINUTES`).
fn leave_with(m: &menu::Menu, restart: Option<&str>) {
    if let Some(file) = menu_file() {
        let flag = || {
            let Some(r) = restart else { return Ok(()) };
            let state = menu::state_dir().unwrap_or_default();
            std::fs::create_dir_all(&state)?;
            std::fs::write(menu::restart_flag(&state), r)
        };
        if let Err(e) = m.save(&file).and_then(|()| flag()) {
            tracing::warn!(error = %e, "menu: not leaving, the settings or the flag were not written");
            return;
        }
    } else if restart.is_some() {
        return;
    }
    tracing::info!(?restart, "menu: leaving");
    std::process::exit(0);
}

/// Keys of the menu, edge-detected: F1, Esc, Up, Down, Left, Right, Delete,
/// Return, F10.
#[derive(Default)]
struct MenuKeys {
    held: u16,
}

impl MenuKeys {
    fn poll(&mut self) {
        if !menu::enabled() || !foreground_is_ours() {
            self.held = 0;
            return;
        }
        const KEYS: [u16; 9] = [
            VK_F1, VK_ESCAPE, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_DELETE, VK_RETURN, VK_F10,
        ];
        let mut held = 0u16;
        for (i, &vk) in KEYS.iter().enumerate() {
            if key_down(vk) {
                held |= 1 << i;
            }
        }
        let pressed = held & !self.held;
        self.held = held;
        if pressed == 0 {
            return;
        }
        let mut guard = MENU.lock().unwrap_or_else(|e| e.into_inner());
        let open = guard.is_some();
        let toggled = pressed & 1 != 0 || (open && pressed & 2 != 0);
        if toggled {
            menu::set_open(!open);
        }
        if toggled {
            *guard = if open {
                None
            } else {
                Some(menu::Menu::load(
                    &std::path::PathBuf::from(
                        std::env::var_os("VICTORY_MENU_DEFS").unwrap_or_default(),
                    ),
                    &menu_file().unwrap_or_default(),
                    &menu::state_dir().unwrap_or_default(),
                ))
            };
        } else if let Some(m) = guard.as_mut() {
            let mut edited = true;
            match pressed >> 2 {
                p if p & 1 != 0 => m.up(),
                p if p & 2 != 0 => m.down(),
                p if p & 4 != 0 => m.change(-1),
                p if p & 8 != 0 => m.change(1),
                p if p & 16 != 0 => m.reset(),
                p if p & 32 != 0 && m.enter().is_some() => {
                    match m.enter().flatten() {
                        Some(bench) if !bench.is_empty() => leave_with(m, Some(&bench)),
                        flag => leave(m, flag.is_some()),
                    }
                    edited = false;
                }
                p if p & 64 != 0 => {
                    leave(m, true);
                    edited = false;
                }
                _ => edited = false,
            }
            if edited && pressed & 0b1100 == 0 {
                if m.settings
                    .get(m.selected)
                    .is_some_and(|s| s.name == "VICTORY_PANEL")
                {
                    set_mode(mode_named(m.effective(m.selected).0));
                }
                if let Some(path) = menu_file() {
                    if let Err(e) = m.save(&path) {
                        tracing::warn!(error = %e, "menu: settings not saved");
                    }
                }
            }
        }
        MENU_CHANGED.store(true, Ordering::Relaxed);
    }
}

/// `F3` state between frames. A plain `F3` tap hides / shows on release, so
/// that holding it for a chord does not also toggle the panel.
#[derive(Default)]
struct Hotkeys {
    f3: bool,
    chorded: bool,
    held: u16,
}

impl Hotkeys {
    fn poll(&mut self) {
        if !foreground_is_ours() {
            *self = Hotkeys::default();
            return;
        }
        let f3 = key_down(VK_F3);
        let mut held = 0u16;
        for (i, &(vk, _)) in CHORDS.iter().enumerate() {
            if key_down(vk) {
                held |= 1 << i;
            }
        }
        let pressed = held & !self.held;
        self.held = held;

        if f3 && !self.f3 {
            self.chorded = false;
            if key_down(VK_SHIFT) {
                let next = match mode_cell().load(Ordering::Relaxed) {
                    MODE_FULL => MODE_COMPACT,
                    MODE_COMPACT => MODE_FPS,
                    _ => MODE_FULL,
                };
                mode_cell().store(next, Ordering::Relaxed);
                last_visible_cell().store(next, Ordering::Relaxed);
                self.chorded = true;
            }
        }
        if f3 && pressed != 0 {
            for (i, &(_, chord)) in CHORDS.iter().enumerate() {
                if pressed & (1 << i) != 0 {
                    apply(chord);
                }
            }
            show();
            self.chorded = true;
        }
        if !f3 && self.f3 && !self.chorded {
            let cur = mode_cell().load(Ordering::Relaxed);
            if cur == MODE_HIDDEN {
                show();
            } else {
                last_visible_cell().store(cur, Ordering::Relaxed);
                mode_cell().store(MODE_HIDDEN, Ordering::Relaxed);
            }
        }
        self.f3 = f3;
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

const COL_BG: COLORREF = rgb(BG_R, BG_G, BG_B);
const COL_TRACK: COLORREF = rgb(24, 27, 36);
const COL_RULE: COLORREF = rgb(62, 68, 84);
const COL_DIM: COLORREF = rgb(146, 154, 168);
const COL_TEXT: COLORREF = rgb(236, 240, 246);
const COL_GREEN: COLORREF = rgb(92, 222, 130);
const COL_AMBER: COLORREF = rgb(240, 190, 78);
const COL_RED: COLORREF = rgb(236, 86, 86);
const COL_CYAN: COLORREF = rgb(104, 206, 244);
/// Graph bars of ordinary frames, and the footer's quiet text.
const COL_BAR: COLORREF = rgb(118, 160, 206);
const COL_FAINT: COLORREF = rgb(104, 112, 128);
/// The graph's guides, and the empty part of a meter.
const COL_GUIDE: COLORREF = rgb(188, 196, 212);
const COL_METER: COLORREF = rgb(46, 51, 64);

fn pct_col(pct: f64, warn: f64, crit: f64) -> COLORREF {
    if pct >= crit {
        COL_RED
    } else if pct >= warn {
        COL_AMBER
    } else {
        COL_GREEN
    }
}

#[derive(Default)]
struct CpuClock {
    last_wall: Option<Instant>,
    last_proc: u64,
    last_sys_busy: u64,
    last_sys_total: u64,
    proc_pct: f64,
    proc_cores: f64,
    sys_pct: f64,
}

fn ft_u64(ft: FILETIME) -> u64 {
    u64::from(ft.dwLowDateTime) | (u64::from(ft.dwHighDateTime) << 32)
}

impl CpuClock {
    fn sample(&mut self, now: Instant) {
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let (mut si, mut sk, mut su) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: plain Windows timing queries on our own process.
        let ok_p =
            unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) } != 0;
        let ok_s = unsafe { GetSystemTimes(&mut si, &mut sk, &mut su) } != 0;
        let proc_ticks = if ok_p {
            ft_u64(k).saturating_add(ft_u64(u))
        } else {
            0
        };
        let sys_total = if ok_s {
            ft_u64(sk).saturating_add(ft_u64(su))
        } else {
            0
        };
        let sys_busy = if ok_s {
            sys_total.saturating_sub(ft_u64(si))
        } else {
            0
        };
        if let Some(prev) = self.last_wall {
            let wall_ticks = now.duration_since(prev).as_secs_f64() * 1e7;
            if wall_ticks > 1.0 {
                let dp = proc_ticks.saturating_sub(self.last_proc) as f64;
                let cpus = std::thread::available_parallelism().map_or(16, usize::from) as f64;
                self.proc_cores = (dp / wall_ticks).clamp(0.0, cpus);
                self.proc_pct = (self.proc_cores / cpus * 100.0).clamp(0.0, 100.0);
                let dt = sys_total.saturating_sub(self.last_sys_total) as f64;
                let db = sys_busy.saturating_sub(self.last_sys_busy) as f64;
                if dt > 1.0 {
                    self.sys_pct = (db / dt * 100.0).clamp(0.0, 100.0);
                }
            }
        }
        self.last_wall = Some(now);
        self.last_proc = proc_ticks;
        self.last_sys_busy = sys_busy;
        self.last_sys_total = sys_total;
    }
}

pub(super) fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.WorkingSetSize as u64, c.PagefileUsage as u64)
}

fn system_ram() -> (u64, u64, u64, u32) {
    // SAFETY: plain Windows system memory query.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0, 0, 0);
    }
    (
        m.ullTotalPhys,
        m.ullAvailPhys,
        m.ullAvailPageFile,
        m.dwMemoryLoad,
    )
}

/// A counter that stays within six characters: `21914`, `148k`, `12.8M`.
/// The CPU's package and the GPU's temperatures in degrees C, from the
/// Linux kernel's sensors (`/sys/class/hwmon`, which Wine shows on Z:);
/// `None` without such a sensor (Windows, or another kind of chip).
fn temperatures() -> (Option<f32>, Option<f32>) {
    static FILES: OnceLock<(Option<String>, Option<String>)> = OnceLock::new();
    let (cpu, gpu) = FILES.get_or_init(|| {
        let read = |path: &str| std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned());
        let (mut cpu, mut gpu) = (None, None);
        for i in 0..32 {
            let dir = format!("Z:\\sys\\class\\hwmon\\hwmon{i}");
            let Some(name) = read(&format!("{dir}\\name")) else {
                continue;
            };
            match name.as_str() {
                // coretemp's first is the package, k10temp's Tctl.
                "coretemp" | "k10temp" | "zenpower" if cpu.is_none() => {
                    cpu = Some(format!("{dir}\\temp1_input"));
                }
                // The hottest spot where the chip says it (junction), else its edge.
                "amdgpu" if gpu.is_none() => {
                    let junction = (1..=3).find(|n| {
                        read(&format!("{dir}\\temp{n}_label")).as_deref() == Some("junction")
                    });
                    gpu = Some(format!("{dir}\\temp{}_input", junction.unwrap_or(1)));
                }
                _ => {}
            }
        }
        (cpu, gpu)
    });
    let celsius = |path: &Option<String>| {
        let milli: f32 = std::fs::read_to_string(path.as_ref()?).ok()?.trim().parse().ok()?;
        Some(milli / 1000.0)
    };
    (celsius(cpu), celsius(gpu))
}

fn count(n: u64) -> String {
    if n < 100_000 {
        n.to_string()
    } else if n < 10_000_000 {
        format!("{}k", (n + 500) / 1000)
    } else {
        format!("{:.1}M", n as f64 / 1e6)
    }
}

/// What renders the title's frame below the output size, and at what scale.
struct Upscaler {
    scale: f32,
    name: &'static str,
}

impl Upscaler {
    /// The title's render size for `output`, as it computes it (truncated).
    fn render_size(&self, output: [u32; 2]) -> [u32; 2] {
        output.map(|v| (v as f32 * self.scale) as u32)
    }
}

/// From the switches the loader applies: `VICTORY_FSR_4K` (FSR 4 to the
/// output size, 4K unless `VICTORY_OUTPUT` is set, at its preset's scale),
/// else the title's own upscaler at `VICTORY_RENDER_SCALE` (0.5 to 1.0; 2/3
/// without it, the title's Series X default), served by FSR 4 with
/// `VICTORY_FSR_HOST=1`.
fn upscaler() -> &'static Upscaler {
    static IT: OnceLock<Upscaler> = OnceLock::new();
    IT.get_or_init(|| {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_ascii_lowercase());

        let (label, _) = crate::external::upscaler_label();
        let fsr = |scale, tier| Upscaler {
            scale,
            name: Box::leak(format!("{label} {tier}").into_boxed_str()),
        };

        match var("VICTORY_FSR_4K").as_deref() {
            Some("quality") => fsr(2.0 / 3.0, "Quality"),
            Some("balanced") => fsr(1.0 / 1.7, "Balanced"),
            Some("performance") => fsr(0.5, "Performance"),
            _ => {
                let host = var("VICTORY_FSR_HOST").as_deref() == Some("1");
                Upscaler {
                    scale: var("VICTORY_RENDER_SCALE")
                        .and_then(|v| v.parse::<f32>().ok())
                        .filter(|s| (0.5..=1.0).contains(s))
                        .unwrap_or(2.0 / 3.0),
                    name: if host { label } else { "Built in" },
                }
            }
        }
    })
}

#[derive(Clone, Copy, Default)]
struct Counters([u64; COUNTERS]);

const COUNTERS: usize = 11;

impl Counters {
    fn now() -> Counters {
        use super::{CARD_CLOCK_US, PREPARING};
        let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let record_ns = crate::copystat::peek(crate::copystat::C::RecordNs);
        #[cfg(not(feature = "diagnostics"))]
        let record_ns = 0;
        Counters([
            super::worked(),                    // 0: submit thread busy us
            get(&CARD_CLOCK_US[0]),             // 1: GPU idle us
            get(&CARD_CLOCK_US[1]),             // 2: GPU idle behind us us
            get(&CARD_CLOCK_US[2]),             // 3: CPU wait on GPU us
            get(&PREPARING[0]),                 // 4: copy prep us
            get(&PREPARING[1]),                 // 5: copy prep bytes
            get(&PREPARING[2]),                 // 6: tex upload us
            get(&PREPARING[3]),                 // 7: tex upload bytes
            get(&crate::shadow::CARD_STATS[0]), // 8: buffer upload bytes
            crate::draw::drawn(),               // 9: draw calls
            record_ns,                          // 10: record ns (diag)
        ])
    }

    fn since(self, before: Counters, frames: f64) -> [f64; COUNTERS] {
        let mut out = [0.0; COUNTERS];
        for (i, out) in out.iter_mut().enumerate() {
            let (was, is) = (before.0[i], self.0[i]);
            *out = if is >= was { is - was } else { is } as f64 / frames;
        }
        out
    }
}

struct Snapshot {
    fps: f64,
    ms: f64,
    low_1pct_fps: f64,
    worst_ms: f64,
    hitches_10s: usize,
    output_size: [u32; 2],
    render_size: [u32; 2],
    upscaler: &'static Upscaler,
    sys_cpu_pct: f64,
    c: [f64; COUNTERS],
    dropped: u64,
    vram_used: u64,
    vram_budget: u64,
    sys_total: u64,
    sys_avail: u64,
    mem_load_pct: u32,
    bars_ms: Vec<f32>,
    /// Frames shown a second with the generated ones, when frame generation
    /// made any.
    fg_fps: Option<f64>,
    cpu_temp: Option<f32>,
    gpu_temp: Option<f32>,
}

struct GdiSurface {
    w: u32,
    h: u32,
    wide: i32,
    /// Width in pixels of ten regular-font characters; a unit is a sixth of
    /// a character on both axes.
    ten_chars: i32,
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    font_big: HFONT,
    font_small: HFONT,
    font_head: HFONT,
    font_bold: HFONT,
    font_reg: HFONT,
    bits: *const u8,
}

// SAFETY: owned exclusively by `Panel` under the presenter mutex.
unsafe impl Send for GdiSurface {}

impl Drop for GdiSurface {
    fn drop(&mut self) {
        // SAFETY: resources created by `GdiSurface::new`.
        unsafe {
            let _ = SelectObject(self.dc, self.old_bmp);
            let _ = DeleteObject(self.font_big.into());
            let _ = DeleteObject(self.font_small.into());
            let _ = DeleteObject(self.font_head.into());
            let _ = DeleteObject(self.font_bold.into());
            let _ = DeleteObject(self.font_reg.into());
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn make_font(height: i32, weight: i32, face: PCWSTR) -> HFONT {
    // SAFETY: plain GDI TrueType font creation.
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (FIXED_PITCH.0 | FF_MODERN.0) as u32,
            face,
        )
    }
}

fn text_width(dc: HDC, font: HFONT, s: &[u16]) -> i32 {
    let mut size = windows::Win32::Foundation::SIZE::default();
    // SAFETY: valid memory DC and font.
    unsafe {
        let _ = SelectObject(dc, font.into());
        let _ = GetTextExtentPoint32W(dc, s, &mut size);
    }
    size.cx
}

/// A regular font whose characters are `advance` pixels wide (DejaVu Sans
/// Mono's are 0.602 em, rounded by GDI), its em height and the width of ten
/// characters. Falls back to the nearest it found for another face.
fn font_for_advance(dc: HDC, face: PCWSTR, advance: i32) -> (HFONT, i32, i32) {
    let ten: Vec<u16> = "0000000000".encode_utf16().collect();
    let mut height = (advance * 1000 + 301) / 602;
    let mut tried: Option<(HFONT, i32, i32)> = None;
    for _ in 0..4 {
        let font = make_font(height, FW_NORMAL.0 as i32, face);
        let ten_chars = text_width(dc, font, &ten).max(10);
        let got = (ten_chars + 5) / 10;
        let better = tried
            .as_ref()
            .is_none_or(|t| (got - advance).abs() < ((t.2 + 5) / 10 - advance).abs());
        if better {
            if let Some((old, _, _)) = tried.replace((font, height, ten_chars)) {
                // SAFETY: a font this function made and no DC holds selected.
                unsafe {
                    let _ = DeleteObject(old.into());
                }
            }
        } else {
            // SAFETY: as above.
            unsafe {
                let _ = DeleteObject(font.into());
            }
        }
        if got == advance {
            break;
        }
        height += if got < advance { 1 } else { -1 };
    }
    tried.expect("one font was made")
}


impl GdiSurface {
    fn new(wide: u32, tall: u32, advance: i32) -> Option<Self> {
        // SAFETY: self-contained GDI memory DC + top-down 32-bit BGRA DIB section.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let face = w!("DejaVu Sans Mono");
            let (font_reg, em, ten_chars) = font_for_advance(dc, face, advance);
            let font_bold = make_font(em, FW_BOLD.0 as i32, face);
            let font_head = make_font((em * 6 + 2) / 5, FW_BOLD.0 as i32, face);
            let font_big = make_font((em * 23 + 5) / 10, FW_BOLD.0 as i32, face);
            let font_small = make_font((em * 4 + 2) / 5, FW_NORMAL.0 as i32, face);
            let unit = |v: u32| ((v as i32 * ten_chars * 2 + 60).div_euclid(120)) as u32;
            let (w, h) = (unit(wide), unit(tall));
            let free = || {
                let _ = DeleteObject(font_big.into());
                let _ = DeleteObject(font_small.into());
                let _ = DeleteObject(font_head.into());
                let _ = DeleteObject(font_bold.into());
                let _ = DeleteObject(font_reg.into());
                let _ = DeleteDC(dc);
            };
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                free();
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                free();
                return None;
            }
            let old_bmp = SelectObject(dc, bmp.into());
            let _ = SetBkMode(dc, TRANSPARENT);
            Some(Self {
                w,
                h,
                wide: wide as i32,
                ten_chars,
                dc,
                bmp,
                old_bmp,
                font_big,
                font_small,
                font_head,
                font_bold,
                font_reg,
                bits: bits.cast(),
            })
        }
    }

    /// Units (six per regular character, on both axes) to pixels.
    fn px(&self, v: i32) -> i32 {
        (v * self.ten_chars * 2 + 60).div_euclid(120)
    }

    fn fill_px(&self, r: RECT, col: COLORREF) {
        // SAFETY: valid memory DC owned by `self`.
        unsafe {
            let brush = CreateSolidBrush(col);
            FillRect(self.dc, &r, brush);
            let _ = DeleteObject(brush.into());
        }
    }

    fn fill_rect(&self, x0: i32, y0: i32, x1: i32, y1: i32, col: COLORREF) {
        self.fill_px(
            RECT {
                left: self.px(x0),
                top: self.px(y0),
                right: self.px(x1),
                bottom: self.px(y1),
            },
            col,
        );
    }

    /// Draw `s` in a slot `max_w` units wide; returns the drawn width in
    /// units. Text that is too long is first drawn with tighter character
    /// spacing (up to a third of a character each), and cut with "..." only
    /// past that.
    fn text(&self, font: HFONT, x: i32, y: i32, max_w: i32, s: &str, col: COLORREF) -> i32 {
        let mut wide: Vec<u16> = s.encode_utf16().collect();
        if wide.is_empty() {
            return 0;
        }
        let left = self.px(x);
        let avail = self.px(x + max_w) - left;
        let need = text_width(self.dc, font, &wide);
        let n = wide.len() as i32;
        let squeeze = if need > avail {
            ((need - avail + n - 1) / n).min((self.ten_chars / 30).max(1))
        } else {
            0
        };
        // SAFETY: valid memory DC and font owned by `self`.
        unsafe {
            let _ = SelectObject(self.dc, font.into());
            let _ = SetTextColor(self.dc, col);
            SetTextCharacterExtra(self.dc, -squeeze);
            let mut r = RECT {
                left,
                top: self.px(y),
                right: left + avail,
                bottom: self.px(y + 48),
            };
            DrawTextW(
                self.dc,
                &mut wide,
                &mut r,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SetTextCharacterExtra(self.dc, 0);
        }
        let drawn = (need - squeeze * n).min(avail);
        (drawn * 60 + self.ten_chars - 1) / self.ten_chars
    }

    /// The frame-time graph in `[gx, gx + gw) x [gy, gy + gh)`: one bar per
    /// frame (newest at the right), its height the frame's time on a scale
    /// that fits the recent frames, with guides at 30 and 10 frames a second.
    /// Bars are coloured by how far a frame strays from the median, not by an
    /// absolute target: a steady 9 fps reads calm, a hitch stands out.
    fn graph(&self, s: &Snapshot, gx: i32, gy: i32, gw: i32, gh: i32, labels: bool) {
        self.fill_rect(gx, gy, gx + gw, gy + gh, COL_TRACK);
        let n = (gw / 3).max(1) as usize;
        let skip = s.bars_ms.len().saturating_sub(n);
        let slice = &s.bars_ms[skip..];
        if slice.is_empty() {
            return;
        }
        let mut sorted: Vec<f32> = slice.iter().copied().filter(|v| v.is_finite()).collect();
        sorted.sort_by(f32::total_cmp);
        let pick = |q: f64| {
            sorted
                .get(((sorted.len() as f64 - 1.0) * q).round() as usize)
                .copied()
                .unwrap_or(0.0) as f64
        };
        let median = pick(0.5).max(1.0);
        let wanted = (pick(0.9) * 1.2).max(40.0);
        let top = [50.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0]
            .into_iter()
            .find(|&t| t >= wanted)
            .unwrap_or(1000.0);
        let y_of = |ms: f64| gy + gh - ((ms / top).clamp(0.0, 1.0) * f64::from(gh)).round() as i32;
        let start = n - slice.len();
        for (i, &ft) in slice.iter().enumerate() {
            let ft = f64::from(ft);
            let x = gx + ((start + i) as i32) * 3;
            let y = y_of(ft).min(gy + gh - 1);
            let col = if ft > median * 2.2 && ft > 60.0 {
                COL_RED
            } else if ft > median * 1.45 && ft > 40.0 {
                COL_AMBER
            } else {
                COL_BAR
            };
            self.fill_rect(x, y, x + 2, gy + gh, col);
        }
        // Guides over the bars, their frame rates in the gutter to the right
        // (none on a graph too small to label).
        for (ms, label) in [(1000.0 / 30.0, "30"), (100.0, "10")] {
            if labels && ms < top * 0.97 {
                let y = y_of(ms);
                let mut x = gx;
                while x < gx + gw {
                    self.fill_rect(x, y, (x + 3).min(gx + gw), y + 1, COL_GUIDE);
                    x += 6;
                }
                self.text(self.font_reg, gx + gw + 3, y - 6, 13, label, COL_FAINT);
            }
        }
    }

    /// `s` in capitals in the small font, spaced out a little: the labels.
    /// Returns its width in units.
    fn caps(&self, x: i32, y: i32, max_w: i32, s: &str, col: COLORREF) -> i32 {
        let mut wide: Vec<u16> = s.to_uppercase().encode_utf16().collect();
        if wide.is_empty() || max_w <= 0 {
            return 0;
        }
        let extra = (self.ten_chars / 50).max(1);
        let left = self.px(x);
        let avail = self.px(x + max_w) - left;
        let need = text_width(self.dc, self.font_small, &wide) + extra * wide.len() as i32;
        // SAFETY: valid memory DC and font owned by `self`.
        unsafe {
            let _ = SelectObject(self.dc, self.font_small.into());
            let _ = SetTextColor(self.dc, col);
            SetTextCharacterExtra(self.dc, extra);
            let mut r = RECT {
                left,
                top: self.px(y),
                right: left + avail,
                bottom: self.px(y + 20),
            };
            DrawTextW(
                self.dc,
                &mut wide,
                &mut r,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SetTextCharacterExtra(self.dc, 0);
        }
        (need.min(avail) * 60 + self.ten_chars - 1) / self.ten_chars
    }

    /// One instrument: a label in capitals over a value, its unit after it
    /// in the small font.
    fn tile(&self, x: i32, y: i32, w: i32, label: &str, value: &str, unit: &str, col: COLORREF) {
        self.caps(x, y, w, label, COL_DIM);
        let used = self.text(self.font_bold, x, y + 9, w, value, col);
        if !unit.is_empty() {
            self.text(self.font_small, x + used + 2, y + 11, w - used - 2, unit, COL_DIM);
        }
    }

    /// A labelled meter on one line: the label, a thin bar filled to `frac`,
    /// the value, and a temperature after it when there is one.
    fn meter(
        &self,
        x: i32,
        y: i32,
        w: i32,
        label: &str,
        frac: f64,
        value: &str,
        col: COLORREF,
        temp: Option<f32>,
    ) {
        self.caps(x, y + 1, 28, label, COL_DIM);
        let (bx, bw) = (x + 30, 44);
        self.fill_rect(bx, y + 4, bx + bw, y + 7, COL_METER);
        let filled = (frac.clamp(0.0, 1.0) * f64::from(bw)).round() as i32;
        if filled > 0 {
            self.fill_rect(bx, y + 4, bx + filled, y + 7, col);
        }
        let vx = bx + bw + 5;
        let used = self.text(self.font_reg, vx, y, 46, value, col);
        if let Some(t) = temp {
            let tcol = if t >= 90.0 {
                COL_RED
            } else if t >= 80.0 {
                COL_AMBER
            } else {
                COL_DIM
            };
            let tx = vx + used.max(24) + 6;
            self.text(self.font_reg, tx, y, x + w - tx, &format!("{t:.0}\u{b0}C"), tcol);
        }
    }

    /// A label in capitals and a value after it on one line; the next place.
    fn pair(&self, x: i32, y: i32, right: i32, label: &str, value: &str, col: COLORREF) -> i32 {
        self.pair_in(self.font_reg, x, y, right, label, value, col)
    }

    /// [`Self::pair`] with the value in `font`.
    fn pair_in(&self, font: HFONT, x: i32, y: i32, right: i32, label: &str, value: &str, col: COLORREF) -> i32 {
        if x + 30 > right {
            return x;
        }
        let used = self.caps(x, y + 1, right - x, label, COL_FAINT);
        let x = x + used + 4;
        let dy = if font == self.font_small { 1 } else { 0 };
        let used = self.text(font, x, y + dy, right - x, value, col);
        x + used + 14
    }

    fn paint(&self, s: &Snapshot, mode: u8) {
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        self.fill_px(
            RECT {
                left: 0,
                top: 0,
                right: self.w as i32,
                bottom: self.h as i32,
            },
            COL_BG,
        );
        let rate = |fps: f64| {
            if fps >= 99.95 {
                format!("{fps:.0}")
            } else {
                format!("{fps:.1}")
            }
        };
        let ms_text = if s.ms >= 99.5 {
            format!("{:.0} ms", s.ms)
        } else {
            format!("{:.1} ms", s.ms)
        };

        if mode == MODE_FPS {
            let used = self.text(self.font_head, 9, 6, 60, &rate(s.fps), COL_TEXT);
            let mut x = 9 + used + 4;
            x += self.caps(x, 10, 30, "fps", COL_DIM) + 10;
            match s.fg_fps {
                Some(fg) => {
                    x += self.caps(x, 10, 20, "fg", COL_DIM) + 4;
                    self.text(self.font_bold, x, 8, self.wide - x - 9, &rate(fg), COL_CYAN);
                }
                None => {
                    self.text(self.font_reg, x, 8, self.wide - x - 9, &ms_text, COL_DIM);
                }
            }
            return;
        }

        let vram_pct = if s.vram_budget > 0 {
            s.vram_used as f64 * 100.0 / s.vram_budget as f64
        } else {
            0.0
        };
        let gpu_idle = (s.c[1] / 1e3).min(s.ms);
        let gpu_busy = (s.ms - gpu_idle).max(0.0);
        let gpu_pct = if s.ms > 0.0 { gpu_busy * 100.0 / s.ms } else { 0.0 };
        let sys_used = s.sys_total.saturating_sub(s.sys_avail);
        let ram_pct = if s.sys_total > 0 {
            sys_used as f64 * 100.0 / s.sys_total as f64
        } else {
            0.0
        };
        let ram_col = if s.mem_load_pct >= 92 || gb(s.sys_avail) < 2.0 {
            COL_RED
        } else if s.mem_load_pct >= 82 || gb(s.sys_avail) < 4.5 {
            COL_AMBER
        } else {
            COL_GREEN
        };
        let temp_col = |t: Option<f32>| match t {
            Some(t) if t >= 90.0 => COL_RED,
            Some(t) if t >= 80.0 => COL_AMBER,
            _ => COL_TEXT,
        };
        let degrees = |t: Option<f32>| t.map_or_else(|| "--".to_owned(), |t| format!("{t:.0}\u{b0}C"));

        if mode == MODE_COMPACT {
            let used = self.text(self.font_head, 9, 3, 54, &rate(s.fps), COL_TEXT);
            self.caps(9 + used + 4, 7, 30, "fps", COL_DIM);
            let used = self.text(self.font_small, 10, 20, 44, &ms_text, COL_DIM);
            if let Some(fg) = s.fg_fps {
                let x = 10 + used + 8;
                let used = self.caps(x, 20, 16, "fg", COL_DIM);
                self.text(self.font_small, x + used + 3, 20, 40, &rate(fg), COL_CYAN);
            }
            self.graph(s, 104, 5, self.wide - 113, 22, false);
            let right = self.wide - 9;
            let mut x = 9;
            x = self.pair(x, 32, right, "1% low", &rate(s.low_1pct_fps), COL_TEXT);
            x = self.pair(x, 32, right, "cpu", &degrees(s.cpu_temp), temp_col(s.cpu_temp));
            x = self.pair(x, 32, right, "gpu", &degrees(s.gpu_temp), temp_col(s.gpu_temp));
            let _ = self.pair(x, 32, right, "vram", &format!("{vram_pct:.0}%"), pct_col(vram_pct, 82.0, 91.0));
            return;
        }

        // ── The readout: the frame rate, large; the frame time and the
        // frame generation rate under it ──
        let used = self.text(self.font_big, 9, 1, 72, &rate(s.fps), COL_TEXT);
        self.caps(9 + used + 4, 8, 30, "fps", COL_DIM);
        let used = self.text(self.font_small, 10, 34, 40, &ms_text, COL_DIM);
        if let Some(fg) = s.fg_fps {
            let x = 10 + used + 8;
            let used = self.caps(x, 34, 16, "fg", COL_DIM);
            self.text(self.font_small, x + used + 3, 34, 88 - x - used, &rate(fg), COL_CYAN);
        }

        // ── The frame-time graph ──
        let (gx, gw) = (100, 248);
        self.graph(s, gx, 5, gw, 38, true);

        // ── Meters ──
        let mx = gx + gw + 24;
        let mw = self.wide - mx - 9;
        self.meter(mx, 3, mw, "cpu", s.sys_cpu_pct / 100.0, &format!("{:.0}%", s.sys_cpu_pct), pct_col(s.sys_cpu_pct, 75.0, 92.0), s.cpu_temp);
        self.meter(mx, 14, mw, "gpu", gpu_pct / 100.0, &format!("{gpu_pct:.0}%"), COL_CYAN, s.gpu_temp);
        self.meter(
            mx,
            25,
            mw,
            "vram",
            vram_pct / 100.0,
            &format!("{:.1}/{:.1}G", gb(s.vram_used), gb(s.vram_budget)),
            pct_col(vram_pct, 82.0, 91.0),
            None,
        );
        self.meter(
            mx,
            36,
            mw,
            "ram",
            ram_pct / 100.0,
            &format!("{:.1}/{:.0}G", gb(sys_used), gb(s.sys_total)),
            ram_col,
            None,
        );

        self.fill_rect(9, 51, self.wide - 9, 52, COL_RULE);

        // ── Instruments: what the frames were made of ──
        let hitches = if s.hitches_10s == 0 { COL_TEXT } else { COL_RED };
        let tiles: [(&str, String, &str, COLORREF); 7] = [
            ("1% low", rate(s.low_1pct_fps), "fps", COL_TEXT),
            ("worst", format!("{:.0}", s.worst_ms), "ms", COL_TEXT),
            ("hitches", s.hitches_10s.to_string(), "/10s", hitches),
            ("draws", count(s.c[9] as u64), "", COL_TEXT),
            ("dropped", count(s.dropped), "", if s.dropped == 0 { COL_TEXT } else { COL_AMBER }),
            ("submit", format!("{:.1}", s.c[0] / 1e3), "ms", COL_TEXT),
            ("gpu wait", format!("{:.1}", s.c[3] / 1e3), "ms", COL_TEXT),
        ];
        let tw = (self.wide - 18) / tiles.len() as i32;
        for (i, (label, value, unit, col)) in tiles.iter().enumerate() {
            let x = 9 + i as i32 * tw;
            if i > 0 {
                self.fill_rect(x - 5, 57, x - 4, 77, COL_RULE);
            }
            self.tile(x, 56, tw - 8, label, value, unit, *col);
        }

        // ── What is shown and how ──
        let [ow, oh] = s.output_size;
        let [rw, rh] = s.render_size;
        let right = self.wide - 9;
        let keys = "F1 settings   F3 hide";
        let keys_w = 5 * keys.len() as i32 + 8;
        let room = right - keys_w - 10;
        let mut x = 9;
        let small = self.font_small;
        x = self.pair_in(small, x, 86, room, "render", &format!("{rw}x{rh}"), COL_DIM);
        x = self.pair_in(small, x, 86, room, "output", &format!("{ow}x{oh}"), COL_DIM);
        if s.render_size != s.output_size {
            x = self.pair_in(small, x, 86, room, "upscaler", s.upscaler.name, COL_DIM);
        }
        let fg = crate::framegen::hud_tag().trim_start_matches("FG:").to_ascii_lowercase();
        let _ = self.pair_in(small, x, 86, room, "frame gen", &fg, COL_DIM);
        self.caps(right - keys_w, 87, keys_w, keys, COL_FAINT);
    }

    /// What a first run is doing and what happens next.
    fn paint_notice(&self, known: usize, idle: u64) {
        let wide = NOTICE_SIZE.0 as i32;
        self.fill_px(
            RECT {
                left: 0,
                top: 0,
                right: self.w as i32,
                bottom: self.h as i32,
            },
            COL_BG,
        );
        self.fill_rect(0, 0, wide, 2, COL_AMBER);
        let room = wide - 18;
        let title = "First run: learning the game's pipelines";
        self.text(self.font_bold, 9, 6, room, title, COL_AMBER);
        let quiet = crate::pipeline::known::FIRST_RUN_QUIET.as_secs();
        let mut now = format!("{} found.", count(known as u64));
        // Once new ones stop for a moment: the time left.
        if idle >= 5
            && crate::pipeline::known::first_run_over(
                known,
                crate::pipeline::known::FIRST_RUN_QUIET,
            )
        {
            now += &format!(" Restarting in {} s.", quiet.saturating_sub(idle));
        }
        self.text(self.font_reg, 9, 21, room, &now, COL_CYAN);
        for (i, line) in [
            "Do not press anything or close the game.",
            "It restarts by itself, prepares them (several",
            "minutes) and opens again, ready to play.",
        ]
        .iter()
        .enumerate()
        {
            self.text(self.font_reg, 9, 35 + 14 * i as i32, room, line, COL_TEXT);
        }
    }

    /// The settings menu: a row for each setting (scrolling past
    /// `MENU_ROWS`), the selected one marked and described below, and how
    /// to use it in the footer.
    fn paint_menu(&self, m: &menu::Menu, saved: bool) {
        let wide = MENU_WIDE as i32;
        self.fill_px(
            RECT {
                left: 0,
                top: 0,
                right: self.w as i32,
                bottom: self.h as i32,
            },
            COL_BG,
        );
        self.text(self.font_head, 9, 6, 300, "Settings", COL_TEXT);
        let lines = m.lines();
        let at = lines
            .iter()
            .position(|l| *l == menu::Line::Row(m.selected))
            .unwrap_or(0);
        let shown = lines.len().min(MENU_ROWS);
        let first = at.saturating_sub(shown - 1).min(lines.len() - shown);
        let count = format!("{}/{}", m.selected + 1, m.rows());
        self.text(self.font_reg, wide - 80, 8, 70, &count, COL_DIM);
        let mut y = MENU_HEAD as i32;
        for line in &lines[first..first + shown] {
            let i = match *line {
                menu::Line::Row(i) => i,
                menu::Line::Header(name) => {
                    self.text(self.font_bold, 9, y, wide - 18, name, COL_CYAN);
                    y += MENU_ROW as i32;
                    continue;
                }
                menu::Line::Blank => {
                    y += MENU_ROW as i32;
                    continue;
                }
            };
            let chosen = i == m.selected;
            if let Some(action) = m.action_at(i) {
                if chosen {
                    self.fill_rect(3, y - 1, wide - 3, y + 14, COL_TRACK);
                    self.text(self.font_bold, 6, y, 10, ">", COL_CYAN);
                }
                let col = if chosen { COL_AMBER } else { COL_DIM };
                self.text(self.font_bold, 18, y, 290, action.label(), col);
                if let Some(value) = m.action_value(action) {
                    let value = format!("< {value} >");
                    let col = if chosen { COL_CYAN } else { COL_GREEN };
                    self.text(self.font_reg, 320, y, 330, &value, col);
                }
                y += MENU_ROW as i32;
                continue;
            }
            let (val, default) = m.effective(i);
            let (val, col) = match (val.is_empty(), default) {
                _ if m.attention_for(i).is_some() => ("! needs attention".to_owned(), COL_RED),
                (true, _) => ("not set".to_owned(), COL_DIM),
                (false, true) => (format!("{val} (default)"), COL_DIM),
                (false, false) => (val.to_owned(), if chosen { COL_CYAN } else { COL_GREEN }),
            };
            if chosen {
                self.fill_rect(3, y - 1, wide - 3, y + 14, COL_TRACK);
                self.text(self.font_bold, 6, y, 10, ">", COL_CYAN);
            }
            let label = if chosen { COL_TEXT } else { COL_DIM };
            self.text(self.font_reg, 18, y, 290, &m.settings[i].label, label);
            self.text(self.font_reg, 320, y, 330, &val, col);
            y += MENU_ROW as i32;
        }
        self.fill_rect(9, y + 3, wide - 9, y + 4, COL_RULE);
        let help = match (m.settings.get(m.selected), m.action()) {
            (Some(_), _) if m.attention_for(m.selected).is_some() => {
                m.attention_for(m.selected).unwrap_or_default()
            }
            (Some(s), _) => s.help.as_str(),
            (None, Some(a)) => a.help(),
            _ => "",
        };
        // Three lines of description, in characters of six units.
        let width = (wide - 18) as usize / 6 - 2;
        for (i, line) in menu::wrap(help, width, 3).iter().enumerate() {
            self.text(
                self.font_reg,
                9,
                y + 8 + 14 * i as i32,
                wide - 18,
                line,
                COL_TEXT,
            );
        }
        if let Some(s) = m.settings.get(m.selected) {
            let note = format!("Changes the setting: {}", s.name);
            self.text(self.font_reg, 9, y + 52, wide - 18, &note, COL_GREEN);
        }
        let footer = if saved {
            "Up/Down select  Left/Right change  Del reset  Enter apply  F10 save and restart  F1 close"
        } else {
            "VICTORY_MENU_FILE is not set: changes are not saved"
        };
        self.text(self.font_reg, 9, y + 68, wide - 18, footer, COL_DIM);
        self.text(
            self.font_reg,
            9,
            y + 82,
            wide - 18,
            "Changes are saved at once; they apply when the game restarts.",
            COL_AMBER,
        );
    }

    fn copy_to_upload(&self, dst: *mut u8, pitch: usize) {
        let row_bytes = (self.w as usize) * 4;
        // SAFETY: `self.bits` is a top-down `w * h * 4` BGRA DIB and `dst` is `pitch * h`.
        unsafe {
            for y in 0..self.h as usize {
                std::ptr::copy_nonoverlapping(
                    self.bits.add(y * row_bytes),
                    dst.add(y * pitch),
                    row_bytes,
                );
            }
        }
    }
}

fn compile_shader(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: static HLSL source and entry names.
    unsafe {
        D3DCompile(
            SHADER_SRC.as_ptr().cast(),
            SHADER_SRC.len(),
            s!("victory-hud"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            None,
        )?;
    }
    code.ok_or_else(windows::core::Error::empty)
}

struct GpuHud {
    format: DXGI_FORMAT,
    mode: u8,
    advance: i32,
    w: u32,
    h: u32,
    pitch: u32,
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    srv_heap: ID3D12DescriptorHeap,
    texture: ID3D12Resource,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    gdi: GdiSurface,
    turn: usize,
    fresh: bool,
    initialized: bool,
}

// SAFETY: free-threaded D3D12 resources + GdiSurface accessed only under presenter lock.
unsafe impl Send for GpuHud {}

impl GpuHud {
    fn new(host: &Host, format: DXGI_FORMAT, mode: u8, advance: i32) -> Option<Self> {
        let (wide, tall) = match mode {
            MODE_NOTICE => NOTICE_SIZE,
            MODE_COMPACT => COMPACT_SIZE,
            MODE_FPS => FPS_SIZE,
            MODE_MENU => menu_size(
                MENU.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map_or(1, |m| m.lines().len()),
            ),
            _ => FULL_SIZE,
        };
        let gdi = GdiSurface::new(wide, tall, advance)?;
        let (w, h) = (gdi.w, gdi.h);
        let vs = compile_shader(s!("vs"), s!("vs_5_1")).ok()?;
        let ps = compile_shader(s!("ps"), s!("ps_5_1")).ok()?;
        let pitch = (w * 4).next_multiple_of(256);
        let upload_bytes = u64::from(pitch) * u64::from(h);
        let uploads = (0..UPLOADS)
            .map(|_| host.upload_buffer(upload_bytes))
            .collect::<Option<Vec<_>>>()?;
        // SAFETY: plain D3D12 pipeline, texture, and SRV heap creation.
        unsafe {
            let device = &host.device;
            let bytes = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes(&vs)).ok()?;
            let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
                pShaderBytecode: b.GetBufferPointer(),
                BytecodeLength: b.GetBufferSize(),
            };
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs),
                PS: code(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                LogicOpEnable: false.into(),
                SrcBlend: D3D12_BLEND_SRC_ALPHA,
                DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_ONE,
                DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let pso = device.CreateGraphicsPipelineState(&desc).ok()?;

            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            };
            let tex_desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(w),
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                ..Default::default()
            };
            let mut texture: Option<ID3D12Resource> = None;
            device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &tex_desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut texture,
                )
                .ok()?;
            let texture = texture?;

            let srv_heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            device.CreateShaderResourceView(
                &texture,
                None,
                srv_heap.GetCPUDescriptorHandleForHeapStart(),
            );

            Some(Self {
                format,
                mode,
                advance,
                w,
                h,
                pitch,
                root,
                pso,
                srv_heap,
                texture,
                uploads,
                gdi,
                turn: 0,
                fresh: false,
                initialized: false,
            })
        }
    }

    fn update(&mut self, snapshot: Option<&Snapshot>) {
        if self.mode == MODE_MENU {
            let guard = MENU.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = guard.as_ref() {
                self.gdi.paint_menu(m, menu_file().is_some());
            }
        } else if let Some(snapshot) = snapshot {
            self.gdi.paint(snapshot, self.mode);
        }
        self.upload();
    }

    /// Hands what was painted to the next `blit`.
    fn upload(&mut self) {
        self.turn = (self.turn + 1) % UPLOADS;
        self.gdi
            .copy_to_upload(self.uploads[self.turn].1, self.pitch as usize);
        self.fresh = true;
    }
}

/// Copies a freshly painted HUD to its texture and draws it on `back` at `x`,
/// `y`.
fn blit(
    gpu: &mut GpuHud,
    host: &Host,
    list: &HostList,
    back: &ID3D12Resource,
    (x, y): (i32, i32),
    (draw_w, draw_h): (u32, u32),
) {
    let cmd = &list.list;
    // SAFETY: open command list, live backbuffer in COPY_DEST, live HUD resources.
    unsafe {
        if std::mem::take(&mut gpu.fresh) {
            if gpu.initialized {
                cmd.ResourceBarrier(&[transition(
                    &gpu.texture,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
            }
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&gpu.uploads[gpu.turn].0),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Width: gpu.w,
                            Height: gpu.h,
                            Depth: 1,
                            RowPitch: gpu.pitch,
                        },
                    },
                },
            };
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&gpu.texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            cmd.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            cmd.ResourceBarrier(&[transition(
                &gpu.texture,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
            gpu.initialized = true;
        }

        cmd.ResourceBarrier(&[transition(
            back,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        )]);
        let rtv = host.rtv(Some(back), None);
        cmd.OMSetRenderTargets(1, Some(&rtv), false, None);
        cmd.SetDescriptorHeaps(&[Some(gpu.srv_heap.clone())]);
        cmd.SetGraphicsRootSignature(&gpu.root);
        cmd.SetPipelineState(&gpu.pso);
        let dims = [
            draw_w as f32,
            draw_h as f32,
            gpu.gdi.ten_chars as f32 / 60.0,
        ];
        cmd.SetGraphicsRoot32BitConstants(0, 3, dims.as_ptr().cast(), 0);
        cmd.SetGraphicsRootDescriptorTable(1, gpu.srv_heap.GetGPUDescriptorHandleForHeapStart());
        cmd.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: x as f32,
            TopLeftY: y as f32,
            Width: draw_w as f32,
            Height: draw_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        cmd.RSSetScissorRects(&[RECT {
            left: x,
            top: y,
            right: x + draw_w as i32,
            bottom: y + draw_h as i32,
        }]);
        cmd.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        cmd.DrawInstanced(3, 1, 0, 0);
        cmd.ResourceBarrier(&[transition(
            back,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )]);
    }
}

pub(super) struct Panel {
    since: Instant,
    frames: u32,
    last: Instant,
    worst: f64,
    cost: Duration,
    before: Counters,
    cpu: CpuClock,
    frame_times_ms: VecDeque<f32>,
    hitches: VecDeque<Instant>,
    last_hitch: Option<(f64, Instant)>,
    /// The usual frame time, ms: an average that hitches do not move.
    usual_ms: f64,
    output_size: [u32; 2],
    snapshot: Option<Snapshot>,
    changed: bool,
    gpu: Option<GpuHud>,
    /// Replaced HUDs and the presents since, released after `RETIRE_AFTER`.
    retired: Vec<(GpuHud, u32)>,
    /// The (format, mode, scale) a HUD failed to build for; not retried.
    failed: Option<(DXGI_FORMAT, u8, i32)>,
    /// The first run's notice, and the second its text is of.
    notice: Option<(GpuHud, u64)>,
    keys: Hotkeys,
    menu_keys: MenuKeys,
    /// Draws so far at the last present (the world-drawn signal).
    drawn: u64,
    /// Generated frames shown so far, now and when the window began.
    generated: u64,
    generated_before: u64,
    /// The last temperatures read, and when.
    temps: (Option<f32>, Option<f32>),
    temps_at: Option<Instant>,
}

impl Panel {
    pub(super) fn new() -> Panel {
        let now = Instant::now();
        Panel {
            since: now,
            frames: 0,
            last: now,
            worst: 0.0,
            cost: Duration::ZERO,
            before: Counters::default(),
            cpu: CpuClock::default(),
            frame_times_ms: VecDeque::with_capacity(WINDOW_SAMPLES + 8),
            hitches: VecDeque::new(),
            last_hitch: None,
            usual_ms: 0.0,
            output_size: [2560, 1440],
            snapshot: None,
            changed: false,
            gpu: None,
            retired: Vec::new(),
            failed: None,
            notice: None,
            keys: Hotkeys::default(),
            menu_keys: MenuKeys::default(),
            drawn: 0,
            generated: 0,
            generated_before: 0,
            temps: (None, None),
            temps_at: None,
        }
    }

    pub(super) fn frame(&mut self, line: bool, generated: u64) {
        let drawn = crate::draw::drawn();
        victory_core::bench::note_frame(drawn.saturating_sub(self.drawn));
        self.drawn = drawn;
        self.generated = generated;
        self.keys.poll();
        self.menu_keys.poll();
        if menu_open() {
            self.frames = 0;
            return;
        }
        let mode = mode_cell().load(Ordering::Relaxed);
        if mode == MODE_HIDDEN {
            self.frames = 0;
            return;
        }
        let now = Instant::now();
        if self.frames == 0 && now.saturating_duration_since(self.last) > 2 * EVERY {
            self.since = now;
            self.last = now;
            self.worst = 0.0;
            self.before = Counters::now();
            self.cpu.sample(now);
            self.generated_before = generated;
            self.frames = 0;
        }
        let dt_ms = now.saturating_duration_since(self.last).as_secs_f64() * 1e3;
        self.last = now;
        if self.frames > 0 && dt_ms > 0.05 && dt_ms < 5000.0 {
            self.worst = self.worst.max(dt_ms);
            if self.frame_times_ms.len() >= WINDOW_SAMPLES {
                self.frame_times_ms.pop_front();
            }
            self.frame_times_ms.push_back(dt_ms as f32);
            let hitch = dt_ms >= HITCH_MS && self.usual_ms > 0.0 && dt_ms >= self.usual_ms * HITCH_TIMES;
            // A slower stretch (a busier place) becomes the usual within some
            // seconds; a lone long frame hardly moves it.
            let weight = if hitch { 0.03 } else { 0.1 };
            self.usual_ms = if self.usual_ms > 0.0 {
                self.usual_ms * (1.0 - weight) + dt_ms * weight
            } else {
                dt_ms
            };
            if hitch {
                self.hitches.push_back(now);
                self.last_hitch = Some((dt_ms, now));
            }
        }
        while self
            .hitches
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > Duration::from_secs(10))
        {
            self.hitches.pop_front();
        }
        self.frames += 1;

        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < EVERY && !(line && elapsed * 2 >= EVERY) {
            return;
        }
        let Some(host) = super::host() else { return };
        let frames = f64::from(self.frames.max(1));
        let secs = elapsed.as_secs_f64().max(1e-4);
        let ms = secs * 1e3 / frames;
        let fps = 1e3 / ms.max(0.001);

        let counters = Counters::now();
        let c = counters.since(self.before, frames);
        self.before = counters;

        self.cpu.sample(now);

        let low_1pct_fps = if !self.frame_times_ms.is_empty() {
            let mut sorted: Vec<f32> = self.frame_times_ms.iter().copied().collect();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let idx = ((sorted.len() as f64 * 0.99).floor() as usize).min(sorted.len() - 1);
            1e3 / f64::from(sorted[idx]).max(0.001)
        } else {
            fps
        };

        let [vram_budget, vram_used, _, _] = host.video_memory().unwrap_or_default();
        let (sys_total, sys_avail, _, mem_load_pct) = system_ram();
        let shown_generated = self.generated.saturating_sub(self.generated_before);
        self.generated_before = self.generated;
        let fg_fps = (shown_generated > 0).then(|| fps + shown_generated as f64 / secs);
        if self.temps_at.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1)) {
            self.temps = temperatures();
            self.temps_at = Some(now);
        }

        let upscaler = upscaler();

        let bars_start = self.frame_times_ms.len().saturating_sub(GRAPH_BARS);
        let bars_ms: Vec<f32> = self
            .frame_times_ms
            .iter()
            .skip(bars_start)
            .copied()
            .collect();

        self.snapshot = Some(Snapshot {
            fps,
            ms,
            low_1pct_fps,
            worst_ms: self.worst.max(ms),
            hitches_10s: self.hitches.len(),
            output_size: self.output_size,
            render_size: upscaler.render_size(self.output_size),
            upscaler,
            sys_cpu_pct: self.cpu.sys_pct,
            c,
            dropped: crate::draw::dropped_now(),
            vram_used,
            vram_budget,
            sys_total,
            sys_avail,
            mem_load_pct,
            bars_ms,
            fg_fps,
            cpu_temp: self.temps.0,
            gpu_temp: self.temps.1,
        });
        self.changed = true;
        self.since = now;
        self.frames = 0;
        self.worst = 0.0;
        self.cost = now.elapsed();
    }

    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        size: (u32, u32),
        frame: (u32, u32),
        format: DXGI_FORMAT,
    ) {
        self.draw_panel(host, list, back, size, frame, format);
        self.draw_notice(host, list, back, size, format);
    }

    /// A box at the bottom left saying what a first run is doing, not over the
    /// menu; ends the run once it has learned the pipelines.
    fn draw_notice(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        let Some((known, idle)) = crate::pipeline::known::learning() else {
            return;
        };
        if menu_open() {
            return;
        }
        if crate::pipeline::known::first_run_over(known, idle) {
            crate::pipeline::known::end_first_run();
            return;
        }
        let advance = advance_for(height);
        if self
            .notice
            .as_ref()
            .is_none_or(|(g, _)| (g.format, g.advance) != (format, advance))
        {
            if let Some((old, _)) = self.notice.take() {
                self.retired.push((old, 0));
            }
            self.notice = GpuHud::new(host, format, MODE_NOTICE, advance).map(|g| (g, u64::MAX));
        }
        let Some((gpu, shown)) = &mut self.notice else {
            return;
        };
        let second = self.since.elapsed().as_secs() ^ (idle.as_secs() << 32);
        if *shown != second || !gpu.initialized {
            *shown = second;
            gpu.gdi.paint_notice(known, idle.as_secs());
            gpu.upload();
        }
        let margin = (MARGIN * base_advance(height) + 3) / 6;
        let draw_w = gpu.w.min(width);
        let draw_h = gpu.h.min(height);
        let x = margin.min(width.saturating_sub(draw_w) as i32);
        let y = (height.saturating_sub(draw_h) as i32 - margin).max(0);
        blit(gpu, host, list, back, (x, y), (draw_w, draw_h));
    }

    fn draw_panel(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        frame: (u32, u32),
        format: DXGI_FORMAT,
    ) {
        // The title's output, which its render size is a scale of; `width` x
        // `height` is only where the panel goes (the window with black bars).
        self.output_size = [frame.0, frame.1];
        for (_, presents) in &mut self.retired {
            *presents += 1;
        }
        self.retired
            .retain(|(_, presents)| *presents <= RETIRE_AFTER);
        let in_menu = menu_open();
        let mode = if in_menu {
            MODE_MENU
        } else {
            mode_cell().load(Ordering::Relaxed)
        };
        if mode == MODE_HIDDEN {
            return;
        }
        let snapshot = self.snapshot.as_ref();
        if snapshot.is_none() && !in_menu {
            return;
        }
        let began = Instant::now();
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();

        let advance = if in_menu {
            let rows = MENU
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map_or(1, |m| m.lines().len());
            menu_advance(width, height, rows)
        } else {
            advance_for(height)
        };
        let key = (format, mode, advance);
        if self.failed == Some(key) {
            return;
        }
        if self
            .gpu
            .as_ref()
            .is_none_or(|g| (g.format, g.mode, g.advance) != key)
        {
            if let Some(old) = self.gpu.take() {
                self.retired.push((old, 0));
            }
            self.gpu = GpuHud::new(host, format, mode, advance);
            self.failed = self.gpu.is_none().then_some(key);
            self.changed = true;
        }
        let Some(gpu) = &mut self.gpu else { return };
        let menu_changed = MENU_CHANGED.swap(false, Ordering::Relaxed);
        if std::mem::take(&mut self.changed) || menu_changed || !gpu.initialized {
            gpu.update(snapshot);
        }

        // The edge gap follows the resolution only, so it stays the same in
        // every corner and at every F3 +/- size.
        let margin = (MARGIN * base_advance(height) + 3) / 6;
        let draw_w = gpu.w.min(width.saturating_sub(margin as u32 * 2).max(1));
        let draw_h = gpu.h.min(height.saturating_sub(margin as u32 * 2).max(1));
        let corner = CORNER.load(Ordering::Relaxed);
        let place = |size: u32, room: u32, far: bool| {
            let slack = room.saturating_sub(size) as i32;
            if far {
                (slack - margin).max(0)
            } else {
                margin.min(slack)
            }
        };
        let (x, y) = if in_menu {
            // Centred in the window.
            (
                (width.saturating_sub(draw_w) / 2) as i32,
                (height.saturating_sub(draw_h) / 2) as i32,
            )
        } else {
            (
                place(draw_w, width, corner & CORNER_RIGHT != 0),
                place(draw_h, height, corner & CORNER_BOTTOM != 0),
            )
        };

        blit(gpu, host, list, back, (x, y), (draw_w, draw_h));
        self.cost += began.elapsed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(stress: bool) -> Snapshot {
        let g = |v: f64| (v * (1u64 << 30) as f64) as u64;
        let mut c = [0.0; COUNTERS];
        c[0] = if stress { 88_400.0 } else { 28_000.0 };
        c[1] = if stress { 0.0 } else { 20_100.0 };
        c[3] = 3_400.0;
        c[4] = if stress { 41_700.0 } else { 9_300.0 };
        c[6] = 2_800.0;
        c[8] = if stress { 412.6 } else { 61.2 } * (1u64 << 20) as f64;
        c[9] = if stress { 31_877.0 } else { 10_599.0 };
        let bars = (0..GRAPH_BARS)
            .map(|i| {
                let base = if stress { 70.0 } else { 112.0 };
                base * (0.85 + ((i * 37) % 11) as f32 / 40.0) + if i % 41 == 7 { 120.0 } else { 0.0 }
            })
            .collect();
        Snapshot {
            fps: if stress { 9.4 } else { 8.7 },
            ms: if stress { 106.7 } else { 114.9 },
            low_1pct_fps: if stress { 4.1 } else { 6.2 },
            worst_ms: if stress { 1250.3 } else { 238.5 },
            hitches_10s: if stress { 120 } else { 2 },
            output_size: if stress { [3840, 2160] } else { [1920, 1080] },
            render_size: if stress { [1920, 1080] } else { [1280, 720] },
            upscaler: if stress {
                &Upscaler {
                    scale: 0.5,
                    name: "FSR 4 Performance",
                }
            } else {
                &Upscaler {
                    scale: 2.0 / 3.0,
                    name: "FSR 3",
                }
            },
            sys_cpu_pct: if stress { 99.0 } else { 80.0 },
            c,
            dropped: if stress { 1834 } else { 0 },
            vram_used: g(if stress { 23.41 } else { 6.12 }),
            vram_budget: g(if stress { 23.98 } else { 7.21 }),
            sys_total: g(if stress { 62.7 } else { 15.5 }),
            sys_avail: g(if stress { 1.52 } else { 3.4 }),
            mem_load_pct: if stress { 97 } else { 78 },
            bars_ms: bars,
            fg_fps: if stress { None } else { Some(17.1) },
            cpu_temp: Some(if stress { 93.0 } else { 62.0 }),
            gpu_temp: Some(if stress { 84.0 } else { 71.0 }),
        }
    }

    fn write_bmp(path: &std::path::Path, surf: &GdiSurface) {
        let (w, h) = (surf.w, surf.h);
        let size = (w * h * 4) as usize;
        let mut out = Vec::with_capacity(54 + size);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54 + size as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0; 24]);
        // SAFETY: the DIB is `w * h * 4` bytes.
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(surf.bits, size) });
        std::fs::write(path, out).unwrap();
    }

    /// Renders the HUD with GDI into BMPs in the folder `VICTORY_PANEL_PREVIEW`
    /// names, for a look at the layout without the game:
    /// `cargo test -p victory-gpu panel::tests::preview -- --ignored`.
    #[test]
    #[ignore]
    fn preview() {
        let dir = std::path::PathBuf::from(
            std::env::var("VICTORY_PANEL_PREVIEW").unwrap_or_else(|_| ".".to_owned()),
        );
        for (name, height) in [("1080p", 1080u32), ("1440p", 1440), ("2160p", 2160)] {
            for step in [-2, 0, 2] {
                let advance = base_advance(height) + step;
                for (mode, (wide, tall), mode_name) in [
                    (MODE_FULL, FULL_SIZE, "full"),
                    (MODE_COMPACT, COMPACT_SIZE, "compact"),
                    (MODE_FPS, FPS_SIZE, "fps"),
                ] {
                    for stress in [false, true] {
                        let surf = GdiSurface::new(wide, tall, advance).unwrap();
                        surf.paint(&sample(stress), mode);
                        let tag = if stress { "stress" } else { "shot" };
                        write_bmp(
                            &dir.join(format!("{name}-{step:+}-{mode_name}-{tag}.bmp")),
                            &surf,
                        );
                    }
                }
            }
        }
    }
}
