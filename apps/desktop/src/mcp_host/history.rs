// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, Context};
use ndms_history::{HistoryIndex, Version, VersionAnnotation};
use ndms_mcp::{
    HostAction, HostRequest, HostRequestError, McpServer, ProjectHistoryAction, ProjectHistoryView,
    ProjectVersion, VersionMetadata,
};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, Stamp};

use crate::{Desktop, files};

#[derive(Default)]
pub(super) struct Reviews {
    share: bool,
    allow_requests: bool,
    source: Option<Source>,
    pending: Option<HostRequest>,
}

struct Source {
    path: PathBuf,
    generation: u64,
    #[cfg(unix)]
    identity: Option<(u64, u64)>,
    index: Option<HistoryIndex>,
    versions: Arc<[ProjectVersion]>,
}

/// How the owner's saves treat the project.
#[derive(Clone, Copy)]
pub(super) struct Saves {
    /// A save records a version.
    pub(super) record: bool,
    /// A save can replace the project's own files.
    pub(super) in_place: bool,
}

pub(super) fn saves_in_place(workspace: &crate::Workspace) -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return workspace.working_copy.is_some();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = workspace;
        false
    }
}

enum Destination {
    Annotation,
    Copy(PathBuf),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    WorkingCopy,
}

impl Reviews {
    pub(super) fn show_settings(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.share, loc("Share project version history"));
        if self.share {
            ui.checkbox(
                &mut self.allow_requests,
                loc("Review project history requests"),
            );
            if ui.button(loc("Refresh shared history")).clicked() {
                self.source = None;
            }
            if self
                .source
                .as_ref()
                .is_some_and(|source| source.index.is_none())
            {
                ui.small(loc("The history index could not be read."));
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        server: &mut McpServer,
        session: &ProjectSession,
        saves: Saves,
    ) -> io::Result<()> {
        if !self.share || !server.has_toolset("project") {
            self.source = None;
            return server.set_project_history(None);
        }
        let stamp = session.stamp();
        let root = session.document().root();
        #[cfg(unix)]
        let identity = bundle_identity(root);
        if self
            .source
            .as_ref()
            .is_none_or(|source| source.path != root || source.generation != stamp.generation)
        {
            let index = if root.as_os_str().is_empty() {
                Some(HistoryIndex::default())
            } else {
                ndms_history::read_history(root).ok()
            };
            let versions = index
                .as_ref()
                .map_or_else(Vec::new, |index| shared_versions(index, root))
                .into();
            self.source = Some(Source {
                path: root.to_owned(),
                generation: stamp.generation,
                #[cfg(unix)]
                identity,
                index,
                versions,
            });
        }
        let view = self
            .source
            .as_ref()
            .filter(|source| {
                #[cfg(unix)]
                if !root.as_os_str().is_empty()
                    && (source.identity.is_none() || source.identity != bundle_identity(root))
                {
                    return false;
                }
                source.index.is_some()
            })
            .map(|source| ProjectHistoryView {
                stamp,
                saved: !root.as_os_str().is_empty(),
                history_enabled: saves.record,
                saves_in_place: saves.in_place,
                allow_requests: self.allow_requests,
                allow_annotation: cfg!(any(target_os = "macos", target_os = "linux")),
                versions: source.versions.clone(),
            });
        server.set_project_history(view)
    }

    pub(super) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        if self.pending.is_some() || !self.share || !self.allow_requests {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.pending = Some(request);
        }
    }
}

#[cfg(unix)]
pub(crate) fn bundle_identity(root: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(root).ok()?;
    metadata.is_dir().then(|| (metadata.dev(), metadata.ino()))
}

pub(crate) fn shared_versions(index: &HistoryIndex, root: &Path) -> Vec<ProjectVersion> {
    let max_format = ProjectDocument::new().original_version();
    let versions: Vec<_> = index
        .versions
        .iter()
        .filter_map(|version| {
            summary(index, version, max_format).map(|entry| (version.id.as_str(), entry))
        })
        .collect();
    let mut changes =
        index.summarize_versions(root, versions.iter().rev().map(|(id, _)| *id), max_format);
    versions
        .into_iter()
        .map(|(id, version)| version.with_changes(changes.remove(id).map(public_changes)))
        .collect()
}

fn summary(index: &HistoryIndex, version: &Version, max_format: u32) -> Option<ProjectVersion> {
    ProjectVersion::from_metadata(VersionMetadata {
        id: &version.id,
        parent: version.parent.as_deref(),
        saved_at: &version.created_at,
        label: version.label.as_deref(),
        note: version.note.as_deref(),
        starred: version.starred,
        current: index.head.as_deref() == Some(&version.id),
        can_open: version.project_format <= max_format,
    })
}

