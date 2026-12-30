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
    /// A song with audio, effects or a loop plays on at its own tempo until the project has the
    /// scene's. Every other song already plays at it.
    fn scene_tempo_unheard(&self) -> bool {
        let bpm = self
            .scene_clock
            .as_ref()
            .and_then(|pending| pending.clock.bpm);
        bpm.zip(self.snapshot)
            .is_some_and(|(bpm, snapshot)| bpm != snapshot.session_bpm)
    }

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

    /// Keep the clock of a launched scene once the project can be edited. A dialog or a drag that
    /// began before the launch boundary finishes on its own revision. So does a take, unless it
    /// has to follow a tempo that only the project can give it.
    pub(crate) fn keep_scene_clock(&mut self, ctx: &Context) {
        let follows = self.take_follows_tempo() && self.playback.scene_tempo_unheard();
        if self.playback.scene_clock.is_none()
            || !self.controller_launch_available()
            || self.recording.busy() && !follows
            || self.parameter_recording_pending()
            || self.freeze.is_some()
            || ctx.input(|input| input.pointer.any_down())
        {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let session = &mut workspace.session;
        let Some(clock) = self.playback.take_scene_clock(session) else {
            return;
        };
        let (before, tempo, map) = (session.stamp(), bpm(session), session.playback_tempo());
        let meter = clock
            .meter
            .map(|meter| (meter.numerator, meter.denominator));
        match session.keep_scene_clock(before, clock.bpm, meter) {
            Ok(after) if after != before => {
                // The running graph already counts by the signature. A tempo needs new audio
                // positions, which the launched clips cross without a restart.
                if tempo == bpm(session) {
                    self.revision_changed_for_graph(ctx, GraphChange::PreserveRender);
                } else {
                    self.tempo_changed(map.ok().filter(|_| follows), ctx);
                }
            }
            Ok(_) => {}
            Err(error) => self.error("Could not keep the scene tempo", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, Event, Key, Modifiers, PointerButton, RawInput, pos2};
    use ndms_project::ProjectDocument;
    use ndms_session::Command;
    use serde_json::{Value, json};

    use crate::{
        Action, Desktop,
        record::{RecordingAction, stepped::SteppedClock},
        studio::StudioPlayback,
    };

    /// Frames in a beat at 120 BPM.
    const BEAT: u64 = 24_000;

    struct Stage {
        app: Desktop,
        ctx: Context,
        clock: SteppedClock,
    }

    impl Stage {
        fn new(transport: Value) -> Self {
            Self::with(transport, Value::Null)
        }

        /// A song with another track beside the one that holds the clips.
        fn with(transport: Value, track: Value) -> Self {
            let mut tracks = vec![json!({
                "type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 4, "notes": []},
                    {"scene": 1, "lengthBeats": 4, "notes": []},
                    {"scene": 2, "lengthBeats": 4, "notes": []}
                ]
            })];
            tracks.extend((!track.is_null()).then_some(track));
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
                    "tracks": tracks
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

        /// Hold the computer keyboard's first piano key.
        fn press_key(&mut self) {
            let input = RawInput {
                focused: true,
                events: vec![Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let _ = ctx.run(input, |ctx| self.app.typing_input(ctx));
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

    /// EngineSession.cpp 238-298 and EngineSessionScenes.cpp 372-387 ask nothing of the song.
    #[test]
    fn a_scene_sets_the_tempo_of_a_song_with_a_loop_effects_and_automation() {
        let mut stage = Stage::with(
            json!({"bpm": 120, "loopOn": true, "loopStart": 0, "loopEnd": 12}),
            json!({"type": 1, "instrument": {"kind": 0},
            "midiEffects": [{"kind": 0}], "devices": [{"builtinKind": 3}],
            "automation": [{"target": 0, "points": [{"beat": 0, "value": 0.5}]}],
            "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
                {"pitch": 60, "start": 0, "length": 3, "velocity": 0.75}
            ]}]}),
        );
        stage.app.playback.play_recording_test_clock();
        stage.settle();
        stage.launch(0);
        stage.scene_runs(0);
        assert_eq!(stage.saved(), (160.0, 7, 8));
        assert_eq!(stage.heard().session_bpm, 160.0);
        assert!(stage.heard().session_slots_active && !stage.can_undo());
        // Beat 4 at 120 BPM is beat 16/3 at 160, and the loop still ends on beat 12.
        let beat = stage.heard().session_beat;
        assert!((16.0 / 3.0..6.0).contains(&beat), "{beat}");
        let mut last = beat;
        stage.run("the loop's end", |app| {
            let beat = app.playback.snapshot.unwrap().session_beat;
            let wrapped = beat < last;
            assert!(!wrapped || last > 11.9, "{last}");
            last = beat;
            wrapped
        });
        assert_eq!(stage.heard().active_scene, Some(0));
    }

    /// Nota has one clock, so a scene's tempo never keeps a slot from recording.
    #[test]
    fn a_slot_records_at_the_tempo_that_a_scene_set() {
        for loops in [false, true] {
            let mut stage = Stage::with(
                json!({"bpm": 120, "loopOn": loops, "loopStart": 0, "loopEnd": 16}),
                json!({"type": 1, "armed": true, "instrument": {"kind": 0}}),
            );
            stage.launch(0);
            stage.scene_runs(0);
            assert_eq!(stage.saved(), (160.0, 7, 8));
            let session = &stage.app.workspace.as_ref().unwrap().session;
            let track = session.track_id(1).unwrap();
            stage.act(Action::Recording(RecordingAction::RecordSlot {
                track,
                scene: 2,
            }));
            assert!(stage.app.recording.capturing(), "loop {loops}");
            // The take starts on the next launch boundary, beat 4. A key that is down there is
            // recorded from it.
            let at = |beat: f64| {
                move |app: &Desktop| app.playback.snapshot.unwrap().session_beat >= beat
            };
            stage.run("beat 2", at(2.0));
            stage.press_key();
            stage.run("beat 6", at(6.0));
            stage.act(Action::Recording(RecordingAction::Stop));
            stage.run("the end of the take", |app| !app.recording.capturing());
            stage.run("the landed take", |app| {
                let session = &app.workspace.as_ref().unwrap().session;
                session.document().manifest()["tracks"][1]["sessionSlots"].is_array()
            });
            let session = &stage.app.workspace.as_ref().unwrap().session;
            let slot = &session.document().manifest()["tracks"][1]["sessionSlots"][0];
            assert_eq!(slot["scene"], 2, "loop {loops}: {slot}");
            let note = &slot["notes"][0];
            for (field, expected) in [("start", 0.0), ("length", 2.0)] {
                let beats = note[field].as_f64().unwrap();
                assert!((beats - expected).abs() < 0.1, "loop {loops}: {note}");
            }
            assert_eq!(stage.saved(), (160.0, 7, 8));
        }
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
