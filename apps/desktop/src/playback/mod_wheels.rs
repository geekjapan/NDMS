// SPDX-License-Identifier: AGPL-3.0-only
//! Nota's instruments write a keyboard's mod wheel into their Mod Wheel control
//! (WavetableParams.cpp:129-134 at ea4778c2), so it is saved, shown and kept by a reset. Here
//! the project takes the position once the wheel rests. It adds no undo step.

use std::{collections::BTreeMap, time::Duration};

use eframe::egui::Context;
use ndms_realtime::Control;
use ndms_session::{ProjectSession, TrackId};

use super::stamp;
use crate::Desktop;

/// Looks at a wheel that has stopped before the project takes it. A sweep is one change.
const REST: u32 = 16;
const LOOK: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(super) struct Moved {
    generation: u64,
    wheels: BTreeMap<TrackId, (f32, u32)>,
}

impl Moved {
    pub(super) fn collect(&mut self, control: &Control, session: &ProjectSession) {
        let graph = stamp(session);
        if self.generation != graph.generation {
            self.wheels.clear();
            self.generation = graph.generation;
        }
        let tracks = session.document().manifest()["tracks"].as_array();
        for index in 0..tracks.map_or(0, Vec::len) {
            if let Some(value) = control.take_mod_wheel(graph, index)
                && let Some(track) = session.track_id(index)
            {
                self.wheels.insert(track, (value, 0));
            }
        }
    }

    fn rested(&mut self, session: &ProjectSession) -> Vec<(TrackId, f32)> {
        if self.generation != session.stamp().generation {
            return Vec::new();
        }
        for (_, looks) in self.wheels.values_mut() {
            *looks += 1;
        }
        let rested = self.wheels.extract_if(.., |_, (_, looks)| *looks >= REST);
        rested.map(|(track, (value, _))| (track, value)).collect()
    }
}

impl Desktop {
    pub(crate) fn keep_mod_wheels(&mut self, ctx: &Context) {
        if self.playback.mod_wheels.wheels.is_empty() || !self.keeps_played_values(ctx) {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let rested = self.playback.mod_wheels.rested(&workspace.session);
        if !self.playback.mod_wheels.wheels.is_empty() {
            ctx.request_repaint_after(LOOK);
        }
        if !rested.is_empty() {
            self.edit_with_routing(ctx, false, |session| {
                let before = session.stamp();
                // The wheel plays on where the project cannot take it, as on a frozen track.
                Ok(session.keep_mod_wheels(before, &rested).unwrap_or(before))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::Context;
    use ndms_engine::{LiveMidiEvent, MidiWireEvent};
    use ndms_midi::MidiEventKind;
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, DeviceKind};
    use serde_json::json;

    use crate::{Action, Desktop, playback::stamp, record::stepped::SteppedClock};

    struct Stage {
        app: Desktop,
        ctx: Context,
        clock: SteppedClock,
    }

    impl Stage {
        fn new(kind: i32) -> Self {
            let document = ProjectDocument::new()
                .with_manifest(json!({"formatVersion": 39, "tracks": [
                    {"type": 1, "name": "Keys", "instrument": {"kind": kind}}
                ]}))
                .unwrap();
            let ctx = Context::default();
            let mut app = Desktop::empty(None, Vec::new());
            app.replace(document, &ctx);
            app.workspace.as_mut().unwrap().assets.validation = Some(Ok(0));
            let clock = SteppedClock::connect(&mut app);
            let mut stage = Self { app, ctx, clock };
            stage.settle();
            stage
        }

        fn run(&mut self, expected: &str, mut done: impl FnMut(&Desktop) -> bool) {
            let ctx = self.ctx.clone();
            self.clock.run_until(&mut self.app, expected, |app| {
                app.tick(&ctx);
                assert_eq!(app.playback.error, None);
                done(app)
            });
        }

        fn settle(&mut self) {
            self.run("the current graph", |app| {
                let stamp = app.workspace.as_ref().unwrap().session.stamp();
                let heard = app.playback.snapshot;
                app.playback.pending.is_none()
                    && heard.is_some_and(|heard| heard.stamp.revision == stamp.revision)
            });
        }

        fn turn(&mut self, value: u8) {
            let graph = stamp(&self.app.workspace.as_ref().unwrap().session);
            let kind = MidiEventKind::ControlChange {
                controller: 1,
                value,
            };
            let event = LiveMidiEvent::addressed_controller(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            });
            let control = self.app.playback.output.as_mut().unwrap().control();
            control.enqueue_live_midi(graph, &[event]).unwrap();
        }

        fn saved(&self) -> f64 {
            let document = self.app.workspace.as_ref().unwrap().session.document();
            let node = &document.manifest()["tracks"][0]["instrument"];
            let kind = node["kind"].as_i64().unwrap() as i32;
            let entry = ndms_instruments::REGISTRATIONS.iter();
            let entry = entry.clone().find(|entry| entry.kind == kind).unwrap();
            let index = entry.parameters.iter().position(|p| p.id == "modwheel");
            let values = DeviceKind::Instrument.builtin_parameter_values(document, node);
            values.unwrap()[index.unwrap()]
        }

        fn edit(&mut self, name: &str) {
            let track = self.app.workspace.as_ref().unwrap().session.track_id(0);
            let command = Command::RenameTrack {
                track: track.unwrap(),
                name: name.into(),
            };
            let action = Action::Commands(vec![command]);
            self.app.dispatch(action, &self.ctx);
            self.settle();
        }
    }

    #[test]
    fn a_keyboards_mod_wheel_becomes_the_projects_without_an_undo_step() {
        // Aurora, Volt, Bass, Operator, Monolith, Pentad and Consort.
        for kind in [5, 6, 7, 9, 13, 14, 15] {
            let mut stage = Stage::new(kind);
            stage.edit("Lead");
            for value in [20, 64, 101] {
                stage.turn(value);
                stage.clock.step(&mut stage.app);
            }
            let expected = 101.0 / 127.0;
            let close = |saved: f64| (saved - expected).abs() < 1e-6;
            let mut seen = Vec::new();
            let ctx = stage.ctx.clone();
            let mut stamp = None;
            stage.clock.run_until(&mut stage.app, "the wheel", |app| {
                app.tick(&ctx);
                let session = &app.workspace.as_ref().unwrap().session;
                if stamp.replace(session.stamp()) != Some(session.stamp()) {
                    seen.push(session.stamp().revision);
                }
                seen.len() == 2
            });
            assert!(close(stage.saved()), "{kind}: {}", stage.saved());
            stage.settle();
            assert!(stage.app.dirty());

            // The one undo step is still the name, and the wheel stays where the hand left it.
            stage.app.dispatch(Action::Undo, &stage.ctx);
            stage.settle();
            let session = &stage.app.workspace.as_ref().unwrap().session;
            assert_eq!(session.document().manifest()["tracks"][0]["name"], "Keys");
            assert!(!session.can_undo());
            assert!(close(stage.saved()), "{kind}: {}", stage.saved());
        }
    }
}
