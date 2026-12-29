// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, Pos2, epaint::ClippedShape};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

mod mcp;

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new() -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "instrument":{"kind":8}}]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        editor::frame_with_events(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
        )
    }

    fn click(&mut self, pos: Pos2) -> Vec<Command> {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos), button(true), button(false)])
            .1
    }

    fn press(&mut self, label: &str) {
        let shapes = self.frame(vec![]).0;
        let commands = self.click(editor::text_position(&shapes, label));
        if !commands.is_empty() {
            self.session
                .apply_manual(self.session.stamp(), &commands)
                .unwrap();
        }
    }

    fn values(&self) -> Vec<f32> {
        let document = self.session.document();
        ndms_instruments::read_parameter_values(
            document,
            &document.manifest()["tracks"][0]["instrument"],
        )
        .unwrap()
    }
}

#[test]
fn pendulum_footers_restore_humanize_and_reset_only_spread_in_one_edit() {
    let mut ui = Harness::new();
    ui.press("Pendulum");
    ui.press("+");
    assert_eq!(ui.values()[0], 0.75);
    ui.press("Voice");
    ui.press("Bell");
    assert_eq!(ui.values()[15], 1.0);
    let wave = editor::text_position(&ui.frame(vec![]).0, "Wave");
    ui.frame(vec![
        Event::PointerMoved(wave),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -500.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    let device = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    let edits = [
        (8, 0.7),
        (13, 0.8),
        (19, 0.9),
        (20, 0.67),
        (23, 0.3),
        (24, 0.6),
    ]
    .map(|(index, value)| Command::SetDeviceParameter {
        device,
        index,
        value,
    });
    ui.session.apply(ui.session.stamp(), &edits).unwrap();
    let custom = ui.values();
    let voice = ui.frame(vec![]).0;
    assert!(editor::find_text_position(&voice, "Reset phase").is_none());
    ui.press("Humanize");
    assert_eq!(ui.values()[20], 0.0);
    ui.press("Humanize");
    assert_eq!(ui.values(), custom);
    ui.press("Reset spread and scale");
    let reset = ui.values();
    assert_eq!(reset[0], 0.75);
    assert_eq!(reset[15], 1.0);
    assert_eq!(
        [8, 13, 19, 20, 23, 24].map(|i| reset[i]),
        [0.25, 0.3, 0.35, 0.2, 0.0, 0.0]
    );
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values(), custom);
    ui.session.redo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values(), reset);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Pendulum.nota");
    ndms_storage::save_as(ui.session.document(), &path).unwrap();
    ui.session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(ui.values(), reset);
}

#[test]
fn pendulum_card_opens_tabs_and_undo_restores_parameters() {
    let mut ui = Harness::new();
    let (closed, _) = ui.frame(vec![]);
    ui.click(editor::text_position(&closed, "Pendulum"));
    let (balls, _) = ui.frame(vec![]);
    editor::text_position(&balls, "Rate (%)");
    editor::text_position(&balls, "Reset phase");
    let commands = ui.click(editor::text_position(&balls, "Hold"));
    let device = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    assert!(matches!(commands.as_slice(),
        [Command::SetDeviceParameter { device: target, index: 21, value: 1.0 }] if *target == device
    ));
    ui.session.apply(ui.session.stamp(), &commands).unwrap();
    assert_eq!(ui.values()[21], 1.0);
    let (balls, _) = ui.frame(vec![]);
    assert!(ui.click(editor::text_position(&balls, "Voice")).is_empty());
    let (voice, _) = ui.frame(vec![]);
    let wave = editor::text_position(&voice, "Wave");
    ui.frame(vec![
        Event::PointerMoved(wave),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -500.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    let (voice, _) = ui.frame(vec![]);
    editor::text_position(&voice, "Humanize (%)");
    editor::text_position(&voice, "Pan spread (%)");
    editor::text_position(&voice, "Scale");
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values()[21], 0.0);
}

fn recording_panel() -> (crate::Desktop, impl FnMut(&mut crate::Desktop, &str)) {
    use crate::{Action, Desktop, Workspace};
    let Harness {
        ctx,
        mut editor,
        session,
        track,
    } = Harness::new();
    let mut app = Desktop::empty(None, vec![]);
    let mut workspace = Workspace::new(session.document().clone(), &ctx, false);
    workspace.session = session;
    app.workspace = Some(workspace);
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 0.25;

    let mut press = move |app: &mut Desktop, label: &str| {
        let ctx = &ctx;
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        app.publish_graph_recording(ctx);
        let (shapes, _) = editor::frame_at_height(ctx, &mut editor, session, track, None, 1600.);
        let at = editor::text_position(&shapes, label);
        let (_, commands) =
            editor::frame_at_height(ctx, &mut editor, session, track, Some(at), 1600.);
        app.record_parameter_drags(ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), ctx);
        }
        app.finish_parameter_pointer(ctx);
    };
    press(&mut app, "Pendulum");
    (app, press)
}

