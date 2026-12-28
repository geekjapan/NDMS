// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    effect_panel::{
        Request,
        tests::{button, drag, frame, frame_with_request, plot, session},
    },
    tests::{test_context, text_position},
};
use eframe::egui::{Event, FullOutput};
use ndms_effects::{Effect, encode_chamber_ir};
use ndms_session::{Command, DeviceKind, ProjectSession};

fn click(at: Pos2) -> Vec<Event> {
    vec![Event::PointerMoved(at), button(at, true), button(at, false)]
}

fn wave_marks(output: &FullOutput, graph: Rect) -> usize {
    output
        .shapes
        .iter()
        .filter(|clipped| {
            matches!(clipped.shape, Shape::LineSegment { points, stroke }
                if stroke.color == AMBER && (stroke.width - 1.15).abs() < f32::EPSILON
                    && points[0].x < graph.right() && points[0].x >= graph.left())
        })
        .count()
}

#[test]
fn chamber_ir_uses_observed_kernel_and_commits_trim_as_one_undo() {
    let ctx = test_context();
    let mut song = session(20);
    let id = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device: id,
            index: IR,
            value: 1.0,
        }],
    )
    .unwrap();
    let before = song.document().manifest().clone();
    let mut synthetic = [[0.0; 2]; 3200];
    synthetic[0][0] = 0.01;
    for (i, frame) in synthetic.iter_mut().enumerate().skip(1600).take(800) {
        frame[0] = if i % 2 == 0 { 0.9 } else { -0.7 };
    }
    let state = encode_chamber_ir("Synthetic impulse", &synthetic, 16_000, 1).unwrap();
    let observer = |song: &ProjectSession| {
        let row = &song.document().manifest()["tracks"][0]["devices"][0];
        Effect::prepare_with_state(row, Some(&state), 48_000, 64)
            .unwrap()
            .enable_observation()
            .unwrap()
    };
    let before_ir = observer(&song);
    let live = Some((48_000.0, &before_ir));
    let (out, _, _) = frame_with_request(&ctx, &song, vec![], 330.0, live);
    let rect = plot(&out);
    let full_marks = wave_marks(&out, rect);
    assert!(full_marks > 20, "missing observed kernel waveform");
    text_position(&out.shapes, "End 0.200 s");

    let start = rect.right_center() - egui::vec2(6.0, 0.0);
    let end = egui::pos2(rect.left() + 6.0 + 0.4 * (rect.width() - 12.0), start.y);
    let press = vec![Event::PointerMoved(start), button(start, true)];
    assert!(
        frame_with_request(&ctx, &song, press.clone(), 330.0, live)
            .1
            .is_empty()
    );
    let (preview, commands, _) =
        frame_with_request(&ctx, &song, vec![Event::PointerMoved(end)], 330.0, live);
    assert!(commands.is_empty());
    text_position(&preview.shapes, "End 0.080 s");
    assert!(wave_marks(&preview, rect) < full_marks / 8);
    let (_, commands, _) = frame_with_request(&ctx, &song, vec![button(end, false)], 330.0, live);
    assert!(
        matches!(&commands[..], [Command::SetDeviceParameter { index: END, value, .. }]
            if (*value - 0.4).abs() < 1e-5),
        "{commands:?}"
    );
    song.apply(song.stamp(), &commands).unwrap();
    let after_ir = observer(&song);
    let live_after = Some((48_000.0, &after_ir));
    let out = frame_with_request(&ctx, &song, vec![], 330.0, live_after).0;
    assert!(wave_marks(&out, plot(&out)) < full_marks / 8);
    text_position(&out.shapes, "End 0.080 s");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);

    frame_with_request(&ctx, &song, press, 330.0, live);
    frame_with_request(&ctx, &song, vec![Event::PointerMoved(end)], 330.0, live);
    song.apply(song.stamp(), &commands).unwrap();
    let release = frame_with_request(&ctx, &song, vec![button(end, false)], 330.0, live_after);
    assert!(release.1.is_empty(), "stale trim must not commit");
    frame_with_request(&ctx, &song, click(end), 330.0, live_after);
    let reset = frame_with_request(&ctx, &song, click(end), 330.0, live_after);
    assert!(matches!(
        &reset.1[..],
        [Command::SetDeviceParameter {
            index: END,
            value: 1.0,
            ..
        }]
    ));
}

