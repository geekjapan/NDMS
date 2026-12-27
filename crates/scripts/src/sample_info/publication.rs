// SPDX-License-Identifier: AGPL-3.0-only

use crate::{ScriptError, ScriptRun, wire::RunMode};

pub(crate) const MAX_BYTES: usize = crate::wire::MAX_RESPONSE / 4;
pub(crate) type PublicationCheck = Box<dyn Fn() -> bool + Send>;

pub(crate) fn check(publication: Option<&(dyn Fn() -> bool + Send)>) -> Result<(), ScriptError> {
    if publication.is_some_and(|is_current| !is_current()) {
        return Err(ScriptError::Input(
            "sample catalog is no longer shared with this script",
        ));
    }
    Ok(())
}

pub(crate) fn supports_samples(mode: &RunMode) -> bool {
    matches!(mode, RunMode::Run | RunMode::Event { .. })
}

impl ScriptRun {
    /// Attach only to a local run or listener the owner has already approved and scoped.
    pub fn with_shared_samples(
        mut self,
        snapshot: String,
        is_current: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.sample_import.is_some() {
            return Err(ScriptError::Input("sample approval is tied to its catalog"));
        }
        if !supports_samples(&self.request.mode) {
            return Err(ScriptError::Input(
                "sample catalog is unavailable for this script run",
            ));
        }
        check(Some(&is_current))?;
        if snapshot.len() > MAX_BYTES {
            return Err(ScriptError::Input(
                "sample catalog snapshot exceeds its size limit",
            ));
        }
        self.request.project.shared_samples = Some(snapshot);
        self.sample_publication = Some(Box::new(is_current));
        Ok(self)
    }
}
