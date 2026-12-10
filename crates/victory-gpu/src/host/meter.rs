//! Diagnostics: where the card's time goes, live (`VICTORY_GPU_METER=1`,
//! diagnostics builds). Every draw and dispatch the draw state records
//! (`draw.rs` `drew`: the title's, and both halves of an emulated mesh
//! execution) gets a GPU timestamp right behind it, by its kind and host
//! pipeline. A command's time runs from the stamp before it, so it takes in
//! what the layer records in front of it (its binding, clamps, barriers,
//! copies). When the list is reset (all its submissions have run)
//! the stamps are read and summed by kind and by pipeline; every
//! `VICTORY_GPU_METER_S` seconds (10) one report line per kind and the top
//! `VICTORY_GPU_METER_TOP` pipelines (25) are logged, in ms per presented
//! frame. Stamps make the card finish each command before the next starts
//! less often than not, so the sum can be a little above the frame's own
//! card time; the shares are what this is for.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// Stamps a list holds; commands past it are not timed (counted as lost).
const CAP: u32 = 32768;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GPU_METER"))
}

/// One list's stamps: its query heap and read-back buffer, and what each
/// stamp opens.
pub(crate) struct ListMeter {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    data: *const u64,
    labels: Vec<(&'static str, usize)>,
    /// Stamps resolved at the close (labels + 1), 0 when not closed yet.
    resolved: u32,
}

// SAFETY: free-threaded D3D12 objects; the mapping is read behind the list's lock.
unsafe impl Send for ListMeter {}

impl ListMeter {
    fn new() -> Option<ListMeter> {
        let host = super::host()?;
        // SAFETY: plain object creation.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            host.device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: CAP,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .ok()?;
            let back = host.read_back_buffer(8 * u64::from(CAP))?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).ok()?;
            Some(ListMeter {
                heap: heap?,
                back,
                data: data.cast(),
                labels: Vec::new(),
                resolved: 0,
            })
        }
    }
}

/// Host pipelines' names by their address, made once ([`HostList::meter_mark`]).
static NAMES: OnceLock<Mutex<HashMap<usize, String>>> = OnceLock::new();

fn names() -> &'static Mutex<HashMap<usize, String>> {
    NAMES.get_or_init(Mutex::default)
}

/// Sums since the last report: by kind and by pipeline (ticks, commands).
#[derive(Default)]
struct Sums {
    kinds: HashMap<String, (u64, u64)>,
    pipelines: HashMap<usize, (u64, u64, &'static str)>,
    lists: u64,
    lost: u64,
    /// Ticks from a list's first stamp to its end, summed.
    spans: u64,
}

static SUMS: OnceLock<Mutex<Sums>> = OnceLock::new();
static SINCE: AtomicU64 = AtomicU64::new(0);
static FRAMES_AT: AtomicU64 = AtomicU64::new(0);

fn sums() -> &'static Mutex<Sums> {
    SUMS.get_or_init(Mutex::default)
}

