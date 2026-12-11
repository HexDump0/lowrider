//! Diagnostic (`VICTORY_SETTINGS_WATCH=1`, off without it): every call of the title's
//! `CSettingsManager::ApplySettings` (+0x22434a0, game_scarlett_master.exe 1.0.2.1; the live
//! settings in `rcx`) is logged with the settings bytes that changed since the last call.
//!
//! Why: the title writes `settings.xml` again some minutes into a session with four values at
//! its defaults (12-11 06:53, 4 min in: `lodScale` 1.0, `maxTexUpgradesPerFrame` 5,
//! `motionBlur` true, `rtDynamicShadows` true; `fix-settings.sh` puts them back at the next
//! launch). Whether the live settings change too (characters flashing black with RT shadows
//! on and RT off) and at which offsets those values live is what this shows.
//!
//! What it showed (12-11): the live settings never hold the file's `advancedGraphics` values
//! (the console build takes the Series S profile's: `lodScale` 1.0 at +0xd4,
//! `maxTexUpgradesPerFrame` 5 at +0x110, `motionBlur` 1 at +0x11c, also with the file changed;
//! `fix-settings.sh` never took effect). The settings' metadata (+0x6c36xxx in the file: name
//! hash, type, default, in member order) laid over the live bytes gives `rtDynamicShadows` as
//! the byte at +0x141 (1; `rtLODLightShadows` +0x140, `shadowLongShadows` +0x158,
//! `shadowParticleShadows` +0x159, `sharpenEnabled` +0x160, `ssroSampleCount` +0x168).
//!
//! `VICTORY_SETTINGS_PIN=1` (off without it) writes, at the entry of every ApplySettings:
//! `motionBlur` 0 (the title blurs before our upscale and frame generation: smear around
//! moving cars), `rtDynamicShadows` 0 (RT dynamic-object shadows with RT off: characters
//! flash black or glow in shade) and `maxTexUpgradesPerFrame` 15 (textures sharpen sooner).
//! Each only if the byte there looks like what it should be (another build: left alone).

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const APPLY: usize = 0x224_34a0;
const APPLY_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x38];
const FROM: usize = 0x40;
const TO: usize = 0x220;

static BASE: AtomicUsize = AtomicUsize::new(0);
static LAST: Mutex<Option<Vec<u8>>> = Mutex::new(None);

static WATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const MOTION_BLUR: usize = 0x11c;
const RT_DYNAMIC_SHADOWS: usize = 0x141;
const MAX_TEX_UPGRADES: usize = 0x110;
const LOD_SCALE: usize = 0xd4;
/// `VICTORY_SETTINGS_LOD_SCALE=<0.1-1.5>` (off without it): the live `lodScale` (+0xd4, 1.0 on
/// Series S), as the settings file would set it on a PC build; f32 bits, 0 off.
static LOD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The pinned values written into the live settings at `settings`.
unsafe fn pin(settings: usize) {
    // SAFETY: the caller's: the title's live settings, about to be applied.
    unsafe {
        let blur = (settings + MOTION_BLUR) as *mut u32;
        let rt = (settings + RT_DYNAMIC_SHADOWS) as *mut u8;
        let tex = (settings + MAX_TEX_UPGRADES) as *mut u32;
        let (b, r, t) = (blur.read_volatile(), rt.read_volatile(), tex.read_volatile());
        let looks = b <= 1 && r <= 1 && (1..=64).contains(&t);
        static SAID: std::sync::Once = std::sync::Once::new();
        if !looks {
            SAID.call_once(|| {
                tracing::warn!(b, r, t, "settings pin: the live settings do not look as expected (another build?); left alone");
            });
            return;
        }
        SAID.call_once(|| {
            tracing::info!(motion_blur = b, rt_dynamic_shadows = r, max_tex_upgrades = t, "settings pin: the title's values; now motion blur 0, RT dynamic shadows 0, texture upgrades 15 (VICTORY_SETTINGS_PIN)");
        });
        if PIN.load(Ordering::Relaxed) {
            blur.write_volatile(0);
            rt.write_volatile(0);
            tex.write_volatile(15);
        }
        let lod = LOD.load(Ordering::Relaxed);
        if lod != 0 {
            let at = (settings + LOD_SCALE) as *mut f32;
            let was = at.read_volatile();
            if (0.0..=4.0).contains(&was) {
                at.write_volatile(f32::from_bits(lod));
                static LOD_SAID: std::sync::Once = std::sync::Once::new();
                LOD_SAID.call_once(|| tracing::info!(was, now = f32::from_bits(lod), "settings pin: lodScale (VICTORY_SETTINGS_LOD_SCALE)"));
            }
        }
    }
}

