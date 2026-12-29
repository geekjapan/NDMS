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
