// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::collections::BTreeSet;

use eframe::egui::{self, DragValue, Rect, Sense, Ui, pos2, vec2};
use ndms_session::articulation::{ACTION_KINDS, MAX_ACTIONS, MAX_ARTICULATIONS, MAX_MIDI_OFFSET};
use serde_json::{Value, json};

use super::{Draft, articulation_label, enabled, import, number, short_name, swatch, timing};
use crate::song::array;
use crate::theme::role;

pub(super) fn show(ui: &mut Ui, draft: &mut Draft, offset: Option<f64>) {
    text(ui, &mut draft.map["name"], "Map name");
    text(ui, &mut draft.map["instrumentName"], "Instrument name");
    let entries = array(&draft.map["articulations"]);
    let default = draft.map["defaultArticulationId"].as_u64().unwrap_or(0);
    let next = next_id(&draft.map);
    let mut set_default = default;
    egui::ComboBox::from_label(loc("Default articulation"))
        .selected_text(
            entries
                .iter()
                .find(|entry| entry["id"].as_u64() == Some(default))
                .map_or_else(|| "None".into(), articulation_label),
        )
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut set_default, 0, loc("None"));
            for entry in entries {
                if let Some(id) = entry["id"].as_u64() {
                    ui.selectable_value(&mut set_default, id, articulation_label(entry));
                }
            }
        })
        .response
        .on_hover_text(loc(
            "This articulation plays when a note has no available articulation.",
        ));
    let mut edit = None;
    ui.horizontal_wrapped(|ui| {
        let can_add = next.is_some() && entries.len() < MAX_ARTICULATIONS;
        if ui
            .add_enabled(can_add, egui::Button::new(loc("Add articulation")))
            .clicked()
        {
            edit = Some(Change::Add);
        }
        if ui
            .add_enabled(
                can_add && entries.get(draft.selected).is_some_and(Value::is_object),
                egui::Button::new(loc("Copy articulation")),
            )
            .clicked()
        {
            edit = Some(Change::Copy);
        }
        if ui
            .add_enabled(
                !entries.is_empty(),
                egui::Button::new(loc("Remove articulation")),
            )
            .clicked()
        {
            edit = Some(Change::Remove);
        }
        edit = order_controls(ui, "articulation", draft.selected, entries.len())
            .map(Change::Move)
            .or(edit);
    });
    ui.horizontal_wrapped(|ui| {
        for (index, entry) in entries.iter().enumerate() {
            ui.push_id(index, |ui| {
                let label = egui::RichText::new(articulation_label(entry)).color(swatch(entry));
                if ui
                    .selectable_label(index == draft.selected, label)
                    .clicked()
                {
                    draft.selected = index;
                }
            });
        }
    });
    if set_default != default {
        draft.map["defaultArticulationId"] = json!((set_default != 0).then_some(set_default));
    }
    if let Some(edit) = edit {
        change_articulation(draft, edit, next);
    }
    let groups: Vec<_> = array(&draft.map["groups"])
        .iter()
        .filter_map(|group| {
            let id = group["id"].as_u64()?;
            let label = group["name"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map_or_else(|| format!("Group {id}"), str::to_owned);
            Some((id, label))
        })
        .collect();
    if let Some(entry) = draft.map["articulations"]
        .as_array_mut()
        .and_then(|entries| entries.get_mut(draft.selected))
    {
        ui.separator();
        ui.push_id(entry["id"].as_u64().unwrap_or(0), |ui| {
            edit_entry(ui, entry, &groups, offset)
        });
    }
}

#[derive(Clone, Copy)]
enum Change {
    Add,
    Copy,
    Remove,
    Move(usize),
}

