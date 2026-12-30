// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, Pos2, epaint::ClippedShape};
use ndms_project::ProjectDocument;
use ndms_session::{
    DeviceKind, ProjectSession, TrackId,
    preset::{self, PresetTarget},
};
use serde_json::{Value, json};

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

mod render;

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
    height: f32,
}

impl Harness {
    fn new(preset_id: &str) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "name":"Electric piano track", "instrument":{"kind":16}}],
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let preset = preset::factory_catalog()
            .iter()
            .find(|p| p.id == preset_id)
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: preset.patch(true).unwrap(),
                    tag: Some((preset.id.clone(), preset.name().into())),
                }],
            )
            .unwrap();
        Self::from_session(session)
    }

    fn from_session(session: ProjectSession) -> Self {
        let track = session.track_id(0).unwrap();
        let mut harness = Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
            height: 620.,
        };
        let (closed, _) = harness.frame(vec![]);
        let title = editor::text_position(&closed, "Keys");
        harness.click(title);
        harness
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        let (output, commands) = editor::frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            self.height,
        );
        (output.shapes, commands)
    }

    fn click(&mut self, at: Pos2) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ])
        .1
    }

    fn apply(&mut self, edits: &[Command]) {
        self.session
            .apply_manual(self.session.stamp(), edits)
            .unwrap();
    }

    fn pick(&mut self, label: &str) {
        let pos = editor::text_position(&self.frame(vec![]).0, label);
        let edits = self.click(pos);
        if !edits.is_empty() {
            self.apply(&edits);
        }
    }

    fn enter(&mut self, displayed: &str, text: &str) {
        self.ctx
            .options_mut(|o| o.input_options.max_double_click_delay = 0.);
        let at = editor::text_position(&self.frame(vec![]).0, displayed);
        assert!(self.click(at).is_empty());
        self.frame(vec![]);
        assert!(
            self.ctx.wants_keyboard_input(),
            "focus {displayed} at {at:?}"
        );
        self.frame(vec![Event::Text(text.into())]);
        let edits = self
            .frame(crate::devices_editor::effect_panel::tests::key(
                egui::Key::Enter,
                Modifiers::NONE,
            ))
            .1;
        assert_eq!(edits.len(), 1, "{displayed} -> {text}");
        self.apply(&edits);
    }

    fn set(&mut self, id: &str, value: f64) {
        let device = self
            .session
            .device_id(self.track, DeviceKind::Instrument, 0)
            .unwrap();
        self.apply(&[Command::SetDeviceParameter {
            device,
            index: index(id),
            value,
        }]);
    }
}

fn index(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == KIND)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn bounds(shapes: &[ClippedShape], height: f32) -> Rect {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            // NotaGraph.cs:36
            Shape::Rect(shape)
                if shape.fill == theme::role("BgSunken")
                    && (shape.rect.height() - height).abs() < 0.1 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("missing pickup plot")
}

fn instrument(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

fn values(session: &ProjectSession) -> Vec<f32> {
    ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
}

#[test]
fn f1264_sound_fields_accept_musical_units_and_change_one_value_per_undo() {
    let mut ui = Harness::new("keys/Mk I Stage");
    ui.height = 940.;
    let open = ui.frame(vec![]).0;
    for label in ["Hammer", "Resonator", "Damper", "Play", "Vel→H", "Key→Br"] {
        editor::text_position(&open, label);
    }
    assert!(editor::find_text_position(&open, "model · normalized").is_none());
    for (field, text, id, expected) in [
        ("-36.0 dB", "-24 dB", "noise", 0.5625),
        ("100%", "200%", "decay", 0.75),
        ("30%", "−40%", "keybright", 0.3),
        ("0 ct", "+25 ct", "tune", 0.75),
        ("15%", "48%", "age", 0.48),
        ("70%", "35%", "damper", 0.35),
        ("-33.7 dB", "off", "relnoise", 0.),
    ] {
        let before = values(&ui.session);
        ui.enter(field, text);
        let mut after = before.clone();
        after[index(id)] = expected;
        assert_eq!(values(&ui.session), after, "{id}");
        ui.session.undo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), before);
        ui.session.redo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), after);
    }
    editor::text_position(&ui.frame(vec![]).0, "off");
}

