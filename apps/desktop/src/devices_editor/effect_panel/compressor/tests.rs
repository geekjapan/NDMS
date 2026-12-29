// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tests::{button, frame, reopen, session};
use crate::devices_editor::tests::{test_context, text_position};
use eframe::egui::Event;
use ndms_session::{Command, ProjectSession};

#[test]
fn compressor_selects_native_character_detection_and_key_controls() {
    let ctx = test_context();
    let mut song = session(1);
    let before = song.document().manifest().clone();
    let press = |song: &mut ProjectSession, label: &str, expected: Option<(usize, f64)>| {
        let at = text_position(&frame(&ctx, song, vec![]).0.shapes, label);
        let edits = frame(
            &ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        )
        .1;
        if let Some((index, value)) = expected {
            assert!(
                matches!(&edits[..],[Command::SetDeviceParameter{index:i,value:v,..}] if *i==index && *v==value),
                "{label}: {edits:?}"
            );
            song.apply_manual(song.stamp(), &edits).unwrap();
        } else {
            assert!(edits.is_empty());
        }
    };
    for (name, index, value) in [
        ("FET", 12, 4.),
        ("Auto", 8, 2.),
        ("Auto gain", 10, 1.),
        ("Stereo link", 20, 0.),
    ] {
        press(&mut song, name, Some((index, value)));
    }
    press(&mut song, "Motion", None);
    press(&mut song, "Auto-release", Some((9, 1.)));
    press(&mut song, "Sidechain", None);
    press(&mut song, "Listen", Some((15, 1.)));
    press(&mut song, "External key", Some((19, 0.)));
    let saved = reopen(&song);
    let raw = &saved.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(raw[12], 4.);
    assert_eq!(raw[8], 2.);
    assert_eq!(raw[15], 1.);
    for _ in 0..7 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["params"][12],
        4.
    );
}

#[test]
fn compressor_native_knob_positions_type_drag_and_save_in_engine_units() {
    use super::super::tests::{click, drag, key};
    use eframe::egui::{self, Modifiers, PointerButton};
    let ctx = test_context();
    let mut song = session(1);
    let first = frame(&ctx, &song, vec![]).0;
    let knob = text_position(&first.shapes, "Ratio").lerp(text_position(&first.shapes, "3:1"), 0.5);
    let edits = drag(&ctx, &song, knob, knob - egui::vec2(0., 35.));
    assert!(
        matches!(&edits[..],[Command::SetDeviceParameter{index:1,value,..}] if (*value-3.*20f64.powf(0.25)).abs()<1e-5),
        "{edits:?}"
    );
    frame(
        &ctx,
        &song,
        click(knob, PointerButton::Primary, Modifiers::ALT),
    );
    frame(&ctx, &song, vec![]);
    frame(&ctx, &song, vec![Event::Text("6:1".into())]);
    let edits = frame(&ctx, &song, key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..],[Command::SetDeviceParameter{index:1,value,..}] if (*value-6.).abs()<1e-5),
        "{edits:?}"
    );
    song.apply_manual(song.stamp(), &edits).unwrap();
    text_position(&frame(&ctx, &reopen(&song), vec![]).0.shapes, "6:1");
    use crate::devices_editor::parameters::units::Quantity::Compressor;
    for (index, position, expected, display) in [
        (11, 0., 48., "off"),
        (11, 1., 1., "1 dB"),
        (17, 0.5, 125., "125 ms"),
        (13, 0.5, 200., "200 Hz"),
        (14, 1., 20000., "off"),
        (16, 0.25, -12., "-12.0 dB"),
    ] {
        let unit = Compressor(index);
        assert!((unit.parameter(position) - expected).abs() < 1e-5);
        assert_eq!(unit.format(position), display);
        assert!((unit.parse(display).unwrap() - position).abs() < 1e-5);
    }
}