fn change_articulation(draft: &mut Draft, change: Change, next: Option<u16>) {
    if draft.map["articulations"].is_null() {
        draft.map["articulations"] = json!([]);
    }
    let Some(entries) = draft.map["articulations"].as_array_mut() else {
        return;
    };
    match change {
        Change::Add | Change::Copy => {
            let Some(next) = next else { return };
            let copying = matches!(change, Change::Copy);
            let mut entry = if copying {
                entries[draft.selected].clone()
            } else {
                json!({"actions":[]})
            };
            let name = if copying {
                format!("{} copy", articulation_label(&entry))
            } else {
                "New articulation".into()
            };
            entry["id"] = json!(next);
            entry["shortName"] = json!(short_name(&name));
            entry["name"] = json!(name);
            draft.selected = if copying {
                draft.selected + 1
            } else {
                entries.len()
            };
            entries.insert(draft.selected, entry);
        }
        Change::Remove => {
            let removed = entries.remove(draft.selected);
            draft.selected = draft.selected.min(entries.len().saturating_sub(1));
            let Some(id) = removed["id"].as_u64() else {
                return;
            };
            if draft.map["defaultArticulationId"].as_u64() == Some(id) {
                draft.map["defaultArticulationId"] = Value::Null;
            }
            let mut retired = retired_ids(&draft.map);
            retired.insert(id);
            if draft.map["metadata"].is_null() || draft.map["metadata"].is_object() {
                draft.map["metadata"]["nota.retiredIds"] = json!(
                    retired
                        .into_iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
        }
        Change::Move(to) => {
            entries.swap(draft.selected, to);
            draft.selected = to;
        }
    }
}

fn retired_ids(map: &Value) -> BTreeSet<u64> {
    map["metadata"]["nota.retiredIds"]
        .as_str()
        .unwrap_or("")
        .split(',')
        .filter_map(|id| id.parse().ok())
        .collect()
}

fn next_id(map: &Value) -> Option<u16> {
    retired_ids(map)
        .into_iter()
        .chain(
            array(&map["articulations"])
                .iter()
                .filter_map(|entry| entry["id"].as_u64()),
        )
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .and_then(|id| u16::try_from(id).ok())
}

fn edit_entry(ui: &mut Ui, entry: &mut Value, groups: &[(u64, String)], offset: Option<f64>) {
    if !entry.is_object() {
        ui.colored_label(role("Warning"), loc("Invalid articulation"));
        return;
    }
    text(ui, &mut entry["name"], "Articulation name");
    text(ui, &mut entry["shortName"], "Short name");
    let mut active = enabled(entry);
    if ui
        .checkbox(&mut active, "Enabled")
        .on_hover_text(loc(
            "Disabled articulations fall back to the default during playback.",
        ))
        .changed()
    {
        entry["enabled"] = json!(active);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(loc("Colour"));
        let mut colour = swatch(entry).to_srgba_unmultiplied();
        if ui
            .color_edit_button_srgba_unmultiplied(&mut colour)
            .changed()
        {
            let [r, g, b, a] = colour;
            entry["colorArgb"] = json!(u32::from_be_bytes([a, r, g, b]));
        }
        if ui.small_button(loc("Reset colour")).clicked() {
            entry["colorArgb"] = Value::Null;
        }
        let mut selected = entry["groupId"].as_u64().unwrap_or(0);
        let previous = selected;
        egui::ComboBox::from_label(loc("Group"))
            .selected_text(
                groups
                    .iter()
                    .find(|(id, _)| *id == selected)
                    .map_or("No group", |(_, label)| label.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, 0, loc("No group"));
                for (id, label) in groups {
                    ui.selectable_value(&mut selected, *id, label);
                }
            });
        if selected != previous {
            entry["groupId"] = json!(selected);
        }
    });
    let trigger = entry["trigger"].as_str().unwrap_or("latching");
    egui::ComboBox::from_label(loc("Trigger"))
        .selected_text(match trigger { "latching" => "Latching", "momentary" => "Momentary", other => other })
        .show_ui(ui, |ui| {
            for (kind, label) in [("latching", "Latching"), ("momentary", "Momentary")] {
                if ui.selectable_label(entry["trigger"].as_str().unwrap_or("latching") == kind, label).clicked() {
                    entry["trigger"] = json!(kind);
                }
            }
        }).response.on_hover_text(loc("Latching sends the switch when the technique changes. Momentary holds the switch with each note."));
    ui.horizontal_wrapped(|ui| {
        milliseconds(
            ui,
            &mut entry["noteOffsetMs"],
            "Note offset ",
            -MAX_MIDI_OFFSET,
            "Adds to the track's MIDI offset. Negative values play earlier.",
        );
        milliseconds(
            ui,
            &mut entry["triggerLeadMs"],
            "Trigger lead ",
            0.0,
            "How early to send the MIDI actions before the shifted note.",
        );
    });
    let extra = number(&entry["noteOffsetMs"]);
    if !active {
        ui.label(loc("Disabled"));
    } else if let Some(track) = offset {
        ui.label(timing("Effective note offset", track, extra));
    } else {
        ui.label(format!(
            "Effective note offset · track MIDI offset {extra:+.1} ms"
        ));
    }
    let colour = swatch(entry);
    edit_actions(ui, &mut entry["actions"], colour);
}

