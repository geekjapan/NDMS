// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    CentralPanel, Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Shape,
};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};

use super::*;
use crate::devices_editor::{parameters::parameters, tests as editor};

mod authoring;
mod menu;

pub(in crate::devices_editor) fn session(kind: u32) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":kind}]}]
            }))
            .unwrap(),
    )
}

pub(in crate::devices_editor) fn reopen(song: &ProjectSession) -> ProjectSession {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("effect.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    ProjectSession::new(ProjectDocument::open(&path).unwrap())
}

pub(super) fn press(ctx: &Context, song: &ProjectSession, label: &str) -> Vec<Command> {
    let (out, commands) = frame(ctx, song, vec![]);
    assert!(commands.is_empty());
    let at = editor::text_position(&out.shapes, label);
    frame(
        ctx,
        song,
        click(at, PointerButton::Primary, Modifiers::NONE),
    )
    .1
}

pub(super) fn type_value(
    ctx: &Context,
    song: &ProjectSession,
    label: &str,
    text: &str,
) -> Vec<Command> {
    ctx.enable_accesskit();
    let draw = |events| frame_in_viewport(ctx, song, events, egui::vec2(330., 1024.), None);
    let output = draw(vec![]).0;
    let bounds = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.label() == Some(label) && node.supports_action(egui::accesskit::Action::SetValue)
        })
        .unwrap_or_else(|| panic!("missing field {label}"))
        .1
        .bounds()
        .unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    assert!(
        draw(click(pos, PointerButton::Primary, Modifiers::NONE))
            .1
            .is_empty()
    );
    draw(vec![]);
    assert!(ctx.wants_keyboard_input(), "{label} at {pos}");
    assert!(draw(vec![Event::Text(text.into())]).1.is_empty());
    draw(key(egui::Key::Enter, Modifiers::NONE)).1
}

pub(super) fn expect_parameter(edits: &[Command], param: usize, expected: f64) {
    assert!(
        matches!(edits, [Command::SetDeviceParameter{index,value,..}]
            if *index == param && (*value-expected).abs()<1e-6),
        "expected parameter {param} = {expected}, got {edits:?}"
    );
}

pub(super) fn check_sound_edit(song: &mut ProjectSession, edits: &[Command]) {
    fn render(song: &ProjectSession) -> Vec<ndms_effects::Frame> {
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = ndms_effects::Effect::prepare(value, 48_000, 128).unwrap();
        let mut audio: Vec<_> = (0..8192)
            .map(|i| {
                let phase = std::f64::consts::TAU * i as f64 / 48_000.0;
                [(0.37 * (phase * 442.).sin() + 0.18 * (phase * 1973.).sin()) as f32; 2]
            })
            .collect();
        for (block, frames) in audio.chunks_mut(128).enumerate() {
            effect.process(
                frames,
                ndms_effects::ProcessContext {
                    start_frame: (block * 128) as u64,
                    beat: (block * 128) as f64 / 24_000.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }
        assert!(audio.iter().flatten().all(|v| v.is_finite()));
        assert!(audio.iter().flatten().any(|v| v.abs() > 1e-4));
        audio
    }

    let before = song.document().manifest().clone();
    let dry = render(song);
    song.apply(song.stamp(), edits).unwrap();
    let after = song.document().manifest().clone();
    let wet = render(song);
    let delta = dry
        .iter()
        .flatten()
        .zip(wet.iter().flatten())
        .map(|(x, y)| (x - y).abs())
        .fold(0.0_f32, f32::max);
    eprintln!(
        "effect {} edits {edits:?} peak difference {delta}",
        after["tracks"][0]["devices"][0]["builtinKind"]
    );
    assert!(delta > 1e-4);
    let saved = reopen(song);
    assert_eq!(
        saved.document().manifest()["tracks"][0]["devices"][0],
        after["tracks"][0]["devices"][0]
    );
    assert_eq!(render(&saved), wet);
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), before);
    assert_eq!(render(song), dry);
    song.redo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), after);
    assert_eq!(render(song), wet);
}

pub(super) fn frame(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
) -> (FullOutput, Vec<Command>) {
    frame_with_live(ctx, session, events, 330.0, None)
}

pub(super) fn frame_with_live(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    width: f32,
    live: Option<(f64, &EffectObserver)>,
) -> (FullOutput, Vec<Command>) {
    let (output, commands, _) = frame_with_request(ctx, session, events, width, live);
    (output, commands)
}

pub(super) fn frame_with_request(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    width: f32,
    live: Option<(f64, &EffectObserver)>,
) -> (FullOutput, Vec<Command>, Option<Request>) {
    frame_in_viewport(ctx, session, events, egui::vec2(width, 640.0), live)
}

pub(super) fn frame_in_viewport(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    size: egui::Vec2,
    live: Option<(f64, &EffectObserver)>,
) -> (FullOutput, Vec<Command>, Option<Request>) {
    let mut request = None;
    let mut commands = Vec::new();
    let track = session.track_id(0).unwrap();
    let value = &session.document().manifest()["tracks"][0]["devices"][0];
    let stage = DeviceKind::Audio;
    let card = Card {
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(ctx.input(|input| input.time) + 0.1),
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            CentralPanel::default().show(ctx, |ui| {
                request = show(ui, card, session, &params, &mut commands, live, None);
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    );
    (output, commands, request)
}

pub(super) fn plot(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == crate::theme::color(WELL) => Some(r.rect),
            _ => None,
        })
        .expect("effect graph")
}

pub(in crate::devices_editor) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

pub(in crate::devices_editor) fn key(key: egui::Key, modifiers: egui::Modifiers) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .collect()
}

pub(in crate::devices_editor) fn click(
    pos: egui::Pos2,
    button: egui::PointerButton,
    modifiers: egui::Modifiers,
) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    }));
    events
}

