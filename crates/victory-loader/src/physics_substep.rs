//! The title's physics in steps no longer than asked
//! (`VICTORY_PHYSICS_SUBSTEP_MS=<20-67>`, off without it), so that a long
//! frame step (`VICTORY_GAME_STEP_MS=100` keeps the world at real speed below
//! 15 frames a second) is simulated as several short ones. Boats bounce at a
//! 100 ms step and are calm at 67 ms (the title's own longest step): their
//! physics is not made for steps that long.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! the game skeleton registers the update of the system named "CPhysics"
//! (joaat 0x782937ba, +0x589fe93); it runs `CPhysics::Update` (+0x390df70,
//! the hash of "CPhysics::Update" is in its crash context, +0x390e0c0). That
//! reads the frame step (+0xabbef4c), keeps a copy (+0x92e3308) and, when
//! physics runs (byte +0x6c6fa54 is 1), calls the simulation once:
//! `vmovaps xmm0, xmm6 ; call +0xac6a10` at +0x390e057, the step in `xmm0`.
//! That function takes the physics world itself (`mov rcx, [+0x90905c0]`),
//! adds the step to its clock and runs the world's update with it. It is
//! the only call of it.
//!
//! Here that call goes to [`simulate`], which calls the title's function
//! `n` times with `step / n`, `n` the fewest steps no longer than asked (at
//! most 8), but only once the world has been drawn for [`SETTLED`] frames in
//! a row: on the start and loading screens the simulation runs as the title
//! runs it. (Cut there too, the first load never ended: the screen stayed
//! black after the title's start screen, with nothing more streamed. Objects
//! stamp themselves with the simulation's frame numbers, +0x6d82780 and
//! +0x9dd71a8, which then move two a frame [inference: what waits on them].) While it does, the step copy says the step being run (with
//! `VICTORY_PHYSICS_SUBSTEP_COPY=0`: not), and with
//! `VICTORY_PHYSICS_SUBSTEP_GLOBAL=1` the frame step and its rate too (other
//! threads read those meanwhile; off by default). Every call's bytes and
//! target are compared first; with any different (another build) nothing is
//! written.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// `vmovaps xmm0, xmm6 ; call rel32`: the step passed and the call.
const SITE: usize = 0x390_e057;
const SITE_BYTES: [u8; 5] = [0xc5, 0xf8, 0x28, 0xc6, 0xe8];
/// The call's target, the title's simulation, and its first bytes
/// (`mov rcx, [rip+d32] ; vmovaps xmm1, xmm0`).
const SIMULATE: usize = 0xac_6a10;
const SIMULATE_BYTES: [u8; 7] = [0x48, 0x8b, 0x0d, 0xa9, 0x9b, 0x5c, 0x08];
/// The physics' copy of the frame step, and the store that writes it
/// (`vmovss [rip+d32], xmm6` at +0x390dfd1).
const STEP_COPY: usize = 0x92e_3308;
const COPY_STORE: (usize, [u8; 4]) = (0x390_dfd1, [0xc5, 0xfa, 0x11, 0x35]);
/// The frame step and its rate (1 / step), read by the title everywhere.
const FRAME_STEP: usize = 0xabb_ef4c;
const FRAME_RATE: usize = 0xabb_ef54;
/// The most steps a frame is cut into.
const MOST: u32 = 8;
/// Frames in a row that drew the world before steps are cut.
const SETTLED: u32 = 30;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// `VICTORY_PHYSICS_SUBSTEP_REWIND` (on by default): before each extra step the simulation's two
/// frame counters go back one, so they still move one a frame and every step stamps the same number.
static REWIND: AtomicBool = AtomicBool::new(true);
/// The simulation's frame counters: +0x9dd71a8 (bumped at its start, the top bit kept) and
/// +0x6d82780 (bumped at its end, skipping 0).
const COUNTER_START: usize = 0x9dd_71a8;
const COUNTER_END: usize = 0x6d8_2780;

