// SPDX-License-Identifier: AGPL-3.0-only
// Expected behaviour: Nota ArrangementView.cs:2430-2720, Controls/MiniFader.cs and
// Controls/PanBar.cs at the pinned release.

use super::*;
use ndms_remote::Fader;

const VOLUME: &str = "Arrangement volume Lead";
const PAN: &str = "Arrangement pan Lead";

fn project(height: f32) -> Harness {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "name":"Lead", "volume":1., "pan":0., "midiClips":[
            {"name":"One", "startBeat":0, "lengthBeats":2, "notes":[]},
            {"name":"Two", "startBeat":4, "lengthBeats":2, "notes":[]}]},
        {"type":0, "name":"Kick"},
        {"type":2, "name":"Room", "returnIndex":0},
        {"type":2, "name":"Hall", "returnIndex":1}
    ]));
    set_heights(&mut ui, height);
    ui.app.show_mixer = false;
    ui
}

fn set_heights(ui: &mut Harness, height: f32) {
    let workspace = ui.app.workspace.as_mut().unwrap();
    let tracks: Vec<_> = workspace.song.tracks.iter().map(|track| track.id).collect();
    workspace.arrangement.sizing.set_heights(&tracks, height);
}

fn find(frame: &FullOutput, label: &str) -> Option<Rect> {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && node.bounds().is_some())
        .map(|(_, node)| bounds(node))
}

fn previews(ui: &Harness) -> Vec<(Fader, f64)> {
    crate::mixer::map_mix_previews(&ui.ctx, ui.workspace().session.stamp()).collect()
}

fn track(ui: &Harness, index: usize) -> &Value {
    &ui.manifest()["tracks"][index]
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn click(ui: &mut Harness, at: Pos2) {
    ui.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    ui.frame(vec![pointer(at, false)]);
}

#[test]
fn f0170_header_volume_and_pan_sound_while_dragged_and_write_once() {
    let mut ui = project(54.);
    let before = ui.manifest().clone();
    let stamp = ui.workspace().session.stamp();
    let bar = find(&ui.frame(vec![]), VOLUME).expect("volume in the header");
    assert_eq!(bar.height(), 16.);
    let from = bar.center();
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    // The fill follows the pointer: the bar's width spans 0 to 1.5.
    let moved = from - vec2(bar.width() / 3., 0.);
    ui.frame(vec![Event::PointerMoved(moved)]);
    let [(fader, value)] = previews(&ui)[..] else {
        panic!("one fader held in the mix");
    };
    assert_eq!(fader, Fader::Volume(ui.workspace().song.tracks[0].id));
    assert!((value - 0.5).abs() < 1e-3, "{value}");
    assert_eq!(ui.workspace().session.stamp(), stamp, "nothing written yet");
    ui.frame(vec![pointer(moved, false)]);
    assert!((track(&ui, 0)["volume"].as_f64().unwrap() - 0.5).abs() < 1e-3);
    assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);
    ui.history_and_save(&before);

    // Pan is a knob: 70 points up is a full side.
    let before = ui.manifest().clone();
    let knob = find(&ui.frame(vec![]), PAN).unwrap();
    let from = pos2(knob.left() + 7., knob.center().y);
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    let up = from - vec2(0., 35.);
    ui.frame(vec![Event::PointerMoved(up)]);
    assert!((previews(&ui).last().unwrap().1 - 0.5).abs() < 1e-3);
    ui.frame(vec![Event::PointerMoved(from - vec2(0., 2.))]);
    assert_eq!(previews(&ui).last().unwrap().1, 0., "rests at the centre");
    ui.frame(vec![Event::PointerMoved(up)]);
    ui.frame(vec![pointer(up, false)]);
    assert!((track(&ui, 0)["pan"].as_f64().unwrap() - 0.5).abs() < 1e-3);
    ui.history_and_save(&before);
}

