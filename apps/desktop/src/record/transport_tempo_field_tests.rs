// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tempo::Gesture;
use super::*;
use eframe::egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use ndms_session::Stamp;

type Widget = (Id, Rect, Stamp, bool, bool, bool, bool);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Update {
    Inline,
    BeforeDraw,
    AfterDraw,
}

struct UiCase {
    dir: tempfile::TempDir,
    app: Desktop,
    ctx: Context,
    clock: SteppedClock,
    time: f64,
    emitted: Option<Gesture>,
    observed_events: Vec<Event>,
}

impl UiCase {
    fn new() -> Self {
        Self::with_midi(false)
    }

    fn with_midi(midi: bool) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let dir = tempfile::tempdir().unwrap();
        let document = if midi {
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e41",
                    "transport":{"bpm":120},
                    "tracks":[{"type":1,"name":"Keys","volume":1.0,"armed":true,
                        "instrument":{"kind":0}}]
                }))
                .unwrap()
        } else {
            bus_project(dir.path(), json!({"bpm":120}))
        };
        let mut app = open(document, &ctx, dir.path());
        let track = track(&app, 0);
        accepted(
            &mut app,
            &ctx,
            Action::Commands(vec![Command::SetVolume { track, value: 0.5 }]),
        );
        let clock = SteppedClock::connect(&mut app);
        Self {
            dir,
            app,
            ctx,
            clock,
            time: 1.0,
            emitted: None,
            observed_events: Vec::new(),
        }
    }

    fn start(&mut self, tap_first: bool) {
        self.app.recording.settings.count_in_bars = 1;
        self.app
            .dispatch(Action::Recording(RecordingAction::Start), &self.ctx);
        assert!(self.app.playback.slot_count_pending());
        if tap_first {
            tap(&mut self.app, &self.ctx, 100.0);
            assert!(self.app.recording.tapped_tempo.is_some());
        }
        // The ordinary recording tick before the first output block cannot commit the tap.
        tick(&mut self.app, &self.ctx);
        self.clock.step();
        assert!(self.app.playback.slot_count_pending());
        assert!(self.app.take_follows_tempo());
    }

    fn complete_callback(&mut self) {
        for _ in 0..600 {
            if !self.app.playback.slot_count_pending() {
                assert!(capture(&self.app).count_in_waiting());
                return;
            }
            self.clock.step();
        }
        panic!("did not reach the completed callback");
    }

    fn frame(&mut self, label: &str, events: Vec<Event>, update: Update) -> Widget {
        self.frame_then(label, events, update, |_| {})
    }

    fn frame_then(
        &mut self,
        label: &str,
        events: Vec<Event>,
        update: Update,
        before_dispatch: impl FnOnce(&mut Self),
    ) -> Widget {
        if update == Update::BeforeDraw {
            tick(&mut self.app, &self.ctx);
        }
        self.time += 0.04;
        let input = RawInput {
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 720.0))),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut draws = 0;
        let _ = self.ctx.run(input, |ctx| {
            draws += 1;
            self.observed_events = ctx.input(|input| input.events.clone());
            actions.clear();
            ctx.data_mut(|d| d.remove::<Widget>(Id::new("tempo521-widget")));
            self.app.draw_test_transport(ctx, &mut actions);
        });
        let widget = self
            .ctx
            .data(|d| d.get_temp::<Widget>(Id::new("tempo521-widget")))
            .expect("the real transport must render its tempo field");
        let emitted: Vec<_> = actions
            .into_iter()
            .filter(|a| matches!(a, Action::TempoGesture(..) | Action::TempoField(_)))
            .collect();
        let gestures = emitted
            .iter()
            .filter_map(|action| match action {
                Action::TempoField(input) => Some(input.emitted()),
                Action::TempoGesture(stamp, Some(gesture)) => Some((*stamp, *gesture)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(gestures.len() <= 1, "duplicate widget input");
        self.emitted = gestures.first().map(|(_, gesture)| *gesture);
        let gesture_names = gestures
            .iter()
            .map(|(stamp, gesture)| {
                let text = match gesture {
                    Gesture::Drag { bpm, changed } => format!("Drag({bpm},{changed})"),
                    Gesture::Release { bpm, changed } => format!("Release({bpm},{changed})"),
                    Gesture::Set(bpm) => format!("Set({bpm})"),
                };
                format!("{stamp:?}:{text}")
            })
            .collect::<Vec<_>>();
        let audio = self.app.playback.recording_test_snapshot();
        let before = state(&self.app);
        if update == Update::AfterDraw {
            self.app.recording_tick(&self.ctx);
        }
        before_dispatch(self);
        let at_dispatch = state(&self.app);
        self.app.dispatch_frame_actions(&self.ctx, emitted);
        let after = state(&self.app);
        let audio_after = self.app.playback.recording_test_snapshot();
        assert_eq!(
            (audio.position, audio.session_beat),
            (audio_after.position, audio_after.session_beat)
        );
        eprintln!(
            "FRAME {label} update={update:?} draws={draws} sample={} beat={:.9} id={:?} draw_stamp={:?} enabled={} dragged={} stopped={} focused={} emitted={gesture_names:?} draw=[{before}] dispatch=[{at_dispatch}] after=[{after}]",
            audio.position,
            audio.session_beat,
            widget.0,
            widget.2,
            widget.3,
            widget.4,
            widget.5,
            widget.6
        );
        widget
    }

    fn stop_and_walk(&mut self, beat: f64, taps: bool) {
        self.app.recording_action(RecordingAction::Stop, &self.ctx);
        self.app.finish_take(&self.ctx);
        until(&mut self.app, &self.ctx, "settled UI take", |app| {
            !matches!(app.recording.phase, Phase::Finishing(..))
        });
        eprintln!("STOP {}", state(&self.app));
        let path = self.dir.path().join("ui-521.nota");
        assert!(self.app.save_to(&self.ctx, &path, false));
        let committed = session(&self.app).document().manifest().clone();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_tempo(&reopened, beat, 140.0);
        for path in ["transport", "master", "tracks"] {
            assert_eq!(reopened.document().manifest()[path], committed[path]);
        }
        eprintln!("REOPEN {}", session_state(&reopened));

        let mut undo_tempos = Vec::new();
        while session(&self.app).can_undo() {
            accepted(&mut self.app, &self.ctx, Action::Undo);
            undo_tempos.push(tempo_at(session(&self.app), beat));
            eprintln!("UNDO {} {}", undo_tempos.len(), state(&self.app));
        }
        let mut redo_tempos = Vec::new();
        while session(&self.app).can_redo() {
            accepted(&mut self.app, &self.ctx, Action::Redo);
            redo_tempos.push(tempo_at(session(&self.app), beat));
            eprintln!("REDO {} {}", redo_tempos.len(), state(&self.app));
        }
        let mut expected_redo = vec![120.0];
        if taps {
            expected_redo.push(100.0);
        }
        expected_redo.push(140.0);
        if beat > 0.0 {
            expected_redo.push(140.0);
        }
        let expected_undo = expected_redo
            .iter()
            .rev()
            .skip(1)
            .copied()
            .chain([120.0])
            .collect::<Vec<_>>();
        assert_eq!(undo_tempos, expected_undo);
        assert_eq!(redo_tempos, expected_redo);
        assert_eq!(session(&self.app).document().manifest(), &committed);
    }

    fn press(&mut self) -> (Widget, Pos2) {
        self.frame("layout", vec![], Update::Inline);
        let pos = self.frame("ready", vec![], Update::Inline).1.center();
        let widget = self.frame(
            "press",
            vec![Event::PointerMoved(pos), pointer(pos, true)],
            Update::Inline,
        );
        (widget, pos)
    }

    fn draft(&mut self, pos: Pos2, text: &str) {
        self.frame("edit", vec![pointer(pos, false)], Update::Inline);
        self.frame(
            "text",
            vec![
                key(
                    Key::A,
                    Modifiers {
                        ctrl: true,
                        command: true,
                        ..Modifiers::NONE
                    },
                ),
                Event::Text(text.into()),
            ],
            Update::Inline,
        );
    }
}

fn session_state(session: &ProjectSession) -> String {
    let doc = session.document().manifest();
    format!(
        "stamp={:?} depth={:?} bpm={} lane={} clips={}",
        session.stamp(),
        session.history_depth(),
        doc["transport"]["bpm"],
        doc["master"]["automation"],
        doc["tracks"][1]["audioClips"]
            .as_array()
            .map_or(0, Vec::len)
    )
}

fn state(app: &Desktop) -> String {
    format!(
        "{} pending={}",
        session_state(session(app)),
        app.recording.tapped_tempo.is_some()
    )
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn tempo_at(session: &ProjectSession, beat: f64) -> f64 {
    session.playback_tempo().unwrap().clock_bpm(beat)
}

fn assert_tempo(session: &ProjectSession, beat: f64, value: f64) {
    let map = session.playback_tempo().unwrap();
    assert_eq!(map.clock_bpm(beat), value);
    assert_eq!(map.has_tempo_lane(), beat > 0.0);
    if beat > 0.0 {
        assert_eq!(map.bpm_before(beat), 120.0);
        let points = map
            .change_beats()
            .filter(|&point| point > 0.0)
            .collect::<Vec<_>>();
        assert_eq!(points.as_slice(), &[beat]);
    }
}

fn valid_edit(numeric: bool) {
    for taps in [false, true] {
        for done in [false, true] {
            for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
                eprintln!("CASE numeric={numeric} tap={taps} done={done} update={update:?}");
                let mut ui = UiCase::new();
                ui.start(taps);
                let (pressed, pos) = ui.press();
                assert!(pressed.3, "the edit started on an enabled field");
                let moved = pos - vec2(0.0, 40.0);
                let events = if numeric {
                    ui.draft(pos, "140");
                    vec![key(Key::Enter, Modifiers::NONE)]
                } else {
                    ui.frame("drag", vec![Event::PointerMoved(moved)], Update::Inline);
                    assert!(matches!(
                        ui.emitted,
                        Some(Gesture::Drag {
                            bpm: 140.0,
                            changed: true
                        })
                    ));
                    vec![pointer(moved, false)]
                };
                if done {
                    ui.complete_callback();
                }
                let audio = ui.app.playback.recording_test_snapshot();
                assert_eq!(audio.position, if done { 256 } else { 0 });
                let commit = ui.frame("commit", events, update);
                if !taps && done && update != Update::BeforeDraw {
                    assert!(
                        ui.emitted.is_none(),
                        "without queued TAP the field remains disabled"
                    );
                    assert_eq!(session(&ui.app).history_depth(), (1, 0));
                    continue;
                }
                assert_eq!(commit.0, pressed.0);
                if numeric {
                    assert!(
                        matches!(ui.emitted, Some(Gesture::Set(140.0))),
                        "the field must emit Set"
                    );
                } else {
                    assert!(
                        matches!(
                            ui.emitted,
                            Some(Gesture::Release {
                                bpm: 140.0,
                                changed: true
                            })
                        ),
                        "the field must emit Release"
                    );
                }
                let depth = (if taps { 3 } else { 2 }, 0);
                assert_eq!(session(&ui.app).history_depth(), depth);
                assert_tempo(session(&ui.app), audio.session_beat, 140.0);
                ui.frame("duplicate", vec![pointer(moved, false)], Update::Inline);
                assert!(ui.emitted.is_none());
                assert_eq!(session(&ui.app).history_depth(), depth);
                ui.stop_and_walk(audio.session_beat, taps);
            }
        }
    }
}

#[test]
fn transport_drag_survives_only_its_queued_arrangement_tap() {
    valid_edit(false);
}

#[test]
fn transport_numeric_survives_only_its_queued_arrangement_tap() {
    valid_edit(true);
}

#[test]
fn transport_tap_does_not_revive_an_invalid_tempo_edit() {
    for condition in [
        "disabled numeric",
        "disabled drag",
        "cancelled numeric",
        "cancelled drag",
        "another edit",
        "non-finite numeric",
    ] {
        eprintln!("CASE reject {condition}");
        let mut ui = UiCase::new();
        ui.start(true);
        let disabled = condition.starts_with("disabled");
        if disabled {
            ui.complete_callback();
        }
        let (pressed, pos) = ui.press();
        assert_eq!(pressed.3, !disabled);
        let moved = pos - vec2(0.0, 40.0);
        let numeric = condition.ends_with("numeric");
        let events = if numeric {
            let text = if condition == "non-finite numeric" {
                "NaN"
            } else {
                "140"
            };
            ui.draft(pos, text);
            vec![key(Key::Enter, Modifiers::NONE)]
        } else {
            ui.frame("drag", vec![Event::PointerMoved(moved)], Update::Inline);
            vec![pointer(moved, false)]
        };
        if condition.starts_with("cancelled") {
            ui.frame(
                "cancel",
                vec![key(Key::Escape, Modifiers::NONE)],
                Update::Inline,
            );
        }
        if condition == "another edit" {
            let track = track(&ui.app, 0);
            accepted(
                &mut ui.app,
                &ui.ctx,
                Action::Commands(vec![Command::SetVolume { track, value: 0.7 }]),
            );
        }
        let beat = ui.app.playback.recording_test_snapshot().session_beat;
        ui.frame("reject", events, Update::BeforeDraw);
        assert!(ui.emitted.is_none(), "{condition}");
        assert_eq!(
            session(&ui.app).history_depth(),
            (if condition == "another edit" { 3 } else { 2 }, 0),
            "{condition}"
        );
        assert_tempo(session(&ui.app), beat, 100.0);
    }
}

#[test]
fn emitted_transport_tempo_does_not_follow_an_unrelated_dispatch_revision() {
    for replace_project in [false, true] {
        let mut ui = UiCase::new();
        ui.start(true);
        let (_, pos) = ui.press();
        ui.draft(pos, "140");
        ui.frame_then(
            "late unrelated revision",
            vec![key(Key::Enter, Modifiers::NONE)],
            Update::AfterDraw,
            |ui| {
                if replace_project {
                    let doc = session(&ui.app).document().clone();
                    ui.app.workspace.as_mut().unwrap().session = ProjectSession::new(doc);
                } else {
                    let track = track(&ui.app, 0);
                    accepted(
                        &mut ui.app,
                        &ui.ctx,
                        Action::Commands(vec![Command::SetVolume { track, value: 0.7 }]),
                    );
                }
            },
        );
        assert!(matches!(ui.emitted, Some(Gesture::Set(140.0))));
        assert_tempo(session(&ui.app), 0.0, 100.0);
        assert_eq!(
            session(&ui.app).history_depth(),
            (if replace_project { 0 } else { 3 }, 0)
        );
    }
}

fn step_recording(ui: &mut UiCase, blocks: usize) {
    for _ in 0..blocks {
        ui.app.recording.wait_for_writers();
        ui.app.playback.wait_for_prepared_graph();
        tick(&mut ui.app, &ui.ctx);
        capture(&ui.app).wait_for_audio();
        ui.clock.step();
    }
}

fn recorded_midi(session: &ProjectSession) -> (Value, u64, u64) {
    let map = session.playback_tempo().unwrap();
    let clips = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    let [clip] = clips.as_slice() else {
        panic!("expected one take: {clips:?}")
    };
    let [note] = clip["notes"].as_array().unwrap().as_slice() else {
        panic!("expected one recorded note: {clip:?}")
    };
    assert_eq!(note["pitch"], 61);
    let on = clip["startBeat"].as_f64().unwrap() + note["start"].as_f64().unwrap();
    let off = on + note["length"].as_f64().unwrap();
    (
        clip.clone(),
        map.beat_to_frame(on, RATE),
        map.beat_to_frame(off, RATE),
    )
}

fn same_time_recording(midi: bool) {
    use crate::record::stepped::{BLOCK, host_time};

    let mut edit_failures = Vec::new();
    let mut recording_failures = Vec::new();
    for numeric in [false, true] {
        for done in [false, true] {
            let mut pcm_reference = None;
            let mut midi_reference = None;
            let mut time_reference = None;
            for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
                let case = format!("midi={midi} numeric={numeric} done={done} update={update:?}");
                let mut ui = UiCase::with_midi(midi);
                ui.start(true);
                let (pressed, pos) = ui.press();
                assert!(pressed.3, "{case}: field must initially be enabled");
                let moved = pos - vec2(0.0, 40.0);
                let input = if numeric {
                    ui.draft(pos, "140");
                    key(Key::Enter, Modifiers::NONE)
                } else {
                    ui.frame("drag", vec![Event::PointerMoved(moved)], Update::Inline);
                    assert!(matches!(
                        ui.emitted,
                        Some(Gesture::Drag {
                            bpm: 140.0,
                            changed: true
                        })
                    ));
                    pointer(moved, false)
                };
                if done {
                    ui.complete_callback();
                }
                let input_time = ui.app.playback.recording_test_snapshot();
                assert_eq!(input_time.position, if done { 256 } else { 0 });
                let widget = ui.frame("same-time commit", vec![input], update);
                let changed = if numeric {
                    matches!(ui.emitted, Some(Gesture::Set(140.0)))
                } else {
                    matches!(
                        ui.emitted,
                        Some(Gesture::Release {
                            bpm: 140.0,
                            changed: true
                        })
                    )
                };
                let map = session(&ui.app).playback_tempo().unwrap();
                let effective = map.clock_bpm(input_time.session_beat);
                let depth = session(&ui.app).history_depth();
                let same_id = widget.0 == pressed.0;
                if !changed
                    || !same_id
                    || effective != 140.0
                    || depth != (3, 0)
                    || map.has_tempo_lane() != done
                {
                    edit_failures.push(format!("{case}: emitted={changed} same_id={same_id} bpm={effective} history={depth:?}"));
                }
                eprintln!(
                    "SAME_TIME_EDIT {case} frame={} beat={:.12} emitted={changed} same_id={same_id} bpm={effective} history={depth:?}",
                    input_time.position, input_time.session_beat
                );

                // Count-in and completed-start groups have separate references.
                if !done {
                    ui.complete_callback();
                }
                tick(&mut ui.app, &ui.ctx);
                let start = ui.app.playback.recording_test_snapshot();
                if midi {
                    step_recording(&mut ui, 20);
                    for released in [false, true] {
                        ui.app.recording.record_virtual_midi(
                            host_time(),
                            crate::held_input::Input::KEYBOARD,
                            event(0, released),
                        );
                        step_recording(&mut ui, 40);
                    }
                } else {
                    step_recording(&mut ui, 120);
                }
                let end = ui.app.playback.recording_test_snapshot();
                let frames = (
                    input_time.position,
                    input_time.session_beat.to_bits(),
                    start.position,
                    end.position,
                );
                let same_frames = *time_reference.get_or_insert(frames) == frames;
                if !same_frames {
                    recording_failures.push(format!(
                        "{case}: unequal operation or capture interval {frames:?}"
                    ));
                }
                stop_take(&mut ui.app, &ui.ctx);
                assert_landed(&ui.app);
                if midi {
                    let notes = recorded_midi(session(&ui.app));
                    let expected = (start.position + 20 * BLOCK, start.position + 60 * BLOCK);
                    let note_frames = (notes.1, notes.2);
                    let reference = midi_reference.get_or_insert_with(|| notes.clone());
                    eprintln!(
                        "SAME_TIME_MIDI {case} window={}..{} note_frames={note_frames:?} expected={expected:?} same_frames={same_frames}",
                        start.position, end.position
                    );
                    if note_frames != expected || (same_frames && &notes != reference) {
                        recording_failures.push(format!("{case}: MIDI note frames={note_frames:?} expected={expected:?} or note content differs"));
                    }
                    let file = ui.dir.path().join("same-time-midi.nota");
                    assert!(ui.app.save_to(&ui.ctx, &file, false));
                    let reopened = ProjectSession::new(ProjectDocument::open(&file).unwrap());
                    assert_eq!(recorded_midi(&reopened), notes);
                } else {
                    let pcm = recorded(&ui.app);
                    assert!(pcm.1.len() > RATE as usize);
                    assert!(pcm.1.iter().any(|frame| *frame != [0.0; 2]));
                    let reference = pcm_reference.get_or_insert_with(|| pcm.clone());
                    eprintln!(
                        "SAME_TIME_PCM {case} window={}..{} take_start={} pcm_frames={} same_frames={same_frames}",
                        start.position,
                        end.position,
                        pcm.0,
                        pcm.1.len()
                    );
                    if same_frames && (pcm.0 != reference.0 || pcm.1.len() != reference.1.len()) {
                        recording_failures.push(format!("{case}: PCM take extent differs"));
                    } else if same_frames
                        && let Some(frame) = pcm
                            .1
                            .iter()
                            .zip(&reference.1)
                            .position(|(a, b)| a.map(f32::to_bits) != b.map(f32::to_bits))
                    {
                        recording_failures.push(format!(
                            "{case}: PCM differs at project frame {}",
                            pcm.0 + frame
                        ));
                    }
                }
            }
        }
    }
    eprintln!(
        "SAME_TIME_RESULT midi={midi} edit_failures={edit_failures:?} recording_failures={recording_failures:?}"
    );
    assert!(
        edit_failures.is_empty() && recording_failures.is_empty(),
        "same-time transport recording matrix"
    );
}

