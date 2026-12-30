// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, ComboBox, Ui};
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId, TrackOutput};
use serde_json::Value;

use crate::mixer::number;
use crate::palette::ModularTarget;
use crate::settings::Language;
use crate::song::array;
use crate::theme::{self, PANEL, WARNING};
use crate::workspace_ui::detached_keys;
use graph::View;

use super::{StudioInput, index, label, project_tracks, track_name};

mod graph;
pub(crate) use graph::activity::{Activity, RoutingMeters};
pub(crate) use graph::modulate;

pub(super) use graph::Editor as RoutingEditor;

struct Strip<'a> {
    id: TrackId,
    name: String,
    data: &'a Value,
}

fn strips(session: &ProjectSession) -> Vec<Strip<'_>> {
    project_tracks(session)
        .iter()
        .enumerate()
        .filter_map(|(index, data)| {
            Some(Strip {
                id: session.track_id(index)?,
                name: track_name(data, index),
                data,
            })
        })
        .collect()
}

pub(super) fn show(
    editor: &mut RoutingEditor,
    ui: &mut Ui,
    session: &ProjectSession,
    selected_track: Option<TrackId>,
    cue_output: Option<&str>,
    language: Language,
    mut cards: super::ModularCards<'_>,
) -> StudioInput {
    let tr = |s: &'static str| language.text(s);
    let mut input = StudioInput::default();
    let mut keys = detached_keys::ModularKeys {
        shortcuts: cards.shortcuts,
        editable: cards.editable,
        actions: Vec::new(),
    };
    let strips = strips(session);
    let selected = selected_track.and_then(|id| strips.iter().find(|strip| strip.id == id));
    let mut content = |editor: &mut RoutingEditor, ui: &mut Ui, input: &mut StudioInput| {
        theme::panel(PANEL, 10, 7).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(tr("Modular"), 16.0));
                if !strips.is_empty() {
                    let picker = ui.label(theme::secondary(tr("Track")));
                    let master = selected_track == Some(TrackId::MASTER);
                    track_picker(ui, picker.id, &strips, (selected, master), input);
                }
                for (view, label) in [
                    (View::Global, tr("Routing graph")),
                    (
                        View::Track,
                        match language {
                            Language::English => "Track diagram",
                            Language::Japanese => "トラックの配線図",
                        },
                    ),
                ] {
                    if ui.selectable_label(editor.view == view, label).clicked() {
                        editor.toggle(view);
                    }
                }
                let toggle = if editor.detached {
                    match language {
                        Language::English => "Dock Modular",
                        Language::Japanese => "Modular を戻す",
                    }
                } else {
                    match language {
                        Language::English => "Open Modular window",
                        Language::Japanese => "Modular を別ウィンドウで開く",
                    }
                };
                if ui.button(toggle).clicked() {
                    editor.detached = !editor.detached;
                    ui.ctx().request_repaint();
                }
            });
        });

        match editor.view {
            View::Track => {
                let header = cards
                    .headers
                    .as_mut()
                    .filter(|_| !editor.detached)
                    .and_then(|headers| {
                        headers.show(ui, session, cards.activity.map_or(&[], |a| a.peaks), input)
                    });
                let master = selected_track == Some(TrackId::MASTER);
                if let Some(track) = selected
                    .map(|strip| strip.id)
                    .or(master.then_some(TrackId::MASTER))
                {
                    ui.push_id(("track-diagram", track), |ui| {
                        editor.show(
                            ui,
                            session,
                            &strips,
                            (selected_track, language, header),
                            &mut cards,
                            input,
                        );
                    });
                } else {
                    ui.label(theme::secondary(tr("Select a track to edit its routing.")));
                }
            }
            View::Global => editor.show(
                ui,
                session,
                &strips,
                (selected_track, language, None),
                &mut cards,
                input,
            ),
            View::Routes => {
                egui::ScrollArea::vertical()
                    .id_salt("modular-routing")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(strip) = selected {
                            ui.push_id(strip.id, |ui| {
                                main_route(ui, session, strip, &strips, input);
                                send_routes(ui, strip, &strips, input);
                                sidechain_routes(ui, session, strip, cards.editor, input);
                            });
                        } else {
                            ui.label(theme::secondary(tr("Select a track to edit its routing.")));
                        }
                        let ports = &cards.editor.cv_ports;
                        super::cv::show(ui, session, ports, selected.map(|strip| strip.id), input);
                        cue_routes(ui, session, selected, cue_output, input);
                    });
            }
        }
    };
    let focus_detached = std::mem::take(&mut editor.focus_detached);
    if editor.detached {
        let ctx = ui.ctx().clone();
        ui.label(theme::secondary(tr("Modular")));
        let key = ("modular-window", session.stamp().generation);
        let mut open = true;
        crate::window_chrome::MAIN_CHROME.secondary(
            &ctx,
            egui::ViewportId::from_hash_of(key),
            egui::ViewportBuilder::default()
                .with_title("Modular · NDMS")
                .with_inner_size([1000.0, 630.0])
                .with_min_inner_size([440.0, 290.0]),
            language,
            |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    egui::Window::new(tr("Modular"))
                        .id(egui::Id::new(key))
                        .default_size([780.0, 490.0])
                        .min_size([440.0, 290.0])
                        .open(&mut open)
                        .show(ctx, |ui| content(editor, ui, &mut input));
                } else if ctx.input(|input| input.viewport().close_requested()) {
                    open = false;
                } else {
                    let palette = keys.show(ctx, || {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| content(editor, ui, &mut input));
                    });
                    if focus_detached && editor.detached {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    if palette && editor.detached {
                        input.modular_palette = Some(ModularTarget {
                            track: selected_track,
                            position: editor.palette_position(
                                ctx.pointer_hover_pos(),
                                session.stamp(),
                                selected_track,
                            ),
                        });
                    }
                }
            },
        );
        editor.detached &= open;
        if !editor.detached {
            ctx.request_repaint();
        }
    } else {
        content(editor, ui, &mut input);
    }
    if editor.show_scope_windows(
        ui.ctx(),
        session.stamp(),
        cards.cv_readback,
        language,
        &mut keys,
    ) && input.modular_palette.is_none()
    {
        input.modular_palette = Some(ModularTarget {
            track: selected_track,
            position: editor.palette_position(None, session.stamp(), selected_track),
        });
    }
    input.window_actions.extend(keys.actions);
    input
}

