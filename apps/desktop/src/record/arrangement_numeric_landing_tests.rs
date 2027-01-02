// SPDX-License-Identifier: AGPL-3.0-only

use super::super::tempo::Gesture;
use super::*;
use eframe::egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Order {
    Inline,
    BeforeDraw,
    AfterDraw,
}

type Probe = (Id, Rect, bool, bool, ndms_session::Stamp, Option<Gesture>);

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn plain(keycode: Key) -> Event {
    key(keycode, Modifiers::NONE)
}

fn stamp_state(app: &Desktop) -> (f64, (usize, usize), ndms_session::Stamp, bool) {
    (
        bpm(app),
        session(app).history_depth(),
        session(app).stamp(),
        app.recording.tapped_tempo.is_some(),
    )
}

#[test]
fn arrangement_numeric_editor_preserves_queued_tap_order() {
    let mut failures = Vec::new();
    for case in [
        "same-update 120",
        "separate-update 120",
        "untouched Enter",
        "no-op Delete",
        "no-op Cut",
        "NaN",
    ] {
        for order in [Order::Inline, Order::BeforeDraw, Order::AfterDraw] {
            let ctx = Context::default();
            crate::theme::install_offscreen(&ctx, false);
            let dir = tempfile::tempdir().unwrap();
            let mut app = open(
                bus_project(dir.path(), json!({"bpm":120})),
                &ctx,
                dir.path(),
            );
            let track = track(&app, 0);
            accepted(
                &mut app,
                &ctx,
                Action::Commands(vec![Command::SetVolume { track, value: 0.5 }]),
            );
            let mut clock = SteppedClock::connect(&mut app);
            app.recording.settings.count_in_bars = 1;
            app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
            tap(&mut app, &ctx, 100.0);
            tick(&mut app, &ctx);
            clock.step();
            let mut time = 1.0;
            let mut frame = |app: &mut Desktop, order, events| {
                let before_update = stamp_state(app);
                if order == Order::BeforeDraw {
                    tick(app, &ctx);
                }
                time += 0.04;
                let input = RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 720.0))),
                    events,
                    ..Default::default()
                };
                let mut actions = Vec::new();
                let mut received = Vec::new();
                let probe_id = Id::new("arrangement-numeric-regression-field");
                let _ = ctx.run(input, |ctx| {
                    actions.clear();
                    ctx.data_mut(|data| data.remove::<Probe>(probe_id));
                    received = ctx.input(|input| input.events.clone());
                    app.draw_arrangement_numeric_test_transport(ctx, &mut actions);
                });
                let probe = ctx.data(|data| data.get_temp::<Probe>(probe_id)).unwrap();
                let emitted = actions.iter().find_map(|action| match action {
                    Action::TempoField(input) => Some(input.emitted()),
                    Action::TempoGesture(stamp, Some(gesture)) => Some((*stamp, *gesture)),
                    _ => None,
                });
                let observed = emitted.map(|(stamp, gesture)| {
                    let bpm = match gesture {
                        Gesture::Set(value) => value,
                        Gesture::Drag { bpm, .. } | Gesture::Release { bpm, .. } => bpm,
                    };
                    (stamp, bpm)
                });
                let drawn = stamp_state(app);
                if order == Order::AfterDraw {
                    app.recording_tick(&ctx);
                }
                let before_dispatch = stamp_state(app);
                app.dispatch_frame_actions(&ctx, actions);
                eprintln!(
                    "case={case} order={order:?} events={received:?} enabled={} focus={} field_stamp={:?} draw_gesture={} action={observed:?} pre_update={before_update:?} draw={drawn:?} dispatch={before_dispatch:?} after={:?}",
                    probe.2,
                    probe.3,
                    probe.4,
                    probe.5.is_some(),
                    stamp_state(app)
                );
                (probe, received, emitted.map(|(_, gesture)| gesture))
            };
            frame(&mut app, Order::Inline, vec![]);
            let shown = frame(&mut app, Order::Inline, vec![]).0;
            if !app.playback.slot_count_pending()
                || app.recording.tapped_tempo.is_none()
                || !shown.2
                || bpm(&app) != 120.0
            {
                failures.push(format!(
                    "{case} {order:?}: enabled 120 BPM field with queued TAP unavailable: {:?}",
                    stamp_state(&app)
                ));
                continue;
            }
            let pos = shown.1.center();
            frame(
                &mut app,
                Order::Inline,
                vec![Event::PointerMoved(pos), pointer(pos, true)],
            );
            let editor = frame(&mut app, Order::Inline, vec![pointer(pos, false)]).0;
            assert!(editor.3);
            let no_op = matches!(case, "no-op Delete" | "no-op Cut");
            let text = || ctx.data(|data| data.get_temp::<String>(editor.0)).unwrap();
            let original_text = if no_op {
                frame(&mut app, Order::Inline, vec![plain(Key::End)]);
                let original = text();
                let cursor = eframe::egui::TextEdit::load_state(&ctx, editor.0)
                    .and_then(|state| state.cursor.char_range())
                    .unwrap();
                assert!(cursor.is_empty());
                assert_eq!(cursor.primary.index, original.chars().count());
                Some(original)
            } else {
                frame(
                    &mut app,
                    Order::Inline,
                    vec![key(
                        Key::A,
                        Modifiers {
                            ctrl: true,
                            command: true,
                            ..Modifiers::NONE
                        },
                    )],
                );
                None
            };
            let mut events = match case {
                "same-update 120" => vec![Event::Text("120".into())],
                "separate-update 120" => {
                    frame(&mut app, Order::Inline, vec![Event::Text("120".into())]);
                    vec![]
                }
                "no-op Delete" => vec![plain(Key::Delete)],
                "no-op Cut" => vec![Event::Cut],
                "NaN" => vec![Event::Text("NaN".into())],
                _ => vec![],
            };
            events.push(plain(Key::Enter));
            let position = app.playback.recording_test_snapshot();
            let (finished, received, delivered) = frame(&mut app, order, events.clone());
            assert_eq!(received, events);
            if let Some(original) = original_text {
                assert_eq!(finished.0, editor.0);
                assert_eq!(text(), original, "the control must not delete any text");
            }
            tick(&mut app, &ctx);
            let after = app.playback.recording_test_snapshot();
            assert_eq!(
                (position.position, position.session_beat),
                (after.position, after.session_beat)
            );
            let manual = matches!(case, "same-update 120" | "separate-update 120");
            let expected = if manual {
                (120.0, (3, 0), 100.0, 120.0)
            } else {
                (100.0, (2, 0), 120.0, 100.0)
            };
            let found = stamp_state(&app);
            let emitted = matches!(delivered, Some(Gesture::Set(120.0)));
            let unexpected_gesture = !manual && delivered.is_some();
            let mut walk = None;
            if !found.3 && found.1.0 >= 2 {
                accepted(&mut app, &ctx, Action::Undo);
                let undone = bpm(&app);
                accepted(&mut app, &ctx, Action::Redo);
                walk = Some((undone, bpm(&app)));
            }
            eprintln!(
                "case={case} order={order:?} frame={} beat={} settled={found:?} undo_redo={walk:?}",
                position.position, position.session_beat
            );
            if found.3
                || (found.0, found.1) != (expected.0, expected.1)
                || walk != Some((expected.2, expected.3))
                || emitted != manual
                || unexpected_gesture
            {
                failures.push(format!("{case} {order:?}: settled={found:?} emitted120={emitted} unexpected_gesture={unexpected_gesture} undo_redo={walk:?}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Arrangement numeric input regression: {failures:#?}"
    );
}
