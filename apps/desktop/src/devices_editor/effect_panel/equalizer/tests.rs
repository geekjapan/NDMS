// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_effects::{Effect, EffectObserver, ProcessContext, Sidechain};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::*;
use crate::devices_editor::effect_panel::{
    take_effect_previews,
    tests::{button, drag, frame, plot, session},
};
use crate::devices_editor::{parameters::parameters, tests as editor};

const ALT: Modifiers = Modifiers {
    alt: true,
    ..Modifiers::NONE
};
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    ..Modifiers::NONE
};

fn custom_frame(
    ctx: &Context,
    song: &ProjectSession,
    width: f32,
    events: Vec<Event>,
    modifiers: Modifiers,
    scope: Scope<'_>,
) -> (FullOutput, Vec<Command>) {
    let stage = DeviceKind::Audio;
    let track = song.track_id(0).unwrap();
    let card = super::super::Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value: &song.document().manifest()["tracks"][0]["devices"][0],
    };
    let params = parameters(stage, card.value, None).unwrap();
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 640.0))),
            time: Some(ctx.input(|input| input.time) + 0.08),
            modifiers,
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            CentralPanel::default().show(ctx, |ui| {
                let edge = ui.max_rect().right();
                match scope {
                    Scope::Observer(observer) => {
                        super::super::show(
                            ui,
                            card,
                            song,
                            &params,
                            &mut commands,
                            Some((48_000.0, observer)),
                            None,
                        );
                    }
                    Scope::Partial(samples) => show(
                        ui,
                        &mut Panel {
                            audition:
                                crate::devices_editor::effect_panel::preview::Audition::insert(
                                    song, card.id,
                                ),
                            ctx: ui.ctx().clone(),
                            card,
                            stamp: song.stamp(),
                            session: song,
                            info: ndms_effects::builtin_parameters(kind(card).unwrap() as u32)
                                .unwrap(),
                            params: &params,
                            commands: &mut commands,
                            rate: 48_000.0,
                            scope: samples,
                            lfo: None,
                            observer: None,
                            request: None,
                        },
                    ),
                };
                assert!(
                    ui.min_rect().right() <= edge + 1.0,
                    "width {width}, right {}, edge {edge}",
                    ui.min_rect().right()
                );
            });
        },
    );
    (output, commands)
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    Observer(&'a EffectObserver),
    Partial(&'a [f32]),
}

fn axis(output: &FullOutput) -> Rect {
    let r = plot(output);
    Rect::from_min_max(r.min + egui::vec2(8.0, 7.0), r.max - egui::vec2(8.0, 20.0))
}

fn node(output: &FullOutput, hz: f64) -> Pos2 {
    let r = axis(output);
    egui::pos2(
        egui::lerp(r.x_range(), (hz / 20.0).log10() as f32 / 3.0),
        r.center().y,
    )
}

fn modified_button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        modifiers,
        button: PointerButton::Primary,
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]
}

