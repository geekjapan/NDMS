// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicUsize, Ordering, fence},
};
use std::time::Instant;

use crate::{CompressorObserver, Processor};

/// Maximum supported scalar and history scope payload, in floats.
pub const EFFECT_SCOPE_CAPACITY: usize = 16 + 3 * 2048;

#[derive(Clone, Copy)]
pub enum ScopeLayout {
    GainOnly,
    Fixed(usize),
    Truncated(usize),
    Sections(&'static [usize]),
    History {
        header: usize,
        lengths: &'static [usize],
    },
}

impl ScopeLayout {
    fn size(self) -> usize {
        match self {
            Self::GainOnly => 0,
            Self::Fixed(size) | Self::Truncated(size) => size,
            Self::Sections(sizes) => sizes.last().copied().unwrap_or_default(),
            Self::History { header, .. } => header,
        }
    }

    fn readable(self, max: usize) -> usize {
        match self {
            Self::Truncated(size) => size.min(max),
            Self::History { header, .. } => header.min(max),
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

struct SharedScope {
    gain: AtomicU32,
    revision: AtomicUsize,
    cpu_requests: AtomicU32,
    layout: ScopeLayout,
    scope: Box<[AtomicU32]>,
}

#[derive(Clone)]
enum Source {
    Compressor(CompressorObserver),
    Shared(Arc<SharedScope>),
}

#[derive(Clone)]
pub struct EffectObserver(Source, Option<LayerWaves>);

impl EffectObserver {
    pub fn gain_reduction_db(&self) -> f32 {
        match &self.0 {
            Source::Compressor(observer) => observer.gain_reduction_db(),
            Source::Shared(shared) => f32::from_bits(shared.gain.load(Ordering::Relaxed)),
        }
    }

    pub fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.1.as_ref().map_or(0, |waves| waves.read(layer, output))
    }

    pub fn read_scope(&self, output: &mut [f32]) -> usize {
        let shared = match &self.0 {
            Source::Compressor(observer) => return observer.read(output),
            Source::Shared(shared) => shared,
        };
        let count = shared.layout.readable(output.len());
        if count == 0 {
            return 0;
        }
        shared.cpu_requests.fetch_add(1, Ordering::Relaxed);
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
                let (ScopeLayout::History { lengths, .. }, Some(waves)) = (shared.layout, &self.1)
                else {
                    return count;
                };
                let mut written = count;
                for (layer, length) in lengths.iter().enumerate() {
                    let amount = (*length).min(output.len() - written);
                    if amount == 0 {
                        break;
                    }
                    let received =
                        waves.read_window(layer as i32, &mut output[written..][..amount], true);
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

struct CpuMeter {
    index: usize,
    rate: u32,
    request: u32,
    lease: usize,
    load: f32,
    clock: Option<Instant>,
    frames: usize,
}

pub(crate) struct Observation {
    readback: EffectObserver,
    scratch: Box<[f32]>,
    cpu: Option<CpuMeter>,
}

impl Observation {
    pub(crate) fn attach(processor: &mut dyn Processor, rate: u32) -> Option<Self> {
        if let Some(compressor) = processor.enable_compressor_observation() {
            return Some(Self {
                readback: EffectObserver(Source::Compressor(compressor), None),
                scratch: Box::default(),
                cpu: None,
            });
        }
        let layout = processor.scope_layout()?;
        let len = layout.size();
        processor.enable_scope_sampling();
        let mut snapshot = Self {
            readback: EffectObserver(
                Source::Shared(Arc::new(SharedScope {
                    gain: AtomicU32::new(0),
                    revision: AtomicUsize::new(0),
                    cpu_requests: AtomicU32::new(0),
                    layout,
                    scope: (0..len).map(|_| AtomicU32::new(0)).collect(),
                })),
                processor.observed_layers(),
            ),
            scratch: vec![0.0; len].into_boxed_slice(),
            cpu: processor.scope_cpu_index().map(|index| CpuMeter {
                index,
                rate,
                request: 0,
                lease: 0,
                load: 0.0,
                clock: None,
                frames: 0,
            }),
        };
        snapshot.update(processor);
        Some(snapshot)
    }

    pub(crate) fn readback(&self) -> &EffectObserver {
        &self.readback
    }

    pub(crate) fn begin(&mut self, frames: usize) {
        if let (Some(cpu), Source::Shared(shared)) = (&mut self.cpu, &self.readback.0) {
            let request = shared.cpu_requests.load(Ordering::Relaxed);
            if request != cpu.request {
                cpu.request = request;
                cpu.lease = (3 * cpu.rate as usize).clamp(4096, 4_800_000);
            }
            cpu.clock = (frames > 0 && cpu.lease > 0).then(Instant::now);
            cpu.frames = frames;
            cpu.lease = cpu.lease.saturating_sub(frames);
        }
    }

    pub(crate) fn reset(&mut self) {
        if let Some(cpu) = &mut self.cpu {
            cpu.lease = 0;
            cpu.load = 0.0;
            cpu.clock = None;
        }
    }

    pub(crate) fn update(&mut self, processor: &dyn Processor) {
        let Source::Shared(shared) = &self.readback.0 else {
            return;
        };
        shared
            .gain
            .store(processor.observed_gain().to_bits(), Ordering::Relaxed);
        if self.scratch.is_empty() {
            return;
        }
        if let Some(cpu) = &mut self.cpu {
            cpu.load = cpu.clock.take().map_or(0.0, |start| {
                let elapsed = start.elapsed().as_secs_f64();
                let current = (elapsed * f64::from(cpu.rate) / cpu.frames as f64) as f32;
                cpu.load + (current - cpu.load) * 0.1
            });
        }
        processor.observed_scope(&mut self.scratch);
        if let Some(cpu) = &self.cpu {
            self.scratch[cpu.index] = cpu.load;
        }
        shared.revision.fetch_add(1, Ordering::AcqRel);
        for (destination, sample) in shared.scope.iter().zip(&self.scratch) {
            destination.store(sample.to_bits(), Ordering::Relaxed);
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
}

impl LayerWaves {
    pub(crate) fn from_static(
        read: impl Fn(i32, &mut [f32]) -> usize + Send + Sync + 'static,
    ) -> Self {
        Self(LayerSource::Static(Arc::new(read)))
    }

    pub fn read(&self, layer: i32, output: &mut [f32]) -> usize {
        self.read_window(layer, output, false)
    }

    fn read_window(&self, layer: i32, output: &mut [f32], oldest: bool) -> usize {
        let state = match &self.0 {
            LayerSource::Ring(state) => state,
            LayerSource::Static(read) => return read(layer, output),
        };
        let Some(ring) = state.layers.get(layer as usize) else {
            return 0;
        };
        let size = ring.samples.len();
        let count = size.min(output.len());
        for _ in 0..5 {
            let revision = state.revision.load(Ordering::Acquire);
            if revision & 1 != 0 {
                continue;
            }
            let end = ring.cursor.load(Ordering::Relaxed);
            let start = end.wrapping_sub(if oldest { size } else { count });
            for (index, sample) in output[..count].iter_mut().enumerate() {
                *sample = f32::from_bits(
                    ring.samples[start.wrapping_add(index) & (size - 1)].load(Ordering::Relaxed),
                );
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
        assert!(lengths.iter().all(|n| n.is_power_of_two()));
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
        ring.samples[*cursor & (ring.samples.len() - 1)].store(sample.to_bits(), Ordering::Relaxed);
        *cursor = cursor.wrapping_add(1);
    }

    pub(crate) fn end(&mut self) {
        for (layer, cursor) in self.shared.layers.iter().zip(self.cursors) {
            layer.cursor.store(cursor, Ordering::Relaxed);
        }
        self.shared.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn reset(&mut self) {
        self.begin();
        self.cursors = [0; LAYERS];
        for layer in &self.shared.layers {
            for sample in &layer.samples {
                sample.store(0, Ordering::Relaxed);
            }
        }
        self.end();
    }
}