pub(super) fn drag(
    ctx: &Context,
    session: &ProjectSession,
    start: Pos2,
    end: Pos2,
) -> Vec<Command> {
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
    ] {
        let (_, edits) = frame(ctx, session, events);
        assert!(edits.is_empty(), "{edits:?}");
    }
    frame(ctx, session, vec![button(end, false)]).1
}

#[test]
fn f1898_light_crush_dial_follows_the_accent_through_drag_undo_and_reopen() {
    use crate::theme::{self, Accent, Appearance, ColorMode};
    let ctx = editor::test_context();
    let mut song = session(12);
    let original = song.document().manifest().clone();
    let appearance = Appearance {
        color_mode: ColorMode::Light,
        accent: Accent::Violet,
        ..Default::default()
    };
    theme::apply_appearance(&ctx, false, appearance);
    let first = frame(&ctx, &song, vec![]).0;
    let title = editor::text_position(&first.shapes, "Bits");
    let field = editor::text_position(&first.shapes, "13.7 bit");
    let knob = title.lerp(field, 0.5);
    let accent = ctx.style().visuals.selection.stroke.color;
    let live = |frame: &FullOutput| {
        frame.shapes.iter().any(|s| {
            matches!(&s.shape, Shape::Path(path)
                if path.stroke.width == 2.5 && path.stroke.color == egui::epaint::ColorMode::Solid(accent)
                    && path.visual_bounding_rect().expand(16.).contains(knob))
        })
    };
    assert!(live(&first)); // Knob.cs:287-288
    assert!(live(&frame(&ctx, &song, vec![Event::PointerMoved(knob)]).0));
    frame(&ctx, &song, vec![button(knob, true)]);
    let end = knob - egui::vec2(0., 35.);
    let (dragging, commands) = frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    assert!(commands.is_empty());
    assert!(live(&dragging));
    let commands = frame(&ctx, &song, vec![button(end, false)]).1;
    assert_eq!(commands.len(), 1);
    song.apply(song.stamp(), &commands).unwrap();
    let edited = song.document().manifest().clone();
    assert_ne!(edited, original);
    theme::apply(&ctx, true);
    assert!(!live(&frame(&ctx, &song, vec![]).0));
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &edited);
    assert_eq!(
        reopen(&song).document().manifest()["tracks"],
        edited["tracks"]
    );
}

#[test]
fn crush_dial_and_spectrum_handle_support_unit_edits_and_stale_cancel() {
    let ctx = editor::test_context();
    let mut song = session(12);
    let render = |song: &ProjectSession, events| frame(&ctx, song, events);
    let open = |song: &ProjectSession, pos| {
        assert!(
            render(song, click(pos, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
        render(song, vec![]);
        assert!(ctx.wants_keyboard_input());
    };
    let first = render(&song, vec![]).0;
    let title = editor::text_position(&first.shapes, "Bits");
    let bit = editor::text_position(&first.shapes, "13.7 bit");
    let knob = title.lerp(bit, 0.5);
    let edits = drag(&ctx, &song, knob, knob - egui::vec2(0., 35.));
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter{index:0, value, ..}] if (*value-0.8).abs()<1e-6),
        "{edits:?}"
    );
    open(&song, knob);
    render(&song, vec![Event::Text("8 bit".into())]);
    song.apply(song.stamp(), &edits).unwrap();
    assert!(
        render(&song, key(egui::Key::Enter, Modifiers::NONE))
            .1
            .is_empty()
    );
    let spectrum = editor::text_position(&first.shapes, "Spectrum");
    render(
        &song,
        click(spectrum, PointerButton::Primary, Modifiers::NONE),
    );
    let view = render(&song, vec![]).0;
    let bounds = plot(&view).shrink(5.0);
    let filter = egui::pos2(
        egui::lerp(bounds.x_range(), fraction(200.0 * 100f64.powf(0.85)) as f32),
        bounds.center().y,
    );
    open(&song, filter);
    render(&song, vec![Event::Text("2 kHz".into())]);
    let edits = render(&song, key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index:6, value,.. }] if (*value-0.5).abs()<1e-6),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    editor::text_position(&render(&song, vec![]).0.shapes, "Post filter 2000 Hz");
    let transfer = editor::text_position(&view.shapes, "Transfer");
    render(
        &song,
        click(transfer, PointerButton::Primary, Modifiers::NONE),
    );
    open(&song, plot(&render(&song, vec![]).0).center());
    render(&song, vec![Event::Text("6 dB".into())]);
    let edits = render(&song, key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index:10, value,.. }] if (*value-0.5).abs()<1e-6),
        "{edits:?}"
    );
}

#[test]
fn crush_graph_types_bits_and_rate_in_two_steps_with_save_and_redo() {
    let ctx = editor::test_context();
    let mut song = session(12);
    let before = song.document().manifest().clone();
    let at = plot(&frame(&ctx, &song, vec![]).0).center();
    assert!(
        frame(
            &ctx,
            &song,
            click(at, PointerButton::Primary, Modifiers::ALT)
        )
        .1
        .is_empty()
    );
    for (text, index, expected, end) in [
        ("12 bit", 0, 11.0 / 23.0, egui::Key::Tab),
        ("8 kHz", 1, 16f64.ln() / 42.336f64.ln(), egui::Key::Enter),
    ] {
        frame(&ctx, &song, vec![]);
        assert!(ctx.wants_keyboard_input(), "{text}");
        frame(&ctx, &song, vec![Event::Text(text.into())]);
        let edits = frame(&ctx, &song, key(end, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index: actual,value,..}]
            if *actual == index && (*value-expected).abs() < 1e-6),
            "{text} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    song.redo(song.stamp()).unwrap();
    let reopened = reopen(&song);
    editor::text_position(
        &frame(&ctx, &reopened, vec![]).0.shapes,
        "12.0 bit · 8000 Hz · 5.5 samples/hold",
    );
}

