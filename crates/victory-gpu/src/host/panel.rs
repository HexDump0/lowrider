//! Live statistics overlay in the Lowrider look (`VICTORY_PANEL=1` or
//! `VICTORY_PANEL=compact` or `fps`); art: `docs/art/lowrider/`.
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
//! Drawn with GDI into a 32-bit memory DIB (Oswald, embedded: `brand`),
//! with the baked badge on top, every 250 ms, and blended into a corner of
//! the swapchain backbuffer as smoked glass (84% opacity, the badge solid).
//! Every text slot is measured: a value that would not fit is drawn tighter
//! instead of cut.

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
use windows::core::{PCSTR, s};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ADD, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1, VK_F3, VK_F10, VK_LEFT,
    VK_NUMPAD0, VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SUBTRACT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Host, HostList, transition};
use crate::brand;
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
const FPS_SIZE: (u32, u32) = (300, 56);
/// The first run's notice, a box at the bottom right.
const MODE_NOTICE: u8 = 5;
const NOTICE_SIZE: (u32, u32) = (560, 150);
/// Width in design pixels, and the most setting rows shown at once (more
/// scroll).
const MENU_WIDE: u32 = 880;
const MENU_ROWS: usize = 22;
/// Design pixels: the title, a row, and the description and footer below
/// the rows.
const MENU_HEAD: u32 = 44;
const MENU_ROW: u32 = 22;
const MENU_FOOT: u32 = 148;

/// The character width in pixels that fits the menu in the window: about
/// 62% of its height and 72% of its width, never under the panel's own size.
fn menu_advance(width: u32, height: u32, rows: usize) -> i32 {
    let (wide, tall) = menu_size(rows);
    let by_height = height as f64 * 0.62 * 8.0 / f64::from(tall);
    let by_width = width as f64 * 0.72 * 8.0 / f64::from(wide);
    (by_height.min(by_width).round() as i32).clamp(base_advance(height), ADVANCE_MAX)
}

/// The menu's size in units for `rows` settings.
fn menu_size(rows: usize) -> (u32, u32) {
    (
        MENU_WIDE,
        MENU_HEAD + MENU_ROW * rows.min(MENU_ROWS) as u32 + MENU_FOOT,
    )
}

/// Layout size in design pixels: the art's at a 1080p output
/// (`docs/art/lowrider/hud.css`); the panel scales evenly with
/// [`scale_of`].
const FULL_SIZE: (u32, u32) = (760, 280);
const COMPACT_SIZE: (u32, u32) = (420, 145);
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


const SHADER_SRC: &str = r#"
#define RS "RootConstants(num32BitConstants=3, b0, visibility=SHADER_VISIBILITY_PIXEL), DescriptorTable(SRV(t0, numDescriptors=1), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP)"
cbuffer Size : register(b0) { float2 uv_max; float unused; };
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