fn changed(edits: &[Command], p: usize) -> f64 {
    edits
        .iter()
        .find_map(|command| match command {
            Command::SetDeviceParameter { index, value, .. } if *index == p => Some(*value),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no edit for parameter {p}: {edits:?}"))
}

#[test]
fn eq_node_drag_updates_frequency_and_gain_in_one_undo_and_rejects_stale_release() {
    let ctx = editor::test_context();
    let mut song = session(0);
    let original = song.document().manifest().clone();
    let (initial, _) = frame(&ctx, &song, vec![]);
    let rect = axis(&initial);
    let start = node(&initial, 300.0);
    let end = start + egui::vec2(rect.width() * 0.1, -rect.height() / 6.0);
    let edits = drag(&ctx, &song, start, end);
    assert_eq!(edits.len(), 2, "{edits:?}");
    assert!((changed(&edits, 12) - 598.58).abs() < 0.03);
    assert!((changed(&edits, 13) - 6.0).abs() < 0.001);

    song.apply(song.stamp(), &edits).unwrap();
    let (output, _) = frame(&ctx, &song, vec![]);
    editor::text_position(&output.shapes, "Freq 599 Hz");
    editor::text_position(&output.shapes, "Gain 6.0 dB");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    assert!(
        frame(&ctx, &song, vec![Event::PointerMoved(end)])
            .1
            .is_empty()
    );
    song.apply(song.stamp(), &edits).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
}

#[test]
fn dynamic_alt_drag_edits_signed_range_and_mode_and_ctrl_drag_only_q() {
    for (modifiers, q_only) in [(ALT, false), (CTRL, true)] {
        let ctx = editor::test_context();
        let mut song = session(13);
        let original = song.document().manifest().clone();
        let drive =
            |song, events| custom_frame(&ctx, song, 330.0, events, modifiers, Scope::Partial(&[]));
        let (initial, _) = drive(&song, vec![]);
        let start = node(&initial, 120.0);
        let end = start + egui::vec2(24.0, -45.0);
        let edits = drive(
            &song,
            vec![
                Event::PointerMoved(start),
                modified_button(start, true, modifiers),
            ],
        )
        .1;
        assert!(edits.is_empty());
        let edits = drive(&song, vec![Event::PointerMoved(end)]).1;
        assert!(edits.is_empty());
        let edits = drive(&song, vec![modified_button(end, false, modifiers)]).1;
        if q_only {
            assert_eq!(edits.len(), 1, "{edits:?}");
            assert!((changed(&edits, 14) - std::f64::consts::E).abs() < 0.001);
        } else {
            assert_eq!(edits.len(), 2, "{edits:?}");
            assert_eq!(changed(&edits, 15), 2.0);
            assert!((changed(&edits, 17) - 5.020408).abs() < 0.001);
        }
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
    }
}

#[test]
fn small_large_and_xl_views_are_real_saved_layouts_and_short_scope_never_creates_meters() {
    let ctx = editor::test_context();
    let mut song = session(13);
    let (large, _) = frame(&ctx, &song, vec![]);
    let l = plot(&large);
    for (caption, height, value) in [("S", 122.0, 1.0), ("XL", 254.0, 2.0), ("L", 174.0, 0.0)] {
        let (output, _) = frame(&ctx, &song, vec![]);
        let pos = editor::text_position(&output.shapes, caption);
        let edits = frame(&ctx, &song, click(pos)).1;
        assert_eq!(changed(&edits, DYNAMIC.view), value);
        song.apply(song.stamp(), &edits).unwrap();
        let (after, _) = frame(&ctx, &song, vec![]);
        assert_eq!(plot(&after).height(), height);
        if value == 1.0 {
            assert!(plot(&after).width() < l.width());
            editor::text_position(&after.shapes, "Output 0.0 dB");
        }
    }
    for width in [132.0, 167.0, 240.0] {
        // A partial transport read may contain plausible numbers but has no complete header.
        let (output, edits) = custom_frame(
            &ctx,
            &song,
            width,
            vec![],
            Modifiers::NONE,
            Scope::Partial(&[0.0; 23]),
        );
        assert!(edits.is_empty());
        assert!(plot(&output).width() < width);
        assert!(editor::find_text_position(&output.shapes, "In 0.0 / Out 0.0 dBFS").is_none());
    }
}

#[test]
fn real_eq_scope_drives_sidechain_match_and_the_fit_undoes_atomically() {
    let ctx = editor::test_context();
    let mut song = session(0);
    let original = song.document().manifest().clone();
    let mut effect = Effect::prepare(&original["tracks"][0]["devices"][0], 48_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut seed = 42_u32;
    for start in (0..16_384).step_by(128) {
        let mut program = [[0.0_f32; 2]; 128];
        for frame in &mut program {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let amplitude = (seed >> 8) as f32 / 16_777_216.0 - 0.5;
            *frame = [amplitude; 2];
        }
        let key = program.map(|frame| frame.map(|x| 2.0 * x));
        effect.process(
            &mut program,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: Some(Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
            },
        );
    }
    let read = |events| {
        custom_frame(
            &ctx,
            &song,
            330.0,
            events,
            Modifiers::NONE,
            Scope::Observer(&observer),
        )
    };
    let (closed, _) = read(vec![]);
    read(click(editor::text_position(&closed.shapes, "EQ Match")));
    let (opened, _) = read(vec![]);
    editor::text_position(&opened.shapes, "Live source · Live sidechain");
    let (after, edits) = read(click(editor::text_position(
        &opened.shapes,
        "Match sidechain",
    )));
    editor::text_position(&after.shapes, "Live source · Sidechain reference");
    assert!((changed(&edits, 3) - 4.51545).abs() < 0.01);
    assert_eq!(changed(&edits, 36), 4.0);
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);
}

#[test]
fn dynamic_eq_label_uses_a_typed_edit_and_updates_the_graph() {
    let ctx = editor::test_context();
    let mut song = session(13);
    let original = song.document().manifest().clone();
    let (before, _) = frame(&ctx, &song, vec![]);
    let field = editor::text_position(&before.shapes, "Band label");
    assert!(frame(&ctx, &song, click(field)).1.is_empty());
    let (draft, edits) = frame(&ctx, &song, vec![Event::Text("Rumble".to_owned())]);
    assert!(edits.is_empty());
    let save = editor::text_position(&draft.shapes, "Save label");
    let (_, edits) = frame(&ctx, &song, click(save));
    assert!(
        matches!(&edits[..], [Command::SetEqBandLabel { band: 1, expected, label, .. }]
        if expected.is_empty() && label == "Rumble"),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let (saved, _) = frame(&ctx, &song, vec![]);
    editor::text_position(&saved.shapes, "2 Rumble");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);
    let (undone, _) = frame(&ctx, &song, vec![]);
    assert!(editor::find_text_position(&undone.shapes, "2 Rumble").is_none());
}

#[test]
fn spectrum_grab_reads_a_rendered_tone_and_undoes_the_new_band() {
    let ctx = editor::test_context();
    let mut song = session(0);
    let old = song.document().manifest().clone();
    let mut effect = Effect::prepare(&old["tracks"][0]["devices"][0], 48_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    for start in (0..8192).step_by(128) {
        let mut tone = std::array::from_fn::<_, 128, _>(|i| {
            let phase = std::f32::consts::TAU * ((start + i) % 32) as f32 / 32.0;
            [0.5 * phase.sin(); 2]
        });
        effect.process(
            &mut tone,
            ProcessContext {
                start_frame: start as u64,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    let mut scope = [0.0; 1040];
    assert_eq!(observer.read_desktop_scope(&mut scope), scope.len());
    assert_eq!(scope[5], 1.0);
    let db = scope[272..528]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    assert!((-8.0..-4.0).contains(&db), "1500 Hz peak was {db} dBFS");
    let (initial, _) = custom_frame(
        &ctx,
        &song,
        330.0,
        vec![],
        Modifiers::NONE,
        Scope::Observer(&observer),
    );
    let at = node(&initial, 1_650.0) - egui::vec2(0.0, 28.0);
    let (_, edits) = custom_frame(
        &ctx,
        &song,
        330.0,
        click(at),
        Modifiers::NONE,
        Scope::Observer(&observer),
    );
    assert_eq!(changed(&edits, 0), 1.0);
    assert_eq!(changed(&edits, 1), 2.0);
    assert!((changed(&edits, 2) - 1_500.0).abs() < 45.0);
    assert_eq!(changed(&edits, 4), 3.5);

    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), old);
}

fn two_peak_scope() -> [f32; 1040] {
    let mut data = [-150.0; 1040];
    data[..16].fill(0.0);
    data[5] = 1.0;
    data[8] = 1.0;
    data[16 + 166] = -12.0;
    data[272 + 170] = -18.0;
    data[272 + 167] = -26.0;
    data[272 + 185] = -3.0;
    data[784 + 169] = 0.0;
    data
}

#[test]
fn spectrum_grab_uses_the_active_layer_and_can_be_triggered_with_the_keyboard() {
    for (mode, expected) in [(0.0, 1_795.0), (1.0, 2_000.0)] {
        let ctx = editor::test_context();
        let mut song = session(0);
        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: EQ.analyzer[0],
                value: mode,
            }],
        )
        .unwrap();
        let scope = two_peak_scope();
        let drive = |events| {
            custom_frame(
                &ctx,
                &song,
                330.0,
                events,
                Modifiers::NONE,
                Scope::Partial(&scope),
            )
        };
        let (initial, _) = drive(vec![]);
        let at = node(&initial, 1_900.0) - egui::vec2(0.0, 28.0);
        let (hover, edits) = drive(vec![Event::PointerMoved(at)]);
        assert!(edits.is_empty());
        let caption = if mode == 0.0 { "1.79 kHz" } else { "2.00 kHz" };
        editor::text_position(&hover.shapes, caption);

        let band = node(&initial, 2_000.0);
        assert!(drive(click(band)).1.is_empty());
        let (hover, edits) = drive(vec![Event::PointerGone]);
        assert!(edits.is_empty());
        editor::text_position(&hover.shapes, caption);
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (searched, edits) = drive(vec![key(egui::Key::ArrowLeft)]);
        assert!(edits.is_empty());
        editor::text_position(&searched.shapes, caption);
        let (_, edits) = drive(vec![key(egui::Key::Enter)]);
        assert_eq!(changed(&edits, 0), 1.0);
        assert!((changed(&edits, 2) - expected).abs() < 1.0);
    }
}

#[test]
fn spectrum_grab_rejects_incomplete_invalid_or_changed_peak_data_and_keeps_double_click() {
    let ctx = editor::test_context();
    let mut song = session(0);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 4,
            value: 2.0,
        }],
    )
    .unwrap();
    let scope = two_peak_scope();
    let drive = |events, scope| {
        custom_frame(
            &ctx,
            &song,
            330.0,
            events,
            Modifiers::NONE,
            Scope::Partial(scope),
        )
    };
    let (initial, _) = drive(vec![], &scope);
    let at = node(&initial, 1_900.0) - egui::vec2(0.0, 28.0);
    let mut missing = scope;
    missing[5] = 0.0;
    let mut malformed = scope;
    malformed[272 + 169] = f32::NAN;
    let mut replaced = scope;
    replaced[272 + 170] = -150.0;
    for unusable in [&scope[..528], &missing, &malformed, &replaced] {
        for _ in 0..5 {
            drive(vec![], &scope);
        }
        assert!(
            drive(vec![Event::PointerMoved(at), button(at, true)], &scope)
                .1
                .is_empty()
        );
        assert!(drive(vec![button(at, false)], unusable).1.is_empty());
    }
    for _ in 0..10 {
        drive(vec![], &scope);
    }
    let outside = node(&initial, 400.0) - egui::vec2(0.0, 28.0);
    assert!(drive(click(outside), &scope).1.is_empty());
    let (_, edits) = drive(click(outside), &scope);
    assert_eq!(changed(&edits, 0), 1.0);
    assert!((changed(&edits, 2) - 400.0).abs() < 0.001);
    assert!((changed(&edits, 4) - 0.71).abs() < 0.001);
}

