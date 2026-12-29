// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Modifiers, Pos2, Rect, Shape};
use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::{
    devices_editor::{DeviceEditor, tests as editor},
    playback::DeviceMeters,
};

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new() -> Self {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":1,"name":"Vector","instrument":{"kind":11},
                        "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
                            "notes":[{"pitch":61,"start":0,"length":2,"velocity":0.8}]}]},
                    {"type":1,"name":"Key","instrument":{"kind":0},
                        "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
                            "notes":[{"pitch":55,"start":0,"length":2,"velocity":1.0}]}]}
                ]
            }))
            .unwrap();
        let session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let mut harness = Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
        };
        let (output, _) = harness.frame(vec![]);
        let title = editor::text_position(&output.shapes, &super::super::device_name("flux"));
        assert!(harness.click(title).1.is_empty());
        harness
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        editor::frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            1050.0,
        )
    }

    fn click(&mut self, pos: Pos2) -> (egui::FullOutput, Vec<Command>) {
        self.frame(vec![
            Event::PointerMoved(pos),
            pointer(pos, true),
            pointer(pos, false),
        ])
    }

    fn apply(&mut self, commands: &[Command]) {
        self.session
            .apply_manual(self.session.stamp(), commands)
            .unwrap();
    }

    fn vector(&self) -> [f32; 2] {
        let doc = self.session.document();
        let values = ndms_instruments::read_parameter_values(
            doc,
            &doc.manifest()["tracks"][0]["instrument"],
        )
        .unwrap();
        [values[0], values[1]]
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn pad(output: &egui::FullOutput) -> Rect {
    let bounds = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == theme::role("BgSunken")
                    && (shape.rect.height() - 132.0).abs() < 0.1 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("missing Flux pad");
    bounds.shrink(7.0)
}

#[test]
fn vector_drag_persists_both_axes_in_playback_as_one_undo() {
    let mut harness = Harness::new();
    let (open, no_edits) = harness.frame(vec![]);
    assert!(no_edits.is_empty());
    for label in ["Warm", "Glass", "Moog", "Grain", "No source assigned"] {
        editor::text_position(&open.shapes, label);
    }
    let plot = pad(&open);
    let from = plot.center();
    let to = plot.left_top() + plot.size() * egui::vec2(0.75, 0.125);
    let initial = harness.vector();
    assert!(
        harness
            .frame(vec![Event::PointerMoved(from), pointer(from, true)])
            .1
            .is_empty()
    );
    let (during, pending) = harness.frame(vec![Event::PointerMoved(to)]);
    assert!(pending.is_empty());
    assert!(during.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Circle(dot) if dot.radius == 5.0 && dot.center.distance(to) < 0.01)));
    let (_, edits) = harness.frame(vec![pointer(to, false)]);
    assert_eq!(edits.len(), 2);
    harness.apply(&edits);
    assert_eq!(harness.vector(), [0.75, 0.125]);

    let mut renderer = Renderer::prepare(harness.session.document(), 48000).unwrap();
    let reader = renderer.observe_instruments().unwrap().unwrap();
    let mut snapshot = [0.0; 9];
    assert_eq!(reader.scope(0, &mut snapshot), 9);
    assert_eq!(&snapshot[4..6], &[0.75, 0.125]);

    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.vector(), initial);
    harness.session.redo(harness.session.stamp()).unwrap();
    assert_eq!(harness.vector(), [0.75, 0.125]);

    let (open, _) = harness.frame(vec![]);
    let reset = editor::text_position(&open.shapes, "Reset vector");
    let (_, edits) = harness.click(reset);
    harness.apply(&edits);
    assert_eq!(harness.vector(), initial);
}

#[test]
fn revision_change_cancels_stale_vector_drag() {
    let mut harness = Harness::new();
    let (open, _) = harness.frame(vec![]);
    let plot = pad(&open);
    let at = plot.center();
    let initial = harness.vector();
    assert!(
        harness
            .frame(vec![Event::PointerMoved(at), pointer(at, true)])
            .1
            .is_empty()
    );
    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    harness.apply(&[Command::SetDeviceParameter {
        device,
        index: 4,
        value: 0.5,
    }]);
    assert!(
        harness
            .frame(vec![
                Event::PointerMoved(plot.right_bottom()),
                pointer(plot.right_bottom(), false)
            ])
            .1
            .is_empty()
    );
    assert_eq!(harness.vector(), initial);
}

