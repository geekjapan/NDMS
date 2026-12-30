// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence},
};

use crate::{CompressorObserver, Processor};

pub(crate) mod clock;
pub(crate) mod cpu;
pub use clock::HeldMeterClock;
pub use cpu::{CpuReadback, CpuTimer, DeviceTelemetryMode, DeviceTelemetryPolicy};

/// Maximum supported scalar and history scope payload, in floats.
pub const EFFECT_SCOPE_CAPACITY: usize = 16 + 3 * 2048;

#[derive(Clone, Copy)]
pub enum ScopeLayout {
    GainOnly,
    Deferred,
    Fixed(usize),
    /// Readback for the Rust device editor. The public C scope remains empty.
    Desktop(usize),
    Truncated(usize),
    /// A legacy public prefix followed by editor-only readback.
    DesktopTail {
        size: usize,
        public: usize,
    },
    TruncatedWithMinimum {
        size: usize,
        minimum: usize,
    },
    Sections(&'static [usize]),
    CompleteHistory {
        header: usize,
        lengths: &'static [usize],
    },
    History {
        header: usize,
        lengths: &'static [usize],
    },
}

impl ScopeLayout {
    fn size(self) -> usize {
        match self {
            Self::GainOnly | Self::Deferred => 0,
            Self::Fixed(size) | Self::Desktop(size) | Self::Truncated(size) => size,
            Self::TruncatedWithMinimum { size, .. } | Self::DesktopTail { size, .. } => size,
            Self::Sections(sizes) => sizes.last().copied().unwrap_or_default(),
            Self::History { header, .. } | Self::CompleteHistory { header, .. } => header,
        }
    }

