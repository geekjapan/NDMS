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
        // The balls swing above the controls even at rest, so the strip is as tall as the card.
        let (output, commands) = editor::frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            1000.0,
        );
        (output.shapes, commands)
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

// The strip shows the bar as the synth counts it, like Nota's card (`PendulumViews.cs:154-220`,
// `PendulumModel.cs:117-131`): from its own running beat and with the metre it plays in.
#[test]
fn pendulum_strip_draws_the_bar_the_synth_reports() {
    let mut steps = [None; 32];
    steps[0] = Some((57, true));
    steps[1] = Some((64, true));
    steps[3] = Some((71, false));
    let bar = PendulumBar {
        position: 0.3,
        playing: false,
        voices: 2,
        last_pitch: Some(64),
        steps,
        step_count: 6,
    };
    let ctx = editor::test_context();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 100.0))),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| note_strip(ui, &bar, "1/16", true));
    });
    editor::text_position(
        &output.shapes,
        "Generated notes · bar · quantize 1/16 · down · 3 notes",
    );
    let rects: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) => Some((rect.rect, rect.fill)),
            _ => None,
        })
        .collect();
    let well_ink = theme::role("BgSunken");
    let well = rects.iter().find(|(_, fill)| *fill == well_ink).unwrap().0;
    let cells: Vec<_> = rects
        .iter()
        .filter(|(rect, fill)| *fill != well_ink && well.contains_rect(*rect))
        .map(|(rect, fill)| {
            let height = rect.height() / (well.height() - 2.0);
            ((height * 100.0).round() as i32, *fill)
        })
        .collect();
    // PendulumViews.cs:208-216
    let [empty, ink, accent] = [
        theme::role("GridBeat"),
        theme::role("VizInk"),
        theme::role("Accent"),
    ];
    assert_eq!(
        cells,
        [
            (50, ink),
            (75, accent),
            (18, empty),
            (100, ink.gamma_multiply_u8(0x60)),
            (18, empty),
            (18, empty),
        ]
    );
    let playhead = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, .. } => Some(points[0].x),
        _ => None,
    });
    let place = (playhead.unwrap() - well.left()) / well.width();
    assert!((place - 0.3).abs() < 0.01, "{place}");
}

