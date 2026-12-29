// SPDX-License-Identifier: AGPL-3.0-only

use ndms_scripts::{ScriptError, StagedRun};

/// Start a run over when a busy machine uses up its time limit. The limit is wall-clock time, 50 ms
/// for a listener, so it can pass before the script has done anything wrong. Tests of the limit
/// itself call `ScriptHost::execute` directly.
pub fn in_time(
    mut run: impl FnMut() -> Result<StagedRun, ScriptError>,
) -> Result<StagedRun, ScriptError> {
    for _ in 0..200 {
        match run() {
            Err(ScriptError::Timeout) => {}
            Err(ScriptError::Rejected(reason)) if reason == "time limit reached" => {}
            result => return result,
        }
    }
    panic!("the script used up its time limit 200 times in a row");
}
