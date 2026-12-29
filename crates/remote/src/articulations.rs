// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Wire fields follow Nota RemoteHub.Articulations.cs at ea4778c2.

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
};

use ndms_session::{ClipId, ClipKind, Command, NoteId, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

use crate::{Peer, snapshot::Catalog};

pub(crate) const UNAVAILABLE: &str =
    "Check the track and map, then select editable piano-roll notes without linked copies.";

/// The current editable selection supplied by the desktop owner thread.
#[derive(PartialEq, Eq)]
pub struct ArticulationSelection {
    stamp: Stamp,
    track: TrackId,
    clip: ClipId,
    notes: Vec<NoteId>,
}

impl ArticulationSelection {
    pub fn new(stamp: Stamp, track: TrackId, clip: ClipId, mut notes: Vec<NoteId>) -> Self {
        notes.sort_unstable();
        notes.dedup();
        Self {
            stamp,
            track,
            clip,
            notes,
        }
    }

    fn resolve(&self, session: &ProjectSession) -> Option<Vec<(NoteId, u64)>> {
        if self.stamp != session.stamp() || self.notes.is_empty() {
            return None;
        }
        let tracks = session.document().manifest()["tracks"].as_array()?;
        let track = tracks.get(session.track_index(self.track)?)?;
        let clips = track["midiClips"].as_array()?;
        let (_, clip) = clips.iter().enumerate().find(|(index, _)| {
            session.clip_id(self.track, ClipKind::Midi, *index) == Some(self.clip)
        })?;
        let source = &clip["clipSourceId"];
        // The existing session command writes through a shared MIDI source.
        if !source.is_null() && source.as_u64() != Some(0) {
            source.as_u64()?;
            if tracks
                .iter()
                .flat_map(|track| track["midiClips"].as_array().into_iter().flatten())
                .filter(|peer| peer["clipSourceId"] == *source)
                .take(2)
                .count()
                > 1
            {
                return None;
            }
        }
        let ids = session.note_ids(self.clip)?;
        let rows = clip["notes"].as_array()?;
        self.notes
            .iter()
            .map(|&id| {
                let note = rows.get(ids.binary_search(&id).ok()?)?;
                let current = note["articulation"].as_u64().unwrap_or(0);
                Some((id, current))
            })
            .collect()
    }

    fn digest(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.track, self.clip, &self.notes).hash(&mut hasher);
        hasher.finish()
    }
}

/// One CSS colour for each base of the track palette. An articulation without a colour of its
/// own takes one of these, as in Nota `ArticulationColours.PaletteSlot`.
pub type ArticulationPalette = [String; 9];

pub(crate) struct State {
    pub(crate) selection: Option<ArticulationSelection>,
    stamp: Option<Stamp>,
    maps: BTreeMap<TrackId, Map>,
    palette: ArticulationPalette,
    repaint: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            selection: None,
            stamp: None,
            maps: BTreeMap::new(),
            palette: [
                "#7bc4ba", "#88abe1", "#be9fdf", "#ca9fb6", "#dcad88", "#b5bd80", "#80b3d8",
                "#a3c09b", "#d49c92",
            ]
            .map(str::to_owned),
            repaint: false,
        }
    }
}

struct Map {
    row: Value,
    items: Vec<Value>,
}

#[derive(Default)]
pub(crate) struct PeerState {
    offer: Option<Offer>,
    sequence: u64,
    showed_cc: bool,
}

struct Offer {
    track: TrackId,
    stamp: Stamp,
    revision: String,
}

impl PeerState {
    pub(crate) fn revoke(&mut self) {
        self.offer = None;
    }
}

impl State {
    pub(crate) fn set_palette(&mut self, palette: ArticulationPalette) {
        if self.palette != palette {
            self.palette = palette;
            self.repaint = true;
        }
    }