#[test]
fn chamber_ir_accepts_typed_browser_drops_and_explicit_picker_click() {
    let ctx = test_context();
    let song = session(20);
    let (out, _, _) = frame_with_request(&ctx, &song, vec![], 162.0, None);
    let at = plot(&out).center();
    let picker = text_position(&out.shapes, "Load IR…");
    let (_, _, request) = frame_with_request(&ctx, &song, click(picker), 162.0, None);
    assert!(matches!(request, Some(Request::LoadIr(None))));

    let path = std::path::PathBuf::from("/synthetic/impulse.wav");
    let dismiss = egui::pos2(picker.x, at.y + 75.0);
    for is_audio in [false, true] {
        frame_with_request(
            &ctx,
            &song,
            vec![Event::PointerMoved(dismiss), button(dismiss, true)],
            162.0,
            None,
        );
        if is_audio {
            egui::DragAndDrop::set_payload(&ctx, BrowserAudio(path.clone()));
        } else {
            egui::DragAndDrop::set_payload(&ctx, path.clone());
        }
        frame_with_request(&ctx, &song, vec![Event::PointerMoved(at)], 162.0, None);
        let (_, edits, request) =
            frame_with_request(&ctx, &song, vec![button(at, false)], 162.0, None);
        assert!(edits.is_empty());
        if is_audio {
            assert!(matches!(request, Some(Request::LoadIr(Some(p))) if p == path));
        } else {
            assert!(request.is_none());
        }
    }
}

#[test]
fn chamber_decay_eq_and_mix_gestures_edit_device_parameters() {
    let ctx = test_context();
    let song = session(20);
    let (initial, _) = frame(&ctx, &song, vec![]);
    let select = |name| {
        frame(&ctx, &song, click(text_position(&initial.shapes, name)));
        frame(&ctx, &song, vec![]).0
    };
    let algorithm = select("Algorithm");
    let rect = plot(&algorithm);
    let local = Rect::from_min_max(
        rect.min + egui::vec2(6.0, 5.0),
        rect.max - egui::vec2(6.0, 15.0),
    );
    let low = egui::pos2(
        local.left() + 0.181_356 * local.width(),
        local.bottom() - 0.613 * local.height(),
    );
    let end = egui::pos2(low.x, local.bottom() - 0.5 * local.height());
    let edits = drag(&ctx, &song, low, end);
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 22, value, .. }] if *value < 0.5)
    );

    let eq = select("EQ · Mod");
    let rect = plot(&eq);
    let left = rect.min + egui::vec2(6.0, 5.0);
    let size = rect.size() - egui::vec2(12.0, 20.0);
    let start = left + egui::vec2(0.0, size.y * 0.375);
    let end = left + egui::vec2(size.x / 3.0, size.y * (0.375 - 9.0 / 48.0));
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 32, value: cut, .. },
        Command::SetDeviceParameter { index: 33, value: shelf, .. },
    ] if (*cut - 0.5).abs() < 1e-5 && (*shelf - 0.75).abs() < 1e-5),
        "{edits:?}"
    );

    let mix = select("Mix");
    let conv = mix
        .shapes
        .iter()
        .rev()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Convolution" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .expect("convolution flow block");
    let (_, edits) = frame(&ctx, &song, click(conv));
    assert!(matches!(
        &edits[..],
        [Command::SetDeviceParameter {
            index: 2,
            value: 0.0,
            ..
        }]
    ));
}

#[test]
fn chamber_eq_response_matches_flat_and_shelving_limits() {
    let flat = [[0.0, 0.5], [1.0, 0.5]];
    assert_eq!(eq_db(flat, 48_000.0, 1000.0), 0.0);
    let low_boost = [[0.0, 1.0], [1.0, 0.5]];
    assert!((eq_db(low_boost, 48_000.0, 250.0) - 9.0).abs() < 1e-9);
    assert!((eq_db(low_boost, 48_000.0, 20.0) - 18.0).abs() < 0.01);
    let high_cut = [[0.0, 0.5], [0.0, 0.5]];
    assert!((eq_db(high_cut, 48_000.0, 1000.0) + 3.0103).abs() < 1e-4);
}
