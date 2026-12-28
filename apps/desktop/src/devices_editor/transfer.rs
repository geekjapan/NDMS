// SPDX-License-Identifier: AGPL-3.0-only
// Instrument transfer interaction adapted from Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    self, Button, Context, Event, Id, InputState, Modifiers, PointerButton, Pos2, Rect, ScrollArea,
    Ui,
};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId, effect_uses_sidechain,
};
use serde_json::Value;

use crate::browser::device_drop::unfrozen_track_node;

use super::{
    Card, DeviceEditor, card_name, device_name, find_card, registered_slug, stage_values,
    track_name,
};

pub(super) struct DeviceDrag {
    handle: Id,
    pub(super) stamp: Stamp,
    pub(super) track: TrackId,
    pub(super) stage: DeviceKind,
    pub(super) members: Vec<DeviceId>,
    needs_instrument_track: bool,
}

impl DeviceDrag {
    pub(super) fn new(
        handle: Id,
        stamp: Stamp,
        track: TrackId,
        stage: DeviceKind,
        selected: &[Card<'_>],
    ) -> Self {
        Self {
            handle,
            stamp,
            track,
            stage,
            members: selected.iter().map(|card| card.id).collect(),
            needs_instrument_track: selected.iter().any(|card| card.stage != DeviceKind::Audio),
        }
    }

    fn primary_release(event: &Event) -> Option<(Pos2, Modifiers)> {
        match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers,
            } => Some((pos, modifiers)),
            _ => None,
        }
    }

    pub(super) fn input_interrupted(input: &InputState) -> bool {
        // Touch-up sends PointerGone after releasing the primary button.
        let pointer_end = input.events.iter().find(|event| {
            matches!(event, Event::PointerGone) || Self::primary_release(event).is_some()
        });
        !input.focused
            || matches!(pointer_end, Some(Event::PointerGone))
            || input
                .events
                .iter()
                .any(|event| matches!(event, Event::WindowFocused(false)))
    }

    pub(super) fn pointer_in(&self, ui: &Ui, rect: Rect) -> Option<(Pos2, Option<Modifiers>)> {
        let ctx = ui.ctx();
        let release = ui.input(|input| input.events.iter().find_map(Self::primary_release));
        let (global, modifiers) = match release {
            Some((pos, modifiers)) if ctx.drag_stopped_id() == Some(self.handle) => {
                (pos, Some(modifiers))
            }
            None if ctx.is_being_dragged(self.handle) => {
                (ui.input(|input| input.pointer.hover_pos())?, None)
            }
            _ => return None,
        };
        let layer = ui.layer_id();
        let local = ctx
            .layer_transform_from_global(layer)
            .map_or(global, |transform| transform * global);
        let rect = ui.clip_rect().intersect(rect);
        (rect.is_positive() && rect.contains(local) && ctx.layer_id_at(global) == Some(layer))
            .then_some((local, modifiers))
    }

    fn accepts(&self, session: &ProjectSession, target: TrackId) -> bool {
        self.stamp == session.stamp()
            && self.track != target
            && unfrozen_track_node(session, self.track).is_some()
            && unfrozen_track_node(session, target)
                .is_some_and(|node| !self.needs_instrument_track || node["type"] == 1)
    }
}

#[derive(Clone)]
pub(crate) struct TrackDrop {
    drag: std::sync::Arc<DeviceDrag>,
    track: TrackId,
    copy: bool,
}

impl TrackDrop {
    const REQUEST: &'static str = "device-header-track-drop";

    pub(crate) fn cancel_interrupted_drag(ctx: &Context) {
        if ctx.input(|input| {
            DeviceDrag::input_interrupted(input)
                || input.pointer.button_pressed(PointerButton::Primary)
        }) && let Some(drag) = egui::DragAndDrop::payload::<DeviceDrag>(ctx)
        {
            egui::DragAndDrop::clear_payload(ctx);
            if ctx.is_being_dragged(drag.handle) {
                ctx.stop_dragging();
            }
        }
    }

    pub(crate) fn drop_on(ui: &Ui, rect: Rect, session: &ProjectSession, track: TrackId) -> bool {
        if !ui.is_enabled() {
            return false;
        }
        let Some(drag) = egui::DragAndDrop::payload::<DeviceDrag>(ui.ctx()) else {
            return false;
        };
        if !drag.accepts(session, track) {
            return false;
        }
        let Some((_, release)) = drag.pointer_in(ui, rect) else {
            return false;
        };
        let copy = release.map_or_else(|| ui.input(|input| input.modifiers.alt), |mods| mods.alt);
        ui.ctx().set_cursor_icon(if copy {
            egui::CursorIcon::Copy
        } else {
            egui::CursorIcon::Move
        });
        if release.is_some() {
            egui::DragAndDrop::clear_payload(ui.ctx());
            ui.data_mut(|data| {
                data.insert_temp(Self::REQUEST.into(), Some(Self { drag, track, copy }));
            });
        }
        true
    }