#[test]
fn f1264_play_sliders_preview_then_commit_one_edit_each() {
    let mut ui = Harness::new("keys/Mk I Stage");
    ui.height = 940.;
    for (label, id, expected) in [
        ("Tune", "tune", "50 ct"),
        ("Age", "age", "100%"),
        ("Stretch", "stretch", "100%"),
    ] {
        let before = values(&ui.session);
        let anchor = editor::text_position(&ui.frame(vec![]).0, label);
        let start = anchor + egui::vec2(44., 0.);
        let end = start + egui::vec2(40., 0.);
        assert!(
            ui.frame(vec![Event::PointerMoved(start), button(start, true)])
                .1
                .is_empty()
        );
        let (preview, edits) = ui.frame(vec![Event::PointerMoved(end)]);
        assert!(edits.is_empty());
        editor::text_position(&preview, expected);
        let edits = ui.frame(vec![button(end, false)]).1;
        assert_eq!(edits.len(), 1, "{label}");
        ui.apply(&edits);
        let mut after = before.clone();
        after[index(id)] = 1.;
        assert_eq!(values(&ui.session), after);
        ui.session.undo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), before);
        ui.session.redo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), after);
    }
}

#[test]
fn f1264_fx_switches_and_fields_preserve_the_rest_of_the_chain() {
    let mut ui = Harness::new("keys/Mk I Stage");
    ui.height = 940.;
    ui.pick("FX");
    let before = values(&ui.session);
    let mut expected = before.clone();
    for (label, id, value) in [
        ("Preamp", "preon", 0.),
        ("Tremolo", "tremon", 1.),
        ("Mono", "tremmode", 0.),
        ("Tempo", "tremsync", 1.),
        ("1/8T", "tremrate", 4. / 7.),
        ("Phaser", "phaseron", 1.),
        ("Chorus", "choruson", 1.),
        ("Combo", "cab", 2. / 3.),
    ] {
        ui.pick(label);
        expected[index(id)] = value;
        assert_eq!(values(&ui.session), expected, "{label}");
    }
    let frame = ui.frame(vec![]).0;
    editor::text_position(&frame, "Wurli speaker");
    editor::text_position(&frame, "— → trem → phaser → chorus → Combo");
    for (field, text, id, value) in [
        ("+0.0 dB", "+3 dB", "volume", 0.9),
        ("C", "50 L", "pan", 0.25),
        ("2.9 dB", "6 dB", "bass", 0.75),
        ("0.20 Hz", "0.5 Hz", "phaserrate", 0.5),
    ] {
        ui.enter(field, text);
        expected[index(id)] = value;
        assert_eq!(values(&ui.session), expected, "{field}");
    }
    for _ in 0..12 {
        ui.session.undo(ui.session.stamp()).unwrap();
    }
    assert_eq!(values(&ui.session), before);
    for _ in 0..12 {
        ui.session.redo(ui.session.stamp()).unwrap();
    }
    assert_eq!(values(&ui.session), expected);
}

