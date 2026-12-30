// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

fn at(output: &FullOutput, label: &str) -> Pos2 {
    bounds(control(output, label).1).center()
}

fn click(ui: &mut Harness, at: Pos2, button: PointerButton) -> FullOutput {
    ui.frame(vec![
        Event::PointerMoved(at),
        Event::PointerButton {
            pos: at,
            button,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    ui.frame(vec![Event::PointerButton {
        pos: at,
        button,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    ui.frame(vec![])
}

fn keyboard(key: egui::Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn meter_track_add_edit_drag_delete_undo_and_bundle_roundtrip() {
    let mut ui = Harness::new(48.);
    ui.app.settings.current.show_menu_bar = true;
    let hidden = ui.frame(vec![]);
    assert!(!paints_text(&hidden, "Time signatures", SCREEN));
    let shown = click(&mut ui, at(&hidden, "Meter"), PointerButton::Primary);
    let ruler = bounds(control(&shown, "Seek using time ruler").1);
    let lane = bounds(control(&shown, "Time signature lane").1);
    let original_stamp = ui.workspace().session.stamp();

    let base = click(&mut ui, at(&shown, "4/4"), PointerButton::Primary);
    assert!(paints_text(&base, "Time signature", SCREEN));
    assert!(!paints_text(&base, "Delete marker", SCREEN));
    ui.frame(vec![keyboard(egui::Key::Escape)]);
    assert_eq!(ui.workspace().session.stamp(), original_stamp);

    ui.app.playback.beat = 3.2;
    let shown = ui.frame(vec![]);
    let editor = click(&mut ui, at(&shown, "+ Add"), PointerButton::Primary);
    let editor = ui.frame(vec![set_number(&editor, "Numerator", 5.)]);
    let after_add = click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    let meter = &ui.workspace().song.meter;
    assert_eq!(meter.at_beat(3.999).marker.numerator, 4);
    assert_eq!(meter.at_beat(4.0).marker.numerator, 5);
    assert_eq!(meter.beat_at_bar(2), 9.);
    assert_eq!(
        ui.workspace().session.stamp().revision,
        original_stamp.revision + 1
    );

    let marker = at(&after_add, "3/8");
    let point = pos2(marker.x + 101., marker.y);
    ui.frame(vec![Event::PointerMoved(marker), pointer(marker, true)]);
    ui.frame(vec![Event::PointerMoved(point)]);
    assert_eq!(ui.workspace().song.meter.at_beat(9.).marker.numerator, 3);
    ui.frame(vec![pointer(point, false)]);
    let moved = ui.frame(vec![]);
    let meter = &ui.workspace().song.meter;
    assert_eq!(meter.at_beat(13.999).marker.numerator, 5);
    assert_eq!(meter.at_beat(14.).marker.bar, 3);
    assert_eq!(meter.at_beat(14.).marker.denominator, 8);

    let editor = click(&mut ui, at(&moved, "3/8"), PointerButton::Primary);
    click(
        &mut ui,
        at(&editor, "Delete marker"),
        PointerButton::Primary,
    );
    assert_eq!(ui.workspace().song.meter.at_beat(14.).marker.numerator, 5);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().song.meter.at_beat(14.).marker.denominator, 8);

    let open = click(
        &mut ui,
        pos2(ruler.left() + 17.2 * 48., lane.center().y),
        PointerButton::Secondary,
    );
    click(&mut ui, at(&open, "Apply meter"), PointerButton::Primary);
    let meter = &ui.workspace().song.meter;
    assert_eq!(meter.at_beat(16.999).marker.bar, 3);
    assert_eq!(meter.at_beat(17.).marker.bar, 5);
    let visible = ui.frame(vec![]);
    let hidden = click(&mut ui, at(&visible, "Meter"), PointerButton::Primary);
    assert!(!paints_text(&hidden, "Time signatures", SCREEN));
    assert_eq!(ui.workspace().song.meter.at_beat(17.).marker.bar, 5);

    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("meters.nota");
    let document = ui.workspace().session.document();
    ndms_storage::save_as(document, &bundle).unwrap();
    let saved = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(
        saved.manifest()["transport"],
        document.manifest()["transport"]
    );
    let reloaded = ndms_transport::MeterMap::from_manifest(saved.manifest()).unwrap();
    assert_eq!(reloaded.at_beat(14.).marker.bar, 3);
    assert_eq!(reloaded.at_beat(17.).marker.bar, 5);
}

#[test]
fn meter_track_view_menu_and_double_click_allow_a_new_denominator() {
    let mut ui = Harness::new(48.);
    ui.app.settings.current.show_menu_bar = true;
    let initial = ui.frame(vec![]);
    let menu = click(&mut ui, at(&initial, "View"), PointerButton::Primary);
    let shown = click(
        &mut ui,
        at(&menu, "Time signature track"),
        PointerButton::Primary,
    );
    let ruler = bounds(control(&shown, "Seek using time ruler").1);
    let lane = bounds(control(&shown, "Time signature lane").1);
    let empty = pos2(ruler.left() + 12.2 * 48., lane.center().y);
    click(&mut ui, empty, PointerButton::Primary);
    let editor = click(&mut ui, empty, PointerButton::Primary);
    assert!(paints_text(&editor, "Time signature", SCREEN));
    let editor = click(&mut ui, at(&editor, "16"), PointerButton::Primary);
    assert_eq!(ui.workspace().session.stamp().revision, 0);
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    let meter = &ui.workspace().song.meter;
    assert_eq!(meter.at_beat(12.499).marker.denominator, 8);
    assert_eq!(meter.at_beat(12.5).marker.denominator, 16);
    assert_eq!(meter.beat_at_bar(6), 13.25);
}

#[test]
fn meter_track_names_a_bar_in_use_in_the_chosen_language_until_the_bar_changes() {
    use crate::settings::Language;

    for (language, message, bar, apply) in [
        (
            Language::English,
            "This bar already has a time signature.",
            "Bar",
            "Apply meter",
        ),
        (
            Language::Japanese,
            "この小節にはすでに拍子があります。",
            "小節",
            "拍子を適用",
        ),
    ] {
        let mut ui = Harness::new(48.);
        ui.app.settings.current.language = language;
        ui.app.settings.current.arrangement_show_meter_track = true;
        ui.app.playback.beat = 3.2;
        let shown = ui.frame(vec![]);
        let add = language.text("+ Add");
        let editor = click(&mut ui, at(&shown, add), PointerButton::Primary);
        let editor = ui.frame(vec![set_number(&editor, bar, 3.)]);
        let refused = click(&mut ui, at(&editor, apply), PointerButton::Primary);
        assert!(paints_text(&refused, message, SCREEN), "{language:?}");
        assert_eq!(ui.workspace().session.stamp().revision, 0);

        ui.frame(vec![set_number(&refused, bar, 2.)]);
        let changed = ui.frame(vec![]);
        assert!(!paints_text(&changed, message, SCREEN), "{language:?}");
        click(&mut ui, at(&changed, apply), PointerButton::Primary);
        assert_eq!(ui.workspace().song.meter.at_beat(4.).marker.bar, 1);
    }
}

#[test]
fn f0061_f0073_hidden_meter_updates_transport_clicks_and_both_roundtripped_grids() {
    let mut ui = Harness::new(48.);
    ui.app.show_mixer = false;
    let project = ui.workspace().session.document();
    let mut manifest = project.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(12);
    let edited = project.with_manifest(manifest).unwrap();
    ui.app.replace(edited, &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    ui.app.dispatch(Action::Seek(8.75), &ui.ctx);
    let hidden = ui.frame(vec![]);
    assert!(!paints_text(&hidden, "Time signatures", SCREEN));

    let enabled = click(&mut ui, at(&hidden, "Click"), PointerButton::Primary);
    let click_settings = click(
        &mut ui,
        at(&enabled, "Metronome settings"),
        PointerButton::Primary,
    );
    let options = click(
        &mut ui,
        at(&click_settings, "Options"),
        PointerButton::Primary,
    );
    click(&mut ui, at(&options, "2"), PointerButton::Primary);
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("meter-accents.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &bundle).unwrap();
    let saved = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(
        saved.manifest()["transport"]["meterMarkers"][1]["gridAccents"],
        2
    );

    let mut transport = ndms_transport::Transport::from_manifest(saved.manifest(), 48_000).unwrap();
    let mut pulses = Vec::new();
    transport.seek(7.).unwrap();
    transport.play(false);
    transport.process_block(60_001, |segment| {
        pulses.extend(segment.clicks());
    });
    use ndms_transport::ClickAccent::{Normal, Strong};
    assert_eq!(
        pulses,
        [
            (0, Normal),
            (24_000, Strong),
            (36_000, Normal),
            (48_000, Normal),
            (60_000, Strong)
        ]
    );

    ui.app.replace(saved, &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    ui.app.editor_visible = true;
    ui.app.dispatch(Action::Seek(8.75), &ui.ctx);
    let reopened = ui.frame(vec![]);
    // Select the clip before returning to the second meter. A stopped lane click seeks.
    let ruler = bounds(control(&reopened, "Seek using time ruler").1);
    let point = pos2(ruler.left() + 3. * 48., at(&reopened, "Phrase").y);
    click(&mut ui, point, PointerButton::Primary);
    assert_eq!(ui.app.playback.beat, 3.);
    ui.app.dispatch(Action::Seek(8.75), &ui.ctx);
    let grids = ui.frame(vec![]);
    assert!(!paints_text(&grids, "Time signatures", SCREEN));
    assert_eq!(
        control(&grids, "Time signature numerator")
            .1
            .numeric_value(),
        Some(3.)
    );
    assert_eq!(
        control(&grids, "Time signature denominator")
            .1
            .numeric_value(),
        Some(8.)
    );

    let accent_at = |role, x: f32, y: f32| {
        paints(&grids, |shape, clip| {
            matches!(shape, Shape::LineSegment { points: [top, bottom], stroke }
                if stroke.width == 2.0 && stroke.color == grid_ink(role)
                    && (top.x - x).abs() < 0.05 && (bottom.x - x).abs() < 0.05
                    && top.y < y && bottom.y > y && clip.contains(pos2(x, y)))
        })
    };
    let ruler = bounds(control(&grids, "Seek using time ruler").1);
    let x = |beat: f32| ruler.left() + beat * 48.;
    let track_y = at(&grids, "Bus").y;
    for (beat, accented) in [(7.5, false), (8.5, true), (9., false), (10., true)] {
        assert_eq!(
            accent_at("GridBar", x(beat), track_y),
            accented,
            "beat {beat}"
        );
    }

    let roll = grids
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Piano roll"))
        .map(|(_, node)| bounds(node))
        .max_by(|a, b| a.width().total_cmp(&b.width()))
        .unwrap();
    let bar_x = |label| {
        let x = std::cell::Cell::new(None);
        assert!(paints(&grids, |shape, clip| {
            if let Shape::Text(text) = shape
                && text.galley.text() == label
                && roll.intersect(clip).contains(text.pos)
            {
                x.set(Some(text.pos.x - 4.0));
                return true;
            }
            false
        }));
        x.get().unwrap()
    };
    let bar2 = bar_x("2");
    let bar3 = bar_x("3");
    let bar4 = bar_x("4");
    let beat_width = (bar3 - bar2) / 4.;
    assert!((bar4 - bar3 - 1.5 * beat_width).abs() < 0.05);
    // Nota draws accents with GridBar in the arrangement and BorderStrong in the roll.
    for (x, accented) in [
        (bar3 + 0.5 * beat_width, true),
        (bar4 + 0.5 * beat_width, true),
        (bar3 + beat_width, false),
    ] {
        assert_eq!(accent_at("BorderStrong", x, roll.center().y), accented);
    }
}

fn unmarked(numerator: u32, denominator: u32) -> Harness {
    let mut ui = Harness::new(48.);
    ui.app.settings.current.arrangement_show_meter_track = true;
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({
        "bpm": 120, "timeSigNumerator": numerator, "timeSigDenominator": denominator
    });
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);
    ui
}

fn open(ui: &mut Harness, document: ProjectDocument) {
    ui.app.replace(document, &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
}

/// The transport signature as shown, and whether it can be edited.
fn signature(output: &FullOutput) -> (f64, f64, bool) {
    let (_, numerator) = control(output, "Time signature numerator");
    let (_, denominator) = control(output, "Time signature denominator");
    assert_eq!(numerator.is_disabled(), denominator.is_disabled());
    (
        numerator.numeric_value().unwrap(),
        denominator.numeric_value().unwrap(),
        !numerator.is_disabled(),
    )
}

fn transport(ui: &Harness) -> &serde_json::Value {
    &ui.workspace().session.document().manifest()["transport"]
}

fn base(ui: &Harness) -> (u64, u64) {
    let field = |key: &str| transport(ui)[key].as_u64().unwrap();
    (field("timeSigNumerator"), field("timeSigDenominator"))
}

/// Bar, numerator and denominator of every stored marker.
fn markers(ui: &Harness) -> Vec<[u64; 3]> {
    transport(ui)["meterMarkers"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|row| ["bar", "numerator", "denominator"].map(|key| row[key].as_u64().unwrap()))
        .collect()
}

fn lane_at(output: &FullOutput, beat: f32) -> Pos2 {
    let ruler = bounds(control(output, "Seek using time ruler").1);
    let lane = bounds(control(output, "Time signature lane").1);
    pos2(ruler.left() + beat * 48., lane.center().y)
}

#[test]
fn f0061_first_marker_at_bar_one_owns_the_signature_until_undo_and_after_reopening() {
    let mut ui = unmarked(7, 8);
    let shown = ui.frame(vec![]);
    let lane = bounds(control(&shown, "Time signature lane").1);
    assert_eq!(signature(&shown), (7., 8., true));
    assert!(!paints_text(&shown, "7/8", lane));

    // Repeating the base signature still places a marker.
    let editor = click(&mut ui, lane_at(&shown, 0.4), PointerButton::Secondary);
    assert!(!control(&editor, "Bar").1.is_disabled());
    assert!(!paints_text(&editor, "Delete marker", SCREEN));
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    assert_eq!(markers(&ui), [[0, 7, 8]]);
    let marked = ui.frame(vec![]);
    assert!(paints_text(&marked, "7/8", lane));
    assert_eq!(signature(&marked), (7., 8., false));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let undone = ui.frame(vec![]);
    assert!(!paints_text(&undone, "7/8", lane));
    assert_eq!(signature(&undone), (7., 8., true));
    assert!(!ui.workspace().session.can_undo());

    let editor = click(&mut ui, lane_at(&undone, 0.4), PointerButton::Secondary);
    let editor = ui.frame(vec![set_number(&editor, "Numerator", 3.)]);
    let editor = click(&mut ui, at(&editor, "4"), PointerButton::Primary);
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    ui.app.dispatch(Action::Seek(3.5), &ui.ctx);
    let marked = ui.frame(vec![]);
    assert_eq!((markers(&ui), base(&ui)), (vec![[0, 3, 4]], (7, 8)));
    assert_eq!(signature(&marked), (3., 4., false));
    assert!(paints_text(&marked, "2.1.50 bars", SCREEN));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let undone = ui.frame(vec![]);
    assert_eq!(signature(&undone), (7., 8., true));
    ui.app.dispatch(Action::Redo, &ui.ctx);
    let redone = ui.frame(vec![]);
    assert_eq!(signature(&redone), (3., 4., false));

    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("first-marker.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &bundle).unwrap();
    open(&mut ui, ProjectDocument::open(&bundle).unwrap());
    ui.app.dispatch(Action::Seek(3.5), &ui.ctx);
    let reopened = ui.frame(vec![]);
    assert_eq!((markers(&ui), base(&ui)), (vec![[0, 3, 4]], (7, 8)));
    assert_eq!(signature(&reopened), (3., 4., false));
    assert!(paints_text(&reopened, "3/4", lane));
    assert!(paints_text(&reopened, "2.1.50 bars", SCREEN));
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0061_adding_and_deleting_markers_on_an_unmarked_song_keeps_its_base_signature() {
    let mut ui = unmarked(3, 4);
    let shown = ui.frame(vec![]);
    let lane = bounds(control(&shown, "Time signature lane").1);

    // Bar 3 starts at beat 6; the first marker also pins the base signature at bar 1.
    let editor = click(&mut ui, lane_at(&shown, 6.2), PointerButton::Secondary);
    let editor = ui.frame(vec![set_number(&editor, "Numerator", 5.)]);
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    assert_eq!(markers(&ui), [[0, 3, 4], [2, 5, 4]]);
    ui.app.dispatch(Action::Seek(6.), &ui.ctx);
    assert_eq!(signature(&ui.frame(vec![])), (5., 4., false));
    ui.app.dispatch(Action::Seek(5.99), &ui.ctx);
    let marked = ui.frame(vec![]);
    assert_eq!(signature(&marked), (3., 4., false));

    // The marker at bar 1 changes in place. It has no other bar and no Delete.
    let editor = click(&mut ui, lane_at(&marked, 0.4), PointerButton::Primary);
    assert!(control(&editor, "Bar").1.is_disabled());
    assert!(!paints_text(&editor, "Delete marker", SCREEN));
    let editor = ui.frame(vec![set_number(&editor, "Numerator", 2.)]);
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    assert_eq!(markers(&ui), [[0, 2, 4], [2, 5, 4]]);
    assert_eq!(base(&ui), (3, 4));

    // Bar 3 now starts at beat 4. Deleting it leaves the signature with the lane.
    let marked = ui.frame(vec![]);
    let editor = click(&mut ui, lane_at(&marked, 4.4), PointerButton::Primary);
    click(
        &mut ui,
        at(&editor, "Delete marker"),
        PointerButton::Primary,
    );
    let deleted = ui.frame(vec![]);
    assert_eq!(markers(&ui), [[0, 2, 4]]);
    assert_eq!(signature(&deleted), (2., 4., false));
    assert!(!paints_text(&deleted, "5/4", lane));

    for expected in [
        vec![[0, 2, 4], [2, 5, 4]],
        vec![[0, 3, 4], [2, 5, 4]],
        vec![],
    ] {
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!((markers(&ui), base(&ui)), (expected, (3, 4)));
    }
    let restored = ui.frame(vec![]);
    assert_eq!(signature(&restored), (3., 4., true));
    assert!(!paints_text(&restored, "3/4", lane));
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0061_dragging_onto_an_occupied_bar_stops_at_the_last_free_bar() {
    let mut ui = unmarked(4, 4);
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 2, "denominator": 4},
        {"bar": 5, "numerator": 3, "denominator": 4}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);
    let shown = ui.frame(vec![]);
    // Bars 3 to 6 start at beats 8, 10, 12 and 14.
    let press = lane_at(&shown, 8.3);
    let grab = |ui: &mut Harness| {
        ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);
    };
    grab(&mut ui);
    ui.frame(vec![Event::PointerMoved(lane_at(&shown, 14.3))]);
    ui.frame(vec![pointer(lane_at(&shown, 14.3), false)]);
    assert!(!ui.workspace().session.can_undo());

    grab(&mut ui);
    ui.frame(vec![Event::PointerMoved(lane_at(&shown, 12.3))]);
    ui.frame(vec![Event::PointerMoved(lane_at(&shown, 14.3))]);
    ui.frame(vec![pointer(lane_at(&shown, 14.3), false)]);
    assert_eq!(markers(&ui), [[0, 4, 4], [4, 2, 4], [5, 3, 4]]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(markers(&ui), [[0, 4, 4], [2, 2, 4], [5, 3, 4]]);

    grab(&mut ui);
    ui.frame(vec![Event::PointerMoved(lane_at(&shown, 12.3))]);
    ui.frame(vec![keyboard(egui::Key::Escape)]);
    ui.frame(vec![pointer(lane_at(&shown, 12.3), false)]);
    assert_eq!(markers(&ui), [[0, 4, 4], [2, 2, 4], [5, 3, 4]]);
    assert!(!ui.workspace().session.can_undo());
}

/// ArrangementView.Meter.cs 187-197 and 230-237: the button follows the pointer from bar to bar and
/// goes back when the drag is canceled.
#[test]
fn f0061_a_dragged_marker_stands_at_its_new_bar_before_the_release() {
    let mut ui = unmarked(4, 4);
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 2, "denominator": 4}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);
    let shown = ui.frame(vec![]);
    let left = |output: &FullOutput| bounds(control(output, "2/4").1).left();
    let beat = |beat| lane_at(&shown, beat).x;
    let home = left(&shown);
    let press = lane_at(&shown, 8.3);
    ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);
    for (at, bar) in [(12.3, 12.), (14.2, 14.), (10.4, 10.)] {
        ui.frame(vec![Event::PointerMoved(lane_at(&shown, at))]);
        let moved = ui.frame(vec![]);
        assert!(
            (left(&moved) - home - (beat(bar) - beat(8.))).abs() < 0.5,
            "{at}"
        );
    }
    ui.frame(vec![keyboard(egui::Key::Escape)]);
    let canceled = ui.frame(vec![]);
    assert_eq!(left(&canceled), home);
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0061_right_click_on_a_marker_button_uses_the_bar_under_the_pointer() {
    let mut ui = unmarked(4, 4);
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 1, "denominator": 8}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);
    let shown = ui.frame(vec![]);
    // Bars 3, 4 and 5 start at beats 8, 8.5 and 9, all under the button of bar 3.
    let button = bounds(control(&shown, "1/8").1);
    assert!(button.contains(lane_at(&shown, 8.6)));
    let editor = click(&mut ui, lane_at(&shown, 8.6), PointerButton::Secondary);
    assert_eq!(control(&editor, "Bar").1.numeric_value(), Some(4.));
    assert!(!paints_text(&editor, "Delete marker", SCREEN));

    // An occupied bar keeps the editor open, and the message goes with the next bar number.
    let message = "This bar already has a time signature.";
    let editor = ui.frame(vec![set_number(&editor, "Bar", 3.)]);
    let refused = click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    assert!(paints_text(&refused, message, SCREEN));
    assert!(!ui.workspace().session.can_undo());
    ui.frame(vec![set_number(&refused, "Bar", 5.)]);
    let editor = ui.frame(vec![]);
    assert!(!paints_text(&editor, message, SCREEN));
    let editor = ui.frame(vec![set_number(&editor, "Numerator", 3.)]);
    click(&mut ui, at(&editor, "Apply meter"), PointerButton::Primary);
    assert_eq!(markers(&ui), [[0, 4, 4], [2, 1, 8], [4, 3, 8]]);

    let shown = ui.frame(vec![]);
    let editor = click(&mut ui, lane_at(&shown, 8.1), PointerButton::Secondary);
    assert_eq!(control(&editor, "Bar").1.numeric_value(), Some(3.));
    assert!(paints_text(&editor, "Delete marker", SCREEN));
}

/// ProjectService.cs 855-860: a warning, the base signature and free signature fields.
#[test]
fn f0061_unreadable_markers_warn_and_leave_the_base_signature_editable() {
    let mut ui = unmarked(3, 4);
    let saved = json!([{"bar": 2, "numerator": 5, "denominator": 4}]);
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = saved.clone();
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);

    let shown = ui.frame(vec![]);
    assert_eq!(
        ui.workspace().song.warnings,
        ["The project's time-signature markers could not be loaded."]
    );
    assert_eq!(signature(&shown), (3., 4., true));
    assert_eq!(ui.workspace().song.meter.beat_at_bar(3), 9.);
    let lane = bounds(control(&shown, "Time signature lane").1);
    assert!(!paints_text(&shown, "3/4", lane));
    assert_eq!(transport(&ui)["meterMarkers"], saved);
}

/// Beats from the left edge of the time ruler to a bar number on it.
fn ruler_beat(output: &FullOutput, bar: &str) -> f32 {
    let ruler = bounds(control(output, "Seek using time ruler").1);
    let x = std::cell::Cell::new(f32::NAN);
    paints(output, |shape, clip| {
        let hit = matches!(shape, Shape::Text(text) if text.galley.text() == bar
            && ruler.intersect(clip).contains(text.pos));
        if hit && let Shape::Text(text) = shape {
            x.set((text.pos.x - 5. - ruler.left()) / 48.);
        }
        hit
    });
    x.get()
}

/// Nota counts an unmarked bar on screen as the numerator in quarter beats (Meter.cs
/// 1-20, TransportViewModel.cs 407-410), and its click every 4n/d (Transport.h 146-158).
/// Both are the same bar in x/4.
#[test]
fn f0061_unmarked_songs_count_screen_bars_by_the_numerator() {
    for (numerator, denominator) in [(3, 4), (4, 4), (5, 4), (6, 8), (7, 8)] {
        let name = format!("{numerator}/{denominator}");
        let bar = f64::from(numerator);
        let mut ui = unmarked(numerator, denominator);
        ui.app.dispatch(Action::Seek(bar + 1.5), &ui.ctx);
        let shown = ui.frame(vec![]);
        assert!(paints_text(&shown, "2.2.50 bars", SCREEN), "{name}");
        assert!(
            (ruler_beat(&shown, "2") - numerator as f32).abs() < 0.01,
            "{name}"
        );
        assert_eq!(signature(&shown), (bar, f64::from(denominator), true));
        let ruler = bounds(control(&shown, "Seek using time ruler").1);
        let x = |beat: f32| ruler.left() + beat * 48.;
        assert_grid_line(&shown, x(numerator as f32), "GridBar");
        assert_grid_line(&shown, x(numerator as f32 - 1.), "GridBeat");
        assert_grid_line(&shown, x(0.5), "GridSubBeat");

        let workspace = ui.workspace();
        assert_eq!(
            workspace
                .arrangement
                .keyboard_loop(&workspace.session, &workspace.song),
            Command::SetLoop {
                enabled: true,
                start_beat: 0.,
                end_beat: 4. * bar
            },
            "{name}"
        );
        let click_bar = 4. * bar / f64::from(denominator);
        assert_eq!(workspace.song.meter.beat_at_bar(1), click_bar, "{name}");

        // A drag in the section lane covers whole bars, and a double-click adds one bar.
        let sections = bounds(control(&shown, "Arrangement sections").1);
        let from = pos2(x(0.5), sections.center().y);
        let to = pos2(x(numerator as f32 + 0.3), from.y);
        ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(vec![Event::PointerMoved(to)]);
        ui.frame(vec![pointer(to, false)]);
        let section = &ui.workspace().session.document().manifest()["sections"][0];
        assert_eq!(
            (&section["start"], &section["length"]),
            (&json!(0.), &json!(bar)),
            "{name}"
        );
        let empty = pos2(x(numerator as f32 * 2. + 0.05), at(&shown, "Alternate").y);
        for _ in 0..2 {
            click(&mut ui, empty, PointerButton::Primary);
        }
        let clip = &ui.workspace().session.document().manifest()["tracks"][2]["midiClips"][1];
        assert_eq!(
            (&clip["startBeat"], &clip["lengthBeats"]),
            (&json!(2. * bar), &json!(bar)),
            "{name}"
        );
    }
}

/// With automated tempo and no markers, Nota's grid and ruler use 4n/d bars
/// (ArrangementView.cs 3859, ArrangementView.Controls.cs 187). The position does not.
#[test]
fn f0061_automated_tempo_rules_unmarked_bars_at_their_written_length() {
    let mut ui = unmarked(7, 8);
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120}, {"beat": 32, "value": 120}
    ]}]);
    let doc = doc.with_manifest(manifest).unwrap();
    open(&mut ui, doc);
    ui.app.dispatch(Action::Seek(8.5), &ui.ctx);
    let shown = ui.frame(vec![]);
    assert!((ruler_beat(&shown, "2") - 3.5).abs() < 0.01);
    assert!(paints_text(&shown, "2.2.50 bars", SCREEN));
    let ruler = bounds(control(&shown, "Seek using time ruler").1);
    assert_grid_line(&shown, ruler.left() + 3.5 * 48., "GridBar");
    assert_grid_line(&shown, ruler.left() + 3. * 48., "GridBeat");
    assert_grid_line(&shown, ruler.left() + 2.5 * 48., "GridSubBeat");
}