fn track_picker(
    ui: &mut Ui,
    id: egui::Id,
    strips: &[Strip<'_>],
    (selected, master): (Option<&Strip<'_>>, bool),
    input: &mut StudioInput,
) {
    let name = match selected {
        Some(strip) => &strip.name,
        None if master => "Master",
        None => "Select a track",
    };
    ComboBox::from_id_salt("source-track")
        .width(150.0)
        .truncate()
        .selected_text(name)
        .show_ui(ui, |ui| {
            for strip in strips {
                if ui
                    .selectable_label(selected.is_some_and(|old| old.id == strip.id), &strip.name)
                    .clicked()
                {
                    input.select_track = Some(strip.id);
                }
            }
            if ui.selectable_label(master, "Master").clicked() {
                input.select_master = true;
            }
        })
        .response
        .labelled_by(id);
}

fn main_route(
    ui: &mut Ui,
    session: &ProjectSession,
    strip: &Strip<'_>,
    strips: &[Strip<'_>],
    input: &mut StudioInput,
) {
    theme::panel(PANEL, 10, 8).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            let caption = ui.label(theme::strong("Main output", 13.0));
            let raw = strip.data["mainOutput"].as_i64();
            let target = raw.and_then(|raw| target_name(session, strips, raw));
            let group = index(&strip.data["groupId"])
                .and_then(|index| session.track_id(index))
                .and_then(|id| strips.iter().find(|target| target.id == id));
            let default = group.map_or("Default · Master".into(), |group| {
                format!("Default · {}", group.name)
            });
            let current = match raw {
                None if strip.data["mainOutput"].is_null() => default.as_str(),
                Some(-1) => "Disconnected",
                Some(-2) => "Master",
                _ => target.unwrap_or("Missing destination"),
            };
            ComboBox::from_id_salt("main-route")
                .width(150.0)
                .truncate()
                .selected_text(current)
                .show_ui(ui, |ui| {
                    let choices = [
                        (raw.is_none(), default.as_str(), TrackOutput::Default),
                        (raw == Some(-2), "Master", TrackOutput::Master),
                        (raw == Some(-1), "Disconnected", TrackOutput::Disconnected),
                    ];
                    for (selected, title, output) in choices {
                        if ui.selectable_label(selected, title).clicked() && !selected {
                            input.commands.push(Command::SetTrackOutput {
                                track: strip.id,
                                output,
                            });
                        }
                    }
                    for destination in strips.iter().filter(|target| target.id != strip.id) {
                        let current = raw.and_then(|raw| track_for_index(session, raw));
                        let selected = current == Some(destination.id);
                        if ui.selectable_label(selected, &destination.name).clicked() && !selected {
                            input.commands.push(Command::SetTrackOutput {
                                track: strip.id,
                                output: TrackOutput::Track {
                                    track: destination.id,
                                },
                            });
                        }
                    }
                })
                .response
                .labelled_by(caption.id);
        });
    });
}

