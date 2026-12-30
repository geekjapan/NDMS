// SPDX-License-Identifier: AGPL-3.0-only
// Text read contract adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;

use ndms_effects::{Effect, EffectObserver, ProcessContext, builtin_is_supported};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::{Value, json};

use super::Resolved;

const BLOCK: usize = 128;
/// Enough for every meter to take its first reading.
const REST_BLOCKS: usize = 8;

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

/// A device's texts and meters, from its saved controls and the insert that plays them.
pub(super) struct Reader {
    effect: Option<Effect>,
    observer: Option<EffectObserver>,
    plays: bool,
    /// The meters move on between two reads, so a reply repeats the text that it read first.
    texts: RefCell<BTreeMap<i32, String>>,
}

impl Reader {
    /// Until the insert has run its meters rest, as they do on a device that hears silence.
    pub(super) fn new(
        device: &Resolved<'_>,
        document: &ProjectDocument,
        session: &ProjectSession,
        observed: Option<&(f64, EffectObserver)>,
    ) -> Self {
        let rate = observed.map_or(48_000., |(rate, _)| *rate);
        let observed = observed.filter(|(_, observer)| observer.has_heard());
        let mut effect = authored_effect(device.node, document, rate);
        if device.kind == 10
            && device.node["params"][9]
                .as_f64()
                .is_some_and(|v| v as f32 >= 0.5)
            && let Some(effect) = &mut effect
            && let Some(scale) = session
                .auto_shift_scale_source(device.id)
                .and_then(|s| s.scale)
        {
            scale.copy_to(|index, value| effect.set_parameter(index as u32, value));
        }
        if let Some(effect) = &mut effect {
            let (source, _, _) = super::sidechain_source(device.node, session);
            effect.set_key_source(source.as_i64().filter(|id| *id >= 0));
        }
        let observer = match observed {
            Some((_, observer)) => Some(observer.clone()),
            None => effect.as_mut().and_then(|effect| rest(effect, document)),
        };
        Self {
            effect,
            observer,
            plays: observed.is_some(),
            texts: RefCell::default(),
        }
    }

    /// Whether the meters come from the insert of the current graph, whose rate is known.
    pub(super) fn plays(&self) -> bool {
        self.plays
    }

    pub(super) fn text(&self, id: i32) -> String {
        let mut texts = self.texts.borrow_mut();
        let text = texts.entry(id).or_insert_with(|| {
            self.effect
                .as_ref()
                .and_then(|effect| effect.device_text_observed(id, self.observer.as_ref()))
                .unwrap_or_default()
        });
        text.clone()
    }

    /// Returns how many meters it read.
    pub(super) fn scope(&self, output: &mut [f32]) -> usize {
        self.observer
            .as_ref()
            .map_or(0, |observer| observer.read_scope(output))
    }
}

pub(super) fn read(view: &mut Value, reader: &Reader, ids: &[i32]) {
    view["summary"] = json!(reader.text(0));
    view["reading"] = json!(reader.text(1));
    if !ids.is_empty() {
        let mut texts = serde_json::Map::new();
        for id in ids {
            let key = id.to_string();
            texts.entry(key).or_insert_with(|| json!(reader.text(*id)));
        }
        view["texts"] = Value::Object(texts);
    }
}

/// The meters of an effect that hears silence while the song is stopped.
fn rest(effect: &mut Effect, document: &ProjectDocument) -> Option<EffectObserver> {
    let observer = effect.enable_observation()?;
    let transport = &document.manifest()["transport"];
    let number = |name: &str, default: f64| {
        transport[name]
            .as_f64()
            .filter(|value| *value > 0.)
            .unwrap_or(default)
    };
    let bpm = number("bpm", 120.);
    let beats_per_bar = number("timeSigNumerator", 4.) * 4. / number("timeSigDenominator", 4.);
    for block in 0..REST_BLOCKS {
        effect.process(
            &mut [[0.; 2]; BLOCK],
            ProcessContext {
                start_frame: (block * BLOCK) as u64,
                beat: 0.,
                bpm,
                playing: false,
                beats_per_bar,
                sidechain: None,
            },
        );
    }
    Some(observer)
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
    Effect::prepare_with_state(&node, state.as_deref(), rate, BLOCK).ok()
}
