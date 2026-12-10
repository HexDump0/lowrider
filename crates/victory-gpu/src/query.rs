//! Query heaps, and (with `VICTORY_OCCLUSION_QUERIES`) the title's
//! occlusion queries on the host GPU.
//!
//! A title heap keeps one answer per query ([`Answers`]). The title's
//! occlusion queries run as host queries in segments: at every title
//! Begin or End the host query open on the host list is ended, and if
//! title queries are still open a new one is begun, so at most one host
//! occlusion query is active at a time although the title nests them
//! (D3D12 forbids two active queries of one type on a list). Each
//! segment's count is added to every title query that was open for it
//! when the list has run; the title's `ResolveQueryData` stores the
//! answers into its buffer when the resolving list has run
//! (`crate::list` `resolve_queries`).
//!
//! Ported from larp (origin/main) `crates/larp-gpu/src/query.rs`
//! (GPL-3.0-or-later, as here), adapted to our `HostList`/`Rec` and to
//! the pure [`Book`] bookkeeping below, which the host-list-free unit
//! tests exercise. With the switch off nothing here runs on a host
//! list: `BeginQuery`/`EndQuery` only count (by type, always), and
//! resolves write the old plausible values exactly as before.
//! Timestamps and pipeline statistics are unchanged either way.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUERY_HEAP, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const HEAP_IIDS: [Iid; 4] = [
    guid(
        0x0d9658ae,
        0xed45,
        0x469e,
        [0xa6, 0x1d, 0x97, 0x0e, 0xc5, 0x83, 0xca, 0xb4],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// D3D12 query types.
pub(crate) const OCCLUSION: u32 = 0;
pub(crate) const BINARY_OCCLUSION: u32 = 1;
pub(crate) const TIMESTAMP: u32 = 2;
pub(crate) const PIPELINE_STATISTICS: u32 = 3;
/// D3D12's occlusion heap type.
const HEAP_OCCLUSION: u32 = 0;

/// The answer of an occlusion query the host did not count: a million
/// samples, visible to every test.
pub(crate) const OLD: u64 = 1 << 20;

/// Whether the title's occlusion queries run on the host GPU
/// (`VICTORY_OCCLUSION_QUERIES=1`; off by default). Ported from larp
/// (origin/main) `crates/larp-gpu/src/query.rs`. Off: as before, no
/// query runs on the host, occlusion resolves say a million samples
/// passed and binary occlusion visible, so nothing is culled by a
/// query (the `BeginQuery` counts by type are still taken, always).
pub(crate) fn occlusion_queries() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_OCCLUSION_QUERIES");
        tracing::info!(on, "the title's occlusion queries on the host GPU (VICTORY_OCCLUSION_QUERIES)");
        on
    })
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Desc {
    kind: u32,
    count: u32,
    nodes: u32,
}

/// A heap's answers, one per query: the answer, then (diagnostics) a word
/// that is not 0 from the recording of the query's End until the list that
/// ended it has run. Held by the heap and by every host list whose steps
/// name them, until it is reset.
pub(crate) struct Answers {
    words: Box<[[AtomicU64; 2]]>,
}

impl Answers {
    fn new(count: u32) -> Answers {
        Answers {
            words: (0..count)
                .map(|_| [AtomicU64::new(OLD), AtomicU64::new(0)])
                .collect(),
        }
    }

    fn answer(&self, index: u32) -> usize {
        std::ptr::from_ref(&self.words[index as usize][0]) as usize
    }

    #[cfg(feature = "diagnostics")]
    fn pending(&self, index: u32) -> &AtomicU64 {
        &self.words[index as usize][1]
    }
}

#[repr(C)]
struct Heap {
    object: Object,
    desc: Desc,
    answers: Arc<Answers>,
}

/// Our query heap behind `this`, if it is one.
fn heap<'a>(this: This) -> Option<&'a Heap> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes an object of ours; its table says which.
    let ours = unsafe { &*this }.of_table(&FUNCTIONS);
    // SAFETY: a heap of ours.
    ours.then(|| unsafe { &*this.cast::<Heap>() })
}

/// The occlusion heap behind `this` and query `index` in it, if the layer
/// answers it (an occlusion heap, `index` in it).
fn occlusion<'a>(this: This, index: u32) -> Option<&'a Heap> {
    let heap = heap(this).filter(|h| h.desc.kind == HEAP_OCCLUSION)?;
    if index >= heap.desc.count {
        count(C_BEYOND, 1);
        return None;
    }
    Some(heap)
}

/// Device method.
pub(crate) extern "system" fn create(
    _: This,
    desc: *const Desc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "query heap");
    let heap = Box::new(Heap {
        object: Object::new(&FUNCTIONS),
        desc,
        answers: Arc::new(Answers::new(desc.count)),
    });
    object::hand_out(QUERY_HEAP, heap, iid, &HEAP_IIDS, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUERY_HEAP,
        iid,
        object::is(iid, &HEAP_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Heap>(this)
}

/// IUnknown 3, object 4, device child 1.
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<QUERY_HEAP, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    Table(f)
};

