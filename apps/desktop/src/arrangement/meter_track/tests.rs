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
