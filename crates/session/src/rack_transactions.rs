// SPDX-License-Identifier: AGPL-3.0-only
// Rack editing and wire addresses follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod chain;
mod grain;
mod mapping;
pub(crate) mod midi_learn;
mod sampler;
pub(crate) use sampler::install_pad_sampler;

use std::sync::Arc;

use ndms_racks::{Child, Payload, RackKind, RackState, grouping::DRUM_BASE, links::LinkOwner};
use serde::{Deserialize, Serialize};

use crate::{
    DeviceId, DeviceKind, SessionError, TrackId, device, edit::Candidate, rack_edit,
    song_midi::RackScope,
};
pub use mapping::{RackMappingCurve, RackMappingTarget, RackMixParameter, rack_mapping_range};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RackEdit {
    SetMacro {
        index: usize,
        value: Option<f64>,
        name: Option<String>,
    },
    SetSidechain {
        chain: usize,
        slot: usize,
        source: Option<TrackId>,
        part: Option<u8>,
        tap_pre: Option<bool>,
    },
    SetSidechainGain {
        chain: usize,
        slot: usize,
        gain_db: f64,
    },
    SetRackGain {
        volume: f64,
    },
    SetRackMode {
        mode: u8,
    },
    SetDryWet {
        value: f64,
    },
    SetSelector {
        selector: f64,
    },
    SetMidiOutput {
        merge: Option<bool>,
        thru: Option<bool>,
    },
    SetRackPdc {
        enabled: bool,
    },
    SetSelectorFollow {
        follow: bool,
    },
    SetKitTiming {
        swing: Option<f64>,
        humanize: Option<f64>,
    },
    SetInstrumentBehavior {
        mono: Option<bool>,
        glide: Option<f64>,
    },
    SetChainMix {
        chain: usize,
        volume: Option<f64>,
        pan: Option<f64>,
        mute: Option<bool>,
        solo: Option<bool>,
        transpose: Option<i16>,
    },
    SetChainMidiMapping {
        chain: usize,
        solo: bool,
        mapping: Option<crate::LaunchMapping>,
    },
    SetChainName {
        chain: usize,
        name: String,
    },
    AddChain {
        instrument_kind: Option<i32>,
    },
    #[serde(skip)]
    AddHostedInstrumentChain {
        plugin_id: crate::PluginId,
    },
    RemoveChain {
        chain: usize,
    },
    SetChainInstrument {
        chain: usize,
        instrument_kind: i32,
    },
    SetChainTrigger {
        chain: usize,
        note: u8,
    },
    SetChainPad {
        chain: usize,
        choke: Option<u8>,
        tune: Option<i16>,
        decay: Option<f64>,
    },
    SetChainZone {
        chain: usize,
        key: [Option<u8>; 2],
        velocity: [Option<u8>; 2],
        select: [Option<u8>; 2],
    },
    AddChild {
        chain: usize,
        kind: DeviceKind,
        builtin_kind: i32,
    },
    #[serde(skip)]
    SetCustomSource {
        chain: usize,
        slot: usize,
        expected: Option<[u8; 32]>,
        source: String,
    },
    #[serde(skip)]
    SetCustomParameter {
        chain: usize,
        slot: usize,
        parameter: u8,
        normalized: f32,
    },
    #[serde(skip)]
    AddHostedEffect {
        chain: usize,
        plugin_id: crate::PluginId,
    },
    #[serde(skip)]
    ActivateHostedEffect {
        chain: usize,
        slot: usize,
        plugin_id: crate::PluginId,
    },
    #[serde(skip)]
    ActivateHostedChild {
        chain: usize,
        slot: Option<usize>,
        plugin_id: crate::PluginId,
    },
    #[serde(skip)]
    SetHostedEffectState {
        device: DeviceId,
        plugin_id: crate::PluginId,
        expected_state: Arc<[u8]>,
        bytes: Vec<u8>,
    },
    RemoveChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
    },
    SetChildBypass {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        bypassed: bool,
    },
    MoveChain {
        chain: usize,
        index: usize,
    },
    DuplicateChain {
        chain: usize,
        index: usize,
    },
    MoveChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    MoveChildToChain {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        destination: usize,
    },
    DuplicateChild {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
    },
    SetDeviceParameter {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        index: usize,
        value: f64,
    },
    SetDeviceParameters {
        chain: usize,
        kind: DeviceKind,
        slot: usize,
        values: Vec<(usize, f32)>,
    },
    #[serde(skip)]
    EditAuroraWavetable {
        chain: usize,
        osc: usize,
        edit: ndms_instruments::aurora_authoring::TableEdit,
    },
    #[serde(skip)]
    EditTwin {
        chain: usize,
        edit: crate::twin::TwinEdit,
    },
    #[serde(skip)]
    EditSampler {
        chain: usize,
        root: Option<u8>,
        program: Option<ndms_instruments::SamplerProgram>,
        values: Vec<(usize, f32)>,
    },
    #[serde(skip)]
    LoadSamplerPreset {
        chain: usize,
        preset: crate::preset::SamplerPreset,
    },
    #[serde(skip)]
    LoadTwinPatterns {
        chain: usize,
        patterns: ndms_instruments::twin_authoring::PresetPatterns,
    },
    #[serde(skip)]
    LoadGrainSource {
        chain: usize,
        source: crate::preset::GrainSource,
    },
    #[serde(skip)]
    LoadGrainSample {
        chain: usize,
        sample: crate::preset::GrainSample,
        source: Option<crate::preset::GrainSource>,
    },
    #[serde(skip)]
    LoadMosaicPreset {
        chain: usize,
        preset: crate::PreparedFactoryMosaicPreset,
    },
    /// Replace the instrument of a chain with the Drum Rack of a preset.
    #[serde(skip)]
    LoadDrumRackPreset {
        chain: usize,
        preset: Arc<crate::preset::RackPreset>,
    },
    /// Add a Custom audio effect with its script to the end of a chain.
    #[serde(skip)]
    AddCustomPreset {
        chain: usize,
        preset: Arc<crate::preset::CustomPreset>,
    },
    EditMosaic {
        chain: usize,
        edit: crate::MosaicEdit,
    },
    /// The pattern and the voices of a Rhythm in a chain, as its card in a track edits them.
    #[serde(skip)]
    EditRhythm {
        chain: usize,
        edit: crate::RhythmEdit,
    },
    SetMacroCurve {
        index: usize,
        curve: RackMappingCurve,
    },
    AddMapping {
        macro_index: usize,
        target: RackMappingTarget,
        min: f64,
        max: f64,
    },
    RemoveMapping {
        index: usize,
    },
    SetMapping {
        index: usize,
        min: Option<f64>,
        max: Option<f64>,
        curve: Option<RackMappingCurve>,
    },
}

