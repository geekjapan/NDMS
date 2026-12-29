// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Context, Event, FullOutput, Pos2, RawInput, Rect,
    accesskit::{Action, ActionData, ActionRequest, NodeId},
};
use ndms_session::{Command, DeviceKind, ProjectSession};

use crate::devices_editor::{
    DeviceEditor, ModularCardSize, effect_panel::tests as panel, tests as editor,
};
use crate::settings::Language;

fn node(output: &FullOutput, label: &str, action: Action) -> NodeId {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
        .unwrap_or_else(|| panic!("missing {action:?} for {label}"))
        .0
}

fn act(target: NodeId, action: Action, data: Option<ActionData>) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data,
    })
}

#[test]
fn compact_cards_switch_via_header_and_edit_their_sound_control() {
    for (kind, view, label, index, display, raw) in [
        (1, 21, "Thresh dB", 0, -31.0, -31.0),
        (2, 21, "Decay s", 0, 1.5491933384829668, 0.5),
        (3, 24, "Feedback %", 6, 63.0, 0.63),
        (4, 17, "Width %", 2, 231.0, 231.0),
        (6, 23, "Gain", 1, 8.2, 8.2),
        (7, 26, "Freq Hz", 0, 20_000.0, 1.0),
        (8, 24, "Tone", 2, -2.8, 0.22),
        (9, 8, "Phase °", 4, 90.0, 0.25),
        (11, 20, "Gate /16", 5, 7.0, 0.4375),
        (14, 11, "Ceiling dB", 0, -5.5, -5.5),
        (15, 7, "Feedback %", 0, 63.0, 63.0),
        (15, 7, "Input dB", 1, -6.0, -6.0),
        (15, 7, "Speed ×", 2, 0.5, 0.5),
        (18, 10, "Trim dB", 3, 6.0, 0.75),
        (12, 13, "Bits", 0, 0.25, 0.25),
        (27, 27, "Amount", 2, 0.4, 0.4),
        (23, 9, "Delay ms", 1, 4.0, 40f64.log(80.)),
        (24, 10, "Center Hz", 1, 500.0, 0.5),
        (25, 11, "Width %", 8, 163.0, 0.815),
        (20, 45, "Attack ms", 9, 125.0, 0.5),
        (22, 42, "Floor dB", 10, -60., 0.75),
        (26, 15, "Formant st", 4, 6.0, 0.75),
        (29, 38, "Dry/wet %", 37, 37.0, 0.37),
        (17, 36, "Amount dB", 0, 18.0, 0.6),
        (21, 52, "Output dB", 1, -12.0, 0.25),
    ] {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        let mut song = panel::session(kind);
        let original = song.document().manifest().clone();
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut editor = DeviceEditor::default();
        editor.select_one(Some(device));
        let mut draw = |song: &ProjectSession, events| {
            editor::frame_with_events_at_height(&ctx, &mut editor, song, track, events, 1000.0)
        };

        let (large, _) = draw(&song, vec![]);
        let small = node(&large, "Small device view", Action::Click);
        let (_, commands) = draw(&song, vec![act(small, Action::Click, None)]);
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { device: target, index, value }]
                if *target == device && *index == view && *value == 1.0),
            "effect {kind}: {commands:?}"
        );
        song.apply(song.stamp(), &commands).unwrap();
        let saved = song.document().manifest().clone();
        assert_eq!(saved["tracks"][0]["devices"][0]["params"][view], 1.0);
        if matches!(kind, 2 | 20) {
            let reopened = panel::reopen(&song);
            let mut restored = DeviceEditor::default();
            let track = reopened.track_id(0).unwrap();
            restored.select_one(reopened.device_id(track, DeviceKind::Audio, 0));
            let (small, _) = editor::frame_with_events_at_height(
                &ctx,
                &mut restored,
                &reopened,
                track,
                vec![],
                1000.0,
            );
            node(&small, "Large device view", Action::Click);
        }
        let (small, commands) = draw(&song, vec![]);
        assert!(commands.is_empty());
        assert!(panel::plot(&small).width() <= 260.0);
        let control = node(&small, label, Action::SetValue);
        let (_, commands) = draw(
            &song,
            vec![act(
                control,
                Action::SetValue,
                Some(ActionData::NumericValue(display)),
            )],
        );
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { device: target, index: param, value }]
                if *target == device && *param == index && (*value - raw).abs() < 0.005),
            "effect {kind}: {commands:?}"
        );
        song.apply(song.stamp(), &commands).unwrap();
        if matches!(kind, 17 | 21) {
            let restored = panel::reopen(&song);
            let params = &restored.document().manifest()["tracks"][0]["devices"][0]["params"];
            assert_eq!(params[view], 1.0);
            assert!((params[index].as_f64().unwrap() - raw).abs() < 0.005);
            let output = modular(&ctx, &restored, ModularCardSize::Small, 146.0);
            node(&output, "Dry/wet %", Action::SetValue);
            assert!(panel::plot(&output).width() <= 146.0);
        }
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), saved);

        let (small, _) = draw(&song, vec![]);
        let large = node(&small, "Large device view", Action::Click);
        let (_, commands) = draw(&song, vec![act(large, Action::Click, None)]);
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { device: target, index, value }]
                if *target == device && *index == view && *value == 0.0)
        );
        song.apply(song.stamp(), &commands).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), saved);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
    }
}