/// `VICTORY_PHYSICS_SUBSTEP_BRACKET=1` (off by default; superseded by [`REARM`]): each extra step gets the physics job
/// phases' frame bracket the title puts around its one simulation (`CPhysics::Update`
/// +0x390df70): the phase manager (`[+0x99a9f80]`) closed (+0x2064e30: waits for its last
/// phase), reset (+0x2064dc0) and phase 0 started (+0x2064de0). A job group runs once per
/// bracket: without it the second simulation kicked groups already run this frame and waited
/// for them forever (12-10 stack dump: title-main in +0x674a90 waiting on `[P+0x9b0]`).
static BRACKET: AtomicBool = AtomicBool::new(false);
const PHASES: usize = 0x99a_9f80;
const PHASES_CLOSE: usize = 0x206_4e30;
const PHASES_RESET: usize = 0x206_4dc0;
const PHASES_START: usize = 0x206_4de0;

unsafe fn rebracket(base: usize) {
    // SAFETY: the title's phase manager pointer and its three functions, `fn(manager)`,
    // called on the update thread as `CPhysics::Update` calls them.
    unsafe {
        let manager = ((base + PHASES) as *const usize).read_volatile();
        if manager == 0 {
            return;
        }
        let f = |at: usize| -> extern "system" fn(usize) { std::mem::transmute(base + at) };
        f(PHASES_CLOSE)(manager);
        f(PHASES_RESET)(manager);
        f(PHASES_START)(manager);
    }
}


/// `VICTORY_PHYSICS_SUBSTEP_REARM` (on by default): before each extra step the physics' job
/// graph is armed again for one more step, as the title arms it for a frame, but only the
/// nodes the last step used. Found 12-11 with `VICTORY_PHYSICS_GRAPH_DUMP`
/// ([`crate::physics_graph`]): the phase manager's graph has 182 nodes at the spawn scene:
/// 11 phase fences (kind `[P+0xe0]` 1: counter `+0x70` 1, state `+0xf0` 1; a kick counts the
/// counter down and completes the fence at 0) and 171 jobs (kind 0: state 2, `+0xf7` 0, the
/// "predicate asked" mark); a completed node has state 0 and `[P+0xb0]` (nodes left) one less.
/// The title arms them all again only when the whole frame's graph is done (after the frame's
/// late phase 10), so a second simulation's phase-1 kick took the fence's counter below 0 and
/// waited forever. By the close of the physics (phase 9 waited) every node but phase 10's
/// fence and one late job has completed. So here: close (wait for phase 9), wait until no
/// job runs, arm every completed node again (fence: counter 1, state 1; job: state 2, mark
/// 0), add them back to the nodes left and put the phase indices back as they were before
/// the first step. Not phase 0's nodes: kicking phase 0 again waited forever (12-11: its
/// jobs are kicked by the title's per-frame preparation, not by the fence); done once a
/// frame, its wait finds it done.
static REARM: AtomicBool = AtomicBool::new(true);
/// Re-arms done, nodes armed again (for the log).
static REARMS: AtomicU64 = AtomicU64::new(0);

/// What the first step starts from: the phase manager, its phase indices `[P+0x968]` and
/// `[P+0x96c]`, and which nodes were done before the simulation (phase 0's: the title's
/// per-frame preparation kicks its jobs before phase 0, and phase 0's counter drops only
/// when they are done; they stay done, so the extra steps find phase 0 complete).
struct Start {
    p: usize,
    i968: u32,
    i96c: u32,
    done: Vec<bool>,
    /// Each node's first [`NODE_BYTES`] bytes as the title armed them for this frame.
    bytes: Vec<[u8; NODE_BYTES]>,
}

/// A node's bytes kept by [`start_of`]; [`ARMED`] of them are put back by [`rearm`].
const NODE_BYTES: usize = 0x100;
/// What arms a node (12-11, freeze diag + RE): `+0x70` counter and `+0x72`/`+0x78..` group
/// successors; `+0x90`/`+0x98` the successor nodes and `+0xa0..` the bits of those already
/// told (set as each is told, +0x144e53760); `+0xcb`/`+0xcc` a job's predecessors left
/// (counted down by +0x144e53880, the job queued for the workers at 0: never re-armed, they
/// wrapped to 255 and phase 1 waited forever); `+0xf0` state, `+0xf7` predicate asked.
const ARMED: std::ops::Range<usize> = 0x70..NODE_BYTES;

