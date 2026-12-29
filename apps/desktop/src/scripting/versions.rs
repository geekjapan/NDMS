// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{path::PathBuf, sync::Weak};

use ndms_history::{HistoryIndex, VersionAnnotation};
use ndms_mcp::{ProjectVersion, VersionMetadata};
use ndms_project::ProjectDocument;
use ndms_scripts::{ScriptError, ScriptRun, VersionRequest};
use ndms_session::{ProjectSession, Stamp};

pub(super) struct Snapshot {
    stamp: Stamp,
    root: PathBuf,
    dirty: bool,
    history_enabled: bool,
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
    pub(super) fn new(
        session: &ProjectSession,
        lease: Weak<()>,
        annotate: bool,
        history_enabled: bool,
    ) -> Self {
        Self {
            stamp: session.stamp(),
            root: session.document().root().to_owned(),
            dirty: session.is_dirty(),
            history_enabled,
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
            let snapshot = self.snapshot(versions);
            let writer = Writer {
                root: self.root,
                index,
                #[cfg(unix)]
                identity: identity.expect("valid annotation bundle"),
            };
            let run = run
                .with_version_review(self.stamp, snapshot, move || self.lease.strong_count() > 0)?;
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
            "projectPath": null, "historyEnabled": self.history_enabled, "unsavedChanges": self.dirty,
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
    request: &VersionRequest,
    dirty: bool,
) -> Option<bool> {
    let annotation = match request {
        VersionRequest::Annotate(annotation) => annotation,
        VersionRequest::Save { note } => {
            ui.label(loc(
                "Save the current edits as a version in a new project copy?",
            ));
            if let Some(text) = note {
                ui.label(text);
            }
            return buttons(ui, id, "Save version as…", "Cancel");
        }
        VersionRequest::Switch { version_id, .. } => {
            ui.label(format!("Open version {version_id} in a new project copy?"));
            if dirty {
                ui.strong(loc(
                    "Opening this version discards unsaved edits in the current project.",
                ));
            }
            return buttons(ui, id, "Open version as…", "Cancel");
        }
    };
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
    buttons(ui, id, "Apply annotation", "Cancel annotation")
}

fn buttons(ui: &mut eframe::egui::Ui, id: u64, accept: &str, cancel: &str) -> Option<bool> {
    ui.push_id(id, |ui| {
        ui.horizontal(|ui| {
            for (confirm, label) in [(true, accept), (false, cancel)] {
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

impl Writer {
    fn check_current(&self, session: &ProjectSession) -> Result<(), ScriptError> {
        let root = session.document().root();
        #[cfg(unix)]
        if crate::mcp_host::history::bundle_identity(root) != Some(self.identity) {
            return Err(ScriptError::Input("The reviewed project folder changed."));
        }
        if self.root != root || ndms_history::read_history(root).as_ref().ok() != Some(&self.index)
        {
            return Err(ScriptError::Input("The reviewed project history changed."));
        }
        Ok(())
    }

    fn copy(
        &self,
        session: &ProjectSession,
        request: &VersionRequest,
        destination: &std::path::Path,
    ) -> Result<ProjectDocument, ScriptError> {
        self.check_current(session)?;
        let reviewed = ndms_history::ReviewedHistory {
            index: &self.index,
            #[cfg(unix)]
            identity: self.identity,
        };
        match request {
            VersionRequest::Save { note } => ndms_history::save_version_pinned(
                session.document(),
                destination,
                note.as_deref(),
                Some(reviewed),
            ),
            VersionRequest::Switch {
                version_id,
                discard_unsaved_changes,
            } if !session.is_dirty() || *discard_unsaved_changes => {
                ndms_history::checkout_version_pinned(
                    &self.root,
                    version_id,
                    destination,
                    Some(reviewed),
                )
            }
            _ => {
                return Err(ScriptError::Input(
                    "Switching versions would discard unsaved changes.",
                ));
            }
        }
        .map_err(|error| match error {
            ndms_history::HistoryError::UnversionedState { reason, .. } => {
                ScriptError::Input(reason)
            }
            ndms_history::HistoryError::Changed(_) => {
                ScriptError::Input("The reviewed project history changed.")
            }
            _ => ScriptError::Input(
                "Could not create a new project copy. Choose a fresh destination.",
            ),
        })
    }
}

impl crate::Desktop {
    pub(crate) fn resolve_script_version_copy(
        &mut self,
        action: &super::ScriptAction,
        ctx: &eframe::egui::Context,
        allowed: bool,
        choose: impl FnOnce(&str, &str, &str, Option<&std::path::Path>) -> Option<PathBuf>,
    ) -> bool {
        let super::Intent::ResolveVersion { id, confirm } = action.intent else {
            return false;
        };
        let Some(pending) = self.scripts.confirmation.take_if(|pending| {
            pending.id == id
                && matches!(
                    pending.staged.version_request(),
                    Some(VersionRequest::Save { .. } | VersionRequest::Switch { .. })
                )
        }) else {
            return false;
        };
        let save = matches!(
            pending.staged.version_request(),
            Some(VersionRequest::Save { .. })
        );
        let result = (|| -> Result<(), String> {
            if !confirm || pending.run.cancel.is_cancelled() {
                return Err("Script run cancelled.".into());
            }
            self.check_version_copy()?;
            if self.scripts.unsaved_drafts()
                && matches!(
                    pending.staged.version_request(),
                    Some(VersionRequest::Switch {
                        discard_unsaved_changes: false,
                        ..
                    })
                )
            {
                return Err("Switching versions would discard unsaved script drafts.".into());
            }
            if !allowed
                || self.export.is_some()
                || (save && !self.settings.current.record_version_history)
            {
                return Err(
                    "Version copy is unavailable. Finish editing and check the history settings."
                        .into(),
                );
            }
            let session = &self
                .workspace
                .as_ref()
                .ok_or("Open a saved project first.")?
                .session;
            if session.stamp() != action.stamp || session.stamp() != pending.run.stamp {
                return Err("The reviewed project changed.".into());
            }
            let writer = pending.version_writer.ok_or("Missing version review.")?;
            writer
                .check_current(session)
                .map_err(|error| error.to_string())?;
            self.scripts.verified_review(session)?;
            let title = if save {
                "Save version as a new project"
            } else {
                "Open version as a new project"
            };
            let destination = choose(
                title,
                &format!("{} version", self.title()),
                "nota",
                self.parent(),
            )
            .ok_or("Version copy cancelled.")?;
            let session = &mut self
                .workspace
                .as_mut()
                .ok_or("The project closed.")?
                .session;
            let host = self
                .scripts
                .verified_review(session)?
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let mut copy = None;
            host.commit_version_request(
                session,
                pending.staged,
                &pending.run.cancel,
                &mut |session, request| {
                    copy = Some(writer.copy(session, request, &destination)?);
                    Ok(())
                },
            )
            .map_err(|error| error.to_string())?;
            let document = copy.ok_or("The version was not written.")?;
            self.assistant.cancel_turn();
            if save {
                if !self.adopt_saved_copy(ctx, document, None) {
                    return Err("The version was saved but could not be opened.".into());
                }
            } else {
                self.open_checked_out_version(ctx, document);
            }
            self.invalidate_history_views();
            Ok(())
        })();
        if let Err(message) = result {
            self.scripts.feedback = Some(Err(message));
        }
        ctx.request_repaint();
        true
    }
}
