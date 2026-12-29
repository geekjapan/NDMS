// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tests::{click, drag, eq_pcm::*, frame, plot, reopen, session};
use crate::devices_editor::tests as editor;
use eframe::egui::{self, Context, Modifiers, PointerButton};
use ndms_session::ProjectSession;

fn press(ctx: &Context, song: &mut ProjectSession, title: &str) {
    let out = frame(ctx, song, vec![]).0;
    let at = editor::text_position(&out.shapes, title);
    let edits = frame(
        ctx,
        song,
        click(at, PointerButton::Primary, Modifiers::NONE),
    )
    .1;
    assert!(!edits.is_empty(), "{title}");
    song.apply(song.stamp(), &edits).unwrap();
}

#[test]
fn f1446_range_preserves_band_db_pcm_and_history() {
    let ctx = editor::test_context();
    let mut song = session(16);
    set(&mut song, &[(0, 0.2), (1, 0.3), (2, 0.6), (10, 0.)]);
    let before = song.document().manifest().clone();
    let pcm = render(&song, 1000.);
    let mut raw = session(16);
    set(&mut raw, &[(0, 0.2), (1, 0.3), (2, 0.6), (10, 1.)]);
    let raw_change = gain(&render(&raw, 1000.), 0) - gain(&pcm, 0);
    eprintln!(
        "1 kHz initial {:.5} dB, raw range only {raw_change:+.5} dB",
        gain(&pcm, 0)
    );
    assert!((raw_change + 9.).abs() < 0.001);
    for (caption, offset) in [("+6", 24.), ("±15", 15.)] {
        press(&ctx, &mut song, caption);
        for (index, db) in [-9., -6., 3.].into_iter().enumerate() {
            assert!((30. * params(&song)[index].as_f64().unwrap() - offset - db).abs() < 1e-5);
        }
        let after = render(&song, 1000.);
        let max = pcm
            .iter()
            .flatten()
            .zip(after.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        eprintln!("1 kHz {caption} {:.5} dB, max error {max}", gain(&after, 0));
        assert!(max < 1e-6);
        assert_eq!(render(&reopen(&song), 1000.), after);
    }
    song.undo(song.stamp()).unwrap();
    assert_eq!(params(&song)[10], 1.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);
    song.redo(song.stamp()).unwrap();
    song.redo(song.stamp()).unwrap();
    assert_eq!(params(&song)[10], 0.);
}

#[test]
fn f1446_range_clips_only_unreachable_values_and_keeps_kills() {
    let ctx = editor::test_context();
    let mut song = session(16);
    set(&mut song, &[(0, 1.), (1, 0.5), (2, 0.), (3, 1.)]);
    press(&ctx, &mut song, "+6");
    for (index, value) in [1., 0.8, 0.3, 1.].into_iter().enumerate() {
        assert!((params(&song)[index].as_f64().unwrap() - value).abs() < 1e-6);
    }
    set(&mut song, &[(2, 0.)]);
    press(&ctx, &mut song, "±15");
    assert_eq!(params(&song)[2], 0.);
    assert_eq!(params(&song)[3], 1.);
}

#[test]
fn f1446_mid_fader_kill_and_slope_reach_the_audio() {
    let ctx = editor::test_context();
    let mut song = session(16);
    set(&mut song, &[(10, 1.)]);
    let first = frame(&ctx, &song, vec![]).0;
    let label = editor::text_position(&first.shapes, "Mid +0.0 dB");
    let start = label - egui::vec2(0., 55.);
    assert!(start.y > plot(&first).bottom());
    let edits = drag(&ctx, &song, start, start + egui::vec2(0., 28.));
    song.apply(song.stamp(), &edits).unwrap();
    assert!((params(&song)[1].as_f64().unwrap() - 0.6).abs() < 1e-6);
    let mid = gain(&render(&song, 1000.), 0);
    let shoulder = gain(&render(&song, 500.), 0);
    press(&ctx, &mut song, "48 dB/oct");
    let steep = gain(&render(&song, 500.), 0);
    press(&ctx, &mut song, "Kill Mid");
    let killed = gain(&render(&song, 1000.), 0);
    eprintln!(
        "1 kHz mid {mid:.4} dB, killed {killed:.4} dB, 500 Hz LR24 {shoulder:.4}, LR48 {steep:.4} dB"
    );
    assert!((-6.0..-5.6).contains(&mid) && steep < shoulder - 0.3 && killed < -50.);
    let saved = render(&reopen(&song), 1000.);
    assert_eq!(saved, render(&song, 1000.));
    song.undo(song.stamp()).unwrap();
    assert_eq!(params(&song)[4], 0.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(gain(&render(&song, 1000.), 0), mid);
    song.redo(song.stamp()).unwrap();
    song.redo(song.stamp()).unwrap();
    assert_eq!(render(&song, 1000.), saved);
}

#[test]
fn f1446_compact_header_and_knobs_edit_the_saved_range() {
    use crate::devices_editor::DeviceEditor;
    use ndms_session::DeviceKind;
    let ctx = editor::test_context();
    let mut song = session(16);
    set(&mut song, &[(0, 0.5), (1, 0.5), (2, 0.5)]);
    let track = song.track_id(0).unwrap();
    let mut editor = DeviceEditor::default();
    editor.select_one(song.device_id(track, DeviceKind::Audio, 0));
    let mut draw = |song: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut editor, song, track, events, 1150.)
    };
    let out = draw(&song, vec![]).0;
    let at = editor::text_position(&out.shapes, "S");
    let edits = draw(&song, click(at, PointerButton::Primary, Modifiers::NONE)).1;
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(params(&song)[11], 1.);
    let out = draw(&song, vec![]).0;
    assert!(plot(&out).width() <= 260.);
    assert!(editor::find_text_position(&out.shapes, "Kill Low").is_none());
    for label in ["Low", "Mid", "High", "Output"] {
        editor::text_position(&out.shapes, label);
    }
    press(&ctx, &mut song, "+6");
    assert_eq!(params(&song)[0], 0.8);
    let out = frame(&ctx, &song, vec![]).0;
    let start = editor::text_position(&out.shapes, "Output") + egui::vec2(0., 27.);
    let edits = drag(&ctx, &song, start, start - egui::vec2(0., 35.));
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(params(&song)[9], 0.75);
    assert!((gain(&render(&reopen(&song), 1000.), 0) - 12.).abs() < 0.001);
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert!(params(&song)[11].is_null());
}

