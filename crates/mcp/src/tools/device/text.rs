// SPDX-License-Identifier: AGPL-3.0-only
// Text read contract adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::io::Read;

use ndms_effects::{Effect, EffectObserver, builtin_is_supported};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::{Value, json};

use super::Resolved;

pub(super) fn parse(text: &Value) -> Result<Vec<i32>, String> {
    if text.is_null() {
        return Ok(Vec::new());
    }
    text.as_array()
        .ok_or("text: expected an array of integer ids")?
        .iter()
        .enumerate()
        .map(|(index, id)| {
            id.as_i64()
                .and_then(|id| i32::try_from(id).ok())
                .ok_or_else(|| format!("text[{index}]: expected a 32-bit integer id"))
        })
        .collect()
}

pub(super) fn read(
    view: &mut Value,
    device: &Resolved<'_>,
    document: &ProjectDocument,
    session: &ProjectSession,
    ids: &[i32],
    observed: Option<&(f64, EffectObserver)>,
) -> Option<Effect> {
    let rate = observed.map_or(48_000., |(rate, _)| *rate);
    let mut effect = authored_effect(device.node, document, rate);
    if let Some(effect) = &mut effect
        && let Some(scale) = followed_scale(device, session)
    {
        scale.copy_to(|index, value| effect.set_parameter(index as u32, value));
    }
    let text = |id| {
        effect
            .as_ref()
            .and_then(|effect| {
                effect.device_text_observed(id, observed.map(|(_, observer)| observer))
            })
            .unwrap_or_default()
    };
    view["summary"] = json!(text(0));
    view["reading"] = json!(text(1));
    if !ids.is_empty() {
        let mut texts = serde_json::Map::new();
        for id in ids {
            let key = id.to_string();
            texts.entry(key).or_insert_with(|| match *id {
                0 => view["summary"].clone(),
                1 => view["reading"].clone(),
                id => json!(text(id)),
            });
        }
        view["texts"] = Value::Object(texts);
    }
    effect
}

/// The scale an Auto Shift with Follow Scale on plays in place of its own.
pub(super) fn followed_scale(
    device: &Resolved<'_>,
    session: &ProjectSession,
) -> Option<ndms_effects::AutoShiftScale> {
    let follows = device.kind == 10
        && device.node["params"][9]
            .as_f64()
            .is_some_and(|value| value as f32 >= 0.5);
    follows.then(|| session.auto_shift_scale_source(device.id)?.scale)?
}

pub(super) fn authored_effect(
    node: &Value,
    document: &ProjectDocument,
    rate: f64,
) -> Option<Effect> {
    let kind = u32::try_from(node["builtinKind"].as_u64()?).ok()?;
    let limit = if kind == 15 {
        ndms_project::MAX_STRATA_STATE_BYTES
    } else {
        ndms_project::MAX_STATE_BYTES
    } as u64;
    if !builtin_is_supported(kind) {
        return None;
    }
    let state = if node["state"].is_null() {
        None
    } else {
        let reference = node["state"].as_str()?;
        if !reference.replace('\\', "/").starts_with("plugin-states/") {
            return None;
        }
        let path = document.resolve_bundle_file(reference).ok()?;
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > limit {
            return None;
        }
        Some(bytes)
    };
    let mut node = node.clone();
    node["bypassed"] = Value::Bool(false);
    Effect::prepare_with_state(&node, state.as_deref(), rate, 128).ok()
}
