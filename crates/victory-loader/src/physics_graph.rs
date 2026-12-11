//! Diagnostic (`VICTORY_PHYSICS_GRAPH_DUMP=1`, off without it): the state of
//! the physics' job-phase graph at each step of one `CPhysics::Update`, to
//! learn what a second simulation in one frame has to re-arm.
//!
//! What is known (game_scarlett_master.exe 1.0.2.1, image offsets, 12-11):
//! the phase manager `P = [+0x99a9f80]` is a graph of fence nodes (`[P+0x40]`
//! pointers, `[P+0x3c]` of them) and groups (`[P+0x10]`, `[P+0xc]`).
//! A node: `+0x70` word counter (a kick, +0x2b5780, `lock dec`s it and runs
//! the node at 0), `+0x72` byte successor count and `+0x78..` the successor
//! groups (cleared at completion, +0x144e53cac), `+0xe0` kind (3: completion
//! re-arms `+0x70`, +0x14003f3f0), `+0xf0` state (2 scheduled), `+0xf7`
//! predicate asked. A group: `+0x8` word preds left, `+0xb` worker,
//! `+0xa0` first node, `+0xa8`/`+0xb0` its pred node indices. `[P+0xb0]`
//! nodes left (0: the graph is done, +0x144e53a50). The reset (+0x2064dc0 ->
//! +0x509b3e0) waits for `[P+0x48]`, rebuilds the successor lists and
//! schedules the roots (`[P+0x88]`, `[P+0x90]`). Phase k: node index
//! `[P+0x970+4k]`, counter `[P+0x9a0+0x10k]`.
//!
//! Hooks the three bracket calls of `CPhysics::Update` (+0x390e030 reset,
//! +0x390e04d phase 0, +0x390e092 close); with the simulation's hook
//! ([`crate::physics_substep`]) also around the simulation. Dumps two frames
//! in a row [`AFTER_SECONDS`] after the world was first drawn: the whole table
//! at the first point, then what changed at each later one.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const PHASES: usize = 0x99a_9f80;
const RESET: (usize, usize) = (0x390_e030, 0x206_4dc0);
const START: (usize, usize) = (0x390_e04d, 0x206_4de0);
const CLOSE: (usize, usize) = (0x390_e092, 0x206_4e30);
/// Seconds after the world was first drawn (30 frames in a row) before the dump.
const AFTER_SECONDS: u64 = 90;
/// [`AFTER_SECONDS`], or `VICTORY_PHYSICS_GRAPH_DUMP_AFTER`.
static AFTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(AFTER_SECONDS);
const MAX_NODES: usize = 4096;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// 0 off, 1 waiting, 2..=3 dumping frame 1 and 2, 4 done.
static STAGE: AtomicU32 = AtomicU32::new(0);
static LAST: Mutex<Option<Snap>> = Mutex::new(None);