    fn readable(self, max: usize) -> usize {
        match self {
            Self::Truncated(size) => size.min(max),
            Self::DesktopTail { public, .. } => public.min(max),
            Self::TruncatedWithMinimum { size, minimum } if max >= minimum => size.min(max),
            Self::History { header, .. } => header.min(max),
            Self::CompleteHistory { header, .. } if header <= max => header,
            Self::Sections(sizes) => sizes
                .iter()
                .rev()
                .find(|&&size| size <= max)
                .copied()
                .unwrap_or_default(),
            Self::Fixed(size) if size <= max => size,
            _ => 0,
        }
    }
}

/// Playback state for a display window derived from the effect's existing LFO.
#[derive(Clone, Copy)]
pub struct LfoReadback {
    pub cycle: i64,
    pub epoch: u64,
    pub phase: f32,
    pub value: f32,
}

impl Default for LfoReadback {
    fn default() -> Self {
        Self {
            cycle: 0,
            epoch: 0,
            phase: -1.0,
            value: 0.0,
        }
    }
}

struct SharedScope {
    gain: AtomicU32,
    revision: AtomicUsize,
    cpu: Option<(usize, CpuReadback)>,
    layout: ScopeLayout,
    scope: Box<[AtomicU32]>,
    lfo: [AtomicU64; 3],
}

impl SharedScope {
    fn write_cpu(&self, output: &mut [f32]) {
        if let Some((index, cpu)) = &self.cpu
            && let Some(sample) = output.get_mut(*index)
        {
            *sample = cpu.read();
        }
    }
}

#[derive(Clone)]
enum Source {
    Compressor(CompressorObserver),
    Shared(Arc<SharedScope>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StrataStatus {
    pub take: usize,
    pub layers: usize,
    pub recording: bool,
    pub queued: bool,
    pub(crate) first_loop_tempo: u32,
}

impl StrataStatus {
    /// Tempo chosen at close of a first loop with Set tempo enabled.
    pub fn first_loop_bpm(self) -> Option<f64> {
        (self.first_loop_tempo > 0 && self.layers > 0)
            .then(|| f64::from(self.first_loop_tempo) / 100.0)
    }
}

#[derive(Clone)]
struct Meters(Source, Option<LayerWaves>);

#[derive(Clone)]
pub struct EffectObserver(Meters, Arc<Connection>);

struct Connection {
    state: AtomicU8,
    heard: AtomicBool,
    previous: OnceLock<EffectObserver>,
    /// The meters of the effect that plays on in place of the one prepared with this handle.
    running: OnceLock<Meters>,
}

const LIVE: u8 = 0;
/// The device has not run yet. Its predecessor may still be playing.
const WAITING: u8 = 1;
/// Another observer went on with the running device.
const RETIRED: u8 = 2;
/// The meters moved to a newer observer and this handle ended with its graph.
const DISCONNECTED: u8 = 3;

impl EffectObserver {
    fn new(source: Source, layers: Option<LayerWaves>) -> Self {
        let connection = Connection {
            state: AtomicU8::new(LIVE),
            heard: AtomicBool::new(false),
            previous: OnceLock::new(),
            running: OnceLock::new(),
        };
        Self(Meters(source, layers), Arc::new(connection))
    }

    /// A reading that was taken once and does not change.
    pub(crate) fn taken(scope: &[f32]) -> Self {
        let shared = SharedScope {
            gain: AtomicU32::new(0),
            revision: AtomicUsize::new(0),
            cpu: None,
            layout: ScopeLayout::Fixed(scope.len()),
            scope: scope.iter().map(|v| AtomicU32::new(v.to_bits())).collect(),
            lfo: [const { AtomicU64::new(0) }; 3],
        };
        let observer = Self::new(Source::Shared(Arc::new(shared)), None);
        observer.1.heard.store(true, Ordering::Relaxed);
        observer
    }

    fn meters(&self) -> &Meters {
        self.1.running.get().unwrap_or(&self.0)
    }

    fn state(&self) -> u8 {
        self.1.state.load(Ordering::Relaxed)
    }

    /// Read the observer of the graph before until this device runs, and after that if the
    /// device plays on with its own display history. Call it on the control thread, before the
    /// new graph is published.
    pub fn follow(&self, previous: &Self) {
        let previous = match previous.state() {
            RETIRED => previous.connected().unwrap_or(previous),
            _ => previous,
        };
        if !Arc::ptr_eq(&self.1, &previous.1) && self.1.previous.set(previous.clone()).is_ok() {
            self.1.state.store(WAITING, Ordering::Relaxed);
        }
    }

    /// The observer that the running device writes to.
    fn connected(&self) -> Option<&Self> {
        let mut observer = self;
        loop {
            match observer.state() {
                LIVE => return Some(observer),
                WAITING | RETIRED => observer = observer.1.previous.get()?,
                _ => return None,
            }
        }
    }

    /// Whether the effect has processed a block since it was prepared.
    pub fn has_heard(&self) -> bool {
        self.connected()
            .is_some_and(|observer| observer.1.heard.load(Ordering::Relaxed))
    }

    /// Whether both handles read the same prepared effect, rather than a rebuilt one.
    pub fn same_source(&self, other: &Self) -> bool {
        let a = self.connected().unwrap_or(self);
        let b = other.connected().unwrap_or(other);
        match (&a.meters().0, &b.meters().0) {
            (Source::Shared(a), Source::Shared(b)) => Arc::ptr_eq(a, b),
            _ => Arc::ptr_eq(&a.1, &b.1),
        }
    }

    pub fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        match &self.meters().0 {
            Source::Compressor(observer) => observer.bind_device_telemetry(policy),
            Source::Shared(shared) => {
                if let Some((_, cpu)) = &shared.cpu {
                    cpu.bind(policy);
                }
            }
        }
    }

    pub fn gain_reduction_db(&self) -> f32 {
        let Some(observer) = self.connected() else {
            return 0.0;
        };
        match &observer.meters().0 {
            Source::Compressor(observer) => observer.gain_reduction_db(),
            Source::Shared(shared) => f32::from_bits(shared.gain.load(Ordering::Relaxed)),
        }
    }

    pub fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.read_layer_window(layer, output, LayerWindow::Latest)
    }

    /// Copy one completed Strata layer in loop order, before mixer gain and mute.
    /// Allocates the returned PCM. Call outside the audio callback.
    pub fn read_strata_layer(&self, index: usize) -> Option<(u32, Vec<crate::Frame>)> {
        let LayerSource::Strata(shared) = &self.connected()?.meters().1.as_ref()?.0 else {
            return None;
        };
        shared.live().audio(index)
    }

    /// Whether this reads a Strata, whose loops live in the observer itself.
    pub fn is_strata(&self) -> bool {
        matches!(
            self.connected().unwrap_or(self).meters().1,
            Some(LayerWaves(LayerSource::Strata(_)))
        )
    }

