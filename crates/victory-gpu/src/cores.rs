//! Which processors our own threads run on, where a processor has two kinds
//! of cores. `cpu_sets` and `keep_on_fast_cores` are fxceless/victory-fork's
//! (`framelog.rs`, commit 0b0074e0, GPL-3.0-or-later, as this).

/// The system's processor sets of group 0: each one's id, its efficiency
/// class (higher is faster) and its core (which two of them may share).
fn cpu_sets() -> Vec<(u32, u8, u8)> {
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0)
    };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            GetCurrentProcess(),
            0,
        )
    };
    let mut sets = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe {
            &*(buffer
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_CPU_SET_INFORMATION>())
        };
        if info.Size == 0 {
            break;
        }
        // SAFETY: the record's type is CpuSet (the only one there is).
        let set = unsafe { &info.Anonymous.CpuSet };
        if set.Group == 0 {
            sets.push((set.Id, set.EfficiencyClass, set.CoreIndex));
        }
        at += info.Size as usize;
    }
    sets
}

/// The bytes of the last-level cache each processor set of group 0 shares,
/// by set id (none known: empty).
fn l3_of_sets() -> Vec<(u32, u32)> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, GetSystemCpuSetInformation, RelationCache,
        SYSTEM_CPU_SET_INFORMATION, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // The largest cache of each logical processor of group 0, by its index.
    let mut by_processor = [0u32; 64];
    let mut bytes = 0u32;
    // SAFETY: a size query, then the call into a buffer of that size.
    unsafe { GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut bytes) };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above; the buffer holds `bytes` bytes, aligned for the records.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(RelationCache, buffer.as_mut_ptr().cast(), &mut bytes)
    };
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe {
            &*(buffer
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>())
        };
        if info.Size == 0 {
            break;
        }
        if info.Relationship == RelationCache {
            // SAFETY: a cache record (asked for), with at least its first group mask.
            let cache = unsafe { &info.Anonymous.Cache };
            let mask = unsafe { cache.Anonymous.GroupMask };
            if mask.Group == 0 {
                for (p, size) in by_processor.iter_mut().enumerate() {
                    if mask.Mask >> p & 1 != 0 {
                        *size = (*size).max(cache.CacheSize);
                    }
                }
            }
        }
        at += info.Size as usize;
    }
    // Processor indices to set ids.
    let mut bytes = 0u32;
    // SAFETY: as for `cpu_sets`.
    unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0)
    };
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(8).max(1)];
    // SAFETY: as above.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            GetCurrentProcess(),
            0,
        )
    };
    let mut sizes = Vec::new();
    let mut at = 0usize;
    while ok != 0 && at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes as usize {
        // SAFETY: a record inside the buffer; each says its own size.
        let info = unsafe {
            &*(buffer
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_CPU_SET_INFORMATION>())
        };
        if info.Size == 0 {
            break;
        }
        // SAFETY: the record's type is CpuSet (the only one there is).
        let set = unsafe { &info.Anonymous.CpuSet };
        if set.Group == 0
            && let Some(&size) = by_processor.get(set.LogicalProcessorIndex as usize)
        {
            sizes.push((set.Id, size));
        }
        at += info.Size as usize;
    }
    sizes
}

/// The sets of the fastest class, if there are slower ones too.
fn fast_by_class(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    let best = sets.iter().map(|c| c.1).max().unwrap_or(0);
    let fast: Vec<u32> = sets.iter().filter(|c| c.1 == best).map(|c| c.0).collect();
    if fast.len() == sets.len() {
        Vec::new()
    } else {
        fast
    }
}

/// The sets on the largest last-level cache (`l3`: bytes by set id), if
/// another one is smaller and the largest serves at least eight sets.
fn fast_by_cache(sets: &[(u32, u8, u8)], l3: &[(u32, u32)]) -> Vec<u32> {
    let size = |id: u32| l3.iter().find(|s| s.0 == id).map_or(0, |s| s.1);
    let sizes: Vec<u32> = sets.iter().map(|s| size(s.0)).collect();
    let (Some(&most), Some(&least)) = (sizes.iter().max(), sizes.iter().min()) else {
        return Vec::new();
    };
    if least == 0 || least == most {
        return Vec::new();
    }
    let fast: Vec<u32> = sets
        .iter()
        .filter(|s| size(s.0) == most)
        .map(|s| s.0)
        .collect();
    if fast.len() < 8 { Vec::new() } else { fast }
}

/// The fast sets: those of the fastest class if there are slower ones, else
/// those of the largest cache.
fn fast_sets(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    let by_class = fast_by_class(sets);
    if !by_class.is_empty() {
        return by_class;
    }
    static L3: std::sync::OnceLock<Vec<(u32, u32)>> = std::sync::OnceLock::new();
    fast_by_cache(sets, L3.get_or_init(l3_of_sets))
}

