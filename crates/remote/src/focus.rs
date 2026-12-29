// SPDX-License-Identifier: AGPL-3.0-only
// Controller focus follows Nota RemoteHub.State.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

use crate::{
    Core, HostAction, Peer, RemoteEvent,
    controls::{Catalog, Cursor},
};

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MacroFocus {
    pub(crate) track: TrackId,
    cursor: Option<Cursor>,
}

impl ControllerFocus {
    fn cursor(&self, controls: &Catalog) -> Option<Cursor> {
        let KnobTarget::Device {
            track: Some(track),
            device: Some((id, _)),
            page,
        } = &self.target
        else {
            return None;
        };
        let devices = &controls.on_track(Some(*track))?.devices;
        let device = devices.iter().position(|row| row.id() == Some(*id))?;
        let page = (*page).min(devices[device].pages.len().saturating_sub(1));
        Some(Cursor { device, page })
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
                let Some(row) = tracks
                    .iter()
                    .find(|row| row["id"].as_u64() == track.map(u64::from))
                else {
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
                    && let Some(cursor) = self.cursor(controls)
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

impl Core {
    pub(crate) fn macro_focus(&self, stamp: Stamp) -> Option<MacroFocus> {
        self.focus.as_ref().and_then(|(at, focus)| {
            let KnobTarget::Device {
                track: Some(track), ..
            } = focus.target
            else {
                return None;
            };
            if *at != stamp || !self.catalog.macro_track(track) {
                return None;
            }
            let cursor = if self.controls.stamp == Some(stamp) {
                focus.cursor(&self.controls)
            } else {
                None
            };
            Some(MacroFocus { track, cursor })
        })
    }

    pub(crate) fn navigate(
        &self,
        peer: &mut Peer,
        session: &ProjectSession,
        kind: &str,
        index: i32,
        expected: (Option<usize>, Option<usize>),
    ) -> Option<HostAction> {
        let track = peer.selection.track?;
        let surface = self.controls.on_track(Some(track));
        let paged = peer.selection.macro_pages != 0;
        let cursor = surface
            .map(|row| peer.control_cursor.valid(row))
            .unwrap_or_default();
        if expected
            .0
            .is_some_and(|di| di != surface.map_or(0, |row| cursor.wire_index(row, paged)))
            || (paged && expected.1.is_some_and(|pg| pg != cursor.page))
        {
            return None;
        }
        let follow = peer.selection.follow_controller;
        let action = if kind == "track" {
            let next = self.catalog.step_track(track, index)?;
            peer.selection.track = Some(next);
            peer.articulations.revoke();
            if !follow {
                peer.selection.follow = false;
            }
            // A step back onto the controller's current track inherits its live page.
            let active = self
                .macro_focus(session.stamp())
                .filter(|f| follow && f.track == next);
            peer.control_cursor = active.and_then(|f| f.cursor).unwrap_or_else(|| {
                let instrument = session.device_id(next, DeviceKind::Instrument, 0);
                let device = self
                    .controls
                    .on_track(Some(next))
                    .and_then(|row| {
                        row.devices
                            .iter()
                            .position(|d| instrument.is_some() && d.id() == instrument)
                    })
                    .unwrap_or_default();
                Cursor { device, page: 0 }
            });
            HostAction::SelectTrack { track: next }
        } else {
            let surface = surface?;
            let next = cursor.choose(surface, kind, index, paged);
            if next == cursor {
                return None;
            }
            let device = surface.devices.get(next.device)?.id()?;
            peer.control_cursor = next;
            if next.device != cursor.device {
                HostAction::FocusDevice { track, device }
            } else {
                HostAction::SetDevicePage {
                    track,
                    device,
                    page: next.page,
                }
            }
        };
        peer.control_gesture = None;
        peer.macro_gesture = None;
        follow.then_some(action)
    }

    pub(crate) fn follow_controller(&mut self, stamp: Stamp, events: &mut Vec<RemoteEvent>) {
        let target = self.macro_focus(stamp);
        let mut releases = Vec::new();
        for (&connection, peer) in &mut self.connections {
            if peer.device.is_none()
                || !peer.selection.follow_controller
                || peer.selection.screen != "Macros"
            {
                continue;
            }
            // A phone's manual page choice lasts until the hardware moves again.
            if peer.followed_focus == target {
                continue;
            }
            peer.followed_focus = target;
            let Some(MacroFocus { track, cursor }) = target else {
                continue;
            };
            if peer.selection.track != Some(track) {
                peer.release(connection, events, |_, _| false);
                peer.release_pedals(connection, stamp.generation, &mut releases, |_| true);
                peer.articulations.revoke();
                peer.selection.track = Some(track);
            } else if cursor.is_none() || Some(peer.control_cursor) == cursor {
                continue;
            }
            peer.control_cursor = cursor.unwrap_or_default();
            peer.control_gesture = None;
            peer.macro_gesture = None;
        }
        self.coalesce_pedal_releases(&mut releases);
        events.extend(releases);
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
