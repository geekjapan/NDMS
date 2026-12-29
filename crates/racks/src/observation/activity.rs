// SPDX-License-Identifier: AGPL-3.0-only
// Device signal levels follow Nota RoutingInputActivity.h at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use ndms_effects::Frame;

use super::RackReadback;

/// The loudest sample of one audio callback. Another callback's stamp reads as silence.
#[derive(Default)]
pub struct BlockPeak(AtomicU64);

impl BlockPeak {
    pub fn observe(&self, block: u32, frames: &[Frame]) {
        let previous = self.read(block);
        let peak = frames
            .iter()
            .fold(previous, |peak, f| peak.max(f[0].abs()).max(f[1].abs()));
        let stamp = (u64::from(block) << 32) | u64::from(peak.to_bits());
        self.0.store(stamp, Release);
    }

    pub fn read(&self, block: u32) -> f32 {
        let stamp = self.0.load(Acquire);
        if block != 0 && (stamp >> 32) as u32 == block {
            f32::from_bits(stamp as u32)
        } else {
            0.0
        }
    }
}

/// A device on a rack chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainDevice {
    Midi(usize),
    Instrument,
    Audio(usize),
}

#[derive(Default)]
struct Meter {
    output: BlockPeak,
    key: BlockPeak,
    key_notes: AtomicU64,
}

struct ChainMeters {
    midi: Box<[AtomicU64]>,
    instrument: Meter,
    audio: Box<[Meter]>,
}

/// Levels of the devices on each chain, measured only in callbacks that carry a stamp.
pub(super) struct RackActivity {
    block: AtomicU32,
    chains: Box<[ChainMeters]>,
}

impl RackActivity {
    pub(super) fn new(chains: impl Iterator<Item = (usize, usize)>) -> Self {
        Self {
            block: AtomicU32::new(0),
            chains: chains
                .map(|(midi, audio)| ChainMeters {
                    midi: (0..midi).map(|_| AtomicU64::new(0)).collect(),
                    instrument: Meter::default(),
                    audio: (0..audio).map(|_| Meter::default()).collect(),
                })
                .collect(),
        }
    }

    fn meter(&self, chain: usize, device: ChainDevice) -> Option<&Meter> {
        let chain = self.chains.get(chain)?;
        match device {
            ChainDevice::Midi(_) => None,
            ChainDevice::Instrument => Some(&chain.instrument),
            ChainDevice::Audio(slot) => chain.audio.get(slot),
        }
    }
}

impl RackReadback {
    /// Measure the devices under `block` until the next call. Zero stops measuring.
    pub fn measure(&self, block: u32) {
        self.0.activity.block.store(block, Relaxed);
    }

    /// Peak behind a device in the callback stamped `block`.
    pub fn output_peak(&self, chain: usize, device: ChainDevice, block: u32) -> f32 {
        let meter = self.0.activity.meter(chain, device);
        meter.map_or(0.0, |meter| meter.output.read(block))
    }

    /// Peak of the detector signal that reached a device in the callback stamped `block`.
    pub fn key_peak(&self, chain: usize, device: ChainDevice, block: u32) -> f32 {
        let meter = self.0.activity.meter(chain, device);
        meter.map_or(0.0, |meter| meter.key.read(block))
    }

    /// Grows with every span of MIDI that leaves a chain's MIDI effect.
    pub fn midi_serial(&self, chain: usize, slot: usize) -> u64 {
        let chain = self.0.activity.chains.get(chain);
        let count = chain.and_then(|chain| chain.midi.get(slot));
        count.map_or(0, |count| count.load(Relaxed))
    }

    /// Grows with every span of MIDI that reaches a device's detector.
    pub fn key_serial(&self, chain: usize, device: ChainDevice) -> u64 {
        let meter = self.0.activity.meter(chain, device);
        meter.map_or(0, |meter| meter.key_notes.load(Relaxed))
    }

    pub fn midi_device_count(&self, chain: usize) -> usize {
        let chain = self.0.activity.chains.get(chain);
        chain.map_or(0, |chain| chain.midi.len())
    }

    pub fn audio_device_count(&self, chain: usize) -> usize {
        let chain = self.0.activity.chains.get(chain);
        chain.map_or(0, |chain| chain.audio.len())
    }

    pub fn chain_count(&self) -> usize {
        self.0.activity.chains.len()
    }

    fn measuring(&self) -> Option<u32> {
        Some(self.0.activity.block.load(Relaxed)).filter(|block| *block != 0)
    }

    pub(crate) fn output(&self, chain: usize, device: ChainDevice, frames: &[Frame]) {
        if let Some(block) = self.measuring()
            && let Some(meter) = self.0.activity.meter(chain, device)
        {
            meter.output.observe(block, frames);
        }
    }

    pub(crate) fn key(&self, chain: usize, device: ChainDevice, frames: &[Frame]) {
        if let Some(block) = self.measuring()
            && let Some(meter) = self.0.activity.meter(chain, device)
        {
            meter.key.observe(block, frames);
        }
    }

    pub(crate) fn midi_output(&self, chain: usize, slot: usize) {
        if self.measuring().is_some()
            && let Some(chain) = self.0.activity.chains.get(chain)
            && let Some(count) = chain.midi.get(slot)
        {
            count.fetch_add(1, Relaxed);
        }
    }

    /// Report MIDI that reached a device's detector in the current callback.
    pub fn midi_key(&self, chain: usize, device: ChainDevice) {
        if self.measuring().is_some()
            && let Some(meter) = self.0.activity.meter(chain, device)
        {
            meter.key_notes.fetch_add(1, Relaxed);
        }
    }
}