unsafe fn start_of(base: usize) -> Option<Start> {
    // SAFETY: the title's pointer and its manager's fields.
    unsafe {
        let p = ((base + PHASES) as *const usize).read_volatile();
        if p == 0 {
            return None;
        }
        let n = (((p + 0x3c) as *const u32).read_volatile() as usize).min(4096);
        let nodes = ((p + 0x40) as *const usize).read_volatile();
        // Phase 0's jobs may still run when the simulation is called (its wait comes inside
        // the simulation, after phase 1 started): wait for its counter (`[P+0x9a0]`, at most
        // 100 ms), so they are seen done. Seen running, they were armed again and never ran:
        // the frame's graph never ended (12-11, the second cut frame).
        let since = std::time::Instant::now();
        while ((p + 0x9a0) as *const u32).read_volatile() & 0x7fff_ffff != 0
            && since.elapsed() < std::time::Duration::from_millis(100)
        {
            std::thread::yield_now();
        }
        let ptrs: Vec<usize> = (0..n).map(|i| ((nodes + 8 * i) as *const usize).read_volatile()).collect();
        let done = ptrs
            .iter()
            .map(|&q| q != 0 && matches!(((q + 0xf0) as *const u32).read_volatile(), 0 | 3 | 4))
            .collect();
        let bytes = ptrs
            .iter()
            .map(|&q| {
                let mut b = [0u8; NODE_BYTES];
                if q != 0 {
                    std::ptr::copy_nonoverlapping(q as *const u8, b.as_mut_ptr(), NODE_BYTES);
                }
                b
            })
            .collect();
        Some(Start {
            p,
            i968: ((p + 0x968) as *const u32).read_volatile(),
            i96c: ((p + 0x96c) as *const u32).read_volatile(),
            done,
            bytes,
        })
    }
}

unsafe fn rearm(base: usize, start: &Start) {
    let (p, i968, i96c) = (start.p, start.i968, start.i96c);
    // SAFETY: the title's phase manager and its nodes, written on its update thread once the
    // last step's jobs are done (waited for below), as the title's own re-arm writes them.
    unsafe {
        let f = |at: usize| -> extern "system" fn(usize) { std::mem::transmute(base + at) };
        f(PHASES_CLOSE)(p);
        let n = (((p + 0x3c) as *const u32).read_volatile() as usize).min(4096);
        let nodes = ((p + 0x40) as *const usize).read_volatile();
        let node = |i: usize| ((nodes + 8 * i) as *const usize).read_volatile();
        let state = |q: usize| (*((q + 0xf0) as *const AtomicU32)).load(Ordering::Acquire);
        let left = &*((p + 0xb0) as *const AtomicU32);
        // Quiet: no job running and the nodes left the same over 1 ms (at most 250 ms).
        let since = std::time::Instant::now();
        let mut last = u32::MAX;
        loop {
            let running = (0..n).any(|i| node(i) != 0 && state(node(i)) == 4);
            let now = left.load(Ordering::Acquire);
            if !running && now == last {
                break;
            }
            if since.elapsed() > std::time::Duration::from_millis(250) {
                tracing::warn!(left = now, running, "physics substeps: the last step's jobs still run after 250 ms; arming anyway");
                break;
            }
            last = now;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut armed = 0u32;
        // Offsets outside ARMED that differ from the start (logged once: what else running changes).
        let mut outside = std::collections::BTreeSet::new();
        for i in 0..n {
            let q = node(i);
            if q == 0 || start.done.get(i).copied().unwrap_or(true) {
                continue;
            }
            let Some(was) = start.bytes.get(i) else { continue };
            if !matches!(was[0xe0], 0 | 1) {
                continue;
            }
            // A node the last step did not complete (phase 10's fence, a late job) is armed
            // again too: else the next step tells it of its predecessors a second time and
            // its count wraps (12-11: the frame's graph never ended, the next reset hung).
            let completed = match state(q) {
                0 => true,
                3 | 4 => continue,
                _ => false,
            };
            let now = std::slice::from_raw_parts(q as *const u8, NODE_BYTES);
            outside.extend((0..ARMED.start).filter(|&k| now[k] != was[k]));
            std::ptr::copy_nonoverlapping(was[ARMED].as_ptr(), (q + ARMED.start) as *mut u8, ARMED.len());
            armed += u32::from(completed);
        }
        std::sync::atomic::fence(Ordering::SeqCst);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(?outside, "physics substeps: node bytes below the armed window that running changed");
        });
        left.fetch_add(armed, Ordering::AcqRel);
        // The phase indices as before the first step (phase 0 started and done).
        ((p + 0x968) as *mut u32).write_volatile(i968);
        ((p + 0x96c) as *mut u32).write_volatile(i96c);
        let done = REARMS.fetch_add(1, Ordering::Relaxed) + 1;
        if done.is_power_of_two() {
            tracing::info!(rearms = done, armed, left = left.load(Ordering::Relaxed), was968 = i968, "physics substeps: the job graph armed again for an extra step");
        }
    }
}