fn text(ui: &mut Ui, field: &mut Value, label: &str) {
    let mut value = field.as_str().unwrap_or("").to_owned();
    ui.horizontal(|ui| {
        ui.label(label);
        if ui
            .add(egui::TextEdit::singleline(&mut value).hint_text(label))
            .changed()
        {
            *field = json!(value);
        }
    });
}

fn milliseconds(ui: &mut Ui, field: &mut Value, label: &str, min: f64, help: &str) {
    let mut value = number(field);
    if ui
        .add(
            DragValue::new(&mut value)
                .range(min..=MAX_MIDI_OFFSET)
                .speed(1.0)
                .prefix(label)
                .suffix(" ms"),
        )
        .on_hover_text(help)
        .changed()
    {
        *field = json!(value);
    }
}

fn order_controls(ui: &mut Ui, item: &str, index: usize, len: usize) -> Option<usize> {
    let up = ui
        .add_enabled(
            index > 0 && index < len,
            egui::Button::new(format!("Move {item} up")),
        )
        .clicked();
    let down = ui
        .add_enabled(
            index + 1 < len,
            egui::Button::new(format!("Move {item} down")),
        )
        .clicked();
    if up {
        Some(index - 1)
    } else if down {
        Some(index + 1)
    } else {
        None
    }
}

fn edit_actions(ui: &mut Ui, field: &mut Value, colour: egui::Color32) {
    ui.label(loc("MIDI actions"));
    let len = array(field).len();
    if ui
        .add_enabled(
            len < MAX_ACTIONS && (field.is_null() || field.is_array()),
            egui::Button::new(loc("Add MIDI action")),
        )
        .clicked()
    {
        if field.is_null() {
            *field = json!([]);
        }
        if let Some(actions) = field.as_array_mut() {
            actions.push(import::action("keyswitch", 0, 24, 100));
        }
    }
    let Some(actions) = field.as_array_mut() else {
        return;
    };
    let mut keyboard = None;
    let mut change = None;
    let count = actions.len();
    for (index, action) in actions.iter_mut().enumerate() {
        if !action.is_object() {
            // ArticulationMapManager.cs:786,817
            ui.colored_label(role("Warning"), loc("Invalid MIDI action"));
            continue;
        }
        ui.push_id(index, |ui| {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{}", index + 1));
                egui::ComboBox::from_id_salt("action-kind")
                    .selected_text(action_kind(&action["kind"]))
                    .show_ui(ui, |ui| {
                        for kind in ACTION_KINDS {
                            if ui
                                .selectable_label(action["kind"] == kind, action_kind(&json!(kind)))
                                .clicked()
                            {
                                action["kind"] = json!(kind);
                            }
                        }
                    })
                    .response
                    .on_hover_text(loc("Actions are sent in this order."));
                let mut channel = action["channel"].as_u64().unwrap_or(0);
                if ui
                    .add(
                        DragValue::new(&mut channel)
                            .range(0..=16)
                            .custom_formatter(|value, _| {
                                if value == 0.0 {
                                    "Note channel".into()
                                } else {
                                    format!("Channel {value:.0}")
                                }
                            }),
                    )
                    .on_hover_text(loc(
                        "0 follows the note's channel. 1–16 explicitly select a MIDI channel.",
                    ))
                    .changed()
                {
                    action["channel"] = json!((channel != 0).then_some(channel));
                }
            });
            match action["kind"].as_str() {
                Some("keyswitch") => {
                    ui.horizontal(|ui| {
                        let focused = midi_data(ui, &mut action["data1"], "Pitch ", true);
                        let velocity = midi_data(ui, &mut action["data2"], "Velocity ", false);
                        if focused || velocity || keyboard.is_none() {
                            keyboard = Some((
                                action["data1"].as_u64().unwrap_or(0) as u8,
                                action["data2"].as_u64().unwrap_or(0) as u8,
                            ));
                        }
                    });
                }
                Some("controlChange") => {
                    midi_data(ui, &mut action["data1"], "Controller ", false);
                    midi_data(ui, &mut action["data2"], "Value ", false);
                }
                Some("programChange") => {
                    midi_data(ui, &mut action["data1"], "Program ", false);
                }
                Some("bankSelectMsb" | "bankSelectLsb") => {
                    midi_data(ui, &mut action["data2"], "Bank value ", false);
                }
                _ => {}
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(to) = order_controls(ui, "action", index, count) {
                    change = Some((index, Some(to)));
                }
                if ui.small_button(loc("Remove action")).clicked() {
                    change = Some((index, None));
                }
            });
        });
    }
    if let Some((index, target)) = change {
        if let Some(target) = target {
            actions.swap(index, target);
        } else {
            actions.remove(index);
        }
    }
    if let Some((pitch, velocity)) = keyboard {
        keyboard_preview(ui, pitch, velocity, colour);
    }
}

