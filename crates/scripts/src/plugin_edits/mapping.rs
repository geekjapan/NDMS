// SPDX-License-Identifier: AGPL-3.0-only
// Rack macro targets adapted from Nota DAW Team and contributors (2026).

use ndms_session::{DeviceKind, PluginId, RackMappingTarget, Stamp, rack_layout::Child};
use serde::{Deserialize, Serialize};

use crate::{project_view::ProjectView, wire::Edit};

const CUSTOM_EFFECT: i32 = 28;

/// What a macro can reach at one place of a rack chain.
#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum MacroChild {
    Builtin(i32),
    /// The knobs that the source of a Custom effect declares, one bit for each slot.
    Custom(u64),
    /// A plug-in, with its parameter count when the owner shares it.
    Plugin(Option<(PluginId, usize)>),
    Unavailable,
}

impl MacroChild {
    pub(crate) fn capture(family: DeviceKind, child: &Child) -> Self {
        if !child.plugin_id.is_empty() {
            Self::Plugin(None)
        } else if child.payload.rack().is_some() || family == DeviceKind::Midi && child.kind == 6 {
            Self::Unavailable
        } else if family == DeviceKind::Audio && child.kind == CUSTOM_EFFECT {
            Self::Custom(0)
        } else {
            Self::Builtin(child.kind)
        }
    }

    /// A copied plug-in is a new one that nobody has approved.
    pub(crate) fn copied(self) -> Self {
        match self {
            Self::Plugin(_) => Self::Plugin(None),
            other => other,
        }
    }

    pub(crate) fn read_custom(&mut self, child: &Child, knobs: &impl Fn(&Child) -> u64) {
        if let Self::Custom(slots) = self {
            *slots = knobs(child);
        }
    }

    /// The session's target for one parameter. `target` is the one of a device that NDMS renders.
    pub(crate) fn target(
        self,
        family: DeviceKind,
        [chain, parameter]: [usize; 2],
        slot: Option<usize>,
        target: RackMappingTarget,
    ) -> Option<RackMappingTarget> {
        match self {
            Self::Builtin(kind) => family
                .supports_rack_mapping_parameter(kind, parameter)
                .then_some(target),
            Self::Custom(slots) => {
                (parameter < 64 && slots >> parameter & 1 == 1).then_some(target)
            }
            Self::Plugin(Some((plugin_id, parameter_count))) => (parameter < parameter_count)
                .then_some(RackMappingTarget::Hosted {
                    chain,
                    slot,
                    plugin_id,
                    parameter,
                    parameter_count,
                }),
            Self::Plugin(None) | Self::Unavailable => None,
        }
    }

    /// Whether the session alone knows what a macro does to this device.
    pub(crate) fn keeps_own_parameters(self) -> bool {
        matches!(self, Self::Custom(_) | Self::Plugin(_))
    }

    fn share(&mut self, plugin: PluginId, parameters: usize) {
        if let Self::Plugin(shared) = self {
            *shared = Some((plugin, parameters));
        }
    }

    fn is_shared_plugin(self) -> bool {
        matches!(self, Self::Plugin(Some(_)))
    }
}

/// Plug-ins in rack chains whose parameters the owner shares, at their places in one revision.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publication {
    pub(super) stamp: Stamp,
    children: Vec<SharedChild>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SharedChild {
    track: u32,
    /// None is the rack in the instrument place.
    rack: Option<usize>,
    chain: usize,
    slot: Option<usize>,
    plugin: PluginId,
    parameters: usize,
}

impl Publication {
    /// Before the first edit of a run, while the places still hold.
    pub(crate) fn mark(&self, project: &mut ProjectView) {
        for shared in &self.children {
            let child = match shared.rack {
                Some(index) => project
                    .insert_rack_mut(shared.track, DeviceKind::Audio, index)
                    .ok()
                    .and_then(|rack| rack.controls.as_mut())
                    .and_then(|controls| controls.child_mut(shared.chain, shared.slot)),
                None => project
                    .rack_chains
                    .get_mut(&shared.track)
                    .and_then(|chains| chains.macros.as_mut())
                    .and_then(|macros| macros.child_mut(shared.chain, shared.slot)),
            };
            if let Some(child) = child {
                child.share(shared.plugin, shared.parameters);
            }
        }
    }
}

impl Edit {
    /// Whether this edit gives a macro to a parameter of a plug-in.
    pub(crate) fn maps_plugin(&self, project: &mut ProjectView) -> bool {
        let slot = |device: i32| match device {
            -1 => Some(None),
            device => usize::try_from(device).ok().map(Some),
        };
        let child = match *self {
            Self::AddMacroMapping {
                track_id,
                chain,
                device_index,
                ..
            } => slot(device_index).and_then(|slot| {
                let chains = project.rack_chains.get_mut(&track_id)?;
                chains.macros.as_mut()?.child_mut(chain, slot)
            }),
            Self::AddEffectRackMapping {
                track_id,
                device_index,
                chain,
                target_device,
                ..
            } => slot(target_device).and_then(|slot| {
                project
                    .insert_rack_mut(track_id, DeviceKind::Audio, device_index)
                    .ok()?
                    .controls
                    .as_mut()?
                    .child_mut(usize::try_from(chain).ok()?, slot)
            }),
            _ => None,
        };
        child.is_some_and(|child| child.is_shared_plugin())
    }
}