fn public_changes(changes: ndms_history::VersionChanges) -> ndms_mcp::VersionChanges {
    let mut other = changes
        .other
        .into_iter()
        .map(|kind| match kind {
            ndms_history::VersionSidecar::Sections => ndms_mcp::VersionSidecar::Sections,
            ndms_history::VersionSidecar::MidiMap
            | ndms_history::VersionSidecar::ControllerOverrides => {
                ndms_mcp::VersionSidecar::MidiMap
            }
            ndms_history::VersionSidecar::ModularLayout => ndms_mcp::VersionSidecar::ModularLayout,
            ndms_history::VersionSidecar::Freeze => ndms_mcp::VersionSidecar::Freeze,
        })
        .collect::<Vec<_>>();
    other.dedup();
    ndms_mcp::VersionChanges {
        first: changes.first,
        track_count: changes.track_count,
        tracks_added: changes.tracks_added.len(),
        tracks_removed: changes.tracks_removed.len(),
        tracks_renamed: changes.tracks_renamed.len(),
        tempo_from: changes.tempo_from,
        tempo_to: changes.tempo_to,
        meter_from: changes.meter_from,
        meter_to: changes.meter_to,
        edited: changes.edited.len(),
        sound: changes.sound.len(),
        mix: changes.mix.len(),
        new_audio: changes.new_audio,
        other,
    }
}

fn version_summary(
    root: &Path,
    index: &HistoryIndex,
    id: &str,
) -> Result<ProjectVersion, HostRequestError> {
    let max_format = ProjectDocument::new().original_version();
    let version = index
        .versions
        .iter()
        .find(|version| version.id == id)
        .and_then(|version| summary(index, version, max_format))
        .ok_or(HostRequestError::Failed)?;
    let mut changes = index.summarize_versions(root, [id], max_format);
    Ok(version.with_changes(changes.remove(id).map(public_changes)))
}

impl Desktop {
    pub(crate) fn invalidate_history_views(&mut self) {
        self.mcp.host.history.source = None;
        self.browser.history.invalidate();
    }

