// SPDX-License-Identifier: AGPL-3.0-only
// Effect rack tool contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, DeviceId, DeviceKind, RackEdit, RackState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    insert_macros::InsertMacroControls, project_view::ProjectView, track_order, wire::Edit,
};

pub(crate) const MAX_RACK_SNAPSHOT_ITEMS: usize = 1024;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct InsertRack {
    pub(crate) id: Option<DeviceId>,
    pub(crate) chains: RackChains,
    pub(crate) layout: Option<ndms_session::rack_layout::RackLayout>,
    pub(crate) controls: Option<InsertMacroControls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) restoration: Option<crate::rack_grouping::Restoration>,
    /// Whether a plug-in was anywhere in the rack when the run started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) plugins: bool,
}

pub(crate) fn has_plugin(rack: &RackState) -> bool {
    rack.chains.iter().any(|chain| {
        let mut children = std::iter::once(&chain.instrument)
            .chain(&chain.effects)
            .chain(&chain.midi);
        children.any(|child| {
            !child.plugin_id.is_empty() || child.payload.rack().is_some_and(has_plugin)
        })
    })
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RackChains {
    Audio(usize),
    Midi(Vec<Vec<bool>>),
}

impl InsertRack {
    pub(crate) fn capture(
        state: &RackState,
        id: Option<DeviceId>,
        family: DeviceKind,
        budget: &mut usize,
        layout_budget: &mut usize,
        macro_budget: &mut usize,
    ) -> Option<Self> {
        let count = state.chains.len();
        let items = count
            + if family == DeviceKind::Midi {
                state.chains.iter().map(|chain| chain.midi.len()).sum()
            } else {
                0
            };
        *budget = budget.checked_sub(items)?;
        let chains = match family {
            DeviceKind::Audio => RackChains::Audio(count),
            DeviceKind::Midi => RackChains::Midi(
                state
                    .chains
                    .iter()
                    .map(|chain| {
                        chain
                            .midi
                            .iter()
                            .map(|child| {
                                child.plugin_id.is_empty()
                                    && child.kind != 6
                                    && child.payload.bytes().is_some_and(|bytes| bytes.is_empty())
                                    && DeviceKind::Midi.supports_builtin_effect(child.kind)
                            })
                            .collect()
                    })
                    .collect(),
            ),
            DeviceKind::Instrument => return None,
        };
        Some(Self {
            id,
            chains,
            layout: crate::rack_reads::capture(state, layout_budget),
            controls: InsertMacroControls::capture(state, family, macro_budget),
            restoration: None,
            plugins: has_plugin(state),
        })
    }

    pub(crate) fn appended(family: DeviceKind, kind: i32) -> Option<Self> {
        let chains = match (family, kind) {
            (DeviceKind::Audio, 5) => RackChains::Audio(0),
            (DeviceKind::Midi, 6) => RackChains::Midi(vec![Vec::new()]),
            _ => return None,
        };
        use ndms_session::rack_layout::{ChainLayout, RackKind, RackLayout};
        let mut layout = match family {
            DeviceKind::Audio => RackLayout::empty(RackKind::Audio),
            DeviceKind::Midi => RackLayout::empty(RackKind::Midi),
            DeviceKind::Instrument => unreachable!(),
        };
        if family == DeviceKind::Midi {
            layout.chains.push(ChainLayout::default());
        }
        Some(Self {
            id: None,
            chains,
            layout: Some(layout),
            controls: Some(InsertMacroControls::appended(family)),
            restoration: (family == DeviceKind::Midi)
                .then(crate::rack_grouping::Restoration::default),
            plugins: false,
        })
    }

    /// The rack went to another track, where no device in it has playback approval.
    pub(crate) fn arrive(&mut self, keeps_identity: bool) {
        self.id = self.id.filter(|_| keeps_identity);
        if let Some(controls) = &mut self.controls {
            controls.forget_plugins();
        }
    }
}

pub(crate) struct EffectRackEdit {
    track_id: u32,
    index: usize,
    expected: Option<DeviceId>,
    edit: RackEdit,
}

impl EffectRackEdit {
    pub(crate) fn command(
        self,
        ids: &[(u32, ndms_session::TrackId)],
    ) -> Result<Command, crate::ScriptError> {
        Ok(Command::EditInsertRack {
            track: track_order::resolve_track(ids, self.track_id)?,
            kind: DeviceKind::Audio,
            index: self.index,
            expected: self.expected,
            edit: self.edit,
        })
    }
}

impl Edit {
    pub(crate) fn stage_effect_rack(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(EffectRackEdit, Value)>, &'static str> {
        let (track_id, index) = match *self {
            Self::SetEffectRackChainMix {
                track_id,
                device_index,
                ..
            }
            | Self::SetEffectRackChainSelect {
                track_id,
                device_index,
                ..
            }
            | Self::SetEffectRackDrywet {
                track_id,
                device_index,
                ..
            }
            | Self::SetEffectRackMode {
                track_id,
                device_index,
                ..
            }
            | Self::SetEffectRackVolume {
                track_id,
                device_index,
                ..
            }
            | Self::AddEffectRackChain {
                track_id,
                device_index,
                ..
            }
            | Self::DuplicateEffectRackChain {
                track_id,
                device_index,
                ..
            }
            | Self::RemoveEffectRackChain {
                track_id,
                device_index,
                ..
            }
            | Self::SetEffectRackChainInstrument {
                track_id,
                device_index,
                ..
            } => (track_id, device_index),
            _ => return Ok(None),
        };
        let rack = project.insert_rack_mut(track_id, DeviceKind::Audio, index)?;
        let RackChains::Audio(chains) = &mut rack.chains else {
            return Err("expected a built-in Audio Effect Rack");
        };
        let expected = rack.id;
        let mut reply = Value::Null;
        let edit = match *self {
            Self::SetEffectRackChainMix {
                chain,
                ref field,
                value,
                ..
            } => {
                if chain >= *chains || !value.is_finite() {
                    return Err("invalid effect rack chain mixer target or value");
                }
                let (volume, pan, mute, solo) = match field.to_ascii_lowercase().as_str() {
                    "gain" if (0. ..=4.).contains(&value) => (Some(value), None, None, None),
                    "gain" => return Err("chain gain outside 0..4"),
                    "pan" => (None, Some(value.clamp(-1., 1.)), None, None),
                    "mute" => (None, None, Some(value != 0.), None),
                    "solo" => (None, None, None, Some(value != 0.)),
                    _ => return Err("unknown rack chain mix field"),
                };
                RackEdit::SetChainMix {
                    chain,
                    volume,
                    pan,
                    mute,
                    solo,
                    transpose: None,
                }
            }
            Self::SetEffectRackChainSelect { value, .. } => RackEdit::SetSelector {
                selector: unit(value)?,
            },
            Self::SetEffectRackDrywet { value, .. } => RackEdit::SetDryWet {
                value: unit(value)?,
            },
            Self::SetEffectRackMode { mode, .. } => RackEdit::SetRackMode {
                mode: mode.clamp(0, 2) as u8,
            },
            Self::SetEffectRackVolume { value, .. } => RackEdit::SetRackGain {
                volume: unit(value)?,
            },
            Self::AddEffectRackChain { .. } => {
                require_chain_capacity(*chains)?;
                reply = (*chains).into();
                *chains += 1;
                RackEdit::AddChain {
                    instrument_kind: None,
                }
            }
            Self::DuplicateEffectRackChain { chain, .. } => {
                require_chain_capacity(*chains)?;
                if chain >= *chains {
                    return Err("unknown effect rack chain");
                }
                let index = chain + 1;
                reply = index.into();
                *chains += 1;
                RackEdit::DuplicateChain { chain, index }
            }
            Self::RemoveEffectRackChain { chain, .. } => {
                if chain >= *chains {
                    return Err("unknown effect rack chain");
                }
                reply = true.into();
                *chains -= 1;
                RackEdit::RemoveChain { chain }
            }
            Self::SetEffectRackChainInstrument {
                chain,
                instrument_kind,
                ..
            } => {
                if chain >= *chains {
                    return Err("unknown effect rack chain");
                }
                if matches!(instrument_kind, 3 | 4 | 19 | 20)
                    || !u32::try_from(instrument_kind)
                        .is_ok_and(DeviceKind::supports_builtin_instrument)
                {
                    return Err("instrument kind is not available in an Audio Effect Rack");
                }
                reply = true.into();
                RackEdit::SetChainInstrument {
                    chain,
                    instrument_kind,
                }
            }
            _ => unreachable!(),
        };
        if let Some(controls) = &mut rack.controls {
            controls.stage_structure(&edit)?;
        }
        if matches!(
            edit,
            RackEdit::AddChain {
                instrument_kind: None
            }
        ) && rack
            .layout
            .as_ref()
            .is_some_and(|layout| layout.chains.is_empty())
        {
            rack.restoration = Some(crate::rack_grouping::Restoration::default());
        }
        crate::rack_grouping::observe_rack_edit(&mut rack.restoration, &edit);
        crate::rack_reads::stage(rack.layout.as_mut(), DeviceKind::Audio, &edit);
        project.automation.after_rack_edit(track_id, &edit);
        Ok(Some((
            EffectRackEdit {
                track_id,
                index,
                expected,
                edit,
            },
            reply,
        )))
    }
}

fn unit(value: f64) -> Result<f64, &'static str> {
    value
        .is_finite()
        .then(|| value.clamp(0., 1.))
        .ok_or("invalid effect rack value")
}

fn require_chain_capacity(chains: usize) -> Result<(), &'static str> {
    if chains >= 128 {
        return Err("effect rack chain capacity reached");
    }
    Ok(())
}
