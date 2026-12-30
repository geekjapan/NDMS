// SPDX-License-Identifier: AGPL-3.0-only
//! Scale's Learn and Follow Key write the device's own parameters while it plays
//! (MidiScale.cpp 193-200 and 229 at ea4778c2). The project takes them over as they come,
//! so they are saved and stay when Learn or Follow Key is turned off.

use eframe::egui::Context;
use ndms_engine::{DeviceWrites, MidiEffectObserver, NodeId, RackAddress};
use ndms_session::{DeviceKind, MidiEffectAddress, ProjectSession, RackMidiEffect};

use super::{DeviceMeters, Playback, stamp};
use crate::Desktop;

type Write = (MidiEffectAddress, MidiEffectObserver, DeviceWrites);

impl DeviceMeters {
    fn played_writes(&self, session: &ProjectSession) -> Vec<Write> {
        let mut writes = Vec::new();
        let mut add = |address, observer: &MidiEffectObserver| {
            if let Some(values) = observer.writes() {
                writes.push((address, observer.clone(), values));
            }
        };
        let device = |track, kind, index| session.device_id(session.track_id(track)?, kind, index);
        for (&(track, slot), observer) in self.midi_effects.iter() {
            if let Some(device) = device(track, DeviceKind::Midi, slot) {
                add(
                    MidiEffectAddress {
                        device,
                        child: None,
                    },
                    observer,
                );
            }
        }
        for rack in self.racks.iter() {
            let NodeId::Track(track) = rack.node else {
                continue;
            };
            let (kind, index) = match rack.address {
                RackAddress::Instrument => (DeviceKind::Instrument, 0),
                RackAddress::Midi(slot) => (DeviceKind::Midi, slot),
                RackAddress::Drum(_) | RackAddress::Audio(_) => continue,
            };
            let Some(device) = device(track, kind, index) else {
                continue;
            };
            for ((chain, slot), observer) in rack.readback.midi_effects() {
                let child = Some(RackMidiEffect { chain, slot });
                add(MidiEffectAddress { device, child }, observer);
            }
        }
        writes
    }
}

impl Playback {
    /// The values to keep, once the graph that wrote them plays the current project. A graph
    /// that is still being prepared takes them over from the running one first.
    fn played_writes(&self, session: &ProjectSession) -> Vec<Write> {
        if self.pending.is_some() {
            return Vec::new();
        }
        self.device_meters
            .as_ref()
            .filter(|meters| meters.graph == stamp(session))
            .map(|meters| meters.played_writes(session))
            .unwrap_or_default()
    }
}