/// The first hardware thread of each core among the fastest class (all of
/// them where every class is alike): two sets share a core when their core
/// index agrees. Empty where no core has two threads, so nothing is asked
/// for on a host without simultaneous multithreading. Ported from bandaid
/// (`LARP_CORES=smt`, dsvk/bandaid, GPL-3.0-or-later): on such a host the
/// threads a frame waits for get a core of their own each instead of
/// sharing one with a sibling thread.
fn smt_first_sets(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    let fast = fast_by_class(sets);
    let pool: Vec<&(u32, u8, u8)> = if fast.is_empty() {
        sets.iter().collect()
    } else {
        sets.iter().filter(|s| fast.contains(&s.0)).collect()
    };
    let mut firsts: Vec<(u8, u32)> = Vec::new();
    for &&(id, _, core) in &pool {
        match firsts.iter_mut().find(|(c, _)| *c == core) {
            Some((_, first)) => *first = (*first).min(id),
            None => firsts.push((core, id)),
        }
    }
    if firsts.len() == pool.len() {
        return Vec::new();
    }
    firsts.sort_unstable();
    firsts.into_iter().map(|(_, id)| id).collect()
}

/// The sets of the slowest class, where there is a slower class than the
/// fastest. Empty where every class is alike.
fn slow_by_class(sets: &[(u32, u8, u8)]) -> Vec<u32> {
    let (Some(fastest), Some(slowest)) = (
        sets.iter().map(|c| c.1).max(),
        sets.iter().map(|c| c.1).min(),
    ) else {
        return Vec::new();
    };
    if slowest == fastest {
        return Vec::new();
    }
    sets.iter().filter(|c| c.1 == slowest).map(|c| c.0).collect()
}

/// Whether `VICTORY_CORES=smt` asks for the first hardware thread of each
/// fast core (bandaid `LARP_CORES=smt`, off by default). Read once.
fn cores_smt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_CORES")
            && std::env::var("VICTORY_CORES").is_ok_and(|v| v.trim() == "smt");
        if on {
            tracing::info!(
                "frame threads kept on the first hardware thread of each fast core (VICTORY_CORES=smt)"
            );
        }
        on
    })
}

/// Whether `VICTORY_XLATE_PLACE=slow-first` asks for threads nobody waits
/// for on the slowest class of cores (bandaid `LARP_XLATE_PLACE=slow-first`,
/// off by default). Read once.
pub(crate) fn xlate_place_slow() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_XLATE_PLACE").is_ok_and(|v| v.trim() == "slow-first")
    })
}

/// Asks the system to run the calling thread on the fast cores only, where
/// the processor has two kinds: the threads a frame waits for one by one,
/// and those they share their work with. Not those that work beside the rest
/// as well (lists translated, descriptors made): more threads by then than
/// the fast cores run at a time, while the slow ones stood idle. That fork's
/// submit thread was found on a slow one in 1,529 looks of 24,021. (A
/// selection of processors is a preference the scheduler keeps unless nothing
/// of it is free.) The title's threads are not asked for.
pub(crate) fn keep_on_fast_cores(what: &str) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, SetThreadSelectedCpuSets, THREAD_SET_LIMITED_INFORMATION,
    };
    static FAST: std::sync::OnceLock<(Vec<u32>, usize)> = std::sync::OnceLock::new();
    let (fast, of) = FAST.get_or_init(|| {
        let sets = cpu_sets();
        // `VICTORY_CORES=smt`: the first hardware thread of each fast core,
        // also where the cores are otherwise alike (a 4-core/8-thread host
        // has one class and one cache, so the sets above are empty there).
        let picked = if cores_smt() {
            let smt = smt_first_sets(&sets);
            if smt.is_empty() { fast_sets(&sets) } else { smt }
        } else {
            fast_sets(&sets)
        };
        (picked, sets.len())
    });
    // All alike (or nothing known): nothing to ask for.
    if fast.is_empty() {
        return;
    }
    // SAFETY: our own thread; the handle stays open.
    let thread = unsafe { OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, GetCurrentThreadId()) };
    if thread.is_null() {
        tracing::warn!(what, error = %std::io::Error::last_os_error(), "the thread could not be kept on the fast cores");
        return;
    }
    // SAFETY: a handle kept open, and the system's own set ids.
    unsafe { SetThreadSelectedCpuSets(thread, fast.as_ptr(), fast.len() as u32) };
    tracing::info!(
        what,
        fast = fast.len(),
        of,
        "the thread is kept on the fast cores"
    );
}

