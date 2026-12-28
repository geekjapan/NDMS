// SPDX-License-Identifier: AGPL-3.0-only
// Instrument transfer interaction adapted from Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Button, ScrollArea};
use ndms_session::{Command, DeviceKind, ProjectSession, Stamp, TrackId, effect_uses_sidechain};
use serde_json::Value;

use super::{
    Card, Chain, DeviceEditor, card_name, device_name, registered_slug, stage_values, track_name,
};

pub(super) struct InstrumentTransfer {
    stamp: Stamp,
    source: TrackId,
    source_name: String,
    subject: String,
    count: usize,
    copy: bool,
    destinations: Vec<Destination>,
    selected: Option<usize>,
}

struct Destination {
    label: String,
    replacement: Option<String>,
    commands: Vec<Command>,
    unavailable: Option<String>,
}

impl DeviceEditor {
    pub(super) fn cancel_instrument_transfer(&mut self) {
        self.instrument_transfer = None;
    }

    pub(super) fn show_instrument_transfer(
        &mut self,
        ctx: &egui::Context,
        session: &ProjectSession,
        track: TrackId,
        commands: &mut Vec<Command>,
    ) {
        if let Some(transfer) = self.instrument_transfer.take()
            && transfer.stamp == session.stamp()
            && transfer.source == track
        {
            self.instrument_transfer = transfer.show(ctx, commands);
        }
    }
}