    /// Read completed commands and recording activity together, including after transport stops.
    pub fn strata_status(&self) -> Option<StrataStatus> {
        let LayerSource::Strata(shared) = &self.connected()?.meters().1.as_ref()?.0 else {
            return None;
        };
        shared.live().status()
    }

    /// Snapshot a closed Strata loop in the native v1 format, off the audio thread.
    pub fn read_strata_loop(&self, max_bytes: usize) -> Option<Vec<u8>> {
        let LayerSource::Strata(shared) = &self.connected()?.meters().1.as_ref()?.0 else {
            return None;
        };
        shared.live().state(Some(max_bytes))
    }

    /// Read the latest layer samples, excluding unwritten ring slots.
    pub fn read_recorded_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.read_layer_window(layer, output, LayerWindow::Recorded)
    }

    fn read_layer_window(&self, layer: i32, output: &mut [f32], window: LayerWindow) -> usize {
        let Some(observer) = self.connected() else {
            return 0;
        };
        let Meters(source, layers) = observer.meters();
        if let Source::Shared(scope) = source
            && matches!(
                scope.layout,
                ScopeLayout::History { .. } | ScopeLayout::CompleteHistory { .. }
            )
        {
            return 0;
        }
        if layer == -1
            && matches!(source, Source::Shared(scope) if matches!(scope.layout, ScopeLayout::Deferred))
        {
            return 0;
        }
        layers
            .as_ref()
            .map_or(0, |waves| waves.read_window(layer, output, window))
    }

