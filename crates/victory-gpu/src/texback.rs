//! Textures the GPU writes that the title's own code then reads on the CPU. On
//! the console the CPU and the GPU share memory, so what a compute pass or a
//! draw stores into a texture is in title memory for the CPU to read. Here it
//! stays in the texture's host copy. The title's ocean is one: its wave passes
//! write a 256x256 height map (R32_FLOAT) and a displacement map
//! (R32G32_FLOAT), and its CPU code samples both, which is what boats float
//! on; it read memory nothing had written, and boats sank. The phone camera's
//! photo is another: the capture is drawn into a 960x536 linear RGBA8 target,
//! and the title's CPU encodes its JPEG from title memory; it read zeros and
//! saved black photos.
//!
//! For textures of the kinds in [`kinds`], a list in which shaders write one,
//! or draw into one, copies it into a read-back buffer of ours when it closes,
//! and once the list has run the texels are tiled into the texture's title
//! memory in the console's layout, as the console's GPU would have left them.
//!
//! shortcut: by kind, not by texture: textures of those kinds the title never
//! reads are copied back too (about a megabyte per such list). The copy shows
//! what the list's last write left; a title read in between sees the frame
//! before, as it would before the console's GPU has run.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;

/// The kinds copied back: (width, height, format).
fn kinds() -> &'static [(u64, u32, u32)] {
    static KINDS: OnceLock<Vec<(u64, u32, u32)>> = OnceLock::new();
    KINDS.get_or_init(|| {
        // The water's five compute-written kinds, and the phone camera's
        // 960x536 linear RGBA8 photo target. The fifth, 64x64 R8G8_UNORM
        // (format 50), is the flow map of rivers and pools: without it the
        // player and boats there were pushed one fixed way and could drown
        // (ReVIctory 001123e, ReTerryDavis/ReVIctory, via lobomfz/VIctory-xmem
        // fb21a48; GPL-3.0-or-later). `VICTORY_TEXTURE_BACK=<WxHfN,...>`
        // replaces the list (ReVIctory's switch).
        const DEFAULT: &str = "256x256f41,256x256f16,64x64f16,64x64f50,128x128f36,960x536f28";
        let list = std::env::var("VICTORY_TEXTURE_BACK").unwrap_or_else(|_| DEFAULT.to_owned());
        let kinds: Vec<(u64, u32, u32)> = list
            .split(',')
            .filter_map(|k| {
                let (size, format) = k.trim().split_once('f')?;
                let (w, h) = size.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?, format.parse().ok()?))
            })
            .collect();
        if !kinds.is_empty() {
            tracing::info!(
                ?kinds,
                "textures of these kinds are copied back into title memory"
            );
        }
        kinds
    })
}

/// Whether title texture `resource` is of a kind copied back.
pub(crate) fn wanted(resource: This) -> bool {
    let kinds = kinds();
    !kinds.is_empty() && crate::resource::texture_kind(resource).is_some_and(|k| kinds.contains(&k))
}

/// The phone camera draws its photo into a single-sample, one-level, linear
/// RGBA8 render target before the title's CPU encodes it from title memory.
/// In the phone-gallery reproduction that target was 960x536 and the saved
/// JPEG of the same size was black: nothing had copied the drawn texels back.
pub(crate) fn render_target_wanted(resource: This) -> bool {
    const PHOTO: (u64, u32, u32) = (960, 536, 28);
    crate::resource::linear_render_target_kind(resource) == Some(PHOTO) && kinds().contains(&PHOTO)
}

/// An outstanding write to a specific allocation. Mapping and resource
/// changes invalidate only the writes that could touch the replaced memory.
struct Ticket {
    owner: usize,
    at: usize,
    end: usize,
    valid: AtomicBool,
    busy: Mutex<()>,
}

static TICKETS: Mutex<Vec<Weak<Ticket>>> = Mutex::new(Vec::new());
static TRACKING: AtomicBool = AtomicBool::new(false);

static KEPT: Mutex<Vec<((usize, usize, usize), Vec<u8>)>> = Mutex::new(Vec::new());

struct Pool {
    by_size: std::collections::BTreeMap<u64, Vec<ID3D12Resource>>,
    bytes: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    by_size: std::collections::BTreeMap::new(),
    bytes: 0,
});

fn pooled(size: u64) -> bool {
    (1..=1 << 20).contains(&size)
}

