// SPDX-License-Identifier: AGPL-3.0-only
//! A launched scene sets the project's tempo and signature, as Nota's SyncSceneTempo does
//! (MainWindow.axaml.cs 1018-1023, EngineSessionScenes.cpp 372-380 at ea4778c2). The
//! values are saved and stay after Stop. They add no undo step.

use eframe::egui::Context;
use ndms_realtime::SceneClock;
use ndms_session::ProjectSession;
use serde_json::Value;

use super::{GraphChange, Playback};
use crate::Desktop;

/// What scenes set while the project could not be edited.
pub(super) struct Pending {
    generation: u64,
    clock: SceneClock,
    bpm: Value,
    meter: [Value; 2],
}

fn bpm(session: &ProjectSession) -> Value {
    session.document().manifest()["transport"]["bpm"].clone()
}

fn meter(session: &ProjectSession) -> [Value; 2] {
    let transport = &session.document().manifest()["transport"];
    ["timeSigNumerator", "timeSigDenominator"].map(|key| transport[key].clone())
}

impl Pending {
    pub(super) fn add(waiting: &mut Option<Self>, clock: SceneClock, session: &ProjectSession) {
        let mut next = Self {
            generation: session.stamp().generation,
            clock,
            bpm: bpm(session),
            meter: meter(session),
        };
        if let Some(earlier) = waiting
            .take()
            .filter(|earlier| earlier.generation == next.generation)
        {
            if clock.bpm.is_none() {
                next.clock.bpm = earlier.clock.bpm;
                next.bpm = earlier.bpm;
            }
            if clock.meter.is_none() {
                next.clock.meter = earlier.clock.meter;
                next.meter = earlier.meter;
            }
        }
        *waiting = Some(next);
    }
}

impl Playback {
    /// The values to keep. One that was edited by hand since the scene set it stays edited.
    fn take_scene_clock(&mut self, session: &ProjectSession) -> Option<SceneClock> {
        let pending = self.scene_clock.take()?;
        (pending.generation == session.stamp().generation).then(|| SceneClock {
            bpm: pending.clock.bpm.filter(|_| pending.bpm == bpm(session)),
            meter: pending
                .clock
                .meter
                .filter(|_| pending.meter == meter(session)),
        })
    }
}

impl Desktop {
    /// Whether a value that playback set may become the project's own now.
    pub(super) fn keeps_played_values(&self, ctx: &Context) -> bool {
        self.controller_launch_available()
            && !self.recording.busy()
            && !self.parameter_recording_pending()
            && self.freeze.is_none()
            && !ctx.input(|input| input.pointer.any_down())
    }

