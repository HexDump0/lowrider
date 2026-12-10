//! Diagnostics: where the card's time goes, live (`VICTORY_GPU_METER=1`,
//! diagnostics builds). Every command a host list notes (`note_op`: draws,
//! indexed draws, dispatches, mesh dispatches, indirect executions, copies,
//! resolves) gets a GPU timestamp in front of it, and the list one at its end.
//! A command's time runs to the next stamp, so it takes in what the layer
//! records behind it (the emulated mesh halves, clamps, barriers, the next
//! command's binding). When the list is reset (all its submissions have run)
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
    labels: Vec<(String, String)>,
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

/// The kind of a noted command and its pipeline, from the note's text
/// (`draw.rs` `op_text`: the kind's words, then the pipeline's name).
fn label(text: &str) -> (String, String) {
    let words: Vec<&str> = text.split_whitespace().collect();
    let first = words.first().copied().unwrap_or("?");
    match first {
        // "indirect kind K max M at A <pipeline>"
        "indirect" => {
            let kind = match words.get(2).copied() {
                Some("0") => "indirect-draw",
                Some("1") => "indirect-indexed",
                Some("2") => "indirect-dispatch",
                Some("10") => "indirect-mesh",
                Some(_) => "indirect-other",
                None => "indirect",
            };
            (kind.into(), words.get(7).copied().unwrap_or("-").into())
        }
        "dispatch" | "mesh" | "draw" | "indexed" => {
            (first.into(), words.get(2).copied().unwrap_or("-").into())
        }
        "copy" | "resolve" | "alias" | "AMBIENT" => (first.to_lowercase(), "-".into()),
        other => (other.chars().take(24).collect(), "-".into()),
    }
}

/// Sums since the last report: by kind and by pipeline (ticks, commands).
#[derive(Default)]
struct Sums {
    kinds: HashMap<String, (u64, u64)>,
    pipelines: HashMap<String, (u64, u64, String)>,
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
    /// A stamp in front of the command `text` notes.
    pub(crate) fn meter_stamp(&self, text: &str) {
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
        m.labels.push(label(text));
    }

    /// At the close: the end stamp, and all of them into the read-back buffer.
    pub(crate) fn meter_close(&self) {
        let mut m = self.meter.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = m.as_mut() else { return };
        if m.labels.is_empty() || m.resolved != 0 {
            return;
        }
        let n = m.labels.len() as u32 + 1;
        // SAFETY: an open list, our heap and buffer, inside both.
        unsafe {
            self.list.EndQuery(&m.heap, D3D12_QUERY_TYPE_TIMESTAMP, n - 1);
            self.list
                .ResolveQueryData(&m.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, n, &m.back, 0);
        }
        m.resolved = n;
    }

    /// At the reset (every submission of the list has run): sum the stamps.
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
        for (i, (kind, pipeline)) in labels.into_iter().enumerate() {
            let (a, b) = (stamps[i], stamps[i + 1]);
            let t = if b >= a && a != 0 { b - a } else { 0 };
            let k = s.kinds.entry(kind.clone()).or_default();
            k.0 += t;
            k.1 += 1;
            if pipeline != "-" {
                let p = s.pipelines.entry(pipeline).or_insert((0, 0, kind));
                p.0 += t;
                p.1 += 1;
            }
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
    for (name, (t, n, kind)) in pipes.into_iter().take(top) {
        tracing::info!(
            "gpu meter top: {:.2} ms/frame {:.0} cmds/frame {kind} {name}",
            ms(t),
            n as f64 / frames
        );
    }
}

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn labels_from_note_texts() {
        assert_eq!(label("draw 3x1 abc123_ps 0x1 1920x1080 f28"), ("draw".into(), "abc123_ps".into()));
        assert_eq!(label("mesh 12 meshpipe"), ("mesh".into(), "meshpipe".into()));
        assert_eq!(
            label("indirect kind 10 max 64 at 0x1000 pipe9"),
            ("indirect-mesh".into(), "pipe9".into())
        );
        assert_eq!(label("copy resource a to b"), ("copy".into(), "-".into()));
        assert_eq!(label("dispatch 8x8x1"), ("dispatch".into(), "-".into()));
    }
}
