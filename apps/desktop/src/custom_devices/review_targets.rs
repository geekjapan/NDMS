// SPDX-License-Identifier: AGPL-3.0-only

use ndms_racks::{Child, RackKind, RackReadBudget, RackState};
use serde_json::Value;

use super::{Device, DeviceKind, Kind, ProjectSession, bundle, kind};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum ReviewLocation {
    Track(Device),
    Master(usize),
    Rack {
        owner: RackOwner,
        outer_chain: Option<usize>,
        chain: usize,
        slot: usize,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum RackOwner {
    Track(Device),
    Master(usize),
}

#[derive(Clone)]
pub(crate) struct ReviewTarget {
    pub(crate) location: ReviewLocation,
    pub(crate) label: String,
}

impl ReviewLocation {
    pub(crate) fn track_card(self) -> Option<Device> {
        match self {
            Self::Track(device)
            | Self::Rack {
                owner: RackOwner::Track(device),
                ..
            } => Some(device),
            _ => None,
        }
    }

    pub(crate) fn saved_source(self, session: &ProjectSession) -> Result<String, String> {
        let document = session.document();
        let missing = "This custom device is no longer available.";
        let stored = match self {
            Self::Track(_) => return Err(missing.into()),
            Self::Master(slot) => {
                let row = &document.manifest()["master"]["devices"][slot];
                if kind(DeviceKind::Audio, row).is_none() || !row["pluginId"].is_null() {
                    return Err(missing.into());
                }
                bundle::read(document, row)?
            }
            Self::Rack {
                owner,
                outer_chain,
                chain,
                slot,
            } => {
                let rack = match owner {
                    RackOwner::Track(device) => session
                        .rack_state(device.id)
                        .map_err(|error| error.to_string())?,
                    RackOwner::Master(slot) => {
                        let (kind, state) = rack_input(
                            DeviceKind::Audio,
                            &document.manifest()["master"]["devices"][slot],
                        )
                        .ok_or(missing)?;
                        ndms_racks::read_state(document, kind, Some(state))
                            .map_err(|error| error.to_string())?
                    }
                };
                let rack = match outer_chain {
                    Some(outer) => rack
                        .chains
                        .get(outer)
                        .and_then(|chain| chain.instrument.payload.rack())
                        .ok_or(missing)?,
                    None => &rack,
                };
                let bytes = rack
                    .chains
                    .get(chain)
                    .and_then(|chain| chain.effects.get(slot))
                    .and_then(custom_effect_state)
                    .ok_or(missing)?;
                bundle::read_saved(document, bytes)?
            }
        };
        Ok(bundle::unpack(stored.source).0)
    }
}

fn rack_input(stage: DeviceKind, row: &Value) -> Option<(RackKind, &str)> {
    if !row["pluginId"].is_null() {
        return None;
    }
    let kind = match (stage, crate::devices_editor::builtin_kind(stage, row)?) {
        (DeviceKind::Instrument, 3) => RackKind::Instrument,
        (DeviceKind::Instrument, 4) => RackKind::Drum,
        (DeviceKind::Audio, 5) => RackKind::Audio,
        _ => return None,
    };
    Some((kind, row["state"].as_str()?))
}

fn custom_effect_state(child: &Child) -> Option<&[u8]> {
    (child.kind == 28 && child.plugin_id.is_empty())
        .then(|| child.payload.bytes())
        .flatten()
}

pub(super) fn collect(session: &ProjectSession) -> Vec<ReviewTarget> {
    let document = session.document();
    let mut targets = Vec::new();
    let mut rack_budget = RackReadBudget::default();
    for (index, node) in crate::song::array(&document.manifest()["tracks"])
        .iter()
        .enumerate()
    {
        let Some(track) = session.track_id(index) else {
            continue;
        };
        let track_name = node["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .map_or_else(|| format!("Track {}", index + 1), str::to_owned);
        for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
            if stage != DeviceKind::Audio && node["type"].as_u64() != Some(1) {
                continue;
            }
            for (slot, row) in crate::devices_editor::stage_values(node, stage)
                .iter()
                .enumerate()
            {
                let Some(id) = session.device_id(track, stage, slot) else {
                    continue;
                };
                let device = Device { track, id, stage };
                if let Some(name) = custom_name(stage, row, slot)
                    && bundle::read(document, row).is_ok()
                {
                    targets.push(ReviewTarget {
                        location: ReviewLocation::Track(device),
                        label: format!("{track_name} · {name}"),
                    });
                }
                if let Some((rack_kind, state)) = rack_input(stage, row)
                    && let Ok(rack) = rack_budget.read(document, rack_kind, Some(state))
                {
                    let prefix = match rack_kind {
                        RackKind::Audio => format!("{track_name} · Audio Effect Rack {}", slot + 1),
                        RackKind::Drum => format!("{track_name} · Drum Rack"),
                        _ => format!("{track_name} · Instrument Rack"),
                    };
                    collect_rack(
                        document,
                        RackOwner::Track(device),
                        &rack,
                        None,
                        &prefix,
                        &mut targets,
                    );
                }
            }
        }
    }
    for (slot, row) in crate::song::array(&document.manifest()["master"]["devices"])
        .iter()
        .enumerate()
    {
        if let Some(name) = custom_name(DeviceKind::Audio, row, slot)
            && bundle::read(document, row).is_ok()
        {
            targets.push(ReviewTarget {
                location: ReviewLocation::Master(slot),
                label: format!("Master · {name}"),
            });
        }
        if let Some((rack_kind, state)) = rack_input(DeviceKind::Audio, row)
            && let Ok(rack) = rack_budget.read(document, rack_kind, Some(state))
        {
            collect_rack(
                document,
                RackOwner::Master(slot),
                &rack,
                None,
                &format!("Master · Audio Effect Rack {}", slot + 1),
                &mut targets,
            );
        }
    }
    targets
}

fn custom_name(stage: DeviceKind, row: &Value, slot: usize) -> Option<String> {
    if !row["pluginId"].is_null() {
        return None;
    }
    Some(match kind(stage, row)? {
        Kind::Audio => format!("Custom Audio Effect {}", slot + 1),
        Kind::Midi => format!("Custom MIDI Effect {}", slot + 1),
        Kind::Instrument => "Custom Instrument".to_owned(),
    })
}

fn collect_rack(
    document: &ndms_project::ProjectDocument,
    owner: RackOwner,
    rack: &RackState,
    outer_chain: Option<usize>,
    prefix: &str,
    targets: &mut Vec<ReviewTarget>,
) {
    for (chain, contents) in rack.chains.iter().enumerate() {
        let label = if contents.name.trim().is_empty() {
            format!("{prefix} · Chain {}", chain + 1)
        } else {
            format!("{prefix} · Chain {} ({})", chain + 1, contents.name)
        };
        for (slot, effect) in contents.effects.iter().enumerate() {
            if custom_effect_state(effect)
                .is_some_and(|state| bundle::read_saved(document, state).is_ok())
            {
                targets.push(ReviewTarget {
                    location: ReviewLocation::Rack {
                        owner,
                        outer_chain,
                        chain,
                        slot,
                    },
                    label: format!("{label} · Custom Audio Effect {}", slot + 1),
                });
            }
        }
        if outer_chain.is_none()
            && let Some(nested) = contents.instrument.payload.rack()
        {
            collect_rack(
                document,
                owner,
                nested,
                Some(chain),
                &format!("{label} · Drum Rack"),
                targets,
            );
        }
    }
}