/// Only the numerator reaches Nota's arrangement and clip editors (Meter.cs 21-29,
/// MainWindow.Detail.cs 714 and 1136-1144), so everything below the transport bar of a
/// 7/8 song is drawn as in 7/4.
#[test]
fn f0061_arrangement_and_clip_editors_draw_unmarked_x8_songs_like_x4() {
    let draw = |denominator, clip: &str, pattern: bool| {
        let mut ui = unmarked(7, denominator);
        let doc = ui.workspace().session.document();
        let mut manifest = doc.manifest().clone();
        let phrase = &mut manifest["tracks"][0]["midiClips"][0];
        (phrase["startBeat"], phrase["lengthBeats"]) = (json!(8), json!(17));
        manifest["tracks"][2] = json!({"type": 0, "name": "Tape", "audioClips": [
            {"name": "Take", "startBeat": 8, "lengthBeats": 17, "lengthFrames": 408_000}
        ]});
        let doc = doc.with_manifest(manifest).unwrap();
        open(&mut ui, doc);
        let shown = ui.frame(vec![]);
        click(&mut ui, at(&shown, clip), PointerButton::Primary);
        ui.app.editor_visible = true;
        let shown = ui.frame(vec![]);
        assert!(ui.workspace().arrangement.selection.unwrap().clip.is_some());
        if pattern {
            click(&mut ui, at(&shown, "Pattern"), PointerButton::Primary);
        }
        ui.frame(vec![Event::PointerGone]);
        ui.frame(vec![])
            .shapes
            .into_iter()
            .filter(|shape| shape.shape.visual_bounding_rect().top() > 200.)
            .map(|shape| match shape.shape {
                // A galley also holds its place in the font atlas, which depends on the
                // digits drawn earlier.
                Shape::Text(text) => format!(
                    "{:?} {:?} {:?}",
                    text.pos,
                    text.galley.text(),
                    text.galley.job.sections[0].format.color
                ),
                shape => format!("{shape:?}"),
            })
            .collect::<Vec<_>>()
    };
    for (clip, pattern) in [("Phrase", false), ("Phrase", true), ("Take", false)] {
        let quarter = draw(4, clip, pattern);
        let eighth = draw(8, clip, pattern);
        assert!(quarter.len() > 100, "{clip}: {} shapes", quarter.len());
        let changed = quarter.iter().zip(&eighth).filter(|(a, b)| a != b).count();
        assert_eq!(
            (eighth.len(), changed),
            (quarter.len(), 0),
            "{clip}, pattern {pattern}"
        );
    }
}