fn modular(ctx: &Context, song: &ProjectSession, size: ModularCardSize, width: f32) -> FullOutput {
    let track = song.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let id = song.device_id(track, stage, 0).unwrap();
    let card = &song.document().manifest()["tracks"][0]["devices"][0];
    assert!(ModularCardSize::has_small(stage, card));
    let mut editor = DeviceEditor::default();
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 900.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut commands = Vec::new();
                let right = ui.max_rect().right();
                editor.modular_card(
                    ui,
                    song,
                    (track, id, stage, 0),
                    Language::default(),
                    (size, false, false),
                    &mut commands,
                );
                assert!(commands.is_empty());
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{size:?}: {} > {right}",
                    ui.min_rect().right()
                );
            });
        },
    )
}

#[test]
fn dedicated_effect_panels_honor_modular_size_without_changing_the_project() {
    for (kind, detail) in [
        (6, "Harmonics"),
        (8, "Wear"),
        (12, "Spectrum"),
        (27, "Root"),
    ] {
        let ctx = editor::test_context();
        let song = panel::session(kind);
        let before = song.document().manifest().clone();
        for (size, width) in [
            (ModularCardSize::Small, 146.),
            (ModularCardSize::Large, 248.),
            (ModularCardSize::Large, 740.),
        ] {
            let output = modular(&ctx, &song, size, width);
            assert_eq!(
                editor::find_text_position(&output.shapes, detail).is_some(),
                matches!(size, ModularCardSize::Large),
                "{kind} {width}"
            );
            assert!(panel::plot(&output).width() <= width);
        }
        assert_eq!(*song.document().manifest(), before);
    }
}

#[test]
fn compact_modular_and_project_sizes_are_independent_at_narrow_width() {
    let ctx = editor::test_context();
    let mut song = panel::session(7);
    let small = modular(&ctx, &song, ModularCardSize::Small, 146.0);
    assert!(editor::find_text_position(&small.shapes, "Freq Hz").is_some());
    assert!(editor::find_text_position(&small.shapes, "Envelope").is_none());
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 26,
            value: 1.0,
        }],
    )
    .unwrap();
    let large = modular(&ctx, &song, ModularCardSize::Large, 248.0);
    assert!(editor::find_text_position(&large.shapes, "Envelope").is_some());
    assert!(editor::find_text_position(&large.shapes, "Freq Hz").is_none());
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["params"][26],
        1.0
    );
}

#[test]
fn compact_saved_size_opens_the_full_effect_in_a_detached_editor() {
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    ctx.set_embed_viewports(true);
    let mut song = panel::session(7);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 26,
            value: 1.0,
        }],
    )
    .unwrap();
    let mut editor = DeviceEditor::default();
    editor.select_one(Some(device));
    let mut draw = |events| {
        let mut commands = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    editor.show_dock(ui, &song, Some(track), Language::English, &mut commands);
                });
                editor.show_window(
                    ctx,
                    &song,
                    Language::English,
                    false,
                    &mut commands,
                    |_, _| {},
                );
            },
        );
        assert!(commands.is_empty());
        assert!(
            output
                .viewport_output
                .keys()
                .all(|id| *id == egui::ViewportId::ROOT)
        );
        output
    };
    let docked = draw(vec![]);
    assert!(editor::find_text_position(&docked.shapes, "Freq Hz").is_some());
    let popout = docked
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label()
                .is_some_and(|label| label.ends_with("Open this device in a separate window"))
        })
        .expect("popout control")
        .0;
    draw(vec![act(popout, Action::Click, None)]);
    draw(vec![]);
    let detached = draw(vec![]);
    assert!(editor::find_text_position(&detached.shapes, "Envelope").is_some());
    assert!(editor::find_text_position(&detached.shapes, "Freq Hz").is_none());
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["params"][26],
        1.0
    );
}

