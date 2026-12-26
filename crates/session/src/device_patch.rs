// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PatchDocument.cs and DevicePatchCompiler.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod catalog;
mod lower;
pub use catalog::list;

use ndms_custom::compiler::{self, Diagnostic};
use serde::Deserialize;
use serde_json::{Map, Value};

const MAX_BYTES: usize = 256 * 1024;
const MAX_BLOCKS: usize = 512;
const MAX_WIRES: usize = 2048;
const MAX_PARAMETERS: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePatch {
    format: String,
    format_version: u32,
    kind: String,
    #[serde(default)]
    meta: Metadata,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub wires: Vec<Wire>,
    #[serde(default)]
    params: Vec<Parameter>,
    #[serde(default)]
    pub layout: Map<String, Value>,
    card: Option<Map<String, Value>>,
    voices: Option<i32>,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
pub struct Block {
    pub id: String,
    #[serde(rename = "type")]
    pub block_type: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default)]
    inputs: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    #[serde(default)]
    formula: String,
    #[serde(default)]
    source: String,
}

#[derive(Deserialize)]
pub struct Wire {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize)]
struct Parameter {
    id: String,
    #[serde(default)]
    min: f64,
    #[serde(default = "one")]
    max: f64,
    #[serde(default)]
    default: f64,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    choices: Vec<String>,
}

fn one() -> f64 {
    1.0
}

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        line: 1,
        column: 1,
        message: message.into(),
    }
}

impl DevicePatch {
    /// Detects a graph source. The DSP text grammar never starts with an object literal.
    pub fn looks_like(source: &str) -> bool {
        source.trim_start().starts_with('{')
    }

    pub fn parse(source: &str) -> Result<Self, Diagnostic> {
        if source.len() > MAX_BYTES {
            return Err(error("Device patch exceeds 256 KiB"));
        }
        let patch: Self = serde_json::from_str(source).map_err(|e| Diagnostic {
            line: e.line().max(1),
            column: e.column().max(1),
            message: format!("Invalid device patch JSON: {e}"),
        })?;
        if patch.format != "nota.patch" || patch.format_version != 1 {
            return Err(error("Expected nota.patch formatVersion 1"));
        }
        if patch.blocks.len() > MAX_BLOCKS
            || patch.wires.len() > MAX_WIRES
            || patch.params.len() > MAX_PARAMETERS
        {
            return Err(error(
                "A device patch has at most 512 boxes, 2048 wires and 64 parameters",
            ));
        }
        Ok(patch)
    }

    pub fn name(&self) -> &str {
        if self.meta.name.is_empty() {
            "Custom"
        } else {
            &self.meta.name
        }
    }
}

/// Compiles DSP text or a Nota v1 device patch with the same NCDP verifier and stable slots.
pub fn compile(source: &str, prior_slots: &[u32]) -> Result<Vec<u8>, Diagnostic> {
    if !DevicePatch::looks_like(source) {
        return compiler::compile_with_slots(source, prior_slots);
    }
    let patch = DevicePatch::parse(source)?;
    let kind = catalog::kind(&patch.kind).map_err(error)?;
    let lowered = lower::lower(&patch, kind)?;
    let bytes = compiler::compile_patch(&lowered.text, prior_slots, source)
        .map_err(|diagnostic| lowered.map(diagnostic))?;
    if ndms_custom::inspect_bytes(&bytes)
        .map_err(|e| error(e.to_string()))?
        .kind
        != kind
    {
        return Err(error(
            "The script box program does not match the patch kind",
        ));
    }
    Ok(bytes)
}
