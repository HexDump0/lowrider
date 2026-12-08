//! A diagnostic: which of the title's code calls some of its functions, how
//! often and with what floats (`VICTORY_CALL_TRACE=<rva>:<len>,...`, off
//! without it). Written to find the physics' time slices (boats bounce at
//! long steps): every call of a listed function is counted by its call
//! stack, and every 10 s the most frequent stacks are written to the log with
//! the calls a second and the last values of xmm0..xmm3.
//!
//! Each function's first `len` bytes (whole instructions, nothing relative to
//! their place: checked offline, e.g. `push r15; push r14; push r13`) are
//! displaced by a jump to a stub that saves the argument registers, calls
//! [`probe`], restores them and runs the displaced bytes on (a trampoline).

use std::collections::HashMap;
use std::sync::Mutex;

/// Return addresses kept of a stack.
const DEPTH: usize = 10;

#[derive(Default)]
struct Seen {
    calls: u64,
    xmm: [f32; 4],
    min0: f32,
    max0: f32,
}

type Key = (u32, [u32; DEPTH]);

static SEEN: Mutex<Option<HashMap<Key, Seen>>> = Mutex::new(None);
use std::sync::atomic::{AtomicUsize, Ordering};
static BASE: AtomicUsize = AtomicUsize::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(0);
/// Calls of each hooked function (by its place in the list), all of them.
static CALLS: [std::sync::atomic::AtomicU64; 16] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 16];
/// The image offsets of the hooked functions, by place.
static HOOKED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// One call in this many has its stack taken (cheap enough for the title's
/// hottest functions; the counts above stay exact).
const SAMPLE: u64 = 64;

/// `VICTORY_CALL_TRACE`: the functions, as (image offset, bytes displaced).
fn asked() -> Vec<(usize, usize)> {
    let Ok(spec) = std::env::var("VICTORY_CALL_TRACE") else {
        return Vec::new();
    };
    spec.split(',')
        .filter_map(|one| {
            let (at, len) = one.trim().split_once(':')?;
            let at = usize::from_str_radix(at.trim_start_matches("0x"), 16).ok()?;
            let len = len.parse::<usize>().ok().filter(|len| (5..=15).contains(len))?;
            Some((at, len))
        })
        .collect()
}

/// Called by a stub: `ret` is where the title's return address is (the
/// caller's `rsp` at the call), `xmm` the saved xmm0..xmm5, `which` the
/// function's image offset.
unsafe extern "system" fn probe(ret: *const u64, xmm: *const [f32; 24], which: u64) {
    let place = (which >> 32) as usize & 15;
    let which = which & 0xffff_ffff;
    let n = CALLS[place].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if n % SAMPLE != 0 {
        return;
    }
    use windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits;
    let (base, size) = (BASE.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed));
    let (mut low, mut high) = (0, 0);
    // SAFETY: writes the current thread's stack bounds.
    unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
    // The stack is scanned for return addresses into the title's code (a
    // value there that follows a call), not unwound: no registers but rsp.
    let mut key = [0u32; DEPTH];
    let mut found = 0;
    let at = ret as usize;
    let end = if (low..high).contains(&at) { high.min(at + 0x1000) } else { at + 8 };
    let mut slot = at;
    while slot + 8 <= end && found < DEPTH {
        // SAFETY: inside this thread's stack (or the one slot the call wrote).
        let value = unsafe { (slot as *const u64).read() } as usize;
        slot += 8;
        let Some(offset) = value.checked_sub(base).filter(|o| (8..size).contains(o)) else {
            continue;
        };
        // SAFETY: inside the mapped image.
        let before = unsafe { std::slice::from_raw_parts((value - 7) as *const u8, 7) };
        let call = before[2] == 0xe8
            || (before[5] == 0xff && (0xd0..=0xd7).contains(&before[6]))
            || (before[4] == 0xff && (0x50..=0x57).contains(&before[5]))
            || (before[1] == 0xff && matches!(before[2], 0x15 | 0x90..=0x97));
        if call {
            key[found] = offset as u32;
            found += 1;
        }
    }
    // SAFETY: the stub's save area, six xmm registers of four floats.
    let xmm = unsafe { &*xmm };
    let values = [xmm[0], xmm[4], xmm[8], xmm[12]];
    let Ok(mut seen) = SEEN.try_lock() else {
        return;
    };
    let one = seen.get_or_insert_with(HashMap::new).entry((which as u32, key)).or_default();
    if one.calls == 0 {
        (one.min0, one.max0) = (values[0], values[0]);
    }
    one.calls += 1;
    one.xmm = values;
    one.min0 = one.min0.min(values[0]);
    one.max0 = one.max0.max(values[0]);
}