/// Inside an extra simulation step (for [`watch_extra_step`]).
static IN_EXTRA: AtomicBool = AtomicBool::new(false);

/// Diagnostic: once, if an extra step has not returned 5 s after it began, every thread's stack
/// goes to the log ([`crate::dump_stacks`]), to see what it waits on.
fn watch_extra_step() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            // Also a frame that never comes back to the simulation while steps are cut (a hang
            // elsewhere in the frame, 12-11: two frames after cutting began).
            let frames = FRAMES.load(Ordering::Relaxed);
            if !IN_EXTRA.load(Ordering::Acquire) {
                if CUTTING.load(Ordering::Relaxed) {
                    let since = std::time::Instant::now();
                    while FRAMES.load(Ordering::Relaxed) == frames
                        && !IN_EXTRA.load(Ordering::Acquire)
                        && since.elapsed() < std::time::Duration::from_secs(5)
                    {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    if FRAMES.load(Ordering::Relaxed) == frames && !IN_EXTRA.load(Ordering::Acquire) {
                        eprintln!("VIctory: physics substeps: no simulation for 5 s while steps are cut (frame {frames}); stacks follow");
                        crate::physics_graph::frozen();
                        crate::dump_stacks();
                        return;
                    }
                }
                continue;
            }
            let since = std::time::Instant::now();
            while IN_EXTRA.load(Ordering::Acquire) && since.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if IN_EXTRA.load(Ordering::Acquire) {
                eprintln!("VIctory: physics substeps: an extra step has not returned in 5 s; stacks follow");
                crate::physics_graph::frozen();
                crate::dump_stacks();
                return;
            }
        });
    });
}

/// The two counters one step back, as the title's simulation bumps them forward.
unsafe fn rewind_counters(base: usize) {
    let start = (base + COUNTER_START) as *mut u32;
    let end = (base + COUNTER_END) as *mut u32;
    // SAFETY: the title's counters in its image, written by this (the update) thread.
    unsafe {
        let s = start.read_volatile();
        start.write_volatile((s & 0x8000_0000) | (s.wrapping_sub(1) & 0x7fff_ffff));
        let e = end.read_volatile().wrapping_sub(1);
        end.write_volatile(if e == 0 { u32::MAX } else { e });
    }
}
/// The longest step, seconds (f32 bits).
static LONGEST: AtomicU32 = AtomicU32::new(0);
static COPY: AtomicBool = AtomicBool::new(true);
static GLOBAL: AtomicBool = AtomicBool::new(false);
/// Frames simulated, frames cut, steps run.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static CUT: AtomicU64 = AtomicU64::new(0);
static STEPS: AtomicU64 = AtomicU64::new(0);
/// Whether the last frame was cut (said when it changes).
static CUTTING: AtomicBool = AtomicBool::new(false);

/// `VICTORY_PHYSICS_SUBSTEP_MS`: the longest physics step, 20-67 ms.
fn asked_ms() -> Option<u32> {
    let spec = std::env::var("VICTORY_PHYSICS_SUBSTEP_MS").ok()?;
    let spec = spec.trim();
    if spec.is_empty() || spec == "0" {
        return None;
    }
    let ms = spec.parse::<u32>().ok().filter(|ms| (20..=67).contains(ms));
    if ms.is_none() {
        eprintln!("VIctory: VICTORY_PHYSICS_SUBSTEP_MS={spec}: expected 20 to 67");
    }
    ms
}