    pub(crate) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| {
            data.remove_temp::<Option<Self>>(Self::REQUEST.into())
                .flatten()
        })
    }

    fn source(&self) -> TrackId {
        self.drag.track
    }
}

pub(super) fn effect_transfer_commands(
    selected: &[Card<'_>],
    destination: &Value,
    track: TrackId,
    copy: bool,
) -> Vec<Command> {
    [DeviceKind::Midi, DeviceKind::Audio]
        .into_iter()
        .flat_map(|stage| {
            let offset = stage_values(destination, stage).len();
            selected
                .iter()
                .filter(move |member| member.stage == stage)
                .enumerate()
                .map(move |(index, member)| Command::MoveDeviceToTrack {
                    device: member.id,
                    track,
                    index: offset + index,
                    copy,
                })
        })
        .collect()
}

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
    pub(crate) fn transfer_to_track(
        &mut self,
        session: &ProjectSession,
        drop: TrackDrop,
    ) -> Result<Vec<Command>, String> {
        if self.racks.has_confirmation() || self.instrument_transfer.is_some() {
            return Ok(Vec::new());
        }
        let source = drop.source();
        let (Some(source_index), Some(target_index)) =
            (session.track_index(source), session.track_index(drop.track))
        else {
            return Err("The device transfer track no longer exists.".into());
        };
        if !drop.drag.accepts(session, drop.track) {
            return Err("The device transfer is no longer available.".into());
        }

        let tracks = &session.document().manifest()["tracks"];
        let node = &tracks[source_index];
        let selected: Vec<_> = drop
            .drag
            .members
            .iter()
            .map(|&id| find_card(session, source, node, id))
            .collect::<Option<_>>()
            .ok_or("The dragged devices no longer exist.")?;
        if let Some(&instrument) = selected
            .iter()
            .find(|card| card.stage == DeviceKind::Instrument)
        {
            let transfer = InstrumentTransfer::new(
                instrument,
                &selected,
                session,
                source,
                drop.copy,
                Some(drop.track),
            );
            let destination = transfer
                .destinations
                .first()
                .ok_or("The destination no longer exists.")?;
            if let Some(reason) = &destination.unavailable {
                return Err(reason.clone());
            }
            self.instrument_transfer = Some(transfer);
            return Ok(Vec::new());
        }

        if selected
            .iter()
            .any(|member| crate::custom_devices::kind(member.stage, member.value).is_some())
        {
            return Err("Custom devices cannot be transferred.".into());
        }
        if selected
            .iter()
            .any(|member| effect_uses_sidechain(node, member.stage, member.slot, target_index))
        {
            return Err("The transfer would disconnect a sidechain.".into());
        }
        let commands =
            effect_transfer_commands(&selected, &tracks[target_index], drop.track, drop.copy);
        Ok(commands)
    }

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
    pub(super) fn new(
        card: Card<'_>,
        selected: &[Card<'_>],
        session: &ProjectSession,
        source: TrackId,
        copy: bool,
        target: Option<TrackId>,
    ) -> Self {
        let stamp = session.stamp();
        let source_index = session.track_index(source).expect("visible track");
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let source_node = &tracks[source_index];
        let count = selected.len();
        let surviving_buses = || {
            tracks
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != source_index)
                .map(|(index, track)| (Some(index), track))
                .chain([(None, &session.document().manifest()["master"])])
        };
        let disconnects_track_route = !copy
            && count > 1
            && tracks.iter().enumerate().any(|(index, track)| {
                index != source_index && uses_track_route(track, source_index as u64)
            });
        let destinations = tracks
            .iter()
            .enumerate()
            .filter(|(index, node)| *index != source_index && node["type"] == 1)
            .filter_map(|(index, node)| {
                let track = session.track_id(index)?;
                if target.is_some_and(|target| target != track) {
                    return None;
                }
                let mut commands = effect_transfer_commands(selected, node, track, copy);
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
                    && ((!copy && drops_key(source_index, false))
                        || drops_key(index, true)
                        || selected.iter().any(|member| {
                            effect_uses_sidechain(source_node, member.stage, member.slot, index)
                        }))
                {
                    Some("The move would disconnect a sidechain.".into())
                } else {
                    session
                        .preview(stamp, &commands)
                        .err()
                        .map(|error| error.to_string())
                };
                let replacement = session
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
            source,
            source_name: track_name(source_node, source_index),
            subject: if count == 1 {
                card_name(card)
            } else {
                format!("{count} devices")
            },
            count,
            copy,
            destinations,
            selected: target.map(|_| 0),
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
