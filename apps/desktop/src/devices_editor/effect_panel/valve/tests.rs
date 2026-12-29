// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, Key, Modifiers, Pos2, RawInput};
use ndms_effects::{EFFECT_SCOPE_CAPACITY, ProcessContext};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::super::{
    Card,
    tests::{button, drag, frame, frame_with_live, plot, session},
};
use super::*;
use crate::devices_editor::{parameters::parameters, tests as editor};

pub(in crate::devices_editor::effect_panel) fn select(
    ctx: &Context,
    song: &ProjectSession,
    output: &FullOutput,
    label: &str,
) {
    let pos = editor::text_position(&output.shapes, label);
    assert!(
        frame(
            ctx,
            song,
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false)
            ],
        )
        .1
        .is_empty()
    );
}

pub(in crate::devices_editor::effect_panel) fn live_scope(
    kind: u32,
    changes: &[(u32, f32)],
) -> Vec<f32> {
    let mut effect = Effect::prepare(&json!({"builtinKind": kind}), 48_000, 256).unwrap();
    for &(index, value) in changes {
        effect.set_parameter(index, value);
    }
    let observer = effect.enable_observation().unwrap();
    for block in 0..50 {
        let start = block * 256;
        let mut frames: [[f32; 2]; 256] = std::array::from_fn(|i| {
            let angle = (start + i as u64) as f32 * std::f32::consts::TAU * 440.0 / 48_000.0;
            [angle.sin() * 0.9; 2]
        });
        effect.process(
            &mut frames,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    let mut scope = vec![0.0; EFFECT_SCOPE_CAPACITY];
    let len = observer.read_scope(&mut scope);
    scope.truncate(len);
    scope
}

pub(in crate::devices_editor::effect_panel) fn narrow(
    kind: u32,
    scope: &[f32],
    tab: usize,
    draw: fn(&mut Ui, &mut Panel<'_>),
) -> FullOutput {
    let ctx = editor::test_context();
    let song = session(kind);
    let track = song.track_id(0).unwrap();
    let value = &song.document().manifest()["tracks"][0]["devices"][0];
    let stage = DeviceKind::Audio;
    let card = Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(144.0, 460.0))),
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                ui.data_mut(|data| data.insert_temp(ui.id().with("graph-tabs"), tab));
                let mut commands = Vec::new();
                draw(
                    ui,
                    &mut Panel {
                        audition: crate::devices_editor::effect_panel::preview::Audition::insert(
                            &song, card.id,
                        ),
                        ctx: ui.ctx().clone(),
                        card,
                        stamp: song.stamp(),
                        params: &params,
                        info: ndms_effects::builtin_parameters(kind).unwrap(),
                        commands: &mut commands,
                        rate: 48_000.0,
                        scope,
                        session: &song,
                        lfo: None,
                        observer: None,
                        request: None,
                    },
                );
                assert!(commands.is_empty());
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    )
}

#[test]
fn valve_graphs_drag_tone_and_mic_with_one_undo_and_reject_stale_release() {
    let ctx = editor::test_context();
    let mut song = session(6);
    let original = song.document().manifest().clone();
    let first = frame(&ctx, &song, vec![]).0;
    let rect = plot(&first);
    editor::text_position(&first.shapes, "Middle 5.0 · 650 Hz");
    let start = rect.center();
    let end = start + egui::vec2(rect.width() * 0.25, -rect.height() * 0.25);
    let tone = drag(&ctx, &song, start, end);
    assert!(
        matches!(&tone[..], [
        Command::SetDeviceParameter { index: 14, value: freq, .. },
        Command::SetDeviceParameter { index: 3, value: middle, .. },
    ] if (*freq - 0.6619).abs() < 0.0001 && (*middle - 6.5).abs() < 0.0001),
        "{tone:?}"
    );
    song.apply(song.stamp(), &tone).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &first, "Cab");
    let rect = plot(&frame(&ctx, &song, vec![]).0);
    let start = rect.center();
    let end = start + egui::vec2(rect.width() * 0.5, rect.height() * 0.25);
    let mic = drag(&ctx, &song, start, end);
    assert!(
        matches!(&mic[..], [
        Command::SetDeviceParameter { index: 11, value: axis, .. },
        Command::SetDeviceParameter { index: 15, value: distance, .. },
    ] if (*axis - 0.30).abs() < 0.0001 && (*distance - 0.6232).abs() < 0.0001),
        "{mic:?}"
    );

    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    song.apply(song.stamp(), &mic).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    let changed = frame(&ctx, &song, vec![]).0;
    editor::text_position(&changed.shapes, "8.3 cm · 30% off-axis");
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    select(&ctx, &song, &first, "Harmonics");
    let rect = plot(&frame(&ctx, &song, vec![]).0);
    let gain = drag(
        &ctx,
        &song,
        rect.center(),
        rect.center() - egui::vec2(0.0, rect.height() / 4.0),
    );
    assert!(
        matches!(&gain[..], [Command::SetDeviceParameter { index: 1, value, .. }] if (*value - 4.5).abs() < 0.0001),
        "{gain:?}"
    );
}

