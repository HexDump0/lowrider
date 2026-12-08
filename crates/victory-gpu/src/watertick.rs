//! The title's in-game tick, hooked (`victory_loader::ingame_tick`), where the
//! water's read-backs are measured and, asked, waited for
//! (`VICTORY_WATER_SYNC_TICK`).
//!
//! The title's CPU samples the ocean's height and displacement maps (what
//! boats float on) in its update, from a ring of three slots, the one the
//! GPU wrote two frames before (jaxe's reading: MrEikka/jaxe,
//! GPL-3.0-or-later, `WaterSetB`, `copyback`). Here a slot reaches title
//! memory once our copy of it has run and landed (`crate::texback`), which,
//! with submissions sent ahead at a few frames a second, can be after the
//! update that reads it: the CPU then reads the slot's previous lap, wave
//! heights three frames old. `VICTORY_WATER_SYNC` waits at the title's
//! present, on the render thread; this waits where the update starts.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `VICTORY_WATER_SYNC_TICK=<n>`: unset, the tick is not hooked; 0, hooked
/// and measured only; 1 to 3, a tick also waits (at most 250 ms) until the
/// water read-backs recorded `n` ticks before it or earlier have landed.
pub fn asked() -> Option<u64> {
    static N: OnceLock<Option<u64>> = OnceLock::new();
    *N.get_or_init(|| {
        let spec = std::env::var("VICTORY_WATER_SYNC_TICK").ok()?;
        match spec.trim().parse::<u64>() {
            Ok(n @ 0..=3) => Some(n),
            _ => {
                eprintln!("VIctory: VICTORY_WATER_SYNC_TICK={spec}: expected 0 (measure) or 1 to 3 (ticks)");
                None
            }
        }
    })
}

/// The tick as it was ([`placed`]).
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The hook is placed: `original` is the tick as it was.
pub fn placed(original: usize) {
    ORIGINAL.store(original, Ordering::Release);
    tracing::info!(
        wait = asked().unwrap_or(0),
        "water read-backs: measured at the in-game tick, waited for when wait > 0 (VICTORY_WATER_SYNC_TICK)"
    );
}

/// Where the title's in-game tick goes once the hook is placed.
pub extern "system" fn ingame_tick(state: u64) -> u64 {
    crate::texback::tick_begins(asked().unwrap_or(0));
    // SAFETY: the tick as it was (the trampoline), which takes the state alone.
    let original: extern "system" fn(u64) -> u64 =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(state)
}