#[test]
fn f0170_escape_during_a_header_drag_keeps_the_level() {
    let mut ui = project(54.);
    let stamp = ui.workspace().session.stamp();
    let bar = find(&ui.frame(vec![]), VOLUME).unwrap();
    let from = bar.center();
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    let to = from - vec2(20., 0.);
    ui.frame(vec![Event::PointerMoved(to)]);
    assert_eq!(previews(&ui).len(), 1);
    ui.frame(vec![key(Key::Escape, Modifiers::NONE)]);
    ui.frame(vec![Event::PointerMoved(to - vec2(5., 0.))]);
    assert!(previews(&ui).is_empty());
    ui.frame(vec![pointer(to, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);
}

#[test]
fn f0170_header_values_reset_and_take_typed_text_and_tab_goes_from_volume_to_pan() {
    let mut ui = project(54.);
    let bar = find(&ui.frame(vec![]), VOLUME).unwrap();
    let alt = |ui: &mut Harness, at: Pos2| {
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::ALT,
        };
        ui.frame_with_modifiers(vec![Event::PointerMoved(at), press(true)], Modifiers::ALT);
        ui.frame_with_modifiers(vec![press(false)], Modifiers::ALT);
        ui.frame(vec![]);
    };
    alt(&mut ui, bar.right_center() - vec2(3., 0.));
    ui.frame(vec![Event::Text("-6".into())]);
    ui.frame(vec![key(Key::Tab, Modifiers::NONE)]);
    let volume = track(&ui, 0)["volume"].as_f64().unwrap();
    assert!((volume - 10f64.powf(-6. / 20.)).abs() < 1e-6, "{volume}");
    ui.frame(vec![]);
    // The knob reads 50 at a full side.
    ui.frame(vec![Event::Text("30L".into())]);
    ui.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    ui.frame(vec![]);
    let pan = track(&ui, 0)["pan"].as_f64().unwrap();
    assert!((pan + 0.6).abs() < 1e-6, "{pan}");

    // A double-click on the written value types, elsewhere on the bar it resets.
    for _ in 0..40 {
        ui.frame(vec![]);
    }
    let at = bar.right_center() - vec2(3., 0.);
    click(&mut ui, at);
    click(&mut ui, at);
    assert_eq!(track(&ui, 0)["volume"], 1.);
}

#[test]
fn f0170_header_layout_follows_the_row_height() {
    let mut ui = project(30.);
    let low = ui.frame(vec![]);
    assert!(find(&low, VOLUME).is_none(), "one line holds the name only");
    let returned = find(&low, "Arrangement volume Room").expect("a low Return keeps its fader");
    assert!((28.0..=96.).contains(&returned.width()));

    let send = "Arrangement send A from Lead to Room";
    for height in [54., 72., 100., 128., 180.] {
        set_heights(&mut ui, height);
        let frame = ui.frame(vec![]);
        let lane = bounds(control(&frame, "Lead arrangement lane").1);
        let header = Rect::from_x_y_ranges(0.0..=lane.left(), lane.y_range());
        let mut shown = vec![
            find(&frame, VOLUME).unwrap(),
            find(&frame, PAN).unwrap(),
            find(&frame, "MIDI from for Lead").unwrap(),
            find(&frame, "Arrangement arm Lead").unwrap(),
            find(&frame, "Reset Arrangement Lead meter peak hold").unwrap(),
        ];
        // The sends need the large preset itself (ArrangementView.Sends.cs:34).
        assert_eq!(find(&frame, send).is_some(), height >= 128., "{height}");
        shown.extend(find(&frame, send));
        shown.extend(find(&frame, "Arrangement send B from Lead to Hall"));
        for (i, a) in shown.iter().enumerate() {
            assert!(
                header.contains_rect(*a),
                "{height}: {a:?} leaves {header:?}"
            );
            for b in &shown[i + 1..] {
                let shared = a.intersect(*b);
                assert!(
                    shared.width() <= 0. || shared.height() <= 0.,
                    "{height}: {a:?} covers {b:?}"
                );
            }
        }
        assert!(find(&frame, "Arrangement send A from Room to Room").is_none());
    }
}

#[test]
fn f0170_header_sends_write_while_dragged_without_an_undo_step() {
    let mut ui = project(128.);
    let bar = find(&ui.frame(vec![]), "Arrangement send B from Lead to Hall").unwrap();
    let from = bar.center();
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    let step = vec2(bar.width() / 4., 0.);
    ui.frame(vec![Event::PointerMoved(from + step)]);
    let level = |ui: &Harness| track(ui, 0)["sends"][1].as_f64().unwrap_or(0.);
    assert!((level(&ui) - 0.25).abs() < 1e-3, "{}", level(&ui));
    ui.frame(vec![Event::PointerMoved(from + step * 2.)]);
    assert!((level(&ui) - 0.5).abs() < 1e-3, "{}", level(&ui));
    ui.frame(vec![pointer(from + step * 2., false)]);
    assert!((level(&ui) - 0.5).abs() < 1e-3);
    // A send is a live level, not an undo step (SendControl.cs:6).
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0170_double_clicking_the_header_name_renames_and_shift_enter_includes_the_clips() {
    let mut ui = project(54.);
    let before = ui.manifest().clone();
    let open = |ui: &mut Harness| {
        // Let the clicks before this one pass out of the double-click time.
        for _ in 0..40 {
            ui.frame(vec![]);
        }
        let header = find(&ui.frame(vec![]), "Lead").unwrap();
        let at = pos2(header.left() + 44., header.top() + 15.);
        click(ui, at);
        click(ui, at);
        ui.frame(vec![]);
    };
    open(&mut ui);
    ui.frame(vec![Event::Text(" 2".into())]);
    ui.frame(vec![key(Key::Escape, Modifiers::NONE)]);
    ui.frame(vec![]);
    assert_eq!(ui.manifest(), &before, "Escape keeps the name");

    open(&mut ui);
    // The caret starts at the end of the name.
    ui.frame(vec![Event::Text(" 2".into())]);
    ui.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    ui.frame(vec![]);
    assert_eq!(track(&ui, 0)["name"], "Lead 2");
    assert_eq!(track(&ui, 0)["midiClips"][0]["name"], "One");
    ui.history_and_save(&before);
    ui.app.dispatch(Action::Undo, &ui.ctx);

    open(&mut ui);
    ui.frame_with_modifiers(vec![key(Key::Enter, Modifiers::SHIFT)], Modifiers::SHIFT);
    ui.frame(vec![]);
    assert_eq!(track(&ui, 0)["name"], "Lead");
    for clip in [0, 1] {
        assert_eq!(track(&ui, 0)["midiClips"][clip]["name"], "Lead");
    }
    ui.history_and_save(&before);
}

#[test]
fn f0170_an_audio_header_picks_its_record_input_beside_the_levels() {
    // BuildInputCombo (ArrangementView.cs:3038): the device, Master, then the other tracks.
    let input = "Record input for Kick";
    let mut ui = project(54.);
    let before = ui.manifest().clone();
    for height in [54., 128.] {
        set_heights(&mut ui, height);
        let frame = ui.frame(vec![]);
        let picker = find(&frame, input).expect("the input in the header");
        for other in ["Arrangement volume Kick", "Arrangement pan Kick"] {
            let other = find(&frame, other).unwrap();
            let shared = picker.intersect(other);
            assert!(shared.width() <= 0. || shared.height() <= 0., "{height}");
        }
        assert!(find(&frame, "Record input for Lead").is_none());
    }
    let picker = find(&ui.frame(vec![]), input).unwrap();
    click(&mut ui, picker.center());
    ui.frame(vec![]);
    let choice = find(&ui.frame(vec![]), "Master output").expect("the open list");
    click(&mut ui, choice.center());
    assert_eq!(track(&ui, 1)["recordInput"], -1);
    ui.history_and_save(&before);
}

#[test]
fn f0170_the_header_lists_every_input_of_the_device_then_the_pairs() {
    // InputPickList.cs:32-51 and 83-86, ArrangementView.cs:3043-3060.
    let input = "Record input for Kick";
    let mut ui = project(54.);
    let open = |ui: &mut Harness| {
        let picker = find(&ui.frame(vec![]), input).unwrap();
        click(ui, picker.center());
        ui.frame(vec![]);
        ui.frame(vec![])
    };
    let value = |ui: &mut Harness| {
        control(&ui.frame(vec![]), input)
            .1
            .value()
            .map(str::to_owned)
    };
    let listed = |frame: &FullOutput, labels: &[&str]| {
        let rows: Vec<_> = labels
            .iter()
            .map(|label| find(frame, label).unwrap_or_else(|| panic!("no {label}")))
            .collect();
        assert!(
            rows.windows(2)
                .all(|rows| rows[0].bottom() <= rows[1].top()),
            "{rows:?}"
        );
    };

    // Without a device: 1, 2 and 1/2.
    assert_eq!(value(&mut ui).as_deref(), Some("In 1/2"));
    let frame = open(&mut ui);
    listed(&frame, &["In 1", "In 2", "In 1/2", "Master output"]);
    assert!(find(&frame, "In 3").is_none());
    click(&mut ui, pos2(900., 700.));

    ui.app
        .recording
        .set_test_audio_inputs(Some("synthetic:A"), &[("synthetic:A", 4)]);
    let mut setup = crate::settings::input_setup::InputSetup::default();
    setup.disabled.insert(1);
    setup.set_name(2, 1, "Voice");
    ui.app
        .settings
        .current
        .audio_input_setups
        .insert("synthetic:A".into(), setup);
    ui.frame(vec![]);
    let before = ui.manifest().clone();
    let frame = open(&mut ui);
    // Input 2 is off. The pair with it stays, because it is the track's own.
    listed(&frame, &["In 1", "Voice", "In 4", "In 1/2", "In 3/4"]);
    assert!(find(&frame, "In 2").is_none() && find(&frame, "In 3").is_none());
    let voice = find(&frame, "Voice").unwrap();
    click(&mut ui, voice.center());
    assert_eq!(track(&ui, 1)["recordInput"].as_i64().unwrap_or(0), 0);
    assert_eq!(track(&ui, 1)["inputFirst"], 3);
    assert_eq!(track(&ui, 1)["inputWidth"], 1);
    assert_eq!(value(&mut ui).as_deref(), Some("Voice"));
    let frame = open(&mut ui);
    assert!(find(&frame, "In 1/2").is_none());
    click(&mut ui, pos2(900., 700.));
    ui.history_and_save(&before);
}

#[test]
fn f0170_a_shown_lane_leaves_the_levels_in_the_header_and_names_its_target_on_the_lane() {
    // ArrangementView.cs:2430-2560 (the card is the same with the lane shown) and
    // ArrangementView.AutoEditor.cs:87-96, 125.
    let mut ui = project(54.);
    let levels = |ui: &mut Harness| {
        let frame = ui.frame(vec![]);
        [VOLUME, PAN, "MIDI from for Lead"].map(|name| find(&frame, name).expect(name))
    };
    let closed = levels(&mut ui);
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    for height in [54., 72., 128.] {
        set_heights(&mut ui, height);
        let frame = ui.frame(vec![]);
        let lane = find(&frame, "Lead automation · Volume").unwrap();
        let target = find(&frame, "Lead automation destination").unwrap();
        assert_eq!(target.min, lane.min + vec2(4., 3.));
        assert_eq!(target.height(), 16.);
        assert!((34.0..=180.0).contains(&target.width()));
        levels(&mut ui);
    }
    set_heights(&mut ui, 54.);
    let open = levels(&mut ui);
    for (closed, open) in closed.iter().zip(open) {
        assert_eq!(closed.y_range(), open.y_range());
        assert_eq!(closed.right(), open.right());
    }
    let before = ui.manifest().clone();
    let target = find(&ui.frame(vec![]), "Lead automation destination").unwrap();
    click(&mut ui, target.center());
    ui.frame(vec![]);
    let choice = find(&ui.frame(vec![]), "Pan").expect("the open list");
    click(&mut ui, choice.center());
    assert!(find(&ui.frame(vec![]), "Lead automation · Pan").is_some());
    assert_eq!(
        ui.manifest(),
        &before,
        "no point is written under the label"
    );
}

#[test]
fn f0170_header_levels_follow_automation_until_a_hand_takes_over() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "name":"Lead", "volume":1., "pan":0.,
         "automation":[{"target":0, "points":[
            {"beat":0, "value":0.25}, {"beat":4, "value":1.25}]}]}
    ]));
    set_heights(&mut ui, 100.);
    ui.app.show_mixer = false;
    let shown = |frame: &FullOutput| control(frame, VOLUME).1.numeric_value().unwrap();
    assert!((shown(&ui.frame(vec![])) - 0.25).abs() < 1e-3);
    ui.app.playback.beat = 2.;
    let frame = ui.frame(vec![]);
    assert!((shown(&frame) - 0.75).abs() < 1e-3);

    let bar = find(&frame, VOLUME).unwrap();
    let from = bar.left_center() + vec2(4., 0.);
    let to = from + vec2(bar.width() / 3., 0.);
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    ui.frame(vec![Event::PointerMoved(to)]);
    ui.frame(vec![pointer(to, false)]);
    let volume = track(&ui, 0)["volume"].as_f64().unwrap();
    assert!((volume - 1.25).abs() < 1e-3, "{volume}");
    assert!(ui.workspace().session.has_automation_overrides());
    ui.app.playback.beat = 0.;
    assert!((shown(&ui.frame(vec![])) - 1.25).abs() < 1e-3);
}