#[test]
fn valve_observer_matches_reference_and_rejects_truncated_response() {
    let centered = live_scope(6, &[(15, 5.0_f32.log(30.0))]);
    let moved = live_scope(6, &[(11, 1.0), (15, 1.0)]);
    let ([lo, hi], at, on_axis) = response_samples(&centered, CAB.offset).unwrap();
    let t = octave_fraction(4000.0, [lo, hi]);
    assert!((interpolate(at, t) - interpolate(on_axis, t)).abs() < 0.01);
    let (_, at, on_axis) = response_samples(&moved, CAB.offset).unwrap();
    assert!(interpolate(at, t) < interpolate(on_axis, t) - 6.0);

    let tone = narrow(6, &moved, 0, show);
    editor::text_position(&tone.shapes, &format!("Aliasing {:.0} dBc", moved[15]));
    let amp = narrow(6, &moved[..RESPONSE_START + 1], 1, show);
    editor::text_position(&amp.shapes, "Response unavailable");
    let harmonics = narrow(6, &moved, 2, show);
    editor::text_position(
        &harmonics.shapes,
        &format!(
            "THD {:.1}% · aliasing {:.0} dBc",
            moved[4] * 100.0,
            moved[15]
        ),
    );
    editor::text_position(&harmonics.shapes, "Model · probe -0.9 dBFS");
    let missing = narrow(6, &moved[..11], 2, show);
    editor::text_position(&missing.shapes, "Harmonics and aliasing unavailable");
}

#[test]
fn oversampling_steps_commit_one_edit_and_survive_reopen_at_narrow_width() {
    let folder = tempfile::tempdir().unwrap();
    for (kind, index, other_tab) in [(6, 13, "Cab"), (8, 10, "Wear"), (17, 26, "Stage 2")] {
        let mut song = session(kind);
        let ctx = editor::test_context();
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let render =
            |song: &ProjectSession, events| frame_with_live(&ctx, song, events, 144.0, None);
        let key_event = |key, pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let key = |key| vec![key_event(key, true), key_event(key, false)];
        let click = |song: &ProjectSession, label: &str| {
            let (out, _) = render(song, vec![]);
            let at = editor::text_position(&out.shapes, label);
            render(
                song,
                vec![Event::PointerMoved(at), button(at, true), button(at, false)],
            )
            .1
        };
        assert!(click(&song, "Off").is_empty());
        for (step, label) in [(1, "2×"), (2, "4×"), (3, "8×")] {
            let before = song.document().manifest().clone();
            let edits = if step == 2 {
                let reached = (0..12).any(|_| {
                    let (out, edits) = render(&song, key(Key::Tab));
                    assert!(edits.is_empty());
                    out.platform_output.events.iter().any(|event| {
                        matches!(event, egui::output::OutputEvent::FocusGained(info)
                            if info.label.as_deref() == Some(label))
                    })
                });
                assert!(
                    reached,
                    "device kind {kind}, keyboard could not focus {label}"
                );
                render(&song, key(Key::Enter)).1
            } else {
                click(&song, label)
            };
            let expected = step as f64 / 3.0;
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter {device: target, index: param, value}]
                    if *target == device && *param == index && (*value - expected).abs() < 1e-7),
                "device kind {kind}, mode {label}: {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
            let after = song.document().manifest().clone();
            assert_eq!(after["tracks"][0]["devices"][0]["params"][index], expected);
            assert!(click(&song, label).is_empty());
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), before);
            song.redo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), after);
        }
        assert!(click(&song, other_tab).is_empty());
        let (out, _) = render(&song, vec![]);
        assert_eq!(
            editor::find_text_position(&out.shapes, "8×").is_some(),
            kind == 17
        );

        let path = folder.path().join(format!("oversampling-{kind}.nota"));
        ndms_storage::save_as(song.document(), &path).unwrap();
        let mut reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["devices"][0]["params"][index],
            1.0
        );
        let fresh = editor::test_context();
        let off = |events| frame_with_live(&fresh, &reopened, events, 144.0, None);
        let (out, _) = off(vec![]);
        let at = editor::text_position(&out.shapes, "Off");
        let edits = off(vec![
            Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ])
        .1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index: param, value: 0.0, ..}]
            if *param == index)
        );
        reopened.apply(reopened.stamp(), &edits).unwrap();
        assert_eq!(
            reopened.document().manifest()["tracks"][0]["devices"][0]["params"][index],
            0.0
        );
    }
}