fn flag(name: &str, default: bool) -> bool {
    match std::env::var(name).ok().as_deref().map(str::trim) {
        Some("0" | "off" | "false") => false,
        Some("1" | "on" | "true") => true,
        _ => default,
    }
}

/// How many steps a frame step of `step` seconds is cut into, none longer
/// than `longest`.
fn steps(step: f32, longest: f32) -> u32 {
    if !(step > longest) || !(longest > 0.0) {
        return 1;
    }
    ((step / longest).ceil() as u32).clamp(1, MOST)
}

/// Whether the world is drawn: [`SETTLED`] frames in a row drew it, and since then no
/// 3 s in a row drew a handful (a loading screen). The title draws a handful in single
/// frames every few seconds in the world too, which ended the row each time (12-11).
fn in_world() -> bool {
    static ON: AtomicBool = AtomicBool::new(false);
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    /// Milliseconds since `EPOCH` (plus 1) when a row of frames without the world began; 0 none.
    static OFF_SINCE: AtomicU64 = AtomicU64::new(0);
    let now = EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
    let row = victory_core::bench::world_frames();
    if row >= SETTLED {
        ON.store(true, Ordering::Relaxed);
        OFF_SINCE.store(0, Ordering::Relaxed);
    } else if row == 0 {
        let since = OFF_SINCE.load(Ordering::Relaxed);
        if since == 0 {
            OFF_SINCE.store(now, Ordering::Relaxed);
        } else if now - since > 3000 {
            ON.store(false, Ordering::Relaxed);
        }
    } else {
        OFF_SINCE.store(0, Ordering::Relaxed);
    }
    ON.load(Ordering::Relaxed)
}

/// Where the title's call of its simulation now goes: the step in `xmm0`.
extern "system" fn simulate(step: f32) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's simulation, `extern "system" fn(f32)` (its step in
    // xmm0, the world it loads itself).
    let run: extern "system" fn(f32) = unsafe { std::mem::transmute(base + SIMULATE) };
    let longest = f32::from_bits(LONGEST.load(Ordering::Relaxed));
    let in_world = in_world();
    let n = if in_world { steps(step, longest) } else { 1 };
    if CUTTING.swap(in_world, Ordering::Relaxed) != in_world {
        tracing::info!(
            in_world,
            "physics substeps: {}",
            if in_world { "on (the world is drawn)" } else { "off (start or loading screen)" }
        );
    }
    let frames = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 {
        crate::physics_graph::before_simulate();
        run(step);
        crate::physics_graph::after_simulate();
        return;
    }
    CUT.fetch_add(1, Ordering::Relaxed);
    STEPS.fetch_add(u64::from(n), Ordering::Relaxed);
    let part = step / n as f32;
    let (copy, global) = (COPY.load(Ordering::Relaxed), GLOBAL.load(Ordering::Relaxed));
    let at = |offset: usize| (base + offset) as *mut f32;
    // SAFETY: the title's own floats in its image, written by its update
    // thread, which this is (the call came from `CPhysics::Update`).
    let (had_step, had_rate) = unsafe { (at(FRAME_STEP).read(), at(FRAME_RATE).read()) };
    // SAFETY: the title's phase manager.
    let start = unsafe { start_of(base) };
    for i in 0..n {
        // SAFETY: as above.
        unsafe {
            if i > 0 && REWIND.load(Ordering::Relaxed) {
                rewind_counters(base);
            }
            if i > 0 {
                IN_EXTRA.store(true, Ordering::Release);
                watch_extra_step();
                if REARM.load(Ordering::Relaxed) {
                    if let Some(start) = &start {
                        rearm(base, start);
                    }
                } else if BRACKET.load(Ordering::Relaxed) {
                    rebracket(base);
                }
            }
            if copy {
                at(STEP_COPY).write_volatile(part);
            }
            if global {
                at(FRAME_STEP).write_volatile(part);
                at(FRAME_RATE).write_volatile(1.0 / part);
            }
        }
        crate::physics_graph::before_simulate();
        run(part);
        crate::physics_graph::after_simulate();
        IN_EXTRA.store(false, Ordering::Release);
    }
    // SAFETY: as above.
    unsafe {
        if copy {
            at(STEP_COPY).write_volatile(step);
        }
        if global {
            at(FRAME_STEP).write_volatile(had_step);
            at(FRAME_RATE).write_volatile(had_rate);
        }
    }
    if frames.is_power_of_two() && frames >= 64 {
        let (cut, steps) = (CUT.load(Ordering::Relaxed), STEPS.load(Ordering::Relaxed));
        tracing::info!(
            frames,
            cut,
            steps_per_cut = format_args!("{:.2}", steps as f64 / cut.max(1) as f64),
            last_step_ms = format_args!("{:.1}", step * 1000.0),
            "physics substeps"
        );
    }
}