#[test]
fn real_transport_orders_preserve_same_time_pcm() {
    same_time_recording(false);
}

#[test]
fn real_transport_orders_preserve_same_time_midi() {
    same_time_recording(true);
}

#[test]
fn transport_numeric_rejects_non_finite_text_before_clamping() {
    for (text, expected) in [
        ("NaN", None),
        ("+inf", None),
        ("-inf", None),
        ("1e999", None),
        ("-1e999", None),
        ("1e308", Some(300.0)),
        ("−1e308", Some(20.0)),
        (" 1 4 0 ", Some(140.0)),
    ] {
        for taps in [false, true] {
            for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
                let mut ui = UiCase::new();
                ui.start(taps);
                let (_, pos) = ui.press();
                ui.draft(pos, text);
                ui.frame(
                    "numeric text",
                    vec![key(Key::Enter, Modifiers::NONE)],
                    update,
                );
                let at_dispatch = bpm(&ui.app);
                let depth_at_dispatch = session(&ui.app).history_depth();
                let actual = match ui.emitted {
                    Some(Gesture::Set(bpm)) => Some(bpm),
                    None => None,
                    Some(_) => panic!("numeric field emitted a drag"),
                };
                // Inline invalid input leaves the independent TAP for the ordinary tick.
                tick(&mut ui.app, &ui.ctx);
                let base = if taps { 100.0 } else { 120.0 };
                let final_bpm = bpm(&ui.app);
                let depth = session(&ui.app).history_depth();
                eprintln!(
                    "NUMERIC_TEXT text={text:?} tap={taps} update={update:?} emitted={actual:?} dispatch_bpm={at_dispatch} dispatch_depth={depth_at_dispatch:?} final_bpm={final_bpm} history={depth:?}"
                );
                assert_eq!(actual, expected, "{text:?} {taps} {update:?}");
                assert_eq!(final_bpm, expected.unwrap_or(base));
                assert_eq!(
                    depth,
                    (1 + usize::from(taps) + usize::from(expected.is_some()), 0)
                );
                if expected.is_some() {
                    accepted(&mut ui.app, &ui.ctx, Action::Undo);
                    assert_eq!(bpm(&ui.app), base);
                    accepted(&mut ui.app, &ui.ctx, Action::Redo);
                    assert_eq!(bpm(&ui.app), final_bpm);
                }
            }
        }
    }
}