pub(crate) fn nested_drum(
    root: &mut RackState,
    index: usize,
) -> Result<&mut RackState, SessionError> {
    let nested = (root.kind == RackKind::Instrument)
        .then(|| root.chains.get_mut(index))
        .flatten()
        .filter(|chain| chain.instrument.kind == 4)
        .map(|chain| &mut chain.instrument.payload);
    let Some(Payload::Rack(rack)) = nested else {
        return Err(SessionError::InvalidEdit("unknown nested drum rack"));
    };
    Ok(rack)
}

/// Finds one built-in effect of a rack, or of a Drum Rack inside it.
pub(crate) fn builtin_effect(
    root: &mut RackState,
    outer_chain: Option<usize>,
    chain: usize,
    slot: usize,
    kind: i32,
) -> Result<&mut Child, SessionError> {
    let rack = match outer_chain {
        Some(outer) => nested_drum(root, outer)?,
        None => root,
    };
    rack.chains
        .get_mut(chain)
        .and_then(|chain| chain.effects.get_mut(slot))
        .filter(|fx| fx.kind == kind && fx.plugin_id.is_empty() && fx.payload.bytes().is_some())
        .ok_or(SessionError::InvalidEdit(
            "target is not the expected built-in rack effect",
        ))
}

pub(crate) fn apply(
    batch: &mut Candidate<'_>,
    id: DeviceId,
    outer_chain: Option<usize>,
    edit: &RackEdit,
) -> Result<(), SessionError> {
    if let RackEdit::LoadDrumRackPreset { chain, .. } = *edit {
        // The old instrument leaves with its links, samples and approvals, even for the same kit.
        for instrument_kind in [-1, 4] {
            let edit = RackEdit::SetChainInstrument {
                chain,
                instrument_kind,
            };
            apply(batch, id, outer_chain, &edit)?;
        }
    }
    let position = device::Location::resolve(&batch.ids, id)?;
    let mut root = rack_edit::read_at(&batch.document, position.node(&batch.manifest), position)?;
    let devices = rack_edit::children::before(edit, &root);
    let (rack, host) = if let Some(index) = outer_chain {
        (nested_drum(&mut root, index)?, DRUM_BASE - index as i32)
    } else {
        (&mut root, rack_edit::host(position)?)
    };
    let owner = position.owner();
    if let RackEdit::SetChainMidiMapping {
        chain,
        solo,
        mapping,
    } = *edit
    {
        if outer_chain.is_some() || (mapping.is_some() && rack.chains.get(chain).is_none()) {
            return Err(SessionError::InvalidEdit("unknown rack MIDI Learn target"));
        }
        batch.sync_track_sidecars()?;
        return midi_learn::edit(
            batch.document.to_mut(),
            position.track()?.track,
            host,
            chain,
            solo,
            mapping,
        );
    }
    let mut chain_remap = None;
    let mut reset_slots = None;
    if let RackEdit::SetChildBypass {
        chain,
        slot,
        kind: DeviceKind::Audio,
        bypassed: false,
    } = *edit
        && let Some(child) = rack.chains.get(chain).and_then(|row| row.effects.get(slot))
        && child.kind == 28
    {
        crate::program_authoring::CustomControls::rack(&batch.document, &batch.manifest, child)?;
    }
    let changed = match edit {
        RackEdit::AddChild {
            chain,
            kind: DeviceKind::Audio,
            builtin_kind: 28,
        } if rack.kind != RackKind::Midi => {
            let effects = &mut chain::at_mut(rack, *chain)?.effects;
            if effects.len() >= 1024 {
                return Err(SessionError::InvalidEdit("rack child capacity reached"));
            }
            let mut child = ndms_racks::Child {
                kind: 28,
                ..Default::default()
            };
            crate::program_authoring::rack_source(
                batch,
                &mut child,
                "export default device({\n  params: { gain: percent(100) },\n  process(l, r) { return [l * gain, r * gain]; }\n});",
                None,
            )?;
            effects.push(child);
            true
        }
        RackEdit::SetCustomSource {
            chain,
            slot,
            expected,
            source,
        } => {
            let child = chain::at_mut(rack, *chain)?
                .effects
                .get_mut(*slot)
                .ok_or(SessionError::InvalidEdit("unknown rack effect"))?;
            crate::program_authoring::rack_source(batch, child, source, *expected)?
        }
        RackEdit::SetCustomParameter {
            chain,
            slot,
            parameter,
            normalized,
        } => {
            let child = chain::at_mut(rack, *chain)?
                .effects
                .get_mut(*slot)
                .ok_or(SessionError::InvalidEdit("unknown rack effect"))?;
            let controls = crate::program_authoring::CustomControls::rack(
                &batch.document,
                &batch.manifest,
                child,
            )?;
            let changed = controls.set_rack_value(child, *parameter, *normalized)?;
            if changed {
                ndms_racks::links::CvTarget::Child {
                    host,
                    chain: *chain,
                    slot: *slot as i32,
                }
                .set_base(
                    &mut batch.manifest,
                    owner,
                    usize::from(*parameter),
                    *normalized,
                );
            }
            changed
        }
        RackEdit::SetChainMidiMapping { .. } => unreachable!(),
        RackEdit::ActivateHostedEffect {
            chain,
            slot,
            plugin_id,
        } => {
            if outer_chain.is_some() || rack.kind != RackKind::Audio {
                return Err(SessionError::InvalidEdit(
                    "expected a direct audio effect rack",
                ));
            }
            rack_edit::hosted::activate(
                rack,
                crate::RackHostedAddress {
                    drum: None,
                    chain: *chain,
                    slot: Some(*slot),
                },
                *plugin_id,
            )?
        }
        RackEdit::ActivateHostedChild {
            chain,
            slot,
            plugin_id,
        } => rack_edit::hosted::activate(
            rack,
            crate::RackHostedAddress {
                drum: None,
                chain: *chain,
                slot: *slot,
            },
            *plugin_id,
        )?,
        RackEdit::SetHostedEffectState {
            device,
            plugin_id,
            expected_state,
            bytes,
        } => {
            // The activated child's identity already includes its full path from the root.
            if outer_chain.is_some() {
                return Err(SessionError::InvalidEdit("expected the root rack"));
            }
            rack_edit::hosted::set_state(
                batch,
                id,
                rack,
                *device,
                *plugin_id,
                expected_state,
                bytes,
            )?
        }
        RackEdit::SetMacro { index, value, name } => {
            let mut changed = set_macro(rack, *index, *value, name.as_deref())?;
            if value.is_some() {
                changed |= mapping::follow_custom(&batch.document, &batch.manifest, rack, *index)?;
            }
            if changed && value.is_some() {
                ndms_racks::links::CvTarget::rack_macro(host).set_base(
                    &mut batch.manifest,
                    owner,
                    *index,
                    rack.macro_values[*index],
                );
            }
            changed
        }
        RackEdit::SetSidechain {
            chain,
            slot,
            source,
            part,
            tap_pre,
        } => {
            let leaf = rack
                .chains
                .get(*chain)
                .and_then(|chain| chain.effects.get(*slot))
                .ok_or(SessionError::InvalidEdit("unknown rack sidechain effect"))?;
            let accepts = if leaf.plugin_id.is_empty() {
                // A key heard as MIDI follows the notes of a whole track (EngineRack.cpp:314).
                if part.is_some()
                    && DeviceKind::builtin_sidechain(leaf.kind)
                    && !DeviceKind::builtin_sidechain_part(leaf.kind, |index| {
                        leaf.params.get(index).copied()
                    })
                {
                    return Err(SessionError::InvalidEdit(
                        "MIDI sidechain keys require a whole track",
                    ));
                }
                DeviceKind::builtin_sidechain(leaf.kind)
            } else {
                use ndms_plugins::PluginId;
                leaf.is_hosted_effect()
                    && matches!(
                        leaf.plugin_id.parse(),
                        Ok(PluginId::Vst2(_) | PluginId::Vst3(_))
                    )
            };
            if !accepts {
                return Err(SessionError::InvalidEdit(
                    "rack child has no audio sidechain",
                ));
            }
            let source = source.map(|id| batch.track_index(id)).transpose()?;
            if source.map(LinkOwner::Track) == Some(owner) {
                return Err(SessionError::InvalidEdit(
                    "sidechain needs a different track",
                ));
            }
            if let Some(part) = part {
                if leaf.plugin_id.is_empty()
                    && !DeviceKind::builtin_sidechain_part(leaf.kind, |index| {
                        leaf.params.get(index).copied()
                    })
                {
                    return Err(SessionError::InvalidEdit(
                        "MIDI sidechain keys require a whole track",
                    ));
                }
                device::validate_sidechain_part(batch, source, *part)?;
            }
            let bus = device::bus_mut(&mut batch.manifest, owner);
            let rows = crate::edit::list(bus, "nestedSidechains")?;
            let mut existing = rows.iter_mut().filter(|row| {
                row["host"].as_i64().unwrap_or(0) == i64::from(host)
                    && row["chain"].as_u64().unwrap_or(0) == *chain as u64
                    && row["slot"].as_u64().unwrap_or(0) == *slot as u64
            });
            let row = existing.next();
            if existing.next().is_some() {
                return Err(SessionError::InvalidEdit(
                    "duplicate rack sidechain destination",
                ));
            }
            let next_source = source.map_or(-1, |index| index as i64);
            let next_part = part.map_or(-1, i64::from);
            match row {
                Some(row) => {
                    let row = crate::edit::object(row, "nested sidechain")?;
                    row.insert("source".into(), serde_json::json!(next_source));
                    row.insert("part".into(), serde_json::json!(next_part));
                    if let Some(pre) = tap_pre {
                        row.insert("tapPre".into(), serde_json::json!(pre));
                    }
                }
                None if source.is_some() => rows.push(serde_json::json!({
                    "host": host, "chain": chain, "slot": slot,
                    "source": next_source, "part": next_part,
                    "tapPre": tap_pre.unwrap_or_else(|| DeviceKind::builtin_sidechain_tap_pre(leaf.kind)),
                })),
                None => {}
            }
            device::validate_sidechain_capacity(batch, source)?;
            batch.validate_audio_routes = true;
            false
        }
        RackEdit::SetSidechainGain {
            chain,
            slot,
            gain_db,
        } => {
            if !gain_db.is_finite() {
                return Err(SessionError::InvalidEdit("sidechain gain must be finite"));
            }
            let bus = device::bus_mut(&mut batch.manifest, owner);
            let row = crate::edit::list(bus, "nestedSidechains")?
                .iter_mut()
                .find(|row| {
                    row["host"].as_i64().unwrap_or(0) == i64::from(host)
                        && row["chain"].as_u64().unwrap_or(0) == *chain as u64
                        && row["slot"].as_u64().unwrap_or(0) == *slot as u64
                })
                .ok_or(SessionError::InvalidEdit("rack sidechain has no source"))?;
            crate::edit::object(row, "nested sidechain")?.insert(
                "gainDb".into(),
                serde_json::json!(gain_db.clamp(-24.0, 24.0)),
            );
            false
        }
        RackEdit::SetRackGain { volume } => {
            require_audio_signal(rack)?;
            set(
                &mut rack.volume,
                bounded(*volume, 0.0, 4.0, "rack gain outside 0..4")?,
            )
        }
        RackEdit::SetRackMode { mode } => {
            if *mode > 2 || (rack.kind == RackKind::Midi && *mode == 1) {
                return Err(SessionError::InvalidEdit("unsupported rack mode"));
            }
            set(&mut rack.mode, i32::from(*mode))
        }
        RackEdit::SetDryWet { value } => {
            if rack.kind != RackKind::Audio && outer_chain.is_none() {
                return Err(SessionError::InvalidEdit(
                    "dry/wet requires an effect rack address",
                ));
            }
            set(&mut rack.dry_wet, unit(*value)?)
        }
        RackEdit::SetSelector { selector } => set(&mut rack.selector, unit(*selector)?),
        RackEdit::SetMidiOutput { merge, thru } => {
            if rack.kind != RackKind::Midi {
                return Err(SessionError::InvalidEdit(
                    "MIDI output requires a MIDI rack",
                ));
            }
            update(&mut rack.merge, *merge) | update(&mut rack.thru, *thru)
        }
        RackEdit::SetRackPdc { enabled } => {
            require_audio_signal(rack)?;
            set(&mut rack.pdc, *enabled)
        }
        RackEdit::SetSelectorFollow { follow } => {
            if rack.kind != RackKind::Audio {
                return Err(SessionError::InvalidEdit(
                    "selector follow requires an audio effect rack",
                ));
            }
            set(&mut rack.selector_follow, *follow)
        }
        RackEdit::SetKitTiming { swing, humanize } => {
            if rack.kind != RackKind::Drum {
                return Err(SessionError::InvalidEdit("kit timing requires a drum rack"));
            }
            update(&mut rack.swing, swing.map(unit).transpose()?)
                | update(&mut rack.humanize, humanize.map(unit).transpose()?)
        }
        RackEdit::SetInstrumentBehavior { mono, glide } => {
            if rack.kind != RackKind::Instrument {
                return Err(SessionError::InvalidEdit(
                    "mono and glide require an instrument rack",
                ));
            }
            update(&mut rack.mono, *mono) | update(&mut rack.glide, glide.map(unit).transpose()?)
        }
        RackEdit::SetChainMix { .. }
        | RackEdit::SetChainName { .. }
        | RackEdit::AddChain { .. }
        | RackEdit::AddHostedInstrumentChain { .. }
        | RackEdit::RemoveChain { .. }
        | RackEdit::SetChainInstrument { .. }
        | RackEdit::SetChainTrigger { .. }
        | RackEdit::SetChainPad { .. }
        | RackEdit::SetChainZone { .. }
        | RackEdit::AddChild { .. }
        | RackEdit::AddHostedEffect { .. }
        | RackEdit::RemoveChild { .. }
        | RackEdit::SetChildBypass { .. } => chain::apply(
            rack,
            &mut batch.manifest,
            owner,
            host,
            edit,
            &mut chain_remap,
        )?,
        RackEdit::MoveChain { .. }
        | RackEdit::DuplicateChain { .. }
        | RackEdit::MoveChild { .. }
        | RackEdit::MoveChildToChain { .. }
        | RackEdit::DuplicateChild { .. }
        | RackEdit::SetDeviceParameter { .. }
        | RackEdit::SetDeviceParameters { .. } => rack_edit::apply_operation(
            rack,
            &mut batch.manifest,
            owner,
            host,
            edit,
            &mut chain_remap,
        )?,
        RackEdit::EditAuroraWavetable { chain, osc, edit } => {
            use ndms_instruments::aurora_authoring::{KIND, edit_embedded_wavetable};

            let node = position.node(&batch.manifest);
            let child = rack
                .chains
                .get_mut(*chain)
                .map(|chain| &mut chain.instrument)
                .filter(|child| {
                    matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
                        && (node["pluginId"].is_null() || node["pluginId"] == "")
                        && child.kind == KIND
                        && child.plugin_id.is_empty()
                })
                .ok_or(SessionError::InvalidEdit(
                    "chain needs a native Aurora instrument",
                ))?;
            let original = child
                .payload
                .bytes()
                .ok_or(SessionError::InvalidEdit("invalid Aurora state"))?;
            let state = edit_embedded_wavetable(original, *osc, edit)?;
            if state != original {
                ndms_instruments::parameter_values(KIND, Some(&state))?;
                child.payload = Payload::Bytes(state);
                true
            } else {
                false
            }
        }
        RackEdit::EditTwin { chain, edit } => crate::twin::apply_rack(rack, *chain, edit)?,
        RackEdit::EditSampler {
            chain,
            root,
            program,
            values,
        } => {
            let node = position.node(&batch.manifest);
            if !node["pluginId"].is_null() && node["pluginId"] != "" {
                return Err(SessionError::InvalidEdit(
                    "expected a native instrument rack",
                ));
            }
            sampler::apply(rack, *chain, *root, program.as_ref(), values)?
        }
        RackEdit::LoadSamplerPreset { chain, preset } => {
            let position = position.track()?;
            if position.kind != DeviceKind::Instrument
                || !device::get(batch, position)["pluginId"].is_null()
            {
                return Err(SessionError::InvalidEdit(
                    "expected a native instrument rack",
                ));
            }
            sampler::load(rack, *chain, preset)?
        }
        RackEdit::LoadTwinPatterns { chain, patterns } => {
            crate::twin::load_rack_patterns(rack, *chain, patterns)?
        }
        RackEdit::LoadGrainSource { chain, source } => {
            let input = crate::preset::GrainInput::Factory(*source);
            return grain::load(batch, position.track()?, rack, outer_chain, *chain, input);
        }
        RackEdit::LoadGrainSample {
            chain,
            sample,
            source,
        } => {
            let input = crate::preset::GrainInput::Embedded(sample, *source);
            return grain::load(batch, position.track()?, rack, outer_chain, *chain, input);
        }
        RackEdit::LoadMosaicPreset { chain, preset } => {
            reset_slots = preset.install_in_rack(batch, position.track()?, rack, *chain)?;
            true
        }
        RackEdit::LoadDrumRackPreset { chain, preset } => {
            let position = position.track()?;
            crate::device::preset::fill_nested_drum(batch, position, rack, *chain, preset)?;
            true
        }
        RackEdit::AddCustomPreset { chain, preset } => {
            if rack.kind == RackKind::Midi {
                return Err(SessionError::InvalidEdit("expected an audio effect chain"));
            }
            let child = crate::device::preset::rack_child(batch, preset)?;
            let index = chain::at_mut(rack, *chain)?.effects.len();
            rack.insert_child(*chain, false, index, child)?;
            true
        }
        RackEdit::EditMosaic { chain, edit } => {
            let node = position.node(&batch.manifest);
            if !node["pluginId"].is_null() && node["pluginId"] != "" {
                return Err(SessionError::InvalidEdit(
                    "expected a native instrument rack",
                ));
            }
            if matches!(edit, crate::MosaicEdit::ResetCard) {
                reset_slots = Some(crate::mosaic_authoring::rack_reset_slots(rack, *chain)?);
            }
            crate::mosaic_authoring::apply_rack(rack, *chain, edit)?
        }
        RackEdit::EditRhythm { chain, edit } => {
            let node = position.node(&batch.manifest);
            if !node["pluginId"].is_null() && node["pluginId"] != "" {
                return Err(SessionError::InvalidEdit(
                    "expected a native instrument rack",
                ));
            }
            let changed = device::rhythm::apply_rack(rack, *chain, edit)?;
            for &(index, value) in changed.iter().flatten() {
                ndms_racks::links::CvTarget::Child {
                    host,
                    chain: *chain,
                    slot: -1,
                }
                .set_base(&mut batch.manifest, owner, index, value);
            }
            changed.is_some()
        }
        RackEdit::SetMacroCurve { .. }
        | RackEdit::AddMapping { .. }
        | RackEdit::RemoveMapping { .. }
        | RackEdit::SetMapping { .. } => {
            let (document, manifest) = (&batch.document, &batch.manifest);
            let slots = |child: &_| crate::custom_rack_slots(document, manifest, child);
            let (changed, moved) = mapping::apply(rack, edit, slots)?;
            if let Some(index) = moved {
                mapping::follow_custom(document, manifest, rack, index)?;
            }
            changed
        }
    };
    if let device::Location::Track(pos) = position {
        grain::remap(batch, pos, host, edit, chain_remap.as_deref())?;
    }
    if changed {
        if let device::Location::Track(position) = position {
            let scope = RackScope {
                track: position.track,
                host: rack_edit::host(position)?,
                outer: outer_chain,
            };
            midi_learn::follow(batch, &scope, rack, edit, chain_remap.as_deref())?;
        }
        if let Some(slots) = reset_slots {
            crate::mosaic_authoring::prune_reset_slots(batch, position.track()?, &mut root, slots)?;
            batch.state_prune_candidates.extend(
                position.node(&batch.manifest)["state"]
                    .as_str()
                    .map(str::to_owned),
            );
        }
        if outer_chain.is_none()
            && let device::Location::Track(position) = position
            && chain_remap.is_some()
            && position.kind == DeviceKind::Instrument
        {
            // A reorder can leave the serialized state unchanged for identical chains.
            batch.ids.0[position.track].instrument_part_layout = crate::identity::next_id();
        }
        rack_edit::stage_with_hosted(batch, position, id, &root, Some((outer_chain, edit)))?;
        if let Some(devices) = devices {
            let after = rack_edit::children::Shape::of(&root);
            rack_edit::children::follow(batch, id, &devices, outer_chain, edit, &after);
        }
    }
    Ok(())
}