    pub(super) fn review_mcp_history(&mut self, ctx: &Context) -> bool {
        let Some(request) = self.mcp.host.history.pending.take() else {
            return false;
        };
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let stamp = workspace.session.stamp();
        if request.is_cancelled()
            || request.expected_stamp() != stamp
            || !self.mcp.host.history.allow_requests
        {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if self.modal.is_some()
            || self.recording.busy()
            || self.export.is_some()
            || self.after_export.is_some()
            || self.freeze.is_some()
        {
            self.mcp.host.history.pending = Some(request);
            return false;
        }
        let HostAction::ProjectHistory(action) = request.action() else {
            return false;
        };
        if self.check_version_copy().is_err()
            && !matches!(action, ProjectHistoryAction::Annotate { .. })
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        // Without version recording a save only updates the open project.
        let unrecorded = matches!(action, ProjectHistoryAction::Save { .. })
            && !self.settings.current.record_version_history;
        if unrecorded && !saves_in_place(workspace) {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        if (workspace.session.is_dirty() || self.scripts.unsaved_drafts())
            && matches!(
                action,
                ProjectHistoryAction::Switch {
                    discard_unsaved: false,
                    ..
                }
            )
        {
            request.finish(Err(HostRequestError::UnsavedChanges), stamp);
            return false;
        }
        let confirmation = match action {
            ProjectHistoryAction::Annotate { .. } => "Apply annotation",
            ProjectHistoryAction::Save { .. } | ProjectHistoryAction::Switch { .. } => {
                "Choose destination…"
            }
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let in_place = workspace.working_copy.as_ref().and_then(|_| match action {
            ProjectHistoryAction::Save { .. } => Some("Save in this project"),
            ProjectHistoryAction::Switch { .. }
                if (workspace.session.is_dirty() || self.scripts.unsaved_drafts()) =>
            {
                Some("Discard edits and switch here")
            }
            ProjectHistoryAction::Switch { .. } => Some("Switch in this project"),
            _ => None,
        });
        enum Choice {
            Decline,
            Confirm,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            InPlace,
        }
        let modal = egui::Modal::new("mcp-history-review".into()).show(ctx, |ui| {
            ui.set_width(430.);
            ui.heading(loc("Review local MCP version request"));
            ui.label(workspace.title());
            match action {
                ProjectHistoryAction::Save { note } => {
                    ui.label(loc(if unrecorded {
                        "Save the open project. Version recording is off."
                    } else {
                        "Save a version of the open project."
                    }));
                    if let Some(note) = note {
                        ui.label(note);
                    }
                }
                ProjectHistoryAction::Switch { version_id, .. } => {
                    ui.label(format!(
                        "Open version {version_id}. Undo history will start fresh."
                    ));
                    if workspace.session.is_dirty() || self.scripts.unsaved_drafts() {
                        ui.label(loc(
                            "This will discard your unsaved changes from the editing session.",
                        ));
                    }
                }
                ProjectHistoryAction::Annotate {
                    version_id,
                    label,
                    note,
                    starred,
                } => {
                    ui.label(format!("Update annotation for {version_id}."));
                    if let Some(label) = label {
                        ui.label(if label.is_empty() {
                            "Clear label".into()
                        } else {
                            format!("Label: {label}")
                        });
                    }
                    if let Some(note) = note {
                        ui.label(if note.is_empty() {
                            "Clear note".into()
                        } else {
                            format!("Note: {note}")
                        });
                    }
                    if let Some(starred) = starred {
                        ui.label(if *starred {
                            "Star this version"
                        } else {
                            "Remove star"
                        });
                    }
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if in_place.is_some() {
                ui.label(workspace.session.document().root().display().to_string());
                ui.small(loc(
                    "The version history or a copy beside this project keeps its previous files.",
                ));
            }
            if !unrecorded && !matches!(action, ProjectHistoryAction::Annotate { .. }) {
                ui.small(loc(
                    "Choose destination… opens a new copy and continues editing there.",
                ));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(loc("Decline")).clicked() {
                    return Some(Choice::Decline);
                }
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if let Some(label) = in_place
                    && ui.button(label).clicked()
                {
                    return Some(Choice::InPlace);
                }
                (!unrecorded && ui.button(confirmation).clicked()).then_some(Choice::Confirm)
            })
            .inner
        });
        match modal.inner {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Some(Choice::InPlace) => self.apply_mcp_history(ctx, request, Destination::WorkingCopy),
            Some(Choice::Confirm) => {
                let destination = match action {
                    ProjectHistoryAction::Annotate { .. } => Destination::Annotation,
                    _ => {
                        let title = if matches!(action, ProjectHistoryAction::Save { .. }) {
                            "Save version as a new project"
                        } else {
                            "Open version as a new project"
                        };
                        let destination = files::choose_destination(
                            title,
                            &format!("{} version", workspace.title()),
                            "nota",
                            self.parent(),
                        );
                        let Some(destination) = destination else {
                            request.finish(Err(HostRequestError::Denied), stamp);
                            return true;
                        };
                        Destination::Copy(destination)
                    }
                };
                self.apply_mcp_history(ctx, request, destination);
            }
            Some(Choice::Decline) => request.finish(Err(HostRequestError::Denied), stamp),
            None if modal.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.mcp.host.history.pending = Some(request),
        }
        true
    }

    fn apply_mcp_history(&mut self, ctx: &Context, request: HostRequest, destination: Destination) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        let HostAction::ProjectHistory(action) = request.action().clone() else {
            return;
        };
        let mut retired = None;
        request.apply_project_history(stamp, || {
            if self.pending_project_save.is_some()
                || self.recording.busy()
                || self.export.is_some()
                || self.after_export.is_some()
                || self.freeze.is_some()
                || self.modal.is_some()
                || (self.check_version_copy().is_err()
                    && !matches!(action, ProjectHistoryAction::Annotate { .. }))
                || !self.mcp.host.history.share
                || !self.mcp.host.history.allow_requests
            {
                return Err(HostRequestError::Unavailable);
            }
            let reviewed = self
                .mcp
                .host
                .history
                .source
                .as_ref()
                .ok_or(HostRequestError::Unavailable)?;
            let workspace = self
                .workspace
                .as_mut()
                .ok_or(HostRequestError::Unavailable)?;
            let path = workspace.session.document().root();
            if reviewed.path != path
                || reviewed.generation != stamp.generation
                || path.as_os_str().is_empty()
            {
                return Err(HostRequestError::Unavailable);
            }
            #[cfg(unix)]
            if reviewed.identity.is_none() || reviewed.identity != bundle_identity(path) {
                self.mcp.host.history.source = None;
                return Err(HostRequestError::StaleHistory);
            }
            let expected = reviewed
                .index
                .as_ref()
                .ok_or(HostRequestError::Unavailable)?;
            let current = ndms_history::read_history(path).map_err(|_| HostRequestError::Failed)?;
            if &current != expected {
                self.mcp.host.history.source = None;
                return Err(HostRequestError::StaleHistory);
            }
            if let ProjectHistoryAction::Annotate {
                version_id,
                label,
                note,
                starred,
            } = action
            {
                let annotation = VersionAnnotation {
                    label,
                    note,
                    starred,
                };
                let annotate =
                    || ndms_history::annotate_version(path, expected, &version_id, &annotation);
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                let update = match &mut workspace.working_copy {
                    Some(copy) => copy.annotate(expected, &version_id, &annotation),
                    None => annotate(),
                };
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                let update = annotate();
                let updated = update.map_err(|_| HostRequestError::Failed)?;
                let receipt = version_summary(path, &updated, &version_id)?;
                self.invalidate_history_views();
                self.status("Updated version annotation");
                return Ok((Some(receipt), stamp));
            }

            let save = matches!(action, ProjectHistoryAction::Save { .. });
            let record = self.settings.current.record_version_history;
            if save && !record && matches!(destination, Destination::Copy(_)) {
                return Err(HostRequestError::Unavailable);
            }
            if (workspace.session.is_dirty() || self.scripts.unsaved_drafts())
                && matches!(
                    action,
                    ProjectHistoryAction::Switch {
                        discard_unsaved: false,
                        ..
                    }
                )
            {
                return Err(HostRequestError::UnsavedChanges);
            }
            let pinned = ndms_history::ReviewedHistory {
                index: expected,
                #[cfg(unix)]
                identity: reviewed.identity.ok_or(HostRequestError::StaleHistory)?,
            };
            let (document, backup) = match destination {
                Destination::Annotation => return Err(HostRequestError::Denied),
                Destination::Copy(destination) => match action {
                    ProjectHistoryAction::Save { note } => ndms_history::save_version_pinned(
                        workspace.session.document(),
                        &destination,
                        note.as_deref(),
                        Some(pinned),
                    ),
                    ProjectHistoryAction::Switch { version_id, .. } => {
                        ndms_history::checkout_version_pinned(
                            path,
                            &version_id,
                            &destination,
                            Some(pinned),
                        )
                    }
                    ProjectHistoryAction::Annotate { .. } => unreachable!(),
                }
                .map(|document| (document, None::<PathBuf>)),
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Destination::WorkingCopy => {
                    let copy = workspace
                        .working_copy
                        .as_mut()
                        .ok_or(HostRequestError::Unavailable)?;
                    if matches!(action, ProjectHistoryAction::Switch { .. }) {
                        copy.make_private().map_err(|_| HostRequestError::Failed)?;
                    }
                    match action {
                        ProjectHistoryAction::Save { .. } if !record => {
                            copy.save_with_recording(workspace.session.document(), false)
                        }
                        ProjectHistoryAction::Save { note: None } => {
                            copy.save(workspace.session.document())
                        }
                        ProjectHistoryAction::Save { note: Some(note) } => {
                            copy.save_with_note(workspace.session.document(), &note)
                        }
                        ProjectHistoryAction::Switch { version_id, .. } => {
                            copy.switch_version(expected, &version_id)
                        }
                        _ => return Err(HostRequestError::Unavailable),
                    }
                    .map(|(doc, backup)| (doc, Some(backup)))
                }
            }
            .map_err(|_| HostRequestError::Failed)?;
            let receipt = if save && !record {
                None
            } else {
                let index = ndms_history::read_history(document.root())
                    .map_err(|_| HostRequestError::Failed)?;
                let id = index.head.as_deref().ok_or(HostRequestError::Failed)?;
                Some(version_summary(document.root(), &index, id)?)
            };
            retired = self.mcp.server.take();
            if save {
                if !self.adopt_saved_copy(ctx, document, backup.as_deref()) {
                    self.mcp.server = retired.take();
                    return Err(HostRequestError::Failed);
                }
            } else {
                match backup {
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    Some(backup) => self.adopt_switched_version(document, &backup, ctx),
                    _ => self.open_checked_out_version(ctx, document),
                }
            }
            Ok((
                receipt,
                self.workspace
                    .as_ref()
                    .expect("adopted workspace")
                    .session
                    .stamp(),
            ))
        });
        if let Some(server) = retired {
            server.retire_project();
        }
    }
}

#[cfg(test)]
mod tests;
