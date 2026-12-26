// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align, Align2, Id, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};
use ndms_session::{Command, ProjectSession, TrackId};
use serde_json::Value;

use crate::arrangement::state_button;
use crate::song::{Song, Track, array};
use crate::theme::*;

#[derive(Default)]
pub struct MixerInput {
    pub selection: Option<TrackId>,
    pub commands: Vec<Command>,
}

pub fn show(
    ui: &mut Ui,
    song: &Song,
    session: &ProjectSession,
    selected: Option<TrackId>,
    meters: (&[[f32; 2]], [f32; 2]),
    playing: bool,
) -> MixerInput {
    let mut input = MixerInput::default();
    let routing = array(&session.document().manifest()["tracks"]);
    let returns: [Option<&Track>; 4] = std::array::from_fn(|bus| {
        routing
            .iter()
            .position(|track| {
                track["type"].as_i64() == Some(2)
                    && track["returnIndex"].as_u64() == Some(bus as u64)
            })
            .and_then(|index| session.track_id(index))
            .and_then(|id| song.track(id))
    });
    ui.horizontal_top(|ui| {
        let track_width = (ui.available_width() - 126.0).max(100.0);
        ui.allocate_ui_with_layout(
            vec2(track_width, 155.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(track_width);
                if song.tracks.is_empty() {
                    ui.label(secondary("Add a track to open its mixer controls."));
                }
                egui::ScrollArea::horizontal()
                    .id_salt("mixer-tracks")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            for track in &song.tracks {
                                if let Some((index, route)) = session
                                    .track_index(track.id)
                                    .and_then(|index| Some((index, routing.get(index)?)))
                                {
                                    ui.push_id(track.id, |ui| {
                                        strip(
                                            ui,
                                            track,
                                            route,
                                            &returns,
                                            meters.0.get(index).copied().unwrap_or_default(),
                                            selected == Some(track.id),
                                            &mut input,
                                        );
                                    });
                                }
                            }
                        });
                    });
            },
        );
        ui.separator();
        master(ui, meters.1, playing);
    });
    input
}

fn strip(
    ui: &mut Ui,
    track: &Track,
    routing: &Value,
    returns: &[Option<&Track>; 4],
    peak: [f32; 2],
    selected: bool,
    input: &mut MixerInput,
) {
    let frame = egui::Frame::new()
        .fill(if selected { SELECTED } else { PANEL })
        .stroke(Stroke::new(1.0, if selected { SUBTLE } else { LINE }))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(9, 7));
    frame.show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(158.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 21.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (dot, _) = ui.allocate_exact_size(vec2(5.0, 16.0), Sense::hover());
                ui.painter().rect_filled(dot, 1.0, track_color(track.color));
                if ui
                    .add_sized(
                        [80.0, 22.0],
                        egui::Button::new(strong(&track.title, 12.0))
                            .frame(false)
                            .truncate(),
                    )
                    .on_hover_text(&track.title)
                    .clicked()
                {
                    input.selection = Some(track.id);
                }
                sends(ui, track, routing, returns, input);
            });
            let gain_label = ui.label(secondary("Gain · linear"));
            let gain_name = format!("{} gain, linear multiplier", track.title);
            if let Some(value) =
                slider(ui, track.volume, 0.0..=1.5, " ×", gain_label.id, &gain_name)
            {
                input.commands.push(Command::SetVolume {
                    track: track.id,
                    value,
                });
            }
            let pan_label = ui.label(secondary("Pan · L / R"));
            let pan_name = format!("{} pan, left to right", track.title);
            if let Some(value) = slider(ui, track.pan, -1.0..=1.0, "", pan_label.id, &pan_name) {
                input.commands.push(Command::SetPan {
                    track: track.id,
                    value,
                });
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let mute = ui
                    .add_sized([25.0, 21.0], state_button("M", track.mute, WARNING))
                    .on_hover_text("Mute");
                mute.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.mute,
                        format!("Mute {}", track.title),
                    )
                });
                if mute.clicked() {
                    input.commands.push(Command::SetMute {
                        track: track.id,
                        value: !track.mute,
                    });
                }
                let solo = ui
                    .add_sized([25.0, 21.0], state_button("S", track.solo, SOLO))
                    .on_hover_text("Solo");
                solo.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.solo,
                        format!("Solo {}", track.title),
                    )
                });
                if solo.clicked() {
                    input.commands.push(Command::SetSolo {
                        track: track.id,
                        value: !track.solo,
                    });
                }
                let cued = routing["cue"].as_bool().unwrap_or(false);
                let cue = ui
                    .add_sized([25.0, 21.0], state_button("C", cued, GREEN))
                    .on_hover_text("Route to Cue");
                cue.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        cued,
                        format!("Cue {}", track.title),
                    )
                });
                if cue.clicked() {
                    input.commands.push(Command::SetCue {
                        track: track.id,
                        value: !cued,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let db = if track.volume <= 0.0 {
                        "−∞ dB".to_owned()
                    } else {
                        format!("{:+.1} dB", 20.0 * track.volume.log10()).replace('-', "−")
                    };
                    ui.label(digits(db, 10.0).color(MUTED));
                });
            });
            track_meter(ui, &track.title, peak);
        });
    });
}

