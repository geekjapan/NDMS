// SPDX-License-Identifier: AGPL-3.0-only
// Sidechain editor adapted from Nota ModularView.GlobalSidechain.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::Ui;
use ndms_racks::grouping::DRUM_BASE;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::Value;

use super::model::racks::{RackHost, RackPart};
use super::model::{Graph, Node, NodeId};
use crate::devices_editor::sidechain::{self, Nested};
use crate::settings::Language;

/// The detector that a sidechain cable ends at.
pub(super) struct Key {
    owner: TrackId,
    place: Place,
}

enum Place {
    Effect {
        device: DeviceId,
        slot: usize,
    },
    Instrument(DeviceId),
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        at: Nested,
    },
}

/// Flux is the built-in instrument that reacts to another track.
pub(super) fn instrument_listens(row: &Value) -> bool {
    row["kind"] == 11 && row["pluginId"].as_str().is_none_or(str::is_empty)
}

impl Key {
    pub(super) fn find(graph: &Graph, session: &ProjectSession, node: &Node) -> Option<Self> {
        let owner = node.owner.unwrap_or(TrackId::MASTER);
        let place = match node.id {
            NodeId::Device(device) => {
                let controls = graph.devices.get(&device)?;
                match controls.stage {
                    DeviceKind::Audio => Place::Effect {
                        device,
                        slot: controls.slot,
                    },
                    DeviceKind::Instrument => Place::Instrument(device),
                    DeviceKind::Midi => return None,
                }
            }
            NodeId::MasterDevice(slot) => Place::Effect {
                device: session.device_id(owner, DeviceKind::Audio, slot)?,
                slot,
            },
            NodeId::Rack(host, drum, RackPart::Audio(chain, slot)) => {
                let (rack, stage, index) = match host {
                    RackHost::Device(id) => {
                        let controls = graph.devices.get(&id)?;
                        (id, controls.stage, controls.slot)
                    }
                    RackHost::Master(index) => (
                        session.device_id(TrackId::MASTER, DeviceKind::Audio, index)?,
                        DeviceKind::Audio,
                        index,
                    ),
                };
                let host = match (drum, stage) {
                    (Some(outer), _) => DRUM_BASE - outer as i32,
                    (None, DeviceKind::Instrument) => -1,
                    (None, _) => index as i32,
                };
                let &(kind, parts) = graph.rack_effects.get(&node.id)?;
                Place::Rack {
                    rack,
                    outer_chain: drum,
                    at: Nested {
                        host,
                        chain,
                        slot,
                        kind,
                        parts,
                    },
                }
            }
            _ => return None,
        };
        Some(Self { owner, place })
    }

    /// Routes a whole track into the detector, or nothing.
    pub(super) fn connect(&self, source: Option<TrackId>) -> Command {
        match self.place {
            Place::Effect { device, .. } => Command::SetDeviceSidechain { device, source },
            Place::Instrument(device) => Command::SetInstrumentSidechain {
                device,
                source,
                part: None,
            },
            Place::Rack {
                rack,
                outer_chain,
                at,
            } => {
                let edit = RackEdit::SetSidechain {
                    chain: at.chain,
                    slot: at.slot,
                    source,
                    part: None,
                    tap_pre: None,
                };
                rack_command(rack, outer_chain, edit)
            }
        }
    }

    /// The source, part, tap and level of the key, routed together by the popup's button.
    pub(super) fn inspect(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        language: Language,
    ) -> Option<Command> {
        let manifest = session.document().manifest();
        let bus = if self.owner == TrackId::MASTER {
            &manifest["master"]
        } else {
            &manifest["tracks"][session.track_index(self.owner)?]
        };
        let key = match self.place {
            Place::Effect { slot, .. } => sidechain::Key::effect(&bus["devices"][slot])?,
            Place::Instrument(_) => sidechain::Key::instrument(&bus["instrument"]),
            Place::Rack { at, .. } => sidechain::Key::nested(session, self.owner, at)?,
        };
        let caption = ui.label(language.text("Sidechain source"));
        let label = (caption.id, language.text("Off"));
        let (change, gain_db) =
            key.inspect(ui, session, self.owner, label, language.text("Apply"))?;
        let sidechain::Change { source, part, pre } = change;
        Some(match self.place {
            Place::Effect { device, .. } if (part, pre, gain_db) == (None, None, None) => {
                Command::SetDeviceSidechain { device, source }
            }
            Place::Effect { slot, .. } => Command::SetTrackSidechain {
                track: self.owner,
                device_index: Some(slot),
                source,
                part,
                tap_pre: pre,
                gain_db,
            },
            Place::Instrument(device) => Command::SetInstrumentSidechain {
                device,
                source,
                part,
            },
            Place::Rack {
                rack,
                outer_chain,
                at,
            } => {
                let edit = RackEdit::SetSidechain {
                    chain: at.chain,
                    slot: at.slot,
                    source,
                    part,
                    tap_pre: pre,
                };
                rack_command(rack, outer_chain, edit)
            }
        })
    }
}

fn rack_command(rack: DeviceId, outer_chain: Option<usize>, edit: RackEdit) -> Command {
    match outer_chain {
        Some(outer_chain) => Command::EditNestedDrumRack {
            rack,
            outer_chain,
            edit,
        },
        None => Command::EditRack { rack, edit },
    }
}