    pub(crate) fn refresh(&mut self, catalog: &Catalog, session: &ProjectSession) {
        if self.stamp == Some(session.stamp()) && !self.repaint {
            return;
        }
        self.stamp = Some(session.stamp());
        self.repaint = false;
        self.maps = catalog
            .articulation_tracks()
            .filter_map(|(id, name)| {
                let track = &session.document().manifest()["tracks"][session.track_index(id)?];
                if track["type"].as_u64() != Some(1) {
                    return None;
                }
                let map = &track["articulationMap"];
                if map["format"] != "nota-articulation-map"
                    || map["version"].as_u64().unwrap_or(1) != 1
                {
                    return None;
                }
                let mut items = Vec::new();
                let mut seen = std::collections::BTreeSet::new();
                for item in map["articulations"].as_array()? {
                    let Some(art) = item["id"]
                        .as_u64()
                        .and_then(|id| u16::try_from(id).ok())
                        .filter(|&id| id != 0)
                    else {
                        continue;
                    };
                    if !seen.insert(art) {
                        // A phone ID must identify the same entry as the session and playback.
                        return None;
                    }
                    if !item["enabled"]
                        .as_bool()
                        .unwrap_or(item["enabled"].is_null())
                    {
                        continue;
                    }
                    let name = name_or(&item["name"], &format!("#{art}"));
                    let color = item["colorArgb"]
                        .as_u64()
                        .and_then(|argb| u32::try_from(argb).ok())
                        .map_or_else(
                            || {
                                let slot =
                                    item["sourceColorIndex"].as_i64().unwrap_or(i64::from(art));
                                self.palette[slot.rem_euclid(self.palette.len() as i64) as usize]
                                    .clone()
                            },
                            |argb| {
                                let [a, r, g, b] = argb.to_be_bytes();
                                if a == u8::MAX {
                                    format!("#{r:02x}{g:02x}{b:02x}")
                                } else {
                                    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
                                }
                            },
                        );
                    let default = map["defaultArticulationId"].as_u64() == Some(u64::from(art));
                    items.push(json!({"id":art,"name":name,"color":color,"default":default}));
                }
                let name_of_map = name_or(&map["name"], "Articulation map");
                Some((
                    id,
                    Map {
                        row: json!({"id":id,"track":name,"name":name_of_map}),
                        items,
                    },
                ))
            })
            .collect();
    }

    pub(crate) fn present(
        &self,
        connection: u64,
        peer: &mut Peer,
        control: bool,
        session: &ProjectSession,
    ) -> Option<Value> {
        let cc = peer.selection.screen == "CC";
        let track = peer.selection.track;
        let state = &mut peer.articulations;
        state.showed_cc |= cc;
        if !state.showed_cc {
            return None;
        }
        let id = track.map_or(json!(0), |track| json!(track));
        if !cc || !control || self.stamp != Some(session.stamp()) {
            state.revoke();
            return Some(json!({"t":"art","id":id,"maps":[]}));
        }
        let mut packet = json!({"t":"art","id":id,"maps":self.maps.values()
            .map(|map| &map.row).collect::<Vec<_>>()});
        let Some(map) = track.and_then(|track| self.maps.get(&track)) else {
            state.revoke();
            return Some(packet);
        };
        let selection = self
            .selection
            .as_ref()
            .filter(|selection| Some(selection.track) == track);
        let notes = selection
            .and_then(|selection| selection.resolve(session))
            .unwrap_or_default();
        let current = notes.first().map_or(0, |&(_, first)| {
            if notes.iter().all(|&(_, id)| id == first) {
                i64::try_from(first).unwrap_or(-1)
            } else {
                -1
            }
        });
        let mut revision = "";
        if let Some(selection) = selection.filter(|_| !notes.is_empty()) {
            if state
                .offer
                .as_ref()
                .is_some_and(|offer| offer.stamp != session.stamp())
            {
                state.revoke();
            }
            let offer = state.offer.get_or_insert_with(|| {
                state.sequence += 1;
                let stamp = session.stamp();
                Offer {
                    track: selection.track,
                    stamp,
                    revision: format!(
                        "{}:{:016x}:{}:{connection}:{}",
                        stamp.generation,
                        selection.digest(),
                        stamp.revision,
                        state.sequence
                    ),
                }
            });
            revision = &offer.revision;
        } else {
            state.revoke();
        }
        packet["count"] = json!(notes.len());
        packet["current"] = json!(current);
        packet["revision"] = json!(revision);
        packet["items"] = json!(map.items);
        Some(packet)
    }