fn track_meter(ui: &mut Ui, track: &str, peak: [f32; 2]) {
    let peak = peak[0].max(peak[1]);
    let db = 20.0 * peak.log10();
    let level = (1.0 + db / 60.0).clamp(0.0, 1.0);
    let color = if peak >= 1.0 {
        DANGER
    } else if db >= -6.0 {
        WARNING
    } else {
        GREEN
    };
    let (rail, response) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    ui.painter().rect_filled(rail, 2.0, WELL);
    if level > 0.0 {
        let fill = Rect::from_min_size(rail.min, vec2(rail.width() * level, rail.height()));
        ui.painter().rect_filled(fill, 2.0, color);
    }
    let value = if level > 0.0 {
        format!("{db:.1} dBFS")
    } else {
        "Silent".into()
    };
    response.on_hover_text(format!("{track} peak · {value}"));
}

fn sends(
    ui: &mut Ui,
    track: &Track,
    routing: &Value,
    returns: &[Option<&Track>; 4],
    input: &mut MixerInput,
) {
    let has_return = returns.iter().flatten().any(|target| target.id != track.id);
    let gain = |bus| routing["sends"][bus].as_f64().unwrap_or(0.0);
    let count = returns
        .iter()
        .enumerate()
        .filter(|(bus, target)| {
            target.is_some_and(|target| target.id != track.id) && gain(*bus) != 0.0
        })
        .count();
    let caption = if count == 0 {
        "Sends".to_owned()
    } else {
        format!("Sends {count}")
    };
    let response = ui
        .add_enabled_ui(has_return, |ui| {
            ui.add_sized(
                [63.0, 22.0],
                egui::Button::new(secondary(caption)).truncate(),
            )
        })
        .inner
        .on_hover_text(format!("{} return send levels", track.title))
        .on_disabled_hover_text("Add another Return track to route sends.");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            has_return,
            format!("Sends for {}", track.title),
        )
    });
    egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for (bus, target) in returns.iter().enumerate() {
                let Some(target) = target.filter(|target| target.id != track.id) else {
                    continue;
                };
                ui.push_id(target.id, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(secondary(&target.title));
                        if let Some(value) = number(
                            ui,
                            gain(bus),
                            0.0..=2.0,
                            0.01,
                            2,
                            &format!("{} to {} send gain", track.title, target.title),
                        ) {
                            input.commands.push(Command::SetSend {
                                track: track.id,
                                bus: bus as u8,
                                value,
                            });
                        }
                        let mut tap = routing["sendPre"][bus].as_bool().unwrap_or(false);
                        if ui.checkbox(&mut tap, "Pre-fader").changed() {
                            input.commands.push(Command::SetSendPre {
                                track: track.id,
                                bus: bus as u8,
                                value: tap,
                            });
                        }
                    });
                });
            }
        });
}