#[derive(Clone, PartialEq, Eq)]
struct Node {
    kind: [u8; 3],
    mask: u16,
    count: u16,
    succ: Vec<usize>,
    state: u32,
    f6: u8,
    f7: u8,
    job: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Group {
    left: u16,
    a: u8,
    worker: u8,
    first: u16,
    preds: Vec<u16>,
}

#[derive(Clone)]
struct Snap {
    scalars: Vec<(&'static str, u64)>,
    nodes: Vec<Node>,
    groups: Vec<Group>,
    roots: Vec<usize>,
}

unsafe fn rd<T: Copy>(at: usize) -> T {
    // SAFETY: the caller's.
    unsafe { (at as *const T).read_volatile() }
}

unsafe fn snap(p: usize) -> Snap {
    // SAFETY: the title's phase manager, read racily (a diagnostic).
    unsafe {
        let n = (rd::<u32>(p + 0x3c) as usize).min(MAX_NODES);
        let nodes_at: usize = rd(p + 0x40);
        let g = (rd::<u32>(p + 0xc) as usize).min(MAX_NODES);
        let groups_at: usize = rd(p + 0x10);
        let ptrs: Vec<usize> = (0..n).map(|i| rd::<usize>(nodes_at + 8 * i)).collect();
        let gptrs: Vec<usize> = (0..g).map(|i| rd::<usize>(groups_at + 8 * i)).collect();
        let gindex = |ptr: usize| gptrs.iter().position(|&q| q == ptr).unwrap_or(usize::MAX);
        let nindex = |ptr: usize| ptrs.iter().position(|&q| q == ptr).unwrap_or(usize::MAX);
        let nodes = ptrs
            .iter()
            .map(|&q| {
                if q == 0 {
                    return Node { kind: [0xff; 3], mask: 0, count: 0, succ: vec![], state: 0, f6: 0, f7: 0, job: false };
                }
                let k = rd::<u8>(q + 0x72) as usize;
                Node {
                    kind: [rd(q + 0xe0), rd(q + 0xe1), rd(q + 0xe2)],
                    mask: rd(q + 0xe4),
                    count: rd(q + 0x70),
                    succ: (0..k.min(32)).map(|i| gindex(rd::<usize>(q + 0x78 + 8 * i))).collect(),
                    state: rd(q + 0xf0),
                    f6: rd(q + 0xf6),
                    f7: rd(q + 0xf7),
                    job: rd::<usize>(q + 0xe8) != 0,
                }
            })
            .collect();
        let groups = gptrs
            .iter()
            .map(|&q| {
                if q == 0 {
                    return Group { left: 0, a: 0, worker: 0, first: 0, preds: vec![] };
                }
                let c = (rd::<u16>(q + 0xb0) as usize).min(64);
                let at: usize = rd(q + 0xa8);
                Group {
                    left: rd(q + 0x8),
                    a: rd(q + 0xa),
                    worker: rd(q + 0xb),
                    first: rd(q + 0xa0),
                    preds: if at == 0 { vec![] } else { (0..c).map(|i| rd::<u16>(at + 2 * i)).collect() },
                }
            })
            .collect();
        let r = (rd::<u16>(p + 0x90) as usize).min(256);
        let roots_at: usize = rd(p + 0x88);
        let roots = if roots_at == 0 { vec![] } else { (0..r).map(|i| nindex(rd::<usize>(roots_at + 8 * i))).collect() };
        let mut scalars = vec![
            ("nodes", n as u64),
            ("groups", g as u64),
            ("running48", u64::from(rd::<u32>(p + 0x48))),
            ("mask5e", u64::from(rd::<u16>(p + 0x5e))),
            ("flag70", u64::from(rd::<u8>(p + 0x70))),
            ("left_b0", u64::from(rd::<u32>(p + 0xb0))),
            ("c1", u64::from(rd::<u8>(p + 0xc1))),
            ("phase968", u64::from(rd::<u32>(p + 0x968))),
            ("phase96c", u64::from(rd::<u32>(p + 0x96c))),
            ("b5a0", u64::from(rd::<u8>(p + 0x5a0))),
        ];
        const NAMES: [&str; 12] = ["ph0", "ph1", "ph2", "ph3", "ph4", "ph5", "ph6", "ph7", "ph8", "ph9", "ph10", "ph11"];
        const CNAMES: [&str; 12] = ["pc0", "pc1", "pc2", "pc3", "pc4", "pc5", "pc6", "pc7", "pc8", "pc9", "pc10", "pc11"];
        for k in 0..12 {
            scalars.push((NAMES[k], u64::from(rd::<u32>(p + 0x970 + 4 * k))));
        }
        for k in 0..12 {
            scalars.push((CNAMES[k], u64::from(rd::<u32>(p + 0x9a0 + 0x10 * k))));
        }
        Snap { scalars, nodes, groups, roots }
    }
}

fn node_line(i: usize, n: &Node) -> String {
    format!(
        "n{i} kind={:?} mask={:#x} count={} succ={:?} state={} f6={:#x} f7={} job={}",
        n.kind, n.mask, n.count as i16, n.succ, n.state, n.f6, n.f7, n.job
    )
}

fn group_line(i: usize, g: &Group) -> String {
    format!("g{i} left={} a={} worker={} first={} preds={:?}", g.left as i16, g.a, g.worker, g.first, g.preds)
}

/// The kick (+0x2b5780, `fn(manager, node index, batch)`): its entry is hooked for the dump
/// ([`kick_seen`]) to learn who starts each node of the physics graph. Its first eleven bytes
/// (four pushes and `sub rsp, 0xac8`) move into the stub.
const KICK: usize = 0x2b_5780;
const KICK_PROLOGUE: [u8; 11] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0xc8, 0x0a, 0x00, 0x00];
/// Kicks of the physics graph seen since the last [`point`], in order.
static KICKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static KICK_SEQ: AtomicU32 = AtomicU32::new(0);

/// Called at the kick's entry with its arguments and the caller's return address.
extern "system" fn kick_seen(p: usize, idx: usize, batch: usize, ret: usize) {
    if !logging() {
        return;
    }
    let base = BASE.load(Ordering::Relaxed);
    let idx = idx & 0xffff_ffff;
    // SAFETY: the title's phase manager and its nodes, read racily (a diagnostic).
    let line = unsafe {
        let phys: usize = rd(base + PHASES);
        if p != phys || p == 0 {
            return;
        }
        let n = (rd::<u32>(p + 0x3c) as usize).min(MAX_NODES);
        let nodes: usize = rd(p + 0x40);
        let q: usize = if idx < n { rd(nodes + 8 * idx) } else { 0 };
        let (kind, state, count, f6) = if q == 0 {
            (0xff, 0, 0, 0)
        } else {
            (rd::<u8>(q + 0xe0), rd::<u32>(q + 0xf0), rd::<u16>(q + 0x70), rd::<u8>(q + 0xf6))
        };
        let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
        format!(
            "  kick#{} n{idx} kind={kind} state={state} count={} f6={f6:#x} batch={} from +{:#x} tid={tid} ph968={}",
            KICK_SEQ.fetch_add(1, Ordering::Relaxed),
            count as i16,
            batch != 0,
            ret.wrapping_sub(base).wrapping_sub(5),
            rd::<u32>(p + 0x968) as i32,
        )
    };
    KICKS.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

/// The run (+0x509b890, `fn(manager, node, batch)`: a job is checked and queued for the
/// workers in state 2, a fence completed inline) and the completion (+0x4e53c30, `fn(node,
/// batch, successors)`): hooked as the kick is, to learn who starts the jobs (12-11: no job
/// of the physics graph is ever kicked).
const RUN: usize = 0x509_b890;
const RUN_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20];
const DONE: usize = 0x4e5_3c30;
const DONE_PROLOGUE: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54];

