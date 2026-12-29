// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Event;
use ndms_session::Command;

use super::super::{
    tests::{button, drag, frame, plot, session},
    valve::tests::{live_scope, narrow, select},
};
use super::*;
use crate::devices_editor::tests as editor;

#[test]
fn vintage_graphs_edit_drive_wow_and_flutter_and_reject_stale_release() {
    let ctx = editor::test_context();
    let mut song = session(8);
    let original = song.document().manifest().clone();
    let first = frame(&ctx, &song, vec![]).0;
    editor::text_position(&first.shapes, "Transfer curve");
    let rect = plot(&first);
    let drive = drag(
        &ctx,
        &song,
        rect.center(),
        rect.center() - egui::vec2(0.0, rect.height() / 4.0),
    );
    assert!(
        matches!(&drive[..], [Command::SetDeviceParameter { index: 1, value, .. }] if (*value - 0.5).abs() < 0.0001),
        "{drive:?}"
    );
    song.apply(song.stamp(), &drive).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &first, "Wear");
    let wear = frame(&ctx, &song, vec![]).0;
    editor::text_position(&wear.shapes, "No live pitch history");
    let rect = plot(&wear);
    let start = rect.center();
    let end = start + egui::vec2(rect.width() / 4.0, -rect.height() / 4.0);
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 3, value: wow, .. },
        Command::SetDeviceParameter { index: 16, value: rate, .. },
        Command::SetDeviceParameter { index: 4, value: flutter, .. },
    ] if (*wow - 0.45).abs() < 0.0001 && (*rate - 0.6121).abs() < 0.0001 && (*flutter - 0.40).abs() < 0.0001),
        "{edits:?}"
    );
    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    song.apply(song.stamp(), &edits).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &wear, "Flutter");
    let rect = plot(&frame(&ctx, &song, vec![]).0);
    let start = rect.center();
    let end = start + egui::vec2(rect.width() / 4.0, -rect.height() / 4.0);
    let flutter = drag(&ctx, &song, start, end);
    assert!(
        matches!(&flutter[..], [
        Command::SetDeviceParameter { index: 4, value: flutter, .. },
        Command::SetDeviceParameter { index: 17, value: rate, .. },
    ] if (*flutter - 0.4).abs() < 0.0001 && (*rate - 0.6941).abs() < 0.0001),
        "{flutter:?}"
    );

    select(&ctx, &song, &first, "Output");
    let output = frame(&ctx, &song, vec![]).0;
    editor::text_position(&output.shapes, "Preview · probe -6.0 dBFS");
    let rect = plot(&output);
    let drive = drag(
        &ctx,
        &song,
        rect.center(),
        rect.center() - egui::vec2(0.0, rect.height() / 4.0),
    );
    assert!(
        matches!(&drive[..], [Command::SetDeviceParameter { index: 1, value, .. }] if (*value - 0.5).abs() < 0.0001),
        "{drive:?}"
    );
}

#[test]
fn vintage_uses_real_curve_hiss_and_wear_history_and_handles_partial_scopes() {
    assert_eq!(heard(0.5, 1.0, 0.0, 2.0), 0.5);
    assert_eq!(heard(0.5, 1.0, 0.25, 2.0), 0.875);
    assert_eq!(heard(0.5, 1.0, 1.0, 2.0), 2.0);
    let scope = live_scope(8, &[]);
    let (wow, flutter, duration) = history(&scope).expect("aligned pitch history");
    assert!((duration - 4.096).abs() < 0.001);
    assert!(wow.iter().any(|&v| v.abs() > 2.0));
    assert!(flutter.iter().any(|&v| v.abs() > 2.0));
    let transfer = narrow(8, &scope, 0, show);
    editor::text_position(&transfer.shapes, "Transfer curve");
    let wear = narrow(8, &scope, 1, show);
    editor::text_position(&wear.shapes, "Wow · Wow + Flutter");
    let output = narrow(8, &scope, 2, show);
    editor::text_position(&output.shapes, "THD 28.9%");
    editor::text_position(&output.shapes, "Hiss floor -46 dBFS · -45 dBc");

    for (tab, len, label) in [
        (0, CURVE_END - 1, "Transfer curve unavailable"),
        (1, CURVE_END + HISTORY, "No live pitch history"),
        (2, HEADER / 2, "Harmonics unavailable"),
    ] {
        editor::text_position(&narrow(8, &scope[..len], tab, show).shapes, label);
    }
}

#[test]
fn vintage_output_compares_even_and_odd_power_and_names_the_loudest_harmonic() {
    let mut scope = live_scope(8, &[]);
    for (levels, balance, strongest) in [
        (
            [-24.0, -22.0, -24.0, -120.0, -24.0, -120.0],
            "even dominant",
            "3rd harmonic",
        ),
        (
            [-60.0, -50.0, -55.0, -48.0, -60.0, -18.0],
            "odd dominant",
            "7th harmonic",
        ),
        (
            [-40.0, -40.0, -22.0, -22.0, -40.0, -40.0],
            "even + odd",
            "4th harmonic",
        ),
        ([-120.0; 6], "clean", "No harmonics"),
    ] {
        scope[14..20].copy_from_slice(&levels);
        let output = narrow(8, &scope, 2, show);
        editor::text_position(&output.shapes, balance);
        editor::text_position(&output.shapes, strongest);
    }
    scope[16] = f32::NAN;
    let unavailable = narrow(8, &scope, 2, show);
    assert!(editor::find_text_position(&unavailable.shapes, "clean").is_none());
}

#[test]
fn vintage_wear_reset_only_targets_the_live_processor() {
    use super::super::{Request, tests::frame_with_request};
    let ctx = editor::test_context();
    let song = session(8);
    let initial = frame(&ctx, &song, vec![]).0;
    select(&ctx, &song, &initial, "Wear");
    let stopped = frame(&ctx, &song, vec![]).0;
    assert!(editor::find_text_position(&stopped.shapes, "Reset wear").is_none());
    let mut effect =
        ndms_effects::Effect::prepare(&serde_json::json!({"builtinKind":8}), 48_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    let current =
        |events| frame_with_request(&ctx, &song, events, 330.0, Some((48_000.0, &observer)));
    let pos = editor::text_position(&current(vec![]).0.shapes, "Reset wear");
    let (_, edits, request) = current(vec![
        Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]);
    assert!(edits.is_empty());
    let Some(Request::DeviceAction(action)) = request else {
        panic!("missing live wear reset")
    };
    assert!(ndms_effects::accepts_live_action(8, action));
    assert!(effect.device_action(action.id, action.index, action.value));
}