#[test]
fn compact_repeat_triggers_through_the_observer_and_latches_in_the_project() {
    use crate::devices_editor::effect_panel::Request;
    use ndms_effects::Effect;

    let mut song = panel::session(11);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 20,
            value: 1.0,
        }],
    )
    .unwrap();
    let mut effect = Effect::prepare(
        &song.document().manifest()["tracks"][0]["devices"][0],
        48_000.0,
        128,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let ctx = editor::test_context();
    let draw = |song: &ProjectSession, events| {
        panel::frame_with_request(&ctx, song, events, 146.0, Some((48_000.0, &observer)))
    };
    let (output, _, _) = draw(&song, vec![]);
    let trigger = editor::text_position(&output.shapes, "Trigger");
    assert!(
        draw(
            &song,
            vec![Event::PointerMoved(trigger), panel::button(trigger, true)]
        )
        .2
        .is_none()
    );
    let (_, commands, request) = draw(&song, vec![panel::button(trigger, false)]);
    assert!(commands.is_empty());
    assert!(matches!(request, Some(Request::DeviceAction(action)) if action.id == 1));

    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 16,
            value: 1.0,
        }],
    )
    .unwrap();
    let (output, _, _) = draw(&song, vec![]);
    let repeat = editor::text_position(&output.shapes, "Repeat");
    let (_, commands, request) = draw(
        &song,
        vec![Event::PointerMoved(repeat), panel::button(repeat, true)],
    );
    assert!(draw(&song, vec![panel::button(repeat, false)]).1.is_empty());
    assert!(request.is_none());
    assert!(matches!(
        &commands[..],
        [Command::SetDeviceParameter { device: target, index: 15, value: 1.0 }] if *target == device
    ));
}

#[test]
fn compact_delay_types_units_clamps_invalid_ranges_and_resets_with_undo() {
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut song = panel::session(3);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    song.apply(
        song.stamp(),
        &[
            Command::SetDeviceParameter {
                device,
                index: 24,
                value: 1.0,
            },
            Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.0,
            },
        ],
    )
    .unwrap();
    let original = song.document().manifest().clone();
    let draw = |song: &ProjectSession, events| panel::frame(&ctx, song, events);
    let choose = |song: &ProjectSession, choice| {
        let (output, _) = draw(song, vec![]);
        let bound = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.label() == Some("L time ms") && node.supports_action(Action::SetValue)
            })
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let at = egui::pos2(
            ((bound.x0 + bound.x1) * 0.5) as f32,
            ((bound.y0 + bound.y1) * 0.5) as f32,
        );
        let secondary = |pressed| Event::PointerButton {
            pos: at,
            pressed,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(song, vec![Event::PointerMoved(at), secondary(true)]);
        draw(song, vec![secondary(false)]);
        let (menu, _) = draw(song, vec![]);
        let (_, commands) = draw(
            song,
            vec![act(node(&menu, choice, Action::Click), Action::Click, None)],
        );
        assert!(commands.is_empty(), "{commands:?}");
    };
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let enter = |song: &ProjectSession, text: &str| {
        choose(song, "Type value…");
        draw(song, vec![]);
        assert!(draw(song, vec![Event::Text(text.into())]).1.is_empty());
        draw(song, vec![key(egui::Key::Enter)]).1
    };
    for (text, expected) in [("250 ms", 0.125), ("3 s", 1.0), ("-4 ms", 0.0)] {
        let commands = enter(&song, text);
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { device: target, index: 1, value }] if *target == device && *value == expected),
            "{text}: {commands:?}"
        );
        song.apply(song.stamp(), &commands).unwrap();
    }
    for text in ["NaN ms", "250 Hz"] {
        assert!(enter(&song, text).is_empty(), "{text}");
    }
    choose(&song, "Type value…");
    draw(&song, vec![]);
    assert!(draw(&song, vec![Event::Text("700 ms".into())]).1.is_empty());
    assert!(draw(&song, vec![key(egui::Key::Escape)]).1.is_empty());
    assert_eq!(
        song.document().manifest()["tracks"][0]["devices"][0]["params"][1],
        0.0
    );

    choose(&song, "Reset to default");
    let Some((stamp, crate::control_automation::Request::Reset(command))) =
        crate::control_automation::take(&ctx)
    else {
        panic!("expected the standard parameter reset");
    };
    song.apply(stamp, &[command]).unwrap();
    assert!(
        (song.document().manifest()["tracks"][0]["devices"][0]["params"][1]
            .as_f64()
            .unwrap()
            - 0.35)
            .abs()
            < 1e-6
    );
    for expected in [0.0, 1.0, 0.125] {
        song.undo(song.stamp()).unwrap();
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][1],
            expected
        );
    }
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
}

