// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::time::{Duration, Instant};

#[derive(Default)]
pub struct SystemUsage {
    pub process_cpu_seconds: Option<f64>,
    pub memory: Option<MemoryUsage>,
    pub logical_cpus: Vec<CpuTicks>,
    pub one_thread_per_core: bool,
}

#[derive(Clone)]
pub struct MemoryUsage {
    pub total: u64,
    pub available: u64,
    pub process_resident: Option<u64>,
}

impl MemoryUsage {
    fn from_counters(total: u64, available: u64, resident: Option<u64>) -> Option<Self> {
        let used = total.checked_sub(available)?;
        (total != 0).then(|| Self {
            total,
            available,
            process_resident: resident.filter(|&v| v != 0 && v <= used),
        })
    }
}

pub struct CpuTicks {
    pub busy: u64,
    pub idle: u64,
}

/// Collects operating-system counters. Call from a background thread.
pub fn read() -> (Instant, SystemUsage) {
    let at = Instant::now();
    #[cfg(target_os = "macos")]
    let usage = macos::read();
    #[cfg(target_os = "linux")]
    let usage = linux::read();
    #[cfg(windows)]
    let usage = windows::read();
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let usage = SystemUsage::default();
    (at, usage)
}

/// The CPU use of this process over the last few seconds, in percent of one core. It exceeds 100
/// when several cores work. Follows ProcessCpuSampler.cs.
pub struct ProcessCpu {
    last: Option<(Instant, f64)>,
    value: Option<f64>,
}

impl Default for ProcessCpu {
    fn default() -> Self {
        Self::starting(Instant::now(), process_cpu_seconds())
    }
}

impl ProcessCpu {
    /// Reads closer together than this return the last value.
    const STEP: Duration = Duration::from_millis(500);
    /// The value settles over a few seconds.
    const SMOOTHING_SECONDS: f64 = 2.;

    fn starting(at: Instant, cpu: Option<f64>) -> Self {
        Self {
            last: cpu.map(|cpu| (at, cpu)),
            value: None,
        }
    }

    /// `None` while still measuring, or when the system does not report the time.
    pub fn core_percent(&mut self) -> Option<f64> {
        self.sample(Instant::now(), process_cpu_seconds)
    }

    fn sample(&mut self, at: Instant, read: impl FnOnce() -> Option<f64>) -> Option<f64> {
        let (last_at, last_cpu) = self.last?;
        let wall = at.saturating_duration_since(last_at);
        if wall < Self::STEP {
            return self.value;
        }
        self.last = read().map(|cpu| (at, cpu));
        let (_, cpu) = self.last.or_else(|| {
            self.value = None;
            None
        })?;
        let wall = wall.as_secs_f64();
        let now = (cpu - last_cpu).max(0.) / wall * 100.;
        let weight = 1. - (-wall / Self::SMOOTHING_SECONDS).exp();
        self.value = Some(self.value.map_or(now, |was| was + (now - was) * weight));
        self.value
    }
}

#[cfg(windows)]
use windows::process_cpu_seconds;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn process_cpu_seconds() -> Option<f64> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn process_cpu_seconds() -> Option<f64> {
    let mut stamp = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: The clock writes a timespec to this output slot on success.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, stamp.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: The kernel initialized the output on success.
    let stamp = unsafe { stamp.assume_init() };
    Some(stamp.tv_sec as f64 + stamp.tv_nsec as f64 * 1e-9)
}

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
mod macos {
    use std::{ffi::CStr, mem::MaybeUninit, ptr};

    use super::*;

