//! The title's view slots go back to its pool only when no list in flight
//! can name them (`VICTORY_SLOT_DEFER=1`, off without it).
//!
//! The title gives a view slot back with `desc_view_pool_free` (+0x4fb0580),
//! a lock-free push onto a list that is last in, first out, with no frame
//! count and no fence: the slot freed last is the next one handed out. Two of
//! its paths free a slot while frames in flight still pick it by the index in
//! their data (a material's parameter change, the mip record's release):
//! lists recorded before the free and, for the release, lists of the frame
//! being recorded at the free, recorded after it. On the console that shows
//! nothing: at most one frame is in flight. Here it shows twice. The push
//! writes the list's link over the record's first word, our tag
//! (`crate::descriptor::VIEW_TAG`), so a list still in flight reads the slot
//! as no view at once (black); and a slot handed out again names the next
//! view, another texture, to the lists still in flight.
//!
//! So the push waits: [`freed`] (in place of `desc_view_pool_free`, on the
//! title's thread) queues the slot, and it is pushed ([`send`], at each host
//! submission and at each later free) when [`frames`] title presents have
//! come since and every host submission begun or queued by then has finished.
//! Until then the record is left as the title left it, our tag and the view
//! it named: lists that still name the slot show its old texture. No title
//! code reads a freed slot's record, and the pool cannot hand it out.
//!
//! And the old texture's bytes stay: the layer's pass over the slots whose
//! texture memory changed (`crate::draw`) passes over a held slot
//! ([`held`]). The title often frees a slot because it lets the texture's
//! memory go, and its pager hands that memory to another texture at once;
//! a held slot, its record whole, was found changed and the other
//! texture's bytes were uploaded into the old host texture, laid out as the
//! old one (a face of coloured blocks, run 2026-12-07 21:52). A texture
//! that keeps its memory is uploaded through its live slots as before.
//!
//! At the push the record is made to read as no view and the layer is told,
//! as at a title write ([`finish_send`]): what the slot named is let go then. The
//! push itself is the title's function as it was, a compare-and-exchange loop
//! on the pool's globals, which may run on any thread.
//!
//! The pool has no count of its own and its allocation returns 0 from an
//! empty list, untested by its callers. More than [`LIMIT`] slots waiting is
//! taken as a fault of this module's: the oldest are pushed early, counted
//! and said once.
//!
//! Ported from jaxe (MrEikka/jaxe, GPL-3.0-or-later):
//! `crates/jaxe-gpu/src/slotfree.rs` (the queue, its stamp cursor and test)
//! and the detour of `apps/jaxe/src/hooks.rs` (`view_pool_freed`); jaxe also
//! clears the record and holds the host slot in its texture registry, which
//! this layer does not have: here the record itself stays whole until the
//! push. The hook is placed by `victory_loader::slot_defer`.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

/// Title presents that must have come since a free before its stamp is
/// taken, by default (`VICTORY_SLOT_DEFER=1`).
const FRAMES: u64 = 3;

/// Slots waiting at most. The pool holds 327,680; a driven run frees up to
/// some 2,800 a frame (jaxe's count).
const LIMIT: usize = 65_536;

/// `VICTORY_SLOT_DEFER`: unset or 0, off; 1, on with [`FRAMES`]; 2 to 8, on
/// with that many presents. `None` when off (said why if malformed).
pub fn asked() -> Option<u64> {
    let spec = std::env::var("VICTORY_SLOT_DEFER").ok()?;
    match spec.trim().parse::<u64>() {
        Ok(0) => None,
        Ok(1) => Some(FRAMES),
        Ok(n @ 2..=8) => Some(n),
        _ => {
            eprintln!(
                "VIctory: VICTORY_SLOT_DEFER={spec}: expected 0 (off), 1 (on) or 2 to 8 (presents)"
            );
            None
        }
    }
}

struct Waiting {
    slot: u64,
    /// Title presents at the free.
    frame: u64,
    /// The newest host submission begun or queued when [`frames`] presents
    /// had come since the free; 0 until then.
    stamp: u64,
}

