// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicU8, AtomicU32, Ordering::Relaxed},
};

use ndms_effects::{ActionSender, DeviceTelemetryPolicy};
use ndms_instruments::{
    GRAIN_SCOPE_VALUES, Instrument, InstrumentScope, MosaicReadback, PitchWheel, TwinInput,
};
use ndms_midi::MidiEvent;
use ndms_transport::Exchange;

const MIDI_PITCHES: usize = 128;

pub(super) struct VoiceReadback {
    active: AtomicI32,
    held: Exchange<HeldNotes>,
    /// How many notes the renderer published last.
    count: AtomicU8,
    sampler_position: AtomicU32,
    grain: Option<GrainScope>,
    synth_scope: Option<InstrumentScope>,
    mosaic: Option<MosaicReadback>,
    pitch_wheel: Option<PitchWheel>,
    actions: Option<ActionSender>,
    twin: Option<Arc<TwinInput>>,
}

impl VoiceReadback {
    pub(super) fn new(mut instrument: Option<&mut Instrument>) -> Self {
        let actions = instrument
            .as_deref_mut()
            .and_then(Instrument::enable_actions);
        let synth_scope = instrument
            .as_deref_mut()
            .and_then(Instrument::observe_synth_scope);
        let pitch_wheel = instrument
            .as_deref_mut()
            .and_then(Instrument::enable_pitch_wheel);
        let instrument = instrument.as_deref();
        Self {
            synth_scope,
            pitch_wheel,
            active: AtomicI32::new(
                instrument
                    .and_then(Instrument::active_voices)
                    .map_or(-1, |n| n as i32),
            ),
            held: Exchange::new(std::array::from_fn(|_| HeldNotes {
                count: AtomicU8::new(0),
                pitches: std::array::from_fn(|_| AtomicU8::new(0)),
            })),
            count: AtomicU8::new(0),
            sampler_position: AtomicU32::new((-1.0_f32).to_bits()),
            grain: instrument
                .filter(|instrument| instrument.has_grain_scope())
                .map(|_| GrainScope::new()),
            mosaic: instrument.and_then(Instrument::mosaic_readback).cloned(),
            actions,
            twin: instrument.and_then(TwinInput::observe),
        }
    }

    pub(super) fn voice_count(&self) -> i32 {
        self.active.load(Relaxed)
    }

    pub(super) fn sampler_position(&self) -> f32 {
        f32::from_bits(self.sampler_position.load(Relaxed))
    }

    pub(super) fn lfo_playback(
        &self,
        part: usize,
        lfo: usize,
    ) -> Option<ndms_instruments::LfoPlayback> {
        self.synth_scope.as_ref()?.lfo_playback(part, lfo)
    }

    pub(super) fn wheels(&self) -> Option<[f32; 2]> {
        self.synth_scope.as_ref()?.wheels()
    }

    pub(super) fn twin_input(&self) -> Option<&Arc<TwinInput>> {
        self.twin.as_ref()
    }

    pub(super) fn mosaic(&self) -> Option<&MosaicReadback> {
        self.mosaic.as_ref()
    }

    pub(super) fn action_sender(&self) -> Option<&ActionSender> {
        self.actions.as_ref()
    }

    pub(super) fn pitch_wheel(&self) -> Option<&PitchWheel> {
        self.pitch_wheel.as_ref()
    }

    pub(super) fn scope(&self, output: &mut [f32]) -> usize {
        if let Some(scope) = &self.synth_scope {
            scope.read(output)
        } else {
            self.grain.as_ref().map_or(0, |grain| grain.read(output))
        }
    }

    pub(super) fn bind_device_telemetry(&self, policy: &DeviceTelemetryPolicy) {
        if let Some(scope) = &self.synth_scope {
            scope.bind_device_telemetry(policy);
        }
    }

    pub(super) fn held_notes(&self, output: &mut [u8]) -> usize {
        self.held.read(|held| {
            let count = usize::from(held.count.load(Relaxed)).min(output.len());
            for (out, pitch) in output[..count].iter_mut().zip(&held.pitches) {
                *out = pitch.load(Relaxed);
            }
            count
        })
    }

    pub(super) fn update(&self, instrument: &Instrument, sampler: bool, events: &[MidiEvent]) {
        if let Some(input) = &self.twin {
            input.publish(events);
        }
        self.active
            .store(instrument.active_voices().map_or(-1, |n| n as i32), Relaxed);
        let mut pitches = [0; MIDI_PITCHES];
        let count = instrument.held_notes(&mut pitches).min(pitches.len());
        if count != 0 || self.count.load(Relaxed) != 0 {
            self.publish_pitches(&pitches[..count]);
        }
        if sampler {
            let position = instrument
                .sample_playheads()
                .map_or(-1.0, |positions| positions[0]);
            self.sampler_position.store(position.to_bits(), Relaxed);
        }
        if let Some(grain) = &self.grain {
            let mut output = [0.0; GRAIN_SCOPE_VALUES];
            let count = instrument.grain_scope(&mut output);
            grain.publish(&output[..count]);
        }
    }