#[test]
fn valve_and_vintage_oversampling_reduce_folded_harmonics() {
    type DriveCase = (u32, u32, &'static [(u32, f32)]);
    let cases: [DriveCase; 2] = [
        (6, 13, &[(0, 5.0), (1, 9.0), (8, 0.0)]),
        (
            8,
            10,
            &[(1, 0.9), (3, 0.0), (4, 0.0), (5, 0.0), (6, 0.0), (7, 0.0)],
        ),
    ];
    let phase = |hz: f64, sample: usize| std::f64::consts::TAU * hz * sample as f64 / 48_000.0;
    for (kind, index, controls) in cases {
        let ratios: [f64; 4] = std::array::from_fn(|step| {
            let mut effect = Effect::prepare(&json!({"builtinKind": kind}), 48_000, 256).unwrap();
            for &(index, value) in controls {
                effect.set_parameter(index, value);
            }
            effect.set_parameter(index, step as f32 / 3.0);
            let mut tail = Vec::with_capacity(2048);
            for block in 0..16 {
                let start = block * 256;
                let mut frames: [[f32; 2]; 256] =
                    std::array::from_fn(|i| [0.65 * phase(15_000.0, start + i).sin() as f32; 2]);
                effect.process(
                    &mut frames,
                    ProcessContext {
                        start_frame: start as u64,
                        beat: start as f64 / 24_000.0,
                        bpm: 120.0,
                        playing: true,
                        beats_per_bar: 4.0,
                        sidechain: None,
                    },
                );
                if block >= 8 {
                    tail.extend(frames.map(|frame| frame[0]));
                }
            }
            let power = |hz| {
                let [s, c] = tail.iter().enumerate().fold([0.0, 0.0], |[s, c], (i, &x)| {
                    let (sin, cos) = phase(hz, i).sin_cos();
                    [s + f64::from(x) * sin, c + f64::from(x) * cos]
                });
                s * s + c * c
            };
            let fundamental = power(15_000.0);
            assert!(fundamental.is_finite() && fundamental > 1.0);
            [3_000.0, 9_000.0, 21_000.0]
                .into_iter()
                .map(power)
                .sum::<f64>()
                / fundamental
        });
        eprintln!(
            "Effect {kind}, folded bands / fundamental (dB): {:?}",
            ratios.map(|ratio| 10.0 * ratio.log10())
        );
        assert!(ratios.iter().all(|ratio| ratio.is_finite() && *ratio > 0.0));
        assert!(
            ratios.windows(2).all(|pair| pair[1] < pair[0]),
            "device kind {kind}: {ratios:?}"
        );
    }
}

#[test]
fn valve_large_tabs_set_model_tone_cabinet_and_restore_the_last_gate() {
    use super::super::tests::{check_sound_edit, expect_parameter, press, type_value};
    let ctx = editor::test_context();
    let mut song = session(6);
    let click = |song: &ProjectSession, label: &str| press(&ctx, song, label);
    for (label, index) in [("Bright", 21), ("Deep", 22)] {
        expect_parameter(&click(&song, label), index, 1.);
    }
    expect_parameter(&type_value(&ctx, &song, "Output dB", "-6 dB"), 6, 2.5);
    assert!(click(&song, "Blues").is_empty());
    let model = click(&song, "Heavy");
    expect_parameter(&model, 0, 5.);
    check_sound_edit(&mut song, &model);
    assert!(click(&song, "Cab").is_empty());
    assert!(click(&song, "Match").is_empty());
    let cab = click(&song, "4×12 Closed");
    expect_parameter(&cab, 9, 3.);
    check_sound_edit(&mut song, &cab);
    for (label, index, value) in [
        ("Cabinet sim", 8, 0.),
        ("Cond", 10, 1.),
        ("Ribbon", 10, 2.),
        ("Edge", 16, 1.),
    ] {
        expect_parameter(&click(&song, label), index, value);
    }
    for (label, text, index, expected) in [
        ("Mic Distance", "10 cm", 15, 10_f64.ln() / 30_f64.ln()),
        ("Low Cut", "100 Hz", 17, 5_f64.ln() / 15_f64.ln()),
        ("High Cut", "5 kHz", 18, 2.5_f64.log10()),
    ] {
        expect_parameter(&type_value(&ctx, &song, label, text), index, expected);
    }
    assert!(click(&song, "Harmonics").is_empty());
    expect_parameter(&click(&song, "Even only"), 19, 1.);
    expect_parameter(&click(&song, "Auto-compensation"), 20, 1.);
    expect_parameter(&click(&song, "Noise gate"), 12, 0.3);
    let level = type_value(&ctx, &song, "Gate", "-42 dB");
    expect_parameter(&level, 12, 0.6);
    song.apply(song.stamp(), &level).unwrap();
    let off = click(&song, "Noise gate");
    expect_parameter(&off, 12, 0.);
    song.apply(song.stamp(), &off).unwrap();
    expect_parameter(&click(&song, "Noise gate"), 12, 0.6);
}