#[test]
fn auto_shift_shows_controls_for_the_selected_view() {
    let ctx = editor::test_context();
    let song = session(10);
    let labels = |song: &ProjectSession, expected: &[&str], next: &str| {
        let output = frame(&ctx, song, vec![]).0;
        for label in expected {
            editor::text_position(&output.shapes, label);
        }
        let at = editor::text_position(&output.shapes, next);
        frame(
            &ctx,
            song,
            click(at, PointerButton::Primary, Modifiers::NONE),
        )
        .1
    };
    assert!(
        labels(
            &song,
            &["Amount", "Speed", "Human", "Shift", "Formant"],
            "Scale"
        )
        .is_empty()
    );
    assert!(labels(&song, &["Fine", "Range", "Dry/Wet"], "MIDI").is_empty());
    assert!(labels(&song, &["Note target", "Glide", "Bend"], "Trace").is_empty());
    let (wide, _) = frame_with_live(&ctx, &song, vec![], 700., None);
    assert!(editor::text_position(&wide.shapes, "Low").x > plot(&wide).right());
}

#[test]
fn auto_shift_and_shifter_midi_dials_use_their_own_glide_and_bend_scales() {
    for (kind, glide, expected, bend, amount) in [
        (10, "320 ms", 64f64.ln() / 160f64.ln(), "3.5 st", 3.5 / 6.),
        (30, "0.5 s", 0.5, "17 st", 17. / 24.),
    ] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let find = |song: &ProjectSession, text| {
            editor::text_position(&frame(&ctx, song, vec![]).0.shapes, text)
        };
        let midi = find(&song, "MIDI");
        frame(
            &ctx,
            &song,
            click(midi, PointerButton::Primary, Modifiers::NONE),
        );
        if kind == 30 {
            let control = find(&song, "MIDI control");
            let edits = frame(
                &ctx,
                &song,
                click(control, PointerButton::Primary, Modifiers::NONE),
            )
            .1;
            song.apply(song.stamp(), &edits).unwrap();
        }
        let initial = song.document().manifest().clone();
        let at = find(&song, "Glide") + egui::vec2(0., 24.);
        frame(
            &ctx,
            &song,
            click(at, PointerButton::Primary, Modifiers::ALT),
        );
        let first = if kind == 10 { 33 } else { 34 };
        for (input, target, raw, end) in [
            (glide, first, expected, egui::Key::Tab),
            (bend, first + 1, amount, egui::Key::Enter),
        ] {
            frame(&ctx, &song, vec![]);
            assert!(ctx.wants_keyboard_input(), "{kind} {input}");
            frame(&ctx, &song, vec![Event::Text(input.into())]);
            let edits = frame(&ctx, &song, key(end, Modifiers::NONE)).1;
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter {index, value, ..}]
                if *index == target && (*value - raw).abs() < 1e-6),
                "{kind} {input} {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
        }
        song.undo(song.stamp()).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), initial);
        song.redo(song.stamp()).unwrap();
        song.redo(song.stamp()).unwrap();
        let reopened = reopen(&song);
        let tab = find(&reopened, "MIDI");
        frame(
            &ctx,
            &reopened,
            click(tab, PointerButton::Primary, Modifiers::NONE),
        );
        find(&reopened, bend);
        find(&reopened, if kind == 10 { "320.0 ms" } else { "500.00 ms" });
    }
}

#[test]
fn shifter_lfo_types_duty_phase_and_switches_rate_and_amount_with_mode() {
    let ctx = editor::test_context();
    let mut song = session(30);
    let render = |song: &ProjectSession, events| frame(&ctx, song, events);
    let at =
        |song: &ProjectSession, label| editor::text_position(&render(song, vec![]).0.shapes, label);
    let edit = |song: &mut ProjectSession, text: &str, index, expected: f64, end| {
        render(song, vec![]);
        assert!(ctx.wants_keyboard_input(), "{text}");
        assert!(render(song, vec![Event::Text(text.into())]).1.is_empty());
        let edits = render(song, key(end, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index: actual,value,..}]
            if *actual == index && (*value-expected).abs() < 1e-6),
            "{text} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    };
    let start = |song: &ProjectSession, label| {
        let pos = at(song, label);
        assert!(
            render(song, click(pos, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
    };
    let press = |song: &mut ProjectSession, label| {
        let pos = at(song, label);
        let edits = render(song, click(pos, PointerButton::Primary, Modifiers::NONE)).1;
        song.apply(song.stamp(), &edits).unwrap();
    };
    start(&song, "0%");
    edit(&mut song, "−50%", 19, 0.25, egui::Key::Tab);
    edit(&mut song, "90°", 21, 0.25, egui::Key::Enter);
    start(&song, "0.63 Hz");
    edit(
        &mut song,
        "2 Hz",
        15,
        200f64.ln() / 4000f64.ln(),
        egui::Key::Tab,
    );
    edit(&mut song, "6 st", 17, 0.25, egui::Key::Enter);
    press(&mut song, "Sync");
    start(&song, "1/4");
    edit(&mut song, "1/8T", 16, 0.25, egui::Key::Enter);
    start(&song, "0°");
    edit(&mut song, "270°", 24, 0.75, egui::Key::Enter);
    press(&mut song, "Freq");
    start(&song, "0 Hz");
    edit(&mut song, "2.5 kHz", 18, 0.5, egui::Key::Enter);
    song.undo(song.stamp()).unwrap();
    at(&song, "0 Hz");
    song.redo(song.stamp()).unwrap();
    at(&song, "2500 Hz");
    let reopened = reopen(&song);
    for label in ["-50%", "90°", "1/8T", "270°", "2500 Hz"] {
        at(&reopened, label);
    }
}

#[test]
fn shifter_uses_spin_then_hold_width_and_skips_inactive_controls() {
    let ctx = editor::test_context();
    let mut song = session(30);
    let render = |song: &ProjectSession, events| frame(&ctx, song, events);
    let find =
        |song: &ProjectSession, label| editor::text_position(&render(song, vec![]).0.shapes, label);
    let press = |song: &ProjectSession, label| {
        let at = find(song, label);
        render(song, click(at, PointerButton::Primary, Modifiers::NONE)).1
    };
    let select = press(&song, "Spin");
    song.apply(song.stamp(), &select).unwrap();
    let spin = find(&song, "5%");
    render(&song, click(spin, PointerButton::Primary, Modifiers::ALT));
    render(&song, vec![]);
    render(&song, vec![Event::Text("25%".into())]);
    let edits = render(&song, key(egui::Key::Tab, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter{index:22,value,..}] if (*value-0.5).abs()<1e-7),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    render(&song, vec![]);
    render(&song, vec![Event::Text("1 Hz".into())]);
    let edits = render(&song, key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 15, .. }]),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    assert!(press(&song, "Sine").is_empty());
    render(&song, vec![]);
    let hold = press(&song, "Hold");
    song.apply(song.stamp(), &hold).unwrap();
    find(&song, "Width");
    let graph = plot(&render(&song, vec![]).0);
    let edits = drag(
        &ctx,
        &song,
        graph.center(),
        graph.center() + egui::vec2(30., 25.),
    );
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter{index:23,value,..}] if (*value-0.25).abs()<1e-7),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    find(&song, "Width 25%");
    song.undo(song.stamp()).unwrap();
    find(&song, "Width 50%");
}