#[test]
fn compact_utility_keeps_fractional_width_until_a_rounded_value_is_entered() {
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut song = panel::session(4);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[
            Command::SetDeviceParameter {
                device,
                index: 17,
                value: 1.0,
            },
            Command::SetDeviceParameter {
                device,
                index: 2,
                value: 100.4,
            },
        ],
    )
    .unwrap();
    let original = song.document().manifest().clone();
    let focus = |song: &ProjectSession| {
        let (output, _) = panel::frame(&ctx, song, vec![]);
        let id = node(&output, "Width %", Action::SetValue);
        let (_, control) = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(node_id, _)| *node_id == id)
            .unwrap();
        let bounds = control.bounds().unwrap();
        let at = egui::pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        panel::frame(
            &ctx,
            song,
            vec![Event::PointerMoved(at), panel::button(at, true)],
        );
        panel::frame(&ctx, song, vec![panel::button(at, false)]);
        let (frame, commands) = panel::frame(&ctx, song, vec![]);
        assert!(commands.is_empty());
        assert_eq!(frame.platform_output.accesskit_update.unwrap().focus, id);
    };
    let enter = || Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    focus(&song);
    assert!(panel::frame(&ctx, &song, vec![enter()]).1.is_empty());

    for text in ["100%", "100"] {
        focus(&song);
        assert!(
            panel::frame(&ctx, &song, vec![Event::Text(text.into())])
                .1
                .is_empty()
        );
        let (_, commands) = panel::frame(&ctx, &song, vec![enter()]);
        assert!(
            matches!(
                &commands[..],
                [Command::SetDeviceParameter { device: target, index: 2, value: 100.0 }] if *target == device
            ),
            "{text}: {commands:?}"
        );
        song.apply(song.stamp(), &commands).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &original);
    }
}

#[test]
fn f2014_compact_filter_tabs_between_the_graph_and_readouts() {
    use egui::{Key, Modifiers, PointerButton};
    let ctx = editor::test_context();
    let mut song = panel::session(7);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device,
            index: 26,
            value: 1.,
        }],
    )
    .unwrap();
    let center = panel::plot(&panel::frame(&ctx, &song, vec![]).0).center();
    panel::frame(
        &ctx,
        &song,
        panel::click(center, PointerButton::Primary, Modifiers::ALT),
    );
    for _ in 0..2 {
        panel::frame(&ctx, &song, vec![]);
        assert!(
            panel::frame(&ctx, &song, panel::key(Key::Tab, Modifiers::NONE))
                .1
                .is_empty()
        );
    }
    for (text, index, expected) in [
        ("900 Hz", 0, 30f64.log(600.)),
        ("30%", 1, 0.30),
        ("21%", 13, 0.21),
    ] {
        panel::frame(&ctx, &song, vec![]);
        assert!(ctx.wants_keyboard_input(), "{text}");
        panel::frame(&ctx, &song, vec![Event::Text(text.into())]);
        let edits = panel::frame(&ctx, &song, panel::key(Key::Tab, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "{text} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
}

#[test]
fn auto_shift_header_sets_the_saved_size_and_modular_size_stays_local() {
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut song = panel::session(10);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    let original = song.document().manifest().clone();
    let mut editor = DeviceEditor::default();
    editor.select_one(Some(device));
    let mut draw = |song: &ProjectSession, events| {
        editor::frame_with_events_at_height(&ctx, &mut editor, song, track, events, 1000.)
    };
    for (button, value) in [("Small device view", 1.), ("Large device view", 0.)] {
        let current = draw(&song, vec![]).0;
        let target = node(&current, button, Action::Click);
        let (_, commands) = draw(&song, vec![act(target, Action::Click, None)]);
        assert!(
            matches!(&commands[..],[Command::SetDeviceParameter{device:d,index:36,value:v}] if *d==device && *v==value)
        );
        song.apply(song.stamp(), &commands).unwrap();
        let (size, trace) = if value == 1. {
            (ModularCardSize::Large, true)
        } else {
            (ModularCardSize::Small, false)
        };
        let rendered = modular(&ctx, &song, size, 248.);
        assert_eq!(
            editor::find_text_position(&rendered.shapes, "Trace").is_some(),
            trace
        );
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][36],
            value
        );
    }
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().manifest(), &original);
}

