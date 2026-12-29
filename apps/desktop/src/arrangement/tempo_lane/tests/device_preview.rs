// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::playback::piano_preview::{PianoPreview, Request};
use ndms_engine::Renderer;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use std::time::{Duration, Instant};

mod keys;
#[cfg(target_os = "linux")]
mod plugins;

struct Player {
    preview: PianoPreview,
    control: Control,
    audio: AudioEndpoint,
}

impl Player {
    fn new(session: &ProjectSession, beat: f64) -> Self {
        let document = session.playback_document().unwrap();
        Self::with(session, beat, Renderer::prepare(&document, 48_000).unwrap())
    }

    fn with(session: &ProjectSession, beat: f64, renderer: Renderer) -> Self {
        let stamp = session.stamp();
        let (mut control, mut audio) = connect(
            renderer,
            GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        );
        control.seek_beat(beat);
        control.play();
        audio.process(&mut [[0.; 2]; 256]);
        Self {
            preview: PianoPreview::default(),
            control,
            audio,
        }
    }

    fn update(&mut self, ui: &Harness) -> bool {
        let w = ui.app.workspace.as_ref().unwrap();
        let request = w
            .arrangement
            .automation_preview(w.session.stamp())
            .and_then(|edit| Request::automation(&w.session, edit));
        let active = request.is_some();
        self.preview
            .update(&ui.ctx, Some(&mut self.control), request)
            .unwrap();
        active
    }

    fn sample(&mut self) -> f32 {
        let mut block = [[0.; 2]; 128];
        self.audio.process(&mut block);
        let [left, right] = block[127];
        assert!(
            (right - 0.125 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5,
            "{right}"
        );
        left
    }

    fn hear(&mut self, ui: &Harness, inverted: bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(self.update(ui), "device drag never reached playback");
            let value = self.sample();
            if value.abs() > 0.1 && value.is_sign_negative() == inverted {
                break;
            }
            assert!(Instant::now() < deadline, "left channel stayed at {value}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn panel(end: f64) -> (tempfile::TempDir, Harness, Rect) {
    let automation = json!([
        {"target":2,"deviceIndex":0,"paramIndex":7,"tag":"original","points":[
            {"beat":4.,"value":0.},{"beat":8.,"value":end}]},
        {"target":2,"deviceIndex":0,"paramIndex":8,"points":[{"beat":0.,"value":0.}]}
    ]);
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([signal()]);
    manifest["tracks"][0]["devices"] = json!([utility()]);
    manifest["tracks"][0]["automation"] = automation;
    show(manifest, "Signal automation · Invert L")
}

fn utility() -> Value {
    json!({"builtinKind":4,
        "params":ndms_session::DeviceKind::Audio.builtin_parameter_defaults(4).unwrap()})
}

fn signal() -> Value {
    json!({"type":0,"name":"Signal","audioClips":[
        {"sample":"samples/test.wav","startBeat":0,"lengthFrames":288000}]})
}

fn show(manifest: Value, lane: &str) -> (tempfile::TempDir, Harness, Rect) {
    let (dir, document) = document(manifest);
    let (ui, canvas) = open(document, lane);
    (dir, ui, canvas)
}

fn document(mut manifest: Value) -> (tempfile::TempDir, ProjectDocument) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Synthetic.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, 0.125]; 288_000],
    }
    .write_wav_with_channels(&root.join("samples/test.wav"), 2)
    .unwrap();
    manifest["transport"]["bpm"] = json!(120.);
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(&root).unwrap();
    (dir, document)
}

fn open(document: ProjectDocument, lane: &str) -> (Harness, Rect) {
    let mut ui = Harness::new(document);
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    let view = ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(&view, lane);
    (ui, canvas)
}

fn press(ui: &mut Harness, from: Pos2, modifiers: Modifiers) {
    ui.time += 1.;
    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, modifiers),
        ],
        modifiers,
    );
}

