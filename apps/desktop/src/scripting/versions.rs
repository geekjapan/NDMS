// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::PathBuf, sync::Weak};

use ndms_history::{HistoryIndex, VersionAnnotation};
use ndms_mcp::{ProjectVersion, VersionMetadata};
use ndms_project::ProjectDocument;
use ndms_scripts::{ScriptError, ScriptRun};
use ndms_session::{ProjectSession, Stamp};

pub(super) struct Snapshot {
    stamp: Stamp,
    root: PathBuf,
    dirty: bool,
    lease: Weak<()>,
    annotate: bool,
}

pub(super) struct Writer {
    root: PathBuf,
    index: HistoryIndex,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Writer {
    pub(super) fn commit(
        &self,
        request: &ndms_scripts::VersionAnnotation,
        #[cfg(any(target_os = "macos", target_os = "linux"))] working_copy: Option<
            &mut ndms_history::WorkingCopy,
        >,
    ) -> Result<(), ScriptError> {
        #[cfg(unix)]
        if Some(self.identity) != crate::mcp_host::history::bundle_identity(&self.root) {
            return Err(ScriptError::Input(
                "the project bundle changed before version annotation",
            ));
        }
        let annotation = VersionAnnotation {
            label: request.label.clone(),
            note: request.note.clone(),
            starred: request.starred,
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let updated = match working_copy {
            Some(copy) => copy.annotate(&self.index, &request.version_id, &annotation),
            None => ndms_history::annotate_version_pinned(
                &self.root,
                self.identity,
                &self.index,
                &request.version_id,
                &annotation,
            ),
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let updated = ndms_history::annotate_version(
            &self.root,
            &self.index,
            &request.version_id,
            &annotation,
        );
        updated
            .map(|_| ())
            .map_err(|_| ScriptError::Input("the reviewed version annotation could not be applied"))
    }
}

impl Snapshot {
    pub(super) fn new(session: &ProjectSession, lease: Weak<()>, annotate: bool) -> Self {
        Self {
            stamp: session.stamp(),
            root: session.document().root().to_owned(),
            dirty: session.is_dirty(),
            lease,
            annotate,
        }
    }

    // The control thread reads the index. The worker gets only bounded metadata.
    pub(super) fn attach(self, run: ScriptRun) -> Result<(ScriptRun, Option<Writer>), ScriptError> {
        if self.lease.strong_count() == 0 {
            return Err(ScriptError::Input(
                "project version history is no longer shared",
            ));
        }
        #[cfg(unix)]
        let identity = if self.annotate {
            Some(crate::mcp_host::history::bundle_identity(&self.root).ok_or(
                ScriptError::Input("version annotation requires a saved project"),
            )?)
        } else {
            None
        };
        let index = if self.root.as_os_str().is_empty() {
            HistoryIndex::default()
        } else {
            ndms_history::read_history(&self.root)
                .map_err(|_| ScriptError::Input("project version history is unavailable"))?
        };
        if index.versions.len() > 1024 {
            return Err(ScriptError::Input(
                "project exceeds 1024 script history entries",
            ));
        }
        if self.annotate {
            let versions = crate::mcp_host::history::shared_versions(&index, &self.root);
            if versions.is_empty() {
                return Err(ScriptError::Input("this project has no saved versions"));
            }
            let snapshot = self.snapshot(versions);
            let writer = Writer {
                root: self.root,
                index,
                #[cfg(unix)]
                identity: identity.expect("valid annotation bundle"),
            };
            let run = run.with_version_annotations(self.stamp, snapshot, move || {
                self.lease.strong_count() > 0
            })?;
            return Ok((run, Some(writer)));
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
        let snapshot = self.snapshot(versions);
        run.with_shared_versions(self.stamp, snapshot, move || self.lease.strong_count() > 0)
            .map(|run| (run, None))
    }

    fn snapshot(&self, versions: Vec<ProjectVersion>) -> serde_json::Value {
        serde_json::json!({
            "projectPath": null, "historyEnabled": true, "unsavedChanges": self.dirty,
            "versions": versions,
        })
    }
}

pub(super) fn can_annotate(session: &ProjectSession, bundle: &ndms_scripts::BundleScript) -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
        && !session.document().root().as_os_str().is_empty()
        && bundle.project_index().is_some()
        && bundle.kind() == ndms_scripts::BundleScriptKind::JavaScript
}

pub(super) fn review(
    ui: &mut eframe::egui::Ui,
    id: u64,
    annotation: &ndms_scripts::VersionAnnotation,
) -> Option<bool> {
    ui.label(format!("Update version {}?", annotation.version_id));
    for (field, value) in [("Label", &annotation.label), ("Note", &annotation.note)] {
        if let Some(value) = value {
            if value.trim().is_empty() {
                ui.label(format!("Clear {field}"));
            } else {
                ui.label(format!("{field}: {}", value.trim()));
            }
        }
    }
    if let Some(starred) = annotation.starred {
        ui.label(if starred {
            "Star this version"
        } else {
            "Remove star"
        });
    }
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            for (confirm, label) in [(true, "Apply annotation"), (false, "Cancel annotation")] {
                if ui.add(crate::theme::quiet_button(label)).clicked() {
                    return Some(confirm);
                }
            }
            None
        })
        .inner
    })
    .inner
}
