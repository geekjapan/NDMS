// SPDX-License-Identifier: AGPL-3.0-only
// RackGrainSample addresses follow Nota PresetModel.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{BTreeMap, BTreeSet};

use ndms_project::PreparedAudio;
use ndms_racks::{RackKind, RackState, grouping::DRUM_BASE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{SessionError, prepared_sample, preset::GrainSource};

const INVALID: SessionError = SessionError::InvalidEdit("invalid rack Grain sample binding");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RackGrainSample {
    pub device_index: i32,
    pub chain: usize,
    pub sample: usize,
    pub root_note: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<GrainSource>,
}

impl RackGrainSample {
    /// The address is a Grain chain of this rack.
    pub(super) fn fits(&self, rack: &RackState) -> bool {
        self.validate(rack, &mut BTreeSet::new()).is_ok()
    }

    fn validate(
        &self,
        rack: &RackState,
        seen: &mut BTreeSet<(i32, usize)>,
    ) -> Result<(), SessionError> {
        let target = match self.device_index {
            -1 if matches!(rack.kind, RackKind::Instrument | RackKind::Drum) => rack,
            device if device <= DRUM_BASE && rack.kind == RackKind::Instrument => rack
                .chains
                .get((DRUM_BASE - device) as usize)
                .filter(|slot| slot.instrument.kind == 4 && slot.instrument.plugin_id.is_empty())
                .and_then(|slot| slot.instrument.payload.rack())
                .filter(|rack| rack.kind == RackKind::Drum)
                .ok_or(INVALID)?,
            _ => return Err(INVALID),
        };
        if self.root_note > 127
            || !seen.insert((self.device_index, self.chain))
            || !target.chains.get(self.chain).is_some_and(|slot| {
                slot.instrument.kind == 10 && slot.instrument.plugin_id.is_empty()
            })
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

pub(super) fn capture(
    rack: &RackState,
    rows: &Value,
    mut embed: impl FnMut(&str) -> Result<usize, SessionError>,
) -> Result<Vec<RackGrainSample>, SessionError> {
    if rows.is_null() {
        return Ok(Vec::new());
    }
    let mut seen = BTreeSet::new();
    let mut slots = BTreeMap::new();
    let mut result = Vec::new();
    for row in rows.as_array().ok_or(INVALID)? {
        let reference = row["sample"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(INVALID)?;
        let mut binding = RackGrainSample {
            device_index: i32::try_from(row["deviceIndex"].as_i64().ok_or(INVALID)?)
                .map_err(|_| INVALID)?,
            chain: usize::try_from(row["chain"].as_u64().ok_or(INVALID)?).map_err(|_| INVALID)?,
            root_note: match row.get("rootNote") {
                None => 60,
                Some(note) => u8::try_from(note.as_u64().ok_or(INVALID)?).map_err(|_| INVALID)?,
            },
            sample: 0,
            source: GrainSource::from_sampler(row),
        };
        binding.validate(rack, &mut seen)?;
        binding.sample = if let Some(&slot) = slots.get(reference) {
            slot
        } else {
            let slot = embed(reference)?;
            slots.insert(reference, slot);
            slot
        };
        result.push(binding);
    }
    Ok(result)
}

pub(super) fn index<'a>(
    rack: &RackState,
    bindings: &'a [RackGrainSample],
    used: &mut [bool],
) -> Result<BTreeMap<usize, Vec<&'a RackGrainSample>>, SessionError> {
    let mut seen = BTreeSet::new();
    let mut by_sample = BTreeMap::<_, Vec<_>>::new();
    let first = used.iter().take_while(|flag| **flag).count();
    if used[first..].iter().any(|flag| *flag) {
        return Err(INVALID);
    }
    for binding in bindings {
        binding.validate(rack, &mut seen)?;
        if binding.sample < first {
            return Err(INVALID);
        }
        *used.get_mut(binding.sample).ok_or(INVALID)? = true;
        by_sample.entry(binding.sample).or_default().push(binding);
    }
    Ok(by_sample)
}

fn verified_source(
    bindings: &[&RackGrainSample],
    asset: &PreparedAudio,
) -> Result<Option<GrainSource>, SessionError> {
    let mut sources = bindings.iter().filter_map(|binding| binding.source);
    let Some(source) = sources.next() else {
        return Ok(None);
    };
    let actual = asset.info();
    let expected = source.local_pcm_info().ok_or(INVALID)?;
    if sources.any(|other| other != source)
        || actual.channels != expected.channels
        || actual.sample_rate != expected.sample_rate
        || actual.frames != expected.frames
    {
        return Err(INVALID);
    }
    // Math libraries can render different PCM for the same recipe. Keep the
    // embedded audio and claim a local factory match only for an exact copy.
    Ok((actual.digest == expected.digest).then_some(source))
}

pub(super) fn restore(
    rows: &mut Vec<Value>,
    bindings: &[&RackGrainSample],
    asset: &PreparedAudio,
) -> Result<(), SessionError> {
    let verified = verified_source(bindings, asset)?;
    for binding in bindings {
        let source = binding.source.and(verified);
        let mut row = prepared_sample::grain_sample(asset, binding.root_note, source)?;
        row["deviceIndex"] = json!(binding.device_index);
        row["chain"] = json!(binding.chain);
        rows.push(row);
    }
    Ok(())
}
