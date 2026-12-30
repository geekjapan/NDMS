// SPDX-License-Identifier: AGPL-3.0-only
//! Scale's Learn and Follow Key write the device's own parameters while it plays
//! (MidiScale.cpp 193-200 and 229 at ea4778c2). The project takes them over without an undo
//! step. The running graph already has them, so it plays on.

use ndms_engine::{DeviceWrites, MidiEffectObserver};
use ndms_racks::links::{CvTarget, LinkOwner};

use super::midi::put_parameter;
use crate::NotaResult;
use crate::midi_rack::{MIDI_BASE, child_param_set, midi_host};
use crate::rack::{ROOT, observation::readback, update_rack};
use crate::state::Engine;

struct Write {
    track: usize,
    /// The track's MIDI effect, or the rack on the track with its chain and slot.
    place: Result<usize, (i32, usize, usize)>,
    observer: MidiEffectObserver,
    values: DeviceWrites,
}

impl Engine {
    fn played_writes(&self) -> Vec<Write> {
        let mut writes = Vec::new();
        for track in 0..self.document().manifest()["tracks"]
            .as_array()
            .map_or(0, Vec::len)
        {
            let effects = &self.document().manifest()["tracks"][track]["midiEffects"];
            let effects = effects.as_array().map_or(0, Vec::len);
            let mut add = |place, observer: &MidiEffectObserver| {
                if let Some(values) = observer.writes() {
                    writes.push(Write {
                        track,
                        place,
                        observer: observer.clone(),
                        values,
                    });
                }
            };
            for slot in 0..effects {
                if let Some(observer) = self.current_midi_effect_observer(track, slot) {
                    add(Ok(slot), observer);
                }
            }
            let Some(id) = self.track_id(track) else {
                continue;
            };
            let hosts = (0..effects).filter_map(|slot| midi_host(slot as i32));
            for host in hosts.chain([ROOT]) {
                for ((chain, slot), observer) in readback(self, id, host)
                    .into_iter()
                    .flat_map(|rack| rack.midi_effects())
                {
                    add(Err((host, chain, slot)), observer);
                }
            }
        }
        writes
    }

    pub(crate) fn keep_played_parameters(&mut self) {
        let writes = self.played_writes();
        if writes.is_empty() {
            return;
        }
        // Values that the project refuses would be refused again on every call.
        let _ = self.write_played(&writes);
        for write in &writes {
            write.observer.keep_writes(&write.values);
        }
    }

    fn write_played(&mut self, writes: &[Write]) -> Result<(), NotaResult> {
        let mut document = self.document().clone();
        for write in writes {
            let owner = LinkOwner::Track(write.track);
            let values = write.values.values();
            document = match write.place {
                Ok(slot) => {
                    let mut manifest = document.manifest().clone();
                    for &(index, value) in values {
                        let row = &mut manifest["tracks"][write.track]["midiEffects"][slot];
                        put_parameter(row, index as i32, value)?;
                        CvTarget::Midi(slot).set_base(&mut manifest, owner, index, value);
                    }
                    document
                        .with_manifest(manifest)
                        .map_err(|_| NotaResult::InvalidArg)?
                }
                Err((host, chain, slot)) => {
                    update_rack(&document, owner, host, |rack, manifest| {
                        let child = rack
                            .chains
                            .get_mut(chain)
                            .and_then(|chain| chain.midi.get_mut(slot))
                            .ok_or(NotaResult::InvalidArg)?;
                        let target = CvTarget::Child {
                            host,
                            chain,
                            slot: MIDI_BASE - slot as i32,
                        };
                        for &(index, value) in values {
                            child_param_set(child, index as i32, value)?;
                            target.set_base(manifest, owner, index, value);
                        }
                        Ok(())
                    })?
                }
            };
        }
        self.keep_document(document)
    }
}

#[cfg(test)]
mod tests {
    use super::super::midi::{
        nota_midi_effect_get_param, nota_midi_effect_set_param, nota_track_add_midi_effect,
    };
    use crate::history::{nota_engine_redo, nota_engine_undo};
    use crate::live_midi::{nota_track_note_off, nota_track_note_on};
    use crate::midi_rack::{
        nota_midirack_chain_device_add, nota_midirack_chain_device_param_get,
        nota_midirack_chain_device_param_set,
    };
    use crate::track_instrument::nota_engine_add_instrument_track;
    use crate::{NotaEngine, NotaResult, nota_engine_create, nota_engine_destroy};

    const FOLD: i32 = 15;
    const LEARN: i32 = 19;

    fn play(engine: *mut NotaEngine, track: i32, pitch: i32) {
        assert_eq!(
            nota_track_note_on(engine, track, pitch, 0.8),
            NotaResult::Ok
        );
        let mut samples = [0.0; 1024];
        let render = |samples: &mut [f32; 1024]| unsafe {
            crate::nota_engine_render_offline_at(engine, samples.as_mut_ptr(), 512, 48_000.0)
        };
        assert_eq!(render(&mut samples), NotaResult::Ok);
        assert_eq!(nota_track_note_off(engine, track, pitch), NotaResult::Ok);
        assert_eq!(render(&mut samples), NotaResult::Ok);
    }

    /// The twelve notes of a Scale, as its controls read.
    fn learnt(read: impl Fn(i32) -> f32) -> Vec<i32> {
        (3..15)
            .filter(|&note| read(note) >= 0.5)
            .map(|note| note - 3)
            .collect()
    }

    #[test]
    fn learnt_notes_read_back_and_survive_another_edit_without_an_undo_step() {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        assert_eq!(nota_track_add_midi_effect(engine, track, 2), 0);
        let set = |index, value| {
            assert_eq!(
                nota_midi_effect_set_param(engine, track, 0, index, value),
                NotaResult::Ok
            );
        };
        let read = |index| nota_midi_effect_get_param(engine, track, 0, index);
        set(LEARN, 1.0);
        play(engine, track, 60);
        play(engine, track, 64);
        assert_eq!(learnt(read), [0, 4]);
        // The next edit prepares a new graph from the project.
        set(FOLD, 1.0 - read(FOLD));
        assert_eq!(learnt(read), [0, 4]);
        set(LEARN, 0.0);
        play(engine, track, 67);
        assert_eq!(learnt(read), [0, 4]);
        // The only undo steps are the track and the effect.
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_ne!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
        nota_engine_destroy(engine);
    }

    #[test]
    fn a_scale_in_a_midi_rack_keeps_what_it_learns() {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        assert_eq!(nota_track_add_midi_effect(engine, track, 6), 0);
        assert_eq!(nota_midirack_chain_device_add(engine, track, 0, 0, 2), 0);
        nota_midirack_chain_device_param_set(engine, track, 0, 0, 0, LEARN, 1.0);
        play(engine, track, 62);
        play(engine, track, 69);
        let read = |index| nota_midirack_chain_device_param_get(engine, track, 0, 0, 0, index);
        assert_eq!(learnt(read), [2, 9]);
        nota_engine_destroy(engine);
    }
}
