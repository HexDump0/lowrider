//! The title's in-game tick sent to the layer (`VICTORY_WATER_SYNC_TICK`,
//! `victory_gpu::watertick`), which calls it as it was.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! `frame_game_state_ingame_tick_q` (+0x812620) takes the state object in
//! `rcx` and runs a frame of the game: its job graph (the pads, then the
//! game's update, in which the water's CPU samplers read the ocean's maps),
//! the wait for the render thread and the frame's draws. Its entry, five
//! bytes: `push rsi` (56) and `sub rsp, 30h` (48 83 ec 30), nothing relative
//! to its place.
//!
//! Here the entry jumps to a stub that jumps on to the layer's function, and
//! a trampoline runs the two displaced instructions and goes on at +5: the
//! function as it was. The address and entry bytes are jaxe's
//! (MrEikka/jaxe, GPL-3.0-or-later: `crates/jaxe-game/src/hooks.rs`,
//! `ingame_tick`), checked against this exe.

/// `frame_game_state_ingame_tick_q`.
const INGAME_TICK: usize = 0x81_2620;
/// `push rsi ; sub rsp, 30h`: the bytes the jump displaces.
const ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x30];

/// The trampoline at `to`: the displaced instructions, then back to
/// `at + 5`.
fn trampoline(at: usize, to: usize) -> Option<Vec<u8>> {
    let mut out = ENTRY.to_vec();
    out.extend(crate::console_insn::jump(to + out.len(), at + ENTRY.len())?);
    Some(out)
}

/// `mov rax, handler ; jmp rax`.
fn onward(handler: usize) -> Vec<u8> {
    let mut out = vec![0x48, 0xb8];
    out.extend((handler as u64).to_le_bytes());
    out.extend([0xff, 0xe0]);
    out
}

/// Sends the title's in-game tick to `handler` (`extern "system" fn(state:
/// u64) -> u64`); the function as it was, as an address to call, or why not.
/// Said in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet; `handler` is such a function and lives as long as the process.
pub unsafe fn place(base: usize, size: usize, handler: usize) -> Result<usize, &'static str> {
    let placed = (|| {
        if INGAME_TICK + ENTRY.len() > size {
            return Err("outside the image");
        }
        let at = base + INGAME_TICK;
        // SAFETY: inside the mapped image (checked above).
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, ENTRY.len()) };
        if there != ENTRY {
            return Err("the title's bytes are not the in-game tick's (another build?)");
        }
        let place = crate::console_insn::near(at).ok_or("no room for code near the title's")?;
        let stub = onward(handler);
        let to = place + stub.len().next_multiple_of(16);
        let back = trampoline(at, to).ok_or("the trampoline is out of reach")?;
        let jump =
            crate::console_insn::jump(at, place).ok_or("the stub is out of a jump's reach")?;
        // SAFETY: our own code memory, which nothing runs yet.
        unsafe {
            std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len());
            std::ptr::copy_nonoverlapping(back.as_ptr(), to as *mut u8, back.len());
        }
        // SAFETY: the title's code, which nothing runs yet: the jump's five
        // bytes over the two displaced instructions.
        if !unsafe { crate::descriptor_sites::write_code(at, &jump, ENTRY.len()) } {
            return Err("the code could not be made writable");
        }
        Ok(to)
    })();
    match placed {
        Ok(_) => {
            tracing::info!("in-game tick: title+0x812620 hooked (VICTORY_WATER_SYNC_TICK)");
            println!("water sync: the title's in-game tick hooked");
        }
        Err(why) => {
            tracing::warn!(why, "in-game tick not hooked");
            println!("water sync: in-game tick not hooked: {why}");
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trampoline_runs_the_entry_and_returns_past_it() {
        let (at, to) = (0x1_4081_2620usize, 0x1_4070_0040usize);
        let body = trampoline(at, to).expect("in reach");
        assert_eq!(&body[..5], &ENTRY);
        assert_eq!(body[5], 0xe9);
        let rel = i32::from_le_bytes(body[6..10].try_into().unwrap());
        assert_eq!((to + body.len()) as i64 + i64::from(rel), (at + 5) as i64);
    }
}
