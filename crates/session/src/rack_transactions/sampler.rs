// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Chain Sampler state and root editing follow Nota at ea4778c2.

use ndms_instruments::{
    SamplerProgram, sampler_control_state, sampler_controls, sampler_editor_program,
    sampler_program_state, validate_sampler_geometry,
};
use ndms_racks::{EmbeddedSample, Payload, RackKind, RackState};

use crate::{RackEdit, SessionError, edit::Candidate, identity::DevicePosition};

pub(crate) fn install_pad_sampler(
    batch: &mut Candidate<'_>,
    position: DevicePosition,
    rack: &mut RackState,
    outer: Option<usize>,
    chain: usize,
) -> Result<(), SessionError> {
    let instrument = &rack.chains[chain].instrument;
    if instrument.kind == 1 && instrument.plugin_id.is_empty() {
        return Ok(());
    }
    let host = outer.map_or(-1, |index| ndms_racks::grouping::DRUM_BASE - index as i32);
    let edit = RackEdit::SetChainInstrument {
        chain,
        instrument_kind: 1,
    };
    super::chain::apply(
        rack,
        &mut batch.manifest,
        ndms_racks::links::LinkOwner::Track(position.track),
        host,
        &edit,
        &mut None,
    )?;
    // Parameter indices from the old instrument do not describe Sampler controls.
    rack.mappings
        .retain(|entry| entry.chain != chain as i32 || entry.device != -1);
    super::grain::remap(batch, position, host, &edit, None)
}

pub(super) fn apply(
    rack: &mut RackState,
    chain: usize,
    root: Option<u8>,
    program: Option<&SamplerProgram>,
    values: &[(usize, f32)],
) -> Result<bool, SessionError> {
    let chain = rack
        .chains
        .get_mut(chain)
        .filter(|chain| {
            matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
                && chain.instrument.kind == 1
                && chain.instrument.plugin_id.is_empty()
        })
        .ok_or(SessionError::InvalidEdit("chain needs a native Sampler"))?;
    let Payload::Bytes(state) = &mut chain.instrument.payload else {
        return Err(SessionError::InvalidEdit("invalid rack Sampler state"));
    };

    if root.is_some_and(|root| root > 127) {
        return Err(SessionError::InvalidEdit("invalid rack Sampler root note"));
    }
    let settings = chain
        .sampler
        .as_ref()
        .map_or(serde_json::Value::Null, EmbeddedSample::editor_settings);
    let mut updated = None;
    if let Some(program) = program
        && sampler_editor_program(&settings, Some(state))? != *program
    {
        updated = Some(sampler_program_state(&settings, Some(state), program)?);
    }
    if !values.is_empty() {
        let mut controls = sampler_controls(&settings, Some(state))?;
        let mut seen = vec![false; controls.len()];
        for &(index, value) in values {
            if !(0.0..=1.0).contains(&value)
                || seen
                    .get_mut(index)
                    .is_none_or(|seen| std::mem::replace(seen, true))
            {
                return Err(SessionError::InvalidEdit("invalid rack Sampler parameter"));
            }
            if controls[index] != value {
                let current = updated.as_deref().unwrap_or(state);
                updated = Some(sampler_control_state(&settings, current, index, value)?);
                controls[index] = value;
            }
        }
        if [4, 5, 8, 9, 7].into_iter().any(|index| seen[index]) {
            let frames = chain
                .sampler
                .as_ref()
                .map_or(0, |sample| sample.frames as usize);
            validate_sampler_geometry(Some(frames), [4, 5, 8, 9, 7].map(|index| controls[index]))?;
        }
    }
    let mut changed = false;
    if let Some(updated) = updated {
        changed = true;
        *state = updated;
    }
    if let Some(root) = root.map(i32::from)
        && root != chain.sampler.as_ref().map_or(60, |sample| sample.root)
    {
        chain
            .sampler
            .get_or_insert_with(|| EmbeddedSample {
                root: 60,
                loop_enabled: false,
                channels: 0,
                frames: 0,
                sample_rate: 44_100.0,
                samples: Vec::new(),
            })
            .root = root;
        changed = true;
    }
    Ok(changed)
}
