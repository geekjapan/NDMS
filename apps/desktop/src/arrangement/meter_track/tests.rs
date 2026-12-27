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
