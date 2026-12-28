// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_effects::{Effect, EffectObserver, ProcessContext, Sidechain};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::*;
use crate::devices_editor::effect_panel::tests::{button, drag, frame, plot, session};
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
                        );
                    }
                    Scope::Partial(samples) => show(
                        ui,
                        &mut Panel {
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
