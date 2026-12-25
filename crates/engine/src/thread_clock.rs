// SPDX-License-Identifier: AGPL-3.0-only

/// Cumulative CPU time for the calling thread. Sleeping and waiting do not count.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn thread_cpu_nanos() -> Option<u64> {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: stamp points to an initialized, writable timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut stamp) } != 0 {
        return None;
    }
    u64::try_from(stamp.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(stamp.tv_nsec).ok()?)
}

#[cfg(windows)]
pub fn thread_cpu_nanos() -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the pseudo-handle is used on the current thread and all outputs are disjoint.
    if unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return None;
    }
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    ticks(kernel).checked_add(ticks(user))?.checked_mul(100)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn thread_cpu_nanos() -> Option<u64> {
    None
}

// The pinned engine avoids the slowest cores on asymmetric Macs.
pub(crate) fn default_workers() -> usize {
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    #[cfg(target_os = "macos")]
    let cpus = {
        let mut cores = 0i32;
        let mut size = size_of_val(&cores);
        // SAFETY: the read uses a fixed kernel property, an i32 output buffer and no new value.
        let read = unsafe {
            libc::sysctlbyname(
                c"hw.perflevel0.physicalcpu".as_ptr(),
                (&raw mut cores).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read == 0 && size == size_of_val(&cores) && cores > 0 {
            cpus.min(cores as usize)
        } else {
            cpus
        }
    };
    if cpus <= 2 { 0 } else { (cpus - 1).min(16) }
}