extern "system" fn apply_seen(settings: usize, flags: usize, _r8: usize, ret: usize) {
    if settings == 0 {
        return;
    }
    if PIN.load(Ordering::Relaxed) || LOD.load(Ordering::Relaxed) != 0 {
        // SAFETY: the settings ApplySettings is about to read.
        unsafe { pin(settings) };
    }
    if !WATCH.load(Ordering::Relaxed) {
        return;
    }
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let secs = EPOCH.get_or_init(std::time::Instant::now).elapsed().as_secs_f32();
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's live settings, the object ApplySettings is about to read.
    let now: Vec<u8> = unsafe { std::slice::from_raw_parts((settings + FROM) as *const u8, TO - FROM) }.to_vec();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = format!(
        "settings watch: ApplySettings at {secs:.1} s, settings {settings:#x}, flags {:#x}, from +{:#x}, world_frames {}:",
        flags & 0xffff_ffff,
        ret.wrapping_sub(base).wrapping_sub(5),
        victory_core::bench::world_frames()
    );
    match last.as_ref() {
        None => {
            for (k, chunk) in now.chunks(16).enumerate() {
                out += &format!("\n  +{:#05x}:", FROM + 16 * k);
                for b in chunk {
                    out += &format!(" {b:02x}");
                }
            }
        }
        Some(before) => {
            let mut changed = 0;
            for (k, (a, b)) in now.iter().zip(before).enumerate() {
                if a != b {
                    changed += 1;
                    out += &format!(" +{:#x}:{b:02x}->{a:02x}", FROM + k);
                }
            }
            if changed == 0 {
                out += " nothing changed";
            }
        }
    }
    *last = Some(now);
    drop(last);
    eprintln!("VIctory: {out}");
    tracing::info!("{out}");
}

/// Hooks ApplySettings' entry when `VICTORY_SETTINGS_WATCH=1` or `VICTORY_SETTINGS_PIN=1`.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its code yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    let on = |name: &str| std::env::var(name).is_ok_and(|v| v.trim() == "1");
    WATCH.store(on("VICTORY_SETTINGS_WATCH"), Ordering::Relaxed);
    PIN.store(on("VICTORY_SETTINGS_PIN"), Ordering::Relaxed);
    if let Some(v) = std::env::var("VICTORY_SETTINGS_LOD_SCALE").ok().and_then(|v| v.trim().parse::<f32>().ok())
        && (0.1..=1.5).contains(&v)
    {
        LOD.store(v.to_bits(), Ordering::Relaxed);
    }
    if !WATCH.load(Ordering::Relaxed) && !PIN.load(Ordering::Relaxed) && LOD.load(Ordering::Relaxed) == 0 {
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    // SAFETY: the caller's.
    let ok = unsafe { crate::physics_graph::hook_entry(base, size, APPLY, &APPLY_PROLOGUE, apply_seen as *const () as usize) };
    tracing::info!(ok, watch = WATCH.load(Ordering::Relaxed), pin = PIN.load(Ordering::Relaxed), "settings watch: ApplySettings hooked");
}