fn release(ui: &mut Harness, to: Pos2, modifiers: Modifiers) {
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, modifiers)],
        modifiers,
    );
}

fn at(canvas: Rect, beat: f32, value: f32) -> Pos2 {
    pos2(
        canvas.left() + beat * 48.,
        canvas.bottom() - 4. - value * (canvas.height() - 8.),
    )
}

#[test]
fn f0993_device_range_is_audible_then_escape_restores_the_original_signal() {
    let (_dir, mut ui, canvas) = panel(0.);
    let original = ui.session().document().manifest().clone();
    let mut player = Player::new(ui.session(), 5.);
    assert!(player.sample() > 0.1);
    ui.drag(at(canvas, 3., 0.5), at(canvas, 9., 0.5), Modifiers::SHIFT);
    let start = at(canvas, 6., 0.15);
    let end = at(canvas, 6., 0.85);
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    player.hear(&ui, true);
    assert!(!ui.session().can_undo());
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert!(!player.update(&ui));
    assert!(player.sample() > 0.1);
    release(&mut ui, end, Modifiers::NONE);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());
    ui.drag(start, end, Modifiers::NONE);
    let mut after = Player::new(ui.session(), 5.);
    assert!(after.sample() < -0.1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());
}

#[test]
fn f1014_device_point_and_bend_preview_cancel_commit_and_reopen() {
    for bend in [false, true] {
        let (dir, mut ui, canvas) = panel(1.);
        let original = ui.session().document().manifest().clone();
        let mut player = Player::new(ui.session(), 5.);
        let modifiers = if bend {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        let from = at(canvas, if bend { 5. } else { 4. }, 0.);
        let to = at(canvas, if bend { 5. } else { 4. }, 1.);
        for cancel in [true, false] {
            assert!(player.sample() > 0.1);
            press(&mut ui, from, modifiers);
            ui.frame(vec![Event::PointerMoved(to)], modifiers);
            player.hear(&ui, true);
            assert_eq!(ui.session().document().manifest(), &original);
            assert!(!ui.session().can_undo());
            if cancel {
                ui.frame(vec![key(egui::Key::Escape, modifiers)], modifiers);
                assert!(!player.update(&ui));
                assert!(player.sample() > 0.1);
            }
            release(&mut ui, to, modifiers);
            assert!(!player.update(&ui));
            if cancel {
                assert_eq!(ui.session().document().manifest(), &original);
                assert!(!ui.session().can_undo());
            }
        }
        let edited = ui.session().document().manifest().clone();
        let lanes = &edited["tracks"][0]["automation"];
        assert_eq!(lanes[1], original["tracks"][0]["automation"][1]);
        let changed = &lanes[0]["points"][0];
        assert_eq!(lanes[0]["tag"], "original");
        assert_eq!(changed[if bend { "curve" } else { "value" }], 1.);
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.session().document().manifest(), &original);
        assert!(!ui.session().can_undo());
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(ui.session().document().manifest(), &edited);
        let saved = dir.path().join("Edited.nota");
        ndms_storage::save_as(ui.session().document(), &saved).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["automation"],
            *lanes
        );
        assert!(Player::new(&reopened, 5.).sample() < -0.1);
    }
}

#[test]
fn f1014_horizontal_point_moves_follow_the_latest_beat_and_cancel_on_return() {
    let (_dir, mut ui, canvas) = panel(1.);
    let mut player = Player::new(ui.session(), 5.);
    let start = at(canvas, 4., 0.);
    press(&mut ui, start, Modifiers::NONE);
    for (beat, invert) in [(1., true), (3., false), (1., true)] {
        ui.frame(
            vec![Event::PointerMoved(at(canvas, beat, 0.))],
            Modifiers::NONE,
        );
        player.hear(&ui, invert);
    }
    ui.frame(vec![Event::PointerMoved(start)], Modifiers::NONE);
    assert!(!player.update(&ui));
    assert!(player.sample() > 0.1);
    release(&mut ui, start, Modifiers::NONE);
    assert!(!ui.session().can_undo());
}

