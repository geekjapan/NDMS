// SPDX-License-Identifier: AGPL-3.0-only
// Rack tool wire formats adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceKind, RackEdit, RackMappingCurve, RackState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{instrument_macros::InstrumentMacros, project_view::ProjectView, wire::Edit};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RackKind {
    Instrument,
    Drum,
}

impl RackKind {
    pub(crate) fn capture(track: &Value) -> Option<Self> {
        let instrument = &track["instrument"];
        let plugin = &instrument["pluginId"];
        if track["type"] != 1 || (!plugin.is_null() && plugin != "") {
            return None;
        }
        match instrument["kind"].as_i64()? {
            3 => Some(Self::Instrument),
            4 => Some(Self::Drum),
            _ => None,
        }
    }
}

impl Edit {
    pub(crate) fn stage_track_rack(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(u32, RackEdit)>, &'static str> {
        let drum = self.drum_rack_edit();
        let track_id = match *self {
            Self::SetChainMix { track_id, .. }
            | Self::SetChainName { track_id, .. }
            | Self::SetChainTriggerNote { track_id, .. }
            | Self::SetChainZone { track_id, .. }
            | Self::SetRackGlide { track_id, .. }
            | Self::SetRackMono { track_id, .. }
            | Self::SetRackVolume { track_id, .. } => track_id,
            _ => match &drum {
                Some((track_id, _)) => *track_id,
                None => return Ok(None),
            },
        };
        if !project.tracks.iter().any(|track| track.id == track_id) {
            return Err("unknown trackId");
        }
        let kind = project
            .racks
            .get(&track_id)
            .ok_or("expected a built-in track rack")?;
        if let Some(drum) = drum {
            return if *kind == RackKind::Drum {
                Ok(Some(drum))
            } else {
                Err("expected a built-in Drum Rack")
            };
        }
        let midi = |note| {
            (0..=127)
                .contains(&note)
                .then_some(note)
                .ok_or("rack note or zone endpoint outside 0..127")
        };
        let finite = |value: f64| {
            value
                .is_finite()
                .then_some(value)
                .ok_or("invalid rack value")
        };
        let unit = |value| finite(value).map(|value| value.clamp(0., 1.));
        let edit = match *self {
            Self::SetChainMix {
                chain,
                ref field,
                value,
                ..
            } => {
                let value = finite(value)?;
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
            Self::SetChainName {
                chain, ref name, ..
            } => {
                if name.len() > 64 * 1024 || name.contains('\0') {
                    return Err("rack name is too large or contains NUL");
                }
                RackEdit::SetChainName {
                    chain,
                    name: name.clone(),
                }
            }
            Self::SetChainTriggerNote { chain, note, .. } if *kind == RackKind::Drum => {
                RackEdit::SetChainTrigger {
                    chain,
                    note: midi(note)?,
                }
            }
            Self::SetChainZone {
                chain,
                key_lo,
                key_hi,
                vel_lo,
                vel_hi,
                ..
            } => RackEdit::SetChainZone {
                chain,
                key: [Some(midi(key_lo)?), Some(midi(key_hi)?)],
                velocity: [Some(midi(vel_lo)?), Some(midi(vel_hi)?)],
                select: [None, None],
            },
            Self::SetRackGlide { value, .. } if *kind == RackKind::Instrument => {
                RackEdit::SetInstrumentBehavior {
                    mono: None,
                    glide: Some(unit(value)?),
                }
            }
            Self::SetRackMono { on, .. } if *kind == RackKind::Instrument => {
                RackEdit::SetInstrumentBehavior {
                    mono: Some(on),
                    glide: None,
                }
            }
            Self::SetRackVolume { value, .. } => RackEdit::SetRackGain {
                volume: unit(value)?,
            },
            _ => return Err("rack kind does not support this operation"),
        };
        crate::rack_reads::stage(
            project.rack_layouts.get_mut(&track_id),
            DeviceKind::Instrument,
            &edit,
        );
        Ok(Some((track_id, edit)))
    }

    fn drum_rack_edit(&self) -> Option<(u32, RackEdit)> {
        let pad = |chain, choke, tune, decay| RackEdit::SetChainPad {
            chain,
            choke,
            tune,
            decay,
        };
        Some(match *self {
            Self::SetPadChoke {
                track_id,
                chain,
                group,
            } => (
                track_id,
                pad(chain, Some(group.clamp(0, 8) as u8), None, None),
            ),
            Self::SetPadTune {
                track_id,
                chain,
                semitones,
            } => (
                track_id,
                pad(chain, None, Some(semitones.clamp(-48, 48) as i16), None),
            ),
            Self::SetPadDecay {
                track_id,
                chain,
                value,
            } => (track_id, pad(chain, None, None, Some(value.clamp(0., 1.)))),
            Self::SetKitSwing { track_id, value } => (
                track_id,
                RackEdit::SetKitTiming {
                    swing: Some(value.clamp(0., 1.)),
                    humanize: None,
                },
            ),
            Self::SetKitHumanize { track_id, value } => (
                track_id,
                RackEdit::SetKitTiming {
                    swing: None,
                    humanize: Some(value.clamp(0., 1.)),
                },
            ),
            _ => return None,
        })
    }
}

pub(crate) const MAX_PROJECT_CHAIN_ROWS: usize = 8192;
const MAX_CHAINS: usize = 128;
const MAX_MIDI_CHAINS: usize = 16;
const MAX_MIDI_EFFECTS: usize = 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct RackChains {
    pub(crate) midi: Vec<Vec<ChainMidiEffect>>,
    pub(crate) macros: Option<InstrumentMacros>,
    /// Whether a plug-in was anywhere in the rack when the run started.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) plugins: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ChainMidiEffect {
    kind: i32,
    bypassed: bool,
    pub(crate) map_kind: Option<i32>,
}

impl RackChains {
    pub(crate) fn capture(
        rack: &RackState,
        budget: &mut usize,
        macro_budget: &mut usize,
    ) -> Option<Self> {
        let rows = rack.chains.len()
            + rack
                .chains
                .iter()
                .map(|chain| chain.midi.len())
                .sum::<usize>();
        *budget = budget.checked_sub(rows)?;
        Some(Self {
            midi: rack
                .chains
                .iter()
                .map(|chain| {
                    chain
                        .midi
                        .iter()
                        .map(|child| ChainMidiEffect {
                            kind: child.kind,
                            bypassed: child.bypassed,
                            map_kind: child.plugin_id.is_empty().then_some(child.kind),
                        })
                        .collect()
                })
                .collect(),
            macros: InstrumentMacros::capture(rack, macro_budget),
            plugins: crate::effect_rack::has_plugin(rack),
        })
    }