#[test]
fn large_modulation_cards_offer_one_rate_and_no_generic_selectors() {
    for kind in [9, 23, 24, 25, 3] {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        let song = panel::session(kind);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut editor = DeviceEditor::default();
        editor.select_one(Some(device));
        let (output, commands) =
            editor::frame_with_events_at_height(&ctx, &mut editor, &song, track, vec![], 2500.);
        assert!(commands.is_empty());
        let update = output.platform_output.accesskit_update.unwrap();
        let numbers: Vec<_> = update
            .nodes
            .iter()
            .filter(|(_, n)| n.supports_action(Action::SetValue))
            .filter_map(|(_, n)| n.label())
            .collect();
        if kind == 3 {
            assert!(numbers.contains(&"Feedback"), "{kind} {numbers:?}");
            continue;
        }
        assert_eq!(
            numbers.iter().filter(|v| **v == "Rate").count(),
            1,
            "{kind} {numbers:?}"
        );
        for label in ["Waveform", "Sync", "Division", "Stages", "Mode", "View"] {
            assert!(!numbers.contains(&label), "{kind} {numbers:?}");
        }
    }
}

fn exercise_tab(
    kind: u32,
    tab: &str,
    clicks: &[(&str, usize, f64)],
    numbers: &[(&str, usize, f64, f64)],
) {
    let ctx = editor::test_context();
    ctx.enable_accesskit();
    let mut song = panel::session(kind);
    let draw =
        |song: &ProjectSession, events| panel::frame_with_live(&ctx, song, events, 716., None);
    let out = draw(&song, vec![]).0;
    let click = |out: &FullOutput, label: &str| {
        let pos = editor::text_position(&out.shapes, label);
        panel::click(pos, egui::PointerButton::Primary, egui::Modifiers::NONE)
    };
    draw(&song, click(&out, tab));
    let mut apply = |label: &str, param, expected: f64, input: Option<f64>| {
        let before = song.document().manifest().clone();
        let out = draw(&song, vec![]).0;
        let events = match input {
            Some(value) => vec![act(
                node(&out, label, Action::SetValue),
                Action::SetValue,
                Some(ActionData::NumericValue(value)),
            )],
            None => click(&out, label),
        };
        let (_, edits) = draw(&song, events);
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index, value, ..}]
            if *index == param && (*value - expected).abs() < 1e-5),
            "{label} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let updated = song.document().manifest().clone();
        assert!(
            (updated["tracks"][0]["devices"][0]["params"][param]
                .as_f64()
                .unwrap()
                - expected)
                .abs()
                < 1e-5
        );
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &before);
        song.redo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &updated);
    };
    for &(label, index, expected) in clicks {
        apply(label, index, expected, None);
    }
    for &(label, index, value, expected) in numbers {
        apply(label, index, expected, Some(value));
    }
    assert_eq!(
        panel::reopen(&song).document().manifest()["tracks"],
        song.document().manifest()["tracks"]
    );
}

