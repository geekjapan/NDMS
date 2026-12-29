// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DspCompiler{,.Code,.Events}.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod lower;
mod syntax;
mod wire;

#[cfg(test)]
mod tests;

use std::fmt;

pub use syntax::{FormulaEdit, LoweredFormula, lower_formula};

use crate::{Error, format::MAX_PARAMETERS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Position {
    line: usize,
    column: usize,
}

impl Position {
    const START: Self = Self { line: 1, column: 1 };

    fn error(self, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            line: self.line,
            column: self.column,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for Diagnostic {}

/// Reads the optional device name using the DSP parser and literal field rules.
pub fn device_name(source: &str) -> Result<Option<String>, Diagnostic> {
    Ok(lower::module_name(&syntax::parse(source)?)?.map(str::to_owned))
}

/// Replaces or inserts the literal name on the exported device object.
pub fn rename_device(source: &str, name: &str) -> Result<String, Diagnostic> {
    syntax::rename_device(source, name)
}

/// Reads literal layout metadata from DSP text without granting executable access.
pub fn card_metadata(source: &str) -> Result<Option<String>, Diagnostic> {
    lower::module_card(&syntax::parse(source)?)
}

/// Returns the names of an instrument's declared sample slots in slot order.
/// The source must pass the same checks as normal compilation.
pub fn sample_names(source: &str) -> Result<Vec<String>, Diagnostic> {
    let syntax = syntax::parse(source)?;
    let lowered = lower::build(&syntax, &[], true)?;
    encode_verified(&lowered, None)?;
    Ok(lowered
        .sample_names
        .into_iter()
        .map(str::to_owned)
        .collect())
}

/// Compiles a bounded subset of Nota's DSP source into verified NCDP v1 bytes.
pub fn compile(source: &str) -> Result<Vec<u8>, Diagnostic> {
    compile_with_slots(source, &[])
}

/// Compiles a replacement while preserving prior parameter IDs at their automation addresses.
pub fn compile_with_slots(source: &str, prior_slots: &[u32]) -> Result<Vec<u8>, Diagnostic> {
    compile_program(source, prior_slots, None, true)
}

/// Compiles a graph's lowered source and binds its fingerprint to the original editable document.
pub fn compile_patch(
    source: &str,
    prior_slots: &[u32],
    patch: &str,
) -> Result<Vec<u8>, Diagnostic> {
    compile_program(source, prior_slots, Some(patch), true)
}

/// Computes an Audio Effect identity using Nota ea4778c2's entry source-map convention.
pub fn nota_audio_fingerprint(source: &str) -> Result<[u8; 32], Diagnostic> {
    let bytes = compile_nota_audio(source)?;
    let program =
        crate::inspect_bytes(&bytes).map_err(|error| Position::START.error(error.to_string()))?;
    Ok(program.source_fingerprint)
}

/// Compile a single-entry audio effect using Nota ea4778c2's source map.
pub fn compile_nota_audio(source: &str) -> Result<Vec<u8>, Diagnostic> {
    compile_program(source, &[], None, false)
}

fn compile_program(
    source: &str,
    prior_slots: &[u32],
    patch: Option<&str>,
    mark_entries: bool,
) -> Result<Vec<u8>, Diagnostic> {
    if prior_slots.len() > MAX_PARAMETERS
        || prior_slots
            .iter()
            .enumerate()
            .any(|(index, id)| prior_slots[..index].contains(id))
    {
        return Err(Position::START.error("expected at most 64 distinct prior automation slots"));
    }
    let syntax = syntax::parse(source)?;
    let lowered = lower::build(&syntax, prior_slots, mark_entries)?;
    if !mark_entries
        && (lowered.image.kind != crate::Kind::Audio
            || lowered.image.entries.iter().flatten().count() != 1)
    {
        return Err(
            Position::START.error("expected a legacy Nota Audio Effect with one process entry")
        );
    }
    encode_verified(&lowered, patch)
}

fn encode_verified(
    lowered: &lower::Lowered<'_>,
    patch: Option<&str>,
) -> Result<Vec<u8>, Diagnostic> {
    let bytes = wire::encode(lowered, patch);
    let checked = crate::validate_bytes(&bytes);
    if let Err(error) = checked {
        let at = match error {
            Error::Instruction { instruction, .. } => lowered
                .image
                .lines
                .iter()
                .rev()
                .find(|line| line.instruction as usize <= instruction)
                .map(|line| Position {
                    line: line.line as usize,
                    column: line.column as usize,
                })
                .unwrap_or(Position::START),
            _ => Position::START,
        };
        return Err(at.error(error.to_string()));
    }
    Ok(bytes)
}
