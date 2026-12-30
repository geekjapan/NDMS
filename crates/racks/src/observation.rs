// SPDX-License-Identifier: AGPL-3.0-only

mod activity;
mod instrument;

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering::Relaxed},
};

use ndms_effects::{ActionSender, EffectObserver, Frame};
use ndms_instruments::{Instrument, MosaicReadback, PitchWheel};
use ndms_midi::MidiEvent;
use ndms_midi_effects::{MidiChain, MidiEffectObserver};

pub use activity::{BlockPeak, ChainDevice};

use activity::RackActivity;
use instrument::VoiceReadback;

type MidiObservers = Vec<Option<MidiEffectObserver>>;

pub(crate) type AudioObservation = (Option<EffectObserver>, Option<ActionSender>);
type EffectObservers = Vec<AudioObservation>;

/// Meters and editor controls for a prepared rack. Create before moving it to audio.
#[derive(Clone)]
pub struct RackReadback(Arc<State>, Arc<[EffectObservers]>);

struct State {
    selector: AtomicU32,
    chains: Box<[AtomicU32]>,
    midi: Vec<MidiObservers>,
    voices: Box<[VoiceReadback]>,
    activity: RackActivity,
}

impl RackReadback {
    pub(crate) fn new<'a>(
        chains: usize,
        instruments: impl IntoIterator<Item = Option<&'a mut Instrument>>,
        midi: Vec<MidiObservers>,
        effects: Vec<EffectObservers>,
    ) -> Self {
        let counts = (0..chains).map(|chain| {
            (
                midi.get(chain).map_or(0, Vec::len),
                effects.get(chain).map_or(0, Vec::len),
            )
        });
        let activity = RackActivity::new(counts);
        Self(
            Arc::new(State {
                selector: AtomicU32::new(0.5_f32.to_bits()),
                chains: (0..chains).map(|_| AtomicU32::new(0)).collect(),
                midi,
                voices: instruments.into_iter().map(VoiceReadback::new).collect(),
                activity,
            }),
            effects.into(),
        )
    }

    /// Follow each Strata that a tempo change moves here from the rack behind `previous`.
    pub fn with_strata_from(&self, previous: &Self) -> Self {
        let mut effects = self.1.to_vec();
        for (next, old) in effects
            .iter_mut()
            .zip(previous.1.iter())
            .flat_map(|(next, old)| next.iter_mut().zip(old))
        {
            let strata = |effect: &AudioObservation| {
                effect.0.as_ref().is_some_and(EffectObserver::is_strata)
            };
            if strata(next) && strata(old) {
                *next = old.clone();
            }
        }
        Self(Arc::clone(&self.0), effects.into())
    }

    /// Peak level, or post-effect note activity for a MIDI rack chain.
    pub fn chain_level(&self, chain: usize) -> Option<f32> {
        Some(f32::from_bits(self.0.chains.get(chain)?.load(Relaxed)))
    }

    /// The selector value used by the most recently rendered block.
    pub fn selector(&self) -> f32 {
        f32::from_bits(self.0.selector.load(Relaxed))
    }

    /// Normalized sample position, or -1 when no Sampler is sounding on the chain.
    pub fn sampler_position(&self, chain: usize) -> Option<f32> {
        Some(self.0.voices.get(chain)?.sampler_position())
    }

    /// Where an LFO of the chain's instrument is, with a negative phase while it rests.
    pub fn lfo_playback(
        &self,
        chain: usize,
        part: usize,
        lfo: usize,
    ) -> Option<ndms_instruments::LfoPlayback> {
        self.0.voices.get(chain)?.lfo_playback(part, lfo)
    }

    /// The pitch and mod wheels, for an instrument that keeps them out of its scope.
    pub fn wheels(&self, chain: usize) -> Option<[f32; 2]> {
        self.0.voices.get(chain)?.wheels()
    }

    /// The notes a Twin on the chain gets, for its step record.
    pub fn twin_input(&self, chain: usize) -> Option<&Arc<ndms_instruments::TwinInput>> {
        self.0.voices.get(chain)?.twin_input()
    }

    /// Readback from the addressed MIDI effect instance.
    pub fn midi(&self, chain: usize, index: usize) -> Option<&MidiEffectObserver> {
        self.0.midi.get(chain)?.get(index)?.as_ref()
    }

    /// Every observed MIDI effect with its chain and slot.
    pub fn midi_effects(&self) -> impl Iterator<Item = ((usize, usize), &MidiEffectObserver)> {
        self.0.midi.iter().enumerate().flat_map(|(chain, row)| {
            let slots = row.iter().enumerate();
            slots.filter_map(move |(slot, observer)| Some(((chain, slot), observer.as_ref()?)))
        })
    }

    pub fn bind_device_telemetry(&self, policy: &ndms_effects::DeviceTelemetryPolicy) {
        for voice in &self.0.voices {
            voice.bind_device_telemetry(policy);
        }
        for (observer, _) in self.1.iter().flatten() {
            if let Some(observer) = observer {
                observer.bind_device_telemetry(policy);
            }
        }
    }

    pub fn effect(&self, chain: usize, index: usize) -> Option<&EffectObserver> {
        self.1.get(chain)?.get(index)?.0.as_ref()
    }

    /// Read the effects that play on from the rack before, through their own observers.
    pub fn follow(&self, previous: &Self, map: &crate::RackMap) {
        for (chain, effects) in self.1.iter().enumerate() {
            for (slot, (observer, _)) in effects.iter().enumerate() {
                if let Some(observer) = observer
                    && let Some((chain, slot)) = map.effect_before(chain, slot)
                    && let Some(previous) = previous.effect(chain, slot)
                {
                    observer.follow(previous);
                }
            }
        }
    }

    pub fn effect_actions(&self, chain: usize, index: usize) -> Option<&ActionSender> {
        self.1.get(chain)?.get(index)?.1.as_ref()
    }

    pub fn voice_count(&self, chain: usize) -> Option<i32> {
        Some(self.0.voices.get(chain)?.voice_count())
    }

    pub fn mosaic(&self, chain: usize) -> Option<&MosaicReadback> {
        self.0.voices.get(chain)?.mosaic()
    }

    pub fn instrument_actions(&self, chain: usize) -> Option<&ActionSender> {
        self.0.voices.get(chain)?.action_sender()
    }

    pub fn pitch_wheel(&self, chain: usize) -> Option<&PitchWheel> {
        self.0.voices.get(chain)?.pitch_wheel()
    }

    pub fn instrument_scope(&self, chain: usize, output: &mut [f32]) -> usize {
        self.0
            .voices
            .get(chain)
            .map_or(0, |voices| voices.scope(output))
    }

    pub fn held_notes(&self, chain: usize, output: &mut [u8]) -> usize {
        self.0
            .voices
            .get(chain)
            .map_or(0, |voices| voices.held_notes(output))
    }

    pub(crate) fn update_voices(
        &self,
        chain: usize,
        instrument: &Instrument,
        sampler: bool,
        events: &[MidiEvent],
    ) {
        self.0.voices[chain].update(instrument, sampler, events);
    }

    pub(crate) fn select(&self, value: f32) {
        self.0.selector.store(value.to_bits(), Relaxed);
    }

    pub(crate) fn set(&self, chain: usize, value: f32) {
        self.0.chains[chain].store(value.to_bits(), Relaxed);
    }

    pub(crate) fn clear(&self) {
        for chain in &self.0.chains {
            chain.store(0, Relaxed);
        }
        for voice in &self.0.voices {
            voice.clear();
        }
    }

    pub(crate) fn peak(&self, chain: usize, frames: &[Frame], gains: Frame) {
        let peak = frames.iter().fold(0.0_f32, |peak, [left, right]| {
            peak.max((left * gains[0]).abs())
                .max((right * gains[1]).abs())
        });
        self.set(chain, peak);
    }
}

pub(crate) fn observe_midi(chain: &mut MidiChain) -> MidiObservers {
    let mut observed = Vec::new();
    while chain.kind(observed.len()).is_some() {
        observed.push(chain.observe(observed.len()));
    }
    observed
}
