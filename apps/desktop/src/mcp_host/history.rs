// SPDX-License-Identifier: AGPL-3.0-only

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

impl Reviews {
    pub(super) fn show_settings(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.share, "Share project version history");
        if self.share {
            ui.checkbox(&mut self.allow_requests, "Review project history requests");
            if ui.button("Refresh shared history").clicked() {
                self.source = None;
            }
            if self
                .source
                .as_ref()
                .is_some_and(|source| source.index.is_none())
            {
                ui.small("The history index could not be read.");
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        server: &mut McpServer,
        session: &ProjectSession,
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
        tracks_added: changes.tracks_added,
        tracks_removed: changes.tracks_removed,
        tracks_renamed: changes.tracks_renamed,
        tempo_from: changes.tempo_from,
        tempo_to: changes.tempo_to,
        meter_from: changes.meter_from,
        meter_to: changes.meter_to,
        edited: changes.edited,
        sound: changes.sound,
        mix: changes.mix,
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
        if self.modal.is_some() || self.recording.busy() || self.export.is_some() {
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
        if matches!(action, ProjectHistoryAction::Save { .. })
            && !self.settings.current.record_version_history
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        if workspace.session.is_dirty()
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
        let modal = egui::Modal::new("mcp-history-review".into()).show(ctx, |ui| {
            ui.heading("Review local MCP version request");
            ui.label(workspace.title());
            match action {
                ProjectHistoryAction::Save { note } => {
                    ui.label("Save a version in a new project bundle and continue editing there.");
                    if let Some(note) = note {
                        ui.label(note);
                    }
                }
                ProjectHistoryAction::Switch { version_id, .. } => {
                    ui.label(format!(
                        "Open version {version_id} in a new project bundle."
                    ));
                    if workspace.session.is_dirty() {
                        ui.label(
                            "This will discard your unsaved changes from the editing session.",
                        );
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
            ui.horizontal(|ui| {
                if ui.button("Decline").clicked() {
                    return Some(false);
                }
                ui.button(confirmation).clicked().then_some(true)
            })
            .inner
        });
        if modal.inner == Some(false) || modal.should_close() {
            request.finish(Err(HostRequestError::Denied), stamp);
        } else if modal.inner == Some(true) {
            let destination = match action {
                ProjectHistoryAction::Annotate { .. } => None,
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
                    if destination.is_none() {
                        request.finish(Err(HostRequestError::Denied), stamp);
                        return true;
                    }
                    destination
                }
            };
            self.apply_mcp_history(ctx, request, destination.as_deref());
        } else {
            self.mcp.host.history.pending = Some(request);
        }
        true
    }

    fn apply_mcp_history(
        &mut self,
        ctx: &Context,
        request: HostRequest,
        destination: Option<&Path>,
    ) {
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
                return Ok((receipt, stamp));
            }

            let destination = destination.ok_or(HostRequestError::Denied)?;
            let pinned = ndms_history::ReviewedHistory {
                index: expected,
                #[cfg(unix)]
                identity: reviewed.identity.ok_or(HostRequestError::StaleHistory)?,
            };
            let save = matches!(action, ProjectHistoryAction::Save { .. });
            let document = match action {
                ProjectHistoryAction::Save { .. }
                    if !self.settings.current.record_version_history =>
                {
                    return Err(HostRequestError::Unavailable);
                }
                ProjectHistoryAction::Save { note } => ndms_history::save_version_pinned(
                    workspace.session.document(),
                    destination,
                    note.as_deref(),
                    Some(pinned),
                ),
                ProjectHistoryAction::Switch {
                    version_id,
                    discard_unsaved,
                } => {
                    if workspace.session.is_dirty() && !discard_unsaved {
                        return Err(HostRequestError::UnsavedChanges);
                    }
                    ndms_history::checkout_version_pinned(
                        path,
                        &version_id,
                        destination,
                        Some(pinned),
                    )
                }
                ProjectHistoryAction::Annotate { .. } => unreachable!(),
            }
            .map_err(|_| HostRequestError::Failed)?;
            let index = ndms_history::read_history(document.root())
                .map_err(|_| HostRequestError::Failed)?;
            let id = index.head.as_deref().ok_or(HostRequestError::Failed)?;
            let receipt = version_summary(document.root(), &index, id)?;
            retired = self.mcp.server.take();
            if save {
                if !self.adopt_saved_copy(ctx, document, None) {
                    self.mcp.server = retired.take();
                    return Err(HostRequestError::Failed);
                }
            } else {
                self.open_checked_out_version(ctx, document);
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
