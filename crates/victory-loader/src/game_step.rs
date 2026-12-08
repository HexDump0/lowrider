//! The title's longest simulation step (`VICTORY_GAME_STEP_MS`, off without
//! it): below 15 frames a second the world moves slower than real time.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets): the
//! step its timers take (+0x2226040, see `frame_rate`) is the real time since
//! the last frame, held to at most 1/15 s by two loads of a constant,
//! `vmovss xmm3, [rip+..]` at +0x2226045 and `vmovss xmm0, [rip+..]` at
//! +0x2226833, both of 1/15 at +0x6159ec0. At 7 frames a second each frame
//! moves the world 67 ms of its 143: slow motion at half speed.
//!
//! Here both loads are pointed at another of the title's own constants:
//! 0.1 (+0x6159dfc), 0.125 (+0x615a6b8) or 0.2 (+0x6159f8c), for a longest
//! step of 100, 125 or 200 ms. Every constant's value and both loads' bytes
//! and targets are compared first; with any different (another build) nothing
//! is written.
//!
//! Ported from the RX 580 fork of VIctory (bymsec/victory-rx580,
//! GPL-3.0-or-later): `rx580/modmenu/Program.cs`, "Game speed at low fps"
//! (`StepLoads`, `StepConsts`, `SetGameStep`; idea credited there to El1xr
//! and Mandy), which writes them into the running title; here at load.

/// The two loads: where, and their first four bytes (`vmovss xmm, [rip+d32]`).
const LOADS: [(usize, [u8; 4]); 2] = [
    (0x222_6045, [0xc5, 0xfa, 0x10, 0x1d]),
    (0x222_6833, [0xc5, 0xfa, 0x10, 0x05]),
];
/// The title's constants: step in ms, value, where.
const CONSTS: [(u32, f32, usize); 4] = [
    (67, 1.0 / 15.0, 0x615_9ec0),
    (100, 0.1, 0x615_9dfc),
    (125, 0.125, 0x615_a6b8),
    (200, 0.2, 0x615_9f8c),
];

/// `VICTORY_GAME_STEP_MS=<100|125|200|67>`; `None` if unset or not one of
/// them (said why).
pub fn asked_ms() -> Option<u32> {
    let spec = std::env::var("VICTORY_GAME_STEP_MS").ok()?;
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    let ms = spec.parse::<u32>().ok().filter(|ms| CONSTS.iter().any(|c| c.0 == *ms));
    if ms.is_none() {
        eprintln!("VIctory: VICTORY_GAME_STEP_MS={spec}: expected 67, 100, 125 or 200");
    }
    ms
}

/// `VICTORY_GAME_STEP_KEY_MS`: the step F8 switches to, 20-1000 ms.
fn key_ms() -> Option<u32> {
    let ms = std::env::var("VICTORY_GAME_STEP_KEY_MS").ok()?.trim().parse::<u32>().ok()?;
    (20..=1000).contains(&ms).then_some(ms)
}

/// A float of ours within reach of the loads near `at`, set to `ms`, and a
/// thread switching it between `ms` and `other` on F8; where it is.
fn own_step(at: usize, ms: u32, other: u32) -> Option<usize> {
    use std::sync::atomic::{AtomicU32, Ordering};
    let place = crate::console_insn::near(at)?;
    // SAFETY: fresh committed memory of ours, aligned, never freed.
    let step: &'static AtomicU32 = unsafe { &*(place as *const AtomicU32) };
    let set = |ms: u32| step.store((ms as f32 / 1000.0).to_bits(), Ordering::Relaxed);
    set(ms);
    std::thread::spawn(move || {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F8};
        let (mut now, mut was) = (ms, false);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(40));
            // SAFETY: plain key state query.
            let down = unsafe { GetAsyncKeyState(i32::from(VK_F8)) } < 0;
            if down && !was {
                now = if now == ms { other } else { ms };
                set(now);
                tracing::info!(ms = now, "game step: F8 switched the longest step");
                println!("game step: F8 -> longest simulation step {now} ms");
            }
            was = down;
        }
    });
    Some(place)
}

/// The new displacement of a load at `at` (an image offset) to `target`.
fn displacement(at: usize, target: usize) -> Option<i32> {
    i32::try_from(target as i64 - (at as i64 + 8)).ok()
}

/// Points both loads at the constant of the step asked for, said in the
/// log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    let Some(ms) = asked_ms() else {
        return;
    };
    let why = (|| {
        let target = CONSTS.iter().find(|c| c.0 == ms)?.2;
        for &(_, value, at) in &CONSTS {
            if at + 4 > size {
                return None;
            }
            // SAFETY: inside the mapped image (checked above).
            let have = unsafe { ((base + at) as *const f32).read_unaligned() };
            if have != value {
                return None;
            }
        }
        for &(at, op) in &LOADS {
            if at + 8 > size {
                return None;
            }
            // SAFETY: inside the mapped image (checked above).
            let bytes = unsafe { std::slice::from_raw_parts((base + at) as *const u8, 8) };
            let disp = i32::from_le_bytes(bytes[4..8].try_into().ok()?);
            let points = (at as i64 + 8 + i64::from(disp)) as usize;
            if bytes[..4] != op || !CONSTS.iter().any(|c| c.2 == points) {
                return None;
            }
        }
        let target = match key_ms() {
            Some(other) => own_step(base + LOADS[0].0, ms, other)? - base,
            None => target,
        };
        for &(at, _) in &LOADS {
            let disp = displacement(at, target)?.to_le_bytes();
            // SAFETY: the title's code, which nothing runs yet: the load's
            // displacement, four bytes.
            if !unsafe { crate::descriptor_sites::write_code(base + at + 4, &disp, 4) } {
                return None;
            }
        }
        Some(())
    })();
    match why {
        Some(()) => {
            tracing::info!(ms, "game step: the title's longest simulation step set (VICTORY_GAME_STEP_MS)");
            println!("game step: longest simulation step {ms} ms (the world keeps real speed down to {} fps)", 1000 / ms);
        }
        None => {
            tracing::warn!("game step: not set, the title's bytes differ (another build?)");
            println!("game step: not set, another build of the title");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displacements_reach_each_constant() {
        for &(at, _) in &LOADS {
            for &(_, _, target) in &CONSTS {
                let d = displacement(at, target).expect("in reach");
                assert_eq!((at as i64 + 8 + i64::from(d)) as usize, target);
            }
        }
    }
}
