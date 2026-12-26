// SPDX-License-Identifier: AGPL-3.0-only
// Text read contract adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::io::Read;

use ndms_effects::{Effect, builtin_is_supported};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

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

pub(super) fn read(view: &mut Value, node: &Value, document: &ProjectDocument, ids: &[i32]) {
    let effect = authored_effect(node, document);
    let text = |id| {
        effect
            .as_ref()
            .and_then(|effect| effect.device_text(id))
            .unwrap_or_default()
    };
    view["summary"] = json!(text(0));
    view["reading"] = json!(text(1));
    if !ids.is_empty() {
        let mut texts = serde_json::Map::new();
        for id in ids {
            let key = id.to_string();
            texts.entry(key).or_insert_with(|| json!(text(*id)));
        }
        view["texts"] = Value::Object(texts);
    }
}

fn authored_effect(node: &Value, document: &ProjectDocument) -> Option<Effect> {
    const MAX_STATE_BYTES: u64 = 128 * 1024 * 1024;
    let kind = u32::try_from(node["builtinKind"].as_u64()?).ok()?;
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
            .take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return None;
        }
        Some(bytes)
    };
    let mut node = node.clone();
    node["bypassed"] = Value::Bool(false);
    // A control-thread snapshot has authored values but no live observer.
    Effect::prepare_with_state(&node, state.as_deref(), 48_000, 128).ok()
}