/// The second press of a double-click, held down.
fn press_twice(ui: &mut Harness, from: Pos2) {
    ui.time += 1.;
    ui.click(from, PointerButton::Primary);
    ui.frame(
        vec![pointer(from, PointerButton::Primary, true, Modifiers::NONE)],
        Modifiers::NONE,
    );
}

#[test]
fn f1014_a_double_press_adds_a_point_and_keeps_hold_of_it() {
    let (_dir, mut ui, canvas) = panel(0.);
    let original = ui.session().document().manifest().clone();
    let points = |ui: &Harness| {
        ui.session().document().manifest()["tracks"][0]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
            .collect::<Vec<_>>()
    };
    let (from, to) = (at(canvas, 6., 0.), at(canvas, 5., 1.));
    for cancel in [true, false] {
        let mut player = Player::new(ui.session(), 5.);
        assert!(player.sample() > 0.1);
        press_twice(&mut ui, from);
        assert_eq!(ui.session().document().manifest(), &original);
        ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
        player.hear(&ui, true);
        assert!(!ui.session().can_undo());
        if cancel {
            ui.frame(
                vec![key(egui::Key::Escape, Modifiers::NONE)],
                Modifiers::NONE,
            );
            assert!(!player.update(&ui));
            assert!(player.sample() > 0.1);
        }
        release(&mut ui, to, Modifiers::NONE);
        assert!(!player.update(&ui));
        if cancel {
            assert_eq!(ui.session().document().manifest(), &original);
        }
    }
    assert_eq!(points(&ui), [(4., 0.), (5., 1.), (8., 0.)]);
    let edited = ui.session().document().manifest().clone();
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &edited);

    // A new point stops at its neighbours.
    ui.app.dispatch(Action::Undo, &ui.ctx);
    press_twice(&mut ui, from);
    let past = at(canvas, 11., 0.);
    ui.frame(vec![Event::PointerMoved(past)], Modifiers::NONE);
    release(&mut ui, past, Modifiers::NONE);
    assert_eq!(points(&ui), [(4., 0.), (8., 0.), (8., 0.)]);
    ui.app.dispatch(Action::Undo, &ui.ctx);

    // On a point the second press removes it, and the rest of the press does nothing.
    press_twice(&mut ui, at(canvas, 8., 0.));
    assert_eq!(points(&ui), [(4., 0.)]);
    let away = at(canvas, 7., 1.);
    ui.frame(vec![Event::PointerMoved(away)], Modifiers::NONE);
    release(&mut ui, away, Modifiers::NONE);
    assert_eq!(points(&ui), [(4., 0.)]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    press_twice(&mut ui, at(canvas, 8., 0.));
    release(&mut ui, at(canvas, 8., 0.), Modifiers::NONE);
    assert_eq!(points(&ui), [(4., 0.)]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &original);

    // Two clicks far apart are two clicks.
    ui.time += 1.;
    ui.click(at(canvas, 2., 0.5), PointerButton::Primary);
    ui.click(at(canvas, 6., 0.5), PointerButton::Primary);
    assert_eq!(ui.session().document().manifest(), &original);
}

#[test]
fn f1014_a_lane_drag_is_heard_over_a_playing_session_slot() {
    let mut track = signal();
    track["devices"] = json!([utility()]);
    track["automation"] = json!([{"target":2,"deviceIndex":0,"paramIndex":7,"points":[
        {"beat":4.,"value":0.},{"beat":64.,"value":0.}]}]);
    track["sessionSlots"] = json!([{"scene":0,"lengthBeats":8,"loop":true,
        "audio":{"sample":"samples/test.wav","startBeat":0,"lengthFrames":192000}}]);
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([track]);
    manifest["session"]["launchQuant"] = json!(0.01);
    let (_dir, mut ui, canvas) = show(manifest, "Signal automation · Invert L");
    let mut player = Player::new(ui.session(), 1.);
    let stamp = player.control.snapshot().stamp;
    player.control.queue_slot(stamp, 0, 0).unwrap();
    for _ in 0..40 {
        player.audio.process(&mut [[0.; 2]; 128]);
    }
    assert!(player.control.snapshot().session_slots_active);
    assert!(player.sample() > 0.1);
    let (start, end) = (at(canvas, 4., 0.), at(canvas, 4., 1.));
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    player.hear(&ui, true);
    assert!(player.control.snapshot().session_slots_active);
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert!(!player.update(&ui));
    assert!(player.sample() > 0.1);
    release(&mut ui, end, Modifiers::NONE);
    assert!(!ui.session().can_undo());
}