#[test]
fn spectrum_grab_drag_clamps_gain_and_respects_band_capacity() {
    let ctx = editor::test_context();
    let mut song = session(0);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: EQ.graph_range,
            value: 4.0,
        }],
    )
    .unwrap();
    let original = song.document().manifest().clone();
    let scope = two_peak_scope();
    let drive = |song: &ProjectSession, events| {
        custom_frame(
            &ctx,
            song,
            167.0,
            events,
            Modifiers::NONE,
            Scope::Partial(&scope),
        )
    };
    let (initial, _) = drive(&song, vec![]);
    let r = axis(&initial);
    let start = egui::pos2(node(&initial, 1_900.0).x, r.bottom() - 3.0);
    let end = egui::pos2(start.x, r.top() - 3.0);
    assert!(
        drive(&song, vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(drive(&song, vec![Event::PointerMoved(end)]).1.is_empty());
    let held = take_effect_previews(&ctx, &song);
    let (_, edits) = drive(&song, vec![button(end, false)]);
    assert!(take_effect_previews(&ctx, &song).is_empty());
    for edit in &edits {
        let Command::SetDeviceParameter { index, value, .. } = edit else {
            panic!("{edit:?}");
        };
        let heard = held.iter().rfind(|touch| touch.1 as usize == *index);
        assert_eq!(heard.map(|touch| touch.2), Some(*value as f32), "{index}");
    }
    assert_eq!(changed(&edits, 0), 1.0);
    assert!((changed(&edits, 2) - 2_000.0).abs() < 0.01);
    assert_eq!(changed(&edits, 3), 30.0);
    assert_eq!(changed(&edits, 4), 3.5);
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    let fill: Vec<_> = (0..8)
        .map(|band| Command::SetDeviceParameter {
            device,
            index: band * EQ.stride,
            value: 1.0,
        })
        .collect();
    song.apply(song.stamp(), &fill).unwrap();
    let (output, edits) = drive(&song, vec![Event::PointerMoved(start)]);
    assert!(edits.is_empty());
    assert!(editor::find_text_position(&output.shapes, "2.00 kHz").is_none());
    assert!(drive(&song, click(start)).1.is_empty());
}

#[test]
fn f1433_dynamic_eq_reset_peaks_and_self_band_under_global_external_key() {
    use crate::devices_editor::effect_panel::{Request, tests::reopen};
    let ctx = editor::test_context();
    let mut song = session(13);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();

    // Enable Dynamics + Global External key for all bands (param 81), and put Band 2 in Duck mode.
    song.apply(
        song.stamp(),
        &[
            Command::SetDeviceParameter {
                device,
                index: 81,
                value: 1.0,
            },
            Command::SetDeviceParameter {
                device,
                index: 15,
                value: 1.0,
            },
        ],
    )
    .unwrap();
    let before = song.document().manifest().clone();

    let mut effect = Effect::prepare(&serde_json::json!({"builtinKind": 13}), 48_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();

    // 1. Analyzer menu -> "Reset peaks" emits DeviceAction(id=0).
    let run_with_request = |song: &ProjectSession, events| {
        let stage = DeviceKind::Audio;
        let card = super::super::Card {
            id: device,
            stage,
            slot: 0,
            value: &song.document().manifest()["tracks"][0]["devices"][0],
        };
        let params = parameters(stage, card.value, None).unwrap();
        let mut commands = Vec::new();
        let mut request = None;
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(720.0, 640.0))),
                time: Some(ctx.input(|input| input.time) + 0.08),
                events,
                ..Default::default()
            },
            |ctx| {
                commands.clear();
                CentralPanel::default().show(ctx, |ui| {
                    request = super::super::show(
                        ui,
                        card,
                        song,
                        &params,
                        &mut commands,
                        Some((48_000.0, &observer)),
                        None,
                    );
                });
            },
        );
        (output, commands, request)
    };

    let (initial, _, _) = run_with_request(&song, vec![]);
    let analyzer_btn = editor::text_position(&initial.shapes, "Analyzer");
    let _ = run_with_request(&song, click(analyzer_btn));
    let (menu_out, _, _) = run_with_request(&song, vec![]);
    let reset_btn = editor::text_position(&menu_out.shapes, "Reset peaks");
    let (_, _, req) = run_with_request(&song, click(reset_btn));
    assert!(matches!(
        req,
        Some(Request::DeviceAction(ndms_effects::DeviceAction {
            id: 0,
            index: 0,
            ..
        }))
    ));

    // 2. Band 2 (index 1, Bell shape) shows "External ▾" when global external key (81) is on;
    // selecting "Self" turns off 81, sets band 2 (85) to Self (0), and sets all other 7 bands to Ext (1).
    let (frame0, _, _) = run_with_request(&song, vec![]);
    let band2_btn = editor::text_position(&frame0.shapes, "2  120");
    let _ = run_with_request(&song, click(band2_btn));
    let (frame1, _, _) = run_with_request(&song, vec![]);
    let ext_menu = editor::text_position(&frame1.shapes, "External ▾");
    let _ = run_with_request(&song, click(ext_menu));
    let (frame2, _, _) = run_with_request(&song, vec![]);
    let self_item = editor::text_position(&frame2.shapes, "Self");
    let (_, edits, _) = run_with_request(&song, click(self_item));
    song.apply(song.stamp(), &edits).unwrap();

    let after = song.document().manifest().clone();
    let p = after["tracks"][0]["devices"][0]["params"]
        .as_array()
        .unwrap();
    assert_eq!(
        p[81].as_f64().unwrap(),
        0.0,
        "global external key must turn off"
    );
    assert_eq!(p[85].as_f64().unwrap(), 0.0, "selected band 2 must be Self");
    for other in [0usize, 2, 3, 4, 5, 6, 7] {
        assert_eq!(
            p[84 + other].as_f64().unwrap(),
            1.0,
            "other band {} must move to External",
            other + 1
        );
    }

    // Save / reload + single-step Undo / Redo.
    let reloaded = reopen(&song);
    assert_eq!(
        reloaded.document().manifest()["tracks"][0]["devices"][0]["params"],
        after["tracks"][0]["devices"][0]["params"]
    );
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), after);
}

