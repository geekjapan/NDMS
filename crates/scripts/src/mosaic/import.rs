// SPDX-License-Identifier: AGPL-3.0-only
// SF2 and SFZ tool contracts adapted from Nota DAW Team and contributors (2026).

use std::sync::Arc;

use ndms_session::{PreparedFactoryMosaicPreset, Stamp};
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

pub(crate) const MULTISAMPLE_OPERATION: &str = "create_multisample";

pub(crate) type MultisampleAccess = Arc<dyn Fn() -> bool + Send + Sync>;
type CaptureMultisample =
    dyn FnOnce(&dyn Fn() -> bool) -> Result<(String, Box<PrepareMultisample>), ScriptError> + Send;
pub type PublishMultisamplePresets =
    Box<dyn FnOnce() -> Result<Box<dyn FnOnce()>, ScriptError> + Send>;
pub type PrepareMultisample = dyn FnOnce(
        Value,
        &dyn Fn() -> bool,
    ) -> Result<
        (
            PreparedFactoryMosaicPreset,
            Value,
            Option<PublishMultisamplePresets>,
        ),
        ScriptError,
    > + Send;

pub(crate) struct MultisampleGrant {
    pub access: MultisampleAccess,
    pub capture: Box<CaptureMultisample>,
}

pub(crate) fn check_multisample(access: Option<&MultisampleAccess>) -> Result<(), ScriptError> {
    if access.is_some_and(|current| !current()) {
        return Err(ScriptError::Input("reviewed multisample access ended"));
    }
    Ok(())
}

type Prepared = (PreparedFactoryMosaicPreset, Value);
type Prepare = dyn FnOnce(&dyn Fn() -> bool) -> Result<Prepared, ScriptError> + Send;

pub(crate) struct Grant {
    operation: &'static str,
    selection: String,
    prepare: Box<Prepare>,
}

impl ScriptRun {
    /// Grant one reviewed sample collection. Only metadata is sent to the worker.
    pub fn with_multisample_collection(
        mut self,
        stamp: Stamp,
        access: impl Fn() -> bool + Send + Sync + 'static,
        capture: impl FnOnce(
            &dyn Fn() -> bool,
        ) -> Result<(String, Box<PrepareMultisample>), ScriptError>
        + Send
        + 'static,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp
            || !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
            || self.multisample.is_some()
            || self.mosaic_import.is_some()
            || !access()
        {
            return Err(ScriptError::Input(
                "expected one current reviewed sample collection",
            ));
        }
        self.multisample = Some(MultisampleGrant {
            access: Arc::new(access),
            capture: Box::new(capture),
        });
        Ok(self)
    }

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
            || self.multisample.is_some()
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

#[derive(Clone, Deserialize, Serialize)]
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
        project.mosaic_import = Some(Descriptor::from_preset(self.operation, &preset, report)?);
        Ok((preset, self.selection))
    }
}

impl Descriptor {
    pub(crate) fn from_preset(
        operation: &str,
        preset: &PreparedFactoryMosaicPreset,
        report: Value,
    ) -> Result<Self, ScriptError> {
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
        Ok(Self {
            operation: operation.to_owned(),
            program,
            overrides,
            report,
        })
    }
}

impl Edit {
    pub(crate) fn multisample_args(&self) -> Option<Value> {
        if !matches!(self, Self::CreateMultisample { .. }) {
            return None;
        }
        let mut args = serde_json::to_value(self).expect("serializable multisample edit");
        args.as_object_mut()
            .expect("multisample object")
            .remove("operation");
        Some(args)
    }

    pub(crate) fn mosaic_import(&self) -> Option<(&'static str, &str, i64, Option<&str>)> {
        match self {
            Self::CreateMultisample {
                folder, track_id, ..
            } => Some((MULTISAMPLE_OPERATION, folder, *track_id, None)),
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
