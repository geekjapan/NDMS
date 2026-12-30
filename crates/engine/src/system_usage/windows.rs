// SPDX-License-Identifier: AGPL-3.0-only
// Windows counters adapted from Nota SystemUsage.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{CpuTicks, MemoryUsage, SystemUsage};
use windows_sys::{
    Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessorPerformanceInformation,
    },
    Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{
                ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetProcessTimes,
            },
            WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
        },
    },
};

pub(super) fn read() -> SystemUsage {
    SystemUsage {
        process_cpu_seconds: process_cpu_seconds(),
        memory: memory(),
        logical_cpus: processors().unwrap_or_default(),
        ..Default::default()
    }
}

pub(super) fn process_cpu_seconds() -> Option<f64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: Current-process pseudo-handle and four distinct writable timestamps.
    if unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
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
    Some(ticks(kernel).checked_add(ticks(user))? as f64 * 1e-7)
}

fn memory() -> Option<MemoryUsage> {
    let mut info = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: The length matches the writable buffer passed to the OS.
    if unsafe { GlobalMemoryStatusEx(&mut info) } == 0 {
        return None;
    }
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2::default();
    // SAFETY: The EX2 buffer contains the full base structure followed by extended fields.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut counters).cast(),
            size_of_val(&counters) as u32,
        )
    };
    // The older layout reports commit size, which is not the private working set.
    let resident = (ok != 0 && counters.cb as usize >= size_of_val(&counters))
        .then_some(counters.PrivateWorkingSetSize as u64);
    MemoryUsage::from_counters(info.ullTotalPhys, info.ullAvailPhys, resident)
}

fn processors() -> Option<Vec<CpuTicks>> {
    // SAFETY: Query the number of active logical processors across all groups.
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
    let bytes = count
        .checked_mul(size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>())?
        .try_into()
        .ok()?;
    if bytes == 0 {
        return None;
    }
    let mut times = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); count];
    let mut written = 0;
    // SAFETY: Each entry has the required layout. Discard partial CPU groups and hotplug races.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            times.as_mut_ptr().cast(),
            bytes,
            &mut written,
        )
    };
    if status != 0 || written != bytes {
        return None;
    }
    times
        .into_iter()
        .map(|time| {
            let idle = u64::try_from(time.IdleTime).ok()?;
            let kernel = u64::try_from(time.KernelTime).ok()?;
            let user = u64::try_from(time.UserTime).ok()?;
            Some(CpuTicks {
                busy: kernel.checked_sub(idle)?.checked_add(user)?,
                idle,
            })
        })
        .collect()
}
