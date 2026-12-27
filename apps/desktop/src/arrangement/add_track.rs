// SPDX-License-Identifier: AGPL-3.0-only
// Track creation and placement follow Nota MainWindow.axaml.cs and ArrangementView.Tracks.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashSet;

use eframe::egui::Ui;
use ndms_session::{
    Command, DeviceId, DeviceKind, PluginId, ProjectSession, SessionError, TrackId, TrackKind,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings::Language;
use crate::song::array;

pub(crate) const VOLT: u32 = 6;
const RECENT_LIMIT: usize = 5;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub(crate) enum Instrument {
    Builtin(u32),
    Hosted(PluginId),
}

impl Instrument {
    pub(crate) fn name(self, approved: impl Fn(PluginId) -> Option<String>) -> Option<String> {
        match self {
            Self::Builtin(VOLT) => Some("Nota Volt".into()),
            Self::Builtin(3) => Some("Instrument Rack".into()),
            Self::Builtin(4) => Some("Drum Rack".into()),
            Self::Builtin(kind) => ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| u32::try_from(entry.kind).ok() == Some(kind))
                .map(|entry| crate::devices_editor::device_name(entry.slug)),
            Self::Hosted(id) => approved(id),
        }
    }
}

pub(crate) fn instrument_devices(
    session: &ProjectSession,
) -> impl Iterator<Item = (DeviceId, Instrument)> + '_ {
    array(&session.document().manifest()["tracks"])
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            let row = &track["instrument"];
            let kind = row["kind"].as_i64()?;
            let instrument = if kind == -1 {
                Instrument::Hosted(serde_json::from_value(row["pluginId"].clone()).ok()?)
            } else {
                Instrument::Builtin(u32::try_from(kind).ok()?)
            };
            Some((
                session.device_id(session.track_id(index)?, DeviceKind::Instrument, 0)?,
                instrument,
            ))
        })
}

pub(crate) fn visible(
    recent: &[Instrument],
    approved: impl Fn(PluginId) -> Option<String>,
) -> Vec<(Instrument, String)> {
    let mut seen = HashSet::new();
    recent
        .iter()
        .copied()
        .filter(|&instrument| seen.insert(instrument))
        .filter_map(|instrument| Some((instrument, instrument.name(&approved)?)))
        .take(RECENT_LIMIT)
        .collect()
}