fn slider(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    suffix: &str,
    label: Id,
    name: &str,
) -> Option<f64> {
    let key = label.with("gesture-value");
    let mut value = ui
        .data(|data| data.get_temp::<f64>(key))
        .unwrap_or(original);
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().slider_width = 86.0;
            ui.spacing_mut().slider_rail_height = 3.0;
            let slider = ui.add(
                egui::Slider::new(&mut value, range.clone())
                    .clamping(egui::SliderClamping::Edits)
                    .trailing_fill(true)
                    .fixed_decimals(2)
                    .show_value(false),
            );
            let field = ui.add(
                egui::DragValue::new(&mut value)
                    .range(range)
                    .clamp_existing_to_range(false)
                    .update_while_editing(false)
                    .fixed_decimals(2)
                    .speed(0.01)
                    .suffix(suffix),
            );
            slider.widget_info(|| {
                let mut info = egui::WidgetInfo::slider(true, value, name);
                info.current_text_value = Some(format!("{value:.2}{suffix}"));
                info
            });
            field.widget_info(|| {
                let mut info = egui::WidgetInfo::drag_value(true, value);
                info.label = Some(format!("{name} value"));
                info
            });
            slider.union(field)
        })
        .inner;
    finish_gesture(ui, key, original, value, &response)
}

pub fn number(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
) -> Option<f64> {
    ui.push_id(name, |ui| {
        let key = ui.id().with("number-value");
        let mut value = ui
            .data(|data| data.get_temp::<f64>(key))
            .unwrap_or(original);
        let response = ui
            .add(
                egui::DragValue::new(&mut value)
                    .range(range)
                    .clamp_existing_to_range(false)
                    .speed(speed)
                    .fixed_decimals(decimals)
                    .update_while_editing(false),
            )
            .on_hover_text(format!("Edit {name}"));
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(true, value);
            info.label = Some(name.into());
            info
        });
        finish_gesture(ui, key, original, value, &response)
    })
    .inner
}

fn finish_gesture(
    ui: &Ui,
    key: Id,
    original: f64,
    value: f64,
    response: &egui::Response,
) -> Option<f64> {
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, value));
        return None;
    }
    ui.data_mut(|data| data.remove::<f64>(key));
    ((response.changed() || response.drag_stopped()) && value != original && value.is_finite())
        .then_some(value)
}

fn master(ui: &mut Ui, peak: [f32; 2], playing: bool) {
    ui.vertical(|ui| {
        ui.set_width(98.0);
        ui.label(strong("Master", 13.0));
        let (rect, _) = ui.allocate_exact_size(vec2(94.0, 90.0), Sense::hover());
        let painter = ui.painter();
        let meter = Rect::from_min_max(
            rect.left_top() + vec2(20.0, 3.0),
            rect.right_bottom() - vec2(36.0, 5.0),
        );
        for (meter_index, sample) in peak.into_iter().enumerate() {
            let x = meter.left() + meter_index as f32 * 20.0;
            let rail = Rect::from_min_size(pos2(x, meter.top()), vec2(15.0, meter.height()));
            painter.rect_filled(rail, 2.0, WELL);
            let db = if sample > 0.0 {
                20.0 * sample.log10()
            } else {
                -60.0
            };
            let fraction = (1.0 + db / 60.0).clamp(0.0, 1.0);
            if fraction > 0.0 {
                let level = Rect::from_min_max(
                    pos2(rail.left(), rail.bottom() - rail.height() * fraction),
                    rail.max,
                );
                let tone = if sample >= 1.0 {
                    DANGER
                } else if db >= -6.0 {
                    WARNING
                } else {
                    GREEN
                };
                painter.rect_filled(level, 2.0, tone);
            }
        }
        for ordinate in [0, -12, -24, -48, -60] {
            let y = meter.top() - (ordinate as f32 / 60.0) * meter.height();
            let value = ordinate.to_string().replace('-', "−");
            painter.text(
                pos2(meter.right() + 3.0, y),
                Align2::LEFT_CENTER,
                value,
                numeric(9.0),
                MUTED,
            );
            painter.line_segment(
                [pos2(meter.left() - 5.0, y), pos2(meter.left() - 1.0, y)],
                Stroke::new(1.0, SUBTLE),
            );
        }
        let state = if playing { "Peak dBFS" } else { "Stopped" };
        ui.label(
            RichText::new(state)
                .size(10.0)
                .color(if playing { GREEN } else { MUTED }),
        );
    });
}