struct Queue {
    entries: VecDeque<Waiting>,
    /// Length of the stamped prefix: `entries[..stamped]` all have
    /// `stamp != 0`, every entry after still has `stamp == 0`.
    stamped: usize,
}

impl Queue {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            stamped: 0,
        }
    }

    fn push(&mut self, slot: u64, frame: u64) {
        self.entries.push_back(Waiting {
            slot,
            frame,
            stamp: 0,
        });
    }

    /// Stamps the entries newly eligible (from the cursor) and takes those
    /// whose wait is over, or that are over [`LIMIT`]: the slots, how many
    /// went early, and the presents they waited in all.
    fn take_ready(
        &mut self,
        wait: u64,
        frame: u64,
        started: u64,
        finished: u64,
    ) -> (Vec<u64>, u64, u64) {
        if self.entries.is_empty() {
            return (Vec::new(), 0, 0);
        }
        // Oldest first, so the frames and the stamps rise along the queue.
        let stamp_value = started.max(1);
        while let Some(w) = self.entries.get_mut(self.stamped) {
            if frame < w.frame.saturating_add(wait) {
                break;
            }
            w.stamp = stamp_value;
            self.stamped += 1;
        }
        let mut ready = Vec::new();
        let mut early = 0u64;
        let mut waited_frames = 0u64;
        while let Some(w) = self.entries.front() {
            let over = self.entries.len() > LIMIT;
            if !over && (w.stamp == 0 || finished < w.stamp) {
                break;
            }
            let was_stamped = w.stamp != 0;
            early += u64::from(over && (!was_stamped || finished < w.stamp));
            waited_frames += frame.saturating_sub(w.frame);
            ready.push(w.slot);
            self.entries.pop_front();
            if was_stamped {
                self.stamped -= 1;
            }
        }
        (ready, early, waited_frames)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
/// Lock-free mirror of "the queue is not empty", so [`send`] skips the lock
/// when idle.
static HAS_WAITING: AtomicBool = AtomicBool::new(false);
/// `desc_view_pool_free` as it was, as an address; 0 until the hook is placed.
static PUSH: AtomicUsize = AtomicUsize::new(0);
/// Presents a free waits for.
static WAIT: AtomicU64 = AtomicU64::new(FRAMES);

const DEFERRED: usize = 0;
const PUSHED: usize = 1;
const EARLY: usize = 2;
const WAITED_FRAMES: usize = 3;
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static MOST: AtomicU64 = AtomicU64::new(0);
static EARLY_SAID: AtomicBool = AtomicBool::new(false);
/// The slots in [`QUEUE`], by their record's address, for [`held`].
static HELD: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
/// The texture pass's looks at held slots since the last line.
static PASSED: AtomicU64 = AtomicU64::new(0);

/// Whether the title slot whose record is at `handle` is held back here:
/// freed, its record still whole. The texture pass leaves its host texture
/// as it is (module comment).
pub(crate) fn held(handle: u64) -> bool {
    if !HAS_WAITING.load(Acquire) {
        return false;
    }
    let held = HELD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|h| h.contains(&handle));
    if held {
        PASSED.fetch_add(1, Relaxed);
    }
    held
}

/// The hook is placed: `push` is `desc_view_pool_free` as it was, and a
/// freed slot waits for `frames` presents and the submissions of then.
pub fn placed(push: usize, frames: u64) {
    WAIT.store(frames.max(1), Relaxed);
    PUSH.store(push, Release);
    tracing::info!(
        frames,
        "freed view slots: held back from the title's pool until no list in flight names them (VICTORY_SLOT_DEFER)"
    );
}

/// Where the title's `desc_view_pool_free` goes once the hook is placed.
/// Its `rax` was the compare-and-exchange's leftover, which no caller reads
/// (jaxe's reading of its callers).
pub extern "system" fn freed(slot: u64) -> u64 {
    defer(slot);
    0
}

