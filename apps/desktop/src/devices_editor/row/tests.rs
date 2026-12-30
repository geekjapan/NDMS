// SPDX-License-Identifier: AGPL-3.0-only
//! The row of device cards against Nota's DeviceChainView at ea4778c2.

use eframe::egui::{
    self, Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    accesskit::Node, pos2, vec2,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

use crate::{
    devices_editor::{DeviceEditor, tests::test_context},
    settings::Language,
};

/// The Devices tab as tall as Nota opens it: 12 + 260 under the tab bar (MainWindow.Detail.cs:501).
const DOCK: f32 = 272.0;
const ADD: &str = "Add an audio effect";
/// A control in the body of a Compressor.
const THRESHOLD: &str = "Thresh";

pub(in crate::devices_editor) struct Dock {
    pub(in crate::devices_editor) ctx: Context,
    pub(in crate::devices_editor) editor: DeviceEditor,
    pub(in crate::devices_editor) session: ProjectSession,
    pub(in crate::devices_editor) track: TrackId,
    pub(in crate::devices_editor) size: egui::Vec2,
}

impl Dock {
    pub(in crate::devices_editor) fn new(manifest: Value, width: f32) -> Self {
        let ctx = test_context();
        ctx.enable_accesskit();
        ctx.set_embed_viewports(true);
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        let session = ProjectSession::new(document);
        let mut dock = Self {
            ctx,
            editor: DeviceEditor::default(),
            track: session.track_id(0).unwrap(),
            session,
            size: vec2(width, DOCK),
        };
        for _ in 0..3 {
            dock.draw(vec![]);
        }
        dock
    }

    pub(in crate::devices_editor) fn draw(
        &mut self,
        events: Vec<Event>,
    ) -> (FullOutput, Vec<Command>) {
        let mut commands = Vec::new();
        let modifiers = events.iter().rev().find_map(|event| match event {
            Event::PointerButton { modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        let input = RawInput {
            time: Some(self.ctx.input(|input| input.time) + 0.1),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            modifiers: modifiers.unwrap_or_default(),
            events,
            ..Default::default()
        };
        let output = self.ctx.run(input, |ctx| {
            commands.clear();
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    let (session, track) = (&self.session, Some(self.track));
                    self.editor
                        .show_dock(ui, session, track, Language::English, &mut commands);
                    assert!(ui.min_rect().right() <= self.size.x + 1.0);
                });
            let language = Language::English;
            self.editor.show_window(
                ctx,
                &self.session,
                language,
                false,
                &mut commands,
                |_, _| {},
            );
        });
        (output, commands)
    }

    /// Draws, and applies what the row asked for as one edit.
    pub(in crate::devices_editor) fn edit(&mut self, events: Vec<Event>) -> FullOutput {
        let (output, commands) = self.draw(events);
        if !commands.is_empty() {
            self.session
                .apply_manual(self.session.stamp(), &commands)
                .unwrap();
            self.editor.refresh(&self.session, Some(self.track));
        }
        output
    }

    pub(in crate::devices_editor) fn rect(&mut self, label: &str) -> Rect {
        let (output, _) = self.draw(vec![]);
        find(&output, label).unwrap_or_else(|| panic!("missing {label:?}"))
    }

    fn click(&mut self, label: &str) {
        let at = self.rect(label).center();
        self.edit(vec![Event::PointerMoved(at), press(at, true)]);
        self.edit(vec![press(at, false)]);
        self.edit(vec![]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) -> FullOutput {
        self.edit(vec![Event::PointerMoved(from), press(from, true)]);
        self.edit(vec![Event::PointerMoved(from + vec2(12.0, 0.0))]);
        self.edit(vec![Event::PointerMoved(to)]);
        let over = self.edit(vec![]);
        self.edit(vec![press(to, false)]);
        self.edit(vec![]);
        over
    }

    fn undo(&mut self) {
        self.session.undo(self.session.stamp()).unwrap();
        self.editor.refresh(&self.session, Some(self.track));
        self.draw(vec![]);
    }

    fn effects(&self) -> Vec<i64> {
        let devices = &self.session.document().manifest()["tracks"][0]["devices"];
        let kinds = devices.as_array().unwrap().iter();
        kinds.map(|d| d["builtinKind"].as_i64().unwrap()).collect()
    }
}

pub(in crate::devices_editor) fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(in crate::devices_editor) fn nodes(output: &FullOutput) -> &[(egui::accesskit::NodeId, Node)] {
    let update = output.platform_output.accesskit_update.as_ref();
    &update.unwrap().nodes
}

fn bounds(node: &Node) -> Option<Rect> {
    let bounds = node.bounds()?;
    Some(Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    ))
}

/// The leftmost control with this name.
pub(in crate::devices_editor) fn find(output: &FullOutput, label: &str) -> Option<Rect> {
    nodes(output)
        .iter()
        .filter(|(_, node)| node.label() == Some(label))
        .filter_map(|(_, node)| bounds(node))
        .min_by(|a, b| a.left().total_cmp(&b.left()))
}

/// The nodes in the order in which a screen reader walks them.
fn reading_order(output: &FullOutput) -> Vec<&Node> {
    let all: std::collections::HashMap<_, _> =
        nodes(output).iter().map(|(id, node)| (*id, node)).collect();
    let children: std::collections::HashSet<_> =
        all.values().flat_map(|node| node.children()).collect();
    let mut stack: Vec<_> = all.keys().filter(|id| !children.contains(id)).collect();
    let mut order = Vec::new();
    while let Some(id) = stack.pop() {
        if let Some(node) = all.get(id) {
            order.push(*node);
            stack.extend(node.children().iter().rev());
        }
    }
    order
}

/// The left edge of each card, from its title.
fn lefts(output: &FullOutput, titles: &[&str]) -> Vec<f32> {
    titles
        .iter()
        .map(|title| {
            find(output, title)
                .unwrap_or_else(|| panic!("missing {title:?}"))
                .left()
                - 7.0
        })
        .collect()
}

fn lead() -> Value {
    json!({"formatVersion": 39, "tracks": [
        {"type": 1, "name": "Lead", "midiEffects": [{"kind": 0}], "instrument": {"kind": 12},
         "devices": [{"builtinKind": 1}, {"builtinKind": 2, "folded": true}, {"builtinKind": 4}]},
        {"type": 0, "name": "Drums"}
    ]})
}

/// An audio track with this many effects, a Compressor and a Utility in turn.
fn many(count: usize) -> Value {
    let devices: Vec<_> = (0..count)
        .map(|index| json!({"builtinKind": if index % 2 == 0 { 1 } else { 4 }}))
        .collect();
    json!({"formatVersion": 39, "tracks": [{"type": 0, "name": "Many", "devices": devices}]})
}

#[test]
fn f0463_cards_stand_side_by_side_at_the_widths_of_nota() {
    let mut dock = Dock::new(lead(), 3200.0);
    let (output, _) = dock.draw(vec![]);
    // The cards in the order of the signal, 6 apart: L 700, Rhythm L 700, L 700, folded 28, L 700
    // (DeviceDefinition.cs widths, DeviceChainView.Fold.cs:22, NotaGeometry.cs:92).
    let titles = ["Arpeggiator", "Rhythm", "Compressor", "Utility"];
    assert_eq!(
        lefts(&output, &titles),
        [6.0, 712.0, 1418.0, 2158.0],
        "each card starts where the last one ends"
    );
    let strip = find(&output, "Reverb").expect("the folded card keeps its name");
    assert!((2124.0..=2152.0).contains(&strip.left()) && strip.right() <= 2152.0);
    let tops = titles.map(|title| find(&output, title).unwrap().top());
    assert!(tops.iter().all(|top| *top == tops[0]), "{tops:?}");
    // The add key follows the last card at the height of the cards.
    let add = find(&output, ADD).unwrap();
    assert_eq!(
        add,
        Rect::from_min_size(pos2(2864.0, 6.0), vec2(28.0, 260.0))
    );
}

#[test]
fn f0463_every_card_is_open_and_small_cards_are_260_wide() {
    let mut song = many(3);
    let small: Vec<_> = ndms_effects::builtin_parameters(1)
        .unwrap()
        .iter()
        .map(|p| if p.name == "View" { 1.0 } else { p.default })
        .collect();
    song["tracks"][0]["devices"][0]["params"] = json!(small);
    let mut dock = Dock::new(song, 2000.0);
    let (output, _) = dock.draw(vec![]);
    let bypass = |label: &str| {
        let all = nodes(&output).iter();
        all.filter(|(_, node)| node.label() == Some(label)).count()
    };
    assert_eq!(bypass("Bypass Compressor"), 2);
    assert_eq!(bypass("Bypass Utility"), 1);
    // S 260, then L 700. No card waits for a click to show its controls.
    assert_eq!(lefts(&output, &["Compressor", "Utility"]), [6.0, 272.0]);
    assert!(find(&output, THRESHOLD).is_some());
    assert!(dock.editor.selected.is_none());
}

#[test]
fn f0463_a_narrow_window_scrolls_the_row_and_never_the_window() {
    let mut dock = Dock::new(lead(), 480.0);
    let first = dock.rect("Arpeggiator");
    assert!(dock.rect(ADD).left() > 480.0);
    // The wheel turns up and down, and the row goes sideways (DeviceChainView.cs:144-154). Over a
    // header, no control takes it first.
    let at = first.center();
    for _ in 0..30 {
        dock.draw(vec![
            Event::PointerMoved(at),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -400.0),
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    for _ in 0..20 {
        dock.draw(vec![]);
    }
    let add = dock.rect(ADD);
    assert!((0.0..480.0).contains(&add.left()), "{add:?}");
    assert_eq!(add.top(), 6.0, "the row keeps its height");
    assert!(dock.rect("Arpeggiator").right() < 0.0);
}

#[test]
fn f0463_a_low_window_scrolls_the_whole_view() {
    let mut dock = Dock::new(lead(), 900.0);
    dock.size.y = 150.0;
    // The cards keep 260 (DeviceCardKit.cs:75), so the end of the card is below the window.
    assert_eq!(dock.rect(ADD).height(), 260.0);
    let strip = dock.rect("Reverb");
    assert!(strip.height() > 150.0, "{strip:?}");
}

#[test]
fn f0463_a_tall_window_gives_the_cards_its_height() {
    let mut dock = Dock::new(lead(), 900.0);
    dock.size.y = 600.0;
    assert_eq!(dock.rect(ADD).height(), 588.0);
}

#[test]
fn f0463_twenty_four_devices_keep_their_order_and_draw_the_bodies_near_the_view() {
    let mut dock = Dock::new(many(24), 1000.0);
    let (output, _) = dock.draw(vec![]);
    let titles: Vec<_> = reading_order(&output)
        .iter()
        .filter(|node| matches!(node.label(), Some("Compressor" | "Utility")))
        .map(|node| {
            (
                node.label().unwrap().to_owned(),
                bounds(node).unwrap().left(),
            )
        })
        .collect();
    assert_eq!(titles.len(), 24, "every card can be reached");
    for (index, (title, left)) in titles.iter().enumerate() {
        assert_eq!(title, ["Compressor", "Utility"][index % 2]);
        assert_eq!(
            *left,
            13.0 + 706.0 * index as f32,
            "read in the order shown"
        );
    }
    let bodies = |output: &FullOutput| {
        let all = nodes(output).iter();
        all.filter(|(_, node)| node.label() == Some(THRESHOLD))
            .count()
    };
    assert!((1..=2).contains(&bodies(&output)), "{}", bodies(&output));

    // Revealing the last one brings its body.
    let last = dock.session.device_id(dock.track, DeviceKind::Audio, 22);
    dock.editor.reveal = last;
    for _ in 0..12 {
        dock.draw(vec![]);
    }
    let (output, _) = dock.draw(vec![]);
    let threshold = nodes(&output)
        .iter()
        .filter(|(_, node)| node.label() == Some(THRESHOLD))
        .filter_map(|(_, node)| bounds(node))
        .any(|rect| (0.0..1000.0).contains(&rect.center().x));
    assert!(threshold, "the revealed card shows its controls");
}

#[test]
fn f0463_tab_walks_the_cards_from_left_to_right_and_keeps_them_in_view() {
    // A typed value keeps Tab on its own card (ValueEntry.cs:14-15), so the effects are folded.
    let mut song = lead();
    let folded = |kind: i32| json!({"builtinKind": kind, "folded": true});
    song["tracks"][0]["devices"] = json!([1, 2, 4].map(folded));
    let mut dock = Dock::new(song, 640.0);
    let tab = |modifiers| Event::Key {
        key: Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let title =
        |label: &str| ["Arpeggiator", "Rhythm", "Compressor", "Reverb", "Utility"].contains(&label);
    let mut walked = Vec::new();
    let step = |dock: &mut Dock, modifiers| {
        dock.draw(vec![tab(modifiers)]);
        for _ in 0..12 {
            dock.draw(vec![]);
        }
        let (output, _) = dock.draw(vec![]);
        let focus = output.platform_output.accesskit_update.as_ref();
        let focus = focus.unwrap().focus;
        let (_, node) = nodes(&output).iter().find(|(id, _)| *id == focus)?;
        let label = match node.label() {
            Some(label) => label.to_owned(),
            None => format!("{:?} {:?} {:?}", node.role(), node.value(), node.bounds()),
        };
        Some((label, bounds(node)))
    };
    let mut steps = Vec::new();
    for _ in 0..600 {
        let Some((label, rect)) = step(&mut dock, Modifiers::NONE) else {
            steps.push("nothing".to_owned());
            continue;
        };
        steps.push(label.clone());
        if title(&label) {
            let rect = rect.unwrap();
            assert!(
                rect.left() < 640.0 && rect.right() > 0.0,
                "{label} is out of view at {rect:?}"
            );
            walked.push(label.clone());
        }
        if label == ADD {
            break;
        }
    }
    assert_eq!(
        walked,
        ["Arpeggiator", "Rhythm", "Compressor", "Reverb", "Utility"],
        "{steps:?}"
    );
    // And back: the first title before the add key is the last card's.
    for _ in 0..200 {
        let back = step(&mut dock, Modifiers::SHIFT);
        if let Some((label, Some(rect))) = back
            && title(&label)
        {
            assert_eq!(label, "Utility");
            assert!(rect.left() < 640.0 && rect.right() > 0.0);
            return;
        }
    }
    panic!("Shift+Tab never reached a title");
}

#[test]
fn f0463_a_dragged_header_moves_the_card_into_the_gap_as_one_edit() {
    let mut song = many(4);
    for (index, kind) in [1, 2, 4, 16].into_iter().enumerate() {
        song["tracks"][0]["devices"][index] = json!({"builtinKind": kind, "folded": true});
    }
    let mut dock = Dock::new(song, 1200.0);
    let titles = ["Compressor", "Reverb", "Utility"];
    let at = titles.map(|title| dock.rect(title).center());
    // Folded cards are 28 wide and 6 apart. Past the middle of the third one lies the third gap.
    let over = dock.drag(at[0], at[2] + vec2(3.0, 0.0));
    let lines: Vec<_> = over
        .shapes
        .iter()
        .filter_map(|shape| match shape.shape {
            egui::Shape::LineSegment { points, stroke } if stroke.width == 3.0 => Some(points),
            _ => None,
        })
        .collect();
    // 3 wide, 12 shorter than the cards, between the third and the fourth (Clipboard.cs:775-790).
    assert_eq!(lines, [[pos2(105.0, 12.0), pos2(105.0, 260.0)]]);
    assert_eq!(dock.effects(), [2, 4, 1, 16]);
    dock.undo();
    assert_eq!(dock.effects(), [1, 2, 4, 16]);

    // To the left of the first one's middle.
    dock.drag(at[2], at[0] - vec2(3.0, 0.0));
    assert_eq!(dock.effects(), [4, 1, 2, 16]);
    // Letting go outside the row, or in the card's own gaps, changes nothing.
    let revision = dock.session.stamp();
    dock.drag(at[1], at[1] + vec2(9.0, 0.0));
    dock.drag(at[1], pos2(at[2].x, 600.0));
    assert_eq!(dock.session.stamp(), revision);
}

#[test]
fn f0463_selected_cards_move_together_and_the_instrument_stays() {
    let mut song = lead();
    let folded = |kind: i32| json!({"builtinKind": kind, "folded": true});
    song["tracks"][0]["devices"] = json!([1, 2, 4, 16].map(folded));
    let mut dock = Dock::new(song, 1700.0);
    let effects = ["Compressor", "Reverb", "Utility"];
    let ids: Vec<_> = (0..4)
        .map(|slot| dock.session.device_id(dock.track, DeviceKind::Audio, slot))
        .map(Option::unwrap)
        .collect();
    dock.editor.show_selection(vec![ids[0], ids[1]]);
    dock.editor.reveal = None;
    let at = effects.map(|title| dock.rect(title).center());
    dock.drag(at[1], at[2] + vec2(3.0, 0.0));
    assert_eq!(dock.effects(), [4, 1, 2, 16]);
    assert!(dock.editor.is_selected(ids[0]) && dock.editor.is_selected(ids[1]));
    dock.undo();
    assert_eq!(dock.effects(), [1, 2, 4, 16], "one edit moves both");

    let before = dock.session.stamp();
    let instrument = dock.rect("Rhythm").center();
    dock.drag(instrument, at[2]);
    assert_eq!(dock.session.stamp(), before);
}

#[test]
fn f0463_a_fold_follows_its_device_through_undo_moves_and_saving() {
    let mut dock = Dock::new(many(2), 1600.0);
    let at = dock.rect("Compressor").center();
    for _ in 0..2 {
        dock.edit(vec![Event::PointerMoved(at), press(at, true)]);
        dock.edit(vec![press(at, false)]);
    }
    let (output, _) = dock.draw(vec![]);
    // Folded: 28 wide with the power and Remove keys, and no body (DeviceChainView.Fold.cs).
    assert_eq!(lefts(&output, &["Utility"]), [40.0]);
    for label in ["Bypass Compressor", "Remove Compressor"] {
        let key = find(&output, label).unwrap();
        assert!(key.left() >= 6.0 && key.right() <= 34.0, "{label} {key:?}");
    }
    assert!(find(&output, THRESHOLD).is_none());
    let name = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Compressor" => Some(text),
        _ => None,
    });
    let name = name.expect("the strip shows the name");
    assert_eq!(name.angle, std::f32::consts::FRAC_PI_2, "read from the top");
    let bounds = name.visual_bounding_rect();
    assert!(bounds.left() >= 6.0 && bounds.right() <= 34.0, "{bounds:?}");
    assert!(bounds.top() >= 6.0 + 22.0 && bounds.height() > bounds.width());

    // The fold belongs to the device, not to its place.
    let device = dock.session.device_id(dock.track, DeviceKind::Audio, 0);
    let device = device.unwrap();
    let step = Command::MoveDevice { device, index: 1 };
    dock.session
        .apply_manual(dock.session.stamp(), &[step])
        .unwrap();
    assert_eq!(dock.rect("Utility").left(), 13.0);
    assert!(dock.rect("Compressor").left() >= 712.0);

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Folded.nota");
    ndms_storage::save_as(dock.session.document(), &bundle).unwrap();
    let saved = ProjectDocument::open(&bundle).unwrap();
    let mut reopened = Dock::new(saved.manifest().clone(), 1600.0);
    let strip = reopened.rect("Compressor");
    assert!(strip.left() >= 712.0 && strip.right() <= 740.0, "{strip:?}");
    assert!(reopened.rect(ADD).left() == 746.0);

    // Undo gives back the place, then the open card.
    dock.undo();
    dock.undo();
    assert_eq!(dock.rect("Utility").left(), 719.0);
}

#[test]
fn f0463_the_header_keys_edit_their_own_card() {
    let mut dock = Dock::new(many(2), 1600.0);
    dock.click("Bypass Utility");
    let read = |dock: &Dock, slot: usize| {
        dock.session.document().manifest()["tracks"][0]["devices"][slot].clone()
    };
    assert_eq!(read(&dock, 1)["bypassed"], true);
    assert!(read(&dock, 0)["bypassed"] != true);
    dock.click("Small device view");
    assert_eq!(dock.rect("Utility").left(), 279.0, "S makes the first 260");
    dock.click("Remove Compressor");
    assert_eq!(dock.effects(), [4]);
}

#[test]
fn f0463_a_card_in_its_own_window_leaves_a_place_of_260() {
    let mut dock = Dock::new(many(3), 1800.0);
    dock.size.y = 700.0;
    let utility = "Utility: Open this device in a separate window";
    dock.click(utility);
    let (output, _) = dock.draw(vec![]);
    let place = find(&output, "Open in its own window").expect("the row keeps its place");
    assert!(place.left() >= 712.0 && place.right() <= 972.0, "{place:?}");
    assert!(find(&output, "Dock device editor").is_some());
    // The cards beside it still work (DeviceChainView.Window.cs:164-187).
    let mut compressors = nodes(&output)
        .iter()
        .filter(|(_, node)| node.label() == Some("Compressor"))
        .filter_map(|(_, node)| bounds(node))
        .map(|rect| rect.left())
        .collect::<Vec<_>>();
    compressors.sort_by(f32::total_cmp);
    assert_eq!(compressors, [13.0, 985.0]);
    dock.click("Dock device editor");
    let (output, _) = dock.draw(vec![]);
    assert!(find(&output, "Open in its own window").is_none());
    assert_eq!(find(&output, "Utility").unwrap().left(), 719.0);
}

#[test]
fn f0463_the_master_and_a_return_use_the_same_row() {
    let song = json!({"formatVersion": 39,
        "tracks": [{"type": 2, "name": "Verb", "returnIndex": 0,
            "devices": [{"builtinKind": 2}, {"builtinKind": 1}]}],
        "master": {"devices": [{"builtinKind": 1}, {"builtinKind": 4}, {"builtinKind": 16}]}});
    let mut dock = Dock::new(song, 2400.0);
    let (output, _) = dock.draw(vec![]);
    assert_eq!(lefts(&output, &["Reverb", "Compressor"]), [6.0, 712.0]);
    assert!(
        find(
            &output,
            "Drop an instrument here, or press to browse instruments"
        )
        .is_none()
    );

    dock.track = TrackId::MASTER;
    for _ in 0..3 {
        dock.draw(vec![]);
    }
    let (output, _) = dock.draw(vec![]);
    assert_eq!(lefts(&output, &["Compressor", "Utility"]), [6.0, 712.0]);
    let at = ["Compressor", "Utility"].map(|title| dock.rect(title).center());
    // Past the middle of the second card, which is 700 wide from 712.
    dock.drag(at[0], pos2(1100.0, at[1].y));
    let kinds = |dock: &Dock| {
        let devices = &dock.session.document().manifest()["master"]["devices"];
        let kinds = devices.as_array().unwrap().iter();
        kinds.map(|d| d["builtinKind"].as_i64()).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&dock), [Some(4), Some(1), Some(16)]);
    let at = dock.rect("Utility").center();
    for _ in 0..2 {
        dock.edit(vec![Event::PointerMoved(at), press(at, true)]);
        dock.edit(vec![press(at, false)]);
    }
    assert_eq!(dock.rect("Compressor").left(), 47.0, "a folded Master card");
}

#[test]
fn f0463_a_track_without_an_instrument_keeps_its_place() {
    let song = json!({"formatVersion": 39, "tracks": [
        {"type": 1, "name": "Empty", "instrument": {"kind": -2}, "devices": [{"builtinKind": 4}]}]});
    let mut dock = Dock::new(song, 1300.0);
    let empty = dock.rect("Drop an instrument here, or press to browse instruments");
    // DeviceChainView.Instruments.cs: 196 wide, at the height of the cards.
    assert_eq!(
        empty,
        Rect::from_min_size(pos2(6.0, 6.0), vec2(196.0, 260.0))
    );
    assert_eq!(dock.rect("Utility").left(), 215.0);
    dock.click("Drop an instrument here, or press to browse instruments");
    assert!(dock.editor.take_find_instrument());
    dock.click(ADD);
    assert!(dock.editor.take_find_effect());
}

#[test]
fn f0463_two_racks_side_by_side_keep_their_own_chains() {
    let song = json!({"formatVersion": 39, "tracks": [
        {"type": 0, "name": "Racks", "devices": [{"builtinKind": 5}, {"builtinKind": 5}]}]});
    let mut dock = Dock::new(song, 1500.0);
    let racks: Vec<_> = (0..2)
        .map(|slot| dock.session.device_id(dock.track, DeviceKind::Audio, slot))
        .map(Option::unwrap)
        .collect();
    // The first rack gets a chain. The second one still has none.
    let add = ndms_session::RackEdit::AddChain {
        instrument_kind: None,
    };
    dock.session
        .apply_manual(
            dock.session.stamp(),
            &[Command::EditRack {
                rack: racks[0],
                edit: add,
            }],
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let (output, _) = dock.draw(vec![]);
        let chains: Vec<_> = nodes(&output)
            .iter()
            .filter(|(_, node)| node.label().is_some_and(|label| label.contains("Chain 1")))
            .filter_map(|(_, node)| Some((node.label()?.to_owned(), bounds(node)?)))
            .collect();
        if !chains.is_empty() {
            let first = |(_, rect): &(String, Rect)| rect.center().x < 706.0;
            assert!(chains.iter().all(first), "{chains:?}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the racks never read");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn f0442_a_key_without_its_track_is_named_and_can_be_changed_on_the_card() {
    let mut song = lead();
    song["tracks"][0]["devices"] = json!([{"builtinKind": 1, "sidechainSource": 9}]);
    let mut dock = Dock::new(song, 2400.0);
    let (output, _) = dock.draw(vec![]);
    let named = nodes(&output).iter().find_map(|(_, node)| {
        let text = node.value().or(node.label())?;
        text.contains("Missing source").then(|| bounds(node))
    });
    let picker = named.flatten().expect("the card names the missing source");
    let at = picker.center();
    dock.edit(vec![Event::PointerMoved(at), press(at, true)]);
    dock.edit(vec![press(at, false)]);
    dock.click("Drums");
    let device = &dock.session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(device["sidechainSource"], 1);
}

/// The Inspector is NDMS's own place and too narrow for the smallest card of Nota, 260.
#[test]
fn f0463_a_place_narrower_than_a_card_stacks_them_and_opens_the_selected_one() {
    let mut dock = Dock::new(
        json!({"formatVersion": 39, "tracks": [{"type": 0, "name": "Drums", "devices": [
            {"builtinKind": 1}, {"builtinKind": 4}, {"builtinKind": 9, "folded": true}
        ]}]}),
        240.0,
    );
    dock.size.y = 2000.0;
    let titles = ["Compressor", "Utility", "Auto Pan"];
    let (output, _) = dock.draw(vec![]);
    let tops = titles.map(|title| find(&output, title).unwrap());
    assert!(tops.windows(2).all(|pair| pair[0].bottom() < pair[1].top()));
    assert!(tops.windows(2).all(|pair| pair[0].left() == pair[1].left()));
    assert!(tops[2].bottom() < 300.0, "closed cards are one line each");
    assert!(find(&output, THRESHOLD).is_none());

    dock.click("Compressor");
    let (output, _) = dock.draw(vec![]);
    let body = find(&output, THRESHOLD).expect("the selected card is open");
    assert!(body.right() <= 240.0);
    assert!(find(&output, "Utility").unwrap().top() > body.bottom());

    let from = dock.rect("Auto Pan").center();
    let to = dock.rect("Compressor").center_top() + vec2(0.0, 1.0);
    dock.drag(from, to);
    assert_eq!(dock.effects(), [9, 1, 4]);
    dock.undo();
    assert_eq!(dock.effects(), [1, 4, 9]);
    dock.click("Remove Utility");
    assert_eq!(dock.effects(), [1, 9]);
}

/// RackCard.Chains.cs:478-548 lays the devices of a chain from left to right in small cards, and
/// RackCard.Clipboard.cs:231-320 moves one of them between the others.
#[test]
fn f0463_the_devices_of_a_chain_stand_side_by_side_and_move_along_it() {
    use ndms_session::RackEdit;

    let song = json!({"formatVersion": 39, "tracks": [
        {"type": 0, "name": "Rack", "devices": [{"builtinKind": 5}]}]});
    let mut dock = Dock::new(song, 1000.0);
    let rack = dock
        .session
        .device_id(dock.track, DeviceKind::Audio, 0)
        .unwrap();
    let add = |builtin_kind| RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind,
    };
    let chain = RackEdit::AddChain {
        instrument_kind: None,
    };
    for edit in [chain, add(1), add(4), add(3)] {
        let edit = Command::EditRack { rack, edit };
        let stamp = dock.session.stamp();
        dock.session.apply_manual(stamp, &[edit]).unwrap();
    }
    let kinds = |dock: &Dock| {
        let state = dock.session.rack_state(rack).unwrap();
        state.chains[0]
            .effects
            .iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>()
    };
    let titles = ["Compressor", "Utility", "Delay"];
    let read = |dock: &mut Dock, title: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some(rect) = find(&dock.draw(vec![]).0, title) {
                return rect;
            }
            assert!(std::time::Instant::now() < deadline, "missing {title:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let row = read(&mut dock, "Chain 1").center();
    dock.edit(vec![Event::PointerMoved(row), press(row, true)]);
    dock.edit(vec![press(row, false)]);
    let cards = titles.map(|title| read(&mut dock, title));
    assert!(
        cards
            .windows(2)
            .all(|pair| pair[0].right() < pair[1].left())
    );
    assert!(cards.iter().all(|card| card.top() == cards[0].top()));
    assert!(cards.iter().all(|card| card.width() <= 96.0), "{cards:?}");

    // The Delay goes before the Compressor as one edit.
    dock.drag(cards[2].center(), cards[0].left_center() + vec2(2.0, 0.0));
    assert_eq!(kinds(&dock), [3, 1, 4]);
    dock.undo();
    assert_eq!(kinds(&dock), [1, 4, 3]);
}
