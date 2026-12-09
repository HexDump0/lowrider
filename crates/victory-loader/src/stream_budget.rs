//! The title's budget for streamed memory, lowered at its pager's init
//! (`VICTORY_STREAM_BUDGET_MB`, off without it): for a card with less memory
//! than the console the title thinks it runs on.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets): its
//! graphics init sets the budgets by the console it sees
//! (`xmem_set_stream_budgets`): the pool's, `g_mem_stream_pool_budget`
//! (+0x9c3e060, 3,977 MiB on Series S, 6,236 MiB on Series X), and ten
//! category budgets, `g_mem_stream_category_budgets` (+0x98d26e0, eight bytes
//! each). It asks the system nothing. Right after, `xmem_pager_init_from_budget`
//! calls `xmem_pager_init` (+0x1e6c110), having read the pool's budget for
//! nothing but that call's arguments, and no hand-out comes before it. From
//! then on the title's fit lowers the level caps of the lowest priority owners
//! of a category over its budget (`tex_stream_budget_lower_caps`), and a
//! hand-out past the pool's budget is refused. Lowering the pool's alone would
//! refuse loads without telling the fit what to thin, so the categories are
//! lowered in the same ratio.
//!
//! Here the entry of `xmem_pager_init` jumps to a stub that lowers the budgets
//! once (a multiple of 64 KiB each, as the title counts its use), then runs the
//! three pushes it displaced and goes on. Only lower: a budget at or above the
//! title's leaves the title's. The heap the title reserves for the pool keeps
//! its size (`memory_budget`'s `VICTORY_TILE_HEAP_MB` changes that, on Series
//! X): this thins what the title streams, and so the textures and buffers the
//! layer places on the card for it, not the RAM the heap pins.
//!
//! Ported from larp (gamingwithhomie/larp, GPL-3.0-or-later):
//! `crates/larp-gpu/src/pager.rs` (`lower_budget`) and the 1.0.2.1 table of
//! `crates/larp-game/src/hooks.rs` (`StreamPager`: `init`, `budget`,
//! `categories`), where it runs in larp's own allocator in the pager's place;
//! the hook on the title's own pager is ours.

/// `xmem_pager_init`: `push r15 ; push r14 ; push r13 ; push r12`.
const PAGER_INIT: usize = 0x1e6_c110;
const PAGER_INIT_ENTRY: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
/// The bytes the jump displaces: the first three pushes, whole.
const DISPLACED: usize = 6;
/// `g_mem_stream_pool_budget`, eight bytes.
const POOL_BUDGET: usize = 0x9c3_e060;
/// `g_mem_stream_category_budgets`, ten budgets of eight bytes.
const CATEGORY_BUDGETS: usize = 0x98d_26e0;
const CATEGORIES: usize = 10;

/// The pool budget asked for, in bytes (a multiple of 64 KiB); 0 for none.
static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The image's base, for the callback.
static BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `VICTORY_STREAM_BUDGET_MB=<MiB>`, 512 or more; `None` if unset or
/// malformed (said why).
pub fn asked_mb() -> Option<u64> {
    let spec = std::env::var("VICTORY_STREAM_BUDGET_MB").ok()?;
    let mb = spec.trim().parse::<u64>().ok().filter(|&mb| mb >= 512);
    if mb.is_none() {
        eprintln!("VIctory: VICTORY_STREAM_BUDGET_MB={spec}: expected MiB, 512 or more");
    }
    mb
}

/// Categories of 64 MiB or less keep the title's budget. On Series S the
/// small ones (5..8) are 16, 8, 16 and 1 MiB, on Series X 64, 8, 64 and 1 MiB,
/// while the world's are 80 MiB and up: lowered with the pool, the small ones
/// starve what the map and the interface stream (a map that never finishes
/// loading) for very little memory saved. Found by jaxe (MrEikka/jaxe,
/// GPL-3.0-or-later, `crates/jaxe-gpu/src/pager.rs` `SMALL_CATEGORY`).
const SMALL_CATEGORY: u64 = 64 << 20;