mod graph;
mod menu;
mod speed;

/// DynamicEqDeviceBody.cs:77 and 331-344.
#[test]
fn f1433_a_band_leaves_the_global_key_without_taking_the_others_along() {
    use crate::devices_editor::effect_panel::tests::click_scope;

    let ctx = editor::test_context();
    let mut song = session(13);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 81,
            value: 1.0,
        }],
    )
    .unwrap();
    let keyed = song.document().manifest().clone();
    let params = |song: &ProjectSession| {
        song.document().manifest()["tracks"][0]["devices"][0]["params"].clone()
    };
    let choose = |song: &ProjectSession, from, to| {
        let draw = |ui: &mut Ui, panel: &mut Panel<'_>| controls::band_key_menu(ui, panel, 2);
        let (edits, request) = click_scope(&ctx, song, &[], draw, from);
        assert!(edits.is_empty() && request.is_none());
        click_scope(&ctx, song, &[], draw, to).0
    };
    let edits = choose(&song, "External ▾", "Self");
    song.apply(song.stamp(), &edits).unwrap();
    let own = params(&song);
    assert_eq!(own[81], 0.0);
    for band in 0..8 {
        assert_eq!(own[84 + band], f64::from(u8::from(band != 2)), "{band}");
    }
    let edits = choose(&song, "Self ▾", "External");
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(changed(&edits, 86), 1.0);
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), keyed);
}

/// EqBottomDock.cs:639-642.
#[test]
fn f1330_f1433_both_equalizers_reset_their_peaks() {
    for kind in [0, 13] {
        let ctx = editor::test_context();
        let song = session(kind);
        let mut effect =
            Effect::prepare(&serde_json::json!({"builtinKind":kind}), 48_000, 512).unwrap();
        let observer = effect.enable_observation().unwrap();
        let draw = |events| {
            crate::devices_editor::effect_panel::tests::frame_with_request(
                &ctx,
                &song,
                events,
                700.0,
                Some((48_000.0, &observer)),
            )
        };
        let at = editor::text_position(&draw(vec![]).0.shapes, "Reset");
        let (_, edits, request) = draw(click(at));
        assert!(edits.is_empty());
        let Some(crate::devices_editor::effect_panel::Request::DeviceAction(action)) = request
        else {
            panic!("missing reset on {kind}");
        };
        assert_eq!((action.id, action.index), (0, 0));
        assert!(ndms_effects::accepts_live_action(kind, action));
    }
}
