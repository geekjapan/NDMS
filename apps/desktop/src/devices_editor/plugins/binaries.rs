// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Context, Ui};
use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginDescriptor, PluginId, StagedBinary};
use ndms_session::{Command, ProjectSession, TrackId};

use super::{POLL, WORKER_TIMEOUT, worker};
use crate::devices_editor::BinarySelection;
use crate::theme;

type ScanResult = Result<(ApprovedBinary, Vec<PluginDescriptor>), String>;

#[derive(Default)]
pub(super) struct BinaryInspector {
    generation: Option<u64>,
    request: Option<BinarySelection>,
    awaiting: Option<BinarySelection>,
    candidate: Option<(BinarySelection, StagedBinary)>,
    confirmed: bool,
    approval_revision: u64,
    scanner: Option<(BinarySelection, Receiver<ScanResult>)>,
    approved: HashMap<PluginId, (PluginDescriptor, ApprovedBinary)>,
    notice: Option<(TrackId, String)>,
}

impl BinaryInspector {
    pub(super) fn take_request(&mut self) -> Option<BinarySelection> {
        let request = self.request.take()?;
        self.awaiting = Some(request);
        Some(request)
    }

    pub(super) fn set_candidate(
        &mut self,
        request: BinarySelection,
        candidate: Result<StagedBinary, String>,
        session: Option<&ProjectSession>,
    ) {
        if self.awaiting != Some(request) {
            return;
        }
        self.awaiting = None;
        if !session.is_some_and(|session| matches_selection(session, request)) {
            return;
        }
        self.confirmed = false;
        match candidate {
            Ok(candidate) if candidate.format() == request.format => {
                self.candidate = Some((request, candidate));
                self.notice = None;
            }
            Ok(_) => {
                self.candidate = None;
                self.notice = Some((
                    request.track,
                    "The selected binary has a different format.".into(),
                ));
            }
            Err(error) => {
                self.candidate = None;
                self.notice = Some((request.track, error));
            }
        }
    }

    pub(super) fn mcp_catalog(&self, generation: u64) -> Vec<ndms_mcp::ApprovedPlugin> {
        if self.generation != Some(generation) {
            return Vec::new();
        }
        self.approved
            .values()
            .filter_map(|(item, _)| {
                ndms_mcp::ApprovedPlugin::new(
                    item.id,
                    item.name.clone(),
                    item.instrument,
                    self.approval_revision,
                )
            })
            .collect()
    }

    pub(super) fn instrument(&self, id: PluginId) -> Option<bool> {
        self.approved.get(&id).map(|(info, _)| info.instrument)
    }

    pub(super) fn approved(&self, id: PluginId) -> Option<&ApprovedBinary> {
        self.approved.get(&id).map(|(_, binary)| binary)
    }