/// The stub for the function at `at` (an address): saves rax, rcx, rdx,
/// r8-r11 and xmm0-5, calls [`probe`] and goes on to `trampoline`.
fn stub(which: u64, trampoline: usize) -> Vec<u8> {
    let mut s = vec![0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    s.extend([0x48, 0x81, 0xec, 0x80, 0, 0, 0]); // sub rsp, 0x80
    for n in 0..6u8 {
        // movdqu [rsp + 0x20 + 16n], xmmN
        s.extend([0xf3, 0x0f, 0x7f, 0x44 | (n << 3), 0x24, 0x20 + 16 * n]);
    }
    s.extend([0x48, 0x8d, 0x8c, 0x24, 0xb8, 0, 0, 0]); // lea rcx, [rsp + 0xb8]
    s.extend([0x48, 0x8d, 0x54, 0x24, 0x20]); // lea rdx, [rsp + 0x20]
    s.extend([0x49, 0xb8]); // mov r8, which
    s.extend(which.to_le_bytes());
    s.extend([0x48, 0xb8]); // mov rax, probe
    s.extend((probe as *const () as u64).to_le_bytes());
    s.extend([0xff, 0xd0]); // call rax
    for n in 0..6u8 {
        // movdqu xmmN, [rsp + 0x20 + 16n]
        s.extend([0xf3, 0x0f, 0x6f, 0x44 | (n << 3), 0x24, 0x20 + 16 * n]);
    }
    s.extend([0x48, 0x81, 0xc4, 0x80, 0, 0, 0]); // add rsp, 0x80
    s.extend([0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]);
    s.extend([0x48, 0xb8]); // mov rax, trampoline ; jmp rax (rax is volatile at entry)
    s.extend((trampoline as u64).to_le_bytes());
    s.extend([0xff, 0xe0]);
    s
}

/// Hooks the functions `VICTORY_CALL_TRACE` names and starts the log thread.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    let asked = asked();
    if asked.is_empty() {
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    SIZE.store(size, Ordering::Relaxed);
    for (slot, (offset, len)) in asked.into_iter().enumerate().take(16) {
        HOOKED.lock().unwrap_or_else(|e| e.into_inner()).push(offset);
        let placed = (|| {
            if offset + len > size {
                return Err("outside the image");
            }
            let at = base + offset;
            let place = crate::console_insn::near(at).ok_or("no room near the title's code")?;
            // SAFETY: inside the mapped image (checked above).
            let entry = unsafe { std::slice::from_raw_parts(at as *const u8, len) }.to_vec();
            let trampoline = place + 0x100;
            let mut back = entry;
            back.extend(
                crate::console_insn::jump(trampoline + back.len(), at + len).ok_or("no reach")?,
            );
            let code = stub(offset as u64 | (slot as u64) << 32, trampoline);
            let jump = crate::console_insn::jump(at, place).ok_or("stub out of reach")?;
            // SAFETY: our own code memory, which nothing runs yet.
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), place as *mut u8, code.len());
                std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline as *mut u8, back.len());
            }
            // SAFETY: the title's code, which nothing runs yet.
            if !unsafe { crate::descriptor_sites::write_code(at, &jump, len) } {
                return Err("code not writable");
            }
            Ok(())
        })();
        match placed {
            Ok(()) => tracing::info!("call trace: title+{offset:#x} hooked"),
            Err(why) => tracing::warn!(why, "call trace: title+{offset:#x} not hooked"),
        }
    }
    std::thread::spawn(|| {
        let mut last = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let secs = last.elapsed().as_secs_f32();
            last = std::time::Instant::now();
            let taken = SEEN.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let mut rows: Vec<_> = taken.into_iter().collect();
            rows.sort_by(|a, b| b.1.calls.cmp(&a.1.calls));
            tracing::info!("call trace: {} stacks over {secs:.1} s", rows.len());
            let hooked = HOOKED.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for (place, offset) in hooked.iter().enumerate() {
                let calls = CALLS[place].swap(0, std::sync::atomic::Ordering::Relaxed);
                tracing::info!("call trace: {offset:#x} all calls {:.1}/s", calls as f32 / secs);
            }
            for ((which, stack), seen) in rows.iter().take(60) {
                let stack: Vec<String> = stack.iter().map(|f| format!("{f:x}")).collect();
                tracing::info!(
                    "call trace: {which:#x} ~{:.1}/s xmm={:?} x0=[{}, {}] stack {}",
                    (seen.calls * SAMPLE) as f32 / secs,
                    seen.xmm,
                    seen.min0,
                    seen.max0,
                    stack.join(" ")
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_is_balanced() {
        let s = stub(0x1234, 0x1_4000_0000);
        // seven pushes and seven pops
        assert_eq!(&s[..11], &[0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
        assert!(s.windows(11).any(|w| w
            == [0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, 0x58]));
    }
}