#[test]
fn pendulum_records_all_six_spread_defaults_in_one_edit() {
    let (mut app, mut press) = recording_panel();
    press(&mut app, "Voice");
    press(&mut app, "Bell");
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    press(&mut app, "Reset spread and scale");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    let lanes = after["tracks"][0]["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 7);
    for (name, expected) in [
        ("spread", 0.25),
        ("detune", 0.3),
        ("panspread", 0.35),
        ("humanize", 0.2),
        ("root", 0.),
        ("scalemode", 0.),
        ("wave", 1.),
    ] {
        let lane = lanes
            .iter()
            .find(|lane| lane["pluginParamId"] == name)
            .unwrap();
        let point = lane["points"].as_array().unwrap().last().unwrap();
        assert_eq!(point["beat"], 0.25);
        assert!(
            (point["value"].as_f64().unwrap() - expected).abs() < 1e-6,
            "{name}"
        );
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn pendulum_recorded_reset_is_one_pulse_and_round_trips_without_latching() {
    let (mut app, mut press) = recording_panel();
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    press(&mut app, "Reset phase");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    let lane = &after["tracks"][0]["automation"][0];
    assert_eq!(lane["pluginParamId"], "reset");
    let points = lane["points"].as_array().unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[0]["value"], 0.);
    assert_eq!(points[1]["value"], 1.);
    assert_eq!(points[1]["beat"], 0.25);
    assert_eq!(points[2]["value"], 0.);
    assert!((points[2]["beat"].as_f64().unwrap() - 6001. / 24000.).abs() < 1e-12);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trigger.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let doc = ProjectDocument::open(&path).unwrap();
    let values =
        ndms_instruments::read_parameter_values(&doc, &doc.manifest()["tracks"][0]["instrument"])
            .unwrap();
    assert_eq!(values[25], 0.);
    assert_eq!(doc.manifest()["tracks"][0]["automation"][0], *lane);
    for block in [73, 128] {
        let mut renderer = ndms_engine::Renderer::prepare(&doc, 48000).unwrap();
        let reader = renderer.observe_instruments().unwrap().unwrap();
        let phase = || {
            let mut scope = [0.; ndms_instruments::PENDULUM_SCOPE_VALUES];
            let count = reader.scope(0, &mut scope);
            PendulumSnapshot::read(&scope[..count]).unwrap().balls[0].phase
        };
        for span in vec![[0.; 2]; 6000].chunks_mut(block) {
            renderer.process(span);
        }
        assert!(phase() > 0.05);
        renderer.process(&mut [[0.; 2]; 1]);
        let first = phase();
        assert!(first > 0. && first < 0.001);
        renderer.process(&mut [[0.; 2]; 1]);
        assert!((phase() - 2. * first).abs() < 1e-7);
        renderer.process(&mut [[0.; 2]; 1024]);
        assert!(phase() > 0.01);
    }
}

#[test]
fn pendulum_button_touches_follow_their_named_automation_targets() {
    use crate::control_automation::{Request, take};
    use ndms_session::AutomationTarget;
    let mut ui = Harness::new();
    ui.press("Pendulum");
    let target = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    for (label, index) in [
        ("+", 0),
        ("Hold", 21),
        ("Restart on first note", 22),
        ("Bell", 15),
        ("Humanize", 20),
    ] {
        if index == 15 {
            ui.press("Voice");
        }
        let (shapes, _) =
            editor::frame_at_height(&ui.ctx, &mut ui.editor, &ui.session, ui.track, None, 1600.);
        let at = editor::text_position(&shapes, label);
        take(&ui.ctx);
        let (_, commands) = editor::frame_at_height(
            &ui.ctx,
            &mut ui.editor,
            &ui.session,
            ui.track,
            Some(at),
            1600.,
        );
        assert!(
            matches!(commands.as_slice(), [Command::SetDeviceParameter {device, index: i, ..}] if *device == target && *i == index),
            "{label}"
        );
        assert!(
            matches!(take(&ui.ctx), Some((_, Request::Follow(AutomationTarget::Device{device, param}))) if device == target && param == index),
            "{label}"
        );
    }
}