#[test]
fn actual_rendered_sidechain_reaches_the_react_card() {
    let mut harness = Harness::new();
    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    harness.apply(&[Command::SetInstrumentSidechain {
        device,
        source: harness.session.track_id(1),
        part: None,
    }]);
    let (waiting, _) = harness.frame(vec![]);
    editor::text_position(&waiting.shapes, "Waiting for sidechain");

    let mut renderer = Renderer::prepare(harness.session.document(), 48000).unwrap();
    let stamp = harness.session.stamp();
    let graph = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let meters = DeviceMeters::observe(&mut renderer, graph)
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    for _ in 0..32 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let mut scope = [0.0; 9];
    let (values, _, _) = meters
        .read(&harness.session, harness.track, &mut scope, &mut [])
        .unwrap();
    assert_eq!(values.len(), 9);
    assert_eq!(values[8], 1.0);
    assert!(values[3] > 0.005, "sidechain reaction: {}", values[3]);
    harness.editor.device_meters = Some(meters);

    let (reacting, edits) = harness.frame(vec![]);
    assert!(edits.is_empty());
    editor::text_position(&reacting.shapes, "Envelope · Transients · Tilt · 0/bar");
    // FluxReactScope.cs:110
    assert!(reacting.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(bar) if bar.fill == theme::role("VizInk") && bar.rect.height() > 0.0)));
    // FluxVectorPad.cs:121
    let ghost = reacting.shapes.iter().filter(|shape| matches!(&shape.shape,
        Shape::LineSegment { stroke, .. } if stroke.color == theme::role("TextTertiary") && stroke.width == 1.3));
    assert!(ghost.count() > 3);

    harness.apply(&[Command::SetInstrumentSidechain {
        device,
        source: None,
        part: None,
    }]);
    let (stale, _) = harness.frame(vec![]);
    editor::text_position(&stale.shapes, "No source assigned");
    assert!(!stale.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(bar) if bar.fill == theme::role("VizInk"))));
}

#[test]
fn vector_pad_records_both_axes_during_the_drag_and_undo_removes_the_take() {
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
    let mut frame = |app: &mut Desktop, beat: f64, events| {
        app.playback.beat = beat;
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let (output, commands) =
            editor::frame_with_events_at_height(&ctx, &mut editor, session, track, events, 1050.);
        app.record_parameter_drags(&ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
        }
        output
    };
    let plot = pad(&frame(&mut app, 0., vec![]));
    let from = plot.center();
    let at = plot.left_top() + plot.size() * egui::vec2(0.75, 0.125);
    let end = plot.left_top() + plot.size() * egui::vec2(0.25, 0.875);
    frame(
        &mut app,
        1.,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    frame(&mut app, 2., vec![Event::PointerMoved(at)]);
    frame(
        &mut app,
        3.,
        vec![Event::PointerMoved(end), pointer(end, false)],
    );
    let session = &mut app.workspace.as_mut().unwrap().session;
    let lanes = &session.document().manifest()["tracks"][0]["automation"];
    assert_eq!(lanes.as_array().unwrap().len(), 2);
    for (id, value) in [("vecx", 0.75), ("vecy", 0.125)] {
        let row = lanes
            .as_array()
            .unwrap()
            .iter()
            .find(|lane| lane["pluginParamId"] == id)
            .unwrap();
        assert!(
            row["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["beat"] == 2. && p["value"] == value),
            "{row}"
        );
    }
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["automation"].is_null());
}

#[test]
fn f2014_flux_vector_types_xy_and_resets_in_one_step() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    use egui::{Key, PointerButton};
    let mut h = Harness::new();
    let initial = h.vector();
    let at = pad(&h.frame(vec![]).0).center();
    assert!(
        h.frame(click(at, PointerButton::Primary, Modifiers::ALT))
            .1
            .is_empty()
    );
    for (text, index, expected, end) in [("86%", 0, 0.86, Key::Tab), ("13%", 1, 0.13, Key::Enter)] {
        h.frame(vec![]);
        assert!(h.ctx.wants_keyboard_input());
        h.frame(vec![Event::Text(text.into())]);
        let edits = h.frame(key(end, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..],[Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "{edits:?}"
        );
        h.apply(&edits);
    }
    assert_eq!(h.vector(), [0.86, 0.13]);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("typed.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][0]["instrument"],
        h.session.document().manifest()["tracks"][0]["instrument"]
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.vector(), [0.86, initial[1]]);
    h.session.redo(h.session.stamp()).unwrap();
    let reset = editor::text_position(&h.frame(vec![]).0.shapes, "Reset vector");
    let edits = h.click(reset).1;
    assert_eq!(edits.len(), 2);
    h.apply(&edits);
    assert_eq!(h.vector(), initial);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.vector(), [0.86, 0.13]);
}
