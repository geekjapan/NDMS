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

impl Harness {
    fn set(&mut self, changes: &[(&str, f64)]) {
        let parameters = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == KIND)
            .unwrap()
            .parameters;
        let kind = DeviceKind::Instrument;
        let device = self.session.device_id(self.track, kind, 0).unwrap();
        let edits: Vec<_> = changes
            .iter()
            .map(|&(id, value)| Command::SetDeviceParameter {
                device,
                index: parameters.iter().position(|p| p.id == id).unwrap(),
                value,
            })
            .collect();
        self.apply(&edits);
    }

    fn listen_to(&mut self, source: Option<TrackId>) {
        let kind = DeviceKind::Instrument;
        self.apply(&[Command::SetInstrumentSidechain {
            device: self.session.device_id(self.track, kind, 0).unwrap(),
            source,
            part: None,
        }]);
    }

    fn shows(&mut self, text: &str) -> bool {
        let shapes = self.frame(vec![]).0.shapes;
        editor::find_text_position(&shapes, text).is_some()
    }
}

#[test]
fn f1208_each_macro_reads_in_its_own_words_and_units() {
    // FluxInstrumentCard.cs:47-68.
    let mut harness = Harness::new();
    let corner = |x: f64, y: f64| [("vecx", x), ("vecy", y)];
    for (id, value, text) in [
        ("listen", 0.35, "35%"),
        ("age", 0.05, "clean"),
        ("age", 0.12, "vintage"),
        ("age", 0.45, "worn"),
        ("age", 0.78, "broken"),
        ("motion", 0.27, "27%"),
        ("env", 0.39, "pad"),
        ("env", 0.5, "pad→pluck"),
        ("env", 0.6, "pluck"),
        ("space", 0.41, "41%"),
        ("glide", 0.0, "off"),
        ("glide", 1.0, "600 ms"),
        ("tune", 0.5, "0 ct"),
        ("tune", 0.75, "+25 ct"),
        ("tune", 0.1, "−40 ct"),
        ("gain", 0.83, "83%"),
    ] {
        harness.set(&[(id, value)]);
        assert!(harness.shows(text), "{id} {value}: {text}");
    }
    // The same Filter opens each corner of the pad to another frequency.
    for (x, y, text) in [
        (0.0, 0.0, "241 Hz"),
        (1.0, 0.0, "2.4 kHz"),
        (0.0, 1.0, "190 Hz"),
        (1.0, 1.0, "531 Hz"),
    ] {
        harness.set(&corner(x, y));
        harness.set(&[("filter", 0.5)]);
        assert!(harness.shows(text), "{x} {y}: {text}");
    }
    // 50 Hz to 18 kHz, less the ends (FluxInstrumentCard.cs:57).
    let filter = cutoff(1.0, 0.0);
    assert_eq!(filter.format(1.0), "17 kHz");
    let typed = filter.parse("2.36 kHz").unwrap();
    assert!((typed - 0.5).abs() < 0.001, "{typed}");
    assert_eq!(AGE.parse("clean"), Some(0.0));
    assert_eq!(AGE.parse("Broken"), Some(1.0));
    assert_eq!(AGE.format(AGE.parse("vintage").unwrap()), "vintage");
    assert_eq!(ENV.format(ENV.parse("pad→pluck").unwrap()), "pad→pluck");
    assert_eq!(ENV.parse("30%"), Some(0.3));
    assert_eq!(ENV.parse("soft"), None);
}