fn action_kind(kind: &Value) -> &str {
    match kind.as_str() {
        Some("keyswitch") => "Keyswitch",
        Some("controlChange") => "Control change",
        Some("programChange") => "Program change",
        Some("bankSelectMsb") => "Bank select MSB",
        Some("bankSelectLsb") => "Bank select LSB",
        other => other.unwrap_or("Choose action"),
    }
}

fn midi_data(ui: &mut Ui, field: &mut Value, label: &str, pitch: bool) -> bool {
    let mut value = field.as_u64().unwrap_or(0);
    let mut input = DragValue::new(&mut value).range(0..=127).prefix(label);
    if pitch {
        input = input
            .custom_formatter(|value, _| super::super::note_name(value as u8))
            .custom_parser(|input| {
                let note = input.replace('♯', "#").replace('♭', "b").replace('−', "-");
                ndms_session::parse_rack_midi_note(&note).map(f64::from)
            });
    }
    let response = ui.add(input);
    if response.changed() {
        *field = json!(value);
    }
    response.has_focus() || response.hovered() || response.dragged()
}

// ArticulationEditorLayout.cs:266-290
fn keyboard_preview(ui: &mut Ui, pitch: u8, velocity: u8, colour: egui::Color32) {
    let pitch = pitch.min(127);
    ui.label(format!(
        "Keyswitch {} · velocity {velocity}",
        super::super::note_name(pitch)
    ));
    let (rect, _) = ui.allocate_exact_size(vec2(126.0, 33.0), Sense::hover());
    let mut white = 0.0;
    let octave = pitch / 12 * 12;
    let mut black_keys = Vec::new();
    let natural = if ui.visuals().dark_mode {
        role("TextSecondary")
    } else {
        role("MiniKeyWhite")
    };
    for offset in 0..12 {
        let note = octave + offset;
        if super::super::black_key(note) {
            black_keys.push((white - 0.34, note));
        } else {
            let key = Rect::from_min_size(
                pos2(rect.left() + white * 18., rect.top()),
                vec2(17.0, 33.0),
            );
            ui.painter().rect_filled(
                key,
                1.0,
                if note == pitch {
                    colour
                } else if note <= 127 {
                    natural
                } else {
                    role("SurfaceRaised")
                },
            );
            white += 1.0;
        }
    }
    for (x, note) in black_keys {
        let key = Rect::from_min_size(pos2(rect.left() + x * 18., rect.top()), vec2(10.0, 21.0));
        ui.painter().rect_filled(
            key,
            1.0,
            if note == pitch {
                colour
            } else {
                role("MiniKeyBlack")
            },
        );
    }
}
