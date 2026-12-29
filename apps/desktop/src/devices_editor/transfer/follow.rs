// SPDX-License-Identifier: AGPL-3.0-only
// The status line and the followed track adapt MainWindow.DeviceMoves.cs of Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, CutLinks, DeviceId, DeviceTransferResult, ProjectSession, TrackId};

use super::super::{Card, DeviceEditor, card_name, selection::track_cards, track_name};

/// A transfer between two tracks that is about to be applied.
pub(crate) struct Transfer {
    subject: String,
    source: String,
    destination: String,
    copy: bool,
    count: usize,
    from: Side,
    to: TrackId,
    /// Devices that were on the destination before, so that copies can be told apart.
    settled: Vec<DeviceId>,
}

struct Side {
    track: TrackId,
    devices: Vec<DeviceId>,
}

/// Both ends of each applied transfer. The devices show whether undo or redo crossed it.
#[derive(Default)]
pub(in super::super) struct Transfers {
    generation: u64,
    applied: Vec<[Side; 2]>,
}

/// Which of the applied transfers were in effect before a history step.
pub(crate) struct HistoryStep(Vec<bool>);

impl DeviceEditor {
    pub(crate) fn begin_transfer(
        &self,
        session: &ProjectSession,
        commands: &[Command],
    ) -> Option<Transfer> {
        let mut moved = Vec::with_capacity(commands.len());
        let mut target = None;
        for command in commands {
            let (Command::TransferDeviceCard {
                device,
                track,
                copy,
                ..
            }
            | Command::MoveDeviceToTrack {
                device,
                track,
                copy,
                ..
            }) = *command
            else {
                return None;
            };
            if *target.get_or_insert((track, copy)) != (track, copy) {
                return None;
            }
            moved.push(device);
        }
        let (to, copy) = target?;
        let settled = chain(session, to)?.iter().map(|card| card.id).collect();
        let (from, cards) = tracks(session).find_map(|track| {
            let cards = chain(session, track)?;
            cards
                .iter()
                .any(|card| card.id == moved[0])
                .then_some((track, cards))
        })?;
        let subject = if let [device] = moved[..] {
            card_name(*cards.iter().find(|card| card.id == device)?)
        } else {
            format!("{} devices", moved.len())
        };
        let mut selected: Vec<_> = cards
            .iter()
            .map(|card| card.id)
            .filter(|&id| self.is_selected(id))
            .collect();
        // The first one becomes the main selection again.
        selected.sort_by_key(|&id| self.selected != Some(id));
        Some(Transfer {
            subject,
            source: name(session, from)?,
            destination: name(session, to)?,
            copy,
            count: moved.len(),
            from: Side {
                track: from,
                devices: if selected.is_empty() { moved } else { selected },
            },
            to,
            settled,
        })
    }

    /// Select the devices on their new track and say what the move cut.
    pub(crate) fn finish_transfer(
        &mut self,
        session: &ProjectSession,
        transfer: Transfer,
    ) -> Option<String> {
        let result = session.last_device_transfer()?;
        let message = transfer.message(result);
        let Transfer {
            from,
            to,
            settled,
            count,
            ..
        } = transfer;
        let mut devices: Vec<_> = chain(session, to)?
            .iter()
            .map(|card| card.id)
            .filter(|id| !settled.contains(id))
            .collect();
        devices.truncate(count);
        let generation = session.stamp().generation;
        if self.transfers.generation != generation {
            self.transfers = Transfers {
                generation,
                applied: Vec::new(),
            };
        }
        let to = Side { track: to, devices };
        self.show_transferred(generation, to.track, to.devices.clone());
        self.transfers.applied.push([from, to]);
        Some(message)
    }

    pub(crate) fn before_history_step(&self, session: &ProjectSession) -> HistoryStep {
        HistoryStep(
            self.transfers
                .applied
                .iter()
                .map(|[_, to]| to.shown(session))
                .collect(),
        )
    }

    /// The track to show when undo or redo carried devices to or from another track.
    pub(crate) fn follow_history_step(
        &mut self,
        session: &ProjectSession,
        before: HistoryStep,
    ) -> Option<TrackId> {
        let generation = session.stamp().generation;
        if self.transfers.generation != generation {
            return None;
        }
        let side = self.transfers.applied.iter().zip(before.0).rev().find_map(
            |([from, to], was_applied)| match to.shown(session) {
                true if !was_applied => Some(to),
                false if was_applied && from.shown(session) => Some(from),
                _ => None,
            },
        )?;
        let (track, devices) = (side.track, side.devices.clone());
        self.show_transferred(generation, track, devices);
        Some(track)
    }

    fn show_transferred(&mut self, generation: u64, track: TrackId, devices: Vec<DeviceId>) {
        self.track_selection(Some((generation, track)));
        self.show_selection(devices);
    }
}

impl Side {
    fn shown(&self, session: &ProjectSession) -> bool {
        chain(session, self.track).is_some_and(|cards| {
            self.devices
                .iter()
                .all(|id| cards.iter().any(|card| card.id == *id))
        })
    }
}

impl Transfer {
    fn message(&self, result: DeviceTransferResult) -> String {
        let verb = if self.copy { "Copied" } else { "Moved" };
        let mut text = format!("{verb} {} to {}.", self.subject, self.destination);
        let mut cut = result.replaced;
        cut += result.source_track;
        if self.copy {
            if let Some(links) = describe(result.device) {
                text += &format!(" Not copied: {links}.");
            }
        } else {
            cut += result.device;
        }
        if let Some(links) = describe(cut) {
            text += &format!(" Disconnected: {links}.");
        }
        if result.source_track_removed {
            text += &format!(" Deleted track {}.", self.source);
        }
        text
    }
}

fn describe(cut: CutLinks) -> Option<String> {
    let kinds: Vec<_> = [
        (cut.sidechains, "sidechain"),
        (cut.cv, "CV link"),
        (cut.cc, "Arp CC assignment"),
        (cut.routes, "track route"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, kind)| format!("{count} {kind}{}", if count == 1 { "" } else { "s" }))
    .collect();
    (!kinds.is_empty()).then(|| kinds.join(", "))
}

fn tracks(session: &ProjectSession) -> impl Iterator<Item = TrackId> {
    (0..)
        .map_while(|index| session.track_id(index))
        .chain([TrackId::MASTER])
}

fn node(session: &ProjectSession, track: TrackId) -> Option<&serde_json::Value> {
    let manifest = session.document().manifest();
    if track == TrackId::MASTER {
        Some(&manifest["master"])
    } else {
        Some(&manifest["tracks"][session.track_index(track)?])
    }
}

fn chain(session: &ProjectSession, track: TrackId) -> Option<Vec<Card<'_>>> {
    Some(track_cards(session, track, node(session, track)?))
}

fn name(session: &ProjectSession, track: TrackId) -> Option<String> {
    if track == TrackId::MASTER {
        return Some("Master".into());
    }
    let index = session.track_index(track)?;
    Some(track_name(node(session, track)?, index))
}