/// `mov rax, handler ; jmp rax`.
fn onward(handler: usize) -> Vec<u8> {
    let mut out = vec![0x48, 0xb8];
    out.extend((handler as u64).to_le_bytes());
    out.extend([0xff, 0xe0]);
    out
}

/// The `call rel32` at `at` to `to`.
fn call(at: usize, to: usize) -> Option<[u8; 5]> {
    let rel = i32::try_from(to as i64 - (at as i64 + 5)).ok()?;
    let [a, b, c, d] = rel.to_le_bytes();
    Some([0xe8, a, b, c, d])
}

/// Sends the title's call of its simulation to [`simulate`] when asked; said
/// in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    let dump = std::env::var("VICTORY_PHYSICS_GRAPH_DUMP").is_ok_and(|v| v.trim() == "1");
    let ms = asked_ms();
    if ms.is_none() && !dump {
        return;
    }
    // With only the graph dump asked: the simulation hooked, never cut.
    let ms = ms.unwrap_or(0);
    let placed = (|| {
        let bytes = |at: usize, len: usize| -> Result<&[u8], &'static str> {
            if at + len > size {
                return Err("outside the image");
            }
            // SAFETY: inside the mapped image (checked above).
            Ok(unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
        };
        let site = bytes(SITE, 9)?;
        let call_at = SITE + 4;
        let rel = i32::from_le_bytes(site[5..9].try_into().map_err(|_| "short")?);
        if site[..5] != SITE_BYTES || (call_at as i64 + 5 + i64::from(rel)) as usize != SIMULATE {
            return Err("the title's bytes are not the physics' call (another build?)");
        }
        if bytes(SIMULATE, 7)? != SIMULATE_BYTES || bytes(COPY_STORE.0, 4)? != COPY_STORE.1 {
            return Err("the title's simulation is not the one known (another build?)");
        }
        let store = bytes(COPY_STORE.0, 8)?;
        let disp = i32::from_le_bytes(store[4..8].try_into().map_err(|_| "short")?);
        if (COPY_STORE.0 as i64 + 8 + i64::from(disp)) as usize != STEP_COPY {
            return Err("the step copy is elsewhere (another build?)");
        }
        BASE.store(base, Ordering::Relaxed);
        LONGEST.store(if ms == 0 { 0 } else { (ms as f32 / 1000.0).to_bits() }, Ordering::Relaxed);
        COPY.store(flag("VICTORY_PHYSICS_SUBSTEP_COPY", true), Ordering::Relaxed);
        GLOBAL.store(flag("VICTORY_PHYSICS_SUBSTEP_GLOBAL", false), Ordering::Relaxed);
        REWIND.store(flag("VICTORY_PHYSICS_SUBSTEP_REWIND", true), Ordering::Relaxed);
        BRACKET.store(flag("VICTORY_PHYSICS_SUBSTEP_BRACKET", false), Ordering::Relaxed);
        REARM.store(flag("VICTORY_PHYSICS_SUBSTEP_REARM", true), Ordering::Relaxed);
        let at = base + call_at;
        let place = crate::console_insn::near(at).ok_or("no room for code near the title's")?;
        let stub = onward(simulate as *const () as usize);
        let new = call(at, place).ok_or("the stub is out of a call's reach")?;
        // SAFETY: our own code memory, which nothing runs yet.
        unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len()) };
        // SAFETY: the title's code, which nothing runs yet: the call's five bytes.
        if !unsafe { crate::descriptor_sites::write_code(at, &new, 5) } {
            return Err("the code could not be made writable");
        }
        Ok(())
    })();
    match placed {
        Ok(()) => {
            let (copy, global) = (COPY.load(Ordering::Relaxed), GLOBAL.load(Ordering::Relaxed));
            tracing::info!(ms, copy, global, "physics substeps: CPhysics::Update's simulation hooked (VICTORY_PHYSICS_SUBSTEP_MS)");
            println!("physics substeps: no physics step longer than {ms} ms (step copy {copy}, frame step {global})");
        }
        Err(why) => {
            tracing::warn!(why, "physics substeps: not hooked");
            println!("physics substeps: not hooked: {why}");
        }
    }
}

