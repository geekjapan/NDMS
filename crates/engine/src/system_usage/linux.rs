// SPDX-License-Identifier: AGPL-3.0-only
// Linux counters adapted from Nota SystemUsage.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{CpuTicks, MemoryUsage};

#[cfg(target_os = "linux")]
pub(super) fn read() -> super::SystemUsage {
    use std::fs::read_to_string;
    let memory = read_to_string("/proc/meminfo").ok().and_then(|info| {
        let resident = read_to_string("/proc/self/smaps_rollup").ok();
        memory(&info, resident.as_deref())
    });
    super::SystemUsage {
        process_cpu_seconds: super::process_cpu_seconds(),
        logical_cpus: read_to_string("/proc/stat")
            .ok()
            .and_then(|stat| processors(&stat))
            .unwrap_or_default(),
        memory,
        ..Default::default()
    }
}

fn processors(stat: &str) -> Option<Vec<CpuTicks>> {
    let mut cpus = Vec::new();
    for line in stat.lines().take_while(|line| line.starts_with("cpu")) {
        let mut fields = line.split_ascii_whitespace();
        let id = fields.next()?.strip_prefix("cpu")?;
        if id.is_empty() {
            continue;
        }
        // Never assign a missing CPU's label and previous sample to another processor.
        if id.parse::<usize>().ok()? != cpus.len() {
            return None;
        }
        let mut cpu = CpuTicks { busy: 0, idle: 0 };
        // Guest counters beyond steal are already included in user and nice.
        let mut count = 0;
        for (index, field) in fields.take(8).enumerate() {
            let counter = if matches!(index, 3 | 4) {
                &mut cpu.idle
            } else {
                &mut cpu.busy
            };
            *counter = counter.checked_add(field.parse().ok()?)?;
            count += 1;
        }
        if count < 4 {
            return None;
        }
        cpus.push(cpu);
    }
    Some(cpus)
}

fn bytes(record: &str, key: &str) -> Option<u64> {
    let line = record.lines().find_map(|line| line.strip_prefix(key))?;
    let mut values = line.split_ascii_whitespace();
    let value = values.next()?.parse::<u64>().ok()?.checked_mul(1024)?;
    (values.next() == Some("kB")).then_some(value)
}

fn memory(info: &str, rollup: Option<&str>) -> Option<MemoryUsage> {
    let total = bytes(info, "MemTotal:")?;
    let available = bytes(info, "MemAvailable:")?;
    let resident = rollup.and_then(|entry| {
        bytes(entry, "Private_Clean:")?.checked_add(bytes(entry, "Private_Dirty:")?)
    });
    MemoryUsage::from_counters(total, available, resident)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_totals_skip_guests_and_keep_idle_waits_out_of_busy_time() {
        let times =
            processors("cpu 0 0 0 0\ncpu0 10 1 3 4 2 1 1 1 8 7\ncpu1 9 7 2 3\nintr 1200").unwrap();
        assert_eq!(times.len(), 2);
        assert_eq!((times[0].busy, times[0].idle), (17, 6));
        assert_eq!((times[1].busy, times[1].idle), (18, 3));
        for line in [
            "cpu0 1 2 3",
            "cpu0 -1 0 1 2",
            "cpu2 1 2 3 4",
            "cpu0 18446744073709551615 1 2 3",
        ] {
            assert!(processors(line).is_none());
        }
    }

    #[test]
    fn only_count_private_resident_pages_when_the_rollup_is_available() {
        let info = "MemTotal: 100 kB\nMemFree: 5 kB\nMemAvailable: 40 kB";
        let usage = memory(
            info,
            Some("Private_Clean: 14 kB\nShared_Clean: 24 kB\nPrivate_Dirty: 18 kB"),
        )
        .unwrap();
        assert_eq!((usage.total, usage.available), (102400, 40960));
        assert_eq!(usage.process_resident, Some(32768));
        for rollup in [
            None,
            Some("Private_Clean: 4 kB"),
            Some("Private_Clean: 80 kB\nPrivate_Dirty: 4 kB"),
        ] {
            assert_eq!(memory(info, rollup).unwrap().process_resident, None);
        }
        assert!(memory("MemTotal: 1 kB\nMemAvailable: 2 kB", None).is_none());
    }
}