fn ready_buffer(size: u64) -> Option<ID3D12Resource> {
    if !pooled(size) {
        return None;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let group = pool.by_size.get_mut(&size)?;
    let buffer = group.pop()?;
    if group.is_empty() {
        pool.by_size.remove(&size);
    }
    pool.bytes -= size.next_multiple_of(65536);
    Some(buffer)
}

fn recycle(size: u64, buffer: ID3D12Resource) {
    if !pooled(size) {
        return;
    }
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    let charge = size.next_multiple_of(65536);
    if pool.bytes + charge <= 32 << 20 {
        pool.bytes += charge;
        pool.by_size.entry(size).or_default().push(buffer);
    }
}

static WAITING: Mutex<Vec<Back>> = Mutex::new(Vec::new());
static WAITS: AtomicBool = AtomicBool::new(false);

fn track(owner: usize, at: usize, end: usize) -> Arc<Ticket> {
    let ticket = Arc::new(Ticket {
        owner,
        at,
        end,
        valid: AtomicBool::new(true),
        busy: Mutex::new(()),
    });
    let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|weak| weak.strong_count() != 0);
    tickets.push(Arc::downgrade(&ticket));
    TRACKING.store(true, Ordering::Relaxed);
    ticket
}

fn invalidate(matches: impl Fn(usize, usize, usize) -> bool) {
    if !TRACKING.load(Ordering::Relaxed) {
        return;
    }
    let hit: Vec<Arc<Ticket>> = {
        let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
        let mut hit = Vec::new();
        tickets.retain(|weak| {
            let Some(ticket) = weak.upgrade() else {
                return false;
            };
            if matches(ticket.owner, ticket.at, ticket.end) {
                ticket.valid.store(false, Ordering::Release);
                hit.push(ticket);
            }
            true
        });
        hit
    };
    KEPT.lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|((owner, at, end), _)| !matches(*owner, *at, *end));
    for ticket in hit {
        drop(ticket.busy.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

pub(crate) fn released(owner: usize) {
    invalidate(|of, _, _| of == owner);
}

pub(crate) fn replaced(at: usize) {
    invalidate(|_, start, _| start == at);
}

pub(crate) fn remapped(at: usize, len: usize) {
    let end = at.saturating_add(len);
    invalidate(|_, start, stop| at < stop && start < end);
}

pub(crate) struct Target {
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
}

impl Target {
    pub(crate) fn new(resource: This) -> Option<Self> {
        // Keep the host copy independently of the title's resource lifetime.
        let copy = crate::resource::host_copy(resource)?;
        let (layout, at, size) = crate::resource::title_texture(resource)?;
        let end = at.checked_add(size).filter(|&end| at != 0 && end > at)?;
        let ticket = track(resource as usize, at, end);
        Some(Self {
            copy,
            layout,
            ticket,
        })
    }

    pub(crate) fn owner(&self) -> usize {
        self.ticket.owner
    }
}

/// The readback resources and the allocation the pixels belong to.
pub(crate) struct Back {
    buffer: ID3D12Resource,
    size: u64,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    mips: u32,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    /// Title frames presented when it was recorded ([`crate::queue::frames_presented`]).
    frame: u64,
    /// In-game ticks begun when it was recorded ([`tick_begins`]).
    tick: u64,
    /// One of the water's kinds (not the phone's photo): counted in [`PENDING`].
    water: bool,
}

impl Drop for Back {
    fn drop(&mut self) {
        if self.water {
            pending_done(self.frame);
            tick_pending_done(self.tick);
        }
    }
}

/// Water read-backs recorded and not landed (or dropped), by the title frame
/// they were recorded in: what [`hold_title`] waits for.
static PENDING: Mutex<std::collections::BTreeMap<u64, u32>> =
    Mutex::new(std::collections::BTreeMap::new());
static PENDING_MOVED: std::sync::Condvar = std::sync::Condvar::new();

/// Since the start: water read-backs landed, by how many title frames were
/// presented between their recording and their landing (0, 1, 2, 3, 4+).
static LAG: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Since the start: title presents held by [`hold_title`], the milliseconds
/// held, and holds that gave up (the limit).
static HELD: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// In-game ticks begun ([`tick_begins`]; 0 without the hook).
static TICKS: AtomicU64 = AtomicU64::new(0);
/// Water read-backs recorded and not landed (or dropped), by the tick they
/// were recorded in.
static TICK_PENDING: Mutex<std::collections::BTreeMap<u64, u32>> =
    Mutex::new(std::collections::BTreeMap::new());
static TICK_PENDING_MOVED: std::sync::Condvar = std::sync::Condvar::new();
/// Since the start: ticks begun, and of them those that began with water
/// read-backs of 1, 2 and 3 or more ticks before not landed (as found,
/// before any wait).
static TICK_LATE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Since the start: ticks held ([`tick_begins`]), the milliseconds held,
/// and holds that gave up (the limit).
static TICK_HELD: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn tick_pending_done(tick: u64) {
    let mut pending = TICK_PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = pending.get_mut(&tick) {
        *n -= 1;
        if *n == 0 {
            pending.remove(&tick);
        }
    }
    drop(pending);
    TICK_PENDING_MOVED.notify_all();
}

/// At the start of the title's in-game tick (its thread,
/// `crate::watertick`): counts the water read-backs of earlier ticks not
/// landed and, with `wait` > 0, waits (at most 250 ms) until those recorded
/// `wait` ticks before or earlier have.
pub(crate) fn tick_begins(wait: u64) {
    let tick = TICKS.fetch_add(1, Ordering::AcqRel) + 1;
    let mut pending = TICK_PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let oldest = |p: &std::collections::BTreeMap<u64, u32>| p.keys().next().copied();
    TICK_LATE[0].fetch_add(1, Ordering::Relaxed);
    if let Some(age) = oldest(&pending).map(|t| tick.saturating_sub(t)) {
        for (i, late) in TICK_LATE[1..].iter().enumerate() {
            if age > i as u64 {
                late.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    if wait == 0 {
        return;
    }
    let waits = |p: &std::collections::BTreeMap<u64, u32>| oldest(p).is_some_and(|t| t + wait <= tick);
    if !waits(&pending) {
        return;
    }
    let began = std::time::Instant::now();
    let _held = crate::timeline::span("the in-game tick waits for water read-backs");
    let most = std::time::Duration::from_millis(250);
    let mut gave_up = false;
    while waits(&pending) {
        let Some(left) = most.checked_sub(began.elapsed()) else {
            gave_up = true;
            break;
        };
        pending = TICK_PENDING_MOVED
            .wait_timeout(pending, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    drop(pending);
    TICK_HELD[0].fetch_add(1, Ordering::Relaxed);
    TICK_HELD[1].fetch_add(began.elapsed().as_millis() as u64, Ordering::Relaxed);
    TICK_HELD[2].fetch_add(u64::from(gave_up), Ordering::Relaxed);
}

fn pending_add(frame: u64) {
    *PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(frame)
        .or_default() += 1;
}

fn pending_done(frame: u64) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = pending.get_mut(&frame) {
        *n -= 1;
        if *n == 0 {
            pending.remove(&frame);
        }
    }
    drop(pending);
    PENDING_MOVED.notify_all();
}

/// `VICTORY_WATER_SYNC=<n>` (off without it; 1 to 3): at the title's present
/// of frame F, the title waits until the water read-backs of frame F-n and
/// before have landed in its memory (at most 250 ms). The title's CPU samples
/// the ocean's height and displacement maps (what boats float on) from a ring
/// of slots a fixed number of its frames after the GPU wrote them, without a
/// fence (as jaxe found: MrEikka/jaxe, GPL-3.0-or-later, copyback). Sent ahead,
/// our submissions can land later than that, so the CPU read a slot not yet
/// written for this lap: wave heights from frames earlier, more wrong the
/// longer the step (`VICTORY_GAME_STEP_MS`).
fn water_sync() -> Option<u64> {
    static N: OnceLock<Option<u64>> = OnceLock::new();
    *N.get_or_init(|| {
        let n = std::env::var("VICTORY_WATER_SYNC")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| (1..=3).contains(n));
        if let Some(n) = n {
            tracing::info!(n, "water read-backs: the title's present waits for those of {n} frame(s) back (VICTORY_WATER_SYNC)");
        }
        n
    })
}

/// At the title's present of frame `frame` (on its thread): with
/// [`water_sync`], waits for the water read-backs it asks for.
pub(crate) fn hold_title(frame: u64) {
    let Some(n) = water_sync() else {
        return;
    };
    // Recorded with `t` frames presented: drawn for frame t+1. Wanted landed:
    // frames up to F-n, i.e. t < F-n.
    let Some(limit) = frame.checked_sub(n) else {
        return;
    };
    let waits = |p: &std::collections::BTreeMap<u64, u32>| p.keys().next().is_some_and(|&t| t < limit);
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if !waits(&pending) {
        return;
    }
    let began = std::time::Instant::now();
    let _held = crate::timeline::span("the title's present waits for water read-backs");
    let most = std::time::Duration::from_millis(250);
    let mut gave_up = false;
    while waits(&pending) {
        let Some(left) = most.checked_sub(began.elapsed()) else {
            gave_up = true;
            break;
        };
        pending = PENDING_MOVED
            .wait_timeout(pending, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    drop(pending);
    HELD[0].fetch_add(1, Ordering::Relaxed);
    HELD[1].fetch_add(began.elapsed().as_millis() as u64, Ordering::Relaxed);
    HELD[2].fetch_add(u64::from(gave_up), Ordering::Relaxed);
}

impl Back {
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.ticket.at, self.ticket.end)
    }
}

/// Records a host copy from a texture already in COPY_SOURCE.
pub(crate) fn record(list: &ID3D12GraphicsCommandList, target: Target) -> Option<Back> {
    if !target.ticket.valid.load(Ordering::Acquire) {
        return None;
    }
    let host = crate::host::host()?;
    let texture = &target.copy.texture;
    // SAFETY: a live texture kept through the command list's state tracking.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels.max(1));
    let subresources = mips * u32::from(desc.DepthOrArraySize.max(1));
    let n = subresources as usize;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); n];
    let mut rows = vec![0u32; n];
    let mut total = 0u64;
    // SAFETY: out arrays of `n` entries.
    unsafe {
        host.device.GetCopyableFootprints(
            &desc,
            0,
            subresources,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            None,
            Some(&mut total),
        )
    };
    // The last footprint's advertised extent can omit row-end padding.
    // The tiler reads a pitched slice, so the mapped buffer must include it.
    for (footprint, &rows) in footprints.iter().zip(&rows) {
        let format = footprint.Footprint;
        let pitched = u64::from(format.RowPitch)
            .checked_mul(u64::from(rows))?
            .checked_mul(u64::from(format.Depth))?;
        total = total.max(footprint.Offset.checked_add(pitched)?);
    }
    let buffer = ready_buffer(total).or_else(|| host.read_back_buffer(total))?;
    for (i, footprint) in footprints.iter().enumerate() {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: *footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: i as u32,
            },
        };
        // SAFETY: an open list; the texture is in the copy-source state.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
    let frame = crate::queue::frames_presented();
    let tick = TICKS.load(Ordering::Acquire);
    let water = !(desc.Width == 960 && desc.Height == 536);
    if water {
        pending_add(frame);
        *TICK_PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(tick)
            .or_default() += 1;
    }
    Some(Back {
        buffer,
        size: total,
        footprints,
        rows,
        mips,
        layout: target.layout,
        ticket: target.ticket,
        frame,
        tick,
        water,
    })
}

impl Back {
    fn key(&self) -> (usize, usize, usize) {
        (self.ticket.owner, self.ticket.at, self.ticket.end)
    }
}

/// Once the list has run, tile its texels back into the same title allocation.
pub(crate) fn land(backs: Vec<Back>) {
    if backs.is_empty() {
        return;
    }
    {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        for back in backs {
            let key = back.key();
            waiting.retain(|older| older.key() != key);
            waiting.push(back);
        }
        WAITS.store(true, Ordering::Release);
    }
    flush();
}

pub(crate) fn flush() {
    if !WAITS.load(Ordering::Acquire) {
        return;
    }
    let backs = {
        let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        WAITS.store(false, Ordering::Release);
        std::mem::take(&mut *waiting)
    };
    for back in backs {
        if back.water {
            let lag = crate::queue::frames_presented().saturating_sub(back.frame);
            LAG[(lag as usize).min(4)].fetch_add(1, Ordering::Relaxed);
        }
        put(&back);
        recycle(back.size, back.buffer.clone());
    }
}

fn put(back: &Back) {
    static COPIED: AtomicU64 = AtomicU64::new(0);
    static STALE: AtomicU64 = AtomicU64::new(0);
    let _busy = back.ticket.busy.lock().unwrap_or_else(|e| e.into_inner());
    static UNTILED: AtomicU64 = AtomicU64::new(0);
    if !back.ticket.valid.load(Ordering::Acquire) {
        let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped.is_power_of_two() {
            tracing::info!(
                skipped,
                "skipping texture readbacks whose title allocation changed"
            );
        }
        return;
    }
    let (at, end) = back.range();
    let size = end - at;
    let key = back.key();
    let kept = {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter()
            .position(|(k, bytes)| *k == key && bytes.len() == size)
            .map(|i| kept.swap_remove(i).1)
    };
    let mut tiled = match kept {
        Some(tiled) => tiled,
        None => {
            let mut tiled = vec![0u8; size];
            if !crate::host::read_into(at as *const u8, &mut tiled) {
                return;
            }
            tiled
        }
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: our read-back buffer, written by the list that has run.
    unsafe {
        if back.buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
    }
    for (i, (footprint, &rows)) in back.footprints.iter().zip(&back.rows).enumerate() {
        let (mip, slice) = (i as u32 % back.mips, i as u32 / back.mips);
        let f = footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let len = pitch * rows as usize * f.Depth as usize;
        // SAFETY: the subresource's part of the mapped buffer.
        let linear = unsafe {
            std::slice::from_raw_parts(data.cast::<u8>().add(footprint.Offset as usize), len)
        };
        if let Err(e) =
            back.layout
                .tile(&mut tiled, mip, slice, linear, pitch, pitch * rows as usize)
        {
            // Counted, not said once: a texture that never lands is one the
            // title's CPU keeps reading stale, every list that writes it.
            let failed = UNTILED.fetch_add(1, Ordering::Relaxed) + 1;
            if failed.is_power_of_two() {
                let d = &back.layout.desc;
                tracing::warn!(
                    ?e,
                    failed,
                    mip,
                    slice,
                    swizzle = d.swizzle.0,
                    width = d.width,
                    height = d.height,
                    element_bytes = d.element_bytes,
                    "a texture copied back could not be tiled; title memory keeps what it had"
                );
            }
            // SAFETY: mapped above.
            unsafe { back.buffer.Unmap(0, None) };
            return;
        }
    }
    // SAFETY: mapped above.
    unsafe { back.buffer.Unmap(0, None) };
    crate::host::copy_mapped(at as *mut u8, tiled.as_ptr(), size, true);
    if back.ticket.valid.load(Ordering::Acquire) {
        KEPT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((key, tiled));
    }
    let copied = COPIED.fetch_add(1, Ordering::Relaxed) + 1;
    if copied == 1 || copied.is_multiple_of(128) {
        tracing::info!(
            copied,
            bytes = size,
            swizzle = back.layout.desc.swizzle.0,
            not_tiled = UNTILED.load(Ordering::Relaxed),
            "texture readback landed"
        );
        let lag: Vec<u64> = LAG.iter().map(|l| l.load(Ordering::Relaxed)).collect();
        tracing::info!(
            ?lag,
            held = HELD[0].load(Ordering::Relaxed),
            held_ms = HELD[1].load(Ordering::Relaxed),
            gave_up = HELD[2].load(Ordering::Relaxed),
            "water read-backs landed so far by title frames presented since they were recorded \
             (0, 1, 2, 3, 4+); title presents held for them (VICTORY_WATER_SYNC)"
        );
        if TICKS.load(Ordering::Relaxed) != 0 {
            let late: Vec<u64> = TICK_LATE.iter().map(|l| l.load(Ordering::Relaxed)).collect();
            tracing::info!(
                ?late,
                held = TICK_HELD[0].load(Ordering::Relaxed),
                held_ms = TICK_HELD[1].load(Ordering::Relaxed),
                gave_up = TICK_HELD[2].load(Ordering::Relaxed),
                "water read-backs at the in-game tick: ticks begun, and of them with read-backs of \
                 1, 2, 3+ ticks before not landed; ticks held (VICTORY_WATER_SYNC_TICK)"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_photo_target_is_copied_back() {
        assert!(kinds().contains(&(960, 536, 28)));
    }

    #[test]
    fn only_readbacks_for_changed_allocations_are_invalidated() {
        let first = track(91, 0x1000, 0x2000);
        let next = track(92, 0x2000, 0x3000);
        let far = track(93, 0x4000, 0x5000);

        remapped(0x0f00, 0x200);
        assert!(!first.valid.load(Ordering::Acquire));
        assert!(next.valid.load(Ordering::Acquire));
        replaced(0x2000);
        assert!(!next.valid.load(Ordering::Acquire));
        assert!(far.valid.load(Ordering::Acquire));

        released(93);
        assert!(!far.valid.load(Ordering::Acquire));
        assert!(track(94, 0x2000, 0x3000).valid.load(Ordering::Acquire));
    }
}