/// Which of `first..first + n` lie in a heap of `count` queries: the end
/// inside it, and how many fall beyond (before `first` counts too, when
/// the heap holds fewer).
fn resolved_range(first: u32, n: u32, count: u32) -> (u32, u32) {
    let end = first.saturating_add(n);
    let inside = end.min(count);
    (inside, end - inside.max(first))
}

/// The title's `ResolveQueryData(heap, OCCLUSION, first, n)` with the
/// queries answered: the heap's answers (to be held by the resolving list)
/// and the address of each answer of `first..first + n` that is in the heap
/// (the rest are not resolved, counted). `None`: not one the layer answers.
pub(crate) fn resolved(
    this: This,
    kind: u32,
    first: u32,
    n: u32,
) -> Option<(Arc<Answers>, Vec<usize>)> {
    count(C_RESOLVES + type_place(kind), 1);
    count(C_RESOLVED + type_place(kind), u64::from(n));
    if kind != OCCLUSION {
        return None;
    }
    let heap = heap(this).filter(|h| h.desc.kind == HEAP_OCCLUSION)?;
    let (inside, beyond) = resolved_range(first, n, heap.desc.count);
    count(C_RESOLVED_BEYOND, u64::from(beyond));
    let at = (first..inside).map(|i| heap.answers.answer(i)).collect();
    Some((heap.answers.clone(), at))
}