#[test]
fn crush_and_shifter_general_fields_type_units_tab_and_preserve_raw_values() {
    use crate::devices_editor::{Chain, parameters::parameter_groups};
    use crate::settings::Language;
    for (kind, label, inputs) in [
        (
            12,
            "13.7 bit",
            [
                ("8 bit", 0, 7.0 / 23.0),
                ("4 kHz", 1, 8.0_f64.ln() / 42.336_f64.ln()),
            ],
        ),
        (30, "0 st", [("−12 st", 1, 0.25), ("25 ct", 2, 0.625)]),
    ] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let track = song.track_id(0).unwrap();
        let stage = DeviceKind::Audio;
        let device = song.device_id(track, stage, 0).unwrap();
        let before = song.document().manifest().clone();
        let render = |song: &ProjectSession, events| {
            let tracks = song.document().manifest()["tracks"].as_array().unwrap();
            let value = &tracks[0]["devices"][0];
            let params = parameters(stage, value, None).unwrap();
            let card = Card {
                id: device,
                stage,
                slot: 0,
                value,
            };
            let chain = Chain {
                session: song,
                track,
                tracks,
                node: &tracks[0],
                len: 1,
                language: Language::English,
            };
            let mut edits = vec![];
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(220.0, 645.0))),
                    time: Some(ctx.input(|i| i.time) + 0.1),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    edits.clear();
                    CentralPanel::default().show(ctx, |ui| {
                        parameter_groups(
                            ui,
                            &params,
                            Some((card, chain, &[0, 1, 2])),
                            Some(super::preview::Audition::insert(chain.session, card.id)),
                            |index, value| {
                                edits.push(Command::SetDeviceParameter {
                                    device,
                                    index,
                                    value,
                                });
                            },
                        );
                        assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                    });
                },
            );
            (output, edits)
        };
        let first = render(&song, vec![]).0;
        let at = editor::text_position(&first.shapes, label);
        render(&song, click(at, PointerButton::Primary, Modifiers::ALT));
        for (text, index, expected) in inputs {
            render(&song, vec![]);
            assert!(ctx.wants_keyboard_input(), "{text}");
            assert!(render(&song, vec![Event::Text(text.into())]).1.is_empty());
            let edits = render(&song, key(egui::Key::Tab, Modifiers::NONE)).1;
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter{index: actual,value,..}]
                if *actual == index && (*value-expected).abs() < 1e-6),
                "{text} {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
        }
        let after = song.document().manifest().clone();
        for _ in 0..2 {
            song.undo(song.stamp()).unwrap();
        }
        assert_eq!(song.document().manifest(), &before);
        for _ in 0..2 {
            song.redo(song.stamp()).unwrap();
        }
        assert_eq!(song.document().manifest(), &after);
        let label = if kind == 12 { "8.0 bit" } else { "-12 st" };
        let at = editor::text_position(&render(&song, vec![]).0.shapes, label);
        let single = || click(at, PointerButton::Primary, Modifiers::NONE);
        assert!(render(&song, single()).1.is_empty());
        let reset = render(&song, single()).1;
        let expected = if kind == 12 { 0.55 } else { 0.5 };
        assert!(
            matches!(&reset[..], [Command::SetDeviceParameter{index,value,..}]
            if *index == inputs[0].1 && (*value-expected).abs()<1e-6),
            "{kind}: {reset:?}"
        );
        song.apply(song.stamp(), &reset).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &after);
    }
}

#[test]
fn compressor_curve_and_key_drag_commit_once_and_reject_stale_graphs() {
    let ctx = editor::test_context();
    let mut song = session(1);
    let original = song.document().manifest().clone();
    let (first, _) = frame(&ctx, &song, vec![]);
    let rect = plot(&first);
    let start = rect.center();
    let end = start + egui::vec2(-(rect.width() - 8.0) / 4.0, -40.0);
    let edits = drag(&ctx, &song, start, end);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { index: 0, value: t, .. },
        Command::SetDeviceParameter { index: 1, value: r, .. }
    ] if (*t + 33.0).abs() < 0.001 && (*r - 6.0).abs() < 0.001),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), original);

    let side = editor::text_position(&first.shapes, "Sidechain");
    frame(
        &ctx,
        &song,
        vec![
            Event::PointerMoved(side),
            button(side, true),
            button(side, false),
        ],
    );
    let graph = plot(&frame(&ctx, &song, vec![]).0);
    let start = graph.left_center() + egui::vec2(6.0, 0.0);
    let end = egui::pos2(graph.left() + graph.width() / 3.0, graph.center().y - 50.0);
    let changes = drag(&ctx, &song, start, end);
    assert!(
        matches!(&changes[..], [
        Command::SetDeviceParameter { index: 13, value: hz, .. },
        Command::SetDeviceParameter { index: 18, value: q, .. }
    ] if (*hz - 200.0).abs() < 0.01 && (*q - std::f64::consts::SQRT_2).abs() < 0.001),
        "{changes:?}"
    );
    frame(
        &ctx,
        &song,
        vec![Event::PointerMoved(start), button(start, true)],
    );
    frame(&ctx, &song, vec![Event::PointerMoved(end)]);
    song.apply(song.stamp(), &changes).unwrap();
    assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
}