    pub fn lfo_readback(&self) -> Option<LfoReadback> {
        let Source::Shared(shared) = &self.connected()?.meters().0 else {
            return None;
        };
        for _ in 0..5 {
            let revision = shared.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            let [cycle, epoch, position] = shared
                .lfo
                .each_ref()
                .map(|word| word.load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if revision == shared.revision.load(Ordering::Relaxed) {
                let phase = f32::from_bits(position as u32);
                return (phase >= 0.0).then_some(LfoReadback {
                    cycle: cycle as i64,
                    epoch,
                    phase,
                    value: f32::from_bits((position >> 32) as u32),
                });
            }
        }
        None
    }

    pub fn read_scope(&self, output: &mut [f32]) -> usize {
        self.read_scope_impl(output, false)
    }

    pub fn read_desktop_scope(&self, output: &mut [f32]) -> usize {
        self.read_scope_impl(output, true)
    }

    fn read_scope_impl(&self, output: &mut [f32], desktop: bool) -> usize {
        let Some(observer) = self.connected() else {
            return 0;
        };
        let Meters(source, layers) = observer.meters();
        let shared = match source {
            Source::Compressor(observer) => return observer.read(output),
            Source::Shared(shared) => shared,
        };
        if matches!(shared.layout, ScopeLayout::Deferred) {
            if let Some((_, cpu)) = &shared.cpu
                && !output.is_empty()
            {
                cpu.observe();
            }
            let count = layers
                .as_ref()
                .map_or(0, |readback| readback.read(-1, output));
            shared.write_cpu(&mut output[..count]);
            return count;
        }
        let count = match shared.layout {
            ScopeLayout::Desktop(size) if desktop && size <= output.len() => size,
            ScopeLayout::DesktopTail { size, .. } if desktop && size <= output.len() => size,
            layout => layout.readable(output.len()),
        };
        if count == 0 {
            return 0;
        }
        if let Some((_, cpu)) = &shared.cpu {
            cpu.observe();
        }
        for _ in 0..5 {
            let revision = shared.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            for (out, word) in output[..count].iter_mut().zip(&shared.scope[..count]) {
                *out = f32::from_bits(word.load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            if revision == shared.revision.load(Ordering::Relaxed) {
                shared.write_cpu(&mut output[..count]);
                let Some(waves) = layers else {
                    return count;
                };
                let lengths = match shared.layout {
                    ScopeLayout::History { lengths, .. } => lengths,
                    ScopeLayout::CompleteHistory { lengths, .. }
                        if output.len() - count >= lengths.iter().sum() =>
                    {
                        lengths
                    }
                    _ => return count,
                };
                let mut written = count;
                for (layer, length) in lengths.iter().enumerate() {
                    let amount = (*length).min(output.len() - written);
                    if amount == 0 {
                        break;
                    }
                    let received = waves.read_window(
                        layer as i32,
                        &mut output[written..][..amount],
                        LayerWindow::Oldest,
                    );
                    if received == 0 {
                        break;
                    }
                    written += received;
                }
                return written;
            }
        }
        0
    }
}

pub(crate) struct Observation {
    readback: EffectObserver,
    scratch: Box<[f32]>,
    cpu: Option<CpuTimer>,
}

impl Observation {
    pub(crate) fn attach(processor: &mut dyn Processor, rate: f64) -> Option<Self> {
        if let Some(compressor) = processor.enable_compressor_observation() {
            return Some(Self {
                readback: EffectObserver::new(Source::Compressor(compressor), None),
                scratch: Box::default(),
                cpu: None,
            });
        }
        let layout = processor.scope_layout()?;
        let len = layout.size();
        let cpu_index = processor.scope_cpu_index();
        processor.enable_scope_sampling();
        let mut snapshot = Self {
            readback: EffectObserver::new(
                Source::Shared(Arc::new(SharedScope {
                    gain: AtomicU32::new(0),
                    revision: AtomicUsize::new(0),
                    cpu: cpu_index.map(|index| (index, CpuReadback::default())),
                    layout,
                    scope: (0..len).map(|_| AtomicU32::new(0)).collect(),
                    lfo: [0, 0, u64::from((-1.0_f32).to_bits())].map(AtomicU64::new),
                })),
                processor.observed_layers(),
            ),
            scratch: vec![0.0; len].into_boxed_slice(),
            cpu: cpu_index.map(|_| CpuTimer::new(rate)),
        };
        snapshot.update(processor);
        Some(snapshot)
    }

    pub(crate) fn readback(&self) -> &EffectObserver {
        &self.readback
    }

    pub(crate) fn disconnect(&self) {
        self.readback.1.state.store(RETIRED, Ordering::Relaxed);
    }

    /// Go on with the meters of `running`, whose effect plays on in this graph. Its own readers
    /// end with their graph. Real-time safe.
    pub(crate) fn take_over(&mut self, running: &mut Self) {
        let source = running.readback.connected().unwrap_or(&running.readback);
        let _ = (self.readback.1.running).set(source.meters().clone());
        if running.readback.has_heard() {
            self.readback.1.heard.store(true, Ordering::Relaxed);
        }
        if self.readback.state() == WAITING {
            self.readback.1.state.store(LIVE, Ordering::Relaxed);
        }
        running
            .readback
            .1
            .state
            .store(DISCONNECTED, Ordering::Relaxed);
        std::mem::swap(&mut self.scratch, &mut running.scratch);
        std::mem::swap(&mut self.cpu, &mut running.cpu);
    }

    pub(crate) fn tracks_processor(&self) -> bool {
        let Meters(source, layers) = self.readback.meters();
        matches!(source, Source::Compressor(_)) || layers.is_some()
    }

    pub(crate) fn begin(&mut self, frames: usize) {
        if self.readback.state() == WAITING {
            self.readback.1.state.store(LIVE, Ordering::Relaxed);
        }
        self.readback.1.heard.store(true, Ordering::Relaxed);
        if let (Some(timer), Source::Shared(shared)) = (&mut self.cpu, &self.readback.meters().0)
            && let Some((_, cpu)) = &shared.cpu
        {
            timer.begin(cpu, frames);
        }
    }

    pub(crate) fn reset(&mut self) {
        if let (Some(timer), Source::Shared(shared)) = (&mut self.cpu, &self.readback.meters().0)
            && let Some((_, cpu)) = &shared.cpu
        {
            timer.reset(cpu);
        }
    }

    pub(crate) fn update(&mut self, processor: &dyn Processor) {
        let Source::Shared(shared) = &self.readback.meters().0 else {
            return;
        };
        shared
            .gain
            .store(processor.observed_gain().to_bits(), Ordering::Relaxed);
        if let (Some(timer), Some((_, cpu))) = (&self.cpu, &shared.cpu) {
            timer.finish(cpu);
        }
        if self.scratch.is_empty() {
            return;
        }
        processor.observed_scope(&mut self.scratch);
        shared.revision.fetch_add(1, Ordering::AcqRel);
        for (destination, sample) in shared.scope.iter().zip(&self.scratch) {
            destination.store(sample.to_bits(), Ordering::Relaxed);
        }
        if let Some(lfo) = processor.observed_lfo() {
            let position = u64::from(lfo.value.to_bits()) << 32 | u64::from(lfo.phase.to_bits());
            for (word, value) in shared
                .lfo
                .iter()
                .zip([lfo.cycle as u64, lfo.epoch, position])
            {
                word.store(value, Ordering::Relaxed);
            }
        }
        shared.revision.fetch_add(1, Ordering::Release);
    }
}

struct LayerRing {
    samples: Box<[AtomicU32]>,
    cursor: AtomicUsize,
}

struct WaveState {
    revision: AtomicUsize,
    layers: Box<[LayerRing]>,
}

/// Shared readback of the device's most recent layer waveform samples.
#[derive(Clone)]
pub struct LayerWaves(LayerSource);

type StaticLayerRead = dyn Fn(i32, &mut [f32]) -> usize + Send + Sync;

#[derive(Clone)]
enum LayerSource {
    Ring(Arc<WaveState>),
    Static(Arc<StaticLayerRead>),
    Strata(Arc<crate::spectral::StrataReadback>),
}

#[derive(Clone, Copy)]
enum LayerWindow {
    Latest,
    Oldest,
    Recorded,
}

impl LayerWaves {
    pub(crate) fn from_strata(state: Arc<crate::spectral::StrataReadback>) -> Self {
        Self(LayerSource::Strata(state))
    }

    pub(crate) fn from_static(
        read: impl Fn(i32, &mut [f32]) -> usize + Send + Sync + 'static,
    ) -> Self {
        Self(LayerSource::Static(Arc::new(read)))
    }

    pub fn read(&self, layer: i32, output: &mut [f32]) -> usize {
        self.read_window(layer, output, LayerWindow::Latest)
    }

    pub(crate) fn read_aligned(&self, output: &mut [Vec<f32>]) -> Option<usize> {
        let LayerSource::Ring(state) = &self.0 else {
            return None;
        };
        if state.layers.len() != output.len() || output.is_empty() {
            return None;
        }
        for _ in 0..5 {
            let revision = state.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            let end = state.layers[0].cursor.load(Ordering::Relaxed);
            for (layer, output) in state.layers.iter().zip(&mut *output) {
                if end != layer.cursor.load(Ordering::Relaxed) || output.len() > layer.samples.len()
                {
                    return None;
                }
                let len = layer.samples.len();
                let start = (end % len + len - output.len()) % len;
                for (index, sample) in output.iter_mut().enumerate() {
                    *sample = f32::from_bits(
                        layer.samples[(start + index) % len].load(Ordering::Relaxed),
                    );
                }
            }
            fence(Ordering::Acquire);
            if revision == state.revision.load(Ordering::Relaxed) {
                return Some(end);
            }
        }
        None
    }

    fn read_window(&self, layer: i32, output: &mut [f32], window: LayerWindow) -> usize {
        let state = match &self.0 {
            LayerSource::Ring(state) => state,
            LayerSource::Static(read) => return read(layer, output),
            LayerSource::Strata(state) => return state.live().wave(layer, output),
        };
        let Some(ring) = state.layers.get(layer as usize) else {
            return 0;
        };
        let size = ring.samples.len();
        let requested = size.min(output.len());
        for _ in 0..5 {
            let revision = state.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            let end = ring.cursor.load(Ordering::Relaxed);
            let (count, lookback) = match window {
                LayerWindow::Latest => (requested, requested),
                LayerWindow::Oldest => (requested, size),
                LayerWindow::Recorded => {
                    let count = requested.min(end);
                    (count, count)
                }
            };
            let start = (end % size + size - lookback) % size;
            for (index, sample) in output[..count].iter_mut().enumerate() {
                *sample =
                    f32::from_bits(ring.samples[(start + index) % size].load(Ordering::Relaxed));
            }
            fence(Ordering::Acquire);
            if revision == state.revision.load(Ordering::Relaxed) {
                return count;
            }
        }
        0
    }
}

pub(crate) struct WaveWriter<const LAYERS: usize> {
    shared: Arc<WaveState>,
    cursors: [usize; LAYERS],
}

impl<const LAYERS: usize> WaveWriter<LAYERS> {
    pub(crate) fn new(lengths: [usize; LAYERS]) -> Self {
        assert!(lengths.iter().all(|&n| n > 0));
        Self {
            shared: Arc::new(WaveState {
                revision: AtomicUsize::new(0),
                layers: lengths
                    .into_iter()
                    .map(|size| LayerRing {
                        samples: (0..size).map(|_| AtomicU32::new(0)).collect(),
                        cursor: AtomicUsize::new(0),
                    })
                    .collect(),
            }),
            cursors: [0; LAYERS],
        }
    }

    pub(crate) fn readback(&self) -> LayerWaves {
        LayerWaves(LayerSource::Ring(self.shared.clone()))
    }

    pub(crate) fn begin(&mut self) {
        self.shared.revision.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn push(&mut self, layer: usize, sample: f32) {
        let ring = &self.shared.layers[layer];
        let cursor = &mut self.cursors[layer];
        ring.samples[*cursor % ring.samples.len()].store(sample.to_bits(), Ordering::Relaxed);
        *cursor = cursor.wrapping_add(1);
    }

    pub(crate) fn push_repeated(&mut self, layer: usize, sample: f32, mut count: usize) {
        let slots = &self.shared.layers[layer].samples;
        let cursor = &mut self.cursors[layer];
        while count != 0 {
            let start = *cursor % slots.len();
            let len = count
                .min(slots.len() - start)
                .min((usize::MAX - *cursor).saturating_add(1));
            for slot in &slots[start..start + len] {
                slot.store(sample.to_bits(), Ordering::Relaxed);
            }
            *cursor = cursor.wrapping_add(len);
            count -= len;
        }
    }

    pub(crate) fn end(&mut self) {
        for (layer, cursor) in self.shared.layers.iter().zip(self.cursors) {
            layer.cursor.store(cursor, Ordering::Relaxed);
        }
        self.shared.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn fill(&mut self, values: [f32; LAYERS]) {
        self.begin();
        self.cursors = [0; LAYERS];
        for (layer, value) in self.shared.layers.iter().zip(values) {
            for sample in &layer.samples {
                sample.store(value.to_bits(), Ordering::Relaxed);
            }
        }
        self.end();
    }

    pub(crate) fn reset(&mut self) {
        self.fill([0.0; LAYERS]);
    }
}

#[cfg(test)]
mod tests {
    use crate::{Effect, ProcessContext};

    #[test]
    fn recorded_layer_reads_exclude_padding_and_follow_ring_reset() {
        let mut effect =
            Effect::prepare(&serde_json::json!({"builtinKind":21}), 48_000, 2048).unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut samples = [1.0; 6];
        assert_eq!(observer.read_recorded_layer_wave(0, &mut samples), 0);
        assert_eq!(samples, [1.0; 6]);
        assert_eq!(observer.read_layer_wave(0, &mut samples), 6);
        assert_eq!(samples, [0.0; 6]);

        let context = ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        effect.process(&mut [[0.2; 2], [0.5; 2], [0.0; 2]], context);
        assert_eq!(observer.read_recorded_layer_wave(0, &mut samples), 3);
        assert_eq!(samples, [0.2, 0.5, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(observer.read_layer_wave(0, &mut samples), 6);
        assert_eq!(samples, [0.0, 0.0, 0.0, 0.2, 0.5, 0.0]);

        effect.process(
            &mut [[0.3; 2]; 2048],
            ProcessContext {
                start_frame: 3,
                ..context
            },
        );
        assert_eq!(observer.read_recorded_layer_wave(0, &mut samples), 6);
        assert_eq!(samples, [0.3; 6]);
        effect.reset();
        assert_eq!(observer.read_recorded_layer_wave(0, &mut samples), 0);
        assert_eq!(observer.read_recorded_layer_wave(-1, &mut samples), 0);
        assert_eq!(observer.read_layer_wave(0, &mut samples), 6);
        assert_eq!(samples, [0.0; 6]);
    }
}