    /// Keep the clock of a launched scene once the project can be edited. A take, a dialog
    /// or a drag that began before the launch boundary finishes on its own revision.
    pub(crate) fn keep_scene_clock(&mut self, ctx: &Context) {
        if self.playback.scene_clock.is_none() || !self.keeps_played_values(ctx) {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let session = &mut workspace.session;
        let Some(clock) = self.playback.take_scene_clock(session) else {
            return;
        };
        let (before, tempo) = (session.stamp(), bpm(session));
        let meter = clock
            .meter
            .map(|meter| (meter.numerator, meter.denominator));
        match session.keep_scene_clock(before, clock.bpm, meter) {
            Ok(after) if after != before => {
                // The running graph already counts by the signature. A tempo needs new audio
                // positions, which the launched clips cross without a restart.
                let change = if tempo == bpm(session) {
                    GraphChange::PreserveRender
                } else {
                    GraphChange::ListenerTempo
                };
                self.revision_changed_for_graph(ctx, change);
            }
            Ok(_) => {}
            Err(error) => self.error("Could not keep the scene tempo", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, pos2};
    use ndms_project::ProjectDocument;
    use ndms_session::Command;
    use serde_json::{Value, json};

    use crate::{Action, Desktop, record::stepped::SteppedClock, studio::StudioPlayback};

    /// Frames in a beat at 120 BPM.
    const BEAT: u64 = 24_000;

    struct Stage {
        app: Desktop,
        ctx: Context,
        clock: SteppedClock,
    }

    impl Stage {
        fn new(transport: Value) -> Self {
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "sceneCount": 3,
                    "transport": transport,
                    "session": {"launchQuant": 4, "scenes": [
                        {"index": 0, "tempo": 160, "sigNum": 7, "sigDen": 8},
                        {"index": 1, "sigNum": 3, "sigDen": 4},
                        {"index": 2}
                    ]},
                    "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                        {"scene": 0, "lengthBeats": 4, "notes": []},
                        {"scene": 1, "lengthBeats": 4, "notes": []},
                        {"scene": 2, "lengthBeats": 4, "notes": []}
                    ]}]
                }))
                .unwrap();
            let ctx = Context::default();
            let mut app = Desktop::empty(None, Vec::new());
            app.replace(document, &ctx);
            app.workspace.as_mut().unwrap().assets.validation = Some(Ok(0));
            let clock = SteppedClock::connect(&mut app);
            Self { app, ctx, clock }
        }

        fn playing(transport: Value) -> Self {
            let mut stage = Self::new(transport);
            stage.app.playback.play_recording_test_clock();
            stage.settle();
            stage
        }

        fn launch(&mut self, scene: usize) {
            self.act(Action::Studio(StudioPlayback::LaunchScene(scene)));
        }

        fn act(&mut self, action: Action) {
            self.app.dispatch(action, &self.ctx);
        }

        fn run(&mut self, expected: &str, mut done: impl FnMut(&Desktop) -> bool) {
            let ctx = self.ctx.clone();
            self.clock.run_until(&mut self.app, expected, |app| {
                app.tick(&ctx);
                assert_eq!(app.playback.error, None);
                done(app)
            });
        }

        /// Every graph and request the last action made has reached the transport.
        fn settle(&mut self) {
            for _ in 0..3 {
                let stamp = self.app.workspace.as_ref().unwrap().session.stamp();
                self.run("the current graph", |app| {
                    app.playback.pending.is_none()
                        && app.playback.snapshot.is_some_and(|snapshot| {
                            snapshot.stamp.revision
                                == app.workspace.as_ref().unwrap().session.stamp().revision
                        })
                });
                self.clock.step();
                self.app.tick(&self.ctx);
                if self.app.workspace.as_ref().unwrap().session.stamp() == stamp {
                    return;
                }
            }
            panic!("the project kept changing");
        }

        fn scene_runs(&mut self, scene: usize) {
            self.run("the scene", |app| {
                app.playback
                    .snapshot
                    .is_some_and(|snapshot| snapshot.active_scene == Some(scene))
            });
            self.settle();
        }

        /// Tempo, numerator and denominator the project saves.
        fn saved(&self) -> (f64, u64, u64) {
            let session = &self.app.workspace.as_ref().unwrap().session;
            let transport = &session.document().manifest()["transport"];
            (
                transport["bpm"].as_f64().unwrap_or(120.0),
                transport["timeSigNumerator"].as_u64().unwrap_or(4),
                transport["timeSigDenominator"].as_u64().unwrap_or(4),
            )
        }

        fn heard(&self) -> ndms_realtime::Snapshot {
            self.app.playback.snapshot.unwrap()
        }

        fn can_undo(&self) -> bool {
            self.app.workspace.as_ref().unwrap().session.can_undo()
        }
    }

    #[test]
    fn a_scene_clock_becomes_the_projects_and_stays_after_stop() {
        let mut stage = Stage::new(json!({"bpm": 120}));
        assert!(!stage.app.dirty());
        // A stopped transport takes the scene's clock at once.
        stage.launch(0);
        stage.scene_runs(0);
        assert_eq!(stage.saved(), (160.0, 7, 8));
        assert!(stage.app.dirty());
        assert!(!stage.can_undo());
        assert!(stage.app.playback.playing);
        assert_eq!(stage.heard().session_bpm, 160.0);
        assert_eq!(stage.heard().active_scene, Some(0));

        // What counts by the project's signature follows: the grid and a fixed take.
        let workspace = stage.app.workspace.as_ref().unwrap();
        assert_eq!(workspace.song.bars.beat_at_bar(1), 7.0);
        let manifest = workspace.session.document().manifest();
        assert_eq!(
            ndms_session::session_scenes::fixed_take_beats(manifest, 2.0, 1.0),
            15.0
        );

        stage.act(Action::Stop);
        stage.settle();
        assert!(!stage.app.playback.playing);
        assert_eq!(stage.saved(), (160.0, 7, 8));
        assert_eq!(stage.heard().session_bpm, 160.0);
        // A later scene without a tempo leaves it alone.
        stage.launch(1);
        stage.scene_runs(1);
        assert_eq!(stage.saved(), (160.0, 3, 4));
        stage.launch(2);
        stage.scene_runs(2);
        assert_eq!(stage.saved(), (160.0, 3, 4));
        assert_eq!(stage.heard().session_bpm, 160.0);
    }

    #[test]
    fn a_running_transport_waits_for_the_boundary_and_a_cancelled_scene_changes_nothing() {
        let mut stage = Stage::playing(json!({"bpm": 120}));
        stage.launch(0);
        stage.run("beat 1", |app| {
            app.playback.snapshot.unwrap().position >= BEAT
        });
        assert_eq!(stage.saved(), (120.0, 4, 4));
        stage.act(Action::Studio(StudioPlayback::CancelScene(0)));
        stage.run("beat 5", |app| {
            app.playback.snapshot.unwrap().position >= 5 * BEAT
        });
        assert_eq!(stage.saved(), (120.0, 4, 4));
        assert!(!stage.app.dirty());

        stage.launch(0);
        stage.run("beat 7", |app| {
            app.playback.snapshot.unwrap().position >= 7 * BEAT
        });
        assert_eq!(stage.saved(), (120.0, 4, 4));
        stage.scene_runs(0);
        assert_eq!(stage.saved(), (160.0, 7, 8));
        // The launched clip plays on through the new tempo map.
        let before = stage.heard().session_beat;
        // The playhead keeps its sample, so beat 8 at 120 BPM is beat 32/3 at 160
        // (EngineSessionScenes.cpp 371-380, Transport.h 47-59).
        let boundary = 32.0 / 3.0;
        assert!((boundary..boundary + 0.5).contains(&before), "{before}");
        stage.run("the clip half a beat later", |app| {
            let heard = app.playback.snapshot.unwrap();
            assert_eq!(heard.active_scene, Some(0));
            assert!(heard.session_slots_active);
            heard.session_beat > before + 0.5
        });
    }

    #[test]
    fn a_signature_alone_keeps_the_running_graph() {
        let mut stage = Stage::playing(json!({"bpm": 120}));
        stage.launch(1);
        let ctx = stage.ctx.clone();
        let mut prepared = false;
        stage
            .clock
            .run_until(&mut stage.app, "the signature", |app| {
                app.tick(&ctx);
                prepared |= app.playback.pending.is_some();
                app.workspace.as_ref().unwrap().song.bars.beat_at_bar(1) == 3.0
            });
        assert_eq!(stage.saved(), (120.0, 3, 4));
        assert!(!prepared, "a new graph was prepared");
        stage.settle();
        assert_eq!(stage.heard().active_scene, Some(1));
        assert!(stage.app.dirty() && !stage.can_undo());
    }

    #[test]
    fn the_signature_outlasts_its_scene_until_a_hand_edit() {
        let mut stage = Stage::playing(json!({"bpm": 120}));
        stage.launch(1);
        stage.scene_runs(1);
        let heard = |stage: &Stage| {
            let meter = stage.heard().session_meter;
            meter.map_or(stage.saved().1, |meter| u64::from(meter.numerator))
        };
        assert_eq!((stage.saved().1, heard(&stage)), (3, 3));
        stage.act(Action::Studio(StudioPlayback::ReturnToArrangement));
        stage.run("the Arrangement", |app| {
            app.playback
                .snapshot
                .is_some_and(|snapshot| !snapshot.session_slots_active)
        });
        assert_eq!((stage.saved().1, heard(&stage)), (3, 3));

        stage.launch(1);
        stage.scene_runs(1);
        stage.act(Action::Commands(vec![Command::SetTimeSignature {
            numerator: 5,
            denominator: 4,
        }]));
        stage.settle();
        assert_eq!((stage.saved().1, heard(&stage)), (5, 5));
        stage.act(Action::Undo);
        stage.settle();
        assert_eq!((stage.saved().1, heard(&stage)), (3, 3));
    }

    #[test]
    fn markers_keep_the_bars_and_only_the_base_changes() {
        let markers = json!([
            {"bar": 0, "numerator": 6, "denominator": 8},
            {"bar": 2, "numerator": 5, "denominator": 4}
        ]);
        let mut stage = Stage::playing(json!({"bpm": 120, "meterMarkers": markers}));
        stage.launch(1);
        stage.scene_runs(1);
        assert_eq!(stage.saved(), (120.0, 3, 4));
        let workspace = stage.app.workspace.as_ref().unwrap();
        assert_eq!(
            workspace.session.document().manifest()["transport"]["meterMarkers"],
            markers
        );
        assert_eq!(workspace.song.bars.beat_at_bar(1), 3.0);
        assert_eq!(workspace.song.bars.beat_at_bar(3), 11.0);
    }

    #[test]
    fn a_drag_finishes_before_the_scene_clock_is_kept() {
        let mut stage = Stage::playing(json!({"bpm": 120}));
        let pointer = |pressed| Event::PointerButton {
            pos: pos2(10.0, 10.0),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let input = |event| RawInput {
            events: vec![event],
            ..Default::default()
        };
        stage.launch(0);
        let _ = stage.ctx.run(input(pointer(true)), |_| {});
        let before = stage.app.workspace.as_ref().unwrap().session.stamp();
        stage.scene_runs(0);
        assert_eq!(
            stage.app.workspace.as_ref().unwrap().session.stamp(),
            before
        );
        // The hand set the tempo last. The signature is still the scene's.
        stage.act(Action::Commands(vec![Command::SetTempo { bpm: 100.0 }]));
        let _ = stage.ctx.run(input(pointer(false)), |_| {});
        stage.settle();
        assert_eq!(stage.saved(), (100.0, 7, 8));
    }
}
