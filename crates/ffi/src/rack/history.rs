// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use super::{
    Address, LinkOwner, ROOT, RackState, RoutingIdentities, decode_rack, instrument_param_value,
    rack_candidate, set_instrument_param,
};
use crate::NotaResult;
use ndms_project::ProjectDocument;

pub(crate) struct Version<'a> {
    pub document: &'a ProjectDocument,
    pub routing: &'a RoutingIdentities,
    pub index: usize,
}

#[derive(Clone, Copy)]
struct MappedParameter {
    drive: f32,
    value: f32,
}

fn mapped_instrument_params(
    rack: &RackState,
    routing: &RoutingIdentities,
    track: i32,
    host: i32,
    params: &mut HashMap<(u64, i32), MappedParameter>,
) {
    for mapping in &rack.mappings {
        if mapping.device != -1 {
            continue;
        }
        let Some((id, drive, value)) = (|| {
            let chain = rack.chains.get(usize::try_from(mapping.chain).ok()?)?;
            let id = routing.query(track, host, mapping.chain, 0, -1)?;
            let drive = mapping.value(*rack.macro_values.get(mapping.macro_index as usize)?);
            let value = instrument_param_value(&chain.instrument, mapping.parameter)?;
            Some((id, drive, value))
        })() else {
            continue;
        };
        params.insert((id, mapping.parameter), MappedParameter { drive, value });
    }
    if host == ROOT {
        for (chain, row) in rack.chains.iter().enumerate() {
            if let Some(inner) = row.instrument.payload.rack() {
                mapped_instrument_params(
                    inner,
                    routing,
                    track,
                    super::NESTED_BASE - chain as i32,
                    params,
                );
            }
        }
    }
}

fn restore_live_params(
    rack: &mut RackState,
    routing: &RoutingIdentities,
    track: i32,
    host: i32,
    checkpoint: &HashMap<(u64, i32), MappedParameter>,
    live: &HashMap<(u64, i32), MappedParameter>,
) -> Result<(), NotaResult> {
    for mapping in &rack.mappings {
        if mapping.device != -1 {
            continue;
        }
        let Some(id) = routing.query(track, host, mapping.chain, 0, -1) else {
            continue;
        };
        let key = (id, mapping.parameter);
        let (Some(checkpoint), Some(live)) = (checkpoint.get(&key), live.get(&key)) else {
            continue;
        };
        let Some(macro_value) = rack.macro_values.get(mapping.macro_index as usize) else {
            continue;
        };
        let drive = mapping.value(*macro_value);
        if drive != live.drive || drive != checkpoint.drive || live.value == checkpoint.value {
            continue;
        }
        let Some(chain) = rack.chains.get_mut(mapping.chain as usize) else {
            continue;
        };
        let instrument = &mut chain.instrument;
        // An authored edit to this value belongs to history. A subsequent in-place
        // tweak survives if the checkpoint kept both the value and its macro drive.
        if instrument_param_value(instrument, mapping.parameter) == Some(checkpoint.value) {
            set_instrument_param(instrument, mapping.parameter, live.value)?;
        }
    }
    if host == ROOT {
        for (chain, row) in rack.chains.iter_mut().enumerate() {
            if let ndms_racks::Payload::Rack(inner) = &mut row.instrument.payload {
                restore_live_params(
                    inner,
                    routing,
                    track,
                    super::NESTED_BASE - chain as i32,
                    checkpoint,
                    live,
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn restore(
    restored: Version<'_>,
    checkpoint: Version<'_>,
    live: Version<'_>,
    track: i32,
) -> Result<Option<ProjectDocument>, NotaResult> {
    let row = &restored.document.manifest()["tracks"][restored.index]["instrument"];
    let live_row = &live.document.manifest()["tracks"][live.index]["instrument"];
    if !matches!(row["kind"].as_i64(), Some(3 | 4))
        || row["kind"] != live_row["kind"]
        || row["state"] == live_row["state"]
    {
        return Ok(None);
    }
    let mut scope = HashMap::new();
    if let Ok(rack) = decode_rack(
        checkpoint.document,
        LinkOwner::Track(checkpoint.index),
        Address::Instrument,
    ) {
        mapped_instrument_params(&rack, checkpoint.routing, track, ROOT, &mut scope);
    }
    if scope.is_empty() {
        return Ok(None);
    }
    let mut values = HashMap::new();
    let rack = decode_rack(
        live.document,
        LinkOwner::Track(live.index),
        Address::Instrument,
    )?;
    mapped_instrument_params(&rack, live.routing, track, ROOT, &mut values);
    if scope.iter().all(|(key, before)| {
        values
            .get(key)
            .is_none_or(|now| before.drive != now.drive || before.value == now.value)
    }) {
        return Ok(None);
    }
    rack_candidate(
        restored.document,
        LinkOwner::Track(restored.index),
        Address::Instrument,
        |rack, _, _| restore_live_params(rack, restored.routing, track, ROOT, &scope, &values),
    )
    .map(|(document, ())| Some(document))
}

#[cfg(test)]
mod tests;