#[test]
fn f1014_stop_keeps_and_project_replacement_discards_device_edits_in_flight() {
    let (_dir, mut ui, canvas) = panel(0.);
    let mut player = Player::new(ui.session(), 5.);
    let start = at(canvas, 4., 0.);
    let end = at(canvas, 4., 1.);
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    player.hear(&ui, true);
    player.control.stop_at_beat(5.);
    let mut silence = [[1.; 2]; 128];
    player.audio.process(&mut silence);
    assert!(silence.iter().all(|frame| *frame == [0.; 2]));
    player.update(&ui);
    player.control.play();
    player.audio.process(&mut [[0.; 2]; 256]);
    // Nota writes the held point into the engine lane (ArrangementView.Automation.cs:478-516),
    // which it reads on every block, stopped or not (RenderMainAudio.cpp:71-74).
    assert!(player.sample() < -0.1);
    assert!(player.update(&ui));
    let (_next_dir, next, _) = panel(0.);
    let mut next_player = Player::new(next.session(), 5.);
    next_player.preview = player.preview;
    for _ in 0..10 {
        assert!(next_player.update(&ui));
        assert!(next_player.sample() > 0.1);
    }
    assert!(!next_player.update(&next));
    assert!(next_player.sample() > 0.1);
    assert!(!next.session().can_undo());
    assert!(!ui.session().can_undo());
}

/// A control that took over stops the lane from being read, edited or not, until it is resumed
/// (EngineAutomationWrite.cpp:174-200).
#[test]
fn f1028_a_control_moved_during_a_lane_drag_wins_until_the_lane_is_resumed() {
    let (_dir, mut ui, canvas) = panel(0.);
    let track = ui.session().track_id(0).unwrap();
    let kind = ndms_session::DeviceKind::Audio;
    let device = ui.session().device_id(track, kind, 0).unwrap();
    let (start, end) = (at(canvas, 4., 0.), at(canvas, 4., 1.));
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    let mut player = Player::new(ui.session(), 5.);
    player.hear(&ui, true);
    // A MIDI controller sets the parameter while the pointer still holds the point.
    let controller = Action::ControllerCommands(vec![ndms_session::Command::SetDeviceParameter {
        device,
        index: 7,
        value: 0.,
    }]);
    ui.app.dispatch(controller, &ui.ctx);
    let mut player = Player::new(ui.session(), 5.);
    let mut stays_manual = |ui: &Harness| {
        for _ in 0..20 {
            assert!(!player.update(ui));
            assert!(player.sample() > 0.1);
        }
    };
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    stays_manual(&ui);
    release(&mut ui, end, Modifiers::NONE);
    // The overridden lane can still be drawn, silently.
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    stays_manual(&ui);
    release(&mut ui, end, Modifiers::NONE);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"][0]["points"][0]["value"],
        1.
    );
    assert!(Player::new(ui.session(), 5.).sample() > 0.1);
    let stamp = ui.session().stamp();
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace
        .session
        .reenable_automation(stamp, Some(track), Some(0))
        .unwrap();
    assert!(Player::new(ui.session(), 5.).sample() < -0.1);
}