#[test]
fn compressor_uses_last_hit_in_window_shows_crest_and_clears_history_without_an_edit() {
    use super::super::tests::{click, scope_frame};
    use eframe::egui::{self, Modifiers, PointerButton};
    let ctx = test_context();
    let song = session(1);
    let mut data = vec![0.; super::KEY + super::HISTORY];
    data[..10].copy_from_slice(&[1., 0.5, 0.5, 0.25, 4., 0.5, 10., 120., 48_000., 120.]);
    data[super::KEY - 601] = 4.;
    data[super::KEY - 200] = 1.5;
    data[super::KEY - 11..super::KEY]
        .copy_from_slice(&[0., 0.6, 1.2, 4., 9., 10., 10., 8., 5., 3., 0.]);
    let run = |data: &[f32], time, events| {
        let (out, commands, request) =
            scope_frame(&ctx, &song, data, 700., time, events, super::show);
        assert!(commands.is_empty() && request.is_none());
        out.shapes
    };
    let press = |pos| click(pos, PointerButton::Primary, Modifiers::NONE);
    let first = run(&data, 0., vec![]);
    text_position(&first, "GR avg −4.0 · peak −4.0 dB · crest 6.0 → 6.0");
    text_position(&first, "In -6.0 dB · Out -12.0 dB");
    data[4] = 2.;
    let next = run(&data, 1. / 60., vec![]);
    text_position(&next, "GR avg −3.0 · peak −4.0 dB · crest 6.0 → 6.0");
    let history = text_position(&next, "Gain reduction") - egui::vec2(0., 48.);
    let cleared = run(&data, 2. / 60., press(history));
    text_position(&cleared, "GR avg 0.0 · peak 0.0 dB · crest 6.0 → 6.0");
    let motion = run(&data, 0.1, press(text_position(&first, "Motion")));
    text_position(&motion, "Rise 3.0 ms · Recovery 3.0 ms · 2 hits");
    text_position(&motion, "600 ms · Attack 10.0 ms · Release 120 ms");
    data[super::KEY - 600..super::KEY].fill(3.);
    text_position(&run(&data, 0.2, vec![]), "Reduction held near −3.0 dB");
    data[super::KEY - 2..super::KEY].copy_from_slice(&[0., 2.]);
    text_position(
        &run(&data, 0.3, vec![]),
        "Rise 0.5 ms · Recovery – · 2 hits",
    );
    let side = run(&data, 0.4, press(text_position(&first, "Sidechain")));
    text_position(&side, "Key -6.0 dB · 2.0 triggers / bar");
}

#[test]
fn compressor_accessible_controls_read_and_write_db_even_on_the_reversed_range_dial() {
    use eframe::egui::accesskit::{Action, ActionData, ActionRequest};
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut song = session(1);
    let before = song.document().manifest().clone();
    for (label, index, lo, hi, original, wanted) in [
        ("Thresh", 0, -60., 0., -18., -31.5),
        ("Knee", 5, 0., 24., 6., 12.),
        ("Range", 11, 0., 48., 48., 9.),
    ] {
        let tree = frame(&ctx, &song, vec![])
            .0
            .platform_output
            .accesskit_update
            .unwrap();
        let (id, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label) && n.numeric_value().is_some())
            .unwrap_or_else(|| panic!("missing {label}"));
        assert_eq!(node.numeric_value(), Some(original));
        assert_eq!(
            (node.min_numeric_value(), node.max_numeric_value()),
            (Some(lo), Some(hi))
        );
        let change = |song: &ProjectSession, action, data| {
            frame(
                &ctx,
                song,
                vec![Event::AccessKitActionRequest(ActionRequest {
                    action,
                    target: *id,
                    data,
                })],
            )
            .1
        };
        let edits = change(
            &song,
            Action::SetValue,
            Some(ActionData::NumericValue(wanted)),
        );
        assert!(
            matches!(&edits[..],[Command::SetDeviceParameter{index:i,value,..}]if *i==index && *value==wanted),
            "{edits:?}"
        );
        song.apply_manual(song.stamp(), &edits).unwrap();
        let edits = change(&song, Action::Increment, None);
        assert!(
            matches!(&edits[..],[Command::SetDeviceParameter{index:i,value,..}]if *i==index && *value>wanted),
            "{edits:?}"
        );
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &before);
    }
}