/// `VICTORY_BOAT_SUBSTEP_MS=<20-67>` (off without it): the boats' floating
/// pose in steps no longer than asked. Found 12-10 with `VICTORY_CALL_TRACE` on
/// the region water sampler (+0x51dcff0, ~950 calls a second at the start
/// scene's bay): boats away from the player are placed, not simulated. Per
/// boat and frame, +0x53c3980 calls +0x786650 (`this` the boat, `rdx` the
/// pose out, `r8` the pose in, 64-byte matrices; `xmm3` the step: the frame
/// step +0xabbef4c there; three more on the stack) and sets the entity's
/// matrix to what came out (+0x515d3b0); +0x2898c0 does the same with its own
/// step. +0x786650 samples the water under the hull and moves the pose
/// towards it with terms of the step (`exp`), and keeps state in the boat
/// (+0x8f0..): at a 100 ms step each wave throws the boat higher (calm at
/// 67 ms, 12-08). Here both calls run it `n` times with `step / n`, each pose
/// out the next one in. Nothing of the physics world runs more often
/// ([`apply_asked`] and a stage-level try froze the title).
const BOAT_POSE: usize = 0x78_6650;
const BOAT_POSE_BYTES: [u8; 10] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53];
const BOAT_SITES: [usize; 2] = [0x53c_3a6b, 0x28_a406];
static BOAT_LONGEST: AtomicU32 = AtomicU32::new(0);
static BOAT_CALLS: AtomicU64 = AtomicU64::new(0);
static BOAT_CUT: AtomicU64 = AtomicU64::new(0);

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Pose([f32; 16]);

type PoseFn = extern "system" fn(usize, *mut Pose, *const Pose, f32, usize, usize, usize);

extern "system" fn boat_pose(boat: usize, out: *mut Pose, pose_in: *const Pose, step: f32, a5: usize, a6: usize, a7: usize) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's function, called as the title calls it.
    let run: PoseFn = unsafe { std::mem::transmute(base + BOAT_POSE) };
    let longest = f32::from_bits(BOAT_LONGEST.load(Ordering::Relaxed));
    let n = steps(step, longest);
    let calls = BOAT_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    // Diagnostic (`VICTORY_BOAT_POSE_FREEZE=1`): every such boat keeps the pose it had.
    static FREEZE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *FREEZE.get_or_init(|| std::env::var("VICTORY_BOAT_POSE_FREEZE").is_ok_and(|v| v.trim() == "1"))
        && !out.is_null()
        && !pose_in.is_null()
    {
        // SAFETY: the title's two 64-byte poses.
        unsafe { out.write_unaligned(pose_in.read_unaligned()) };
        if calls % 4096 == 1 {
            // SAFETY: as above.
            let m = unsafe { pose_in.read_unaligned() }.0;
            tracing::info!(boat = format_args!("{boat:#x}"), x = m[12], y = m[13], z = m[14], "boat pose frozen (VICTORY_BOAT_POSE_FREEZE)");
        }
        return;
    }
    if calls % 2048 == 1 && !pose_in.is_null() {
        // SAFETY: the title's 64-byte pose.
        let m = unsafe { pose_in.read_unaligned() }.0;
        tracing::info!(boat = format_args!("{boat:#x}"), x = m[12], y = m[13], z = m[14], step_ms = step * 1000.0, "boat pose: a boat placed");
    }
    if n == 1 || out.is_null() || pose_in.is_null() {
        run(boat, out, pose_in, step, a5, a6, a7);
    } else {
        BOAT_CUT.fetch_add(1, Ordering::Relaxed);
        let part = step / n as f32;
        // SAFETY: the title's 64-byte pose, read before anything writes `out`.
        let mut current = unsafe { pose_in.read_unaligned() };
        for _ in 0..n {
            run(boat, out, &raw const current, part, a5, a6, a7);
            // SAFETY: the pose the title's function just wrote.
            current = unsafe { out.read_unaligned() };
        }
    }
    if calls.is_power_of_two() && calls >= 256 {
        tracing::info!(
            calls,
            cut = BOAT_CUT.load(Ordering::Relaxed),
            last_steps = n,
            last_step_ms = format_args!("{:.1}", step * 1000.0),
            "boat pose substeps (VICTORY_BOAT_SUBSTEP_MS)"
        );
    }
}