#[test]
fn f1264_compact_knob_previews_and_commits_only_on_release() {
    let mut ui = Harness::new("keys/Bark Lead");
    ui.pick("S");
    let before = values(&ui.session);
    let open = ui.frame(vec![]).0;
    let start = editor::text_position(&open, "Hard").lerp(editor::text_position(&open, "75%"), 0.5);
    let end = start + egui::vec2(0., 42.);
    assert!(
        ui.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    let (preview, commands) = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(commands.is_empty());
    editor::text_position(&preview, "45%");
    let commands = ui.frame(vec![button(end, false)]).1;
    assert_eq!(commands.len(), 1);
    ui.apply(&commands);
    let mut after = before.clone();
    after[index("hard")] = 0.45;
    assert_eq!(values(&ui.session), after);
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(values(&ui.session), before);
}

#[test]
fn f1264_small_controls_share_the_large_sound_and_fx_settings() {
    let mut ui = Harness::new("keys/Bark Lead");
    ui.pick("S");
    let small = ui.frame(vec![]).0;
    for name in ["Hard", "Pickup", "Drive", "Trem"] {
        editor::text_position(&small, name);
    }
    for name in ["Hammer", "Play", "FX", "Sound", "H1–H8"] {
        assert!(editor::find_text_position(&small, name).is_none());
    }
    let mut expected = values(&ui.session);
    for (field, text, id, value) in [
        ("75%", "43%", "hard", 0.43),
        ("12%", "80%", "dist", 0.8),
        ("55%", "72%", "drive", 0.72),
        ("50%", "41%", "tremdepth", 0.41),
    ] {
        ui.enter(field, text);
        expected[index(id)] = value;
        assert_eq!(values(&ui.session), expected);
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("small.nota");
    ndms_storage::save_as(ui.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), expected);
    ui.pick("L");
    editor::text_position(&ui.frame(vec![]).0, "43%");
    ui.pick("FX");
    let fx = ui.frame(vec![]).0;
    editor::text_position(&fx, "72%");
    editor::text_position(&fx, "41%");
}

#[test]
fn f1264_model_pick_restores_only_the_voicing_in_one_edit() {
    let mut ui = Harness::new("keys/Bark Lead");
    ui.set("pupos", 1.0);
    for (name, model, sym, dist, cab) in [
        ("Reed", 2. / 3., 0.5, 0.28, 2. / 3.),
        ("Clav", 1., 0.5, 0.5, 1.),
        ("Suitcase", 1. / 3., 0.64, 0.46, 1. / 3.),
        ("Tine", 0., 0.6, 0.4, 1.),
    ] {
        let before = values(&ui.session);
        ui.pick(name);
        let mut expected = before.clone();
        for (id, value) in [("model", model), ("sym", sym), ("dist", dist), ("cab", cab)] {
            expected[index(id)] = value;
        }
        assert_eq!(values(&ui.session), expected, "{name}");
        editor::text_position(&ui.frame(vec![]).0, &format!("Pickup · {name}"));
        assert_eq!(instrument(&ui.session)["preset"]["id"], "keys/Bark Lead");
        ui.session.undo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), before);
        ui.session.redo(ui.session.stamp()).unwrap();
        assert_eq!(values(&ui.session), expected);
    }
}

#[test]
fn f1264_compact_reselect_revoices_after_individual_edits_but_raw_model_does_not() {
    let mut ui = Harness::new("keys/200A Classic");
    ui.pick("S");
    assert_eq!(values(&ui.session)[index("view")], 1.);
    let small = ui.frame(vec![]).0;
    assert!(editor::find_text_position(&small, "FX").is_none());
    ui.pick("Case");
    let defaults = values(&ui.session);
    assert_eq!(defaults[index("model")], 1. / 3.);
    let plot = bounds(&ui.frame(vec![]).0, 60.).shrink(PADDING);
    let changes = ui.click(plot.right_top());
    ui.apply(&changes);
    ui.pick("L");
    ui.pick("FX");
    ui.pick("Off");
    ui.pick("S");
    let manual = values(&ui.session);
    assert_eq!(manual[index("sym")], 1.);
    assert_eq!(manual[index("dist")], 0.);
    assert_eq!(manual[index("cab")], 0.);
    ui.pick("Case");
    assert_eq!(values(&ui.session), defaults);
    let case = editor::text_position(&ui.frame(vec![]).0, "Case");
    assert!(ui.click(case).is_empty());
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(values(&ui.session), manual);
    ui.session.redo(ui.session.stamp()).unwrap();
    assert_eq!(values(&ui.session), defaults);
    ui.pick("L");
    editor::text_position(&ui.frame(vec![]).0, "Cabinet");
    ui.set("model", 1.);
    let mut expected = defaults;
    expected[index("view")] = 0.;
    expected[index("model")] = 1.;
    assert_eq!(values(&ui.session), expected);
}

