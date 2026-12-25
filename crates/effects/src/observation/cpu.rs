// SPDX-License-Identifier: AGPL-3.0-only
// CPU timing and observation leases adapted from Nota's DeviceTelemetry.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceTelemetryMode {
    #[default]
    OnDemand = 0,
    AlwaysOff = 1,
    AlwaysOn = 2,
}

#[derive(Clone, Default)]
pub struct DeviceTelemetryPolicy(Arc<AtomicU64>);

impl DeviceTelemetryPolicy {
    pub fn mode(&self) -> DeviceTelemetryMode {
        decode(self.0.load(Relaxed)).0
    }

    pub fn set_mode(&self, mode: DeviceTelemetryMode) {
        // Changing to Off invalidates every device's published value, even when
        // the engine has no callback or turns timing back on before the next block.
        self.0
            .fetch_update(Relaxed, Relaxed, |previous| {
                let (_, epoch) = decode(previous);
                let epoch = epoch.wrapping_add(u32::from(mode == DeviceTelemetryMode::AlwaysOff));
                Some((u64::from(epoch) << 32) | u64::from(mode as u8))
            })
            .expect("the mode update always supplies a value");
    }
}

fn decode(word: u64) -> (DeviceTelemetryMode, u32) {
    let mode = match word as u8 {
        1 => DeviceTelemetryMode::AlwaysOff,
        2 => DeviceTelemetryMode::AlwaysOn,
        _ => DeviceTelemetryMode::OnDemand,
    };
    (mode, (word >> 32) as u32)
}

#[derive(Default)]
pub(crate) struct CpuReadback {
    policy: OnceLock<DeviceTelemetryPolicy>,
    requests: AtomicU32,
    measured: AtomicU64,
}

impl CpuReadback {
    pub(crate) fn bind(&self, policy: &DeviceTelemetryPolicy) {
        let _ = self.policy.get_or_init(|| policy.clone());
    }

    pub(crate) fn observe(&self) {
        self.requests.fetch_add(1, Relaxed);
    }

    pub(crate) fn read(&self) -> f32 {
        let (mode, epoch) = self.mode();
        if mode == DeviceTelemetryMode::AlwaysOff {
            return 0.0;
        }
        self.value(epoch)
    }

    fn mode(&self) -> (DeviceTelemetryMode, u32) {
        self.policy
            .get()
            .map_or_else(|| decode(0), |policy| decode(policy.0.load(Relaxed)))
    }

    fn value(&self, epoch: u32) -> f32 {
        let measured = self.measured.load(Relaxed);
        if (measured >> 32) as u32 == epoch {
            f32::from_bits(measured as u32)
        } else {
            0.0
        }
    }

    fn publish(&self, epoch: u32, value: f32) {
        self.measured.store(
            (u64::from(epoch) << 32) | u64::from(value.to_bits()),
            Relaxed,
        );
    }
}

pub(crate) struct CpuTimer {
    rate: f64,
    request: u32,
    lease: usize,
    clock: Option<Instant>,
    frames: usize,
    epoch: u32,
}