/// The budgets of the categories, `own` lowered in the ratio of `asked` to
/// the pool's `pool`, each a multiple of 64 KiB; a small one
/// ([`SMALL_CATEGORY`]) as it is.
fn lowered(own: &[u64; CATEGORIES], asked: u64, pool: u64) -> [u64; CATEGORIES] {
    own.map(|c| {
        if c <= SMALL_CATEGORY || pool == 0 {
            return c;
        }
        ((u128::from(c) * u128::from(asked) / u128::from(pool)) as u64) & !0xffff
    })
}

/// Called by the stub at the entry of `xmem_pager_init`, before it runs; does
/// its work once.
extern "system" fn at_pager_init() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use std::sync::atomic::Ordering::Relaxed;
        let (base, asked) = (BASE.load(Relaxed), ASKED.load(Relaxed));
        if base == 0 || asked == 0 {
            return;
        }
        let pool = (base + POOL_BUDGET) as *mut u64;
        // SAFETY: the title's pool budget, eight bytes of its mapped image's
        // data; its init thread is in the pager's init and nothing reads it
        // before a hand-out.
        let own = unsafe { pool.read_volatile() };
        if own == 0 || asked >= own {
            tracing::warn!(
                asked_mb = asked >> 20,
                title_mb = own >> 20,
                "streamed memory: the budget asked for (VICTORY_STREAM_BUDGET_MB) is not below the title's, which stays"
            );
            println!(
                "stream budget: {} MiB asked, not below the title's {} MiB; the title's stays",
                asked >> 20,
                own >> 20
            );
            return;
        }
        let at = (base + CATEGORY_BUDGETS) as *mut u64;
        let mut before = [0u64; CATEGORIES];
        for (i, c) in before.iter_mut().enumerate() {
            // SAFETY: the title's ten category budgets, as above.
            *c = unsafe { at.add(i).read_volatile() };
        }
        let after = lowered(&before, asked, own);
        for (i, c) in after.iter().enumerate() {
            // SAFETY: as above.
            unsafe { at.add(i).write_volatile(*c) };
        }
        // SAFETY: as above.
        unsafe { pool.write_volatile(asked) };
        let mb = |v: &[u64; CATEGORIES]| {
            v.iter()
                .map(|c| format!("{:.0}", *c as f64 / 1048576.0))
                .collect::<Vec<_>>()
                .join(", ")
        };
        tracing::info!(
            "streamed memory: the title's pool budget lowered from {} MB to {} MB (VICTORY_STREAM_BUDGET_MB), its category budgets from [{}] MB to [{}] MB",
            own >> 20,
            asked >> 20,
            mb(&before),
            mb(&after)
        );
        println!(
            "stream budget: the title's {} MiB lowered to {} MiB (categories [{}] -> [{}] MiB)",
            own >> 20,
            asked >> 20,
            mb(&before),
            mb(&after)
        );
    });
}

/// The stub: the argument registers kept, [`at_pager_init`] called on an
/// aligned stack with its shadow space, then the displaced pushes and back to
/// `at + DISPLACED`.
fn stub(at: usize, to: usize) -> Option<Vec<u8>> {
    // At the entry rsp is 8 past a multiple of 16; four pushes keep it so,
    // 0x28 more aligns it and leaves the callee's 32 bytes.
    let mut out = vec![0x51, 0x52, 0x41, 0x50, 0x41, 0x51]; // push rcx ; push rdx ; push r8 ; push r9
    out.extend([0x48, 0x83, 0xec, 0x28]); // sub rsp, 28h
    out.extend([0x48, 0xb8]); // mov rax, at_pager_init
    out.extend((at_pager_init as *const () as usize as u64).to_le_bytes());
    out.extend([0xff, 0xd0]); // call rax
    out.extend([0x48, 0x83, 0xc4, 0x28]); // add rsp, 28h
    out.extend([0x41, 0x59, 0x41, 0x58, 0x5a, 0x59]); // pop r9 ; pop r8 ; pop rdx ; pop rcx
    out.extend(&PAGER_INIT_ENTRY[..DISPLACED]); // push r15 ; push r14 ; push r13
    let back = crate::console_insn::jump(to + out.len(), at + DISPLACED)?;
    out.extend(back);
    Some(out)
}

