// SPDX-License-Identifier: AGPL-3.0-only

use ndms_scripts::{ScriptError, StagedRun};

/// Start a run over when a busy machine uses up its time limit. The limit is wall-clock time, 50 ms
/// for a listener, so it can pass before the script has done anything wrong. Tests of the limit
/// itself call `ScriptHost::execute` directly.
pub fn in_time(
    mut run: impl FnMut() -> Result<StagedRun, ScriptError>,
) -> Result<StagedRun, ScriptError> {
    let (mut worker, mut script) = (0, 0);
    for _ in 0..200 {
        match run() {
            Err(ScriptError::Timeout) => worker += 1,
            Err(ScriptError::Rejected(reason)) if reason == "time limit reached" => script += 1,
            result => return result,
        }
    }
    panic!("out of time in the worker {worker} times and in the script {script} times");
}