pub(super) fn scope_frame(
    ctx: &Context,
    song: &ProjectSession,
    scope: &[f32],
    width: f32,
    time: f64,
    events: Vec<Event>,
    draw: fn(&mut Ui, &mut Panel<'_>),
) -> (FullOutput, Vec<Command>, Option<Request>) {
    let track = song.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let value = &song.document().manifest()["tracks"][0]["devices"][0];
    let card = Card {
        id: song.device_id(track, stage, 0).unwrap(),
        stage,
        slot: 0,
        value,
    };
    let params = parameters(stage, value, None).unwrap();
    let info =
        ndms_effects::builtin_parameters(value["builtinKind"].as_u64().unwrap() as u32).unwrap();
    let mut commands = Vec::new();
    let mut request = None;
    let frame = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 640.0))),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                commands.clear();
                let mut panel = Panel {
                    audition: crate::devices_editor::effect_panel::preview::Audition::insert(
                        song, card.id,
                    ),
                    ctx: ui.ctx().clone(),
                    card,
                    stamp: song.stamp(),
                    params: &params,
                    info,
                    commands: &mut commands,
                    rate: 48_000.0,
                    scope,
                    lfo: None,
                    session: song,
                    observer: None,
                    request: None,
                };
                draw(ui, &mut panel);
                request = panel.request;
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
            });
        },
    );
    (frame, commands, request)
}

pub(super) fn click_scope(
    ctx: &Context,
    song: &ProjectSession,
    scope: &[f32],
    draw: fn(&mut Ui, &mut Panel<'_>),
    label: &str,
) -> (Vec<Command>, Option<Request>) {
    let frame = |events| {
        scope_frame(
            ctx,
            song,
            scope,
            248.0,
            ctx.input(|i| i.time) + 0.1,
            events,
            draw,
        )
    };
    let (idle, commands, request) = frame(vec![]);
    assert!(commands.is_empty() && request.is_none());
    let at = editor::text_position(&idle.shapes, label);
    let (_, commands, request) = frame(vec![
        Event::PointerMoved(at),
        button(at, true),
        button(at, false),
    ]);
    (commands, request)
}

#[test]
fn f1022_utility_field_records_intermediate_values_and_return_to_baseline() {
    use crate::{Action, Desktop, Workspace};

    let ctx = editor::test_context();
    let song = session(4);
    let before = song.document().manifest().clone();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(song.document().clone(), &ctx, false));
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;

    let gesture_frame = |app: &mut Desktop, beat, events| {
        app.playback.beat = beat;
        let song = &app.workspace.as_ref().unwrap().session;
        let stamp = song.stamp();
        app.publish_graph_recording(&ctx);
        let (output, commands) = frame(&ctx, song, events);
        app.record_parameter_drags(&ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
        }
        app.finish_parameter_pointer(&ctx);
        output
    };

    let rect = plot(&gesture_frame(&mut app, 1.0, vec![]));
    let center = rect.center();
    let moved = center + egui::vec2(rect.width() / 4.0, rect.height() / 4.0);
    let width_home = egui::pos2(moved.x, center.y);
    gesture_frame(
        &mut app,
        2.0,
        vec![Event::PointerMoved(center), button(center, true)],
    );
    gesture_frame(&mut app, 2.0, vec![Event::PointerMoved(moved)]);
    gesture_frame(&mut app, 3.0, vec![Event::PointerMoved(width_home)]);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    gesture_frame(&mut app, 5.0, vec![button(width_home, false)]);

    let song = &app.workspace.as_ref().unwrap().session;
    let lanes = song.document().manifest()["tracks"][0]["automation"]
        .as_array()
        .unwrap();
    assert_eq!(lanes.len(), 2);
    let points = |param| {
        lanes
            .iter()
            .find(|lane| lane["paramIndex"] == param)
            .unwrap()["points"]
            .as_array()
            .unwrap()
    };
    let width = points(2);
    assert_eq!(width.len(), 4);
    assert_eq!(width[0], serde_json::json!({"beat":2.0, "value":100.0}));
    assert_eq!(width[1]["beat"], 2.0);
    assert!((width[1]["value"].as_f64().unwrap() - 70.0).abs() < 1e-5);
    assert_eq!(width[2], serde_json::json!({"beat":3.0, "value":100.0}));
    assert_eq!(width[3], serde_json::json!({"beat":5.0, "value":100.0}));
    let balance = points(1);
    assert_eq!(balance[2]["beat"], 5.0);
    assert!((balance[2]["value"].as_f64().unwrap() - 0.3).abs() < 1e-5);
    app.dispatch(Action::Undo, &ctx);
    let song = &app.workspace.as_ref().unwrap().session;
    assert_eq!(song.document().manifest(), &before);
    assert!(!song.can_undo());

    gesture_frame(
        &mut app,
        6.0,
        vec![Event::PointerMoved(center), button(center, true)],
    );
    gesture_frame(&mut app, 6.0, vec![Event::PointerMoved(width_home)]);
    gesture_frame(
        &mut app,
        7.0,
        vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    gesture_frame(&mut app, 8.0, vec![Event::PointerMoved(moved)]);
    gesture_frame(&mut app, 9.0, vec![button(moved, false)]);
    let song = &app.workspace.as_ref().unwrap().session;
    assert_eq!(song.document().manifest(), &before);
    assert!(!song.can_undo());
}

#[test]
fn f2014_tab_crosses_graph_and_knob_rows_in_both_directions() {
    use egui::Key;
    let ctx = editor::test_context();
    let mut song = session(12);
    let initial = song.document().manifest().clone();
    let at = plot(&frame(&ctx, &song, vec![]).0).center();
    frame(
        &ctx,
        &song,
        click(at, PointerButton::Primary, Modifiers::ALT),
    );
    for (text, index, expected, mods) in [
        ("", 0, 0., Modifiers::SHIFT),
        ("-7 dB", 9, 5.0 / 24., Modifiers::NONE),
        ("11 bits", 0, 10. / 23., Modifiers::NONE),
        ("8 kHz", 1, 16_f64.ln() / 42.336_f64.ln(), Modifiers::NONE),
        ("8 bits", 0, 7. / 23., Modifiers::SHIFT),
        ("2 kHz", 1, 4_f64.ln() / 42.336_f64.ln(), Modifiers::NONE),
    ] {
        frame(&ctx, &song, vec![]);
        assert!(ctx.wants_keyboard_input(), "{text}");
        if !text.is_empty() {
            frame(&ctx, &song, vec![Event::Text(text.into())]);
        }
        let edits = frame(&ctx, &song, key(Key::Tab, mods)).1;
        if text.is_empty() {
            assert!(edits.is_empty());
        } else {
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
                "{text} {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
        }
    }
    frame(&ctx, &song, vec![]);
    frame(&ctx, &song, vec![Event::Text("15 bits".into())]);
    assert!(
        frame(&ctx, &song, key(Key::Escape, Modifiers::NONE))
            .1
            .is_empty()
    );
    assert!(frame(&ctx, &song, vec![]).1.is_empty());
    for _ in 0..5 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &initial);
}