/// Asks the system to run the calling thread on the slowest class of cores
/// only (`VICTORY_XLATE_PLACE=slow-first`, bandaid): work nobody waits for
/// stays off the cores the frame's threads run on. Where there is one
/// class, or none is known, nothing is asked for.
pub(crate) fn keep_on_slow_cores(what: &str) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThreadId, OpenThread, SetThreadSelectedCpuSets, THREAD_SET_LIMITED_INFORMATION,
    };
    static SLOW: std::sync::OnceLock<(Vec<u32>, usize)> = std::sync::OnceLock::new();
    let (slow, of) = SLOW.get_or_init(|| {
        let sets = cpu_sets();
        (slow_by_class(&sets), sets.len())
    });
    if slow.is_empty() {
        return;
    }
    // SAFETY: our own thread; the handle stays open.
    let thread = unsafe { OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, GetCurrentThreadId()) };
    if thread.is_null() {
        tracing::warn!(what, error = %std::io::Error::last_os_error(), "the thread could not be kept on the slow cores");
        return;
    }
    // SAFETY: a handle kept open, and the system's own set ids.
    unsafe { SetThreadSelectedCpuSets(thread, slow.as_ptr(), slow.len() as u32) };
    tracing::info!(
        what,
        slow = slow.len(),
        of,
        "the thread is kept on the slow cores"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_cores_are_those_of_the_best_class_if_there_is_a_worse_one() {
        assert_eq!(
            fast_by_class(&[(256, 1, 0), (257, 1, 0), (258, 0, 2)]),
            [256, 257]
        );
        assert!(fast_by_class(&[(256, 0, 0), (257, 0, 1)]).is_empty());
        assert!(fast_by_class(&[]).is_empty());
        assert!(!cpu_sets().is_empty());
        std::thread::spawn(|| keep_on_fast_cores("test"))
            .join()
            .unwrap();
    }

    const MB: u32 = 1 << 20;

    /// `n` sets of one class, two to a core, from id 256.
    fn alike(n: u32) -> Vec<(u32, u8, u8)> {
        (0..n).map(|i| (256 + i, 0, (i / 2) as u8)).collect()
    }

    #[test]
    fn the_largest_cache_is_fast_only_where_the_caches_differ() {
        // Two complexes, one with the stacked cache (9950X3D: 16 sets each).
        let sets = alike(32);
        let l3: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 16 { 96 * MB } else { 32 * MB }))
            .collect();
        assert_eq!(fast_by_cache(&sets, &l3), (256..272).collect::<Vec<_>>());
        // The stacked cache on the second complex: that one.
        let flipped: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 16 { 32 * MB } else { 96 * MB }))
            .collect();
        assert_eq!(
            fast_by_cache(&sets, &flipped),
            (272..288).collect::<Vec<_>>()
        );
        // Two complexes alike (9950X): nothing.
        let even: Vec<(u32, u32)> = (0..32).map(|i| (256 + i, 32 * MB)).collect();
        assert!(fast_by_cache(&sets, &even).is_empty());
        // One complex (7800X3D, 9800X3D): nothing.
        let one: Vec<(u32, u32)> = (0..16).map(|i| (256 + i, 96 * MB)).collect();
        assert!(fast_by_cache(&alike(16), &one).is_empty());
        // Caches not known: nothing.
        assert!(fast_by_cache(&sets, &[]).is_empty());
        assert!(fast_by_cache(&sets, &l3[..16]).is_empty());
        // A larger cache of under eight sets: nothing.
        let few: Vec<(u32, u32)> = (0..32)
            .map(|i| (256 + i, if i < 4 { 64 * MB } else { 32 * MB }))
            .collect();
        assert!(fast_by_cache(&sets, &few).is_empty());
    }

    #[test]
    fn two_kinds_of_cores_still_go_by_their_class() {
        // Eight fast cores (two sets each) and eight slow ones, the caches
        // told to differ too: the class decides, whatever the caches say.
        let sets: Vec<(u32, u8, u8)> = (0..16)
            .map(|n| (n, 1, n as u8 / 2 * 2))
            .chain((16..24).map(|n| (n, 0, n as u8)))
            .collect();
        assert_eq!(fast_sets(&sets), (0..16).collect::<Vec<_>>());
    }

    #[test]
    fn smt_first_is_one_thread_of_each_core() {
        // A homogeneous 4-core/8-thread host, sets in order.
        assert_eq!(smt_first_sets(&alike(8)), [256, 258, 260, 262]);
        // Set ids need not be in order: the lowest of each core wins.
        let shuffled = [(9, 0, 1), (4, 0, 0), (7, 0, 1), (2, 0, 0)];
        assert_eq!(smt_first_sets(&shuffled), [2, 7]);
        // No core has two threads: nothing to ask for.
        let single = [(1, 0, 0), (2, 0, 1), (3, 0, 2)];
        assert!(smt_first_sets(&single).is_empty());
        assert!(smt_first_sets(&[]).is_empty());
        // Only the fastest class: eight fast sets on four cores, slow ones
        // on their own cores beside them.
        let hybrid: Vec<(u32, u8, u8)> = (0..8)
            .map(|n| (n, 1, n as u8 / 2))
            .chain((8..12).map(|n| (n, 0, n as u8)))
            .collect();
        assert_eq!(smt_first_sets(&hybrid), [0, 2, 4, 6]);
    }

    #[test]
    fn slow_cores_are_those_of_the_worst_class() {
        let hybrid = [(1, 1, 0), (2, 1, 0), (3, 0, 1), (4, 0, 1)];
        assert_eq!(slow_by_class(&hybrid), [3, 4]);
        // One class (the 4-core/8-thread host): nothing.
        assert!(slow_by_class(&alike(8)).is_empty());
        assert!(slow_by_class(&[]).is_empty());
    }
}
