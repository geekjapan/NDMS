// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Chamber.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    ptr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{
            AtomicBool, AtomicPtr, AtomicU64,
            Ordering::{AcqRel, Acquire, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};

use super::{ChamberWaves, EffectError, Frame, Fused, build, ir, kernel::Kernel};

const CROSSFADE: usize = 1536;
const RAMP: usize = 1024;

// Each prepared graph owns its worker, sample rate and decoded user IR.
// The other nine fields fit in one atomic snapshot (4 x 12 + 5 + 2 + 3 bits).
pub(super) fn signature(p: &[f32; 46]) -> u64 {
    let quantize = |index: usize, scale: f32| (p[index] * scale).round() as u64;
    let mut key = quantize(6, 16.0) | quantize(42, 2.0) << 5;
    for index in [13, 14, 44] {
        key = key << 1 | u64::from(p[index] >= 0.5);
    }
    for index in 7..=10 {
        key = key << 12 | quantize(index, 4000.0);
    }
    key
}

fn parameters(mut key: u64) -> [f32; 46] {
    let mut p = [0.0; 46];
    for index in (7..=10).rev() {
        p[index] = (key & 4095) as f32 / 4000.0;
        key >>= 12;
    }
    for index in [44, 14, 13] {
        p[index] = (key & 1) as f32;
        key >>= 1;
    }
    p[6] = (key & 31) as f32 / 16.0;
    p[42] = (key >> 5) as f32 / 2.0;
    p
}

pub(super) struct Prepared {
    pub kernel: Kernel,
    pub waves: Arc<ChamberWaves>,
    pub key: u64,
}

#[derive(Default)]
struct Slot(AtomicPtr<Prepared>);

impl Slot {
    fn empty(&self) -> bool {
        self.0.load(Acquire).is_null()
    }

    // Producers serialize publication. Each swap transfers a box to one reader.
    fn publish(&self, value: Box<Prepared>) {
        debug_assert!(self.empty());
        self.0.store(Box::into_raw(value), Release);
    }

    fn take(&self) -> Option<Box<Prepared>> {
        let raw = self.0.swap(ptr::null_mut(), AcqRel);
        // SAFETY: only publish stores non-null pointers, and the exchange
        // transfers sole ownership to this call before the box is dereferenced.
        (!raw.is_null()).then(|| unsafe { Box::from_raw(raw) })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        drop(self.take());
    }
}

struct Shared {
    requested: AtomicU64,
    installed: AtomicU64,
    failed: AtomicU64,
    ready: Slot,
    retired: [Slot; 4],
    stop: AtomicBool,
    // The live callback only consumes ready. Offline rendering can also build.
    builder: Mutex<()>,
    // Only the builder and GUI acquire this lock. The render thread publishes
    // the selection by storing the installed key.
    waves: RwLock<[(u64, Arc<ChamberWaves>); 2]>,
}

impl Shared {
    fn run(&self, rate: f64, user: Option<Arc<ir::Source>>) {
        let mut earliest = Instant::now();
        while !self.stop.load(Acquire) {
            thread::park_timeout(Duration::from_millis(10));
            self.drain_retired();
            let key = self.requested.load(Acquire);
            if self.stop.load(Acquire)
                || key == self.installed.load(Acquire)
                || key == self.failed.load(Acquire)
                || !self.ready.empty()
                || Instant::now() < earliest
            {
                continue;
            }
            self.rebuild(rate, user.clone(), false);
            earliest = Instant::now() + Duration::from_millis(25);
        }
        drop(self.ready.take());
        self.drain_retired();
    }

    fn rebuild(&self, rate: f64, user: Option<Arc<ir::Source>>, offline: bool) {
        let _builder = self.builder.lock().unwrap();
        let key = self.requested.load(Acquire);
        if key == self.installed.load(Acquire) || key == self.failed.load(Acquire) {
            return;
        }
        if offline {
            // The offline caller also owns the consumer. Reuse only an exact match.
            if let Some(next) = self.ready.take()
                && next.key == key
            {
                self.ready.publish(next);
                return;
            }
        } else if !self.ready.empty() {
            return;
        }
        let Ok(next) = build(&parameters(key), rate, user) else {
            self.failed.store(key, Release);
            return;
        };
        let mut waves = self.waves.write().unwrap();
        if waves[1].0 == self.installed.load(Acquire) {
            waves.swap(0, 1);
        }
        waves[1] = (key, next.waves.clone());
        self.ready.publish(next);
    }