/// The physics graph's index of node `q`, if it is one of its nodes.
unsafe fn index_of(p: usize, q: usize) -> Option<usize> {
    // SAFETY: the caller's.
    unsafe {
        let n = (rd::<u32>(p + 0x3c) as usize).min(MAX_NODES);
        let nodes: usize = rd(p + 0x40);
        (0..n).find(|&i| rd::<usize>(nodes + 8 * i) == q)
    }
}

fn logging() -> bool {
    (2..=3).contains(&STAGE.load(Ordering::Acquire)) || FROZEN_LOG.load(Ordering::Acquire)
}

/// Called at the run's entry.
extern "system" fn run_seen(p: usize, q: usize, batch: usize, ret: usize) {
    if !logging() {
        return;
    }
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's phase manager and its nodes, read racily (a diagnostic).
    let line = unsafe {
        if p != rd::<usize>(base + PHASES) || p == 0 {
            return;
        }
        let Some(i) = index_of(p, q) else { return };
        format!(
            "  run#{} n{i} kind={} state={} f7={} batch={} from +{:#x} tid={} ph968={}",
            KICK_SEQ.fetch_add(1, Ordering::Relaxed),
            rd::<u8>(q + 0xe0),
            rd::<u32>(q + 0xf0),
            rd::<u8>(q + 0xf7),
            batch != 0,
            ret.wrapping_sub(base).wrapping_sub(5),
            windows_sys::Win32::System::Threading::GetCurrentThreadId(),
            rd::<u32>(p + 0x968) as i32,
        )
    };
    KICKS.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

/// Called at the completion's entry.
extern "system" fn done_seen(q: usize, _batch: usize, succ: usize, ret: usize) {
    if !logging() {
        return;
    }
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: as above.
    let line = unsafe {
        let p: usize = rd(base + PHASES);
        if p == 0 {
            return;
        }
        let Some(i) = index_of(p, q) else { return };
        format!(
            "  done#{} n{i} kind={} state={} succ_arg={} from +{:#x} tid={} ph968={} left={}",
            KICK_SEQ.fetch_add(1, Ordering::Relaxed),
            rd::<u8>(q + 0xe0),
            rd::<u32>(q + 0xf0),
            succ & 0xff,
            ret.wrapping_sub(base).wrapping_sub(5),
            windows_sys::Win32::System::Threading::GetCurrentThreadId(),
            rd::<u32>(p + 0x968) as i32,
            rd::<u32>(p + 0xb0),
        )
    };
    KICKS.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

/// Hooks the entry of the title's function at `rva` (whose first bytes, `prologue`, are
/// whole position-independent instructions, at least five bytes) so that `handler` sees its
/// first three arguments and the caller's return address first. Whether it did.
///
/// # Safety
/// As [`apply_asked`].
pub(crate) unsafe fn hook_entry(base: usize, size: usize, rva: usize, prologue: &[u8], handler: usize) -> bool {
    let at = base + rva;
    if rva + prologue.len() > size || prologue.len() < 5 {
        return false;
    }
    // SAFETY: inside the mapped image.
    if unsafe { std::slice::from_raw_parts(at as *const u8, prologue.len()) } != prologue {
        tracing::warn!(rva = format_args!("{rva:#x}"), "physics graph dump: the entry is not the known one (another build?)");
        return false;
    }
    let Some(place) = crate::console_insn::near(at) else {
        return false;
    };
    let mut stub: Vec<u8> = vec![
        0x51, 0x52, 0x41, 0x50, 0x41, 0x51, // push rcx, rdx, r8, r9
        0x48, 0x83, 0xec, 0x28, // sub rsp, 0x28
        0x4c, 0x8b, 0x4c, 0x24, 0x48, // mov r9, [rsp+0x48] (the return address)
        0x48, 0xb8, // mov rax, handler
    ];
    stub.extend((handler as u64).to_le_bytes());
    stub.extend([
        0xff, 0xd0, // call rax
        0x48, 0x83, 0xc4, 0x28, // add rsp, 0x28
        0x41, 0x59, 0x41, 0x58, 0x5a, 0x59, // pop r9, r8, rdx, rcx
    ]);
    stub.extend(prologue);
    stub.extend([0x48, 0xb8]); // mov rax, the function after its prologue
    stub.extend(((at + prologue.len()) as u64).to_le_bytes());
    stub.extend([0xff, 0xe0]); // jmp rax
    let Ok(rel) = i32::try_from(place as i64 - (at as i64 + 5)) else {
        return false;
    };
    // SAFETY: our own code memory, which nothing runs yet.
    unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len()) };
    let [a, b, c, d] = rel.to_le_bytes();
    let mut jump = vec![0xe9, a, b, c, d];
    jump.resize(prologue.len(), 0x90);
    // SAFETY: the title's code, which nothing runs yet: the prologue's bytes.
    unsafe { crate::descriptor_sites::write_code(at, &jump, jump.len()) }
}

