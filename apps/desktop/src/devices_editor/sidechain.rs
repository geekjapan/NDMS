// SPDX-License-Identifier: AGPL-3.0-only
// Source choices follow Nota's SidechainSourcePicker and F0442 (ea4778c2).

use crate::settings::loc;
use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui::{Id, Ui};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};
use serde_json::Value;

use super::{array, track_name};

#[derive(Clone, Copy)]
pub(super) struct Route {
    source: Option<usize>,
    part: i64,
    pre: bool,
    instrument_only: bool,
    carrier: bool,
}

impl Route {
    pub(super) fn track(row: &Value) -> Self {
        Self {
            instrument_only: row["builtinKind"] == 10,
            carrier: false,
            source: row["sidechainSource"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok()),
            part: row["sidechainPart"].as_i64().unwrap_or(-1),
            pre: row["sidechainTapPre"].as_bool().unwrap_or(false),
        }
    }

    fn caption(self, tracks: &[Value], internal: &str, info: Option<&Parts>) -> String {
        match self.source {
            None => internal.to_owned(),
            Some(index) => match tracks.get(index) {
                None => "Missing source".into(),
                Some(track) => {
                    let name = track_name(track, index);
                    if self.part == -1 {
                        name
                    } else {
                        let part = usize::try_from(self.part)
                            .ok()
                            .and_then(|part| info?.names.get(part));
                        format!("{name} · {}", part.map_or("Missing part", String::as_str))
                    }
                }
            },
        }
    }

    pub(super) fn carrier(row: &Value) -> Self {
        Self {
            carrier: true,
            ..Self::track(row)
        }
    }

    pub(super) fn rack(row: Option<&Value>, kind: i32) -> Self {
        Self {
            instrument_only: kind == 10,
            carrier: false,
            source: row.and_then(|row| usize::try_from(row["source"].as_u64()?).ok()),
            part: row.and_then(|row| row["part"].as_i64()).unwrap_or(-1),
            pre: row.map_or_else(
                || DeviceKind::builtin_sidechain_tap_pre(kind),
                |row| row["tapPre"].as_bool().unwrap_or(false),
            ),
        }
    }
}

pub(super) struct Change {
    pub(super) source: Option<TrackId>,
    pub(super) part: Option<u8>,
    pub(super) pre: Option<bool>,
}

pub(crate) fn effect(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    device: DeviceId,
    slot: usize,
    row: &Value,
    label: (Id, &str),
) -> Option<Command> {
    let kind = super::builtin_kind(DeviceKind::Audio, row)?;
    let parts = kind == -1
        || DeviceKind::builtin_sidechain_part(kind, |index| {
            row["params"][index].as_f64().map(|value| value as f32)
        });
    let change = picker(ui, session, track, Route::track(row), label, parts, parts)?;
    Some(if change.part.is_none() && change.pre.is_none() {
        Command::SetDeviceSidechain {
            device,
            source: change.source,
        }
    } else {
        Command::SetTrackSidechain {
            track,
            device_index: Some(slot),
            source: change.source,
            part: change.part,
            tap_pre: change.pre,
            gain_db: None,
        }
    })
}

/// The key of an instrument that listens to another track.
pub(crate) fn instrument(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    device: DeviceId,
    row: &Value,
    label: (Id, &str),
) -> Option<Command> {
    let change = picker(ui, session, track, Route::track(row), label, true, false)?;
    Some(Command::SetInstrumentSidechain {
        device,
        source: change.source,
        part: change.part,
    })
}

/// The place of a detector inside a rack, as the rack's owner stores it.
#[derive(Clone, Copy)]
pub(crate) struct Nested {
    pub(crate) host: i32,
    pub(crate) chain: usize,
    pub(crate) slot: usize,
    pub(crate) kind: i32,
}

pub(crate) fn nested(
    ui: &mut Ui,
    session: &ProjectSession,
    owner: TrackId,
    at: Nested,
    label: (Id, &str),
) -> Option<RackEdit> {
    let manifest = session.document().manifest();
    let bus = if owner == TrackId::MASTER {
        &manifest["master"]
    } else {
        &manifest["tracks"][session.track_index(owner)?]
    };
    let row = array(&bus["nestedSidechains"]).iter().find(|row| {
        row["host"].as_i64().unwrap_or(0) == i64::from(at.host)
            && row["chain"].as_u64().unwrap_or(0) == at.chain as u64
            && row["slot"].as_u64().unwrap_or(0) == at.slot as u64
    });
    let route = Route::rack(row, at.kind);
    let change = picker(ui, session, owner, route, label, true, true)?;
    Some(RackEdit::SetSidechain {
        chain: at.chain,
        slot: at.slot,
        source: change.source,
        part: change.part,
        tap_pre: change.pre,
    })
}