    fn drain_retired(&self) {
        for slot in &self.retired {
            drop(slot.take());
        }
    }

    fn retire(&self, old: Box<Prepared>) {
        // Before accepting a build all slots must be free. At most the new
        // build and three old kernels can be retired before the next acceptance.
        self.retired
            .iter()
            .find(|slot| slot.empty())
            .unwrap()
            .publish(old);
    }
}

pub(super) struct Convolution {
    pub current: Box<Prepared>,
    // A graph edit needs one extra box to move the outgoing kernel without
    // allocating. The outgoing graph is retired on the control thread.
    spare: Option<Box<Prepared>>,
    queued: Option<Box<Prepared>>,
    shared: Arc<Shared>,
    worker: thread::JoinHandle<()>,
    morph: Option<Box<Prepared>>,
    fade: Option<Box<Prepared>>,
    ramp: Option<Box<Prepared>>,
    morph_pos: isize,
    ramp_pos: usize,
}

impl Drop for Convolution {
    fn drop(&mut self) {
        self.shared.stop.store(true, Release);
        // Detach on graph disposal. The worker owns its source and an Arc to
        // Shared until it has finished the current build and drained the slots.
        self.worker.thread().unpark();
    }
}

impl Convolution {
    pub fn new(
        p: &[f32; 46],
        rate: f64,
        user: Option<Arc<ir::Source>>,
    ) -> Result<Self, EffectError> {
        let current = build(p, rate, user.clone())?;
        let key = current.key;
        let shared = Arc::new(Shared {
            requested: AtomicU64::new(key),
            installed: AtomicU64::new(key),
            failed: AtomicU64::new(u64::MAX),
            ready: Slot::default(),
            retired: Default::default(),
            stop: AtomicBool::new(false),
            builder: Mutex::new(()),
            waves: RwLock::new(std::array::from_fn(|_| (key, current.waves.clone()))),
        });
        let builder = shared.clone();
        let worker = thread::Builder::new()
            .name("ndms-chamber".into())
            .spawn(move || builder.run(rate, user))
            .map_err(|e| EffectError::Invalid(format!("Chamber IR worker: {e}")))?;
        Ok(Self {
            spare: Some(Box::new(Prepared {
                kernel: Kernel::default(),
                waves: current.waves.clone(),
                key,
            })),
            queued: None,
            current,
            shared,
            worker,
            morph: None,
            fade: None,
            ramp: None,
            morph_pos: 0,
            ramp_pos: 0,
        })
    }

    pub fn can_accept_graph(&self) -> bool {
        self.spare.is_some() && self.count() == 1 && self.shared.retired.iter().all(Slot::empty)
    }

    pub fn continue_from(&mut self, old: &mut Self) {
        self.morph = old.morph.take();
        self.fade = old.fade.take();
        self.ramp = old.ramp.take();
        self.morph_pos = old.morph_pos;
        self.ramp_pos = old.ramp_pos;
        let audio = |ir: &Prepared| ir.waves.user_ir.as_ref().map(|source| source.fingerprint);
        if self.current.key == old.current.key
            && (self.current.waves.choice < 16 || audio(&self.current) == audio(&old.current))
        {
            std::mem::swap(&mut self.current.kernel, &mut old.current.kernel);
            return;
        }
        let running = std::mem::replace(&mut old.current, self.spare.take().unwrap());
        let next = std::mem::replace(&mut self.current, running);
        if self.morph.is_some() {
            // A second edit replaces only the pending destination. Both audible
            // histories are needed until the current crossfade finishes.
            self.queued = Some(next);
        } else {
            self.transition(next);
        }
    }

    pub fn selected(&self) -> &Prepared {
        self.queued.as_deref().unwrap_or(&self.current)
    }

    pub fn layers(&self) -> crate::LayerWaves {
        let shared = self.shared.clone();
        crate::LayerWaves::from_static(move |layer, output| {
            if layer == 3 {
                return 0;
            }
            let waves = shared.waves.read().unwrap();
            let index = usize::from(waves[1].0 == shared.installed.load(Acquire));
            let selected = waves[index].1.clone();
            drop(waves);
            selected.read(layer, output)
        })
    }

    pub fn request(&self, p: &[f32; 46]) {
        self.shared.requested.store(signature(p), Release);
    }

    pub fn pending(&self) -> bool {
        let key = self.shared.requested.load(Acquire);
        self.queued.is_some() || key != self.current.key && key != self.shared.failed.load(Acquire)
    }

