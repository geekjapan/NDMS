// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_mcp::SamplePublication;
use ndms_scripts::{ScriptError, ScriptRun};

pub(super) fn attach(
    run: ScriptRun,
    scope: Option<&Arc<SamplePublication>>,
) -> Result<ScriptRun, ScriptError> {
    let Some(scope) = scope else {
        return Ok(run);
    };
    let catalog = scope
        .catalog()
        .ok_or(ScriptError::Input("sample catalog is no longer shared"))?;
    let scope = Arc::downgrade(scope);
    run.with_shared_samples(catalog.encode_script_snapshot()?, move || {
        scope.upgrade().is_some_and(|scope| scope.is_current())
    })
}