/// Places [`boat_pose`] when `VICTORY_BOAT_SUBSTEP_MS` asks.
pub unsafe fn apply_boats(base: usize, size: usize) {
    let Some(ms) = std::env::var("VICTORY_BOAT_SUBSTEP_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|ms| (20..=67).contains(ms))
    else {
        return;
    };
    let placed = (|| {
        let bytes = |at: usize, len: usize| -> Result<&[u8], &'static str> {
            if at + len > size {
                return Err("outside the image");
            }
            // SAFETY: inside the mapped image (checked above).
            Ok(unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
        };
        if bytes(BOAT_POSE, 10)? != BOAT_POSE_BYTES {
            return Err("the title's boat pose function is not the one known (another build?)");
        }
        for site in BOAT_SITES {
            let b = bytes(site, 5)?;
            let rel = i32::from_le_bytes(b[1..5].try_into().map_err(|_| "short")?);
            if b[0] != 0xe8 || (site as i64 + 5 + i64::from(rel)) as usize != BOAT_POSE {
                return Err("the title's bytes are not the boat pose call (another build?)");
            }
        }
        BASE.store(base, Ordering::Relaxed);
        BOAT_LONGEST.store((ms as f32 / 1000.0).to_bits(), Ordering::Relaxed);
        for site in BOAT_SITES {
            let at = base + site;
            let place = crate::console_insn::near(at).ok_or("no room for code near the title's")?;
            let stub = onward(boat_pose as *const () as usize);
            let new = call(at, place).ok_or("the stub is out of a call's reach")?;
            // SAFETY: our own code memory, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len()) };
            // SAFETY: the title's code, which nothing runs yet: the call's five bytes.
            if !unsafe { crate::descriptor_sites::write_code(at, &new, 5) } {
                return Err("the code could not be made writable");
            }
        }
        Ok(())
    })();
    match placed {
        Ok(()) => tracing::info!(ms, "boat pose substeps: hooked (VICTORY_BOAT_SUBSTEP_MS)"),
        Err(why) => tracing::warn!(why, "boat pose substeps: not hooked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_step_is_cut_into_the_fewest_short_ones() {
        assert_eq!(steps(0.1, 0.05), 2);
        assert_eq!(steps(0.1, 0.034), 3);
        assert_eq!(steps(0.05, 0.05), 1);
        assert_eq!(steps(0.016, 0.05), 1);
        assert_eq!(steps(10.0, 0.02), MOST);
        assert_eq!(steps(f32::NAN, 0.05), 1);
    }

    #[test]
    fn the_call_reaches_the_stub() {
        let (at, to) = (0x1_4390_e05busize, 0x1_4380_0000usize);
        let c = call(at, to).expect("in reach");
        let rel = i32::from_le_bytes(c[1..5].try_into().unwrap());
        assert_eq!(c[0], 0xe8);
        assert_eq!((at + 5) as i64 + i64::from(rel), to as i64);
    }
}
