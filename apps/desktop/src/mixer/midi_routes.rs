// SPDX-License-Identifier: AGPL-3.0-only
// MIDI routes overview follows Nota's MidiRoutesPanel.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::collections::BTreeMap;

use ndms_session::{DeviceKind, MidiInputRouting, external_midi_route};

use super::*;
use crate::devices_editor::chain_rows;
use crate::midi_monitor::ports;

struct Route<'a> {
    track: TrackId,
    name: String,
    sources: Vec<(String, String)>,
    destination: (String, String),
    output_uid: Option<&'a str>,
}

pub(super) fn show(
    ui: &mut Ui,
    song: &Song,
    session: &ProjectSession,
    selected: Option<MixerSelection>,
    input: &mut MixerInput,
) {
    let manifest = session.document().manifest();
    let tracks = array(&manifest["tracks"]);
    let endpoints = ports::overview(ui.ctx());
    let rows: Vec<_> = song
        .tracks
        .iter()
        .filter(|track| track.kind == "MIDI")
        .filter_map(|track| {
            let saved = tracks.get(session.track_index(track.id)?)?;
            let mut sources = match MidiInputRouting::from_track(saved) {
                MidiInputRouting::All(0) => vec![(String::new(), "In · No input".to_owned())],
                MidiInputRouting::All(mask) => vec![(
                    "all".into(),
                    format!("In · All inputs · {}", channels(mask)),
                )],
                MidiInputRouting::Ports(ports) if ports.is_empty() => {
                    vec![(String::new(), "In · No input".to_owned())]
                }
                MidiInputRouting::Ports(ports) => ports
                    .into_iter()
                    .map(|port| {
                        (
                            format!("port:{}", port.uid),
                            format!(
                                "In · {}",
                                endpoints.input(
                                    saved,
                                    &port.uid,
                                    &format!(" · {}", channels(port.channels))
                                )
                            ),
                        )
                    })
                    .collect(),
            };
            sources.extend(midi_input::source_indices(saved).iter().map(|source| {
                let current = source
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| session.track_id(index))
                    .and_then(|id| song.track(id))
                    .filter(|source| source.kind == "MIDI" && source.id != track.id);
                current.map_or_else(
                    || (String::new(), "From · Missing MIDI source track".to_owned()),
                    |from| {
                        (
                            format!("track:{}", u64::from(from.id)),
                            format!("From · {}", from.title),
                        )
                    },
                )
            }));
            let (destination, output_uid) = if saved["instrument"]["kind"].as_i64() == Some(19) {
                let settings = &saved["instrument"]["externalMidi"];
                let route = external_midi_route(manifest, settings);
                let output_uid = route
                    .and_then(|route| route["outputUid"].as_str())
                    .filter(|uid| !uid.is_empty());
                (
                    external_destination(settings, route, output_uid, &endpoints),
                    output_uid,
                )
            } else {
                let name = chain_rows(session, track.id, saved, DeviceKind::Instrument)
                    .next()
                    .map(|(_, name, _)| name)
                    .unwrap_or_else(|| "No instrument".into());
                ((String::new(), format!("Out · {name}")), None)
            };
            Some(Route {
                track: track.id,
                name: track.title.clone(),
                sources,
                destination,
                output_uid,
            })
        })
        .collect();
    let id = Id::new(("mixer-route-filters", session.stamp().generation));
    let (mut source, mut destination) =
        ui.data(|data| data.get_temp::<(String, String)>(id).unwrap_or_default());
    ui.label(strong(loc("MIDI routes"), 13.0));
    ui.horizontal(|ui| {
        let width = (ui.available_width() - ui.spacing().item_spacing.x).max(0.0) / 2.0;
        filter(
            ui,
            "MIDI route source",
            "Any source",
            width,
            &mut source,
            rows.iter().flat_map(|row| &row.sources),
        );
        filter(
            ui,
            "MIDI route destination",
            "Any destination",
            width,
            &mut destination,
            rows.iter().map(|row| &row.destination),
        );
    });
    let output = destination.strip_prefix("port:");
    let height =
        (ui.available_height() - ui.spacing().interact_size.y - 2.0 * ui.spacing().item_spacing.y)
            .max(65.0);
    egui::ScrollArea::vertical()
        .id_salt("mixer-routes-list")
        .max_height(height)
        .show(ui, |ui| {
            let mut shown = false;
            for row in &rows {
                if !source.is_empty() && !row.sources.iter().any(|(key, _)| key == &source)
                    || !destination.is_empty()
                        && row.destination.0 != destination
                        && output.is_none_or(|uid| row.output_uid != Some(uid))
                {
                    continue;
                }
                shown = true;
                let row_id = ("mixer-midi-route", ui.layer_id(), row.track);
                ui.scope_builder(egui::UiBuilder::new().id(row_id), |ui| {
                    let selection = MixerSelection::Track(row.track);
                    let text = row
                        .sources
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .chain([row.destination.1.as_str()])
                        .collect::<Vec<_>>()
                        .join("\n");
                    let response = ui.add_sized(
                        vec2(ui.available_width(), 0.0),
                        egui::Button::selectable(
                            selected == Some(selection),
                            format!("{}\n{text}", row.name),
                        )
                        .wrap(),
                    );
                    response.widget_info(|| {
                        let mut info = egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            response.enabled(),
                            selected == Some(selection),
                            format!("MIDI route for {}", row.name),
                        );
                        info.current_text_value = Some(text.clone());
                        info
                    });
                    if project_focus(ui, response).clicked() {
                        input.selection = Some(selection);
                    }
                    ui.separator();
                });
            }
            if !shown {
                ui.label(secondary(loc("No matching MIDI routes")));
            }
        });
    ui.data_mut(|data| data.insert_temp(id, (source, destination)));
}

