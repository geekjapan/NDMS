// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use ndms_project::RackGrainAddress;
use ndms_racks::{RackKind, RackState, grouping::DRUM_BASE};
use serde_json::{Value, json};

use crate::{
    DeviceKind, SessionError, device,
    edit::{Candidate, object},
    identity::DevicePosition,
    prepared_sample,
    preset::GrainInput,
};

pub(super) fn load(
    edit: &mut Candidate<'_>,
    position: DevicePosition,
    rack: &RackState,
    outer: Option<usize>,
    chain: usize,
    input: GrainInput<'_>,
) -> Result<(), SessionError> {
    let node = device::get(edit, position);
    if position.kind != DeviceKind::Instrument
        || !matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
        || !(node["pluginId"].is_null() || node["pluginId"] == "")
        || !rack
            .chains
            .get(chain)
            .is_some_and(|slot| slot.instrument.kind == 10 && slot.instrument.plugin_id.is_empty())
    {
        return Err(SessionError::InvalidEdit(
            "chain needs a native Grain instrument",
        ));
    }
    let address = RackGrainAddress {
        track: position.track,
        drum: outer,
        chain,
    };
    if edit.document.rack_grain_source(address).is_some() {
        return Err(SessionError::InvalidEdit(
            "rack Grain sample is controlled by the host",
        ));
    }
    let host = outer.map_or(-1, |index| DRUM_BASE - index as i32);
    let (asset, root, source) = input.prepare()?;
    let sample = prepared_sample::grain_sample(&asset, root, source)?;
    let table = &mut device::get_mut(edit, position)?["rackGrainSamples"];
    if table.is_null() {
        *table = json!([]);
    }
    let rows = table
        .as_array_mut()
        .ok_or(SessionError::MalformedField("rackGrainSamples"))?;
    let mut matches = rows
        .iter_mut()
        .filter(|row| row["deviceIndex"] == host && row["chain"] == chain);
    let previous = if let Some(row) = matches.next() {
        if matches.next().is_some() {
            return Err(SessionError::InvalidEdit("duplicate Grain source"));
        }
        let previous = row["sample"].as_str().map(str::to_owned);
        let row = object(row, "rackGrainSamples")?;
        row.remove("ndmsGrainSource");
        row.extend(sample.as_object().unwrap().clone());
        previous
    } else {
        let mut row = sample;
        row["deviceIndex"] = json!(host);
        row["chain"] = json!(chain);
        rows.push(row);
        None
    };
    edit.sample_prune_candidates.extend(previous);
    edit.sample_prune_candidates
        .insert(asset.path().to_string_lossy().into_owned());
    edit.document = Cow::Owned(edit.document.with_prepared_audio_asset(asset.clone())?);
    edit.prepared_samples.push(asset);
    Ok(())
}

fn chain_at(row: &Value, host: i32) -> Option<usize> {
    let device = i32::try_from(row["deviceIndex"].as_i64()?).ok()?;
    if device == host {
        usize::try_from(row["chain"].as_u64()?).ok()
    } else if host == -1 && device <= DRUM_BASE {
        Some((DRUM_BASE - device) as usize)
    } else {
        None
    }
}

fn set_chain(row: &mut Value, host: i32, chain: usize) {
    if row["deviceIndex"] == host {
        row["chain"] = json!(chain);
    } else {
        row["deviceIndex"] = json!(DRUM_BASE - chain as i32);
    }
}

pub(super) fn remap(
    edit: &mut Candidate<'_>,
    position: DevicePosition,
    host: i32,
    operation: &super::RackEdit,
    remap: Option<&[Option<usize>]>,
) -> Result<(), SessionError> {
    use super::RackEdit;
    if position.kind != DeviceKind::Instrument
        || (remap.is_none() && !matches!(operation, RackEdit::SetChainInstrument { .. }))
        || device::get(edit, position)["rackGrainSamples"].is_null()
    {
        return Ok(());
    }
    let node = object(device::get_mut(edit, position)?, "instrument")?;
    let rows = node
        .get_mut("rackGrainSamples")
        .and_then(Value::as_array_mut)
        .ok_or(SessionError::MalformedField("rackGrainSamples"))?;
    let mut copies = Vec::new();
    let mut removed = Vec::new();
    rows.retain_mut(|row| {
        let Some(old) = chain_at(row, host) else {
            return true;
        };
        if let RackEdit::DuplicateChain { chain, index } = *operation
            && old == chain
        {
            let mut copied = row.clone();
            set_chain(&mut copied, host, index);
            copies.push(copied);
        }
        let next = match *operation {
            RackEdit::SetChainInstrument { chain, .. } if chain == old => None,
            _ => remap
                .and_then(|map| map.get(old).copied())
                .unwrap_or(Some(old)),
        };
        if let Some(next) = next {
            if next != old {
                set_chain(row, host, next);
            }
            true
        } else {
            removed.extend(row["sample"].as_str().map(str::to_owned));
            false
        }
    });
    rows.extend(copies);
    if rows.is_empty() {
        node.remove("rackGrainSamples");
    }
    edit.sample_prune_candidates.extend(removed);
    Ok(())
}