#[test]
fn transport_numeric_same_value_compares_queued_tap_order() {
    let mut mismatches = Vec::new();
    for (case, text) in [
        ("explicit120", Some("120")),
        ("unchanged_enter", None),
        ("explicit100", Some("100")),
        ("focus_only", None),
        ("leave_unchanged", None),
        ("escape", Some("140")),
    ] {
        for taps in [true, false] {
            let mut reference = None;
            for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
                let mut ui = UiCase::new();
                ui.start(taps);
                let (pressed, pos) = ui.press();
                assert!(pressed.3);
                let initial = session(&ui.app).stamp();
                assert_eq!(bpm(&ui.app), 120.0);
                let draft = if let Some(text) = text {
                    ui.draft(pos, text);
                    assert!(ui.observed_events.iter().any(|event| {
                        matches!(event, Event::Key { key: Key::A, pressed: true, modifiers, .. }
                            if modifiers.command)
                    }));
                    assert!(
                        ui.observed_events
                            .iter()
                            .any(|event| { matches!(event, Event::Text(value) if value == text) })
                    );
                    eprintln!(
                        "SAME_VALUE_DRAFT text={text:?} events={:?}",
                        ui.observed_events
                    );
                    ui.frame("verify draft focus", vec![], Update::Inline)
                } else {
                    ui.frame(
                        "unchanged text edit",
                        vec![pointer(pos, false)],
                        Update::Inline,
                    )
                };
                assert!(draft.6, "the numeric editor must own focus before Enter");
                let audio = ui.app.playback.recording_test_snapshot();
                assert_eq!(audio.position, 0);
                eprintln!(
                    "SAME_VALUE_ENTER text={text:?} tap={taps} update={update:?} before=[{}]",
                    state(&ui.app)
                );
                let outside = pos + vec2(0.0, 150.0);
                let events = match case {
                    "focus_only" => vec![],
                    "leave_unchanged" => vec![Event::PointerMoved(outside), pointer(outside, true)],
                    "escape" => vec![key(Key::Escape, Modifiers::NONE)],
                    _ => vec![key(Key::Enter, Modifiers::NONE)],
                };
                let rendered = ui.frame("same-value completion", events, update);
                let expected_event = match case {
                    "focus_only" => None,
                    "leave_unchanged" => Some(pointer(outside, true)),
                    "escape" => Some(key(Key::Escape, Modifiers::NONE)),
                    _ => Some(key(Key::Enter, Modifiers::NONE)),
                };
                if let Some(event) = expected_event {
                    assert!(ui.observed_events.contains(&event));
                }
                eprintln!(
                    "SAME_VALUE_DISPATCH case={case} text={text:?} update={update:?} focused={} events={:?} state=[{}]",
                    rendered.6,
                    ui.observed_events,
                    state(&ui.app)
                );
                // An Enter that emits nothing leaves Inline TAP pending until the next normal update.
                tick(&mut ui.app, &ui.ctx);
                let after = ui.app.playback.recording_test_snapshot();
                assert_eq!(
                    (audio.position, audio.session_beat),
                    (after.position, after.session_beat)
                );
                assert!(ui.app.recording.tapped_tempo.is_none());
                let snapshot = |app: &Desktop| {
                    let session = session(app);
                    (
                        bpm(app),
                        session.stamp().revision - initial.revision,
                        session.history_depth(),
                    )
                };
                let final_state = snapshot(&ui.app);
                let mut undo = Vec::new();
                for _ in 0..final_state.2.0 {
                    accepted(&mut ui.app, &ui.ctx, Action::Undo);
                    undo.push(snapshot(&ui.app));
                    eprintln!(
                        "SAME_VALUE_UNDO step={} state=[{}]",
                        undo.len(),
                        state(&ui.app)
                    );
                }
                let mut redo = Vec::new();
                for _ in 0..final_state.2.0 {
                    accepted(&mut ui.app, &ui.ctx, Action::Redo);
                    redo.push(snapshot(&ui.app));
                    eprintln!(
                        "SAME_VALUE_REDO step={} state=[{}]",
                        redo.len(),
                        state(&ui.app)
                    );
                }
                let outcome = (final_state, undo, redo);
                eprintln!(
                    "SAME_VALUE_FINAL case={case} text={text:?} tap={taps} update={update:?} sample={} beat={:.12} outcome={outcome:?}",
                    audio.position, audio.session_beat
                );
                let inline = reference.get_or_insert_with(|| outcome.clone());
                if &outcome != inline {
                    mismatches.push(format!("text={text:?} TAP={taps} update={update:?}: {outcome:?} vs Inline {inline:?}"));
                }
                let (expected, steps) = match (taps, case) {
                    (true, "explicit120") => (120.0, 3),
                    (true, _) => (100.0, 2),
                    (false, "explicit100") => (100.0, 2),
                    (false, _) => (120.0, 1),
                };
                if (final_state.0, final_state.2.0) != (expected, steps) {
                    mismatches.push(format!("case={case} TAP={taps} update={update:?}: {final_state:?}, expected {expected} BPM/{steps} undo steps"));
                }
                if taps
                    && case == "explicit120"
                    && (outcome.1.first().map(|step| step.0) != Some(100.0)
                        || outcome.2.last().map(|step| step.0) != Some(120.0))
                {
                    mismatches.push(format!(
                        "case={case} update={update:?}: expected manual undo 100 BPM, redo 120 BPM"
                    ));
                }
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "same-value order differences: {mismatches:#?}"
    );
}

#[test]
fn transport_numeric_same_raw_input_preserves_authored_repeat() {
    let mut mismatches = Vec::new();
    for typed in [true, false] {
        for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
            let mut ui = UiCase::new();
            ui.start(true);
            let (pressed, pos) = ui.press();
            assert!(pressed.3);
            let opened = ui.frame(
                "open numeric editor",
                vec![pointer(pos, false)],
                Update::Inline,
            );
            assert!(opened.6);
            let select_all = key(
                Key::A,
                Modifiers {
                    ctrl: true,
                    command: true,
                    ..Modifiers::NONE
                },
            );
            let selected = ui.frame(
                "select all numeric text",
                vec![select_all.clone()],
                Update::Inline,
            );
            assert!(selected.6);
            assert!(ui.observed_events.contains(&select_all));
            assert_eq!(bpm(&ui.app), 120.0);
            assert!(ui.app.recording.tapped_tempo.is_some());

            let position = ui.app.playback.recording_test_snapshot();
            assert_eq!(position.position, 0);
            let mut events = Vec::new();
            if typed {
                events.push(Event::Text("120".into()));
            }
            events.push(key(Key::Enter, Modifiers::NONE));
            eprintln!(
                "SAME_RAW_INPUT typed={typed} update={update:?} events={events:?} before=[{}]",
                state(&ui.app)
            );
            ui.frame("single RawInput completion", events.clone(), update);
            assert_eq!(ui.observed_events, events);
            let emitted = matches!(ui.emitted, Some(Gesture::Set(120.0)));
            eprintln!(
                "SAME_RAW_DISPATCH typed={typed} update={update:?} emitted120={emitted} after=[{}]",
                state(&ui.app)
            );
            tick(&mut ui.app, &ui.ctx);
            let settled = ui.app.playback.recording_test_snapshot();
            assert_eq!(
                (position.position, position.session_beat),
                (settled.position, settled.session_beat)
            );
            let final_bpm = bpm(&ui.app);
            let depth = session(&ui.app).history_depth();
            let pending = ui.app.recording.tapped_tempo.is_some();
            let expected = if typed {
                (120.0, (3, 0))
            } else {
                (100.0, (2, 0))
            };
            if (final_bpm, depth) != expected || emitted != typed || pending {
                mismatches.push(format!("typed={typed} {update:?}: emitted120={emitted} bpm={final_bpm} depth={depth:?} pending={pending}"));
            }
            accepted(&mut ui.app, &ui.ctx, Action::Undo);
            let undone = bpm(&ui.app);
            eprintln!(
                "SAME_RAW_UNDO typed={typed} update={update:?} [{}]",
                state(&ui.app)
            );
            accepted(&mut ui.app, &ui.ctx, Action::Redo);
            let redone = bpm(&ui.app);
            eprintln!(
                "SAME_RAW_REDO typed={typed} update={update:?} [{}]",
                state(&ui.app)
            );
            let expected_walk = if typed {
                (100.0, 120.0)
            } else {
                (120.0, 100.0)
            };
            if (undone, redone) != expected_walk {
                mismatches.push(format!(
                    "typed={typed} {update:?}: Undo/Redo BPM={undone}/{redone}"
                ));
            }
            eprintln!(
                "SAME_RAW_FINAL typed={typed} update={update:?} sample={} beat={:.12} emitted120={emitted} bpm={final_bpm} depth={depth:?} undo={undone} redo={redone}",
                position.position, position.session_beat
            );
        }
    }
    assert!(
        mismatches.is_empty(),
        "same RawInput differences: {mismatches:#?}"
    );
}

