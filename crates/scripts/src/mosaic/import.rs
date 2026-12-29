// SPDX-License-Identifier: AGPL-3.0-only
// SF2 and SFZ tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::PreparedFactoryMosaicPreset;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ScriptError, ScriptRun,
    wire::{Edit, RunMode},
};

pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("import_sf2", &["path", "trackId", "preset"]),
    ("import_sfz", &["path", "trackId", "controllers"]),
];

type Prepared = (PreparedFactoryMosaicPreset, Value);
type Prepare = dyn FnOnce(&dyn Fn() -> bool) -> Result<Prepared, ScriptError> + Send;

pub(crate) struct Grant {
    operation: &'static str,
    selection: String,
    prepare: Box<Prepare>,
}

impl ScriptRun {
    /// Grant one owner-selected instrument. The converter and all open files stay in the owner.
    pub fn with_mosaic_import(
        mut self,
        operation: &'static str,
        selection: String,
        prepare: impl FnOnce(&dyn Fn() -> bool) -> Result<Prepared, ScriptError> + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
            || self.mosaic_import.is_some()
            || !OPERATIONS.iter().any(|(name, _)| *name == operation)
            || selection.len() > 2048
            || selection.chars().any(char::is_control)
        {
            return Err(ScriptError::Input(
                "expected one selected SF2 or SFZ for a local run",
            ));
        }
        self.mosaic_import = Some(Grant {
            operation,
            selection,
            prepare: Box::new(prepare),
        });
        Ok(self)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Descriptor {
    pub operation: String,
    pub program: String,
    pub overrides: Vec<(usize, f32)>,
    pub report: Value,
}

impl Grant {
    pub(crate) fn prepare(
        self,
        project: &mut super::ProjectView,
        cancelled: impl Fn() -> bool,
    ) -> Result<(PreparedFactoryMosaicPreset, String), ScriptError> {
        let (preset, report) = (self.prepare)(&cancelled)?;
        if !report.is_object() {
            return Err(ScriptError::Input("invalid Mosaic import report"));
        }
        let program = preset.script_snapshot()?;
        if program.len() > super::MAX_SNAPSHOT_BYTES {
            return Err(ScriptError::Input(
                "selected Mosaic program is too large to edit from a script",
            ));
        }
        let overrides = preset
            .parameter_overrides()
            .iter()
            .map(|&(id, value)| {
                let index = ndms_session::builtin_instrument_parameter_index(17, id)
                    .ok_or(ScriptError::Input("invalid Mosaic parameter"))?;
                Ok::<_, ScriptError>((index, value))
            })
            .collect::<Result<_, _>>()?;
        project.mosaic_import = Some(Descriptor {
            operation: self.operation.to_owned(),
            program,
            overrides,
            report,
        });
        Ok((preset, self.selection))
    }
}

impl Edit {
    pub(crate) fn mosaic_import(&self) -> Option<(&'static str, &str, i64, Option<&str>)> {
        match self {
            Self::ImportSf2 {
                path,
                track_id,
                preset,
            } => Some(("import_sf2", path, *track_id, preset.as_deref())),
            Self::ImportSfz {
                path,
                track_id,
                controllers,
            } => Some(("import_sfz", path, *track_id, controllers.as_deref())),
            _ => None,
        }
    }
}