/// When the wait of a free that comes now is measured from, and what its
/// stamp would be: the title's presents, then (read after) the newest host
/// submission begun or queued and the newest finished.
fn now() -> (u64, u64, u64) {
    let frame = crate::queue::frames_presented();
    let started = crate::host::newest_submission();
    let finished = crate::host::submissions().1;
    (frame, started, finished)
}

fn defer(slot: u64) {
    COUNTS[DEFERRED].fetch_add(1, Relaxed);
    let push = PUSH.load(Acquire);
    if push == 0 {
        return;
    }
    HELD.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new)
        .insert(slot);
    let (frame, started, finished) = now();
    let out = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        q.push(slot, frame);
        MOST.fetch_max(q.entries.len() as u64, Relaxed);
        let out = q.take_ready(WAIT.load(Relaxed), frame, started, finished);
        HAS_WAITING.store(!q.entries.is_empty(), Release);
        out
    };
    finish_send(push, out);
}

/// Pushes the slots whose wait is over; at each host submission.
pub(crate) fn send() {
    let push = PUSH.load(Acquire);
    if push == 0 || !HAS_WAITING.load(Acquire) {
        return;
    }
    let (frame, started, finished) = now();
    let out = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let out = q.take_ready(WAIT.load(Relaxed), frame, started, finished);
        HAS_WAITING.store(!q.entries.is_empty(), Release);
        out
    };
    finish_send(push, out);
}

fn finish_send(push: usize, (ready, early, waited_frames): (Vec<u64>, u64, u64)) {
    if early > 0 {
        COUNTS[EARLY].fetch_add(early, Relaxed);
        if !EARLY_SAID.swap(true, Relaxed) {
            tracing::warn!(
                "freed view slots: more than {LIMIT} wait to go back to the title's pool; the oldest go back before \
                 their lists have finished (said once; counted in the periodic line)"
            );
        }
    }
    if ready.is_empty() {
        return;
    }
    COUNTS[WAITED_FRAMES].fetch_add(waited_frames, Relaxed);
    COUNTS[PUSHED].fetch_add(ready.len() as u64, Relaxed);
    // Before the push: once the pool has the slot, a view the title writes
    // there is a live one, for the texture pass too.
    if let Some(h) = HELD.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        for slot in &ready {
            h.remove(slot);
        }
    }
    // SAFETY: `desc_view_pool_free(slot)` as it was (`victory_loader::slot_defer`'s
    // trampoline), for a slot the title freed and nothing has taken since.
    let push: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(push) };
    for slot in ready {
        // The record reads as no view from here, and the layer looks at it
        // again as at a title write: what it named is let go now. The push
        // writes over the same word, a store the layer is not told of: with
        // the title's own free the slot was handed out again at once and
        // written (and told), here it may lie in the pool for long, its host
        // texture held (run 2026-12-07 22:04: the card's memory 6.6 to 9.4 GB
        // in 40 s, stopped for memory).
        // SAFETY: the slot's record, which the title gave up and which no
        // thread writes until the pool hands the slot out again.
        unsafe { (slot as *mut u32).write_volatile(0) };
        crate::descriptor::rewritten(slot);
        push(slot);
    }
}