#[test]
fn pickup_drag_previews_and_saves_both_axes_with_one_undo() {
    let mut ui = Harness::new("keys/Bark Lead");
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Tine");
    editor::text_position(&open, "H1–H8");
    editor::text_position(&open, "Bark H2 -7 dB");
    let plot = bounds(&open, HEIGHT).shrink(8.0);
    let end = plot.left_top() + egui::vec2(0.2 * plot.width(), 0.75 * plot.height());
    let start = plot.center();
    let before = values(&ui.session);
    assert!(
        ui.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    let (preview, edits) = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    editor::text_position(&preview, "Sym -60% · Dist 75%");
    assert!(preview.iter().any(|shape| matches!(&shape.shape,
        // NotaGraph.cs:140
        Shape::Circle(circle) if circle.stroke.color == theme::role("BgSunken") && circle.center.distance(end) < 0.2
    )));
    assert_eq!(values(&ui.session), before);

    let (_, edits) = ui.frame(vec![button(end, false)]);
    assert_eq!(edits.len(), 2);
    ui.apply(&edits);
    let after = values(&ui.session);
    let mut expected = before.clone();
    expected[index("sym")] = 0.2;
    expected[index("dist")] = 0.75;
    for (actual, expected) in after.iter().zip(expected) {
        assert!((actual - expected).abs() < 1e-5);
    }
    assert_eq!(instrument(&ui.session)["preset"]["id"], "keys/Bark Lead");
    assert!(preset::state(&ui.session, ui.track, DeviceKind::Instrument, 0).modified);
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(values(&ui.session), before);
    assert!(!preset::state(&ui.session, ui.track, DeviceKind::Instrument, 0).modified);
    ui.session.redo(ui.session.stamp()).unwrap();

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("keys.nota");
    ndms_storage::save_as(ui.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), after);
    assert_eq!(instrument(&reopened)["preset"]["id"], "keys/Bark Lead");
}

#[test]
fn pickup_cancels_on_session_changes_and_pointer_loss() {
    let mut ui = Harness::new("keys/200A Classic");
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Reed");
    editor::text_position(&open, "Bark H2 -120 dB");
    let start = bounds(&open, HEIGHT).center();
    let end = start + egui::vec2(30.0, -22.0);
    let before = values(&ui.session);

    for stale in [true, false] {
        assert!(
            ui.frame(vec![Event::PointerMoved(start), button(start, true)])
                .1
                .is_empty()
        );
        assert!(ui.frame(vec![Event::PointerMoved(end)]).1.is_empty());
        if stale {
            ui.apply(&[Command::RenameTrack {
                track: ui.track,
                name: "Renamed".into(),
            }]);
        } else {
            assert!(ui.frame(vec![Event::PointerGone]).1.is_empty());
        }
        assert!(ui.frame(vec![button(end, false)]).1.is_empty());
        assert_eq!(values(&ui.session), before);
    }
    let outside = start + egui::vec2(250.0, 85.0);
    assert!(
        ui.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(ui.frame(vec![Event::PointerMoved(outside)]).1.is_empty());
    let (_, edits) = ui.frame(vec![button(outside, false)]);
    ui.apply(&edits);
    let after = values(&ui.session);
    assert_eq!(after[index("sym")], 1.0);
    assert_eq!(after[index("dist")], 1.0);
}

#[test]
fn compact_pickup_and_clav_positions_use_the_saved_model() {
    let mut ui = Harness::new("keys/D6 Funk");
    ui.set("view", 1.0);
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Clav");
    assert!(editor::find_text_position(&open, "H1–H8").is_none());
    assert!(ui.click(bounds(&open, 60.0).center()).is_empty());

    let before = values(&ui.session);
    let lower = editor::text_position(&open, "Lower");
    let edits = ui.click(lower);
    assert_eq!(edits.len(), 1);
    ui.apply(&edits);
    let mut expected = before;
    expected[index("pupos")] = 1.0;
    assert_eq!(values(&ui.session), expected);

    ui.set("model", 1.0 / 3.0);
    let (suitcase, _) = ui.frame(vec![]);
    editor::text_position(&suitcase, "Pickup · Suitcase");
    let plot = bounds(&suitcase, 60.0).shrink(8.0);
    let edits = ui.click(plot.right_top());
    ui.apply(&edits);
    let after = values(&ui.session);
    assert_eq!(after[index("sym")], 1.0);
    assert_eq!(after[index("dist")], 0.0);
}

#[test]
fn fx_reflows_in_the_dock_and_keeps_only_the_selected_cabinet_edit() {
    let mut h = Harness::new("keys/Bark Lead");
    h.set("cab", 0.0);
    let before = values(&h.session);
    let sound = h.frame(vec![]).0;
    assert!(h.click(editor::text_position(&sound, "FX")).is_empty());
    let fx = h.frame(vec![]).0;
    let pre = editor::text_position(&fx, "Preamp");
    let out = editor::text_position(&fx, "Output");
    assert!(out.y > pre.y);
    let combo = editor::text_position(&fx, "Combo");
    let edits = h.click(combo);
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    let mut expected = before.clone();
    expected[index("cab")] = 2.0 / 3.0;
    assert_eq!(values(&h.session), expected);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(values(&h.session), before);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(values(&h.session), expected);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), expected);
    let sound = editor::text_position(&h.frame(vec![]).0, "Sound");
    assert!(h.click(sound).is_empty());
    editor::text_position(&h.frame(vec![]).0, "Pickup · Tine");
}