/// The level of the key in front of an audio detector.
pub(crate) fn gain(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    slot: usize,
    row: &Value,
) -> Option<Command> {
    let kind = super::builtin_kind(DeviceKind::Audio, row)?;
    let route = Route::track(row);
    let source = route.source.and_then(|index| session.track_id(index))?;
    let part = match route.part {
        -1 => None,
        part => Some(u8::try_from(part).ok()?),
    };
    if kind != -1
        && !DeviceKind::builtin_sidechain_part(kind, |index| {
            row["params"][index].as_f64().map(|value| value as f32)
        })
    {
        return None;
    }
    let current = row["sidechainGain"].as_f64().unwrap_or(0.);
    ui.label("Key gain dB");
    let next = crate::mixer::number(ui, current, -24.0..=24.0, 0.2, 1, "Key gain dB")?;
    Some(Command::SetTrackSidechain {
        track,
        device_index: Some(slot),
        source: Some(source),
        part,
        tap_pre: None,
        gain_db: Some(next),
    })
}

pub(super) fn hosted(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    card: super::Card<'_>,
    supported: bool,
    full: bool,
    commands: &mut Vec<Command>,
) {
    let row = card.value;
    let current = Route::track(row);
    if !full || !supported {
        if supported || current.source.is_some() {
            let parts = (current.part >= 0).then(|| part_catalog(ui, session));
            let caption = current.caption(
                array(&session.document().manifest()["tracks"]),
                "Off",
                parts.as_ref().and_then(|parts| parts.get(&current.source?)),
            );
            let label = if supported {
                "Sidechain"
            } else {
                "Saved sidechain (unavailable)"
            };
            ui.label(crate::theme::secondary(format!("{label} · {caption}")));
            if !supported && ui.small_button("Disconnect sidechain").clicked() {
                commands.push(Command::SetDeviceSidechain {
                    device: card.id,
                    source: None,
                });
            }
        }
        return;
    }
    let label = ui.label("Sidechain");
    ui.horizontal_wrapped(|ui| {
        commands.extend(effect(
            ui,
            session,
            track,
            card.id,
            card.slot,
            row,
            (label.id, "Off"),
        ));
    });
    ui.horizontal_wrapped(|ui| {
        use crate::mixer::number;
        let gain = row["sidechainGain"].as_f64().unwrap_or(0.);
        let mix = row["sidechainMix"].as_f64().unwrap_or(1.);
        ui.label("Key dB");
        let next_gain = number(ui, gain, -24.0..=24.0, 0.1, 1, "Sidechain gain");
        ui.label(loc("Mix %"));
        let next_mix = number(ui, mix * 100., 0.0..=100.0, 1., 1, "Sidechain mix");
        if next_gain.is_some() || next_mix.is_some() {
            commands.push(Command::SetHostedSidechainLevels {
                device: card.id,
                gain_db: next_gain.unwrap_or(gain),
                mix: next_mix.map_or(mix, |value| value / 100.),
            });
        }
    });
}

