// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::PathBuf, sync::Weak};

use ndms_mcp::{ProjectVersion, VersionMetadata};
use ndms_project::ProjectDocument;
use ndms_scripts::{ScriptError, ScriptRun};
use ndms_session::{ProjectSession, Stamp};

pub(super) struct Snapshot {
    stamp: Stamp,
    root: PathBuf,
    dirty: bool,
    lease: Weak<()>,
}

impl Snapshot {
    pub(super) fn new(session: &ProjectSession, lease: Weak<()>) -> Self {
        Self {
            stamp: session.stamp(),
            root: session.document().root().to_owned(),
            dirty: session.is_dirty(),
            lease,
        }
    }

    // The control thread reads the index. The worker gets only bounded metadata.
    pub(super) fn attach(self, run: ScriptRun) -> Result<ScriptRun, ScriptError> {
        if self.lease.strong_count() == 0 {
            return Err(ScriptError::Input(
                "project version history is no longer shared",
            ));
        }
        let index = if self.root.as_os_str().is_empty() {
            ndms_history::HistoryIndex::default()
        } else {
            ndms_history::read_history(&self.root)
                .map_err(|_| ScriptError::Input("project version history is unavailable"))?
        };
        if index.versions.len() > 1024 {
            return Err(ScriptError::Input(
                "project exceeds 1024 script history entries",
            ));
        }
        let max_format = ProjectDocument::new().original_version();
        let versions = index
            .versions
            .iter()
            .map(|v| {
                ProjectVersion::from_metadata(VersionMetadata {
                    id: &v.id,
                    parent: v.parent.as_deref(),
                    saved_at: &v.created_at,
                    label: None,
                    note: None,
                    starred: v.starred,
                    current: index.head.as_deref() == Some(&v.id),
                    can_open: v.project_format <= max_format,
                })
                .ok_or(ScriptError::Input("invalid project version identifier"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let snapshot = serde_json::json!({
            "projectPath": null, "historyEnabled": true, "unsavedChanges": self.dirty,
            "versions": versions,
        });
        run.with_shared_versions(self.stamp, snapshot, move || self.lease.strong_count() > 0)
    }
}