impl CpuTimer {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            rate,
            request: 0,
            lease: 0,
            clock: None,
            frames: 0,
            epoch: 0,
        }
    }

    pub(crate) fn begin(&mut self, readback: &CpuReadback, frames: usize) {
        self.clock = None;
        if frames == 0 {
            return;
        }
        let (mode, epoch) = readback.mode();
        let request = readback.requests.load(Relaxed);
        if request != self.request {
            self.request = request;
            self.lease = (3.0 * self.rate).clamp(4096.0, 4_800_000.0) as usize;
        }

        let active = match mode {
            DeviceTelemetryMode::OnDemand => self.lease > 0,
            DeviceTelemetryMode::AlwaysOn => true,
            DeviceTelemetryMode::AlwaysOff => false,
        };
        self.lease = self.lease.saturating_sub(frames);
        if active {
            self.frames = frames;
            self.epoch = epoch;
            self.clock = Some(Instant::now());
        } else if readback.value(epoch) != 0.0 {
            readback.publish(epoch, 0.0);
        }
    }

    pub(crate) fn finish(&self, readback: &CpuReadback) {
        if let Some(clock) = self.clock {
            let previous = readback.value(self.epoch);
            let load = (clock.elapsed().as_secs_f64() * self.rate / self.frames as f64) as f32;
            readback.publish(self.epoch, previous + 0.1 * (load - previous));
        }
    }

    pub(crate) fn reset(&mut self, readback: &CpuReadback) {
        self.lease = 0;
        self.clock = None;
        readback.publish(readback.mode().1, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    use serde_json::json;

    use super::{CpuReadback, CpuTimer, DeviceTelemetryMode, DeviceTelemetryPolicy};
    use crate::{Effect, ProcessContext};

    struct CountingAllocator;

    thread_local! {
        static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    fn count() {
        let _ = HEAP_OPS.try_with(|counter| {
            if let Some(ops) = counter.get() {
                counter.set(Some(ops + 1));
            }
        });
    }

    // SAFETY: Pointers and layouts are forwarded unchanged to the system allocator.
    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            count();
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[test]
    fn inactive_timing_avoids_the_clock_and_lease_expiry_discards_the_load() {
        let mut timer = CpuTimer::new(48_000.0);
        let readback = CpuReadback::default();
        let policy = DeviceTelemetryPolicy::default();
        readback.bind(&policy);

        timer.begin(&readback, 64);
        assert!(timer.clock.is_none());
        readback.observe();
        timer.begin(&readback, 144_000);
        assert!(timer.clock.is_some());
        readback.publish(0, 0.5);
        timer.begin(&readback, 64);
        assert!(timer.clock.is_none());
        assert_eq!(readback.read(), 0.0);

        policy.set_mode(DeviceTelemetryMode::AlwaysOn);
        timer.begin(&readback, 0);
        assert!(timer.clock.is_none());
        timer.begin(&readback, 64);
        assert!(timer.clock.is_some());
        readback.publish(0, 0.5);
        policy.set_mode(DeviceTelemetryMode::AlwaysOff);
        policy.set_mode(DeviceTelemetryMode::AlwaysOn);
        assert_eq!(readback.read(), 0.0);
        timer.finish(&readback);
        assert_eq!(readback.read(), 0.0);
    }

    #[test]
    fn real_effect_timing_and_reset_do_not_allocate_on_the_callback() {
        let policy = DeviceTelemetryPolicy::default();
        for (kind, index) in [(1, 11), (9, 20)] {
            let mut effect = Effect::prepare(&json!({"builtinKind": kind}), 48_000, 128).unwrap();
            let observer = effect.enable_observation().unwrap();
            observer.bind_device_telemetry(&policy);
            let mut input = [[0.04, -0.08]; 128];
            let context = ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                beats_per_bar: 4.0,
                sidechain: None,
            };

            for mode in [
                DeviceTelemetryMode::OnDemand,
                DeviceTelemetryMode::AlwaysOn,
                DeviceTelemetryMode::AlwaysOff,
            ] {
                policy.set_mode(mode);
                HEAP_OPS.set(Some(0));
                effect.process(&mut input, context);
                assert_eq!(HEAP_OPS.replace(None), Some(0));
                let mut scope = [0.0; 32];
                assert!(observer.read_scope(&mut scope) > index);
                if mode == DeviceTelemetryMode::AlwaysOn {
                    assert!(scope[index] > 0.0);
                } else {
                    assert_eq!(scope[index], 0.0);
                }
            }

            policy.set_mode(DeviceTelemetryMode::AlwaysOn);
            HEAP_OPS.set(Some(0));
            effect.reset();
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            let mut scope = [0.0; 32];
            assert!(observer.read_scope(&mut scope) > index);
            assert_eq!(scope[index], 0.0);
        }
    }
}
