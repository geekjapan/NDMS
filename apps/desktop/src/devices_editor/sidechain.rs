// SPDX-License-Identifier: AGPL-3.0-only
// Source choices follow Nota's SidechainSourcePicker and F0442 (ea4778c2).

use crate::settings::loc;
use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui::{Id, Ui};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};
use serde_json::Value;

use super::{array, track_name};

#[derive(Clone, Copy, PartialEq)]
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
            instrument_only: matches!(row["builtinKind"].as_i64(), Some(10 | 30)),
            carrier: false,
            source: row["sidechainSource"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok()),
            part: row["sidechainPart"].as_i64().unwrap_or(-1),
            pre: row["sidechainTapPre"].as_bool().unwrap_or(false),
        }
    }

    pub(super) fn source(self) -> Option<usize> {
        self.source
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
            instrument_only: matches!(kind, 10 | 30),
            carrier: kind == 26,
            source: row.and_then(|row| usize::try_from(row["source"].as_u64()?).ok()),
            part: row.and_then(|row| row["part"].as_i64()).unwrap_or(-1),
            pre: row.map_or_else(
                || DeviceKind::builtin_sidechain_tap_pre(kind),
                |row| row["tapPre"].as_bool().unwrap_or(false),
            ),
        }
    }
}

/// The saved key of an audio device inside a rack.
pub(super) fn rack_row(bus: &Value, host: i32, chain: usize, slot: usize) -> Option<&Value> {
    array(&bus["nestedSidechains"]).iter().find(|row| {
        row["host"].as_i64().unwrap_or(0) == i64::from(host)
            && row["chain"].as_u64().unwrap_or(0) == chain as u64
            && row["slot"].as_u64().unwrap_or(0) == slot as u64
    })
}

pub(crate) struct Change {
    pub(crate) source: Option<TrackId>,
    pub(crate) part: Option<u8>,
    pub(crate) pre: Option<bool>,
}

impl Change {
    fn command(self, track: TrackId, device: DeviceId, slot: usize) -> Command {
        if self.part.is_none() && self.pre.is_none() {
            Command::SetDeviceSidechain {
                device,
                source: self.source,
            }
        } else {
            Command::SetTrackSidechain {
                track,
                device_index: Some(slot),
                source: self.source,
                part: self.part,
                tap_pre: self.pre,
                gain_db: None,
            }
        }
    }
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
    let parts = takes_parts(row)?;
    let change = picker(ui, session, track, Route::track(row), label, parts, parts)?;
    Some(change.command(track, device, slot))
}

/// The same sources as items of a menu that is already open.
pub(super) fn menu_rows(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    card: super::Card<'_>,
    prefix: &str,
) -> Option<Command> {
    let parts = takes_parts(card.value)?;
    let change = sources(ui, session, track, Route::track(card.value), parts, prefix)?;
    Some(change.command(track, card.id, card.slot))
}

fn takes_parts(row: &Value) -> Option<bool> {
    let kind = super::builtin_kind(DeviceKind::Audio, row)?;
    Some(
        kind == -1
            || DeviceKind::builtin_sidechain_part(kind, |index| {
                row["params"][index].as_f64().map(|value| value as f32)
            }),
    )
}

/// Whether the card shows the source. The other panels with a key hold their own menu.
pub(super) fn card_picks_source(kind: i32) -> bool {
    !matches!(kind, 10 | 19 | 22 | 26 | 27 | 29) && DeviceKind::builtin_sidechain(kind)
}

/// The card's source menu. A Compressor also switches its detector to the new key.
pub(super) fn card(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    card: super::Card<'_>,
    commands: &mut Vec<Command>,
) {
    let label = ui.label(crate::theme::secondary(loc("Sidechain source")));
    let change = effect(
        ui,
        session,
        track,
        card.id,
        card.slot,
        card.value,
        (label.id, "Internal"),
    );
    let enable_key = super::kind(card) == Some(1)
        && card.value["params"][19].as_f64().is_some_and(|v| v < 0.5)
        && matches!(
            &change,
            Some(
                Command::SetDeviceSidechain {
                    source: Some(_),
                    ..
                } | Command::SetTrackSidechain {
                    source: Some(_),
                    tap_pre: None,
                    ..
                }
            )
        );
    commands.extend(change);
    if enable_key {
        commands.push(Command::SetDeviceParameter {
            device: card.id,
            index: 19,
            value: 1.,
        });
    }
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
    /// Whether the detector can take a part and a tap. The keys of Auto Shift, Color and Shifter
    /// are the notes of a whole track.
    pub(crate) parts: bool,
}

impl Nested {
    pub(super) fn route(self, session: &ProjectSession, owner: TrackId) -> Option<Route> {
        let manifest = session.document().manifest();
        let bus = if owner == TrackId::MASTER {
            &manifest["master"]
        } else {
            &manifest["tracks"][session.track_index(owner)?]
        };
        let row = rack_row(bus, self.host, self.chain, self.slot);
        Some(Route::rack(row, self.kind))
    }
}

pub(crate) fn nested(
    ui: &mut Ui,
    session: &ProjectSession,
    owner: TrackId,
    at: Nested,
    label: (Id, &str),
) -> Option<RackEdit> {
    let route = at.route(session, owner)?;
    let change = picker(ui, session, owner, route, label, at.parts, at.parts)?;
    Some(RackEdit::SetSidechain {
        chain: at.chain,
        slot: at.slot,
        source: change.source,
        part: change.part,
        tap_pre: change.pre,
    })
}

/// A key as the popup of its cable edits it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Key {
    route: Route,
    /// The level in front of an audio detector.
    gain: Option<f64>,
    parts: bool,
    tap: bool,
}