/// The answer at `at` (one of [`Answers`]), as the resolving list's landing
/// stores it into the title's buffer (`crate::queue::Written::Answer`);
/// counted by value (diagnostics).
pub(crate) fn landed(at: usize) -> u64 {
    // SAFETY: an answer of a heap the resolving list holds.
    let value = unsafe { &*(at as *const AtomicU64) }.load(Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    {
        // SAFETY: the answer's pending word follows it.
        let pending =
            unsafe { &*((at + 8) as *const AtomicU64) }.load(Ordering::Relaxed);
        if pending != 0 {
            count(C_LATE, 1);
        }
        let band = match value {
            0 => 0,
            1..=16 => 1,
            17..=1023 => 2,
            _ => 3,
        };
        count(C_BANDS + band, 1);
    }
    value
}

/// The most title queries open on one host list at once; a Begin beyond is
/// not counted (the old answer).
const OPEN_MOST: usize = 64;

/// A title query open on a host list.
pub(crate) struct Open {
    answers: Arc<Answers>,
    index: u32,
    /// The title's draws while it was open, and those that reached the
    /// host.
    draws: u64,
    recorded: u64,
    /// The host slots of its segments on this list whose steps are not
    /// recorded yet.
    slots: Vec<u32>,
    /// Begun on this list, its step from zero not recorded yet.
    fresh: bool,
    segments: u32,
    /// It was begun in an earlier part of its title list ([`hand_over`]).
    cut: bool,
    /// A segment could not be had for it (no host slot).
    lost: bool,
}

impl Open {
    /// Its pending landing steps: whether it starts from zero, and the
    /// segment slots collected since (taken).
    fn take_slots(&mut self) -> (bool, Vec<u32>) {
        (std::mem::take(&mut self.fresh), std::mem::take(&mut self.slots))
    }
}

/// What a Begin of [`Book::begin`] did.
enum Begun {
    /// Pushed as open (the count of queries open before it, for nesting).
    Fresh(usize),
    /// Begun again while open: the old open entry was dropped.
    Twice,
    /// The open set is full: not counted.
    Full,
}

/// One host list's query bookkeeping, without the host list: the title
/// queries open on it, the host slot of the segment open now, and the
/// slots taken since the reset. [`crate::host::HostList`]'s queries wrap
/// this with the host heaps and the recording of Begin/End/Resolve; the
/// nesting, segment and hand-over rules live here so they can be tested
/// with no GPU.
#[derive(Default)]
struct Book {
    /// Slots taken since the reset, from the first chunk's first on.
    used: u32,
    /// The title queries open on the list.
    open: Vec<Open>,
    /// The host slot of the segment open now.
    segment: Option<u32>,
}

impl Book {
    fn position(&self, answers: &Arc<Answers>, index: u32) -> Option<usize> {
        self.open
            .iter()
            .position(|o| Arc::ptr_eq(&o.answers, answers) && o.index == index)
    }

    /// Begins a query: begun again while open drops what it counted so
    /// far and opens it afresh; a full open set is not counted.
    fn begin(&mut self, answers: Arc<Answers>, index: u32) -> Begun {
        let twice = self.position(&answers, index).map(|at| {
            self.open.remove(at);
            count(C_TWICE, 1);
            ()
        });
        if twice.is_none() && self.open.len() >= OPEN_MOST {
            return Begun::Full;
        }
        let before = self.open.len();
        self.open.push(Open {
            answers,
            index,
            draws: 0,
            recorded: 0,
            slots: Vec::new(),
            fresh: true,
            segments: 0,
            cut: false,
            lost: false,
        });
        if twice.is_some() {
            Begun::Twice
        } else {
            Begun::Fresh(before)
        }
    }

    /// Ends the open segment, if any: its slot goes to every open query.
    /// The slot, for the host EndQuery of it.
    fn end_segment(&mut self) -> Option<u32> {
        let slot = self.segment.take()?;
        for q in &mut self.open {
            q.segments += 1;
            q.slots.push(slot);
        }
        Some(slot)
    }

    /// Begins a segment for the open queries, if there are any: the slot
    /// it takes. The caller checks the slot's chunk can be had before
    /// this (or marks the open queries lost and takes none).
    fn begin_segment(&mut self) -> Option<u32> {
        if self.open.is_empty() {
            return None;
        }
        let slot = self.used;
        self.used += 1;
        self.segment = Some(slot);
        Some(slot)
    }

    /// The queries open here go on in the next part: taken, marked cut.
    /// Their segment must have been ended first (and flushed by the
    /// caller).
    fn hand_over(&mut self) -> Vec<Open> {
        let mut open = std::mem::take(&mut self.open);
        for o in &mut open {
            o.cut = true;
        }
        open
    }

    /// The queries `open` of the part before go on in this book.
    fn take_over(&mut self, open: Vec<Open>) {
        self.open = open;
    }
}

/// Host queries a chunk of a list's slots holds. (Defined with the book:
/// the slots above are these chunks' indices.)
#[cfg(windows)]
const CHUNK: u32 = 512;

/// A host list's occlusion queries (`crate::host::HostList::queries`).
#[cfg(windows)]
#[derive(Default)]
pub(crate) struct OnList {
    state: std::sync::Mutex<Queries>,
    /// A title query is open on the list: its draws are told
    /// ([`drawn`]).
    open: AtomicBool,
    /// True once any occlusion query segment/open query was recorded on the
    /// list since its last reset (even after EndQuery / close cleared
    /// `open`).
    touched: AtomicBool,
}

#[cfg(windows)]
impl OnList {
    pub(crate) fn open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    pub(crate) fn has_work(&self) -> bool {
        self.open() || self.touched.load(Ordering::Relaxed)
    }

    /// The list's steps name `answers` (a resolve's): held until its reset.
    pub(crate) fn hold(&self, answers: Arc<Answers>) {
        self.state().hold(&answers);
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Queries> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A host list's queries with their host heaps: the [`Book`], the chunks
/// its slots live in, and the answers its steps name.
#[cfg(windows)]
#[derive(Default)]
struct Queries {
    /// Host query heaps and their mapped read-back buffers, kept over
    /// resets.
    chunks: Vec<Chunk>,
    book: Book,
    /// Answers the list's steps name, each once.
    held: Vec<Arc<Answers>>,
}

#[cfg(windows)]
struct Chunk {
    heap: windows::Win32::Graphics::Direct3D12::ID3D12QueryHeap,
    back: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    data: *const u64,
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping
// read once the list has run.
#[cfg(windows)]
unsafe impl Send for Chunk {}

#[cfg(windows)]
impl Queries {
    fn hold(&mut self, answers: &Arc<Answers>) {
        if !self.held.iter().any(|a| Arc::ptr_eq(a, answers)) {
            self.held.push(answers.clone());
        }
    }

    /// The steps that give query `o` its count on this list, done when the
    /// list has run: from zero if it was begun here, then each segment's
    /// count added. Recorded when it ends or goes on in the next part, not
    /// at each segment: a query the title never ends on the list (the
    /// per-item queries of a context whose +0xC is not 1) gets only the old
    /// answer at the close.
    fn flush(&self, list: &crate::host::HostList, o: &mut Open) {
        let at = o.answers.answer(o.index) as *mut u8;
        let (fresh, slots) = o.take_slots();
        if fresh {
            list.defer_write(at, crate::queue::Written::Own(0), 8);
        }
        for slot in slots {
            let chunk = &self.chunks[(slot / CHUNK) as usize];
            // SAFETY: inside the chunk's mapping.
            let from = unsafe { chunk.data.add((slot % CHUNK) as usize) } as usize;
            list.defer_write(at, crate::queue::Written::Add(from), 8);
        }
    }

    /// Ends the open segment, if any: its count goes to every open query.
    fn end_segment(&mut self, list: &crate::host::HostList) {
        let Some(slot) = self.book.end_segment() else {
            return;
        };
        let chunk = &self.chunks[(slot / CHUNK) as usize];
        // SAFETY: an open list; our heap, the slot begun on it.
        unsafe {
            list.list.EndQuery(
                &chunk.heap,
                windows::Win32::Graphics::Direct3D12::D3D12_QUERY_TYPE_OCCLUSION,
                slot % CHUNK,
            )
        };
    }

    /// Begins a segment for the open queries, if there are any, taking its
    /// slot once the slot's chunk can be had; without one the open queries
    /// are lost (the old answer).
    fn begin_segment(&mut self, list: &crate::host::HostList) {
        if self.book.open.is_empty() {
            return;
        }
        let slot = self.book.used;
        if (slot / CHUNK) as usize >= self.chunks.len() {
            match chunk() {
                Some(c) => self.chunks.push(c),
                None => {
                    for q in &mut self.book.open {
                        q.lost = true;
                    }
                    return;
                }
            }
        }
        let slot = self.book.begin_segment().expect("open queries");
        #[cfg(feature = "diagnostics")]
        {
            count(C_SEGMENTS, 1);
            SLOTS_MOST.fetch_max(u64::from(self.book.used), Ordering::Relaxed);
        }
        let chunk = &self.chunks[(slot / CHUNK) as usize];
        // SAFETY: an open list and our heap; no other host occlusion query
        // is active on it.
        unsafe {
            list.list.BeginQuery(
                &chunk.heap,
                windows::Win32::Graphics::Direct3D12::D3D12_QUERY_TYPE_OCCLUSION,
                slot % CHUNK,
            )
        };
    }
}

/// Query `q`, no longer open on `list`, is answered: the old answer if the
/// host could not count it.
#[cfg(windows)]
fn finish(list: &crate::host::HostList, q: &Open) {
    #[cfg(feature = "diagnostics")]
    {
        if q.segments > 1 {
            count(C_SPLIT, 1);
        }
        if q.cut {
            count(C_CUT, 1);
        }
        if q.recorded < q.draws {
            count(C_SOME_DROPPED, 1);
        }
    }
    let why = if q.lost {
        Some(C_NO_SLOT)
    } else if q.draws > 0 && q.recorded == 0 {
        Some(C_NONE_DRAWN)
    } else {
        None
    };
    if let Some(why) = why {
        count(why, 1);
        list.defer_write(
            q.answers.answer(q.index) as *mut u8,
            crate::queue::Written::Own(OLD),
            8,
        );
    }
}

/// A chunk of host slots: an occlusion heap and a mapped read-back buffer.
#[cfg(windows)]
fn chunk() -> Option<Chunk> {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    let device = &crate::host::host()?.device;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let mut data = std::ptr::null_mut();
    let readback = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(CHUNK) * 8,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain object creation; a read-back buffer stays mapped (it
    // is read only after the lists that resolve into it have run).
    let made = unsafe {
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION,
                    Count: CHUNK,
                    NodeMask: 0,
                },
                &mut heap,
            )
            .and_then(|()| {
                device.CreateCommittedResource(
                    &readback,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut back,
                )
            })
            .and_then(|()| {
                back.as_ref()
                    .ok_or_else(windows::core::Error::empty)?
                    .Map(0, None, Some(&mut data))
            })
    };
    if let Err(e) = made {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                error = %e,
                "occlusion queries: no host query heap, the title's queries answer a million samples"
            )
        });
        return None;
    }
    count(C_CHUNKS, 1);
    crate::host::name(back.as_ref()?, || "host occlusion query results".into());
    Some(Chunk {
        heap: heap?,
        back: back?,
        data: data.cast(),
    })
}