/// A press that takes hold of nothing moves the stopped playhead, unsnapped
/// (ArrangementView.AutoEditor.cs:189-198, ArrangementView.AutoRangeMove.cs:87-92).
#[test]
fn f1014_a_click_beside_the_curve_moves_only_a_stopped_playhead() {
    let (_dir, mut ui, canvas) = panel(0.);
    let original = ui.session().document().manifest().clone();
    let click = |ui: &mut Harness, beat: f32, value: f32, modifiers: Modifiers| {
        ui.app.dispatch(Action::Seek(2.), &ui.ctx);
        let at = at(canvas, beat, value);
        press(ui, at, modifiers);
        release(ui, at, modifiers);
        ui.app.playback.beat
    };
    assert!((click(&mut ui, 6.3, 1., Modifiers::NONE) - 6.3).abs() < 0.02);
    // A point or a selection takes the press instead.
    assert_eq!(click(&mut ui, 4., 0., Modifiers::NONE), 2.);
    assert_eq!(click(&mut ui, 6.3, 1., Modifiers::SHIFT), 2.);

    // A click inside a selected range clears it as well.
    let (from, to) = (at(canvas, 5., 1.), at(canvas, 7., 1.));
    ui.drag(from, to, Modifiers::SHIFT);
    assert!((click(&mut ui, 6.3, 1., Modifiers::NONE) - 6.3).abs() < 0.02);

    ui.app.dispatch(Action::Seek(2.), &ui.ctx);
    ui.app.playback.playing = true;
    press(&mut ui, at(canvas, 6.3, 1.), Modifiers::NONE);
    assert!(ui.app.playback.beat < 6.);
    assert_eq!(ui.session().document().manifest(), &original);
}

#[test]
fn f0993_master_and_second_track_devices_reach_their_own_node() {
    for master in [true, false] {
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"name":"Spare"}, signal()]);
        let (owner, lane) = if master {
            (&mut manifest["master"], "Master automation · Invert L")
        } else {
            (&mut manifest["tracks"][1], "Signal automation · Invert L")
        };
        owner["devices"] = json!([utility()]);
        owner["automation"] = json!([{"target":2,"deviceIndex":0,"paramIndex":7,"points":[
            {"beat":4.,"value":0.},{"beat":8.,"value":0.}]}]);
        let (_dir, mut ui, canvas) = show(manifest, lane);
        let mut player = Player::new(ui.session(), 5.);
        assert!(player.sample() > 0.1);
        let start = at(canvas, 4., 0.);
        let end = at(canvas, 4., 1.);
        press(&mut ui, start, Modifiers::NONE);
        ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
        player.hear(&ui, true);
        ui.frame(
            vec![key(egui::Key::Escape, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(!player.update(&ui));
        assert!(player.sample() > 0.1, "{lane}");
        assert!(!ui.session().can_undo());
    }
}

#[test]
fn f0993_a_lane_the_graph_does_not_play_can_still_be_dragged() {
    // The modulator owns the parameter, so the renderer has no curve to audition.
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{
        "type":1,"name":"Signal","instrument":{"kind":0},
        "midiEffects":[{"kind":2,"params":[0,0,0]}],
        "modulators":[{"id":0,"kind":4,"depth":0.25}],
        "cvLinks":[{"source":0,"targetKind":2,"device":0,"param":2}],
        "automation":[{"target":4,"deviceIndex":0,"paramIndex":2,"points":[
            {"beat":4.,"value":0.},{"beat":8.,"value":0.}]}]
    }]);
    let (_dir, mut ui, canvas) = show(manifest, "Signal automation · Transpose");
    let mut player = Player::new(ui.session(), 5.);
    let start = at(canvas, 4., 0.5);
    let end = at(canvas, 4., 0.9);
    press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !player.control.midi_preview_rejected() {
        assert!(player.update(&ui));
        player.audio.process(&mut [[0.; 2]; 128]);
        assert!(Instant::now() < deadline, "the renderer never answered");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(player.update(&ui));
    release(&mut ui, end, Modifiers::NONE);
    assert!(ui.session().can_undo());
}

