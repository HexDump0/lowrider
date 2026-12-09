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

/// Where the title's call of its simulation now goes: the step in `xmm0`.
extern "system" fn simulate(step: f32) {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's simulation, `extern "system" fn(f32)` (its step in
    // xmm0, the world it loads itself).
    let run: extern "system" fn(f32) = unsafe { std::mem::transmute(base + SIMULATE) };
    let longest = f32::from_bits(LONGEST.load(Ordering::Relaxed));
    let in_world = victory_core::bench::world_frames() >= SETTLED;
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
        run(step);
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
    for _ in 0..n {
        // SAFETY: as above.
        unsafe {
            if copy {
                at(STEP_COPY).write_volatile(part);
            }
            if global {
                at(FRAME_STEP).write_volatile(part);
                at(FRAME_RATE).write_volatile(1.0 / part);
            }
        }
        run(part);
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
    let Some(ms) = asked_ms() else {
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
        LONGEST.store((ms as f32 / 1000.0).to_bits(), Ordering::Relaxed);
        COPY.store(flag("VICTORY_PHYSICS_SUBSTEP_COPY", true), Ordering::Relaxed);
        GLOBAL.store(flag("VICTORY_PHYSICS_SUBSTEP_GLOBAL", false), Ordering::Relaxed);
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