    unsafe extern "C" {
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    pub(super) fn read() -> SystemUsage {
        // SAFETY: These calls take no arguments and return the calling task and an owned host port.
        #[allow(
            deprecated,
            reason = "Keep Mach diagnostics on the existing libc bindings"
        )]
        let (task, host) = unsafe { (libc::mach_task_self(), libc::mach_host_self()) };
        let logical_cpus = cpu_ticks(task, host);
        let memory = memory(task, host);
        // SAFETY: Release the send right returned by mach_host_self exactly once.
        unsafe { mach_port_deallocate(task, host) };
        SystemUsage {
            process_cpu_seconds: process_cpu_seconds(),
            one_thread_per_core: !logical_cpus.is_empty()
                && sysctl(c"hw.physicalcpu") == Some(logical_cpus.len() as u64),
            logical_cpus,
            memory,
        }
    }

    fn cpu_ticks(task: libc::mach_port_t, host: libc::mach_port_t) -> Vec<CpuTicks> {
        let (mut count, mut data, mut words) = (0, ptr::null_mut(), 0);
        // SAFETY: All three output slots have the exact types requested by Mach.
        if unsafe {
            libc::host_processor_info(
                host,
                libc::PROCESSOR_CPU_LOAD_INFO,
                &mut count,
                &mut data,
                &mut words,
            )
        } != libc::KERN_SUCCESS
            || data.is_null()
        {
            return Vec::new();
        }
        let words = words as usize;
        let states = libc::CPU_STATE_MAX as usize;
        let cpus = if words.is_multiple_of(states) && words / states == count as usize {
            // SAFETY: On success Mach returns a readable mapping of this many integer words.
            let ticks = unsafe { std::slice::from_raw_parts(data, words) };
            ticks
                .chunks_exact(states)
                .map(|cpu| {
                    let ticks = |state: libc::c_int| u64::from(cpu[state as usize] as u32);
                    CpuTicks {
                        busy: ticks(libc::CPU_STATE_USER)
                            + ticks(libc::CPU_STATE_SYSTEM)
                            + ticks(libc::CPU_STATE_NICE),
                        idle: ticks(libc::CPU_STATE_IDLE),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        // SAFETY: The returned Mach mapping belongs to this task and is released after copying.
        unsafe { libc::vm_deallocate(task, data as _, (words * size_of::<libc::c_int>()) as _) };
        cpus
    }

    fn memory(task: libc::mach_port_t, host: libc::mach_port_t) -> Option<MemoryUsage> {
        let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: The VM statistics buffer holds the number of Mach words passed as input.
        if unsafe {
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                stats.as_mut_ptr().cast(),
                &mut count,
            )
        } != libc::KERN_SUCCESS
            || count < 3
        {
            return None;
        }
        // SAFETY: The first three counters were written and any newer fields started at zero.
        let stats = unsafe { stats.assume_init() };
        // SAFETY: sysconf only reads a process-wide scalar and takes no pointer.
        let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let total = sysctl(c"hw.memsize").filter(|total| *total != 0)?;
        let available = (u64::from(stats.free_count) + u64::from(stats.inactive_count))
            .checked_mul(page_size)
            .filter(|available| *available <= total)?;
        MemoryUsage::from_counters(total, available, resident(task))
    }

    fn resident(task: libc::mach_port_t) -> Option<u64> {
        let mut info = MaybeUninit::<libc::mach_task_basic_info>::uninit();
        let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
        // SAFETY: The basic task info buffer holds the number of Mach words passed as input.
        if unsafe {
            libc::task_info(
                task,
                libc::MACH_TASK_BASIC_INFO,
                info.as_mut_ptr().cast(),
                &mut count,
            )
        } != libc::KERN_SUCCESS
            || count < libc::MACH_TASK_BASIC_INFO_COUNT
        {
            return None;
        }
        // SAFETY: Mach reported success and confirmed it wrote the full output.
        Some(unsafe { info.assume_init() }.resident_size)
    }

    fn sysctl(key: &CStr) -> Option<u64> {
        let mut data = [0_u8; 8];
        let mut count = data.len();
        // SAFETY: The name is NUL terminated, data has count bytes, and the new value is null.
        if unsafe {
            libc::sysctlbyname(
                key.as_ptr(),
                data.as_mut_ptr().cast(),
                &mut count,
                ptr::null_mut(),
                0,
            )
        } != 0
        {
            return None;
        }
        match count {
            4 => Some(u64::from(u32::from_ne_bytes(data[..4].try_into().ok()?))),
            8 => Some(u64::from_ne_bytes(data)),
            _ => None,
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
mod tests {
    use super::*;

    #[test]
    fn system_snapshot_reads_this_process_and_bounded_host_counters() {
        let first = read().1;
        let second = read().1;
        let first_time = first.process_cpu_seconds.unwrap();
        assert!(first_time >= 0. && second.process_cpu_seconds.unwrap() >= first_time);
        if let Some(memory) = second.memory {
            assert!(memory.total > 0 && memory.available <= memory.total);
            if let Some(resident) = memory.process_resident {
                assert!(resident > 0 && resident <= memory.total - memory.available);
            }
        }
        for cpu in &second.logical_cpus {
            assert!(cpu.busy.checked_add(cpu.idle).is_some());
        }
    }
}

#[cfg(test)]
mod process_cpu_tests {
    use super::*;

    #[test]
    fn f2219_process_cpu_is_smoothed_percent_of_one_core() {
        let start = Instant::now();
        let at = |seconds: f64| start + Duration::from_secs_f64(seconds);
        let mut cpu = ProcessCpu::starting(start, Some(10.));
        assert_eq!(cpu.sample(at(0.4), || panic!("read too early")), None);
        // Three busy seconds of CPU within two seconds of time.
        assert_eq!(cpu.sample(at(2.), || Some(13.)), Some(150.));
        assert_eq!(cpu.sample(at(2.4), || panic!("read too early")), Some(150.));
        let weight = 1. - (-1f64).exp();
        let settling = cpu.sample(at(4.), || Some(14.)).unwrap();
        assert!((settling - (150. - 100. * weight)).abs() < 1e-9);
        // A counter that runs backwards counts as idle.
        let idle = cpu.sample(at(6.), || Some(13.)).unwrap();
        assert!((idle - settling * (1. - weight)).abs() < 1e-9);
        assert_eq!(cpu.sample(at(8.), || None), None);
        assert_eq!(cpu.sample(at(10.), || panic!("unavailable")), None);
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn f2219_this_process_reports_its_own_time() {
        let started = process_cpu_seconds().unwrap();
        let begun = Instant::now();
        while process_cpu_seconds().unwrap() <= started {
            std::hint::spin_loop();
            assert!(begun.elapsed() < Duration::from_secs(30));
        }
    }
}