#[test]
fn f2014_auto_filter_types_all_graphs_with_units_and_skips_closed_tabs() {
    use egui::Key;
    let ctx = editor::test_context();
    let mut song = session(7);
    let initial = song.document().manifest().clone();
    let draw = |song: &ProjectSession, events| frame(&ctx, song, events);
    for (label, entries) in [
        (
            "Filter",
            &[("1.2 kHz", 0, 40f64.log(600.)), ("49%", 1, 0.49)][..],
        ),
        ("Envelope", &[("-37%", 5, 0.315)][..]),
        ("LFO", &[("65%", 9, 0.65), ("270°", 24, 0.75)][..]),
    ] {
        let at = editor::text_position(&draw(&song, vec![]).0.shapes, label);
        draw(&song, click(at, PointerButton::Primary, Modifiers::NONE));
        let center = plot(&draw(&song, vec![]).0).center();
        assert!(
            draw(&song, click(center, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
        for (i, &(text, index, expected)) in entries.iter().enumerate() {
            draw(&song, vec![]);
            assert!(ctx.wants_keyboard_input(), "{text}");
            draw(&song, vec![Event::Text(text.into())]);
            let end = if i + 1 == entries.len() {
                Key::Enter
            } else {
                Key::Tab
            };
            let edits = draw(&song, key(end, Modifiers::NONE)).1;
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
                "{text} {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
        }
    }
    for _ in 0..5 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &initial);
    for _ in 0..5 {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(
        reopen(&song).document().manifest()["tracks"],
        song.document().manifest()["tracks"]
    );
}

fn type_graph(
    kind: u32,
    tab: Option<&str>,
    at: impl FnOnce(Rect) -> Pos2,
    entries: &[(&str, usize, f64)],
) {
    type_graph_at(kind, tab, |output| at(plot(output)), entries)
}

fn type_graph_at(
    kind: u32,
    tab: Option<&str>,
    at: impl FnOnce(&FullOutput) -> Pos2,
    entries: &[(&str, usize, f64)],
) {
    let ctx = editor::test_context();
    let mut song = session(kind);
    let initial = song.document().manifest().clone();
    let draw = |song: &ProjectSession, events| frame(&ctx, song, events);
    if let Some(label) = tab {
        let at = editor::text_position(&draw(&song, vec![]).0.shapes, label);
        draw(&song, click(at, PointerButton::Primary, Modifiers::NONE));
    }
    let at = at(&draw(&song, vec![]).0);
    let edits = draw(&song, click(at, PointerButton::Primary, Modifiers::ALT)).1;
    assert!(edits.is_empty(), "kind {kind} {edits:?}");
    for (i, &(text, index, expected)) in entries.iter().enumerate() {
        draw(&song, vec![]);
        assert!(ctx.wants_keyboard_input(), "kind {kind} {text}");
        assert!(draw(&song, vec![Event::Text(text.into())]).1.is_empty());
        let end = if i + 1 == entries.len() {
            egui::Key::Enter
        } else {
            egui::Key::Tab
        };
        let edits = draw(&song, key(end, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "kind {kind} {text} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    let edited = song.document().manifest().clone();
    for _ in entries {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &initial);
    for _ in entries {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &edited);
    assert_eq!(
        reopen(&song).document().manifest()["tracks"],
        edited["tracks"]
    );
}

#[test]
fn f2014_modulation_pads_edit_only_the_displayed_parameters() {
    type_graph(
        9,
        None,
        |r| r.center(),
        &[("31%", 1, 0.31), ("90°", 4, 0.25)],
    );
    type_graph(
        23,
        None,
        |r| r.center(),
        &[("2 ms", 1, 20f64.log(80.)), ("-47.5%", 3, 0.25)],
    );
    type_graph(
        24,
        None,
        |r| r.center(),
        &[("500 Hz", 1, 0.5), ("47.5%", 3, 0.75)],
    );
    type_graph(25, None, |r| r.center(), &[("39%", 6, 0.39)]);
    type_graph(
        29,
        None,
        |r| r.center(),
        &[("64%", 3, 0.64), ("31%", 2, 0.31)],
    );
    type_graph(8, None, |r| r.center(), &[("79%", 1, 0.79)]);
    type_graph(
        8,
        Some("Wear"),
        |r| r.center(),
        &[("39%", 3, 0.39), ("0.2 Hz", 16, 2f64.log(40.))],
    );
    type_graph(
        11,
        Some("Slices"),
        |r| r.left_center() + egui::vec2(4., 0.),
        &[("5/16", 1, 0.3125), ("7/16", 5, 0.4375)],
    );
    type_graph(
        11,
        Some("Filter"),
        |r| r.center(),
        &[("1 kHz", 11, 20f64.log(360.)), ("2.75 oct", 12, 0.75)],
    );
}

#[test]
fn f2014_filter_edges_and_decay_handles_take_typed_frequencies_and_times() {
    type_graph(
        2,
        None,
        |r| r.right_bottom() - egui::vec2(16., 18.),
        &[("2 s", 0, 10f64.log(60.)), ("85 ms", 2, 0.425)],
    );
    type_graph(
        2,
        Some("Tone · Mod"),
        |r| r.left_center() + egui::vec2(10., 0.),
        &[
            ("200 Hz", 5, 10f64.log(50.)),
            ("7.5 kHz", 6, 7.5_f64.log(20.)),
        ],
    );
    type_graph(
        3,
        Some("Filter"),
        |r| r.left_center() + egui::vec2(10., 0.),
        &[("200 Hz", 16, 0.5), ("2k", 17, 0.5)],
    );
    type_graph(
        1,
        None,
        |r| r.center(),
        &[("-21 dB", 0, -21.), ("6:1", 1, 6.)],
    );
    type_graph(
        1,
        Some("Sidechain"),
        |r| r.left_center() + egui::vec2(10., 0.),
        &[("250 Hz", 13, 250.), ("1.5", 18, 1.5), ("4k", 14, 4000.)],
    );
}

#[test]
fn f2014_crush_uses_observed_sample_rate_and_consistent_offline_units() {
    use ndms_effects::{Effect, ProcessContext};
    let mut effect = Effect::prepare(&serde_json::json!({"builtinKind":12}), 96_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();
    effect.process(
        &mut [[0.0; 2]; 256],
        ProcessContext {
            start_frame: 0,
            beat: 0.,
            bpm: 120.,
            playing: true,
            beats_per_bar: 4.,
            sidechain: None,
        },
    );
    for (live, rate) in [(Some((96000., &observer)), 96000_f64), (None, 44100.)] {
        let ctx = editor::test_context();
        let mut song = session(12);
        let original = song.document().manifest().clone();
        let draw = |song: &ProjectSession, events| frame_with_live(&ctx, song, events, 330., live);
        let at = plot(&draw(&song, vec![]).0).center();
        draw(&song, click(at, PointerButton::Primary, Modifiers::ALT));
        draw(&song, vec![]);
        draw(&song, key(egui::Key::Tab, Modifiers::NONE));
        draw(&song, vec![]);
        draw(&song, vec![Event::Text("8 kHz".into())]);
        let edits = draw(&song, key(egui::Key::Enter, Modifiers::NONE)).1;
        let expected = 16f64.log(rate * 0.48 / 500.);
        assert!(
            matches!(&edits[..],[Command::SetDeviceParameter{index:1,value,..}] if (*value-expected).abs()<1e-6),
            "{rate} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &original);
        song.redo(song.stamp()).unwrap();
        let view = draw(&reopen(&song), vec![]).0;
        assert!(view.shapes.iter().any(|shape|matches!(&shape.shape, Shape::Text(text) if text.galley.text().ends_with(&format!("8000 Hz · {:.1} samples/hold",rate/8000.)))));
    }
}

#[test]
fn f2014_vocoder_edges_take_frequencies_at_the_markers() {
    type_graph(
        26,
        None,
        |r| egui::pos2(egui::lerp(r.x_range(), fraction(80.) as f32), r.center().y),
        &[("200 Hz", 1, 10f64.log(50.)), ("5 kHz", 2, 2.5f64.log(10.))],
    );
}

#[test]
fn f2014_eq_band_enters_frequency_gain_and_q_in_band_order() {
    for (kind, hz, base) in [(0, 300_f64, 10), (13, 120., 10)] {
        type_graph(
            kind,
            None,
            |r| {
                let x = egui::lerp(
                    (r.left() + 8.)..=(r.right() - 8.),
                    (hz / 20.).log10() as f32 / 3.,
                );
                egui::pos2(x, r.center().y - 6.5)
            },
            &[
                ("1.2 kHz", base + 2, 1200.),
                ("-7 dB", base + 3, -7.),
                ("2.75", base + 4, 2.75),
            ],
        );
    }
}

#[test]
fn f2014_shutter_takes_envelope_stages_and_filter_edges_in_handle_order() {
    type_graph(
        19,
        None,
        |r| r.left_top() + egui::vec2(20., 20.),
        &[("-35 dB", 0, 0.5), ("9 dB", 1, 0.375)],
    );
    type_graph_at(
        19,
        Some("Envelope"),
        |view| {
            view.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    // ShutterViews.cs:322
                    Shape::Circle(c)
                        if c.radius == 3.5 && c.fill == crate::theme::role("TextSecondary") =>
                    {
                        Some(c.center)
                    }
                    _ => None,
                })
                .unwrap()
        },
        &[
            ("1 ms", 2, 0.5),
            ("20 ms", 3, 200f64.log(5000.)),
            ("0.1 s", 4, 100f64.log(2000.)),
            ("-35 dB", 5, 0.5),
        ],
    );
    type_graph(
        19,
        Some("Sidechain"),
        |r| r.left_center() + egui::vec2(20., 0.),
        &[("200 Hz", 8, 0.5), ("2 kHz", 9, 0.5)],
    );
}

#[test]
fn f2014_level_graphs_use_native_ceiling_and_scaled_gain_units() {
    type_graph(17, None, |r| r.center(), &[("15 dB", 0, 0.5)]);
    type_graph(14, None, |r| r.center(), &[("-2.5 dB", 0, -2.5)]);
    type_graph(
        14,
        Some("Loudness"),
        |r| r.center(),
        &[("-17 LUFS", 10, -17.)],
    );
    type_graph(18, None, |r| r.center(), &[("-18 LUFS", 0, 0.5)]);
}

#[test]
fn f2014_chamber_trims_edits_decay_and_shelves() {
    type_graph(
        20,
        None,
        |r| r.left_center() + egui::vec2(9., 0.),
        &[("20%", 7, 0.2), ("75%", 8, 0.75)],
    );
    type_graph(
        20,
        Some("Algorithm"),
        |r| r.left_center() + egui::vec2(60., -9.),
        &[
            (
                "2 s",
                22,
                0.5 + (2.
                    / (0.2
                        * 100f64.powf(f64::from(
                            ndms_effects::builtin_parameters(20).unwrap()[16].default,
                        ))))
                .log(16.),
            ),
            ("4 s", 16, 20f64.log(100.)),
            ("8 s", 23, 0.75),
            ("1k", 19, 2f64.log(36.)),
        ],
    );
    type_graph(
        20,
        Some("EQ · Mod"),
        |r| r.left_center() + egui::vec2(7., -8.),
        &[
            ("200 Hz", 32, 0.5),
            ("+9 dB", 33, 0.75),
            ("3 kHz", 35, 3f64.log(20.)),
            ("-9 dB", 34, 0.25),
        ],
    );
}

#[test]
fn f2014_prism_crossovers_and_ratios() {
    type_graph(
        21,
        None,
        |r| {
            r.left_center()
                + egui::vec2(
                    r.width() * ndms_effects::builtin_parameters(21).unwrap()[3].default,
                    0.,
                )
        },
        &[("200 Hz", 3, 1. / 3.), ("2 kHz", 4, 2. / 3.)],
    );
    type_graph(
        21,
        Some("Band detail"),
        |r| {
            let graph = r.shrink(4.);
            graph.min + graph.size() * egui::vec2(32. / 72., 40. / 72.)
        },
        &[("-55 dB", 32, 0.3125), ("↑ 2:1", 33, 0.25)],
    );
}

#[test]
fn f2014_reset_uses_the_selected_handle_even_when_values_overlap() {
    // The two sidechain edges coincide here. Both use Q but have distinct frequencies.
    let ctx = editor::test_context();
    let mut song = session(1);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let setup =
        [(13, 1000.), (14, 1000.), (18, 2.)].map(|(index, value)| Command::SetDeviceParameter {
            device,
            index,
            value,
        });
    song.apply(song.stamp(), &setup).unwrap();
    let before = song.document().manifest().clone();
    let draw = |song: &ProjectSession, events| frame(&ctx, song, events);
    let sc = editor::text_position(&draw(&song, vec![]).0.shapes, "Sidechain");
    draw(&song, click(sc, PointerButton::Primary, Modifiers::NONE));
    let graph = plot(&draw(&song, vec![]).0);
    let at = egui::pos2(
        egui::lerp(graph.x_range(), fraction(1000.) as f32),
        graph.center().y,
    );
    draw(&song, click(at, PointerButton::Secondary, Modifiers::NONE));
    let menu = draw(&song, vec![]).0;
    let reset = editor::text_position(&menu.shapes, "Reset to default");
    let edits = draw(&song, click(reset, PointerButton::Primary, Modifiers::NONE)).1;
    assert!(
        matches!(
            &edits[..],
            [
                Command::SetDeviceParameter { index: 13, .. },
                Command::SetDeviceParameter { index: 18, .. }
            ]
        ),
        "{edits:?}"
    );
    song.apply(song.stamp(), &edits).unwrap();
    let edited = song.document().manifest().clone();
    assert_eq!(
        edited["tracks"][0]["devices"][0]["params"][14].as_f64(),
        Some(1000.)
    );
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &before);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &edited);
}

#[test]
fn reentering_a_dial_after_enter_replaces_the_text_and_tab_preserves_other_values() {
    use egui::Key;
    let ctx = editor::test_context();
    let mut song = session(12);
    let draw = |song: &ProjectSession, events| frame(&ctx, song, events);
    let open = |song: &ProjectSession| {
        let output = draw(song, vec![]).0;
        let title = editor::text_position(&output.shapes, "Bits");
        let at = title + egui::vec2(0., 24.);
        assert!(
            draw(song, click(at, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
    };
    let type_text = |song: &ProjectSession, text: &str, end| {
        draw(song, vec![]);
        assert!(ctx.wants_keyboard_input());
        assert!(draw(song, vec![Event::Text(text.into())]).1.is_empty());
        draw(song, key(end, Modifiers::NONE)).1
    };
    for (bits, end) in [(8, Key::Enter), (6, Key::Tab)] {
        open(&song);
        let edits = type_text(&song, &format!("{bits} bit"), end);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index: 0, value, ..}]
            if (value - f64::from(bits - 1) / 23.).abs() < 1e-6),
            "{bits}: {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    let saved = song.document().manifest().clone();
    assert!(type_text(&song, "2 kHz", Key::Escape).is_empty());
    assert!(draw(&song, vec![]).1.is_empty());
    assert!(!ctx.wants_keyboard_input());
    open(&song);
    assert!(type_text(&song, "13 bit", Key::Escape).is_empty());
    assert!(draw(&song, vec![]).1.is_empty());
    assert_eq!(*song.document().manifest(), saved);
    open(&song);
    let edit = type_text(&song, "5 bit", Key::Tab);
    song.apply(song.stamp(), &edit).unwrap();
    let edit = type_text(&song, "2 kHz", Key::Enter);
    assert!(
        matches!(&edit[..],[Command::SetDeviceParameter {index: 1, value, ..}] if (value-4f64.ln()/42.336f64.ln()).abs()<1e-6)
    );
    song.apply(song.stamp(), &edit).unwrap();
    let params = &song.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert!((params[0].as_f64().unwrap() - 4. / 23.).abs() < 1e-6);
}

pub(super) mod eq_pcm;
