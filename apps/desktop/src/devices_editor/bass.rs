// SPDX-License-Identifier: AGPL-3.0-only
// Bass performance controls follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Ui};
use ndms_session::{Command, Stamp};

use super::{
    Card, Chain,
    parameters::{Parameter, held_slider, instrument_control, record_touch},
    volt::wheel,
};
use crate::{mixer::pointer_touch, theme};

pub(super) const KIND: i32 = 7;

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    scope: &[f32],
    route: Option<wheel::Route<'_>>,
) {
    // BassSynth.h appends Bend, BendRange and ModWheel after Mono.
    let Some([bend, range, modulation]) = params.get(34..37) else {
        return;
    };
    let stamp = chain.session.stamp();
    let mut set = |param: &Parameter, value: f64| {
        if (value - param.value()).abs() > 1e-7 {
            commands.push(Command::SetDeviceParameter {
                device: card.id,
                index: param.index,
                value,
            });
        }
    };
    let semitones = (1.0 + range.value() * 11.0).round() as u8;
    let (pitch, amount) = if let Some([pitch, amount]) = scope.get(4..6) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
        (f64::from(*pitch), f64::from(*amount))
    } else {
        (bend.value(), modulation.value())
    };
    ui.push_id(("bass-wheels", card.id, stamp.generation), |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(60.0);
                let response = wheel::show(
                    ui,
                    chain.session,
                    route,
                    f64::from(semitones),
                    wheel::Pitch::Bass(pitch),
                );
                instrument_control(ui, &response, card, chain, bend.index);
            });
            ui.vertical(|ui| {
                ui.set_width(66.0);
                ui.spacing_mut().slider_width = 54.0;
                let key = ui.id().with("mod-wheel");
                let preview = ui
                    .data(|data| data.get_temp::<(Stamp, f64)>(key))
                    .filter(|(start, _)| *start == stamp);
                let mut value = preview.map_or(amount, |(_, value)| value);
                let wheel = ui
                    .add(
                        egui::Slider::new(&mut value, 0.0..=1.0)
                            .vertical()
                            .show_value(false),
                    )
                    .on_hover_text("Mod wheel · LFO to cutoff");
                let label = ui.label(theme::secondary("Mod wheel"));
                let wheel = wheel.labelled_by(label.id);
                instrument_control(ui, &wheel, card, chain, modulation.index);
                let field = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(0.0..=1.0)
                        .speed(0.01)
                        .update_while_editing(false)
                        .custom_formatter(|value, _| format!("{:.0}%", value * 100.0))
                        .custom_parser(|s| {
                            Some(s.trim_end_matches('%').trim().parse::<f64>().ok()? / 100.0)
                        }),
                );
                let focused = ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape));
                let response = wheel.union(field);
                if focused {
                    let touch = pointer_touch(ui, &response, value, amount);
                    record_touch(ui, card, chain, modulation.index, touch);
                }
                if focused && response.dragged() && (response.drag_started() || preview.is_some()) {
                    ui.data_mut(|data| data.insert_temp(key, (stamp, value)));
                } else {
                    ui.data_mut(|data| data.remove::<(Stamp, f64)>(key));
                    let commit = if response.drag_stopped() {
                        preview.is_some()
                    } else {
                        !response.dragged() && response.changed()
                    };
                    if focused && commit {
                        set(modulation, value);
                    }
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(theme::secondary("Bend range"));
            let normalize = |semitones: f64| (semitones.round() - 1.0) / 11.0;
            let (next, response, touch) = held_slider(ui, stamp, f64::from(semitones), |ui, st| {
                let response = ui
                    .add(
                        egui::DragValue::new(st)
                            .range(1..=12)
                            .max_decimals(0)
                            .speed(0.25)
                            .suffix(" st"),
                    )
                    .labelled_by(label.id);
                response.widget_info(|| {
                    let mut info = egui::WidgetInfo::drag_value(ui.is_enabled(), *st);
                    info.label = Some("Bend range".into());
                    info
                });
                response
            });
            instrument_control(ui, &response, card, chain, range.index);
            let touch = touch.map(|(semitones, end)| (normalize(semitones), end));
            record_touch(ui, card, chain, range.index, touch);
            if let Some(next) = next {
                set(range, normalize(next));
            }
            for stop in [2, 5, 12] {
                if ui
                    .selectable_label(semitones == stop, format!("±{stop}"))
                    .clicked()
                {
                    set(range, f64::from(stop - 1) / 11.0);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_editor::{DeviceEditor, tests::text_position};
    use eframe::egui::{Event, Pos2, RawInput};
    use ndms_engine::{LiveMidiEvent, Renderer};
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use serde_json::json;

    #[test]
    fn saved_bass_card_shows_live_wheels_and_edits_range_and_modulation() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "tracks": [{"type":1,"instrument":{"kind":7}}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let stamp = session.stamp();
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let device_meters = crate::playback::DeviceMeters::observe(
            &mut renderer,
            ndms_realtime::GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        )
        .unwrap();
        let mut editor = DeviceEditor {
            device_meters,
            ..Default::default()
        };
        let ctx = crate::devices_editor::tests::test_context();
        let mut frame = |session: &ProjectSession, events| {
            let track = session.track_id(0);
            editor.refresh(session, track);
            let mut commands = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(248.0, 1140.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    commands.clear();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let right = ui.max_rect().right();
                        editor.show(ui, session, track, &mut commands);
                        assert!(ui.min_rect().right() <= right + 1.0);
                    });
                },
            );
            (output.shapes, commands)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]
        };
        let (closed, _) = frame(&session, vec![]);
        frame(&session, click(text_position(&closed, "Bass")));
        let (idle, _) = frame(&session, vec![]);
        text_position(&idle, "±2 st");
        text_position(&idle, "0%");
        let events = [
            MidiEventKind::PitchBend { value: 12288 },
            MidiEventKind::ControlChange {
                controller: 1,
                value: 64,
            },
        ]
        .map(|kind| {
            LiveMidiEvent::new(MidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            })
        });
        renderer.queue_live_midi(&events).unwrap();
        renderer.process_live_preview(&mut [[0.0; 2]; 128], None);
        let (live, edits) = frame(&session, vec![]);
        assert!(edits.is_empty());
        text_position(&live, "+1.0 st");
        text_position(&live, "50%");
        let (_, edits) = frame(&session, click(text_position(&live, "±12")));
        assert!(matches!(
            edits.as_slice(),
            [Command::SetDeviceParameter {
                index: 35,
                value: 1.0,
                ..
            }]
        ));
        session.apply_manual(stamp, &edits).unwrap();
        let (updated, _) = frame(&session, vec![]);
        text_position(&updated, "±12 st");
        let start = text_position(&updated, "0%");
        let end = start + egui::vec2(24.0, -12.0);
        frame(
            &session,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&session, vec![Event::PointerMoved(end)]);
        let (_, edits) = frame(&session, vec![button(end, false)]);
        assert!(
            matches!(edits.as_slice(), [Command::SetDeviceParameter {index:36, value, ..}] if *value > 0.0 && *value <= 1.0)
        );
    }
}