    pub fn wait_for_build(&self) {
        while self.pending() && self.queued.is_none() && self.shared.ready.empty() {
            assert!(!self.worker.is_finished(), "the IR worker ended");
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn prepare_offline_span(&mut self, rate: f64, span: &mut usize) {
        if !self.pending() {
            return;
        }
        if self.morph.is_some() {
            *span = (*span).min((CROSSFADE as isize - self.morph_pos) as usize);
        } else {
            self.shared.drain_retired();
            self.shared
                .rebuild(rate, self.current.waves.user_ir.clone(), true);
        }
    }

    pub fn install(&mut self, active: bool) -> bool {
        if self.morph.is_some()
            || self.shared.ready.empty()
            || !self.shared.retired.iter().all(Slot::empty)
        {
            return false;
        }
        let Some(next) = self.shared.ready.take() else {
            return false;
        };
        // A moving lane can advance many times during one build. Use the completed
        // step unless the edit was cancelled or this kernel is already installed.
        if next.key == self.current.key || !self.pending() {
            self.shared.retire(next);
            return false;
        }
        if !active {
            self.reset();
            self.shared
                .retire(std::mem::replace(&mut self.current, next));
        } else {
            self.transition(next);
        }
        self.shared.installed.store(self.current.key, Release);
        true
    }

    fn transition(&mut self, mut next: Box<Prepared>) {
        if let Some(warmup) = next.kernel.transplant(&mut self.current.kernel) {
            self.morph_pos = -(warmup as isize);
            self.morph = Some(std::mem::replace(&mut self.current, next));
        } else {
            if let Some(old) = self.ramp.take() {
                self.shared.retire(old);
            }
            self.ramp = self.fade.take();
            self.ramp_pos = 0;
            self.fade = Some(std::mem::replace(&mut self.current, next));
        }
    }

    fn retire_morph(&mut self) {
        if let Some(mut old) = self.morph.take() {
            self.current.kernel.finish_morph(&mut old.kernel);
            self.shared.retire(old);
        }
    }

    pub fn reset(&mut self) {
        self.retire_morph();
        if let Some(next) = self.queued.take() {
            self.shared
                .retire(std::mem::replace(&mut self.current, next));
        }
        self.current.kernel.reset();
        for tail in [&mut self.fade, &mut self.ramp] {
            if let Some(old) = tail.take() {
                self.shared.retire(old);
            }
        }
    }

    pub fn tail_frames(&self) -> usize {
        // The transport may stop rendering at this bound. A shorter replacement
        // must leave enough time for any still-audible response from the old IR.
        let mut length = self.current.kernel.length + self.current.kernel.latency;
        if let Some(next) = &self.queued {
            // A stop before the current crossfade completes takes this budget
            // once. A longer queued IR will also inherit the preceding input.
            length = length.max(next.kernel.length + next.kernel.latency);
        }
        if let Some(old) = &self.fade {
            length = length.max(old.kernel.remaining);
        }
        if let Some(old) = &self.ramp {
            length = length.max(old.kernel.remaining.min(RAMP - self.ramp_pos));
        }
        if let Some(old) = &self.morph {
            let crossfade_left = (CROSSFADE as isize - self.morph_pos) as usize;
            length = length.max(old.kernel.remaining.min(crossfade_left));
        }
        length
    }

    pub fn count(&self) -> usize {
        1 + usize::from(self.morph.is_some())
            + usize::from(self.fade.is_some())
            + usize::from(self.ramp.is_some())
    }

    pub fn tick(&mut self, input: Frame) -> Frame {
        let mut out = if let Some(old) = &mut self.morph {
            let (current, previous) = self.current.kernel.tick_morph(input, &mut old.kernel);
            let phase = self.morph_pos.max(0) as f32 / CROSSFADE as f32;
            let (new_gain, old_gain) = (phase * std::f32::consts::FRAC_PI_2).sin_cos();
            self.morph_pos += 1;
            if self.morph_pos >= CROSSFADE as isize {
                self.retire_morph();
            }
            std::array::from_fn(|i| current[i].fma(new_gain, previous[i] * old_gain))
        } else {
            self.current.kernel.tick(input)
        };
        if let Some(old) = &mut self.fade {
            let previous = old.kernel.tick([0.0; 2]);
            out = std::array::from_fn(|i| out[i] + previous[i]);
            if old.kernel.remaining == 0 {
                self.shared.retire(self.fade.take().unwrap());
            }
        }
        if let Some(old) = &mut self.ramp {
            let previous = old.kernel.tick([0.0; 2]);
            let gain = 1.0 - self.ramp_pos as f32 / RAMP as f32;
            out = std::array::from_fn(|i| previous[i].fma(gain, out[i]));
            self.ramp_pos += 1;
            if self.ramp_pos >= RAMP {
                self.shared.retire(self.ramp.take().unwrap());
            }
        }
        if self.morph.is_none()
            && let Some(next) = self.queued.take()
        {
            self.transition(next);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_chamber_stays_schedulable_until_the_ir_is_installed() {
        let mut effect =
            crate::Effect::prepare(&serde_json::json!({"builtinKind":20}), 48_000, 128).unwrap();
        let processor = effect.processor.as_deref().unwrap() as &dyn std::any::Any;
        let chamber = processor.downcast_ref::<super::super::Chamber>().unwrap();
        let shared = chamber.convolution.shared.clone();
        let context = crate::ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: false,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        let builder = shared.builder.lock().unwrap();
        effect.set_parameter(6, 0.375);
        for _ in 0..750 {
            effect.process(&mut [[0.0; 2]; 128], context);
            assert!(!effect.is_idle(), "the builder still has the requested IR");
        }
        assert!(effect.has_pending_update());
        drop(builder);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !effect.is_idle() {
            assert!(Instant::now() < deadline, "the silent insert never slept");
            effect.process(&mut [[0.0; 2]; 128], context);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(!effect.has_pending_update());
        assert_eq!(
            shared.installed.load(Acquire),
            shared.requested.load(Acquire)
        );
    }

    #[test]
    fn chamber_crossfade_matches_two_independent_histories_across_a_wrap() {
        let rate = 48_000.0;
        let mut rng = ir::Rng(317);
        let user = Some(Arc::new(ir::Source {
            fingerprint: 0,
            name: "test".into(),
            rate,
            channels: (0..4)
                .map(|_| (0..6144).map(|_| rng.unit() - 0.5).collect())
                .collect(),
        }));
        for (zero_latency, decay) in [(0.0, 1.0), (1.0, 1.0), (0.0, 0.5), (1.0, 0.5)] {
            let mut params = super::super::DEFAULTS;
            params[6] = 1.0;
            params[44] = zero_latency;
            let mut live = Convolution::new(&params, rate, user.clone()).unwrap();
            let mut old = build(&params, rate, user.clone()).unwrap().kernel;
            params[8] = decay;
            params[13] = 1.0;
            let mut new = build(&params, rate, user.clone()).unwrap().kernel;
            let mut input = || [rng.unit() - 0.5, rng.unit() - 0.5];
            for _ in 0..13_337 {
                let frame = input();
                live.tick(frame);
                old.tick(frame);
                new.tick(frame);
            }
            live.request(&params);
            let mut span = 6144;
            live.prepare_offline_span(rate, &mut span);
            assert_eq!(span, 6144);
            assert!(live.install(true));
            for i in 0..6144_usize {
                let frame = input();
                let a = old.tick(frame);
                let b = new.tick(frame);
                let expected = if i < 2048 {
                    a
                } else if i < 2048 + CROSSFADE {
                    let phase = (i - 2048) as f32 / CROSSFADE as f32;
                    let (wet, dry) = (phase * std::f32::consts::FRAC_PI_2).sin_cos();
                    // Chamber.cpp 303-307 adds the new kernel to the faded old one.
                    std::array::from_fn(|ch| b[ch].fma(wet, a[ch] * dry))
                } else {
                    b
                };
                assert_eq!(live.tick(frame), expected, "sample {i}");
            }
        }
    }

    #[test]
    fn dropping_chamber_does_not_wait_for_waveform_publication() {
        let mut params = super::super::DEFAULTS;
        let convolution = Convolution::new(&params, 8_000.0, None).unwrap();
        let shared = convolution.shared.clone();
        let observer = shared.waves.read().unwrap();
        params[6] = 0.375;
        convolution.request(&params);
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.builder.try_lock().is_ok() {
            assert!(Instant::now() < deadline, "IR builder did not start");
            thread::sleep(Duration::from_millis(1));
        }
        let (done, wait) = std::sync::mpsc::channel();
        let control = thread::spawn(move || {
            drop(convolution);
            done.send(()).unwrap();
        });
        let result = wait.recv_timeout(Duration::from_secs(2));
        drop(observer);
        control.join().unwrap();
        result.expect("dropping the graph blocked on its IR builder");

        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&shared) != 1 {
            assert!(
                Instant::now() < deadline,
                "IR builder did not release the graph"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
}