/// The title's `BeginQuery(heap, kind, index)` on host list `list`. Its
/// call by type is counted by the caller ([`note_begin`], always).
#[cfg(windows)]
pub(crate) fn begin(list: &crate::host::HostList, heap: This, kind: u32, index: u32) {
    if kind != OCCLUSION {
        return;
    }
    let Some(heap) = occlusion(heap, index) else {
        return;
    };
    let mut q = list.queries().state();
    list.queries().touched.store(true, Ordering::Relaxed);
    q.hold(&heap.answers);
    q.end_segment(list);
    match q.book.begin(heap.answers.clone(), index) {
        Begun::Twice => {}
        Begun::Full => {
            count(C_FULL, 1);
            list.defer_write(
                heap.answers.answer(index) as *mut u8,
                crate::queue::Written::Own(OLD),
                8,
            );
            q.begin_segment(list);
            return;
        }
        Begun::Fresh(_before) => {
            #[cfg(feature = "diagnostics")]
            if _before > 0 {
                count(C_NESTED, 1);
                DEEPEST.fetch_max(_before as u64 + 1, Ordering::Relaxed);
            }
        }
    }
    q.begin_segment(list);
    list.queries().open.store(true, Ordering::Relaxed);
}

/// The title's `EndQuery(heap, kind, index)` on host list `list`.
#[cfg(windows)]
pub(crate) fn end(list: &crate::host::HostList, heap: This, kind: u32, index: u32) {
    count(C_ENDS + type_place(kind), 1);
    if kind != OCCLUSION {
        return;
    }
    let Some(heap) = occlusion(heap, index) else {
        return;
    };
    let mut q = list.queries().state();
    list.queries().touched.store(true, Ordering::Relaxed);
    q.hold(&heap.answers);
    match q.book.position(&heap.answers, index) {
        None => {
            // Begun on another list, or not at all: not counted here.
            count(C_UNBEGUN, 1);
            list.defer_write(
                heap.answers.answer(index) as *mut u8,
                crate::queue::Written::Own(OLD),
                8,
            );
        }
        Some(_) => {
            q.end_segment(list);
            let at = q.book.position(&heap.answers, index).expect("open");
            let mut o = q.book.open.remove(at);
            q.flush(list, &mut o);
            finish(list, &o);
            q.begin_segment(list);
        }
    }
    list.queries()
        .open
        .store(!q.book.open.is_empty(), Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    {
        heap.answers.pending(index).store(1, Ordering::Relaxed);
        let at = std::ptr::from_ref(heap.answers.pending(index)) as *mut u8;
        list.defer_write(at, crate::queue::Written::Own(0), 8);
    }
}

/// A title draw on `list` (`ran`: recorded on the host), with title
/// queries open there: they note it. `what` describes the host pipeline
/// and targets it drew with (diagnostics).
#[cfg(windows)]
pub(crate) fn drawn(list: &crate::host::HostList, ran: bool, what: impl FnOnce() -> String) {
    if !list.queries().open() {
        return;
    }
    let mut q = list.queries().state();
    if q.book.open.is_empty() {
        return;
    }
    for o in &mut q.book.open {
        o.draws += 1;
        o.recorded += u64::from(ran);
    }
    drop(q);
    #[cfg(feature = "diagnostics")]
    {
        count(C_DRAWS, 1);
        if !ran {
            count(C_DRAWS_DROPPED, 1);
        }
        *INSIDE.lock().unwrap_or_else(|e| e.into_inner())
            .entry(what())
            .or_default() += 1;
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = what;
}

/// Records `work`, a draw of the layer's own, into `list` outside the
/// title's queries: the open segment ends before it and another begins
/// after, so no query counts its samples.
#[cfg(windows)]
pub(crate) fn outside(list: &crate::host::HostList, work: impl FnOnce()) {
    if !list.queries().open() {
        return work();
    }
    list.queries().state().end_segment(list);
    work();
    list.queries().state().begin_segment(list);
}

/// `list` is closed where its title list waits for a memory value
/// (`crate::list` `cut`): the open segment ends there, and the open
/// queries go on in the next part ([`take_over`]).
#[cfg(windows)]
pub(crate) fn hand_over(list: &crate::host::HostList) -> Vec<Open> {
    let mut q = list.queries().state();
    q.end_segment(list);
    list.queries().open.store(false, Ordering::Relaxed);
    let mut open = q.book.hand_over();
    for o in &mut open {
        q.flush(list, o);
    }
    open
}

/// The queries `open` of the part before `list` go on in it.
#[cfg(windows)]
pub(crate) fn take_over(list: &crate::host::HostList, open: Vec<Open>) {
    if open.is_empty() {
        return;
    }
    let mut q = list.queries().state();
    for o in &open {
        q.hold(&o.answers);
    }
    q.book.take_over(open);
    q.begin_segment(list);
    list.queries().touched.store(true, Ordering::Relaxed);
    list.queries().open.store(true, Ordering::Relaxed);
}

/// Consume open query records while retaining the per-list vector allocation.
#[cfg(windows)]
fn drain_open<T>(open: &mut Vec<T>, mut finish: impl FnMut(T)) {
    for item in open.drain(..) {
        finish(item);
    }
}

/// Before `list` closes: its open segment ends, queries still open get the
/// old answer, and the counts are resolved into the chunks' buffers.
#[cfg(windows)]
pub(crate) fn close(list: &crate::host::HostList) {
    use windows::Win32::Graphics::Direct3D12::D3D12_QUERY_TYPE_OCCLUSION;
    let mut q = list.queries().state();
    if q.book.used == 0 && q.book.open.is_empty() {
        return;
    }
    q.end_segment(list);
    list.queries().open.store(false, Ordering::Relaxed);
    drain_open(&mut q.book.open, |o| {
        count(C_OPEN_AT_CLOSE, 1);
        list.defer_write(
            o.answers.answer(o.index) as *mut u8,
            crate::queue::Written::Own(OLD),
            8,
        );
    });
    let used = q.book.used;
    for (i, chunk) in q.chunks.iter().enumerate() {
        let from = i as u32 * CHUNK;
        if from >= used {
            break;
        }
        // SAFETY: an open list; our heap and read-back buffer, the slots
        // begun and ended on this list.
        unsafe {
            list.list.ResolveQueryData(
                &chunk.heap,
                D3D12_QUERY_TYPE_OCCLUSION,
                0,
                (used - from).min(CHUNK),
                &chunk.back,
                0,
            )
        };
    }
}

/// `list` is reset: its slots are free, the answers it held let go.
#[cfg(windows)]
pub(crate) fn reset(list: &crate::host::HostList) {
    if !occlusion_queries() {
        return;
    }
    let mut q = list.queries().state();
    q.book = Book::default();
    q.held.clear();
    list.queries().touched.store(false, Ordering::Relaxed);
    list.queries().open.store(false, Ordering::Relaxed);
}

// The counters (diagnostics builds).
const C_BEGINS: usize = 0;
const C_ENDS: usize = 5;
const C_RESOLVES: usize = 10;
const C_RESOLVED: usize = 15;
const C_BEYOND: usize = 20;
const C_RESOLVED_BEYOND: usize = 21;
#[cfg(feature = "diagnostics")]
const C_NESTED: usize = 22;
#[cfg(feature = "diagnostics")]
const C_SEGMENTS: usize = 23;
#[cfg(feature = "diagnostics")]
const C_SPLIT: usize = 24;
#[cfg(feature = "diagnostics")]
const C_CUT: usize = 25;
const C_OPEN_AT_CLOSE: usize = 26;
const C_UNBEGUN: usize = 27;
const C_NONE_DRAWN: usize = 28;
const C_NO_SLOT: usize = 29;
const C_FULL: usize = 30;
const C_TWICE: usize = 31;
#[cfg(feature = "diagnostics")]
const C_SOME_DROPPED: usize = 32;
#[cfg(feature = "diagnostics")]
const C_BANDS: usize = 33;
#[cfg(feature = "diagnostics")]
const C_LATE: usize = 37;
#[cfg(feature = "diagnostics")]
const C_DRAWS: usize = 38;
#[cfg(feature = "diagnostics")]
const C_DRAWS_DROPPED: usize = 39;
const C_CHUNKS: usize = 40;
#[cfg(feature = "diagnostics")]
const COUNTERS: usize = 41;

#[cfg(feature = "diagnostics")]
static C: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];

/// The most slots one host list took, the deepest nesting (since the last
/// report).
#[cfg(all(windows, feature = "diagnostics"))]
static SLOTS_MOST: AtomicU64 = AtomicU64::new(0);
#[cfg(all(windows, feature = "diagnostics"))]
static DEEPEST: AtomicU64 = AtomicU64::new(0);

/// The host pipelines and targets of draws inside queries, by description
/// (since the last report).
#[cfg(all(windows, feature = "diagnostics"))]
static INSIDE: std::sync::Mutex<std::collections::BTreeMap<String, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn count(at: usize, n: u64) {
    #[cfg(feature = "diagnostics")]
    C[at].fetch_add(n, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = (at, n);
}

/// A query type's place among the counters of each kind: the four types,
/// then the rest.
fn type_place(kind: u32) -> usize {
    match kind {
        OCCLUSION | BINARY_OCCLUSION | TIMESTAMP | PIPELINE_STATISTICS => kind as usize,
        _ => 4,
    }
}

/// `BeginQuery` calls by type, in every build: the title's query use,
/// counted where its lists are called ([`note_begin`]) and shown by
/// [`begins_line`]. The first four places are the D3D12 types, the fifth
/// the rest.
static BEGIN_BY_TYPE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Notes one `BeginQuery` of `kind` (always; diagnostics counts it too).
pub(crate) fn note_begin(kind: u32) {
    BEGIN_BY_TYPE[type_place(kind)].fetch_add(1, Ordering::Relaxed);
    count(C_BEGINS + type_place(kind), 1);
}

/// The `BeginQuery` line: per frame over the frames since the last one,
/// at most one line in ten seconds (called each second with the frame
/// line). In diagnostics builds the host-query report comes with it.
pub(crate) fn begins_line(frames: f64) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    static TAKEN: AtomicU64 = AtomicU64::new(0);
    TAKEN.fetch_add(frames as u64, Ordering::Relaxed);
    let now = std::time::Instant::now();
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        match &*last {
            Some(t) if now.duration_since(*t) < std::time::Duration::from_secs(10) => return,
            _ => *last = Some(now),
        }
    }
    let frames = TAKEN.swap(0, Ordering::Relaxed).max(1) as f64;
    let per = |i: usize| BEGIN_BY_TYPE[i].swap(0, Ordering::Relaxed) as f64 / frames;
    let [occlusion, binary, timestamp, statistics, other] =
        [per(0), per(1), per(2), per(3), per(4)];
    if occlusion + binary + timestamp + statistics + other > 0.0 {
        tracing::info!(
            "the title's BeginQuery calls per frame: occlusion {occlusion:.2}, binary occlusion {binary:.2}, \
             timestamps {timestamp:.2}, pipeline statistics {statistics:.2}, other {other:.2} \
             (host occlusion queries {})",
            if occlusion_queries() { "on" } else { "off" }
        );
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    report(frames);
}

/// The report's line (diagnostics).
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn report(frames: f64) {
    let c: Vec<u64> = C.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let per = |i: usize| c[i] as f64 / frames;
    let types = |from: usize| {
        format!(
            "occlusion {:.1}, binary {:.1}, timestamp {:.1}, statistics {:.1}, other {:.1}",
            per(from),
            per(from + 1),
            per(from + 2),
            per(from + 3),
            per(from + 4)
        )
    };
    let mut inside: Vec<(String, u64)> = std::mem::take(
        &mut *INSIDE.lock().unwrap_or_else(|e| e.into_inner()),
    )
    .into_iter()
    .collect();
    inside.sort_by(|a, b| b.1.cmp(&a.1));
    let shown: Vec<String> = inside
        .iter()
        .take(6)
        .map(|(what, n)| format!("{:.1} [{what}]", *n as f64 / frames))
        .collect();
    tracing::debug!(
        "  occlusion queries on the host, per frame: begins {}; ends {}; resolves {} of queries {}; outside the \
         heap's count: begun or ended {:.1}, resolved {:.1}; nesting: begins with another open {:.1}, deepest {}; \
         segments {:.1}; queries in more than one segment {:.1}, spanning a cut {:.1}; not counted (old answer): \
         open at a host list's close {:.1}, ended without a begin on the list {:.1}, no title draw reached the host \
         {:.1}, no host slot {:.1}, open set full {:.1}, begun again while open {:.1}; queries with some draws \
         dropped {:.1}; answers stored by value: 0 {:.1}, 1-16 {:.1}, 17-1023 {:.1}, 1024 or more {:.1}, with the \
         ending list not landed {:.1}; host slots at most {} a list, chunks made {:.1}; draws inside {:.1} (dropped \
         {:.1}), by host pipeline: {}",
        types(C_BEGINS),
        types(C_ENDS),
        types(C_RESOLVES),
        types(C_RESOLVED),
        per(C_BEYOND),
        per(C_RESOLVED_BEYOND),
        per(C_NESTED),
        DEEPEST.swap(0, Ordering::Relaxed),
        per(C_SEGMENTS),
        per(C_SPLIT),
        per(C_CUT),
        per(C_OPEN_AT_CLOSE),
        per(C_UNBEGUN),
        per(C_NONE_DRAWN),
        per(C_NO_SLOT),
        per(C_FULL),
        per(C_TWICE),
        per(C_SOME_DROPPED),
        per(C_BANDS),
        per(C_BANDS + 1),
        per(C_BANDS + 2),
        per(C_BANDS + 3),
        per(C_LATE),
        SLOTS_MOST.swap(0, Ordering::Relaxed),
        per(C_CHUNKS),
        per(C_DRAWS),
        per(C_DRAWS_DROPPED),
        if shown.is_empty() {
            "none".to_owned()
        } else {
            shown.join(", ")
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{E_NOINTERFACE, E_POINTER, S_FALSE, S_OK, slot};

    #[test]
    fn null_descriptions_are_rejected() {
        let mut heap = std::ptr::null();
        assert_eq!(
            create(std::ptr::null(), std::ptr::null(), &HEAP_IIDS[0], &mut heap),
            E_INVALIDARG
        );
        assert!(heap.is_null());
        // The description is checked first: a probe with no room for the
        // heap fails on it rather than answering S_FALSE.
        assert_eq!(
            create(
                std::ptr::null(),
                std::ptr::null(),
                &HEAP_IIDS[0],
                std::ptr::null_mut()
            ),
            E_INVALIDARG
        );
    }

    #[test]
    fn creation_without_an_out_pointer_only_probes() {
        let desc = Desc {
            kind: 1, // timestamps
            count: 64,
            nodes: 0,
        };
        // A known interface with no out pointer asks whether creation would
        // succeed; the heap is dropped instead of handed out.
        assert_eq!(
            create(std::ptr::null(), &desc, &HEAP_IIDS[0], std::ptr::null_mut()),
            S_FALSE
        );
        // A null interface id is tolerated: no interface, no heap.
        let mut heap = std::ptr::null();
        assert_eq!(
            create(std::ptr::null(), &desc, std::ptr::null(), &mut heap),
            E_NOINTERFACE
        );
        assert!(heap.is_null());
    }

    #[test]
    fn heaps_answer_their_interfaces_and_count_references() {
        let desc = Desc {
            kind: 0, // occlusion
            count: 8,
            nodes: 0,
        };
        let null = std::ptr::null();
        let mut heap = null;
        assert_eq!(create(null, &desc, &HEAP_IIDS[0], &mut heap), S_OK);
        assert!(!heap.is_null());
        let query = slot::<extern "system" fn(This, *const Iid, *mut This) -> HRESULT>(heap, 0x0);
        // Every interface the heap answers to hands out the same object.
        for iid in &HEAP_IIDS {
            let mut out = null;
            assert_eq!(query(heap, iid, &mut out), S_OK);
            assert_eq!(out as usize, heap as usize);
        }
        // An unknown interface writes null behind and reports it missing.
        let unknown = [0u8; 16];
        let mut out = heap;
        assert_eq!(query(heap, &unknown, &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        // A null interface id is tolerated rather than matched.
        let mut out = heap;
        assert_eq!(query(heap, std::ptr::null(), &mut out), E_NOINTERFACE);
        assert!(out.is_null());
        // No room for the answer is a pointer error.
        assert_eq!(query(heap, &unknown, std::ptr::null_mut()), E_POINTER);
        // References: one from creation, four from the queries, one added;
        // each release hands back what is left, the last frees the heap.
        assert_eq!(slot::<extern "system" fn(This) -> u32>(heap, 0x8)(heap), 6);
        let release = slot::<extern "system" fn(This) -> u32>(heap, 0x10);
        for left in [5, 4, 3, 2, 1, 0] {
            assert_eq!(release(heap), left);
        }
    }
}

#[cfg(test)]
mod book_tests {
    use super::*;

    fn answers(count: u32) -> Arc<Answers> {
        Arc::new(Answers::new(count))
    }

    /// Begins `index` of `a` on `book` as the host list does: the open
    /// segment ends first, then the query opens and a new segment begins.
    fn begin(book: &mut Book, a: &Arc<Answers>, index: u32) {
        book.end_segment();
        assert!(matches!(book.begin(a.clone(), index), Begun::Fresh(_)));
        book.begin_segment();
    }

    /// Ends `index` of `a` as the host list does, giving the open query.
    fn end(book: &mut Book, a: &Arc<Answers>, index: u32) -> Open {
        book.end_segment();
        let at = book.position(a, index).expect("open");
        book.open.remove(at)
    }

    #[test]
    fn nested_queries_share_each_segment() {
        let a = answers(4);
        let b = answers(4);
        let mut book = Book::default();
        // A opens (segment 0), B nests inside it (segment 1), B ends,
        // A goes on alone (segment 2) and ends.
        begin(&mut book, &a, 0);
        begin(&mut book, &b, 1);
        let done_b = end(&mut book, &b, 1);
        assert_eq!(done_b.slots, [1], "B was open only for segment 1");
        assert_eq!(done_b.segments, 1);
        book.begin_segment();
        let done_a = end(&mut book, &a, 0);
        assert_eq!(done_a.slots, [0, 1, 2], "A counts every segment it was open for");
        assert_eq!(done_a.segments, 3);
        assert!(done_a.fresh, "begun here: its landing starts from zero");
        assert!(book.open.is_empty());
        assert_eq!(book.used, 3);
    }

    #[test]
    fn begun_again_drops_what_it_counted_and_a_full_set_refuses() {
        let a = answers(4);
        let mut book = Book::default();
        begin(&mut book, &a, 0);
        // Begun again while open: the first open entry (and its segment
        // slot) is dropped, the new one starts fresh.
        book.end_segment();
        assert!(matches!(book.begin(a.clone(), 0), Begun::Twice));
        assert_eq!(book.open.len(), 1);
        assert!(book.open[0].fresh && book.open[0].slots.is_empty());
        // A full open set refuses new queries (the old answer).
        let many: Vec<Arc<Answers>> = (0..OPEN_MOST as u32).map(|_| answers(1)).collect();
        let mut full = Book::default();
        for (i, heap) in many.iter().enumerate() {
            assert!(matches!(
                full.begin(heap.clone(), 0),
                Begun::Fresh(n) if n == i as usize
            ));
        }
        assert!(matches!(full.begin(answers(1), 0), Begun::Full));
    }

    #[test]
    fn hand_over_carries_the_open_queries_to_the_next_part() {
        let a = answers(4);
        let mut book = Book::default();
        begin(&mut book, &a, 2);
        // Cut at a wait: the segment ends, the open query is flushed by
        // the caller (its slots taken here) and goes on in the next part.
        book.end_segment();
        let mut carried = book.hand_over();
        assert_eq!(carried.len(), 1);
        assert!(carried[0].cut);
        let (fresh, slots) = carried[0].take_slots();
        assert!(fresh && slots == [0]);
        let mut next = Book::default();
        next.take_over(carried);
        // The next part's slots are its own, from zero.
        assert_eq!(next.begin_segment(), Some(0));
        let done = end(&mut next, &a, 2);
        assert_eq!(done.slots, [0]);
        assert!(!done.fresh, "begun in the earlier part: no step from zero");
        assert!(done.cut);
    }

    #[test]
    fn resolve_ranges_clamp_to_the_heap() {
        assert_eq!(resolved_range(0, 4, 8), (4, 0));
        assert_eq!(resolved_range(6, 4, 8), (8, 2));
        assert_eq!(resolved_range(8, 4, 8), (8, 4));
        assert_eq!(resolved_range(10, 4, 8), (8, 4));
        // A count that wraps past the heap's end still clamps.
        assert_eq!(resolved_range(6, u32::MAX, 8), (8, u32::MAX - 8));
        assert_eq!(resolved_range(0, 0, 8), (0, 0));
    }

    #[test]
    fn answers_land_from_zero_and_segments() {
        let a = answers(4);
        // Uncounted: the old answer.
        assert_eq!(landed(a.answer(1)), OLD);
        // As a finished query lands: from zero, then each segment's count
        // (here the mapped words a chunk would hold).
        let counts = [30u64, 12, 0];
        crate::queue::Written::Own(0).write(a.answer(1) as *mut u8, 8);
        for n in &counts {
            crate::queue::Written::Add(std::ptr::from_ref(n) as usize)
                .write(a.answer(1) as *mut u8, 8);
        }
        assert_eq!(landed(a.answer(1)), 42);
        // Another query of the same heap is untouched.
        assert_eq!(landed(a.answer(2)), OLD);
    }

    #[cfg(windows)]
    #[test]
    fn draining_open_queries_keeps_the_vector_allocation() {
        let mut open = Vec::with_capacity(8);
        open.extend([1, 2, 3]);
        let allocation = open.as_ptr();
        let capacity = open.capacity();
        let mut closed = Vec::new();

        drain_open(&mut open, |query| closed.push(query));

        assert_eq!(closed, [1, 2, 3]);
        assert!(open.is_empty());
        assert_eq!(open.as_ptr(), allocation);
        assert_eq!(open.capacity(), capacity);
    }
}