#[test]
fn only_tremolo_expands_between_the_fixed_fx_sections() {
    let mut h = Harness::new("keys/Bark Lead");
    h.set("tremon", 1.0);
    let mut draw = |width: f32, click: Option<Pos2>| {
        let events = click.map_or_else(Vec::new, |pos| {
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]
        });
        h.editor.refresh(&h.session, Some(h.track));
        let mut commands = Vec::new();
        let output = h.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                // The row keeps the card 700 wide (KeysInstrumentCard.cs:40). Its window can grow.
                let tracks = super::super::array(&h.session.document().manifest()["tracks"]);
                let stage = DeviceKind::Instrument;
                let card = super::super::Card {
                    id: h.session.device_id(h.track, stage, 0).unwrap(),
                    stage,
                    slot: 0,
                    value: &tracks[0]["instrument"],
                };
                let chain = super::super::Chain {
                    session: &h.session,
                    track: h.track,
                    tracks,
                    node: &tracks[0],
                    len: 1,
                    language: crate::settings::Language::English,
                };
                egui::CentralPanel::default()
                    .show(ctx, |ui| h.editor.card(ui, card, chain, &mut commands));
            },
        );
        assert!(commands.is_empty());
        output.shapes
    };
    let fx = editor::text_position(&draw(720., None), "FX");
    draw(720., Some(fx));
    let mut layout = |width| {
        let shapes = draw(width, None);
        let preamp = editor::text_position(&shapes, "Preamp");
        let output = editor::text_position(&shapes, "Output");
        let graph = bounds(&shapes, 46.0);
        assert!((preamp.y - output.y).abs() < 8.0);
        assert!(preamp.x < graph.left() && graph.right() < output.x);
        (preamp.x, graph.width(), output.x)
    };
    let small = layout(720.0);
    let large = layout(940.0);
    assert!((large.0 - small.0).abs() < 1.0);
    assert!((large.1 - small.1 - 220.0).abs() < 1.0);
    assert!((large.2 - small.2 - 220.0).abs() < 1.0);
}

#[test]
fn f2014_pickup_types_signed_symmetry_and_distance() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    let mut ui = Harness::new("keys/Bark Lead");
    let at = bounds(&ui.frame(vec![]).0, HEIGHT).center();
    let before = values(&ui.session);
    assert!(
        ui.frame(click(at, PointerButton::Primary, Modifiers::ALT))
            .1
            .is_empty()
    );
    for (id, text, value, end) in [
        ("sym", "−50%", 0.25, egui::Key::Tab),
        ("dist", "63%", 0.63, egui::Key::Enter),
    ] {
        ui.frame(vec![]);
        assert!(ui.ctx.wants_keyboard_input());
        ui.frame(vec![Event::Text(text.into())]);
        let edits = ui.frame(key(end, Modifiers::NONE)).1;
        assert_eq!(edits.len(), 1);
        ui.apply(&edits);
        assert!((values(&ui.session)[index(id)] - value).abs() < 1e-6);
    }
    let edited = values(&ui.session);
    for _ in 0..2 {
        ui.session.undo(ui.session.stamp()).unwrap();
    }
    assert_eq!(values(&ui.session), before);
    for _ in 0..2 {
        ui.session.redo(ui.session.stamp()).unwrap();
    }
    assert_eq!(values(&ui.session), edited);
}