pub(super) fn picker(
    ui: &mut Ui,
    session: &ProjectSession,
    owner: TrackId,
    current: Route,
    (label, internal): (Id, &str),
    parts: bool,
    tap: bool,
) -> Option<Change> {
    let tracks = array(&session.document().manifest()["tracks"]);
    let stamp = session.stamp();
    let catalog = (parts && current.part >= 0).then(|| part_catalog(ui, session));
    let part_info = |index| catalog.as_ref().and_then(|parts| parts.get(&index));
    let caption = current.caption(tracks, internal, current.source.and_then(part_info));

    let mut change = None;
    let width = ui.available_size_before_wrap().x.clamp(80.0, 185.0);
    let salt = ("sidechain-source", stamp.generation, stamp.revision);
    crate::theme::menu::choices(ui, salt, &caption, width, |ui| {
        let catalog = parts.then(|| part_catalog(ui, session));
        let routes = session.sidechain_routes();
        let available = |index, part| {
            routes.len() < ndms_session::SIDECHAIN_ROUTE_CAPACITY || routes.contains(&(index, part))
        };

        if ui
            .selectable_label(current.source.is_none(), internal)
            .clicked()
            && current.source.is_some()
        {
            change = Some(Change {
                source: None,
                part: None,
                pre: None,
            });
        }
        // A parent group's audio already contains this vocoder's output.
        let mut parents = Vec::new();
        if current.carrier {
            let mut index = session.track_index(owner);
            while let Some(parent) = index.and_then(|i| tracks.get(i)?["groupId"].as_u64()) {
                let parent = parent as usize;
                if parents.contains(&parent) || !tracks.get(parent).is_some_and(|t| t["type"] == 3)
                {
                    break;
                }
                parents.push(parent);
                index = Some(parent);
            }
        }
        for (index, track) in tracks.iter().enumerate() {
            if current.instrument_only && track["type"] != 1 {
                continue;
            }
            if parents.contains(&index) {
                continue;
            }

            let Some(source) = session.track_id(index).filter(|source| *source != owner) else {
                continue;
            };
            let selected = current.source == Some(index);
            if choice(
                ui,
                selected && current.part == -1,
                current.carrier,
                track_name(track, index),
                available(index, -1),
                "All sidechain routes are in use.",
            ) {
                change = Some(Change {
                    source: Some(source),
                    part: None,
                    pre: None,
                });
            }
            if let Some(info) = catalog.as_ref().and_then(|parts| parts.get(&index)) {
                ui.indent(("sidechain-parts", source), |ui| {
                    for (part, name) in info.names.iter().enumerate() {
                        let Ok(part) = u8::try_from(part) else { break };
                        let index_part = i64::from(part);
                        if choice(
                            ui,
                            selected && current.part == index_part,
                            current.carrier,
                            name,
                            info.playable && available(index, index_part),
                            if info.playable {
                                "All sidechain routes are in use."
                            } else {
                                "This instrument's parts are unavailable."
                            },
                        ) {
                            change = Some(Change {
                                source: Some(source),
                                part: Some(part),
                                pre: None,
                            });
                        }
                    }
                });
            }
        }
        if change.is_some() {
            ui.close();
        }
    })
    .labelled_by(label);

    if tap
        && let Some(index) = current.source
        && let Some(source) = session.track_id(index).filter(|source| *source != owner)
    {
        let part = u8::try_from(current.part).ok();
        let usable = current.part == -1
            || part.is_some_and(|part| {
                part_info(index)
                    .is_some_and(|info| info.playable && usize::from(part) < info.names.len())
            });
        let tap = if current.pre { "Pre FX" } else { "Post FX" };
        if ui
            .add_enabled(usable, eframe::egui::Button::new(tap))
            .on_hover_text("Switch the sidechain tap between Pre FX and Post FX.")
            .clicked()
        {
            change = Some(Change {
                source: Some(source),
                part,
                pre: Some(!current.pre),
            });
        }
    }
    change
}

fn choice(
    ui: &mut Ui,
    selected: bool,
    allow_reselect: bool,
    name: impl Into<eframe::egui::WidgetText>,
    enabled: bool,
    reason: &str,
) -> bool {
    let response = ui.add_enabled(enabled, eframe::egui::Button::selectable(selected, name));
    let response = if enabled {
        response
    } else {
        response.on_disabled_hover_text(reason)
    };
    response.clicked() && (allow_reselect || !selected)
}

struct Parts {
    names: Vec<String>,
    playable: bool,
}

fn part_catalog(ui: &Ui, session: &ProjectSession) -> Arc<BTreeMap<usize, Parts>> {
    type Catalog = Arc<BTreeMap<usize, Parts>>;
    let id = Id::new("sidechain-part-catalog");
    let stamp = session.stamp();
    if let Some((_, catalog)) = ui
        .ctx()
        .data_mut(|data| data.get_temp::<(Stamp, Catalog)>(id))
        .filter(|(cached, _)| *cached == stamp)
    {
        return catalog;
    }
    let mut budget = ndms_racks::RackReadBudget::default();
    let catalog: Catalog = Arc::new(
        array(&session.document().manifest()["tracks"])
            .iter()
            .enumerate()
            .filter_map(|(index, track)| {
                let instrument = &track["instrument"];
                if track["type"] != 1
                    || (!instrument["pluginId"].is_null() && instrument["pluginId"] != "")
                {
                    return None;
                }
                let names = match instrument["kind"].as_i64()? {
                    12 => [
                        "Kick",
                        "Snare",
                        "Clap",
                        "Rim",
                        "Closed Hat",
                        "Open Hat",
                        "Tom",
                        "Perc",
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, voice)| format!("{} {voice}", index + 1))
                    .collect(),
                    3 | 4 => {
                        let rack =
                            session.device_id_at_track_index(index, DeviceKind::Instrument, 0)?;
                        let rack = session.rack_state_with_budget(rack, &mut budget).ok()?;
                        rack.chains
                            .iter()
                            .enumerate()
                            .map(|(index, chain)| {
                                if !chain.name.is_empty() {
                                    chain.name.clone()
                                } else if rack.kind == ndms_racks::RackKind::Drum
                                    && chain.trigger >= 0
                                {
                                    format!("Pad {}", chain.trigger)
                                } else {
                                    format!("Chain {}", index + 1)
                                }
                            })
                            .collect()
                    }
                    _ => return None,
                };
                let playable = instrument["bypassed"] != true
                    && track["frozenState"].as_str().is_none_or(str::is_empty);
                Some((index, Parts { names, playable }))
            })
            .collect(),
    );
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, (stamp, Arc::clone(&catalog))));
    catalog
}

#[cfg(test)]
mod tests;