impl super::HostList {
    /// A stamp behind a command of `kind` that ran `pipeline` (its address
    /// names it; `name` is asked the first time only).
    pub(crate) fn meter_mark(&self, kind: &'static str, pipeline: usize, name: impl FnOnce() -> String) {
        let mut m = self.meter.lock().unwrap_or_else(|e| e.into_inner());
        if m.is_none() {
            *m = ListMeter::new();
        }
        let Some(m) = m.as_mut() else { return };
        if m.resolved != 0 {
            return;
        }
        let at = m.labels.len() as u32;
        if at + 1 >= CAP {
            sums().lock().unwrap_or_else(|e| e.into_inner()).lost += 1;
            return;
        }
        // SAFETY: an open list and our query heap.
        unsafe { self.list.EndQuery(&m.heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
        let mut n = names().lock().unwrap_or_else(|e| e.into_inner());
        n.entry(pipeline).or_insert_with(name);
        drop(n);
        m.labels.push((kind, pipeline));
    }

    /// At the close: the stamps into the read-back buffer.
    pub(crate) fn meter_close(&self) {
        let mut m = self.meter.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = m.as_mut() else { return };
        if m.labels.is_empty() || m.resolved != 0 {
            return;
        }
        let n = m.labels.len() as u32;
        // SAFETY: an open list, our heap and buffer, inside both.
        unsafe {
            self.list
                .ResolveQueryData(&m.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, n, &m.back, 0);
        }
        m.resolved = n;
    }

    /// At the reset (every submission of the list has run): sum the stamps.
    /// Stamp i ends command i; the first command of a list has no stamp in
    /// front of it and is not counted.
    pub(crate) fn meter_reset(&self) {
        let mut guard = self.meter.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = guard.as_mut() else { return };
        let n = std::mem::replace(&mut m.resolved, 0) as usize;
        let labels = std::mem::take(&mut m.labels);
        if n < 2 {
            return;
        }
        // SAFETY: `n` words written by the card, which is done with the list.
        let stamps = unsafe { std::slice::from_raw_parts(m.data, n) }.to_vec();
        drop(guard);
        let mut s = sums().lock().unwrap_or_else(|e| e.into_inner());
        s.lists += 1;
        if stamps[n - 1] > stamps[0] {
            s.spans += stamps[n - 1] - stamps[0];
        }
        for i in 1..n {
            let (kind, pipeline) = labels[i];
            let (a, b) = (stamps[i - 1], stamps[i]);
            let t = if b >= a && a != 0 { b - a } else { 0 };
            let k = s.kinds.entry(kind.to_string()).or_default();
            k.0 += t;
            k.1 += 1;
            let p = s.pipelines.entry(pipeline).or_insert((0, 0, kind));
            p.0 += t;
            p.1 += 1;
        }
        drop(s);
        report();
    }
}

fn report() {
    let every = std::env::var("VICTORY_GPU_METER_S")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(10)
        .max(1);
    let now = crate::host::coarse_ms();
    let since = SINCE.load(Ordering::Relaxed);
    if since == 0 {
        SINCE.store(now, Ordering::Relaxed);
        FRAMES_AT.store(crate::queue::frames_presented(), Ordering::Relaxed);
        return;
    }
    if now < since + every * 1000 || SINCE.compare_exchange(since, now, Ordering::AcqRel, Ordering::Relaxed).is_err() {
        return;
    }
    let frames_now = crate::queue::frames_presented();
    let frames = frames_now.saturating_sub(FRAMES_AT.swap(frames_now, Ordering::Relaxed)).max(1) as f64;
    let Some(host) = super::host() else { return };
    // SAFETY: a plain query.
    let freq = unsafe { host.queue.GetTimestampFrequency() }.unwrap_or(1).max(1) as f64;
    let ms = |t: u64| t as f64 * 1e3 / freq / frames;
    let s = std::mem::take(&mut *sums().lock().unwrap_or_else(|e| e.into_inner()));
    let total: u64 = s.kinds.values().map(|k| k.0).sum();
    let mut kinds: Vec<_> = s.kinds.into_iter().collect();
    kinds.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    let line: Vec<String> = kinds
        .iter()
        .map(|(k, (t, n))| format!("{k} {:.1}ms/{:.0}", ms(*t), *n as f64 / frames))
        .collect();
    tracing::info!(
        frames,
        timed_ms = format!("{:.1}", ms(total)),
        lists_span_ms = format!("{:.1}", ms(s.spans)),
        lists = s.lists,
        lost = s.lost,
        "gpu meter per frame (ms/commands): {}",
        line.join(", ")
    );
    let top = std::env::var("VICTORY_GPU_METER_TOP")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(25);
    let mut pipes: Vec<_> = s.pipelines.into_iter().collect();
    pipes.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    let names = names().lock().unwrap_or_else(|e| e.into_inner());
    for (id, (t, n, kind)) in pipes.into_iter().take(top) {
        let name = names.get(&id).map_or("?", String::as_str);
        tracing::info!(
            "gpu meter top: {:.2} ms/frame {:.0} cmds/frame {kind} {name}",
            ms(t),
            n as f64 / frames
        );
    }
}