#[test]
fn f1446_wide_strips_detent_and_reset_unlock_the_killed_band() {
    use super::super::tests::frame_with_live;
    let ctx = editor::test_context();
    let mut song = session(16);
    set(&mut song, &[(0, 0.6), (1, 0.5), (2, 0.5)]);
    let (wide, _) = frame_with_live(&ctx, &song, vec![], 716., None);
    let high = editor::text_position(&wide.shapes, "Kill High");
    for kill in ["Kill Low", "Kill Mid"] {
        assert!((editor::text_position(&wide.shapes, kill).y - high.y).abs() < 1.);
    }
    assert!(
        high.x > plot(&wide).right() && high.y < plot(&wide).bottom() + 100.,
        "high {high:?}, graph {:?}",
        plot(&wide)
    );
    let out = frame(&ctx, &song, vec![]).0;
    let start = editor::text_position(&out.shapes, "Low +3.0 dB") - egui::vec2(0., 55.);
    let edits = drag(&ctx, &song, start, start + egui::vec2(0., 12.));
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(params(&song)[0], 0.5);
    press(&ctx, &mut song, "Kill Low");
    set(&mut song, &[(0, 0.2)]);
    let before = song.document().manifest().clone();
    // A fresh pointer prevents the preceding Kill click from turning this into a triple click.
    let ctx = editor::test_context();
    frame(&ctx, &song, vec![]);
    let tap = || click(start, PointerButton::Primary, Modifiers::NONE);
    assert!(frame(&ctx, &song, tap()).1.is_empty());
    let edits = frame(&ctx, &song, tap()).1;
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(params(&song)[0], 0.5);
    assert_eq!(params(&song)[3], 0.);
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);
}