#[cfg(test)]
mod tests {
    use eframe::egui::accesskit::{self, Action, ActionData};
    use ndms_project::ProjectDocument;
    use ndms_transport::{MeterMap, TempoMap};
    use serde_json::json;

    use super::*;

    #[test]
    fn send_and_cue_controls_edit_shared_routing_at_both_window_sizes() {
        for size in [vec2(940.0, 620.0), vec2(1600.0, 900.0)] {
            let project = ProjectDocument::new();
            let mut manifest = project.manifest().clone();
            manifest["tracks"] = json!([
                {"name":"Bass", "type":1, "sends":[0.25,0,0,0]},
                {"name":"Room", "type":2, "returnIndex":0}
            ]);
            let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
            let track = session.track_id(0).unwrap();
            let song = Song {
                tracks: ["Bass", "Room"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, title)| Track {
                        id: session.track_id(index).unwrap(),
                        number: index + 1,
                        color: 0,
                        kind: if index == 0 { "MIDI" } else { "Return" },
                        title: title.into(),
                        volume: 1.0,
                        pan: 0.0,
                        mute: false,
                        solo: false,
                        clips: vec![],
                    })
                    .collect(),
                tempo: TempoMap::constant(120.0).unwrap(),
                meter: MeterMap::default(),
                base_bpm: 120.0,
                automated_tempo: false,
                end_beat: 0.0,
                warnings: vec![],
            };
            let ctx = egui::Context::default();
            install(&ctx);
            ctx.enable_accesskit();
            let frame = |session: &ProjectSession, events| {
                let mut input = MixerInput::default();
                let output = &ctx
                    .run(
                        egui::RawInput {
                            events,
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                input =
                                    show(ui, &song, session, Some(track), (&[], [0.0; 2]), false);
                            });
                        },
                    )
                    .platform_output;
                (input, output.accesskit_update.clone().unwrap())
            };

            let (_, tree) = frame(&session, vec![]);
            let (sends, send_button) = node(&tree, "Sends for Bass");
            let (_, pan) = node(&tree, "Bass pan, left to right");
            let (cue, cue_button) = node(&tree, "Cue Bass");
            let sends_bounds = send_button.bounds().unwrap();
            let pan_bounds = pan.bounds().unwrap();
            let cue_bounds = cue_button.bounds().unwrap();
            assert!(sends_bounds.y1 < pan_bounds.y0 && pan_bounds.y1 < cue_bounds.y0);
            assert!(
                cue_bounds.x1 < f64::from(size.x) && cue_bounds.y1 < 163.0,
                "{cue_bounds:?} is outside the mixer after the central panel's 8 px margin"
            );

            let (input, _) = frame(&session, vec![action(cue, Action::Click, None)]);
            assert_eq!(input.commands, [Command::SetCue { track, value: true }]);
            session.apply(session.stamp(), &input.commands).unwrap();
            let (_, menu) = frame(&session, vec![action(sends, Action::Click, None)]);
            let (send_gain, _) = node(&menu, "Bass to Room send gain");
            let (input, tree) = frame(
                &session,
                vec![action(
                    send_gain,
                    Action::SetValue,
                    Some(ActionData::NumericValue(0.5)),
                )],
            );
            assert_eq!(
                input.commands,
                [Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.5
                }]
            );
            assert_eq!(
                node(&tree, "Cue Bass").1.toggled(),
                Some(accesskit::Toggled::True)
            );
            session.apply(session.stamp(), &input.commands).unwrap();
            assert_eq!(session.document().manifest()["tracks"][0]["sends"][0], 0.5);
        }
    }

    fn action(target: accesskit::NodeId, action: Action, data: Option<ActionData>) -> egui::Event {
        egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
            action,
            target,
            data,
        })
    }

    fn node<'a>(
        tree: &'a accesskit::TreeUpdate,
        name: &str,
    ) -> (accesskit::NodeId, &'a accesskit::Node) {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .map(|(id, node)| (*id, node))
            .unwrap_or_else(|| panic!("Missing control {name}"))
    }
}
