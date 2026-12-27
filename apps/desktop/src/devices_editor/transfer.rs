// SPDX-License-Identifier: AGPL-3.0-only
// Instrument transfer interaction adapted from Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Button, ScrollArea};
use ndms_session::{Command, DeviceKind, ProjectSession, Stamp, TrackId};

use super::{Card, Chain, DeviceEditor, card_name, device_name, registered_slug, track_name};

pub(super) struct InstrumentTransfer {
    stamp: Stamp,
    source: TrackId,
    source_name: String,
    instrument: String,
    copy: bool,
    destinations: Vec<Destination>,
    selected: Option<usize>,
}

struct Destination {
    label: String,
    replacement: Option<String>,
    command: Command,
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
    pub(super) fn new(card: Card<'_>, chain: Chain<'_>, copy: bool) -> Self {
        let stamp = chain.session.stamp();
        let source_index = chain
            .session
            .track_index(chain.track)
            .expect("visible track");
        let destinations = chain
            .tracks
            .iter()
            .enumerate()
            .filter(|(index, node)| *index != source_index && node["type"] == 1)
            .filter_map(|(index, node)| {
                let track = chain.session.track_id(index)?;
                let command = Command::MoveDeviceToTrack {
                    device: card.id,
                    track,
                    index: 0,
                    copy,
                };
                let unavailable = chain
                    .session
                    .preview(stamp, std::slice::from_ref(&command))
                    .err()
                    .map(|error| error.to_string());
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
                    command,
                    unavailable,
                })
            })
            .collect();
        Self {
            stamp,
            source: chain.track,
            source_name: track_name(chain.node, source_index),
            instrument: card_name(card),
            copy,
            destinations,
            selected: None,
        }
    }

    fn show(mut self, ctx: &egui::Context, commands: &mut Vec<Command>) -> Option<Self> {
        let verb = if self.copy { "Copy" } else { "Move" };
        let dialog = egui::Modal::new(egui::Id::new("instrument-transfer")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(format!("{verb} {} to track", self.instrument));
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
                    ui.label("Its Arrangement clips, Session slots, and effects are removed.");
                    ui.label("Instrument automation moves with the instrument.");
                }
                ui.label("Related routing can change. You can undo this edit.");
            }
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel").clicked();
                let button = Button::new(format!("Confirm {}", verb.to_lowercase()));
                let confirm = ui.add_enabled(selected.is_some(), button).clicked();
                (
                    cancel,
                    selected
                        .filter(|_| confirm)
                        .map(|target| target.command.clone()),
                )
            })
            .inner
        });
        if let Some(command) = dialog.inner.1 {
            commands.push(command);
        } else if !dialog.inner.0 && !dialog.should_close() {
            return Some(self);
        }
        None
    }
}

#[cfg(test)]
mod tests;