pub(crate) fn remember(
    recent: &mut Vec<Instrument>,
    known: &mut HashSet<(DeviceId, Instrument)>,
    session: &ProjectSession,
    approved: impl Fn(PluginId) -> Option<String>,
) {
    for (device, instrument) in instrument_devices(session) {
        if known.insert((device, instrument)) && instrument.name(&approved).is_some() {
            recent.retain(|&entry| entry != instrument);
            recent.insert(0, instrument);
            recent.truncate(RECENT_LIMIT);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NewTrack {
    Instrument(Instrument),
    Audio,
    Return,
}

pub(crate) const KINDS: [(NewTrack, &str, &str); 3] = [
    (
        NewTrack::Instrument(Instrument::Builtin(VOLT)),
        "Instrument",
        "+ Instrument",
    ),
    (NewTrack::Audio, "Audio", "+ Audio"),
    (NewTrack::Return, "Return", "+ Return"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AddTrack {
    pub(crate) kind: NewTrack,
    pub(crate) after: Option<TrackId>,
}

#[derive(Clone, Copy)]
pub(crate) struct TrackMenu<'a> {
    pub(crate) language: Language,
    pub(crate) recent: &'a [(Instrument, String)],
}

impl TrackMenu<'_> {
    pub(crate) fn items(self, ui: &mut Ui, after: Option<TrackId>, output: &mut Option<AddTrack>) {
        for (kind, label, _) in KINDS {
            if ui.button(self.language.text(label)).clicked() {
                *output = Some(AddTrack { kind, after });
                ui.close();
            }
        }
        if !self.recent.is_empty() {
            ui.menu_button(self.language.text("Recent"), |ui| {
                for (instrument, label) in self.recent {
                    if ui.button(label).clicked() {
                        *output = Some(AddTrack {
                            kind: NewTrack::Instrument(*instrument),
                            after,
                        });
                        ui.close();
                    }
                }
            });
        }
    }

    pub(crate) fn button(self, ui: &mut Ui, after: Option<TrackId>, output: &mut Option<AddTrack>) {
        ui.menu_button(self.language.text("Add track"), |ui| {
            self.items(ui, after, output)
        });
    }
}

fn parent(tracks: &[Value], index: usize) -> Option<usize> {
    let parent = usize::try_from(tracks.get(index)?["groupId"].as_u64()?).ok()?;
    (tracks.get(parent)?["type"].as_u64() == Some(3)).then_some(parent)
}

fn inside(tracks: &[Value], mut index: usize, group: usize) -> bool {
    for _ in 0..tracks.len() {
        let Some(parent) = parent(tracks, index) else {
            return false;
        };
        if parent == group {
            return true;
        }
        index = parent;
    }
    false
}

pub(crate) fn commands(
    session: &ProjectSession,
    add: AddTrack,
    approved: impl Fn(PluginId) -> Option<String>,
) -> Result<(TrackId, Vec<Command>), SessionError> {
    let tracks = array(&session.document().manifest()["tracks"]);
    let reservation = session.reserve_track();
    let track = reservation.id();
    let regular = |i: usize| tracks[i]["type"].as_u64() != Some(2);
    let regular_count = (0..tracks.len()).filter(|&i| regular(i)).count();
    let mut commands = match add.kind {
        NewTrack::Return => {
            let bus = tracks.len() - regular_count + 1;
            return Ok((
                track,
                vec![Command::CreateReservedTrack {
                    reservation,
                    kind: TrackKind::Return,
                    name: format!("Return {bus}"),
                }],
            ));
        }
        NewTrack::Audio => vec![Command::CreateReservedTrack {
            reservation,
            kind: TrackKind::Audio,
            name: format!("Audio {}", regular_count + 1),
        }],
        NewTrack::Instrument(instrument) => {
            let name = instrument.name(approved).ok_or(SessionError::InvalidEdit(
                "instrument is no longer available",
            ))?;
            let mut setup = match instrument {
                Instrument::Builtin(kind) => vec![
                    Command::CreateReservedInstrumentTrack { reservation, kind },
                    Command::RenameTrack { track, name },
                ],
                Instrument::Hosted(plugin_id) => vec![
                    Command::CreateReservedTrack {
                        reservation,
                        kind: TrackKind::Instrument,
                        name,
                    },
                    Command::InsertHostedInstrument { track, plugin_id },
                ],
            };
            setup.push(Command::CreateMidiClip {
                track,
                start_beat: 0.0,
                length_beats: 4.0,
            });
            setup
        }
    };
    let anchor = add
        .after
        .map(|id| {
            session
                .track_index(id)
                .ok_or(SessionError::UnknownTrack(id))
        })
        .transpose()?
        .filter(|&i| regular(i));
    let destination = if let Some(anchor) = anchor {
        let (after, group) = if tracks[anchor]["type"].as_u64() == Some(3) {
            let last = (anchor + 1..tracks.len())
                .rev()
                .find(|&index| regular(index) && inside(tracks, index, anchor))
                .unwrap_or(anchor);
            (last, Some(anchor))
        } else {
            (anchor, parent(tracks, anchor))
        };
        if let Some(group) = group {
            commands.push(Command::SetTrackGroup {
                track,
                group: session.track_id(group),
            });
        }
        after + 1
    } else {
        (0..tracks.len())
            .rfind(|&i| regular(i))
            .map_or(0, |i| i + 1)
    };
    commands.push(Command::PlaceReservedTrack {
        reservation,
        index: destination,
    });
    Ok((track, commands))
}

#[cfg(test)]
mod tests;