#[test]
fn reverb_large_tabs_edit_the_four_algorithms_switches_and_physical_values() {
    exercise_tab(
        2,
        "Space",
        &[
            ("Room", 10, 1. / 3.),
            ("Plate", 10, 2. / 3.),
            ("Chamber", 10, 1.),
            ("Hall", 10, 0.),
            ("Early reflections", 15, 0.),
            ("Freeze", 11, 1.),
            ("Freeze", 11, 0.),
            ("Wet only", 19, 1.),
            ("Wet only", 19, 0.),
        ],
        &[
            ("Decay s", 0, 1., 5f64.ln() / 60f64.ln()),
            ("Pre ms", 2, 80., 0.4),
            ("Size %", 3, 75., 0.75),
            ("Diffuse %", 4, 29., 0.29),
            ("Dry dB", 14, -6.0206, 0.5),
            ("Dry/wet %", 12, 45., 0.45),
            ("Out dB", 13, -6.0206, 0.25),
            ("Out dB", 13, -100., 0.),
        ],
    );
    exercise_tab(
        2,
        "Tone · Mod",
        &[
            ("Vintage", 17, 1.),
            ("Mod on tail", 16, 0.),
            ("Latency comp", 20, 0.),
        ],
        &[
            ("Low cut Hz", 5, 100., 5f64.ln() / 50f64.ln()),
            ("High cut Hz", 6, 5000., 5f64.ln() / 20f64.ln()),
            ("HF damp %", 1, 76., 0.76),
            ("Rate Hz", 8, 0.5, 0.5),
            ("Depth %", 9, 17., 0.17),
            ("Width %", 7, 88., 0.88),
            ("Mono f Hz", 18, 150., 5f64.ln() / (500f64 / 30.).ln()),
        ],
    );
}

#[test]
fn reverb_kill_tail_is_an_action_and_dragging_decay_is_one_edit() {
    use crate::devices_editor::effect_panel::Request;
    let ctx = editor::test_context();
    let song = panel::session(2);
    let row = &song.document().manifest()["tracks"][0]["devices"][0];
    let observer = ndms_effects::Effect::prepare(row, 48_000, 128)
        .unwrap()
        .enable_observation()
        .unwrap();
    let show =
        |events| panel::frame_with_request(&ctx, &song, events, 330., Some((48_000., &observer)));
    let out = show(vec![]).0;
    let pos = editor::text_position(&out.shapes, "Kill tail");
    let (_, edits, request) = show(panel::click(
        pos,
        egui::PointerButton::Primary,
        egui::Modifiers::NONE,
    ));
    assert!(edits.is_empty());
    assert!(matches!(request, Some(Request::DeviceAction(action)) if action.id == 0));

    let out = panel::frame(&ctx, &song, vec![]).0;
    let knob = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == crate::theme::color(crate::theme::SOLO)
                    && stroke.width == 1.8
                    && (points[0].distance(points[1]) - 13.).abs() < 0.01 =>
            {
                Some(points[0])
            }
            _ => None,
        })
        .unwrap();
    let edits = panel::drag(&ctx, &song, knob, knob - egui::vec2(0., 35.));
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter {index:0, value, ..}] if (*value-0.8).abs() < 1e-5),
        "{edits:?}"
    );
}