    pub(crate) fn for_new_track() -> Self {
        Self {
            macros: Some(InstrumentMacros::default()),
            ..Self::default()
        }
    }
}

#[cfg(feature = "worker")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RackChainQuery {
    track_id: u32,
    chain: usize,
}

#[cfg(feature = "worker")]
impl RackChainQuery {
    pub(crate) fn list_midi(&self, project: &ProjectView) -> Result<Vec<Value>, &'static str> {
        let effects = project
            .rack_chains
            .get(&self.track_id)
            .ok_or("rack chains are unavailable for this track")?
            .midi
            .get(self.chain)
            .ok_or("unknown rack chain")?;
        Ok(effects.iter().enumerate().map(|(index, effect)| {
            json!({
                "index": index,
                "kind": effect.kind,
                "name": ndms_mcp::builtin_device_name(DeviceKind::Midi, effect.kind).unwrap_or_default(),
                "bypassed": effect.bypassed,
            })
        }).collect())
    }
}

impl Edit {
    pub(crate) fn stage_rack_chain(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(u32, RackEdit, Value)>, &'static str> {
        let track_id = match *self {
            Self::AddRackChain { track_id, .. }
            | Self::DuplicateRackChain { track_id, .. }
            | Self::RemoveRackChain { track_id, .. }
            | Self::SetChainInstrument { track_id, .. }
            | Self::AddRackChainMidiFx { track_id, .. }
            | Self::MoveRackChainMidiFx { track_id, .. }
            | Self::SetRackChainMidiFxBypass { track_id, .. }
            | Self::RemoveRackChainMidiFx { track_id, .. } => track_id,
            _ => return Ok(None),
        };
        let kind = *project
            .racks
            .get(&track_id)
            .ok_or("expected a built-in track rack")?;
        let RackChains {
            midi: chains,
            macros,
            ..
        } = project
            .rack_chains
            .get_mut(&track_id)
            .ok_or("rack chains are unavailable for this track")?;
        let validate_instrument = |instrument_kind| {
            if (kind == RackKind::Instrument && instrument_kind == 4)
                || (!matches!(instrument_kind, 3 | 4 | 19 | 20)
                    && u32::try_from(instrument_kind)
                        .is_ok_and(DeviceKind::supports_builtin_instrument))
            {
                Ok(())
            } else {
                Err("instrument kind is not available in this rack")
            }
        };
        let check_capacity = |count| {
            (count < MAX_CHAINS)
                .then_some(())
                .ok_or("rack chain capacity reached")
        };
        let (edit, reply) = match *self {
            Self::AddRackChain {
                instrument_kind, ..
            } => {
                validate_instrument(instrument_kind)?;
                check_capacity(chains.len())?;
                let index = chains.len();
                chains.push(Vec::new());
                (
                    RackEdit::AddChain {
                        instrument_kind: Some(instrument_kind),
                    },
                    json!(index),
                )
            }
            Self::DuplicateRackChain { chain, .. } => {
                check_capacity(chains.len())?;
                let source = chains.get(chain).ok_or("unknown rack chain")?;
                let index = chain + 1;
                if kind == RackKind::Instrument
                    && ((index >= MAX_MIDI_CHAINS && !source.is_empty())
                        || (index < MAX_MIDI_CHAINS
                            && chains
                                .get(MAX_MIDI_CHAINS - 1)
                                .is_some_and(|effects| !effects.is_empty())))
                {
                    return Err("unsupported MIDI effect placement in rack chain");
                }
                chains.insert(index, source.clone());
                (RackEdit::DuplicateChain { chain, index }, json!(index))
            }
            Self::RemoveRackChain { chain, .. } => {
                chains.get(chain).ok_or("unknown rack chain")?;
                chains.remove(chain);
                (RackEdit::RemoveChain { chain }, json!(true))
            }
            Self::SetChainInstrument {
                chain,
                instrument_kind,
                ..
            } => {
                chains.get(chain).ok_or("unknown rack chain")?;
                validate_instrument(instrument_kind)?;
                (
                    RackEdit::SetChainInstrument {
                        chain,
                        instrument_kind,
                    },
                    json!(true),
                )
            }
            Self::AddRackChainMidiFx {
                chain,
                kind: builtin_kind,
                ..
            } => {
                let effects = chain_midi_effects(kind, chains, chain)?;
                if effects.len() >= MAX_MIDI_EFFECTS {
                    return Err("rack chain MIDI effect capacity reached");
                }
                if builtin_kind == 6 || !DeviceKind::Midi.supports_builtin_effect(builtin_kind) {
                    return Err("unsupported built-in chain MIDI effect");
                }
                let index = effects.len();
                effects.push(ChainMidiEffect {
                    kind: builtin_kind,
                    bypassed: false,
                    map_kind: Some(builtin_kind),
                });
                (
                    RackEdit::AddChild {
                        chain,
                        kind: DeviceKind::Midi,
                        builtin_kind,
                    },
                    json!(index),
                )
            }
            Self::MoveRackChainMidiFx {
                chain, from, to, ..
            } => {
                let effects = chain_midi_effects(kind, chains, chain)?;
                effects.get(from).ok_or("unknown rack chain MIDI effect")?;
                effects
                    .get(to)
                    .ok_or("unknown rack chain MIDI effect destination")?;
                let effect = effects.remove(from);
                effects.insert(to, effect);
                (
                    RackEdit::MoveChild {
                        chain,
                        kind: DeviceKind::Midi,
                        slot: from,
                        index: to,
                    },
                    json!(true),
                )
            }
            Self::SetRackChainMidiFxBypass {
                chain,
                index,
                bypassed,
                ..
            } => {
                let effects = chain_midi_effects(kind, chains, chain)?;
                effects
                    .get_mut(index)
                    .ok_or("unknown rack chain MIDI effect")?
                    .bypassed = bypassed;
                (
                    RackEdit::SetChildBypass {
                        chain,
                        kind: DeviceKind::Midi,
                        slot: index,
                        bypassed,
                    },
                    Value::Null,
                )
            }
            Self::RemoveRackChainMidiFx { chain, index, .. } => {
                let effects = chain_midi_effects(kind, chains, chain)?;
                effects.get(index).ok_or("unknown rack chain MIDI effect")?;
                effects.remove(index);
                (
                    RackEdit::RemoveChild {
                        chain,
                        kind: DeviceKind::Midi,
                        slot: index,
                    },
                    json!(true),
                )
            }
            _ => unreachable!(),
        };
        project.automation.after_rack_edit(track_id, &edit);
        if let std::collections::btree_map::Entry::Occupied(entry) =
            project.instrument_restorations.entry(track_id)
        {
            let mut restoration = Some(entry.remove_entry().1);
            crate::rack_grouping::observe_rack_edit(&mut restoration, &edit);
            if let Some(restoration) = restoration {
                project
                    .instrument_restorations
                    .insert(track_id, restoration);
            }
        }
        crate::rack_reads::stage(
            project.rack_layouts.get_mut(&track_id),
            DeviceKind::Instrument,
            &edit,
        );
        if let Some(macros) = macros {
            macros.stage_chain(&edit, chains)?;
        }
        Ok(Some((track_id, edit, reply)))
    }
}

fn chain_midi_effects(
    kind: RackKind,
    chains: &mut [Vec<ChainMidiEffect>],
    chain: usize,
) -> Result<&mut Vec<ChainMidiEffect>, &'static str> {
    if kind != RackKind::Instrument || chain >= MAX_MIDI_CHAINS {
        return Err("unsupported MIDI effect placement in rack chain");
    }
    chains.get_mut(chain).ok_or("unknown rack chain")
}

pub(super) fn curve_name(curve: i32) -> &'static str {
    match curve {
        1 => "exp",
        2 => "log",
        3 => "s",
        _ => "lin",
    }
}

pub(super) fn mapping_curve(curve: &str) -> Option<RackMappingCurve> {
    Some(match curve.trim().to_ascii_lowercase().as_str() {
        "lin" => RackMappingCurve::Linear,
        "exp" => RackMappingCurve::Exponential,
        "log" => RackMappingCurve::Logarithmic,
        "s" => RackMappingCurve::Smooth,
        _ => return None,
    })
}
