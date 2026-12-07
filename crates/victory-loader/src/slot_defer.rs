//! The title's `desc_view_pool_free` sent to the layer (`VICTORY_SLOT_DEFER`,
//! `victory_gpu::slotfree`), which pushes the slot later with the function as
//! it was.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! `desc_view_pool_free` (+0x4fb0580) takes the slot's record address in
//! `rcx`, turns it into an index against the pool's base (a RIP-relative
//! global), writes the list's head into the record's first word and swaps
//! the head for the slot with a `lock cmpxchg`. Its entry, ten bytes:
//! `mov rax, rcx` (48 89 c8) and `sub rax, [rip+disp32]` (48 2b 05 disp32).
//!
//! Here the entry jumps to a stub that jumps on to the layer's function, and
//! a trampoline runs the two displaced instructions (the displacement moved
//! for its place) and goes on at +10: the function as it was, for the layer's
//! push. The table and the entry bytes are jaxe's (MrEikka/jaxe,
//! GPL-3.0-or-later: `crates/jaxe-game/src/hooks.rs`, `view_pool_free`),
//! checked against this exe.

/// `desc_view_pool_free`.
const VIEW_POOL_FREE: usize = 0x4fb_0580;
/// `mov rax, rcx ; sub rax, [rip+0x2636f5e]`: the bytes the jump displaces.
const ENTRY: [u8; 10] = [0x48, 0x89, 0xc8, 0x48, 0x2b, 0x05, 0x5e, 0x6f, 0x63, 0x02];
/// Where the displacement is in [`ENTRY`], and where its instruction ends.
const DISP: usize = 6;
const DISPLACED: usize = 10;

/// The trampoline at `to`: the displaced instructions with the displacement
/// made for `to`, then back to `at + DISPLACED`.
fn trampoline(at: usize, to: usize) -> Option<Vec<u8>> {
    let disp = i32::from_le_bytes(ENTRY[DISP..DISPLACED].try_into().ok()?);
    let target = (at + DISPLACED) as i64 + i64::from(disp);
    let moved = i32::try_from(target - (to + DISPLACED) as i64).ok()?;
    let mut out = ENTRY[..DISP].to_vec();
    out.extend(moved.to_le_bytes());
    out.extend(crate::console_insn::jump(to + out.len(), at + DISPLACED)?);
    Some(out)
}

/// `mov rax, handler ; jmp rax`.
fn onward(handler: usize) -> Vec<u8> {
    let mut out = vec![0x48, 0xb8];
    out.extend((handler as u64).to_le_bytes());
    out.extend([0xff, 0xe0]);
    out
}

/// Sends the title's `desc_view_pool_free` to `handler` (`extern "system"
/// fn(slot: u64) -> u64`); the function as it was, as an address to call, or
/// why not. Said in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet; `handler` is such a function and lives as long as the process.
pub unsafe fn place(base: usize, size: usize, handler: usize) -> Result<usize, &'static str> {
    let placed = (|| {
        if VIEW_POOL_FREE + DISPLACED > size {
            return Err("outside the image");
        }
        let at = base + VIEW_POOL_FREE;
        // SAFETY: inside the mapped image (checked above).
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, DISPLACED) };
        if there != ENTRY {
            return Err("the title's bytes are not desc_view_pool_free's (another build?)");
        }
        let place = crate::console_insn::near(at).ok_or("no room for code near the title's")?;
        let stub = onward(handler);
        let to = place + stub.len().next_multiple_of(16);
        let back = trampoline(at, to).ok_or("the trampoline is out of reach")?;
        let jump =
            crate::console_insn::jump(at, place).ok_or("the stub is out of a jump's reach")?;
        // SAFETY: our own code memory (`STUBS_LEN` bytes), which nothing runs yet.
        unsafe {
            std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len());
            std::ptr::copy_nonoverlapping(back.as_ptr(), to as *mut u8, back.len());
        }
        // SAFETY: the title's code, which nothing runs yet; the jump's five
        // bytes and nops over the rest of the two displaced instructions.
        if !unsafe { crate::descriptor_sites::write_code(at, &jump, DISPLACED) } {
            return Err("the code could not be made writable");
        }
        Ok(to)
    })();
    match placed {
        Ok(_) => {
            tracing::info!(
                "freed view slots: desc_view_pool_free at title+0x4fb0580 hooked (VICTORY_SLOT_DEFER)"
            );
            println!(
                "slot defer: the title's view-slot free hooked; freed slots wait for their lists"
            );
        }
        Err(why) => {
            tracing::warn!(why, "freed view slots: desc_view_pool_free not hooked");
            println!("slot defer: not hooked: {why}");
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trampoline_reads_the_same_global_and_returns_past_the_entry() {
        let (at, to) = (0x1_44fb_0580usize, 0x1_44f0_0040usize);
        let body = trampoline(at, to).expect("in reach");
        assert_eq!(&body[..DISP], &ENTRY[..DISP]);
        let disp = i32::from_le_bytes(body[DISP..DISPLACED].try_into().unwrap());
        assert_eq!((to + DISPLACED) as i64 + i64::from(disp), 0x1_475e_74e8);
        assert_eq!(body[DISPLACED], 0xe9);
        let rel = i32::from_le_bytes(body[DISPLACED + 1..].try_into().unwrap());
        assert_eq!(
            (to + body.len()) as i64 + i64::from(rel),
            (at + DISPLACED) as i64
        );
    }
}