impl InstrumentTransfer {
    pub(super) fn new(card: Card<'_>, selected: &[Card<'_>], chain: Chain<'_>, copy: bool) -> Self {
        let stamp = chain.session.stamp();
        let source_index = chain
            .session
            .track_index(chain.track)
            .expect("visible track");
        let count = selected.len();
        let surviving_buses = || {
            chain
                .tracks
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != source_index)
                .map(|(index, track)| (Some(index), track))
                .chain([(None, &chain.session.document().manifest()["master"])])
        };
        let disconnects_track_route = !copy
            && count > 1
            && chain.tracks.iter().enumerate().any(|(index, track)| {
                index != source_index && uses_track_route(track, source_index as u64)
            });
        let destinations = chain
            .tracks
            .iter()
            .enumerate()
            .filter(|(index, node)| *index != source_index && node["type"] == 1)
            .filter_map(|(index, node)| {
                let track = chain.session.track_id(index)?;
                let mut commands = Vec::with_capacity(count);
                for stage in [DeviceKind::Midi, DeviceKind::Audio] {
                    let offset = stage_values(node, stage).len();
                    commands.extend(
                        selected
                            .iter()
                            .filter(|member| member.stage == stage)
                            .enumerate()
                            .map(|(slot, member)| Command::MoveDeviceToTrack {
                                device: member.id,
                                track,
                                index: offset + slot,
                                copy,
                            }),
                    );
                }
                // Moving the instrument deletes its track, so move the effects first.
                commands.push(Command::MoveDeviceToTrack {
                    device: card.id,
                    track,
                    index: 0,
                    copy,
                });
                let drops_key = |key, part_only| {
                    surviving_buses().any(|(owner, bus)| {
                        // The destination instrument is replaced, while its effects stay.
                        bus_uses_key(bus, key, part_only, owner != Some(index))
                    })
                };
                let unavailable = if selected
                    .iter()
                    .any(|member| crate::custom_devices::kind(member.stage, member.value).is_some())
                {
                    Some("Custom devices cannot be transferred.".into())
                } else if disconnects_track_route {
                    Some("The move would disconnect a track route.".into())
                } else if count > 1
                    && (drops_key(source_index, false)
                        || drops_key(index, true)
                        || selected.iter().any(|member| {
                            effect_uses_sidechain(chain.node, member.stage, member.slot, index)
                        }))
                {
                    Some("The move would disconnect a sidechain.".into())
                } else {
                    chain
                        .session
                        .preview(stamp, &commands)
                        .err()
                        .map(|error| error.to_string())
                };
                let replacement = chain
                    .session
                    .device_id(track, DeviceKind::Instrument, 0)
                    .map(|id| {
                        let value = &node["instrument"];
                        if value["kind"].is_null() && value["pluginId"].is_null() {
                            return registered_slug(DeviceKind::Instrument, 0)
                                .map(device_name)
                                .unwrap_or_else(|| "default instrument".to_owned());
                        }
                        card_name(Card {
                            id,
                            stage: DeviceKind::Instrument,
                            slot: 0,
                            value,
                        })
                    });
                Some(Destination {
                    label: format!("{} · {}", index + 1, track_name(node, index)),
                    replacement,
                    commands,
                    unavailable,
                })
            })
            .collect();
        Self {
            stamp,
            source: chain.track,
            source_name: track_name(chain.node, source_index),
            subject: if count == 1 {
                card_name(card)
            } else {
                format!("{count} devices")
            },
            count,
            copy,
            destinations,
            selected: None,
        }
    }

    fn show(mut self, ctx: &egui::Context, commands: &mut Vec<Command>) -> Option<Self> {
        let verb = if self.copy { "Copy" } else { "Move" };
        let mut confirm = false;
        let dialog = egui::Modal::new(egui::Id::new("instrument-transfer")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(format!("{verb} {} to track", self.subject));
            if self
                .destinations
                .iter()
                .all(|destination| destination.unavailable.is_some())
            {
                ui.label("No compatible destination tracks.");
            }
            ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                for (index, destination) in self.destinations.iter().enumerate() {
                    let button =
                        Button::selectable(self.selected == Some(index), &destination.label);
                    let response =
                        ui.add_enabled(destination.unavailable.is_none(), button.truncate());
                    if let Some(reason) = &destination.unavailable {
                        response.on_disabled_hover_text(reason);
                    } else if response.clicked() {
                        self.selected = Some(index);
                    }
                }
            });
            let selected = self.selected.map(|index| &self.destinations[index]);
            if let Some(destination) = selected {
                if let Some(instrument) = &destination.replacement {
                    ui.label(format!("Replaces {instrument} on the destination track."));
                } else {
                    ui.label("Installs the instrument in the empty destination slot.");
                }
                if !self.copy {
                    ui.label(format!("Deletes the source track “{}”.", self.source_name));
                    if self.count == 1 {
                        ui.label("Its Arrangement clips, Session slots, and effects are removed.");
                        ui.label("Instrument automation moves with the instrument.");
                    } else {
                        ui.label("Its clips, Session slots, and unselected effects are removed.");
                        ui.label("Automation for the selected devices moves with them.");
                    }
                }
                ui.label("Related routing can change. You can undo this edit.");
            }
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel").clicked();
                let button = Button::new(format!("Confirm {}", verb.to_lowercase()));
                confirm = ui.add_enabled(selected.is_some(), button).clicked();
                cancel
            })
            .inner
        });
        if confirm && let Some(index) = self.selected {
            commands.append(&mut self.destinations[index].commands);
        } else if !dialog.inner && !dialog.should_close() {
            return Some(self);
        }
        None
    }
}

fn uses_track_route(track: &Value, source: u64) -> bool {
    track["mainOutput"].as_u64() == Some(source)
        || track["recordInput"].as_u64() == Some(source + 2)
        || if track["midiFromTracks"].is_null() {
            track["midiFrom"].as_u64() == Some(source)
        } else {
            crate::song::array(&track["midiFromTracks"])
                .iter()
                .any(|input| input.as_u64() == Some(source))
        }
}

fn bus_uses_key(bus: &Value, source: usize, part_only: bool, keep_instrument: bool) -> bool {
    let source = Some(source as u64);
    let uses_key = |row: &Value, key: &str, part: &str| {
        row[key].as_u64() == source && (!part_only || row[part].as_u64().is_some())
    };
    stage_values(bus, DeviceKind::Audio)
        .iter()
        .chain(keep_instrument.then_some(&bus["instrument"]))
        .any(|row| uses_key(row, "sidechainSource", "sidechainPart"))
        || crate::song::array(&bus["nestedSidechains"])
            .iter()
            .any(|row| uses_key(row, "source", "part"))
}

#[cfg(test)]
mod tests;