/// Hooks `xmem_pager_init` if `VICTORY_STREAM_BUDGET_MB` asks for a budget;
/// what became of it, said in the log and on standard output. `None` when
/// not asked.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize) -> Option<crate::frame_rate::Patched> {
    use crate::frame_rate::Patched;
    let mb = asked_mb()?;
    let done = (|| {
        if [PAGER_INIT + PAGER_INIT_ENTRY.len(), POOL_BUDGET + 8, CATEGORY_BUDGETS + 8 * CATEGORIES]
            .iter()
            .any(|&end| end > size)
        {
            return Patched::Failed("outside the image");
        }
        let at = base + PAGER_INIT;
        // SAFETY: inside the mapped image (checked above).
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, PAGER_INIT_ENTRY.len()) };
        if there != PAGER_INIT_ENTRY {
            return Patched::Differs;
        }
        let Some(place) = crate::console_insn::near(at) else {
            return Patched::Failed("no room for code near the title's");
        };
        let Some(body) = stub(at, place) else {
            return Patched::Failed("the stub is out of a jump's reach");
        };
        // SAFETY: our own code memory (STUBS_LEN bytes), which nothing runs yet.
        unsafe { std::ptr::copy_nonoverlapping(body.as_ptr(), place as *mut u8, body.len()) };
        let Some(jump) = crate::console_insn::jump(at, place) else {
            return Patched::Failed("the stub is out of a jump's reach");
        };
        use std::sync::atomic::Ordering::Relaxed;
        BASE.store(base, Relaxed);
        ASKED.store((mb << 20) & !0xffff, Relaxed);
        // SAFETY: the title's code, which nothing runs yet; the jump's five
        // bytes and a nop over the three whole pushes.
        if !unsafe { crate::descriptor_sites::write_code(at, &jump, DISPLACED) } {
            return Patched::Failed("the code could not be made writable");
        }
        Patched::Done
    })();
    match done {
        Patched::Done => {
            tracing::info!(asked_mb = mb, "stream budget: xmem_pager_init at title+0x1e6c110 hooked to lower the title's budgets");
            println!("stream budget: {mb} MiB asked; the title's pager init hooked (the budgets are said when it runs)");
        }
        Patched::Differs => {
            tracing::warn!("stream budget: not hooked, the title's bytes at +0x1e6c110 are not xmem_pager_init's (another build?)");
            println!("stream budget: not hooked, another build of the title (the budget stays the title's)");
        }
        Patched::Failed(why) => {
            tracing::warn!(why, "stream budget: not hooked");
            println!("stream budget: not hooked: {why}");
        }
    }
    Some(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_follow_the_pool_in_its_ratio() {
        let mib = 1u64 << 20;
        let own = [800 * mib, 400 * mib, 0, 100 * mib + 12345, 0, 0, 0, 0, 0, 1];
        let after = lowered(&own, 2000 * mib, 4000 * mib);
        assert_eq!(after[0], 400 * mib);
        assert_eq!(after[1], 200 * mib);
        assert_eq!(after[2], 0);
        assert_eq!(after[3] % 0x10000, 0);
        assert!(after[3] <= (100 * mib + 12345) / 2);
        assert_eq!(after[9], 1);
    }

    #[test]
    fn small_categories_keep_the_title_budget() {
        let mib = 1u64 << 20;
        // Series S, 3,977 MiB lowered to 3,000.
        let own = [1029, 96, 100, 80, 100, 16, 8, 16, 1, 0].map(|m: u64| m * mib);
        let after = lowered(&own, 3000 * mib, 3977 * mib);
        assert!(after[0] < own[0] && after[4] < own[4]);
        assert_eq!(&after[5..], &own[5..]);
        assert_eq!(lowered(&[64 * mib; CATEGORIES], 1, 2)[0], 64 * mib);
    }

    #[test]
    fn the_stub_returns_past_the_displaced_pushes() {
        let (at, to) = (0x1_4000_0000usize, 0x1_3ff0_0000usize);
        let body = stub(at, to).expect("in reach");
        let n = body.len();
        assert_eq!(&body[n - 11..n - 5], &PAGER_INIT_ENTRY[..DISPLACED]);
        assert_eq!(body[n - 5], 0xe9);
        let rel = i32::from_le_bytes(body[n - 4..].try_into().unwrap());
        assert_eq!((to + n) as i64 + i64::from(rel), (at + DISPLACED) as i64);
    }
}
