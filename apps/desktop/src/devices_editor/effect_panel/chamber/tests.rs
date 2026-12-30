// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    effect_panel::{
        Request,
        tests::{button, drag, frame, frame_with_request, plot, session},
    },
    tests::{find_text_position, test_context, text_position},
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
            // ChamberViews.cs:251
            matches!(clipped.shape, Shape::LineSegment { points, stroke }
                if stroke.color == role("VizInk") && (stroke.width - 1.15).abs() < f32::EPSILON
                    && points[0].x < graph.right() && points[0].x >= graph.left())
        })
        .count()
}

#[test]
fn chamber_live_reverse_repaints_equal_duration_ir_without_another_edit() {
    let ctx = test_context();
    let mut song = session(20);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: IR,
            value: 1.0,
        }],
    )
    .unwrap();
    let mut pcm = [[0.0; 2]; 9600];
    pcm[1200..2100].fill([0.25; 2]);
    let state = encode_chamber_ir("Pulse", &pcm, 48_000, 1).unwrap();
    let row = &song.document().manifest()["tracks"][0]["devices"][0];
    let mut effect = Effect::prepare_with_state(row, Some(&state), 48_000, 64).unwrap();
    let observer = effect.enable_observation().unwrap();
    let plot_side = || {
        let frame = frame_with_request(&ctx, &song, vec![], 330.0, Some((48_000.0, &observer))).0;
        let mut rect = plot(&frame);
        rect.set_right(rect.center().x);
        wave_marks(&frame, rect)
    };
    assert!(plot_side() > 10);
    effect.set_parameter(REVERSE as u32, 1.0);
    for _ in 0..1000 {
        effect.process(
            &mut [[0.0; 2]; 64],
            ndms_effects::ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: false,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        if !effect.needs_stopped_idle_render() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!effect.needs_stopped_idle_render());
    assert_eq!(plot_side(), 0);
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

#[test]
fn chamber_reports_the_prepared_ir_routing_and_trimmed_kernel() {
    let mut song = session(20);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    song.apply(song.stamp(), &[set(IR, 1.0), set(END, 0.5)])
        .unwrap();
    for (channels, enabled, label) in [
        (1, true, "stereo · 0.1 s IR"),
        (2, true, "mono-in stereo · 0.1 s IR"),
        (4, true, "true stereo · 0.1 s IR"),
        (4, false, "stereo · 0.1 s IR"),
    ] {
        let ctx = test_context();
        song.apply(song.stamp(), &[set(TRUE_STEREO, f64::from(enabled))])
            .unwrap();
        let state = encode_chamber_ir("Synthetic", &[[0.25; 4]; 3200], 16_000, channels).unwrap();
        let row = &song.document().manifest()["tracks"][0]["devices"][0];
        let observer = Effect::prepare_with_state(row, Some(&state), 48_000, 64)
            .unwrap()
            .enable_observation()
            .unwrap();
        let current =
            |events| frame_with_request(&ctx, &song, events, 184.0, Some((48_000.0, &observer)));
        let out = current(vec![]).0;
        text_position(&out.shapes, "IR 0.200 s");
        text_position(
            &out.shapes,
            match channels {
                1 => "16 kHz · mono",
                2 => "16 kHz · stereo",
                _ => "16 kHz · 4-ch",
            },
        );
        text_position(&out.shapes, label);
        let stereo = text_position(&out.shapes, "True stereo");
        let edits = current(click(stereo)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index: TRUE_STEREO, value, ..}] if *value == f64::from(!enabled))
        );
    }
}

#[test]
fn chamber_convolution_switches_use_normalized_params_and_undo() {
    for (label, param, value) in [
        ("Conv on", 2, 0.0),
        ("Reverse IR", REVERSE, 1.0),
        ("Sync predelay", 12, 1.0),
        ("Eco", 42, 0.0),
        ("High", 42, 1.0),
    ] {
        let ctx = test_context();
        let mut song = session(20);
        let before = song.document().manifest().clone();
        let out = frame(&ctx, &song, vec![]).0;
        let edits = frame(&ctx, &song, click(text_position(&out.shapes, label))).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index, value: v, ..}] if *index == param && *v == value),
            "{label} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
    }
}