fn send_routes(ui: &mut Ui, strip: &Strip<'_>, strips: &[Strip<'_>], input: &mut StudioInput) {
    theme::panel(PANEL, 10, 8).show(ui, |ui| {
        ui.label(theme::strong("Return sends", 13.0));
        let returns: [Option<&Strip<'_>>; 4] = std::array::from_fn(|bus| {
            strips.iter().find(|target| {
                target.data["type"].as_i64() == Some(2)
                    && index(&target.data["returnIndex"]) == Some(bus)
            })
        });
        if returns.iter().all(Option::is_none) {
            ui.label(theme::secondary("Add a Return track to route a send."));
            return;
        }
        egui::Grid::new("send-buses")
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                ui.label(theme::secondary("Destination"));
                ui.label(theme::secondary("Gain ×"));
                ui.label(theme::secondary("Tap"));
                ui.end_row();
                for (bus, target) in returns.iter().enumerate() {
                    let Some(target) = target.filter(|target| target.id != strip.id) else {
                        continue;
                    };
                    ui.push_id(target.id, |ui| {
                        let gain = send_gain(strip, bus);
                        let pre = strip.data["sendPre"][bus].as_bool().unwrap_or(false);
                        let name = format!("{} · {}", ['A', 'B', 'C', 'D'][bus], target.name);
                        let automated = send_automated(strip, bus);
                        if gain != 0.0 && !automated {
                            ComboBox::from_id_salt("send-destination")
                                .width(132.0)
                                .truncate()
                                .selected_text(&name)
                                .show_ui(ui, |ui| {
                                    ui.label(theme::secondary("Move to return"));
                                    for (other, candidate) in returns.iter().enumerate() {
                                        let Some(candidate) =
                                            candidate.filter(|target| target.id != strip.id)
                                        else {
                                            continue;
                                        };
                                        if other != bus
                                            && send_gain(strip, other) == 0.0
                                            && !send_automated(strip, other)
                                            && ui.selectable_label(false, &candidate.name).clicked()
                                        {
                                            input.commands.extend(move_send(
                                                strip.id,
                                                bus as u8,
                                                other as u8,
                                                gain,
                                                pre,
                                            ));
                                        }
                                    }
                                })
                                .response
                                .on_hover_text(format!(
                                    "Change send destination from {}",
                                    target.name
                                ));
                        } else if automated {
                            ui.add(egui::Label::new(format!("{name} · Automated")).truncate());
                        } else {
                            ui.add(egui::Label::new(name).truncate());
                        }
                        if let Some(value) = number(
                            ui,
                            gain,
                            0.0..=2.0,
                            0.01,
                            2,
                            &format!("{} send gain", target.name),
                        ) {
                            input.commands.push(Command::SetSend {
                                track: strip.id,
                                bus: bus as u8,
                                value,
                            });
                        }
                        let mut tap = pre;
                        if ui.checkbox(&mut tap, "Pre-fader").changed() {
                            input.commands.push(Command::SetSendPre {
                                track: strip.id,
                                bus: bus as u8,
                                value: tap,
                            });
                        }
                    });
                    ui.end_row();
                }
            });
    });
}

fn move_send(track: TrackId, from: u8, to: u8, gain: f64, pre: bool) -> [Command; 4] {
    [
        Command::SetSend {
            track,
            bus: from,
            value: 0.0,
        },
        Command::SetSendPre {
            track,
            bus: from,
            value: false,
        },
        Command::SetSend {
            track,
            bus: to,
            value: gain,
        },
        Command::SetSendPre {
            track,
            bus: to,
            value: pre,
        },
    ]
}

fn send_gain(strip: &Strip<'_>, bus: usize) -> f64 {
    strip.data["sends"][bus].as_f64().unwrap_or(0.0)
}

fn send_automated(strip: &Strip<'_>, bus: usize) -> bool {
    array(&strip.data["automation"]).iter().any(|lane| {
        lane["target"].as_u64() == Some(5)
            && index(&lane["deviceIndex"]) == Some(bus)
            && !array(&lane["points"]).is_empty()
    })
}