// The painted panel carries its own alpha (GdiSurface::finish); the part
// of the texture in use is [0, uv_max).
[RootSignature(RS)]
float4 ps(V v) : SV_Target {
    return hud.SampleLevel(samp, v.uv * uv_max, 0);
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

fn pct_col(pct: f64, warn: f64, crit: f64) -> COLORREF {
    if pct >= crit {
        brand::BAD
    } else if pct >= warn {
        brand::WARN
    } else {
        brand::INK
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

/// `n` with thousands separated by commas: "109,444".
fn count_commas(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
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
    /// "FSR 3.1", or the title's own upscaler.
    upscaler_name: String,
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
    /// Pixels per design pixel: the art (`docs/art/lowrider/hud.css`) is
    /// drawn for a 1080p output at 1.0.
    scale: f32,
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    /// Fonts made so far, by pixel size and weight.
    fonts: std::cell::RefCell<Vec<(i32, brand::Weight, HFONT)>>,
    /// Rectangles drawn opaque (the badge), in pixels.
    solid: std::cell::RefCell<Vec<RECT>>,
    /// Width in pixels the content uses (the fps mode is as wide as its text).
    used_w: std::cell::Cell<u32>,
    bits: *mut u8,
}

// SAFETY: owned exclusively by `Panel` under the presenter mutex.
unsafe impl Send for GdiSurface {}

impl Drop for GdiSurface {
    fn drop(&mut self) {
        // SAFETY: resources created by `GdiSurface::new`.
        unsafe {
            let _ = SelectObject(self.dc, self.old_bmp);
            for (_, _, f) in self.fonts.borrow().iter() {
                let _ = DeleteObject((*f).into());
            }
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Pixels per design pixel for a character width of `advance` (8 at 1080p).
fn scale_of(advance: i32) -> f32 {
    advance as f32 / 8.0
}

impl GdiSurface {
    /// A surface `wide` x `tall` design pixels at `advance`'s scale.
    fn new(wide: u32, tall: u32, advance: i32) -> Option<Self> {
        let scale = scale_of(advance);
        let w = ((wide as f32 * scale).round() as u32).max(1);
        let h = ((tall as f32 * scale).round() as u32).max(1);
        // SAFETY: self-contained GDI memory DC + top-down 32-bit BGRA DIB section.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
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
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old_bmp = SelectObject(dc, bmp.into());
            let _ = SetBkMode(dc, TRANSPARENT);
            Some(Self {
                w,
                h,
                scale,
                dc,
                bmp,
                old_bmp,
                fonts: Default::default(),
                solid: Default::default(),
                used_w: std::cell::Cell::new(w),
                bits: bits.cast(),
            })
        }
    }

    /// Design pixels to pixels.
    fn s(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// Pixels to design pixels.
    fn d(&self, px: i32) -> f32 {
        px as f32 / self.scale
    }

    fn font(&self, size: f32, weight: brand::Weight) -> HFONT {
        let px = self.s(size).max(4);
        let mut fonts = self.fonts.borrow_mut();
        if let Some(&(_, _, f)) = fonts.iter().find(|(p, w, _)| *p == px && *w == weight) {
            return f;
        }
        let f = brand::font(px, weight);
        fonts.push((px, weight, f));
        f
    }

    /// Letter spacing of `em` (as CSS `letter-spacing`) at `size`, in pixels.
    fn spacing(&self, size: f32, em: f32) -> i32 {
        (size * em * self.scale).round() as i32
    }

    fn clear(&self) {
        brand::fill(self.dc, 0, 0, self.w as i32, self.h as i32, brand::COL_BG);
        self.solid.borrow_mut().clear();
        self.used_w.set(self.w);
    }

    fn fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, col: COLORREF) {
        brand::fill(self.dc, self.s(x0), self.s(y0), self.s(x1), self.s(y1), col);
    }

    /// Text of `size` design pixels, capitals centred on `mid`, from `x`,
    /// within `max_w`; returns the width drawn in design pixels.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, size: f32, weight: brand::Weight, x: f32, mid: f32, max_w: f32, s: &str, col: COLORREF, em: f32) -> f32 {
        let font = self.font(size, weight);
        let px = brand::text(
            self.dc,
            font,
            self.s(x),
            self.s(mid),
            self.s(x + max_w) - self.s(x),
            s,
            col,
            self.spacing(size, em),
        );
        self.d(px)
    }

    /// [`Self::text`] ending at `right`; returns the width.
    #[allow(clippy::too_many_arguments)]
    fn text_right(&self, size: f32, weight: brand::Weight, right: f32, mid: f32, s: &str, col: COLORREF, em: f32) -> f32 {
        let font = self.font(size, weight);
        let px = brand::text_right(self.dc, font, self.s(right), self.s(mid), s, col, self.spacing(size, em));
        self.d(px)
    }

    fn width(&self, size: f32, weight: brand::Weight, s: &str, em: f32) -> f32 {
        self.d(brand::width(self.dc, self.font(size, weight), s, self.spacing(size, em)))
    }

    /// A value with its unit after it on the same baseline: the width.
    #[allow(clippy::too_many_arguments)]
    fn value_unit(&self, size: f32, unit_size: f32, x: f32, mid: f32, max_w: f32, value: &str, unit: &str, col: COLORREF) -> f32 {
        let used = self.text(size, brand::Weight::Semi, x, mid, max_w, value, col, 0.03);
        if unit.is_empty() {
            return used;
        }
        // Same baseline: capitals are 0.81 em.
        let unit_mid = mid + (size - unit_size) * 0.81 / 2.0;
        let gap = 3.0;
        used + gap
            + self.text(unit_size, brand::Weight::Medium, x + used + gap, unit_mid, max_w - used - gap, unit, brand::DIM, 0.03)
    }

    /// The badge, opaque, in `(x, y, w, h)` design pixels.
    fn badge(&self, x: f32, y: f32, w: f32, h: f32) {
        let (px, py, pw, ph) = (self.s(x), self.s(y), self.s(x + w) - self.s(x), self.s(y + h) - self.s(y));
        match brand::badge() {
            Some(img) => brand::draw_image(self.dc, img, px, py, pw, ph),
            None => brand::fill(self.dc, px, py, px + pw, py + ph, brand::FG),
        }
        self.solid.borrow_mut().push(RECT {
            left: px,
            top: py,
            right: px + pw,
            bottom: py + ph,
        });
    }

    /// The frame-time bars in `(x0..x1, top..bottom)`: one per frame, newest
    /// at the right, on a scale that fits the recent frames. A frame well
    /// over the usual (the median) is pink: a steady 9 fps reads calm, a
    /// hitch stands out.
    fn bars(&self, s: &Snapshot, x0: f32, x1: f32, top: f32, bottom: f32) {
        let (bar, gap) = (4.0, 2.0);
        let n = (((x1 - x0) + gap) / (bar + gap)).floor().max(1.0) as usize;
        let slice = &s.bars_ms[s.bars_ms.len().saturating_sub(n)..];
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
        let wanted = (pick(0.9) * 1.6).max(40.0);
        let top_ms = [50.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0]
            .into_iter()
            .find(|&t| t >= wanted)
            .unwrap_or(1000.0);
        let h = bottom - top;
        // Right-aligned: the newest bar ends at `x1`.
        let first = x1 - slice.len() as f32 * (bar + gap) + gap;
        for (i, &ft) in slice.iter().enumerate() {
            let ft = f64::from(ft);
            let x = first + i as f32 * (bar + gap);
            let frac = (ft / top_ms).clamp(0.04, 1.0) as f32;
            let col = if ft > median * 1.6 && ft > 40.0 { brand::BAD } else { brand::FG };
            self.fill(x, bottom - h * frac, x + bar, bottom, col);
        }
    }

    /// One meter row: label, a thin track filled to `frac`, the value
    /// (right-aligned at `right`) and a dim note after it (a temperature).
    #[allow(clippy::too_many_arguments)]
    fn meter(&self, x: f32, right: f32, mid: f32, label: &str, frac: f64, bar: COLORREF, value: &str, value_col: COLORREF, note: Option<String>) {
        use brand::Weight::*;
        self.text(15.0, Medium, x, mid, 44.0, label, brand::DIM, 0.08);
        let mut end = right;
        if let Some(note) = note {
            end -= self.text_right(15.0, Medium, end, mid, &note, brand::DIM, 0.03) + 6.0;
        }
        end -= self.text_right(15.0, Semi, end, mid, value, value_col, 0.03);
        // The track ends at the same place on every row, or short of a
        // value too long for that.
        let (tx0, tx1) = (x + 52.0, (right - 70.0).min(end - 10.0));
        self.fill(tx0, mid - 3.0, tx1, mid + 4.0, brand::TRACK);
        let filled = tx0 + (tx1 - tx0).max(0.0) * frac.clamp(0.0, 1.0) as f32;
        self.fill(tx0, mid - 3.0, filled, mid + 4.0, bar);
    }

    /// Sets each pixel's alpha: the badge opaque, the rest the panel's
    /// smoked glass, more opaque where something is drawn on it.
    fn finish(&self) {
        let (w, h) = (self.w as usize, self.h as usize);
        let solid = self.solid.borrow();
        let (br, bg, bb) = brand::BG;
        // SAFETY: the DIB is `w * h * 4` bytes and GDI is done with it.
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits, w * h * 4) };
        for y in 0..h {
            let row = &mut px[y * w * 4..(y + 1) * w * 4];
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                let inside = solid.iter().any(|r| {
                    (x as i32) >= r.left && (x as i32) < r.right && (y as i32) >= r.top && (y as i32) < r.bottom
                });
                p[3] = if inside {
                    255
                } else {
                    let diff = (p[0].abs_diff(bb)).max(p[1].abs_diff(bg)).max(p[2].abs_diff(br));
                    let fg = (f32::from(diff) / 255.0 * 8.0).min(1.0);
                    ((brand::BG_ALPHA + (0.98 - brand::BG_ALPHA) * fg) * 255.0).round() as u8
                };
            }
        }
    }

    fn paint(&self, s: &Snapshot, mode: u8) {
        use brand::Weight::*;
        self.clear();
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        let rate = |fps: f64| {
            if fps >= 99.95 {
                format!("{fps:.0}")
            } else {
                format!("{fps:.1}")
            }
        };
        // The shown rate (with generated frames) is whole from 10 up.
        let shown = |fps: f64| {
            if fps >= 9.95 {
                format!("{fps:.0}")
            } else {
                format!("{fps:.1}")
            }
        };
        let ms = format!("{:.0} MS", s.ms);

        if mode == MODE_FPS {
            // "17 SHOWN 8.5 REAL", or "8.5 FPS 118 MS" without frame generation.
            let mid = 28.0;
            let mut x = 12.0;
            let big = |x: f32, v: &str, col| self.text(30.0, Semi, x, mid, 200.0, v, col, 0.03);
            let lab = |x: f32, v: &str| self.text(14.0, Medium, x, mid + 4.0, 100.0, v, brand::DIM, 0.03);
            match s.fg_fps {
                Some(fg) => {
                    x += big(x, &shown(fg), brand::INK) + 8.0;
                    x += lab(x, "SHOWN") + 8.0;
                    x += big(x, &rate(s.fps), brand::REAL) + 8.0;
                    x += lab(x, "REAL");
                }
                None => {
                    x += big(x, &rate(s.fps), brand::REAL) + 8.0;
                    x += lab(x, "FPS") + 8.0;
                    x += lab(x, &ms);
                }
            }
            self.used_w.set((self.s(x + 12.0) as u32).min(self.w));
            self.finish();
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
            brand::BAD
        } else if s.mem_load_pct >= 82 || gb(s.sys_avail) < 4.5 {
            brand::WARN
        } else {
            brand::INK
        };
        let vram_col = pct_col(vram_pct, 82.0, 91.0);
        let temp_col = |t: Option<f32>| match t {
            Some(t) if t >= 90.0 => brand::BAD,
            Some(t) if t >= 80.0 => brand::WARN,
            _ => brand::INK,
        };
        // ASCII only: "71C".
        let degrees = |t: Option<f32>| t.map_or_else(|| "--".to_owned(), |t| format!("{t:.0}C"));
        let fg_state = crate::framegen::hud_tag().trim_start_matches("FG:");
        let (fg_text, fg_col) = match fg_state {
            "ON" | "DIRECT" => ("ON", brand::FG),
            "ML" => ("ML", brand::FG),
            "OFF" => ("OFF", brand::DIM),
            other => (other, brand::WARN),
        };

        if mode == MODE_COMPACT {
            // 420 x 145: badge; the shown rate large with the real one under
            // it; the graph; then 1% low, temperatures and VRAM.
            self.badge(0.0, 0.0, 150.0, 30.0);
            let (big, sub) = match s.fg_fps {
                Some(fg) => (shown(fg), Some(rate(s.fps))),
                None => (rate(s.fps), None),
            };
            let big_col = if sub.is_some() { brand::INK } else { brand::REAL };
            let bw = self.text(46.0, Semi, 12.0, 61.0, 140.0, &big, big_col, 0.03);
            let mut sw = match &sub {
                Some(real) => {
                    let w = self.text(15.0, Medium, 12.0, 92.0, 140.0, "SHOWN   REAL ", brand::DIM, 0.03);
                    w + self.text(15.0, Semi, 12.0 + w, 92.0, 60.0, real, brand::REAL, 0.03)
                }
                None => self.text(15.0, Medium, 12.0, 92.0, 140.0, &format!("FPS   {ms}"), brand::DIM, 0.03),
            };
            sw = sw.max(bw);
            self.bars(s, 12.0 + sw + 14.0, 408.0, 46.0, 98.0);
            self.fill(12.0, 107.0, 408.0, 108.0, brand::RULE);
            let pairs: [(&str, String, COLORREF); 4] = [
                ("1% LOW", rate(s.low_1pct_fps), brand::INK),
                ("CPU", degrees(s.cpu_temp), temp_col(s.cpu_temp)),
                ("GPU", degrees(s.gpu_temp), temp_col(s.gpu_temp)),
                ("VRAM", format!("{vram_pct:.0}%"), vram_col),
            ];
            let widths: Vec<f32> = pairs
                .iter()
                .map(|(l, v, _)| self.width(15.0, Medium, l, 0.03) + 5.0 + self.width(15.0, Semi, v, 0.03))
                .collect();
            let gap = (396.0 - widths.iter().sum::<f32>()) / 3.0;
            let mut x = 12.0;
            for ((label, value, col), w) in pairs.iter().zip(&widths) {
                let lw = self.text(15.0, Medium, x, 126.0, 120.0, label, brand::DIM, 0.03);
                self.text(15.0, Semi, x + lw + 5.0, 126.0, 120.0, value, *col, 0.03);
                x += w + gap;
            }
            self.finish();
            return;
        }

        // FULL, 760 x 280.
        self.badge(0.0, 0.0, 180.0, 36.0);
        self.text_right(15.0, Regular, 746.0, 18.0, "F1 SETTINGS   F3 HIDE", brand::FAINT, 0.06);

        // The real rate large in yellow; the shown one beside it with frame
        // generation.
        let real = rate(s.fps);
        let rw = self.text(58.0, Semi, 14.0, 88.0, 150.0, &real, brand::REAL, 0.03);
        let real_label = if s.fg_fps.is_some() {
            format!("REAL FPS  {ms}")
        } else {
            format!("FPS  {ms}")
        };
        let lw = self.text(15.0, Medium, 14.0, 125.0, 170.0, &real_label, brand::DIM, 0.08);
        let mut x = 14.0 + rw.max(lw) + 18.0;
        if let Some(fg) = s.fg_fps {
            let sw = self.text(58.0, Semi, x, 88.0, 150.0, &shown(fg), brand::INK, 0.03);
            let lw = self.text(15.0, Medium, x, 125.0, 170.0, &format!("SHOWN  FG {fg_text}"), brand::DIM, 0.08);
            x += sw.max(lw) + 18.0;
        }
        self.bars(s, x, 518.0, 68.0, 126.0);

        // Meters.
        let (mx, mr) = (536.0, 746.0);
        self.meter(mx, mr, 58.0, "CPU", s.sys_cpu_pct / 100.0, pct_col(s.sys_cpu_pct, 75.0, 92.0), &format!("{:.0}%", s.sys_cpu_pct), pct_col(s.sys_cpu_pct, 75.0, 92.0), s.cpu_temp.map(|_| degrees(s.cpu_temp)));
        self.meter(mx, mr, 85.0, "GPU", gpu_pct / 100.0, brand::FG, &format!("{gpu_pct:.0}%"), brand::INK, s.gpu_temp.map(|_| degrees(s.gpu_temp)));
        self.meter(mx, mr, 112.0, "VRAM", vram_pct / 100.0, vram_col, &format!("{:.1}/{:.1}G", gb(s.vram_used), gb(s.vram_budget)), vram_col, None);
        self.meter(mx, mr, 139.0, "RAM", ram_pct / 100.0, ram_col, &format!("{:.1}/{:.0}G", gb(sys_used), gb(s.sys_total)), ram_col, None);

        self.fill(14.0, 160.0, 746.0, 161.0, brand::RULE);

        // Instruments: what the frames were made of.
        let hitches = if s.hitches_10s == 0 { brand::INK } else { brand::BAD };
        let tiles: [(&str, String, &str, COLORREF); 7] = [
            ("1% LOW", rate(s.low_1pct_fps), "FPS", brand::INK),
            ("WORST", format!("{:.0}", s.worst_ms), "MS", brand::INK),
            ("HITCHES", s.hitches_10s.to_string(), "/10S", hitches),
            ("DRAWS", count_commas(s.c[9] as u64), "", brand::INK),
            ("DROPPED", count(s.dropped), "", if s.dropped == 0 { brand::INK } else { brand::WARN }),
            ("SUBMIT", format!("{:.1}", s.c[0] / 1e3), "MS", brand::INK),
            ("GPU WAIT", format!("{:.1}", s.c[3] / 1e3), "MS", brand::INK),
        ];
        let cw = 732.0 / tiles.len() as f32;
        for (i, (label, value, unit, col)) in tiles.iter().enumerate() {
            let cx = 14.0 + i as f32 * cw;
            let tx = if i == 0 { cx } else { cx + 8.0 };
            if i > 0 {
                self.fill(cx, 168.0, cx + 1.0, 226.0, brand::RULE);
            }
            self.text(13.0, Medium, tx, 180.0, cw - 10.0, label, brand::DIM, 0.07);
            self.value_unit(26.0, 14.0, tx, 210.0, cw - 10.0, value, unit, *col);
        }

        // What is shown and how.
        self.fill(14.0, 237.0, 746.0, 238.0, brand::RULE);
        let ([rw_, rh], [ow, oh]) = (s.render_size, s.output_size);
        let mut x = 14.0;
        let mut pair = |label: &str, value: &str, col: COLORREF| {
            if x > 700.0 {
                return;
            }
            let lw = self.text(16.0, Medium, x, 258.0, 746.0 - x, label, brand::DIM, 0.03);
            let vw = self.text(16.0, Semi, x + lw + 6.0, 258.0, 746.0 - x - lw - 6.0, value, col, 0.03);
            x += lw + 6.0 + vw + 22.0;
        };
        pair("RENDER", &format!("{rw_}x{rh}"), brand::INK);
        pair("OUTPUT", &format!("{ow}x{oh}"), brand::INK);
        if s.render_size != s.output_size {
            pair("UPSCALER", &s.upscaler_name, brand::INK);
        }
        pair("FRAME GEN", fg_text, fg_col);
        self.finish();
    }

    /// What a first run is doing, in the loading screen's panel: 560 x 150.
    fn paint_notice(&self, known: usize, idle: u64) {
        use brand::Weight::*;
        self.clear();
        let (x, right) = (20.0, 540.0);
        self.text(20.0, Semi, x, 30.0, 500.0, "LEARNING SHADERS", brand::WARN, 0.06);
        self.text(18.0, Regular, x, 62.0, 500.0, "FIRST LAUNCH ONLY, KEEP THE GAME OPEN", brand::INK, 0.0);
        self.text(18.0, Regular, x, 88.0, 500.0, "RESTARTS BY ITSELF", brand::INK, 0.0);
        self.text(15.0, Medium, x, 117.0, 300.0, &format!("{} FOUND", count_commas(known as u64)), brand::SOFT, 0.05);
        let quiet = crate::pipeline::known::FIRST_RUN_QUIET.as_secs();
        // Once new ones stop for a moment: the countdown to the restart.
        if idle >= 5 && crate::pipeline::known::first_run_over(known, crate::pipeline::known::FIRST_RUN_QUIET) {
            let left = quiet.saturating_sub(idle);
            self.text_right(15.0, Medium, right, 117.0, &format!("RESTART IN {left} S"), brand::SOFT, 0.05);
            self.fill(x, 131.0, right, 136.0, brand::BAR_TRACK);
            let frac = idle.min(quiet) as f32 / quiet.max(1) as f32;
            let (x0, x1) = (self.s(x), self.s(right));
            brand::sunset_bar(self.dc, x0, self.s(131.0), x0 + ((x1 - x0) as f32 * frac) as i32, self.s(136.0), x1 - x0);
        }
        self.finish();
    }

    /// The settings menu: a row for each setting (scrolling past
    /// `MENU_ROWS`), the selected one marked and described below, and how
    /// to use it in the footer.
    fn paint_menu(&self, m: &menu::Menu, saved: bool) {
        use brand::Weight::*;
        self.clear();
        let wide = MENU_WIDE as f32;
        let row = MENU_ROW as f32;
        self.text(22.0, Semi, 16.0, 22.0, 400.0, "SETTINGS", brand::WARN, 0.06);
        let lines = m.lines();
        let at = lines
            .iter()
            .position(|l| *l == menu::Line::Row(m.selected))
            .unwrap_or(0);
        let shown = lines.len().min(MENU_ROWS);
        let first = at.saturating_sub(shown - 1).min(lines.len() - shown);
        let count = format!("{} / {}", m.selected + 1, m.rows());
        self.text_right(15.0, Medium, wide - 16.0, 22.0, &count, brand::FAINT, 0.05);
        let (label_x, value_x) = (30.0, 430.0);
        let mut y = MENU_HEAD as f32;
        for line in &lines[first..first + shown] {
            let mid = y + row / 2.0;
            let i = match *line {
                menu::Line::Row(i) => i,
                menu::Line::Header(name) => {
                    self.text(14.0, Semi, 16.0, mid, wide - 32.0, &name.to_uppercase(), brand::FG, 0.08);
                    y += row;
                    continue;
                }
                menu::Line::Blank => {
                    y += row;
                    continue;
                }
            };
            let chosen = i == m.selected;
            if chosen {
                self.fill(6.0, y, wide - 6.0, y + row, brand::TRACK);
                self.fill(6.0, y, 10.0, y + row, brand::FG);
            }
            if let Some(action) = m.action_at(i) {
                let col = if chosen { brand::INK } else { brand::DIM };
                self.text(16.0, Semi, label_x, mid, value_x - label_x - 10.0, action.label(), col, 0.02);
                if let Some(value) = m.action_value(action) {
                    let col = if chosen { brand::REAL } else { brand::INK };
                    self.text(16.0, Medium, value_x, mid, wide - value_x - 16.0, &format!("< {value} >"), col, 0.02);
                }
                y += row;
                continue;
            }
            let (val, default) = m.effective(i);
            let (val, col) = match (val.is_empty(), default) {
                _ if m.attention_for(i).is_some() => ("! needs attention".to_owned(), brand::BAD),
                (true, _) => ("not set".to_owned(), brand::FAINT),
                (false, true) => (format!("{val} (default)"), brand::DIM),
                (false, false) => (val.to_owned(), if chosen { brand::REAL } else { brand::INK }),
            };
            let label = if chosen { brand::INK } else { brand::DIM };
            self.text(16.0, Regular, label_x, mid, value_x - label_x - 10.0, &m.settings[i].label, label, 0.02);
            self.text(16.0, Medium, value_x, mid, wide - value_x - 16.0, &val, col, 0.02);
            y += row;
        }
        self.fill(16.0, y + 5.0, wide - 16.0, y + 6.0, brand::RULE);
        let help = match (m.settings.get(m.selected), m.action()) {
            (Some(_), _) if m.attention_for(m.selected).is_some() => {
                m.attention_for(m.selected).unwrap_or_default()
            }
            (Some(s), _) => s.help.as_str(),
            (None, Some(a)) => a.help(),
            _ => "",
        };
        // Three lines of description, wrapped by characters of about 8 px.
        let width = ((wide - 32.0) / 8.0) as usize;
        for (i, line) in menu::wrap(help, width, 3).iter().enumerate() {
            self.text(16.0, Regular, 16.0, y + 24.0 + 22.0 * i as f32, wide - 32.0, line, brand::INK, 0.0);
        }
        if let Some(s) = m.settings.get(m.selected) {
            self.text(14.0, Medium, 16.0, y + 92.0, wide - 32.0, &s.name, brand::FG, 0.04);
        }
        let footer = if saved {
            "UP/DOWN SELECT   LEFT/RIGHT CHANGE   DEL RESET   ENTER APPLY   F10 SAVE AND RESTART   F1 CLOSE"
        } else {
            "VICTORY_MENU_FILE NOT SET: CHANGES ARE NOT SAVED"
        };
        self.text(13.0, Medium, 16.0, y + 116.0, wide - 32.0, footer, brand::FAINT, 0.05);
        self.text(13.0, Medium, 16.0, y + 136.0, wide - 32.0, "SAVED AT ONCE, APPLIES AT NEXT START", brand::WARN, 0.05);
        self.finish();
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
            draw_w as f32 / gpu.w as f32,
            draw_h as f32 / gpu.h as f32,
            0.0,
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
        // The sizes the host upscaler was last given (VICTORY_FFX_SCALE moves
        // them), else what the loader's switches say.
        let (render_size, upscaler_name) = match crate::external::upscaled() {
            Some((render, _)) => (
                render,
                crate::external::upscaler_version()
                    .map_or_else(|| upscaler.name.to_owned(), |v| format!("FSR {v}")),
            ),
            None => (upscaler.render_size(self.output_size), upscaler.name.to_owned()),
        };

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
            render_size,
            upscaler_name,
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

    /// A box at the bottom right saying what a first run is doing, not over the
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
        let x = (width.saturating_sub(draw_w) as i32 - margin).max(0);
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
        let draw_w = gpu
            .gdi
            .used_w
            .get()
            .min(width.saturating_sub(margin as u32 * 2).max(1));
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
            upscaler_name: if stress { "FSR 4 Performance" } else { "FSR 3.1" }.to_owned(),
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
                        if mode == MODE_FULL && !stress {
                            let notice = GdiSurface::new(NOTICE_SIZE.0, NOTICE_SIZE.1, advance).unwrap();
                            notice.paint_notice(104_230, 40);
                            write_bmp(&dir.join(format!("{name}-{step:+}-notice.bmp")), &notice);
                        }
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
