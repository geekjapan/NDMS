// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::c_char;

use crate::plugin_host::device;
use crate::plugin_host::rack_instrument::{self, RackInstrumentSelection};

use super::*;

const DIGEST: &str = "ndmsPluginDigest";

pub(super) fn id(row: &Value) -> Option<PluginId> {
    if row["builtinKind"].as_i64() != Some(-1) {
        return None;
    }
    let id: PluginId = row["pluginId"].as_str()?.parse().ok()?;
    id.binary_format()?;
    Some(id)
}

pub(super) fn requires_attachment(row: &Value) -> bool {
    id(row).is_some() && row[DIGEST].is_array()
}

pub(super) fn matches(row: &Value, approval: &Approved) -> bool {
    id(row) == Some(approval.id) && row[DIGEST] == json!(approval.binary.digest())
}

fn approval(engine: &Engine) -> Result<Arc<Approved>, NotaResult> {
    if engine.runtime.running()
        || engine
            .hosted
            .rack_plugin_full(&engine.routing_identities, &engine.ordered_track_ids())
    {
        return Err(NotaResult::InvalidArg);
    }
    engine
        .hosted
        .track_effect
        .approved
        .clone()
        .ok_or(NotaResult::InvalidArg)
}

pub(in crate::plugin_host) fn insert(
    engine: &mut Engine,
    track: i32,
    entry: &crate::plugin_host::catalog::Entry,
) -> Option<i32> {
    let approval = approval(engine).ok()?;
    if entry.instrument || entry.identifier.parse().ok() != Some(approval.id) {
        return None;
    }
    approval.worker.verified_path().ok()?;
    approval.binary.validate_for_launch().ok()?;
    let effect = json!({
        "builtinKind": -1,
        "pluginId": approval.id,
        (DIGEST): approval.binary.digest(),
    });
    let index = device::append_effect(engine, track, effect).ok()?;
    let id = device_id(engine, track, index)?;
    let rate = engine.sample_rate();
    let _ = engine
        .hosted
        .enqueue(id, Source::Binary(approval), entry.name.clone(), rate, None);
    Some(index)
}

/// # Safety
/// The paths and ID are NUL-terminated UTF-8. The output points to a writable receipt.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_stage_track_effect(
    engine: *mut NotaEngine,
    worker: *const c_char,
    artifact: *const c_char,
    id: *const c_char,
    output: *mut RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        unsafe {
            rack_instrument::stage(
                &mut engine.hosted.track_effect,
                worker,
                artifact,
                id,
                output,
                true,
            )
        }
    })
}

/// # Safety
/// The ID is NUL-terminated UTF-8. The receipt points to a readable selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_approve_track_effect(
    engine: *mut NotaEngine,
    id: *const c_char,
    receipt: *const RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running()
            || engine
                .hosted
                .nodes
                .values()
                .any(|instance| matches!(instance.source, Source::Binary(_)))
        {
            return Err(NotaResult::InvalidArg);
        }
        let rate = engine.sample_rate();
        let approved = unsafe {
            rack_instrument::approve(&mut engine.hosted.track_effect, id, receipt, rate, true)
        }?;
        engine.hosted.track_effect.approved = Some(approved);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_attach_track_effect(
    engine: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    change(engine, |engine| {
        let approval = approval(engine)?;
        let id = device_id(engine, track, index).ok_or(NotaResult::InvalidArg)?;
        let row = device_row(engine, track, index).ok_or(NotaResult::InvalidArg)?;
        if !matches(row, &approval)
            || crate::plugin_host::autoload_blocked(&approval.id.to_string())
        {
            return Err(NotaResult::InvalidArg);
        }
        approval
            .binary
            .validate_for_launch()
            .map_err(|_| NotaResult::InvalidArg)?;
        let state = saved_effect_state(engine, track, index, approval.id)?;
        let name = approval.id.to_string();
        let rate = engine.sample_rate();
        engine
            .hosted
            .enqueue(id, Source::Binary(approval), name, rate, state)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_revoke_track_effect(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        if engine
            .hosted
            .nodes
            .values()
            .any(|instance| matches!(instance.source, Source::Binary(_)))
        {
            engine.stop_hosted_output();
            let tracks = engine.ordered_track_ids();
            let editors = keys(engine.document(), &engine.routing_identities, &tracks)
                .filter_map(|(id, node, index)| {
                    let instance = engine.hosted.nodes.get(&id)?;
                    if !instance.editor_needs_save()
                        || !instance
                            .source
                            .matches(slot(engine.document().manifest(), node, index))
                    {
                        return None;
                    }
                    let track = match node {
                        NodeId::Track(index) => tracks[index],
                        NodeId::Master => MASTER_TRACK_ID,
                    };
                    Some((id, track, index as i32))
                })
                .collect::<Vec<_>>();
            for (id, track, index) in editors {
                close_editor(engine, id, track, index)?;
            }
        }
        engine.hosted.track_effect = Permission::default();
        let sleep = &mut engine.hosted.sleep;
        engine.hosted.nodes.retain(|id, instance| {
            if matches!(instance.source, Source::Binary(_)) {
                sleep.remove(id);
                false
            } else {
                true
            }
        });
        engine
            .runtime
            .sleep_inhibited
            .store(engine.hosted.sleep_inhibited(), Ordering::Relaxed);
        engine.hosted.invalidate();
        Ok(())
    })
}

#[cfg(test)]
mod history;
#[cfg(test)]
mod tests;