impl Desktop {
    pub(crate) fn keep_played_parameters(&mut self, ctx: &Context) {
        // A take compares the project with the one it started on.
        if self.recording.busy() || self.freeze.is_some() {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let writes = self.playback.played_writes(&workspace.session);
        if writes.is_empty() {
            return;
        }
        let values: Vec<_> = writes
            .iter()
            .map(|(address, _, writes)| (*address, writes.values().to_vec()))
            .collect();
        let kept = workspace.session.keep_played_parameters(&values);
        // Values that the project refuses would be refused again on every frame.
        for (_, observer, writes) in &writes {
            observer.keep_writes(writes);
        }
        match kept {
            Ok(true) => {
                workspace.refresh();
                self.follow_unsaved_changes(ctx);
            }
            Ok(false) => {}
            Err(error) => self.error("Could not keep the played scale", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Context;
    use ndms_project::ProjectDocument;
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{Command, ProjectSession, Stamp};
    use serde_json::{Value, json};

    use crate::{Action, Desktop, record::stepped::SteppedClock};

    const BEAT: u64 = 24_000;
    const ROOT: usize = 0;
    const TYPE: usize = 1;
    const FOLD: usize = 15;
    const FOLLOW: usize = 16;
    const LEARN: usize = 19;

    #[derive(Clone, Copy, PartialEq)]
    enum Place {
        Track,
        MidiRack,
        InstrumentRack,
    }

    struct Stage {
        app: Desktop,
        ctx: Context,
        clock: SteppedClock,
        place: Place,
    }

    fn scale(values: &[(usize, f32)]) -> Vec<f32> {
        let mut params =
            ndms_midi_effects::parameter_values(&json!({"kind": 2, "params": []})).unwrap();
        for &(index, value) in values {
            params[index] = value;
        }
        params
    }

    impl Stage {
        /// One note a beat, played through a Scale with these values.
        fn new(place: Place, values: &[(usize, f32)], pitches: &[u8]) -> Self {
            let params = scale(values);
            let chain = Chain {
                midi: vec![Child {
                    kind: 2,
                    params: params.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let (rack, mut track) = match place {
                Place::Track => (
                    None,
                    json!({"instrument": {"kind": 0},
                        "midiEffects": [{"kind": 2, "params": params}]}),
                ),
                Place::MidiRack => {
                    let mut rack = RackState::empty(RackKind::Midi);
                    rack.chains = vec![chain];
                    let track = json!({"instrument": {"kind": 0}, "midiEffects": [{"kind": 6}]});
                    (Some(rack), track)
                }
                Place::InstrumentRack => {
                    let mut rack = RackState::empty(RackKind::Instrument);
                    rack.chains = vec![chain];
                    rack.chains[0].instrument.kind = 0;
                    (Some(rack), json!({"instrument": {"kind": 3}}))
                }
            };
            let mut document = ProjectDocument::new();
            if let Some(rack) = rack {
                let (with_state, reference) =
                    document.with_plugin_state(&rack.encode().unwrap()).unwrap();
                document = with_state;
                let device = match place {
                    Place::InstrumentRack => &mut track["instrument"],
                    _ => &mut track["midiEffects"][0],
                };
                device["state"] = json!(reference);
            }
            let notes: Vec<_> = pitches
                .iter()
                .enumerate()
                .map(|(beat, pitch)| {
                    json!({"pitch": pitch, "start": beat, "length": 0.5, "velocity": 0.8})
                })
                .collect();
            track["type"] = json!(1);
            track["midiClips"] = json!([{
                "startBeat": 0, "lengthBeats": 16, "active": true, "notes": notes
            }]);
            let document = document
                .with_manifest(json!({
                    "formatVersion": 39, "transport": {"bpm": 120}, "tracks": [track]
                }))
                .unwrap();
            let ctx = Context::default();
            let mut app = Desktop::empty(None, Vec::new());
            app.replace(document, &ctx);
            app.workspace.as_mut().unwrap().assets.validation = Some(Ok(0));
            let clock = SteppedClock::connect(&mut app);
            app.playback.play_recording_test_clock();
            Self {
                app,
                ctx,
                clock,
                place,
            }
        }

        fn session(&self) -> &ProjectSession {
            &self.app.workspace.as_ref().unwrap().session
        }

        fn run(&mut self, expected: &str, mut done: impl FnMut(&Desktop) -> bool) {
            let ctx = self.ctx.clone();
            self.clock.run_until(&mut self.app, expected, |app| {
                app.tick(&ctx);
                assert_eq!(app.playback.error, None);
                done(app)
            });
        }

        /// Render up to the middle of this beat, with the current project's graph.
        fn play_through(&mut self, beat: u64) {
            self.run("the beat and its graph", |app| {
                let session = &app.workspace.as_ref().unwrap().session;
                let current = app.playback.pending.is_none()
                    && app
                        .playback
                        .device_meters
                        .as_ref()
                        .is_some_and(|meters| meters.graph == super::stamp(session));
                current
                    && app
                        .playback
                        .snapshot
                        .is_some_and(|heard| heard.position >= beat * BEAT + BEAT / 2)
            });
        }

        fn act(&mut self, action: Action) {
            self.app.dispatch(action, &self.ctx);
        }

        fn set(&mut self, index: usize, value: f64) {
            let session = self.session();
            let track = session.track_id(0).unwrap();
            let device = session
                .device_id(track, ndms_session::DeviceKind::Midi, 0)
                .unwrap();
            self.act(Action::Commands(vec![Command::SetDeviceParameter {
                device,
                index,
                value,
            }]));
        }

        fn saved_in(&self, session: &ProjectSession) -> Vec<f32> {
            let track = &session.document().manifest()["tracks"][0];
            if self.place == Place::Track {
                return ndms_midi_effects::parameter_values(&track["midiEffects"][0]).unwrap();
            }
            let kind = match self.place {
                Place::InstrumentRack => ndms_session::DeviceKind::Instrument,
                _ => ndms_session::DeviceKind::Midi,
            };
            let device = session.device_id(session.track_id(0).unwrap(), kind, 0);
            let rack = session.rack_state(device.unwrap()).unwrap();
            rack.chains[0].midi[0].params.clone()
        }

        fn saved(&self) -> Vec<f32> {
            self.saved_in(self.session())
        }

        fn heard(&self) -> Vec<f32> {
            let meters = self.app.playback.device_meters.as_ref().unwrap();
            let track = self.session().track_id(0).unwrap();
            let mut scope = [0.0; 32];
            let effect = meters.midi_effect(self.session(), track, 0).unwrap();
            let count = effect.scope(&mut scope);
            scope[..count].to_vec()
        }
    }

    fn learned(root: f32, degrees: &[usize], extra: &[(usize, f32)]) -> Vec<f32> {
        let mut params = scale(&[(ROOT, root), (TYPE, 10.0)]);
        params[3..15].fill(0.0);
        for degree in degrees {
            params[3 + degree] = 1.0;
        }
        for &(index, value) in extra {
            params[index] = value;
        }
        params
    }

    #[test]
    fn learned_notes_are_saved_while_learn_stays_on() {
        for place in [Place::Track, Place::MidiRack, Place::InstrumentRack] {
            let mut stage = Stage::new(place, &[(ROOT, 2.0), (LEARN, 1.0)], &[62, 66]);
            let stamp = stage.session().stamp();
            assert!(!stage.app.dirty());
            stage.play_through(1);
            let expected = learned(2.0, &[0, 4], &[(LEARN, 1.0)]);
            assert_eq!(stage.saved(), expected);
            assert!(stage.app.dirty() && !stage.session().can_undo());
            assert_eq!(stage.session().stamp(), stamp, "the revision");

            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("learned.nota");
            let ctx = stage.ctx.clone();
            assert!(stage.app.save_to(&ctx, &path, false));
            assert!(!stage.app.dirty());
            let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
            assert_eq!(stage.saved_in(&reopened), expected);
        }
    }

    #[test]
    fn a_save_takes_the_notes_that_no_frame_has_seen_yet() {
        let mut stage = Stage::new(Place::Track, &[(LEARN, 1.0)], &[60, 64]);
        stage.play_through(0);
        assert_eq!(stage.saved(), learned(0.0, &[0], &[(LEARN, 1.0)]));
        stage.clock.render(200);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("learned.nota");
        let ctx = stage.ctx.clone();
        assert!(stage.app.save_to(&ctx, &path, false));
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            stage.saved_in(&reopened),
            learned(0.0, &[0, 4], &[(LEARN, 1.0)])
        );
    }

    #[test]
    fn edits_and_undo_keep_what_learn_collected() {
        let mut stage = Stage::new(
            Place::Track,
            &[(LEARN, 1.0)],
            &[60, 63, 67, 70, 60, 60, 60, 60, 60],
        );
        stage.play_through(0);
        stage.set(FOLD, 2.0);
        stage.play_through(1);
        assert_eq!(
            stage.saved(),
            learned(0.0, &[0, 3], &[(LEARN, 1.0), (FOLD, 2.0)])
        );
        // Turning Learn off uses the collected notes: they are what sounds.
        stage.set(LEARN, 0.0);
        stage.play_through(2);
        let kept = learned(0.0, &[0, 3], &[(FOLD, 2.0)]);
        assert_eq!(stage.saved(), kept);
        assert_eq!(stage.heard()[3], 0b1001 as f32, "the mask that plays");

        stage.act(Action::Undo);
        stage.play_through(3);
        // Learn is on again, and its next note starts a fresh scale.
        assert_eq!(
            stage.saved(),
            learned(0.0, &[10], &[(LEARN, 1.0), (FOLD, 2.0)])
        );
        stage.act(Action::Undo);
        stage.play_through(4);
        assert_eq!(stage.saved(), learned(0.0, &[0, 10], &[(LEARN, 1.0)]));
        assert!(!stage.session().can_undo());
        stage.act(Action::Redo);
        stage.act(Action::Redo);
        stage.play_through(5);
        assert_eq!(stage.saved(), learned(0.0, &[0, 10], &[(FOLD, 2.0)]));
    }

    #[test]
    fn the_followed_root_is_the_projects() {
        let follow = [(TYPE, 0.0), (FOLLOW, 1.0)];
        let mut stage = Stage::new(Place::Track, &follow, &[67, 71, 74, 66, 60, 60]);
        stage.play_through(3);
        let root = stage.saved()[ROOT];
        assert_ne!(root, 0.0);
        assert_eq!(stage.heard()[2], root);
        assert!(!stage.session().can_undo());
        stage.set(FOLLOW, 0.0);
        stage.play_through(5);
        assert_eq!((stage.saved()[ROOT], stage.heard()[2]), (root, root));
    }

    #[test]
    fn a_selection_and_a_drag_survive_a_played_value() {
        let mut stage = Stage::new(Place::Track, &[(LEARN, 1.0)], &[60, 63]);
        let before: Stamp = stage.session().stamp();
        let track = stage.session().track_id(0).unwrap();
        let rename = Command::RenameTrack {
            track,
            name: "Edited".into(),
        };
        let edit = stage.session().preview(before, &[rename]).unwrap();
        stage.play_through(1);
        assert_eq!(stage.session().stamp(), before);
        let workspace = stage.app.workspace.as_mut().unwrap();
        workspace.session.commit_preview(edit).unwrap();
        let ctx = stage.ctx.clone();
        stage.app.revision_changed(&ctx);
        assert_eq!(stage.saved(), learned(0.0, &[0, 3], &[(LEARN, 1.0)]));
        let manifest: &Value = stage.session().document().manifest();
        assert_eq!(manifest["tracks"][0]["name"], "Edited");
    }
}