#[test]
fn f1208_the_card_says_what_the_reaction_and_the_dashes_do() {
    // FluxInstrumentCard.cs:199-200 and 299-333.
    let mut harness = Harness::new();
    let idle = "→ assign a source to turn the reaction on";
    assert!(harness.shows(idle));
    assert!(harness.shows("four timbres · drag the point"));
    assert!(harness.shows("Target — what the reaction drives"));
    let faded = |harness: &mut Harness| {
        let shapes = harness.frame(vec![]).0.shapes;
        let ink = |label: &str| {
            let text = shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.opacity_factor * f32::from(text.fallback_color.a()))
                }
                _ => None,
            });
            text.unwrap_or_else(|| panic!("missing {label}"))
        };
        ink("Listen") < ink("Motion")
    };
    assert!(faded(&mut harness));
    harness.listen_to(harness.session.track_id(1));
    assert!(!faded(&mut harness));
    assert!(!harness.shows(idle));
    for (target, line) in [
        (0.0, "→ the sidechain opens the filter"),
        (1.0 / 3.0, "→ the sidechain bends the pitch up"),
        (2.0 / 3.0, "→ the sidechain swells the space"),
        (1.0, "→ the sidechain drags the vector in rhythm"),
    ] {
        harness.set(&[("target", target)]);
        assert!(harness.shows(line), "{line}");
        let pulls = harness.shows("dashed — where the reaction pulls");
        assert_eq!(pulls, target == 1.0, "{line}");
    }
    harness.listen_to(None);
    assert!(!harness.shows("dashed — where the reaction pulls"));
    assert!(vector::drifts([0.5, 0.5], [0.5, 0.52]));
    assert!(!vector::drifts([0.5, 0.5], [0.49, 0.51]));
}

#[test]
fn f1208_the_reaction_target_opens_the_automation_menu() {
    use crate::devices_editor::effect_panel::tests::click;
    let mut harness = Harness::new();
    let shapes = harness.frame(vec![]).0.shapes;
    let caption = editor::text_position(&shapes, "React target");
    let at = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == TARGETS[3] => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .min_by(|a, b| a.distance(caption).total_cmp(&b.distance(caption)))
        .unwrap();
    let secondary = egui::PointerButton::Secondary;
    harness.frame(click(at, secondary, Modifiers::NONE));
    assert!(harness.shows("Show automation"));
}

#[test]
fn f1208_a_bar_of_onsets_lasts_as_long_as_the_tempo_that_plays() {
    // FluxInstrumentCard.cs:426: four beats of the transport's present tempo.
    let mut harness = Harness::new();
    harness.listen_to(harness.session.track_id(1));
    let mut manifest = harness.session.document().manifest().clone();
    manifest["master"] = json!({"automation": [{"target": 6, "points": [
        {"beat": 0.0, "value": 120.0}, {"beat": 8.0, "value": 120.0},
        {"beat": 8.01, "value": 240.0}
    ]}]});
    let document = harness.session.document().with_manifest(manifest).unwrap();
    harness.session = ProjectSession::new(document);
    harness.track = harness.session.track_id(0).unwrap();
    let count = |playhead: f64| {
        let ctx = editor::test_context();
        let session = &harness.session;
        let tracks = super::super::array(&session.document().manifest()["tracks"]);
        let kind = DeviceKind::Instrument;
        let card = Card {
            id: session.device_id(harness.track, kind, 0).unwrap(),
            stage: kind,
            slot: 0,
            value: &tracks[0]["instrument"],
        };
        let chain = Chain {
            session,
            track: harness.track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: crate::settings::Language::English,
        };
        let mut shapes = Vec::new();
        // One onset each quarter of a second for three seconds, and a last look.
        for tick in 0..=13 {
            let onsets = tick.min(12) as f32;
            let scope = [0.2, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, onsets, 1.0];
            let input = egui::RawInput {
                time: Some((f64::from(tick) * 0.25).min(3.1)),
                ..Default::default()
            };
            shapes = ctx
                .run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let snapshot = react::Snapshot::read(&scope);
                        react::show(ui, card, chain, snapshot, playhead);
                    });
                })
                .shapes;
        }
        (0..=12)
            .find(|count| {
                let text = format!("Envelope · Transients · Tilt · {count}/bar");
                editor::find_text_position(&shapes, &text).is_some()
            })
            .unwrap()
    };
    // Two seconds at 120 bpm, one at 240.
    assert_eq!([count(0.0), count(20.0)], [8, 4]);
}