fn filter<'a>(
    ui: &mut Ui,
    name: &str,
    any: &str,
    width: f32,
    selected: &mut String,
    choices: impl Iterator<Item = &'a (String, String)>,
) {
    let mut items = BTreeMap::new();
    for (key, label) in choices.filter(|(key, _)| !key.is_empty()) {
        items.entry(key.as_str()).or_insert(label.as_str());
    }
    let label = items.get(selected.as_str()).copied().unwrap_or_else(|| {
        selected.clear();
        any
    });
    let response = egui::ComboBox::from_id_salt(name)
        .width((width - 8.0).max(40.0))
        .truncate()
        .selected_text(label)
        .show_ui(ui, |ui| {
            ui.set_max_width(260.0);
            if ui.selectable_label(selected.is_empty(), any).clicked() {
                selected.clear();
            }
            for (key, label) in items {
                if ui
                    .add(egui::Button::selectable(*selected == key, label).truncate())
                    .clicked()
                {
                    *selected = key.to_owned();
                }
            }
        })
        .response
        .on_hover_text(name);
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, response.enabled(), name);
        info.current_text_value = Some(label.to_owned());
        info
    });
    project_focus(ui, response);
}

pub(crate) fn channels(mask: u16) -> String {
    if mask == u16::MAX {
        "All channels".into()
    } else if mask == 0 {
        "No channels".into()
    } else {
        let channels = (0..16)
            .filter(|index| mask & (1 << index) != 0)
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!("Ch {channels}")
    }
}

fn external_destination(
    settings: &Value,
    route: Option<&Value>,
    uid: Option<&str>,
    endpoints: &ports::Ports,
) -> (String, String) {
    let role = settings["roleId"].as_str().filter(|id| !id.is_empty());
    let channel = match settings["channel"].as_u64().unwrap_or(1) {
        0 => "Keep channels".into(),
        ch @ 1..=16 => format!("Ch {ch}"),
        _ => "Invalid channel".into(),
    };
    match (role, uid) {
        (Some(id), _) if route.is_none() => (
            format!("role:{id}"),
            format!("Out · Missing output role {id} · {channel}"),
        ),
        (Some(id), uid) => {
            let name = route.and_then(|role| role["name"].as_str()).unwrap_or(id);
            let port = uid.map_or_else(
                || "Unbound".to_owned(),
                |uid| {
                    endpoints.output(
                        uid,
                        route.and_then(|route| route["outputName"].as_str()),
                        "",
                    )
                },
            );
            (
                format!("role:{id}"),
                format!("Out · {name} · {port} · {channel}"),
            )
        }
        (None, Some(uid)) => {
            let name = endpoints.output(
                uid,
                settings["outputName"].as_str(),
                &format!(" · {channel}"),
            );
            (format!("port:{uid}"), format!("Out · {name}"))
        }
        (None, None) => (String::new(), format!("Out · No MIDI output · {channel}")),
    }
}