#[test]
fn pendulum_balls_name_their_swing_and_light_the_note_just_played() {
    let mut values = [0.0; ndms_instruments::PENDULUM_SCOPE_VALUES];
    // Two balls over two held notes.
    values[2] = 2.0;
    values[3] = 2.0;
    let mut live = PendulumSnapshot::read(&values).unwrap();
    live.balls[0].pitch = Some(57);
    live.balls[1].pitch = Some(64);
    live.since_note[..2].copy_from_slice(&[0.5, 0.1]);
    let ctx = editor::test_context();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| lanes(ui, &live, "1/8"));
    });
    let lit: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(&text.galley.job),
            _ => None,
        })
        .map(|job| {
            job.sections
                .iter()
                .filter(|part| part.format.color == theme::AMBER)
                .map(|part| job.text[part.byte_range.clone()].to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(lit, [vec![], vec!["Ball 2".to_owned(), "E4".to_owned()]]);
    editor::text_position(
        &output.shapes,
        "Ball 1 · 1/8 · A3 · +0% rate · 0% phase · Stationary",
    );
}

/// Without an engine the card swings its balls from the parameters
/// (PendulumInstrumentCard.cs:112-151).
#[test]
fn pendulum_swings_before_the_engine_runs() {
    let mut ui = Harness::new();
    ui.press("Pendulum");
    let phases = |ui: &mut Harness| {
        let shapes = ui.frame(vec![]).0;
        for text in [
            "Hold a chord to generate notes",
            "low to high is pitch · hold a chord",
        ] {
            editor::text_position(&shapes, text);
        }
        shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("Ball ") => {
                    let text = text.galley.text();
                    text.contains("% phase").then(|| text.to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = phases(&mut ui);
    assert_eq!(first.len(), ball_count(ui.values()[0]));
    assert!(
        first.iter().all(|ball| ball.contains(" · — · ")),
        "{first:?}"
    );
    for _ in 0..10 {
        ui.frame(vec![]);
    }
    let later = phases(&mut ui);
    assert!(
        first.iter().zip(&later).all(|(a, b)| a != b),
        "{first:?} {later:?}"
    );
    ui.press("Voice");
    let shapes = ui.frame(vec![]).0;
    editor::text_position(&shapes, "Last note · —     Active voices · 0");
}

// PendulumInstrumentCard.cs:538-545 and PendulumModel.cs:71.
#[test]
fn pendulum_sums_up_the_open_tab() {
    let mut ui = Harness::new();
    ui.press("Pendulum");
    let device = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    let set = |ui: &mut Harness, values: &[(usize, f64)]| {
        let edits: Vec<_> = values
            .iter()
            .map(|&(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect();
        ui.session.apply(ui.session.stamp(), &edits).unwrap();
        ui.frame(vec![]).0
    };
    let shapes = set(
        &mut ui,
        &[(0, 0.75), (2, 1.0), (3, 0.25), (5, 1.0), (1, 0.75)],
    );
    editor::text_position(&shapes, "5 balls · sync 1/2 · bounce · +50%");
    let shapes = set(&mut ui, &[(2, 0.0), (4, 0.0), (1, 0.2)]);
    editor::text_position(&shapes, "5 balls · free 100 ms · bounce · −60%");
    ui.press("Voice");
    let shapes = set(&mut ui, &[(15, 0.25), (10, 0.5), (11, 0.0)]);
    editor::text_position(&shapes, "glass · warm · 1 ms");
}

/// A chain of a rack shows the same swing, bar and voices as a track, and takes the reset.
#[test]
fn pendulum_in_a_rack_chain_shows_its_swing_and_restarts() {
    use crate::devices_editor::window::{ChildAddress, ChildOpen, PageMode};
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    rack.chains.push(ndms_racks::Chain {
        instrument: ndms_racks::Child {
            kind: KIND,
            ..Default::default()
        },
        ..Default::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "instrument": {"kind": 3, "state": state},
            "midiClips": [{"startBeat": 0, "lengthBeats": 64, "active": true, "notes": [
                {"pitch": 57, "start": 0, "length": 64, "velocity": 0.8},
                {"pitch": 64, "start": 0, "length": 64, "velocity": 0.8}]}]}]
    });
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let tracks = crate::devices_editor::array(&session.document().manifest()["tracks"]);
    let parent = crate::devices_editor::find_card(&session, track, &tracks[0], device).unwrap();
    let ctx = editor::test_context();
    ctx.set_embed_viewports(true);
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let mut devices = DeviceEditor {
        device_meters: crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap(),
        ..Default::default()
    };
    let chain = Chain {
        session: &session,
        track,
        tracks,
        node: &tracks[0],
        len: 1,
        language: Default::default(),
    };
    let open = ChildOpen {
        address: ChildAddress::Rack {
            outer_chain: None,
            chain: 0,
            stage: DeviceKind::Instrument,
            slot: 0,
        },
        mode: PageMode::Gui,
    };
    devices.open_child(&ctx, parent, chain, open);
    let mut frame = |events: Vec<Event>, seconds: f64| {
        for _ in 0..(seconds * 100.0) as usize {
            renderer.process(&mut [[0.0; 2]; 480]);
        }
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 920.0))),
            events,
            ..Default::default()
        };
        let mut edits = vec![];
        let language = crate::settings::Language::English;
        let output = ctx.run(input, |ctx| {
            edits.clear();
            devices.show_window(ctx, &session, language, false, &mut edits, |_, _| {});
        });
        assert!(edits.is_empty(), "{edits:?}");
        output.shapes
    };
    // The first ball's place in its swing, in percent.
    let phase = |shapes: &[ClippedShape]| {
        shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().starts_with("Ball 1 · ") => {
                let part = text
                    .galley
                    .text()
                    .split(" · ")
                    .find(|part| part.ends_with("phase"))?;
                part.trim_end_matches("% phase").parse::<f64>().ok()
            }
            _ => None,
        })
    };
    for _ in 0..3 {
        frame(vec![], 0.0);
    }
    let shapes = frame(vec![], 0.32);
    editor::text_position(&shapes, "low to high is pitch · 2 notes held");
    let before = phase(&shapes).expect("the balls of the chain");
    assert!(before > 3.0, "{before}");
    let at = editor::text_position(&shapes, "Reset phase");
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(
        vec![Event::PointerMoved(at), button(true), button(false)],
        0.0,
    );
    let after = phase(&frame(vec![], 0.01)).unwrap();
    assert!(after < 2.0, "{before} {after}");
}
