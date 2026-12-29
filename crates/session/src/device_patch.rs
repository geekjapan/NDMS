// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PatchDocument.cs and DevicePatchCompiler.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod catalog;
pub mod faceplate;
mod lower;
pub use catalog::{Definition, Port, Signal, definitions, list};

use std::collections::{HashMap, HashSet};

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

#[derive(Deserialize, PartialEq)]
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

impl Block {
    pub fn formula(&self) -> &str {
        &self.formula
    }
}

#[derive(Deserialize, PartialEq, Eq, Hash)]
pub struct Wire {
    pub from: String,
    pub to: String,
}

pub struct BlockPorts<'a> {
    pub title: &'a str,
    pub inputs: Vec<(&'a str, Signal)>,
    pub outputs: Vec<(&'a str, Signal)>,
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

    /// Port names and signal types in block order, including formula and parameter ports.
    pub fn ports(&self) -> Result<Vec<BlockPorts<'_>>, String> {
        use catalog::Operation;
        let definitions = catalog::definitions(catalog::kind(&self.kind)?);
        let mut ports: Vec<_> = self
            .blocks
            .iter()
            .map(|block| {
                let mut ports = BlockPorts {
                    title: &block.block_type,
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                };
                if let Some(def) = definitions.iter().find(|def| def.key == block.block_type) {
                    ports.title = def.title;
                    match def.operation {
                        Operation::Formula => {
                            ports.inputs.extend(
                                block
                                    .inputs
                                    .iter()
                                    .map(|name| (name.as_str(), Signal::Control)),
                            );
                            ports.outputs.extend(
                                block
                                    .outputs
                                    .iter()
                                    .map(|name| (name.as_str(), Signal::Control)),
                            );
                        }
                        Operation::Parameter => ports.outputs.extend(
                            self.params
                                .iter()
                                .filter(|parameter| {
                                    block.params.get("ids").is_none_or(|ids| {
                                        ids.as_array().is_some_and(|ids| {
                                            ids.iter().any(|id| id.as_str() == Some(&parameter.id))
                                        })
                                    })
                                })
                                .map(|parameter| (parameter.id.as_str(), Signal::Control)),
                        ),
                        _ => {
                            ports
                                .inputs
                                .extend(def.inputs.iter().map(|p| (p.name, p.signal)));
                            ports
                                .outputs
                                .extend(def.outputs.iter().map(|p| (p.name, p.signal)));
                        }
                    }
                }
                ports
            })
            .collect();
        let by_id: HashMap<_, _> = self
            .blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id.as_str(), index))
            .collect();
        let mut downstream: HashMap<_, Vec<_>> = HashMap::new();
        for wire in &self.wires {
            let Some((from, output)) = wire.from.rsplit_once('.') else {
                continue;
            };
            let Some((to, input)) = wire.to.rsplit_once('.') else {
                continue;
            };
            if let (Some(&from), Some(&to)) = (by_id.get(from), by_id.get(to))
                && self.blocks[to].block_type == "formula"
            {
                downstream
                    .entry((from, output))
                    .or_default()
                    .push((to, input));
            }
        }
        let mut audio: Vec<_> = ports
            .iter()
            .enumerate()
            .flat_map(|(index, ports)| {
                ports.outputs.iter().filter_map(move |&(name, signal)| {
                    (signal == Signal::Audio).then_some((index, name))
                })
            })
            .collect();
        let mut stereo = HashSet::new();
        while let Some(endpoint) = audio.pop() {
            for &(to, input) in downstream.get(&endpoint).into_iter().flatten() {
                if let Some((_, signal)) =
                    ports[to].inputs.iter_mut().find(|(name, _)| *name == input)
                {
                    *signal = Signal::Audio;
                    if stereo.insert(to) {
                        for (name, signal) in &mut ports[to].outputs {
                            *signal = Signal::Audio;
                            audio.push((to, *name));
                        }
                    }
                }
            }
        }
        Ok(ports)
    }

    /// The same DSP source that the compiler receives before binding the patch fingerprint.
    pub fn to_code(&self) -> Result<String, Diagnostic> {
        let kind = catalog::kind(&self.kind).map_err(error)?;
        Ok(lower::lower(self, kind)?.text)
    }

    pub fn name(&self) -> &str {
        if self.meta.name.is_empty() {
            "Custom"
        } else {
            &self.meta.name
        }
    }
}

/// Rebuild an inspected program, preserving the source map of imported effects.
pub fn compile_saved(
    source: &str,
    prior_slots: &[u32],
    fingerprint: &[u8; 32],
) -> Result<(Vec<u8>, ndms_custom::ProgramDescription), Diagnostic> {
    let bytes = compile(source, prior_slots)?;
    let program = ndms_custom::inspect_bytes(&bytes).map_err(|e| error(e.to_string()))?;
    if program.source_fingerprint != *fingerprint
        && program.kind == ndms_custom::Kind::Audio
        && prior_slots.is_empty()
        && let Ok(legacy) = compiler::compile_nota_audio(source)
        && let Ok(description) = ndms_custom::inspect_bytes(&legacy)
        && description.source_fingerprint == *fingerprint
    {
        return Ok((legacy, description));
    }
    Ok((bytes, program))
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