/// Set while an extra step is frozen ([`frozen`]): the hooks log again.
static FROZEN_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From [`crate::physics_substep`] when an extra step has not returned in 5 s: logs from
/// then on, and prints the graph and what ran since the last point, twice 2 s apart.
pub fn frozen() {
    if STAGE.load(Ordering::Acquire) == 0 {
        return;
    }
    FROZEN_LOG.store(true, Ordering::Release);
    for k in 0..2 {
        force_point(if k == 0 { "frozen extra step" } else { "frozen extra step, 2 s later" });
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

/// One point of the frame: the whole table the first time, then the changes.
fn point(name: &str) {
    if !(2..=3).contains(&STAGE.load(Ordering::Acquire)) {
        return;
    }
    force_point(name);
}

fn force_point(name: &str) {
    let stage = STAGE.load(Ordering::Acquire).max(2);
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's pointer to its phase manager.
    let p: usize = unsafe { rd(base + PHASES) };
    if p == 0 {
        return;
    }
    // SAFETY: as above.
    let now = unsafe { snap(p) };
    let mut out = String::new();
    let kicks = std::mem::take(&mut *KICKS.lock().unwrap_or_else(|e| e.into_inner()));
    if !kicks.is_empty() {
        out += &format!("physics graph kicks before \"{name}\" (frame {}):\n", stage - 1);
        for k in &kicks {
            out += k;
            out += "\n";
        }
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match last.as_ref() {
        None => {
            out += &format!("physics graph {name} (frame {}) P={p:#x} roots={:?}\n", stage - 1, now.roots);
            for (k, v) in &now.scalars {
                out += &format!("  {k}={v}\n");
            }
            for (i, n) in now.nodes.iter().enumerate() {
                out += &format!("  {}\n", node_line(i, n));
            }
            for (i, g) in now.groups.iter().enumerate() {
                out += &format!("  {}\n", group_line(i, g));
            }
        }
        Some(before) => {
            out += &format!("physics graph {name} (frame {}) changes:\n", stage - 1);
            for ((k, v), (_, w)) in now.scalars.iter().zip(&before.scalars) {
                if v != w {
                    out += &format!("  {k}: {w} -> {v}\n");
                }
            }
            if now.roots != before.roots {
                out += &format!("  roots -> {:?}\n", now.roots);
            }
            for (i, (n, m)) in now.nodes.iter().zip(&before.nodes).enumerate() {
                if n != m {
                    out += &format!("  {}  (was count={} state={} succ={})\n", node_line(i, n), m.count as i16, m.state, m.succ.len());
                }
            }
            for (i, (g, h)) in now.groups.iter().zip(&before.groups).enumerate() {
                if g != h {
                    out += &format!("  {}  (was left={})\n", group_line(i, g), h.left as i16);
                }
            }
        }
    }
    *last = Some(now);
    drop(last);
    eprint!("{out}");
    tracing::info!("{out}");
}

/// Before the simulation (from [`crate::physics_substep`]).
pub fn before_simulate() {
    point("before simulate");
}

/// After the simulation (from [`crate::physics_substep`]).
pub fn after_simulate() {
    point("after simulate");
}

type Bracket = extern "system" fn(usize);

fn original(at: usize) -> Bracket {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: the title's `fn(manager)` functions.
    unsafe { std::mem::transmute(base + at) }
}

extern "system" fn reset(p: usize) {
    // A new frame: the dump starts at the first reset once the world has been drawn.
    static SEEN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let stage = STAGE.load(Ordering::Acquire);
    if stage == 1 && victory_core::bench::world_frames() >= 30 {
        SEEN.get_or_init(std::time::Instant::now);
    }
    if stage == 1 && SEEN.get().is_some_and(|t| t.elapsed().as_secs() >= AFTER.load(Ordering::Relaxed)) {
        STAGE.store(2, Ordering::Release);
    } else if (2..=3).contains(&stage) {
        STAGE.store(stage + 1, Ordering::Release);
    }
    point("before reset");
    original(RESET.1)(p);
    point("after reset");
}

extern "system" fn start(p: usize) {
    point("before phase 0");
    original(START.1)(p);
    point("after phase 0");
}

extern "system" fn close(p: usize) {
    point("before close");
    original(CLOSE.1)(p);
    point("after close");
}

/// Hooks the three bracket calls when `VICTORY_PHYSICS_GRAPH_DUMP=1`.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    if !std::env::var("VICTORY_PHYSICS_GRAPH_DUMP").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    let sites: [((usize, usize), usize); 3] =
        [(RESET, reset as *const () as usize), (START, start as *const () as usize), (CLOSE, close as *const () as usize)];
    for ((site, target), _) in sites {
        if site + 5 > size {
            tracing::warn!("physics graph dump: outside the image");
            return;
        }
        // SAFETY: inside the mapped image.
        let b = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
        let rel = i32::from_le_bytes([b[1], b[2], b[3], b[4]]);
        if b[0] != 0xe8 || (site as i64 + 5 + i64::from(rel)) as usize != target {
            tracing::warn!(site = format_args!("{site:#x}"), "physics graph dump: not the known call (another build?)");
            return;
        }
    }
    for ((site, _), handler) in sites {
        let at = base + site;
        let Some(place) = crate::console_insn::near(at) else {
            tracing::warn!("physics graph dump: no room for code");
            return;
        };
        let mut stub = vec![0x48, 0xb8];
        stub.extend((handler as u64).to_le_bytes());
        stub.extend([0xff, 0xe0]);
        let Ok(rel) = i32::try_from(place as i64 - (at as i64 + 5)) else {
            return;
        };
        let [a, b, c, d] = rel.to_le_bytes();
        // SAFETY: our own code memory, which nothing runs yet.
        unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), place as *mut u8, stub.len()) };
        // SAFETY: the title's code, which nothing runs yet: the call's five bytes.
        if !unsafe { crate::descriptor_sites::write_code(at, &[0xe8, a, b, c, d], 5) } {
            tracing::warn!("physics graph dump: code not writable");
            return;
        }
    }
    // SAFETY: the caller's.
    let kicks = unsafe {
        hook_entry(base, size, KICK, &KICK_PROLOGUE, kick_seen as *const () as usize)
            && hook_entry(base, size, RUN, &RUN_PROLOGUE, run_seen as *const () as usize)
            && hook_entry(base, size, DONE, &DONE_PROLOGUE, done_seen as *const () as usize)
    };
    if let Some(s) = std::env::var("VICTORY_PHYSICS_GRAPH_DUMP_AFTER").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        AFTER.store(s, Ordering::Relaxed);
    }
    STAGE.store(1, Ordering::Release);
    tracing::info!(kicks, "physics graph dump: bracket calls hooked (VICTORY_PHYSICS_GRAPH_DUMP)");
    println!("physics graph dump: on");
}