    pub(super) fn clear(&self) {
        self.sampler_position.store((-1.0_f32).to_bits(), Relaxed);
        if self.active.load(Relaxed) >= 0 {
            self.active.store(0, Relaxed);
        }
        if self.count.load(Relaxed) != 0 {
            self.publish_pitches(&[]);
        }
        if let Some(grain) = &self.grain {
            grain.publish(&[0.0; 2]);
        }
        if let Some(input) = &self.twin {
            input.interrupt();
        }
    }

    fn publish_pitches(&self, pitches: &[u8]) {
        let count = pitches.len() as u8;
        self.held.publish(|held| {
            for (pitch, value) in held.pitches.iter().zip(pitches) {
                pitch.store(*value, Relaxed);
            }
            held.count.store(count, Relaxed);
        });
        self.count.store(count, Relaxed);
    }
}

struct HeldNotes {
    count: AtomicU8,
    pitches: [AtomicU8; MIDI_PITCHES],
}

struct GrainScope(Exchange<Grains>);

struct Grains {
    count: AtomicU32,
    values: Box<[AtomicU32]>,
}

impl GrainScope {
    fn new() -> Self {
        Self(Exchange::new(std::array::from_fn(|_| Grains {
            count: AtomicU32::new(2),
            values: (0..GRAIN_SCOPE_VALUES).map(|_| AtomicU32::new(0)).collect(),
        })))
    }

    fn publish(&self, values: &[f32]) {
        self.0.publish(|grains| {
            for (value, sample) in grains.values.iter().zip(values) {
                value.store(sample.to_bits(), Relaxed);
            }
            grains.count.store(values.len() as u32, Relaxed);
        });
    }

    fn read(&self, output: &mut [f32]) -> usize {
        if output.len() < 2 {
            return 0;
        }
        self.0.read(|snapshot| {
            let count = (snapshot.count.load(Relaxed) as usize).min(output.len());
            if count < 2 {
                return 0;
            }
            let grains = (count - 2) / 3;
            let count = 2 + grains * 3;
            for (out, value) in output[..count].iter_mut().zip(&snapshot.values) {
                *out = f32::from_bits(value.load(Relaxed));
            }
            output[1] = grains as f32;
            count
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Reads while another thread publishes, and gives the first bad read.
    fn contend<T: std::fmt::Debug + Send>(
        mut publish: impl FnMut() + Send,
        mut bad: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        let done = AtomicBool::new(false);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                while !done.load(Relaxed) {
                    publish();
                }
            });
            let found = (0..20_000).find_map(|_| bad());
            done.store(true, Relaxed);
            found
        })
    }

    #[test]
    fn a_display_never_reads_an_empty_or_mixed_block_while_the_rack_plays() {
        let voices = VoiceReadback::new(None);
        let mut pitch = 0;
        voices.publish_pitches(&[pitch; MIDI_PITCHES]);
        let publish = || {
            pitch = (pitch + 1) % 128;
            voices.publish_pitches(&[pitch; MIDI_PITCHES]);
        };
        let bad = || {
            let mut notes = [0; MIDI_PITCHES];
            let count = voices.held_notes(&mut notes);
            let whole = count == MIDI_PITCHES && notes.iter().all(|note| *note == notes[0]);
            (!whole).then(|| (count, notes.to_vec()))
        };
        assert_eq!(contend(publish, bad), None);

        let scope = GrainScope::new();
        // Two leading values and three for each grain.
        let grains = (GRAIN_SCOPE_VALUES - 2) / 3;
        let block = |level: f32| {
            let mut values = vec![level; 2 + grains * 3];
            values[1] = grains as f32;
            values
        };
        let mut blocks = [block(0.25), block(0.5)].into_iter().cycle();
        scope.publish(&block(0.25));
        let publish = || scope.publish(&blocks.next().unwrap());
        let bad = || {
            let mut values = vec![0.0; GRAIN_SCOPE_VALUES];
            let count = scope.read(&mut values);
            values.truncate(count);
            let whole = count != 0 && values == block(values[0]);
            (!whole).then_some((count, values))
        };
        assert_eq!(contend(publish, bad), None);
    }

    #[test]
    fn a_shorter_chord_leaves_nothing_of_the_longer_one() {
        let voices = VoiceReadback::new(None);
        let mut notes = [0; MIDI_PITCHES];
        for chord in [&[60, 64, 67][..], &[62], &[], &[48, 72]] {
            voices.publish_pitches(chord);
            let count = voices.held_notes(&mut notes);
            assert_eq!(&notes[..count], chord);
            assert_eq!(voices.held_notes(&mut notes), chord.len(), "read again");
        }
        voices.clear();
        assert_eq!(voices.held_notes(&mut notes), 0);
    }
}
