// SPDX-License-Identifier: AGPL-3.0-only
//! Learn and Follow Key write the Scale's own parameters (MidiScale.cpp 193-200 and 229).

use ndms_midi::{MidiEvent, MidiEventKind, normalized_velocity};
use ndms_midi_effects::{DeviceWrites, MidiChain, MidiEffectKind, MidiEffectObserver};
use ndms_transport::TempoMap;
use serde_json::json;

const FOLD: usize = 15;
const FOLLOW: usize = 16;
const LEARN: usize = 19;

fn pinned(label: &str) -> Vec<f32> {
    include_str!("reference/response.txt")
        .lines()
        .find_map(|line| line.strip_prefix(label)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("missing C++ fixture for {label}"))
        .split(' ')
        .map(|value| value.parse().unwrap())
        .collect()
}

/// A project's Scale and the chain that plays it.
struct Scale {
    saved: Vec<f32>,
    chain: MidiChain,
    observer: MidiEffectObserver,
    clock: u64,
}

impl Scale {
    fn new(values: &[(usize, f32)]) -> Self {
        let kind = MidiEffectKind::Scale;
        let mut saved: Vec<f32> = (0..kind.param_count())
            .map(|i| kind.param(i).unwrap().default)
            .collect();
        for &(index, value) in values {
            saved[index] = value;
        }
        let (chain, observer) = Self::prepare(&saved);
        Self {
            saved,
            chain,
            observer,
            clock: 0,
        }
    }

    fn prepare(saved: &[f32]) -> (MidiChain, MidiEffectObserver) {
        let mut chain = MidiChain::prepare(
            &json!({"midiEffects": [{"kind": 2, "params": saved}]}),
            48_000,
            &TempoMap::constant(120.0).unwrap(),
        )
        .unwrap();
        let observer = chain.observe(0).unwrap();
        (chain, observer)
    }

    fn play(&mut self, pitch: u8) -> u8 {
        let event = |frame_offset, on| MidiEvent {
            frame_offset,
            track: 0,
            role: 0,
            channel: 0,
            kind: if on {
                MidiEventKind::NoteOn {
                    note_id: self.clock,
                    pitch,
                    velocity: normalized_velocity(100),
                }
            } else {
                MidiEventKind::NoteOff {
                    note_id: self.clock,
                    pitch,
                    velocity: 0,
                }
            },
        };
        let notes = [event(0, true), event(64, false)];
        let mut played = None;
        self.chain.process(self.clock, 128, &notes, |event| {
            if let MidiEventKind::NoteOn { pitch, .. } = event.kind {
                played = Some(pitch);
            }
        });
        self.clock += 128;
        played.unwrap()
    }

    fn save(&mut self) -> Option<DeviceWrites> {
        let writes = self.observer.writes()?;
        for &(index, value) in writes.values() {
            self.saved[index] = value;
        }
        self.observer.keep_writes(&writes);
        assert!(self.observer.writes().is_none());
        Some(writes)
    }

    /// Edit the project, and hand the playing chain over to one prepared from it.
    fn edit(&mut self, index: usize, value: f32) {
        self.saved[index] = value;
        let (mut chain, observer) = Self::prepare(&self.saved);
        chain.continue_midi_routing_from(&mut self.chain);
        (self.chain, self.observer) = (chain, observer);
    }

    fn check(&mut self, label: &str) {
        self.save();
        assert_eq!(self.saved[..15], pinned(label), "{label}");
    }
}

#[test]
fn learned_notes_reach_the_project_after_every_note() {
    let mut scale = Scale::new(&[(0, 2.0), (LEARN, 1.0)]);
    assert!(scale.observer.writes().is_none());
    scale.play(62);
    scale.check("scale-learn-1");
    scale.play(66);
    let writes = scale.save().unwrap();
    assert_eq!(writes.values(), [(3 + 4, 1.0)], "only the new note");
    scale.check("scale-learn-2");
    scale.play(66);
    assert!(scale.observer.writes().is_none(), "nothing changed");
    scale.edit(FOLD, 2.0);
    scale.play(69);
    scale.check("scale-learn-fold");
    // Choosing another type leaves Learn collecting into the custom notes.
    scale.edit(1, 0.0);
    scale.play(61);
    scale.check("scale-learn-type");
    scale.chain.reset();
    scale.play(64);
    scale.check("scale-learn-reset");
    scale.edit(LEARN, 0.0);
    scale.play(65);
    scale.check("scale-learn-off");
    scale.edit(LEARN, 1.0);
    scale.play(74);
    scale.check("scale-learn-again");
}

#[test]
fn followed_roots_reach_the_project_and_stay_when_follow_key_is_turned_off() {
    let mut scale = Scale::new(&[(1, 0.0), (FOLLOW, 1.0)]);
    let roots: Vec<_> = [67, 71, 74, 66, 67, 62, 69, 73, 76, 66, 69, 62, 61]
        .map(|pitch| {
            scale.play(pitch);
            scale.save();
            scale.saved[0]
        })
        .into();
    assert_eq!(roots, pinned("scale-follow"));
    scale.edit(FOLLOW, 0.0);
    // F folds up into D major. The root that was saved first, C, has it in its scale.
    assert_eq!((scale.play(65), scale.saved[0]), (66, 2.0));
}

#[test]
fn an_edit_carries_the_values_that_the_project_does_not_have_yet() {
    let mut scale = Scale::new(&[(LEARN, 1.0)]);
    scale.play(60);
    scale.save();
    scale.play(64);
    // The edit is prepared before the last note is saved.
    scale.edit(2, 1.0);
    assert_eq!(scale.save().unwrap().values(), [(3 + 4, 1.0)]);
    assert_eq!(scale.saved[..8], [0.0, 10.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    // A saved value belongs to the project, so the edit that removes it wins.
    scale.edit(3 + 4, 0.0);
    assert!(scale.observer.writes().is_none());
    scale.play(67);
    assert_eq!(scale.save().unwrap().values(), [(3 + 7, 1.0)]);
    scale.edit(LEARN, 0.0);
    // C and G are left, so E folds up to G, then Transpose adds one.
    assert_eq!(scale.play(64), 68);
}

#[test]
fn a_bypass_edit_carries_the_unsaved_values_too() {
    let mut scale = Scale::new(&[(LEARN, 1.0)]);
    scale.play(62);
    let mut chain = MidiChain::prepare(
        &json!({"midiEffects": [{"kind": 2, "params": scale.saved, "bypassed": true}]}),
        48_000,
        &TempoMap::constant(120.0).unwrap(),
    )
    .unwrap();
    scale.observer = chain.observe(0).unwrap();
    chain.continue_midi_routing_from(&mut scale.chain);
    scale.save();
    assert_eq!(scale.saved[..6], [0.0, 10.0, 0.0, 0.0, 0.0, 1.0]);
}

#[test]
fn other_devices_and_fixed_scales_write_nothing() {
    let mut scale = Scale::new(&[]);
    scale.play(61);
    assert!(scale.observer.writes().is_none());
    let mut chain = MidiChain::prepare(
        &json!({"midiEffects": [{"kind": 0}, {"kind": 1}]}),
        48_000,
        &TempoMap::constant(120.0).unwrap(),
    )
    .unwrap();
    for slot in 0..2 {
        assert!(chain.observe(slot).unwrap().writes().is_none());
    }
}