    pub(crate) fn accepts(
        &self,
        peer: &Peer,
        stamp: Stamp,
        track: TrackId,
        id: u16,
        revision: &str,
    ) -> bool {
        peer.selection.screen == "CC"
            && peer.selection.track == Some(track)
            && peer.articulations.offer.as_ref().is_some_and(|offer| {
                offer.track == track && offer.stamp == stamp && offer.revision == revision
            })
            && self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.stamp == stamp && selection.track == track)
            && self.stamp == Some(stamp)
            && self.maps.get(&track).is_some_and(|map| {
                id == 0
                    || map
                        .items
                        .iter()
                        .any(|item| item["id"].as_u64() == Some(u64::from(id)))
            })
    }

    pub(crate) fn assign(
        &mut self,
        peer: &Peer,
        session: &mut ProjectSession,
        track: TrackId,
        id: u16,
        revision: &str,
    ) -> Option<()> {
        let stamp = session.stamp();
        if !self.accepts(peer, stamp, track, id, revision) {
            return None;
        }
        let selection = self.selection.as_mut()?;
        let commands: Vec<_> = selection
            .resolve(session)?
            .into_iter()
            .filter(|&(_, current)| current != u64::from(id))
            .map(|(note, _)| Command::SetNoteArticulation {
                note,
                articulation: (id != 0).then_some(u32::from(id)),
            })
            .collect();
        if !commands.is_empty() {
            selection.stamp = session.apply(stamp, &commands).ok()?;
        }
        Some(())
    }
}

fn name_or(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(80)
        .collect()
}

#[test]
fn phone_articulation_swatches_follow_source_index_then_id_across_reordering() {
    let mut items = vec![
        json!({"id":2}),
        json!({"id":7,"sourceColorIndex":-1}),
        json!({"id":1,"sourceColorIndex":9}),
        json!({"id":3,"sourceColorIndex":4,"colorArgb":0x80336699u32}),
        json!({"id":4,"enabled":false}),
    ];
    let mut state = State::default();
    for _ in 0..2 {
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"name":"Strings","articulationMap":{
                    "format":"nota-articulation-map","version":1,"defaultArticulationId":2,
                    "articulations":items
                }}]
            }))
            .unwrap();
        let session = ProjectSession::new(doc);
        state.refresh(&Catalog::from_session(&session), &session);
        let row = &state.maps[&session.track_id(0).unwrap()].items;
        assert_eq!(row.len(), 4);
        for (id, expected) in [
            (1, "#7bc4ba"),
            (2, "#be9fdf"),
            // Nota MainWindow.Remote.cs 155-156 keeps the alpha of a colour of its own.
            (3, "#33669980"),
            (7, "#d49c92"),
        ] {
            let item = row.iter().find(|item| item["id"] == id).unwrap();
            assert_eq!(item["color"], expected);
            assert_eq!(item["default"], id == 2);
        }
        items.reverse();
    }
}

/// Nota RemoteHub.Articulations.cs 66 asks the host for each colour, so a new theme reaches the
/// swatches without an edit.
#[test]
fn phone_articulation_swatches_wear_the_hosts_palette() {
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"name":"Strings","articulationMap":{
                "format":"nota-articulation-map","version":1,"defaultArticulationId":2,
                "articulations":[{"id":2},{"id":3,"colorArgb":0x80336699u32},{"id":9}]
            }}]
        }))
        .unwrap();
    let session = ProjectSession::new(doc);
    let catalog = Catalog::from_session(&session);
    let track = session.track_id(0).unwrap();
    let mut state = State::default();
    state.refresh(&catalog, &session);
    let light: ArticulationPalette = std::array::from_fn(|index| format!("#1000{index:02X}"));
    state.set_palette(light);
    state.refresh(&catalog, &session);
    let colors: Vec<_> = state.maps[&track]
        .items
        .iter()
        .map(|item| item["color"].as_str().unwrap())
        .collect();
    assert_eq!(colors, ["#100002", "#33669980", "#100000"]);
}