#[test]
fn chamber_output_controls_edit_db_and_percent_on_all_tabs() {
    use egui::accesskit::{Action, ActionData, ActionRequest};
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut song = session(20);
    for (tab, label, index, input, expected) in [
        ("Convolution", "Dry dB", 4, -100.0, 0.0),
        ("Algorithm", "Dry dB", 4, -6.0206, 0.5),
        ("EQ · Mod", "Dry/wet %", 1, 73.0, 0.73),
        ("Mix", "Output dB", 39, -15.0, 0.25),
    ] {
        let before = song.document().manifest().clone();
        let current = |events| frame_with_request(&ctx, &song, events, 212.0, None);
        let pos = text_position(&current(vec![]).0.shapes, tab);
        current(click(pos));
        let out = current(vec![]).0;
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let target = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label) && n.supports_action(Action::SetValue))
            .unwrap()
            .0;
        let edits = current(vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target,
            data: Some(ActionData::NumericValue(input)),
        })])
        .1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: p, value, .. }] if *p == index && (*value - expected).abs() < 1e-6),
            "{label} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        if index == 4 && expected == 0.0 {
            text_position(
                &frame_with_request(&ctx, &song, vec![], 212.0, None)
                    .0
                    .shapes,
                "−∞",
            );
        }
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
    }
}

#[test]
fn chamber_steps_through_factory_irs_without_selecting_an_empty_user_slot() {
    let ctx = test_context();
    let mut song = session(20);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: IR,
            value: 0.0,
        }],
    )
    .unwrap();
    let step = |song: &ProjectSession, name| {
        let pos = text_position(&frame(&ctx, song, vec![]).0.shapes, name);
        frame(&ctx, song, click(pos)).1
    };
    assert!(step(&song, "‹").is_empty());
    for next in 1..=15 {
        let edits = step(&song, "›");
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index: IR, value, ..}] if *value == f64::from(next)/16.0)
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    assert!(step(&song, "›").is_empty());
    let edits = step(&song, "‹");
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter {index: IR, value, ..}] if *value == 14./16.)
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert!(step(&song, "›").is_empty());
}

fn until_waveform(ctx: &egui::Context, song: &ProjectSession) -> FullOutput {
    // The decoder runs beside the UI. Frames continue while it works.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let output = frame(ctx, song, vec![]).0;
        let source = output
            .shapes
            .iter()
            .filter(|clipped| {
                // ChamberViews.cs:238
                matches!(clipped.shape, Shape::LineSegment { stroke, .. }
                    if stroke.color == role("VizInk").gamma_multiply_u8(0x22))
            })
            .count();
        if source > 10 {
            return output;
        }
        assert!(std::time::Instant::now() < deadline, "no IR waveform");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn chamber_ir_keeps_its_waveform_without_a_running_graph() {
    // ChamberIrView draws the prepared source whenever one exists, bypassed or not.
    let mut song = session(20);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let bypass = Command::SetDeviceBypass {
        device,
        bypassed: true,
    };
    song.apply(song.stamp(), &[bypass]).unwrap();
    let ctx = test_context();
    let factory = until_waveform(&ctx, &song);
    text_position(&factory.shapes, "IR 2.600 s");
    text_position(&factory.shapes, "48 kHz · 4-ch");
    assert!(find_text_position(&factory.shapes, "IR waveform unavailable").is_none());

    let mut pcm = [[0.0; 2]; 3200];
    pcm[..800].fill([0.5; 2]);
    let state = encode_chamber_ir("Synthetic", &pcm, 16_000, 2).unwrap();
    let (doc, reference) = song.document().with_plugin_state(&state).unwrap();
    let mut manifest = doc.manifest().clone();
    let row = &mut manifest["tracks"][0]["devices"][0];
    row["state"] = serde_json::json!(reference);
    let mut user = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let device = user
        .device_id(user.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let select = Command::SetDeviceParameter {
        device,
        index: IR,
        value: 1.0,
    };
    user.apply(user.stamp(), &[select]).unwrap();
    let output = until_waveform(&ctx, &user);
    text_position(&output.shapes, "IR 0.200 s");
    text_position(&output.shapes, "16 kHz · stereo");
}

#[test]
fn chamber_ir_draws_the_320_columns_of_the_reference_view() {
    let ctx = test_context();
    let mut song = session(20);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let user = Command::SetDeviceParameter {
        device,
        index: IR,
        value: 1.0,
    };
    song.apply(song.stamp(), &[user]).unwrap();
    let state = encode_chamber_ir("Synthetic", &[[0.25; 2]; 3200], 16_000, 1).unwrap();
    let row = &song.document().manifest()["tracks"][0]["devices"][0];
    let observer = Effect::prepare_with_state(row, Some(&state), 48_000, 64)
        .unwrap()
        .enable_observation()
        .unwrap();
    let live = Some((48_000.0, &observer));
    let output = frame_with_request(&ctx, &song, vec![], 330.0, live).0;
    let columns = output
        .shapes
        .iter()
        .filter(|clipped| {
            // ChamberViews.cs:238
            matches!(clipped.shape, Shape::LineSegment { stroke, .. }
                if stroke.color == role("VizInk").gamma_multiply_u8(0x22))
        })
        .count();
    assert_eq!(columns, 320);
}