#[test]
fn chamber_tabs_edit_algorithm_shimmer_eq_ducking_and_free_predelays() {
    exercise_tab(
        20,
        "Convolution",
        &[],
        &[
            ("Predelay ms", 11, 125., 0.5),
            ("Size %", 10, 200., 1.),
            ("Attack ms", 9, 20., 0.2),
            ("Start %", 7, 10., 0.1),
            ("End %", 8, 80., 0.8),
        ],
    );
    exercise_tab(
        20,
        "Algorithm",
        &[
            ("Plate", 15, 1. / 3.),
            ("Quartz", 15, 2. / 3.),
            ("Shimmer", 15, 1.),
            ("Dark Hall", 15, 0.),
            ("Algo on", 3, 0.),
            ("Freeze", 24, 1.),
            ("Hold in", 25, 1.),
            ("Vintage", 26, 1.),
        ],
        &[
            ("Decay s", 16, 2., 0.5),
            ("Size %", 17, 250., 1.),
            ("Damping Hz", 19, 3000., 0.5),
            ("Diffuse %", 18, 75., 0.75),
            ("Predelay ms", 20, 125., 0.5),
            ("Low decay s", 22, 4., 0.75),
            ("High decay s", 23, 2., 0.5),
        ],
    );
    exercise_tab(
        20,
        "EQ · Mod",
        &[
            ("Input", 36, 0.),
            ("Output", 36, 1.),
            ("Tail", 36, 0.5),
            ("−12", 30, 0.),
            ("+7", 30, 0.5),
            ("+12", 30, 1.),
            ("Feed shimmer back", 31, 0.),
        ],
        &[
            ("Low cut Hz", 32, 200., 0.5),
            ("High cut Hz", 35, 5000., 5f64.ln() / 20f64.ln()),
            ("Low gain dB", 33, -9., 0.25),
            ("High shelf dB", 34, 9., 0.75),
            ("Rate Hz", 27, 1., 20f64.ln() / 160f64.ln()),
            ("Depth %", 28, 65., 0.65),
            ("Shimmer %", 29, 82., 0.82),
        ],
    );
    exercise_tab(
        20,
        "Mix",
        &[
            ("Serial", 5, 1.),
            ("Parallel", 5, 0.),
            ("Wet only", 43, 1.),
            ("Zero latency", 44, 0.),
        ],
        &[
            ("Blend %", 0, 37., 0.37),
            ("Width %", 40, 150., 0.75),
            ("Mono f Hz", 41, 150., 5f64.ln() / (500f64 / 30.).ln()),
            ("Ducking dB", 37, 12., 0.5),
            ("Release ms", 38, 200., 0.5),
        ],
    );
}

#[test]
fn chamber_convolution_and_algorithm_have_independent_synced_predelays() {
    for (tab, sync, time) in [("Convolution", 12, 11), ("Algorithm", 21, 20)] {
        exercise_tab(
            20,
            tab,
            &[
                ("Sync predelay", sync, 1.),
                ("1/64", time, 0.),
                ("1/32T", time, 1. / 12.),
                ("1/32", time, 2. / 12.),
                ("1/16T", time, 3. / 12.),
                ("1/16", time, 4. / 12.),
                ("1/8T", time, 5. / 12.),
                ("1/16.", time, 0.5),
                ("1/8", time, 7. / 12.),
                ("1/4T", time, 8. / 12.),
                ("1/8.", time, 9. / 12.),
                ("1/4", time, 10. / 12.),
                ("1/4.", time, 11. / 12.),
                ("1/2", time, 1.),
            ],
            &[],
        );
    }
}

#[test]
fn reverb_and_chamber_controls_fit_small_and_large_modular_cards() {
    for kind in [2, 20] {
        let ctx = editor::test_context();
        let song = panel::session(kind);
        for width in [146., 204., 286., 716.] {
            for size in [ModularCardSize::Small, ModularCardSize::Large] {
                modular(&ctx, &song, size, width);
            }
        }
    }
}

#[test]
fn reverb_and_chamber_knobs_accept_typed_units_and_reverse_scaling() {
    for (kind, label, text, param, expected) in [
        (2, "Decay s", "1000 ms", 0, 5_f64.ln() / 60_f64.ln()),
        (2, "Dry dB", "-6.02 dB", 14, 0.5),
        (2, "Out dB", "-6.02 dB", 13, 0.25),
        (20, "Predelay ms", "0.125 s", 11, 0.5),
        (20, "Size %", "200 %", 10, 1.0),
        (20, "Attack ms", "25 Hz", 9, -1.0),
    ] {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        let song = panel::session(kind);
        let draw = |events| panel::frame_with_live(&ctx, &song, events, 716., None);
        let (output, _) = draw(vec![]);
        let id = node(&output, label, Action::SetValue);
        let rect = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(control, _)| *control == id)
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let point = egui::pos2(
            ((rect.x0 + rect.x1) / 2.) as f32,
            ((rect.y0 + rect.y1) / 2.) as f32,
        );
        draw(panel::click(
            point,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        ));
        draw(vec![]);
        assert!(draw(vec![Event::Text(text.into())]).1.is_empty());
        let edits = draw(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }])
        .1;
        if expected < 0. {
            assert!(edits.is_empty(), "{label} {edits:?}");
        } else {
            assert!(
                matches!(&edits[..], [Command::SetDeviceParameter {index, value,..}] if *index == param && (value-expected).abs()<0.0001),
                "{label} {edits:?}"
            );
        }
    }
}
