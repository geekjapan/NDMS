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

    pub(super) fn rack_address(self) -> Option<ndms_racks::HostedEffectAddress> {
        let Self::Rack {
            outer_chain,
            chain,
            slot,
            ..
        } = self
        else {
            return None;
        };
        Some(ndms_racks::HostedEffectAddress {
            drum: outer_chain,
            chain,
            slot,
        })
    }

    pub(super) fn layout(self, session: &ProjectSession) -> u64 {
        match self {
            Self::Rack {
                owner: RackOwner::Track(device),
                ..
            } => session.custom_rack_layout(device.id),
            _ => 0,
        }
    }

    pub(super) fn read_child(
        self,
        document: &ndms_project::ProjectDocument,
        row: &Value,
    ) -> Result<(bundle::Stored, Value), String> {
        let missing = "This custom rack effect is no longer available.";
        let stage = self
            .track_card()
            .map_or(DeviceKind::Audio, |device| device.stage);
        let (kind, state) = rack_input(stage, row).ok_or(missing)?;
        let rack = ndms_racks::read_state(document, kind, Some(state))
            .map_err(|error| error.to_string())?;
        let path = self.rack_address().ok_or(missing)?;
        let address = ndms_session::RackHostedAddress {
            drum: path.drum,
            chain: path.chain,
            slot: Some(path.slot),
        };
        let child = address.child(&rack).ok_or(missing)?;
        let stored = bundle::read_saved(document, custom_effect_state(child).ok_or(missing)?)?;
        Ok((stored, serde_json::json!({"params":child.params})))
    }
}

pub(crate) fn rack_input(stage: DeviceKind, row: &Value) -> Option<(RackKind, &str)> {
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
                    visit_rack(
                        document,
                        RackOwner::Track(device),
                        &rack,
                        None,
                        &prefix,
                        &mut |target, _, _| targets.push(target),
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
            visit_rack(
                document,
                RackOwner::Master(slot),
                &rack,
                None,
                &format!("Master · Audio Effect Rack {}", slot + 1),
                &mut |target, _, _| targets.push(target),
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

fn visit_rack(
    document: &ndms_project::ProjectDocument,
    owner: RackOwner,
    rack: &RackState,
    outer_chain: Option<usize>,
    prefix: &str,
    visit: &mut impl FnMut(ReviewTarget, &Child, bundle::Stored),
) {
    for (chain, contents) in rack.chains.iter().enumerate() {
        let label = if contents.name.trim().is_empty() {
            format!("{prefix} · Chain {}", chain + 1)
        } else {
            format!("{prefix} · Chain {} ({})", chain + 1, contents.name)
        };
        for (slot, effect) in contents.effects.iter().enumerate() {
            if let Some(state) = custom_effect_state(effect)
                && let Ok(stored) = bundle::read_saved(document, state)
            {
                visit(
                    ReviewTarget {
                        location: ReviewLocation::Rack {
                            owner,
                            outer_chain,
                            chain,
                            slot,
                        },
                        label: format!("{label} · Custom Audio Effect {}", slot + 1),
                    },
                    effect,
                    stored,
                );
            }
        }
        if outer_chain.is_none()
            && let Some(nested) = contents.instrument.payload.rack()
        {
            visit_rack(
                document,
                owner,
                nested,
                Some(chain),
                &format!("{label} · Drum Rack"),
                visit,
            );
        }
    }
}

// The arrangement picker has already resolved the parent. Decode its rack
// once, even if several children have their own scripts and control lists.
pub(crate) fn rack_controls(
    session: &ProjectSession,
    owner: RackOwner,
    row: &Value,
    slot: usize,
) -> Vec<(ReviewTarget, super::controller::Controls)> {
    let stage = match owner {
        RackOwner::Track(device) => device.stage,
        RackOwner::Master(_) => DeviceKind::Audio,
    };
    let mut controls = Vec::new();
    let document = session.document();
    if let Some((kind, state)) = rack_input(stage, row)
        && let Ok(rack) = ndms_racks::read_state(document, kind, Some(state))
    {
        let title = match kind {
            RackKind::Instrument => "Instrument Rack".into(),
            RackKind::Drum => "Drum Rack".into(),
            _ => format!("Rack {}", slot + 1),
        };
        visit_rack(
            document,
            owner,
            &rack,
            None,
            &title,
            &mut |target, child, stored| {
                let review = super::Review::from_bundle(
                    session,
                    document,
                    target.location,
                    &serde_json::json!({"params":child.params}),
                    stored,
                    Kind::Audio,
                );
                if let Some(values) = review.controls() {
                    controls.push((target, values));
                }
            },
        );
    }
    controls
}