/// What a popup shows, and the key it was opened for.
#[derive(Clone, Copy)]
struct Draft {
    from: Key,
    to: Key,
}

fn draft_id() -> Id {
    Id::new("sidechain-key-draft")
}

/// Starts the next popup from the saved key.
pub(crate) fn forget_draft(ui: &Ui) {
    ui.data_mut(|data| data.remove::<Draft>(draft_id()));
}

impl Key {
    pub(crate) fn effect(row: &Value) -> Option<Self> {
        let kind = super::builtin_kind(DeviceKind::Audio, row)?;
        let audio = kind == -1
            || DeviceKind::builtin_sidechain_part(kind, |index| {
                row["params"][index].as_f64().map(|value| value as f32)
            });
        Some(Self {
            route: Route::track(row),
            gain: audio.then(|| row["sidechainGain"].as_f64().unwrap_or(0.)),
            parts: audio,
            tap: audio,
        })
    }

    pub(crate) fn instrument(row: &Value) -> Self {
        Self {
            route: Route::track(row),
            gain: None,
            parts: true,
            tap: false,
        }
    }

    pub(crate) fn nested(session: &ProjectSession, owner: TrackId, at: Nested) -> Option<Self> {
        Some(Self {
            route: at.route(session, owner)?,
            gain: None,
            parts: at.parts,
            tap: at.parts,
        })
    }

    /// Edits a copy. Returns the changed route and level once they are applied, after Nota
    /// ModularView.GlobalSidechain.cs 83-150 at ea4778c2.
    pub(crate) fn inspect(
        self,
        ui: &mut Ui,
        session: &ProjectSession,
        owner: TrackId,
        label: (Id, &str),
        apply: &str,
    ) -> Option<(Change, Option<f64>)> {
        let mut to = ui
            .data(|data| data.get_temp::<Draft>(draft_id()))
            .filter(|draft| draft.from == self)
            .map_or(self, |draft| draft.to);
        if let Some(change) = picker(ui, session, owner, to.route, label, to.parts, to.tap) {
            to.route.source = change.source.and_then(|source| session.track_index(source));
            to.route.part = change.part.map_or(-1, i64::from);
            to.route.pre = change.pre.unwrap_or(to.route.pre);
        }
        if let Some(gain) = to.gain
            && to.route.source.is_some()
        {
            ui.label("Key gain dB");
            let next = crate::mixer::number(ui, gain, -120.0..=120.0, 1.0, 1, "Key gain dB");
            to.gain = next.map(|next| next.clamp(-120.0, 120.0)).or(to.gain);
        }
        ui.data_mut(|data| data.insert_temp(draft_id(), Draft { from: self, to }));

        let source = to.route.source.and_then(|index| session.track_id(index));
        let part = u8::try_from(to.route.part).ok();
        let routable = source.is_some() == to.route.source.is_some()
            && part.is_some() == (to.route.part != -1);
        let button = eframe::egui::Button::new(apply);
        if !ui.add_enabled(routable, button).clicked() {
            return None;
        }
        ui.close();
        (to != self).then(|| {
            let change = Change {
                source,
                part,
                pre: (to.route.pre != self.route.pre && source.is_some()).then_some(to.route.pre),
            };
            let gain = to.gain.filter(|_| to.gain != self.gain && source.is_some());
            (change, gain)
        })
    }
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
    crate::theme::menu::choice_field(ui, salt, &caption, width, |ui| {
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
        change = change
            .take()
            .or_else(|| sources(ui, session, owner, current, parts, ""));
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
                part_info(index).is_some_and(|info| usize::from(part) < info.names.len())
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

/// One row for each source, with its parts below it.
fn sources(
    ui: &mut Ui,
    session: &ProjectSession,
    owner: TrackId,
    current: Route,
    parts: bool,
    prefix: &str,
) -> Option<Change> {
    let tracks = array(&session.document().manifest()["tracks"]);
    let catalog = parts.then(|| part_catalog(ui, session));
    let routes = session.sidechain_routes();
    let available = |index, part| {
        routes.len() < ndms_session::SIDECHAIN_ROUTE_CAPACITY || routes.contains(&(index, part))
    };
    let mut change = None;
    // A parent group's audio already contains this vocoder's output.
    let mut parents = Vec::new();
    if current.carrier {
        let mut index = session.track_index(owner);
        while let Some(parent) = index.and_then(|i| tracks.get(i)?["groupId"].as_u64()) {
            let parent = parent as usize;
            if parents.contains(&parent) || !tracks.get(parent).is_some_and(|t| t["type"] == 3) {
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
            format!("{prefix}{}", track_name(track, index)),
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
                    let name = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}{} · {name}", track_name(track, index))
                    };
                    if choice(
                        ui,
                        selected && current.part == index_part,
                        current.carrier,
                        name,
                        !info.frozen && available(index, index_part),
                        if info.frozen {
                            "The track is frozen, so its parts do not play."
                        } else {
                            "All sidechain routes are in use."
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
        if parts && selected && current.part == -2 {
            ui.indent(("sidechain-missing-part", source), |ui| {
                let reason = "The part that this device listened to was deleted.";
                choice(ui, true, false, "Missing part", false, reason);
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
    /// The parts of a frozen track are silent, so the picker does not offer them. Those of a
    /// bypassed instrument stay on offer (Nota SidechainSourcePicker.cs:174-181).
    frozen: bool,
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
                let frozen = track["frozenState"]
                    .as_str()
                    .is_some_and(|state| !state.is_empty());
                Some((index, Parts { names, frozen }))
            })
            .collect(),
    );
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, (stamp, Arc::clone(&catalog))));
    catalog
}

#[cfg(test)]
mod tests;