fn set_macro(
    rack: &mut RackState,
    index: usize,
    value: Option<f64>,
    name: Option<&str>,
) -> Result<bool, SessionError> {
    if index >= rack.macro_values.len() {
        return Err(SessionError::InvalidEdit("rack macro index outside 0..8"));
    }
    let value = value.map(unit).transpose()?;
    let mut changed = false;
    if let Some(name) = name {
        validate_name(name)?;
        changed = set(&mut rack.macro_names[index], name.to_owned());
    }
    if let Some(value) = value {
        changed |= rack.apply_macro_with_changes(index, value)?;
    }
    Ok(changed)
}

fn set<T: PartialEq>(field: &mut T, value: T) -> bool {
    if *field == value {
        return false;
    }
    *field = value;
    true
}

fn update<T: PartialEq>(field: &mut T, value: Option<T>) -> bool {
    value.is_some_and(|value| set(field, value))
}

fn unit(value: f64) -> Result<f32, SessionError> {
    bounded(value, 0.0, 1.0, "rack control outside 0..1")
}

fn bounded(
    value: f64,
    minimum: f64,
    maximum: f64,
    reason: &'static str,
) -> Result<f32, SessionError> {
    crate::edit::validate_number(value, minimum, maximum, reason)?;
    Ok(value as f32)
}

fn validate_name(name: &str) -> Result<(), SessionError> {
    if name.len() > 64 * 1024 || name.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "rack name is too large or contains NUL",
        ));
    }
    Ok(())
}

fn require_audio_signal(rack: &RackState) -> Result<(), SessionError> {
    if rack.kind == RackKind::Midi {
        return Err(SessionError::InvalidEdit(
            "rack control requires audio output",
        ));
    }
    Ok(())
}