#[test]
fn transport_numeric_noop_delete_or_cut_keeps_only_queued_tap() {
    let mut mismatches = Vec::new();
    for (label, action) in [
        ("delete", key(Key::Delete, Modifiers::NONE)),
        ("cut", Event::Cut),
    ] {
        for update in [Update::Inline, Update::BeforeDraw, Update::AfterDraw] {
            let mut ui = UiCase::new();
            ui.start(true);
            let (pressed, pos) = ui.press();
            assert!(pressed.3);
            let opened = ui.frame(
                "open editor for no-op",
                vec![pointer(pos, false)],
                Update::Inline,
            );
            assert!(opened.6);
            let editor = ui.frame(
                "collapse selection at end",
                vec![key(Key::End, Modifiers::NONE)],
                Update::Inline,
            );
            assert!(editor.6);
            assert_eq!(opened.0, editor.0);
            let field_text = |ui: &UiCase| {
                ui.ctx
                    .data(|data| data.get_temp::<String>(editor.0))
                    .expect("the DragValue editor exposes its buffered input while editing")
            };
            let before = field_text(&ui);
            let cursor = eframe::egui::TextEdit::load_state(&ui.ctx, editor.0)
                .and_then(|state| state.cursor.char_range())
                .expect("the focused editor has a cursor");
            assert!(
                cursor.is_empty(),
                "the no-op probe must not have selected text"
            );
            assert_eq!(cursor.primary.index, before.chars().count());
            assert_eq!(bpm(&ui.app), 120.0);
            assert!(ui.app.recording.tapped_tempo.is_some());

            let events = vec![action.clone(), key(Key::Enter, Modifiers::NONE)];
            let position = ui.app.playback.recording_test_snapshot();
            assert_eq!(position.position, 0);
            eprintln!(
                "NOOP_RAW_INPUT action={label} update={update:?} events={events:?} text={before:?} cursor={cursor:?} before=[{}]",
                state(&ui.app)
            );
            let completed = ui.frame("no-op then Enter in one RawInput", events.clone(), update);
            assert_eq!(completed.0, editor.0);
            assert_eq!(ui.observed_events, events);
            let after = field_text(&ui);
            assert_eq!(
                before, after,
                "a text-changing operation is not a no-op control"
            );
            let emitted = ui.emitted.is_some();
            eprintln!(
                "NOOP_RAW_DISPATCH action={label} update={update:?} emitted={emitted} text_before={before:?} text_after={after:?} after=[{}]",
                state(&ui.app)
            );
            tick(&mut ui.app, &ui.ctx);
            let settled = ui.app.playback.recording_test_snapshot();
            assert_eq!(
                (position.position, position.session_beat),
                (settled.position, settled.session_beat)
            );
            let final_bpm = bpm(&ui.app);
            let depth = session(&ui.app).history_depth();
            let pending = ui.app.recording.tapped_tempo.is_some();
            accepted(&mut ui.app, &ui.ctx, Action::Undo);
            let undone = bpm(&ui.app);
            accepted(&mut ui.app, &ui.ctx, Action::Redo);
            let redone = bpm(&ui.app);
            eprintln!(
                "NOOP_RAW_FINAL action={label} update={update:?} sample={} beat={:.12} emitted={emitted} bpm={final_bpm} depth={depth:?} pending={pending} undo={undone} redo={redone}",
                position.position, position.session_beat
            );
            if emitted
                || final_bpm != 100.0
                || depth != (2, 0)
                || pending
                || (undone, redone) != (120.0, 100.0)
            {
                mismatches.push(format!("{label} {update:?}: emitted={emitted} bpm={final_bpm} depth={depth:?} pending={pending} undo={undone} redo={redone}"));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "no-op RawInput differences: {mismatches:#?}"
    );
}