#[test]
fn f0170_keys_and_assistive_tools_change_the_header_levels() {
    use egui::accesskit::{Action, ActionData, ActionRequest};
    let mut ui = project(54.);
    let request = |ui: &mut Harness, label: &str, action, data| {
        let target = control(&ui.frame(vec![]), label).0;
        ui.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data,
        })]);
    };
    let level = |ui: &Harness, key: &str| track(ui, 0)[key].as_f64().unwrap();
    let value = Some(ActionData::NumericValue(0.25));
    request(&mut ui, VOLUME, Action::SetValue, value);
    assert!((level(&ui, "volume") - 0.25).abs() < 1e-3);
    request(&mut ui, VOLUME, Action::Increment, None);
    assert!((level(&ui, "volume") - 0.26).abs() < 1e-3);
    request(&mut ui, PAN, Action::Focus, None);
    ui.frame(vec![]);
    ui.frame(vec![key(Key::ArrowLeft, Modifiers::NONE)]);
    assert!((level(&ui, "pan") + 0.01).abs() < 1e-3);
}

#[test]
fn f0170_a_group_is_a_slim_bar_until_it_is_the_selected_track() {
    // IsSlimRow and GroupRowHeight (ArrangementView.cs:99, 126), GroupTrayLayout.Step.
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "name":"Lead"},
        {"type":3, "name":"Outer"},
        {"type":3, "name":"Inner", "groupId":1},
        {"type":1, "name":"Deep", "groupId":2},
        {"type":1, "name":"Near", "groupId":1}
    ]));
    set_heights(&mut ui, 54.);
    ui.app.show_mixer = false;
    let row = |frame: &FullOutput, name: &str| {
        bounds(control(frame, &format!("{name} arrangement lane")).1)
    };
    let frame = ui.frame(vec![]);
    for (name, height) in [("Lead", 54.), ("Outer", 26.), ("Inner", 26.), ("Deep", 54.)] {
        assert_eq!(row(&frame, name).height(), height, "{name}");
    }
    let left = |name: &str| find(&frame, name).unwrap().left();
    assert_eq!(left("Outer"), left("Lead"));
    assert_eq!(left("Inner"), left("Lead") + 6.);
    assert_eq!(left("Deep"), left("Lead") + 12.);
    assert_eq!(left("Near"), left("Lead") + 6.);
    for name in ["Outer", "Inner"] {
        assert!(find(&frame, &format!("Arrangement volume {name}")).is_none());
        assert!(find(&frame, &format!("Arrangement row height for {name}")).is_none());
        let lane = row(&frame, name);
        let nodes = &frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let solo = nodes.iter().any(|(_, node)| {
            node.label() == Some("S")
                && node.bounds().is_some()
                && lane.top() <= bounds(node).top()
                && bounds(node).bottom() <= lane.bottom()
        });
        assert!(solo, "{name} keeps its keys");
    }

    // The first click opens the row. The second still renames.
    let header = find(&frame, "Outer").unwrap();
    let at = pos2(header.left() + 44., header.top() + 11.);
    click(&mut ui, at);
    let open = ui.frame(vec![]);
    assert_eq!(row(&open, "Outer").height(), 54.);
    assert_eq!(row(&open, "Inner").height(), 26.);
    assert!(find(&open, "Arrangement volume Outer").is_some());
    click(&mut ui, at);
    ui.frame(vec![]);
    ui.frame(vec![Event::Text(" 2".into())]);
    ui.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(track(&ui, 1)["name"], "Outer 2");
}
