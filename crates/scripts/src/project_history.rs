// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::Stamp;
use serde_json::Value;

use crate::{ScriptError, ScriptRun, wire::RunMode};

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE / 4;
pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input(
            "project version history is no longer shared",
        ));
    }
    Ok(())
}

impl ScriptRun {
    /// Attach the Desktop's sanitized history to a local run already approved for these bytes.
    pub fn with_shared_versions(
        mut self,
        stamp: Stamp,
        versions: Value,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp || !matches!(self.request.mode, RunMode::Run) {
            return Err(ScriptError::Input(
                "history is unavailable for this script run",
            ));
        }
        let snapshot = versions.to_string();
        if snapshot.len() > MAX_BYTES {
            return Err(ScriptError::Input(
                "project version history exceeds 128 KiB",
            ));
        }
        check(Some(&is_current))?;
        self.request.project.shared_versions = Some(snapshot);
        self.version_publication = Some(Box::new(is_current));
        Ok(self)
    }
}