/// With the frame line: per frame, the frees held back and the slots given
/// back, how long they waited, those given back early for the limit (expect
/// 0), and how many wait.
pub(crate) fn line(frames: f64) {
    if PUSH.load(Relaxed) == 0 || frames <= 0.0 {
        return;
    }
    let c: [f64; 4] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed) as f64);
    let waiting = QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .len();
    if c[DEFERRED] > 0.0 || waiting > 0 {
        tracing::info!(
            "freed view slots per frame: {:.1} held back from the title's pool, {:.1} given back (after {:.1} presents \
             on average), {:.2} given back early for the limit of {LIMIT} (expect 0); {waiting} wait now, {} at most; \
             {:.1} looks of the texture pass passed over held slots",
            c[DEFERRED] / frames,
            c[PUSHED] / frames,
            if c[PUSHED] > 0.0 {
                c[WAITED_FRAMES] / c[PUSHED]
            } else {
                0.0
            },
            c[EARLY] / frames,
            MOST.load(Relaxed),
            PASSED.swap(0, Relaxed) as f64 / frames,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The full rescan the cursor replaces (jaxe's reference).
    fn ref_take_ready(
        q: &mut VecDeque<Waiting>,
        frame: u64,
        started: u64,
        finished: u64,
    ) -> (Vec<u64>, u64, u64) {
        for w in q.iter_mut() {
            if w.stamp != 0 {
                continue;
            }
            if frame < w.frame.saturating_add(FRAMES) {
                break;
            }
            w.stamp = started.max(1);
        }
        let (mut ready, mut early, mut waited) = (Vec::new(), 0u64, 0u64);
        while let Some(w) = q.front() {
            let over = q.len() > LIMIT;
            if !over && (w.stamp == 0 || finished < w.stamp) {
                break;
            }
            early += u64::from(over && (w.stamp == 0 || finished < w.stamp));
            waited += frame.saturating_sub(w.frame);
            ready.push(w.slot);
            q.pop_front();
        }
        (ready, early, waited)
    }

    #[test]
    fn the_cursor_matches_a_full_scan_and_the_limit() {
        let mut fast = Queue::new();
        let mut reference: VecDeque<Waiting> = VecDeque::new();
        let (mut slot, mut frame, mut started, mut finished) = (0x1000u64, 1u64, 1u64, 0u64);
        let same = |q: &Queue, r: &VecDeque<Waiting>| {
            assert_eq!(q.entries.len(), r.len());
            for (i, (a, b)) in q.entries.iter().zip(r.iter()).enumerate() {
                assert_eq!((a.slot, a.frame, a.stamp), (b.slot, b.frame, b.stamp));
                assert_eq!(i < q.stamped, a.stamp != 0);
            }
        };
        for step in 0..400u64 {
            frame += u64::from(step % 20 == 0);
            started += u64::from(step % 7 == 0);
            if step % 11 == 0 && finished < started {
                finished += 1;
            }
            for _ in 0..5 {
                slot += 0x20;
                fast.push(slot, frame);
                reference.push_back(Waiting {
                    slot,
                    frame,
                    stamp: 0,
                });
                assert_eq!(
                    fast.take_ready(FRAMES, frame, started, finished),
                    ref_take_ready(&mut reference, frame, started, finished)
                );
                same(&fast, &reference);
            }
        }
        frame += FRAMES + 1;
        started += 1;
        finished = started;
        assert_eq!(
            fast.take_ready(FRAMES, frame, started, finished),
            ref_take_ready(&mut reference, frame, started, finished)
        );
        assert!(fast.entries.is_empty());
        assert_eq!(fast.stamped, 0);
        for _ in 0..=LIMIT + 10 {
            slot += 0x20;
            fast.push(slot, frame);
            reference.push_back(Waiting {
                slot,
                frame,
                stamp: 0,
            });
        }
        let got = fast.take_ready(FRAMES, frame, started, finished);
        assert_eq!(
            got,
            ref_take_ready(&mut reference, frame, started, finished)
        );
        assert_eq!(got.1, 11);
        assert_eq!(fast.stamped, 0);
        same(&fast, &reference);
    }

    #[test]
    fn a_slot_waits_for_its_presents_and_then_its_submissions() {
        let mut q = Queue::new();
        q.push(0x40, 10);
        // Two presents later: not stamped yet.
        assert!(q.take_ready(3, 12, 100, 100).0.is_empty());
        // Three: stamped with the newest submission (105), not finished.
        assert!(q.take_ready(3, 13, 105, 104).0.is_empty());
        // Later submissions do not move the stamp.
        assert!(q.take_ready(3, 14, 109, 104).0.is_empty());
        assert_eq!(q.take_ready(3, 14, 109, 105).0, vec![0x40]);
    }
}