    pub(super) fn poll(&mut self, ctx: &Context, session: Option<&ProjectSession>) {
        let generation = session.map(|session| session.stamp().generation);
        if self.generation != generation {
            *self = Self {
                generation,
                ..Self::default()
            };
        }
        self.awaiting = self
            .awaiting
            .filter(|request| session.is_some_and(|session| matches_selection(session, *request)));
        if self.awaiting.is_some() {
            ctx.request_repaint_after(POLL);
        }
        self.candidate = self.candidate.take().filter(|(request, _)| {
            session.is_some_and(|session| matches_selection(session, *request))
        });
        if std::mem::take(&mut self.confirmed)
            && let Some((request, candidate)) = self.candidate.take()
        {
            match scan(candidate, request.expected) {
                Ok(receiver) => self.scanner = Some((request, receiver)),
                Err(error) => self.notice = Some((request.track, error)),
            }
        }
        if let Some((request, receiver)) = self.scanner.as_ref() {
            let request = *request;
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(POLL);
                    return;
                }
                Err(TryRecvError::Disconnected) => Err("The binary scanner stopped.".into()),
            };
            self.scanner = None;
            if !session.is_some_and(|session| matches_selection(session, request)) {
                return;
            }
            match result {
                Ok((binary, descriptors)) => {
                    self.approval_revision += 1;
                    for descriptor in descriptors {
                        self.approved
                            .insert(descriptor.id, (descriptor, binary.clone()));
                    }
                    self.notice = None;
                }
                Err(error) => self.notice = Some((request.track, error)),
            }
        }
    }

    pub(super) fn catalog(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        index: usize,
        commands: &mut Vec<Command>,
    ) {
        ui.collapsing("VST plug-ins", |ui| {
            for format in [BinaryFormat::Vst3, BinaryFormat::Vst2] {
                self.choose(ui, session, track, format, None);
            }
            self.review(ui, track, None);
            let mut found: Vec<_> = self.approved.values().collect();
            found.sort_by(|(left, _), (right, _)| left.name.cmp(&right.name));
            for (plugin, _) in found {
                if plugin.instrument {
                    let Some(row) = session.track_index(track) else {
                        continue;
                    };
                    let source = &session.document().manifest()["tracks"][row];
                    let available = source["type"] == 1
                        && (source["instrument"].is_null()
                            || source["instrument"] == serde_json::json!({"kind":-2})
                            || super::super::pristine_instrument(&source["instrument"]));
                    if ui
                        .add_enabled(
                            available,
                            egui::Button::new(format!("Use {} as instrument", plugin.name)),
                        )
                        .on_disabled_hover_text("Choose an empty instrument track first.")
                        .clicked()
                    {
                        commands.push(Command::InsertHostedInstrument {
                            track,
                            plugin_id: plugin.id,
                        });
                    }
                } else if ui.button(format!("Add {}", plugin.name)).clicked() {
                    commands.push(Command::InsertHostedPlugin {
                        track,
                        index,
                        plugin_id: plugin.id,
                    });
                }
            }
        });
    }

    pub(super) fn choose_for_device(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        id: PluginId,
    ) {
        if let Some(format) = id.binary_format() {
            self.choose(ui, session, track, format, Some(id));
            self.review(ui, track, Some(id));
        }
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        format: BinaryFormat,
        expected: Option<PluginId>,
    ) {
        let label = match format {
            BinaryFormat::Vst3 => "Choose VST3 bundle…",
            BinaryFormat::Vst2 => "Choose VST2 library…",
        };
        if ui
            .add_enabled(
                self.request.is_none() && self.awaiting.is_none() && self.scanner.is_none(),
                egui::Button::new(label),
            )
            .clicked()
        {
            self.request = Some(BinarySelection {
                stamp: session.stamp(),
                track,
                format,
                expected,
            });
            self.candidate = None;
            self.notice = None;
            ui.ctx().request_repaint();
        }
    }

    fn review(&mut self, ui: &mut Ui, track: TrackId, expected: Option<PluginId>) {
        if let Some((_, candidate)) = self
            .candidate
            .as_ref()
            .filter(|(request, _)| request.track == track && request.expected == expected)
        {
            let path = candidate.source_path().display().to_string();
            ui.label(theme::secondary(
                "Approve this exact binary before loading its code.",
            ));
            ui.add(egui::Label::new(theme::secondary(&path)).truncate())
                .on_hover_text(path);
            ui.label(theme::secondary("SHA-256"));
            let digest = candidate.digest();
            for bytes in digest.chunks(8) {
                ui.label(theme::digits(
                    bytes
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>(),
                    11.0,
                ));
            }
            if ui.button("Approve and scan").clicked() {
                self.confirmed = true;
                ui.ctx().request_repaint();
            }
            if ui.button("Discard selection").clicked() {
                self.candidate = None;
                self.confirmed = false;
            }
        }
        if self
            .awaiting
            .is_some_and(|request| request.track == track && request.expected == expected)
        {
            ui.spinner();
            ui.label(theme::secondary("Waiting for the selected binary…"));
        }
        if self
            .scanner
            .as_ref()
            .is_some_and(|(request, _)| request.track == track && request.expected == expected)
        {
            ui.spinner();
        }
        if let Some((_, error)) = self
            .notice
            .as_ref()
            .filter(|(selected, _)| *selected == track)
        {
            ui.label(egui::RichText::new(error).color(theme::WARNING));
        }
    }
}

fn matches_selection(session: &ProjectSession, request: BinarySelection) -> bool {
    session.stamp() == request.stamp && session.track_index(request.track).is_some()
}

fn scan(
    candidate: StagedBinary,
    expected: Option<PluginId>,
) -> Result<Receiver<ScanResult>, String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("ndms-approved-plugin-scan".into())
        .spawn(move || {
            let binary = candidate.approve();
            let result = worker("ndms-plugin-scan").and_then(|path| {
                let mut descriptors = ndms_plugins::scan_binary(&path, &binary, WORKER_TIMEOUT)
                    .map_err(|error| error.to_string())?;
                if let Some(id) = expected {
                    descriptors.retain(|plugin| plugin.id == id);
                }
                if descriptors.is_empty() {
                    return Err(if expected.is_some() {
                        "The selected binary does not supply the plug-in saved in this project."
                    } else {
                        "No VST plug-in was found in the selected binary."
                    }
                    .into());
                }
                Ok((binary, descriptors))
            });
            let _ = sender.send(result);
        })
        .map_err(|error| error.to_string())?;
    Ok(receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    #[test]
    fn staging_a_file_never_starts_scanning_and_stale_selection_is_discarded() {
        let scratch = tempfile::tempdir().unwrap();
        let extension = if cfg!(windows) {
            "dll"
        } else if cfg!(target_os = "linux") {
            "so"
        } else {
            "dylib"
        };
        let file = scratch
            .path()
            .join("snapshot-test")
            .with_extension(extension);
        std::fs::write(&file, b"non-executable stage test input").unwrap();

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Binary selection".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let request = BinarySelection {
            stamp: session.stamp(),
            track,
            format: BinaryFormat::Vst2,
            expected: None,
        };
        let ctx = Context::default();
        let mut inspector = BinaryInspector::default();
        inspector.poll(&ctx, Some(&session));
        inspector.request = Some(request);
        assert_eq!(inspector.take_request(), Some(request));
        assert_eq!(inspector.awaiting, Some(request));
        let candidate = StagedBinary::stage(request.format, &file).unwrap();
        inspector.set_candidate(request, Ok(candidate), Some(&session));
        inspector.poll(&ctx, Some(&session));
        assert!(inspector.candidate.is_some());
        assert!(inspector.awaiting.is_none());
        assert!(inspector.scanner.is_none());
        assert!(inspector.approved.is_empty());

        session
            .apply(
                session.stamp(),
                &[Command::RenameTrack {
                    track,
                    name: "Changed project".into(),
                }],
            )
            .unwrap();
        inspector.poll(&ctx, Some(&session));
        assert!(inspector.candidate.is_none());
        assert!(inspector.scanner.is_none());
    }
}