fn sidechain_routes(
    ui: &mut Ui,
    session: &ProjectSession,
    strip: &Strip<'_>,
    editor: &crate::devices_editor::DeviceEditor,
    input: &mut StudioInput,
) {
    theme::panel(PANEL, 10, 8).show(ui, |ui| {
        ui.label(theme::strong("Sidechain", 13.0));
        let mut found = false;
        for (slot, device) in array(&strip.data["devices"]).iter().enumerate() {
            let kind = device["builtinKind"]
                .as_i64()
                .and_then(|kind| i32::try_from(kind).ok())
                .filter(|kind| device["pluginId"].is_null() && DeviceKind::builtin_sidechain(*kind))
                .and_then(|kind| ndms_effects::builtin_id(kind as u32))
                .or_else(|| editor.hosted_sidechain_name(session.stamp().generation, device));
            let Some(kind) = kind else {
                continue;
            };
            let Some(device_id) = session.device_id(strip.id, DeviceKind::Audio, slot) else {
                continue;
            };
            found = true;
            let title = label(&device["name"])
                .or_else(|| label(&device["pluginName"]))
                .unwrap_or(kind);
            ui.push_id(device_id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let caption = ui.label(format!("{} · {}", slot + 1, title));
                    input
                        .commands
                        .extend(crate::devices_editor::sidechain::effect(
                            ui,
                            session,
                            strip.id,
                            device_id,
                            slot,
                            device,
                            (caption.id, "Off"),
                        ));
                });
            });
        }
        if !found {
            ui.label(theme::secondary(
                "No top-level sidechain-capable effects on this track.",
            ));
        }
    });
}

fn cue_routes(
    ui: &mut Ui,
    session: &ProjectSession,
    selected: Option<&Strip<'_>>,
    cue_output: Option<&str>,
    input: &mut StudioInput,
) {
    theme::panel(PANEL, 10, 8).show(ui, |ui| {
        ui.label(theme::strong("Cue", 13.0));
        ui.horizontal_wrapped(|ui| {
            if let Some(strip) = selected {
                let mut value = strip.data["cue"].as_bool().unwrap_or(false);
                let checkbox = ui.checkbox(&mut value, "Cue this track");
                crate::midi_monitor::cue_learn::menu(&checkbox, Some(strip.id));
                if checkbox.changed() {
                    input.commands.push(Command::SetCue {
                        track: strip.id,
                        value,
                    });
                }
            }
            ui.label(theme::secondary("Cue gain ×"));
            let volume = session.document().manifest()["mixer"]["cueVolume"]
                .as_f64()
                .unwrap_or(1.0);
            if let Some(value) = number(ui, volume, 0.0..=2.0, 0.01, 2, "Cue gain") {
                input.commands.push(Command::SetCueVolume { value });
            }
        });
        if let Some(output) = cue_output {
            ui.label(theme::secondary(format!("Output · {output}")));
        } else {
            ui.label(
                theme::secondary("Separate Cue playback is unavailable on the current output.")
                    .color(WARNING),
            );
        }
    });
}

fn track_for_index(session: &ProjectSession, index: i64) -> Option<TrackId> {
    session.track_id(usize::try_from(index).ok()?)
}

fn target_name<'a>(
    session: &ProjectSession,
    strips: &'a [Strip<'_>],
    index: i64,
) -> Option<&'a str> {
    let destination = track_for_index(session, index)?;
    strips
        .iter()
        .find(|target| target.id == destination)
        .map(|target| target.name.as_str())
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;

    #[test]
    fn move_send_preserves_gain_and_tap_in_one_undo() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([
            {"type":0, "name":"Source", "sends":[0.75,0,0,0], "sendPre":[true,false,false,false]},
            {"type":2, "name":"Room", "returnIndex":0},
            {"type":2, "name":"Echo", "returnIndex":1}
        ]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        session
            .apply(session.stamp(), &move_send(track, 0, 1, 0.75, true))
            .unwrap();
        let changed = &session.document().manifest()["tracks"][0];
        assert_eq!(changed["sends"], json!([0.0, 0.75, 0, 0]));
        assert_eq!(changed["sendPre"], json!([false, true, false, false]));
        session.undo(session.stamp()).unwrap();
        let restored = &session.document().manifest()["tracks"][0];
        assert_eq!(restored["sends"], json!([0.75, 0, 0, 0]));
        assert_eq!(restored["sendPre"], json!([true, false, false, false]));
    }
}
