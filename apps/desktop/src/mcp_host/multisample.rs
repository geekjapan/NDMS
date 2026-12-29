// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;

use eframe::egui::{self, Context};
use ndms_mcp::{
    HostAction, HostRequest, HostRequestError, MultisampleFile, MultisampleSource,
    PreparedMultisample,
};
use ndms_session::ProjectSession;

use super::samples::{Sample, Shared};

#[cfg(unix)]
use super::mosaic_packs::{
    self,
    generated::{Destination, GeneratedWrite},
};

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<HostRequest>,
    staging: Option<Staging>,
}

struct Staging {
    references: Vec<String>,
    #[cfg(unix)]
    destination: Option<Destination>,
    result: mpsc::Receiver<Staged>,
}

struct Staged {
    edit: PreparedMultisample,
    #[cfg(unix)]
    files: Option<GeneratedWrite>,
}

impl Reviews {
    pub(super) fn submit(&mut self, request: HostRequest, session: &ProjectSession) {
        if self.pending.is_some() || self.staging.is_some() {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
        } else {
            self.pending = Some(request);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        shared: Shared<'_>,
        session: &mut ProjectSession,
        recording_busy: bool,
        #[cfg(unix)] library: &mut mosaic_packs::Reviews,
    ) -> (bool, bool) {
        let stamp = session.stamp();
        let authorized = |references: &[String]| {
            !recording_busy && references.iter().all(|reference| shared.has(reference))
        };
        if let Some(job) = self.staging.take() {
            let allowed = authorized(&job.references);
            #[cfg(unix)]
            let allowed = allowed
                && job
                    .destination
                    .as_ref()
                    .is_none_or(|destination| destination.still_approved(library));
            return match job.result.try_recv() {
                Ok(staged) if allowed => {
                    #[cfg(unix)]
                    if let Some(files) = staged.files {
                        let result = staged.edit.commit_with_presets(session, || files.publish());
                        if result.is_ok() {
                            library.refresh_generated(ctx);
                        }
                        return (true, result.is_ok_and(|new_stamp| new_stamp != stamp));
                    }
                    let result = staged.edit.commit(session);
                    (true, result.is_ok_and(|new_stamp| new_stamp != stamp))
                }
                Ok(staged) => {
                    staged.edit.reject(HostRequestError::Disconnected);
                    (true, false)
                }
                Err(mpsc::TryRecvError::Empty) if allowed => {
                    self.staging = Some(job);
                    (true, false)
                }
                Err(_) => (true, false),
            };
        }
        let Some(request) = self.pending.take() else {
            return (false, false);
        };
        let HostAction::Multisample(spec) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        if request.is_cancelled()
            || request.expected_stamp() != stamp
            || !authorized(&spec.references)
        {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return (true, false);
        }
        #[cfg(not(unix))]
        if spec.save_presets {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        }
        #[cfg(unix)]
        let destination = if spec.save_presets {
            let Some(destination) = library.save_destination() else {
                request.finish(Err(HostRequestError::Unavailable), stamp);
                return (true, false);
            };
            Some(destination)
        } else {
            None
        };
        // Either every reference is a decoded candidate, or every one is a file of a folder.
        let mut sources = Vec::new();
        let mut files = Vec::new();
        for reference in &spec.references {
            match shared.find(reference) {
                Some(Sample::Decoded(source)) => sources.push(MultisampleSource {
                    reference: reference.clone(),
                    name: source.name.clone(),
                    audio: source.audio.clone(),
                    channels: source.channels,
                }),
                Some(Sample::File(file)) => files.push(MultisampleFile {
                    reference: reference.clone(),
                    name: file.name().to_owned(),
                    open: Box::new(move || file.open()),
                }),
                None => {
                    request.finish(Err(HostRequestError::Unavailable), stamp);
                    return (true, false);
                }
            }
        }
        let response = egui::Modal::new("mcp-multisample-approval".into()).show(ctx, |ui| {
            ui.set_width(420.);
            ui.heading("Share a multisample mapping with the local MCP client?");
            ui.label("The report includes the file names shown below and the estimated notes.");
            if !spec.dry_run {
                if let Some(track) = spec.track {
                    let name = session
                        .track_index(track)
                        .and_then(|index| {
                            session.document().manifest()["tracks"][index]["name"].as_str()
                        })
                        .unwrap_or("Unknown track");
                    ui.label(format!("Replace the Mosaic program on {name}."));
                } else {
                    ui.label("Add a Mosaic track to the current project.");
                }
            }
            #[cfg(unix)]
            if let Some(destination) = &destination {
                ui.label("Save presets and copies of their samples in new library folders.");
                ui.label(format!(
                    "Samples · {}",
                    destination.samples_path().display()
                ));
                ui.label(format!(
                    "Mosaic Packs · {}",
                    destination.presets_path().display()
                ));
                ui.small("Project undo restores the track and keeps the saved library files.");
            }
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    let names = sources.iter().map(|source| &source.name);
                    for name in names.chain(files.iter().map(|file| &file.name)) {
                        ui.label(name);
                    }
                });
            ui.horizontal(|ui| {
                let approval = if spec.save_presets {
                    "Approve mapping and save presets"
                } else {
                    "Approve mapping"
                };
                if ui.button(approval).clicked() {
                    Some(true)
                } else if ui.button("Decline").clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        match response.inner {
            Some(true) => {
                let references = spec.references.clone();
                if let Ok(work) = request.prepare_multisample(session) {
                    let (sender, result) = mpsc::channel();
                    let ctx = ctx.clone();
                    #[cfg(unix)]
                    let approved_destination = destination.clone();
                    if std::thread::Builder::new()
                        .name("ndms-mcp-multisample".into())
                        .spawn(move || {
                            let edit = if files.is_empty() {
                                work.prepare(sources)
                            } else {
                                work.prepare_files(files)
                            };
                            if let Ok(edit) = edit {
                                #[cfg(unix)]
                                let files = approved_destination
                                    .map(|destination| {
                                        GeneratedWrite::stage(
                                            destination,
                                            edit.generated_presets(),
                                            || edit.is_cancelled(),
                                        )
                                    })
                                    .transpose();
                                #[cfg(unix)]
                                let Ok(files) = files else {
                                    edit.reject(HostRequestError::Failed);
                                    ctx.request_repaint();
                                    return;
                                };
                                let _ = sender.send(Staged {
                                    edit,
                                    #[cfg(unix)]
                                    files,
                                });
                            }
                            ctx.request_repaint();
                        })
                        .is_ok()
                    {
                        self.staging = Some(Staging {
                            references,
                            #[cfg(unix)]
                            destination,
                            result,
                        });
                    }
                }
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        (true, false)
    }
}
