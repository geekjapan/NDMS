// SPDX-License-Identifier: AGPL-3.0-only
// Controller focus follows Nota RemoteHub.State.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

use crate::controls::{Catalog, Cursor};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerFocus {
    pub controller: String,
    pub target: KnobTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KnobTarget {
    Device {
        track: Option<TrackId>,
        device: Option<(DeviceId, String)>,
        page: usize,
    },
    Volume {
        origin: usize,
    },
    Pan {
        origin: usize,
    },
    Send {
        origin: usize,
        bus: u8,
    },
}

impl ControllerFocus {
    pub(crate) fn cursor(&self, controls: &Catalog) -> Option<(TrackId, Cursor)> {
        let KnobTarget::Device {
            track: Some(track),
            device: Some((id, _)),
            page,
        } = &self.target
        else {
            return None;
        };
        let devices = &controls.on_track(Some(*track))?.devices;
        let device = devices.iter().position(|row| {
            row.pages
                .iter()
                .flat_map(|page| &page.knobs)
                .next()
                .is_some_and(|knob| knob.binding.device() == *id)
        })?;
        let page = (*page).min(devices[device].pages.len().saturating_sub(1));
        Some((*track, Cursor { device, page }))
    }

    pub(crate) fn packet(
        &self,
        session: &ProjectSession,
        controls: &Catalog,
        tracks: &[Value],
    ) -> Value {
        let mut packet = json!({
            "t":"foc", "on":true, "ctl":self.controller, "mode":"device",
            "id":0, "tn":"", "dev":null, "md":null, "pg":0, "pn":0, "pgn":"", "bank":[0,0],
        });
        let bank = |origin: usize| {
            let first = origin.min(tracks.len().saturating_sub(1));
            [
                usize::from(!tracks.is_empty()) + first,
                (first + 8).min(tracks.len()),
            ]
        };
        match &self.target {
            KnobTarget::Volume { origin } => {
                packet["mode"] = json!("volume");
                packet["bank"] = json!(bank(*origin));
            }
            KnobTarget::Pan { origin } => {
                packet["mode"] = json!("pan");
                packet["bank"] = json!(bank(*origin));
            }
            KnobTarget::Send { origin, bus } => {
                packet["mode"] = json!("send");
                packet["send"] = json!(bus);
                packet["bank"] = json!(bank(*origin));
            }
            KnobTarget::Device { track, device, .. } => {
                let Some(index) = track.and_then(|track| session.track_index(track)) else {
                    return packet;
                };
                let Some(row) = tracks.get(index) else {
                    return packet;
                };
                packet["id"] = row["id"].clone();
                packet["tn"] = row["name"].clone();
                let Some((id, name)) = device else {
                    return packet;
                };
                let Some((section, slot)) = address(session, index, *id) else {
                    return packet;
                };
                packet["dev"] = json!(name);
                packet["ms"] = json!(section);
                packet["mi"] = json!(slot);
                if section != "midi" {
                    packet["md"] = json!(slot);
                }
                packet["pn"] = json!(1);
                if controls.stamp == Some(session.stamp())
                    && let Some((_, cursor)) = self.cursor(controls)
                    && let Some(surface) = controls.on_track(*track)
                {
                    let pages = &surface.devices[cursor.device].pages;
                    packet["pg"] = json!(cursor.page);
                    packet["pn"] = json!(pages.len());
                    packet["pgn"] = json!(pages[cursor.page].name);
                }
            }
        }
        packet
    }
}

fn address(session: &ProjectSession, track: usize, id: DeviceId) -> Option<(&'static str, i64)> {
    if session.device_id_at_track_index(track, DeviceKind::Instrument, 0) == Some(id) {
        return Some(("inst", -1));
    }
    for (kind, section) in [(DeviceKind::Audio, "audio"), (DeviceKind::Midi, "midi")] {
        let mut slots = (0..).map_while(|i| session.device_id_at_track_index(track, kind, i));
        if let Some(index) = slots.position(|device| device == id) {
            return Some((section, index as i64));
        }
    }
    None
}