#[test]
fn f0993_rack_custom_curves_are_heard_only_after_approval() {
    use crate::custom_devices::{Action as Custom, Device, RackOwner, Review, Target};
    use ndms_session::{AutomationPoint, AutomationTarget, Command, DeviceKind, RackEdit};

    for stage in [DeviceKind::Audio, DeviceKind::Instrument] {
        let audio = stage == DeviceKind::Audio;
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([if audio {
            signal()
        } else {
            json!({"type":1,"name":"Signal","instrument":{"kind":3},"midiClips":[
                {"startBeat":0,"lengthBeats":12,"notes":[
                    {"pitch":60,"start":0,"length":12,"velocity":1.}]}]})
        }]);
        if audio {
            manifest["tracks"][0]["devices"] = json!([{"builtinKind":5}]);
        }
        let (_dir, document) = document(manifest);
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, stage, 0).unwrap();
        let edit = |edit| Command::EditRack { rack, edit };
        let control = ndms_session::RackCustomParameter {
            outer_chain: None,
            chain: 0,
            slot: 0,
            parameter: 0,
        };
        let mut commands = vec![
            edit(RackEdit::AddChain {
                instrument_kind: (!audio).then_some(0),
            }),
            edit(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 28,
            }),
        ];
        commands.push(Command::SetAutomationPoint {
            target: AutomationTarget::RackCustom { rack, control },
            beat: 4.,
            point: Some(AutomationPoint {
                value: 0.,
                curve: 0.,
            }),
        });
        session.apply(session.stamp(), &commands).unwrap();
        let rack = if audio { "Rack 1" } else { "Instrument Rack" };
        let (mut ui, canvas) = open(
            session.document().clone(),
            &format!("Signal automation · {rack} · Chain 1 · Custom Audio Effect 1 · gain"),
        );
        for approved in [false, true] {
            if approved {
                let session = &ui.app.workspace.as_ref().unwrap().session;
                let track = session.track_id(0).unwrap();
                let id = session.device_id(track, stage, 0).unwrap();
                let review = Review::read(
                    session,
                    Target::Rack {
                        owner: RackOwner::Track(Device { track, stage, id }),
                        outer_chain: None,
                        chain: 0,
                        slot: 0,
                    },
                )
                .unwrap();
                let stamp = session.stamp();
                ui.app
                    .playback
                    .apply_custom_action(session, Custom::Approve { stamp, review })
                    .unwrap();
            }
            let session = ui.session();
            let renderer = ui
                .app
                .playback
                .hosted_plan(session)
                .unwrap()
                .prepare_custom_offline(session.document(), 48_000)
                .unwrap();
            let mut player = Player::with(session, 5., renderer);
            let peak = |player: &mut Player| {
                let mut block = [[0.; 2]; 128];
                player.audio.process(&mut block);
                block.iter().flatten().fold(0_f32, |a, b| a.max(b.abs()))
            };
            let before = peak(&mut player);
            assert_eq!(before < 1e-4, approved, "{stage:?} {before}");
            let start = at(canvas, 4., 0.);
            let end = at(canvas, 4., 1.);
            press(&mut ui, start, Modifiers::NONE);
            ui.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
            let deadline = Instant::now() + Duration::from_secs(5);
            for block in 0.. {
                assert!(player.update(&ui));
                let level = peak(&mut player);
                assert!(approved || level > 0.01, "{stage:?} lost its dry signal");
                if approved && level > 0.01 || !approved && block == 100 {
                    break;
                }
                assert!(Instant::now() < deadline, "{stage:?} stayed at {level}");
                std::thread::sleep(Duration::from_millis(3));
            }
            ui.frame(
                vec![key(egui::Key::Escape, Modifiers::NONE)],
                Modifiers::NONE,
            );
            assert!(!player.update(&ui));
            peak(&mut player);
            assert_eq!(peak(&mut player) < 1e-4, approved);
            release(&mut ui, end, Modifiers::NONE);
            assert!(!ui.session().can_undo());
        }
    }
}
