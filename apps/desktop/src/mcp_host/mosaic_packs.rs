// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Context};
use ndms_mcp::{
    HostAction, HostRequest, HostRequestError, McpServer, MosaicPackAction, MosaicPresetSelection,
    PreparedMosaicPreset, prepare_mosaic_factory,
};
use ndms_session::{MosaicSample, ProjectSession, Stamp};

mod directory;
pub(crate) mod generated;

pub(crate) mod installed;

mod library;

#[cfg(test)]
mod http_tests;

use directory::Directory;
use library::{Entry, Scan};

type WorkResult = std::io::Result<Vec<Entry>>;

enum Finished {
    Index(WorkResult),
    Scan(HostRequest, std::io::Result<Scan>),
    Load(PreparedMosaicPreset),
}

#[derive(Default)]
pub(super) struct Reviews {
    samples: Option<Arc<Directory>>,
    presets: Option<Arc<Directory>>,
    entries: Vec<Entry>,
    generation: Option<u64>,
    revision: u64,
    share: bool,
    packs_changed: bool,
    pending: Option<HostRequest>,
    work: Option<mpsc::Receiver<Finished>>,
    message: Option<&'static str>,
}

impl Reviews {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        if ui
            .checkbox(&mut self.share, "Share Mosaic presets with MCP")
            .changed()
            && !self.share
        {
            self.cancel();
        }
        ui.horizontal(|ui| {
            if ui.button(loc("Choose Mosaic Samples folder…")).clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_title("Select the Samples or NDMS catalog folder")
                    .pick_folder()
            {
                match Directory::open(&path) {
                    Ok(root) => {
                        self.cancel();
                        self.bump();
                        self.samples = Some(Arc::new(root));
                    }
                    Err(_) => {
                        self.message = Some("Could not open the selected Samples folder safely.")
                    }
                }
            }
            if self.samples.is_some() && ui.button(loc("Clear Samples folder")).clicked() {
                self.cancel();
                self.bump();
                self.samples = None;
            }
        });
        ui.horizontal(|ui| {
            if ui.button(loc("Choose Mosaic Packs folder…")).clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_title("Select the Mosaic Packs preset folder")
                    .pick_folder()
            {
                match Directory::open(&path) {
                    Ok(root) => {
                        self.cancel();
                        self.entries.clear();
                        self.bump();
                        self.presets = Some(Arc::new(root));
                        self.refresh(ui.ctx());
                    }
                    Err(_) => {
                        self.message =
                            Some("Could not open the selected Mosaic Packs folder safely.")
                    }
                }
            }
            if self.presets.is_some() && ui.button(loc("Clear Mosaic Packs folder")).clicked() {
                self.cancel();
                self.entries.clear();
                self.bump();
                self.presets = None;
            }
        });
        if self.presets.is_some() {
            ui.add_enabled_ui(self.work.is_none() && self.pending.is_none(), |ui| {
                if ui.button(loc("Refresh Mosaic preset list")).clicked() {
                    self.refresh(ui.ctx());
                }
            });
        }
        if let Some(message) = self.message {
            ui.label(message);
        }
    }

    fn bump(&mut self) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("Mosaic publication exhausted");
        self.message = None;
    }

    fn cancel(&mut self) {
        self.pending = None;
        self.work = None;
    }

    pub(super) fn presets_path(&self) -> Option<&std::path::Path> {
        self.presets.as_deref().map(Directory::path)
    }

    pub(super) fn take_packs_changed(&mut self) -> bool {
        std::mem::take(&mut self.packs_changed)
    }

    fn refresh(&mut self, ctx: &Context) {
        let Some(root) = self.presets.clone() else {
            return;
        };
        self.packs_changed = true;
        let ctx = ctx.clone();
        self.launch(move || {
            let entries = library::list(&root);
            ctx.request_repaint();
            Some(Finished::Index(entries))
        });
    }

    pub(super) fn sync(&mut self, server: &mut McpServer, stamp: Stamp) -> std::io::Result<()> {
        if self
            .generation
            .replace(stamp.generation)
            .is_some_and(|old| old != stamp.generation)
        {
            self.share = false;
            self.cancel();
        }
        let rows: Vec<_> = self.entries.iter().map(|entry| entry.row.clone()).collect();
        let allow_scan = self.samples.is_some() && self.presets.is_some();
        server
            .set_mosaic_preset_publication(self.share.then_some((self.revision, &rows)), allow_scan)
    }

    pub(super) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        if !self.share || self.pending.is_some() || self.work.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.pending = Some(request);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        busy: bool,
    ) -> (bool, bool) {
        let stamp = session.stamp();
        if let Some(work) = self.work.take() {
            match work.try_recv() {
                Ok(Finished::Index(Ok(entries))) => {
                    self.entries = entries;
                    self.bump();
                }
                Ok(Finished::Index(Err(_))) => {
                    self.entries.clear();
                    self.bump();
                    self.message = Some("The selected Mosaic preset list could not be read.");
                }
                Ok(Finished::Scan(request, Ok(scan))) if self.share && !busy => {
                    if let Some(root) = self.presets.clone() {
                        self.packs_changed = true;
                        request.commit_mosaic_scan(stamp, || {
                            let result = scan.commit(&root);
                            let entries = library::list(&root);
                            self.bump();
                            self.entries.clear();
                            self.entries = entries?;
                            Ok((
                                result?,
                                self.revision,
                                self.entries.iter().map(|entry| entry.row.clone()).collect(),
                            ))
                        });
                    } else {
                        request.finish(Err(HostRequestError::Disconnected), stamp);
                    }
                    return (true, false);
                }
                Ok(Finished::Scan(request, result)) => {
                    let error = if result.is_err() {
                        HostRequestError::Failed
                    } else {
                        HostRequestError::Disconnected
                    };
                    request.finish(Err(error), stamp);
                }
                Ok(Finished::Load(edit)) if self.share && !busy => {
                    let changed = edit.commit(session).is_ok_and(|after| after != stamp);
                    return (true, changed);
                }
                Ok(Finished::Load(_)) | Err(mpsc::TryRecvError::Disconnected) => {}
                Err(mpsc::TryRecvError::Empty) => {
                    self.work = Some(work);
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            return (false, false);
        }
        let Some(request) = self.pending.take() else {
            return (false, false);
        };
        if !self.share || busy || request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return (true, false);
        }
        let HostAction::MosaicPack(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        enum Decision {
            Allow,
            Locate,
            Decline,
        }

        let can_locate = matches!(
            action,
            MosaicPackAction::Load {
                preset: MosaicPresetSelection::Library(_),
                ..
            }
        );
        let response = egui::Modal::new("mcp-mosaic-packs".into()).show(ctx, |ui| {
            ui.set_width(395.0);
            match action {
                MosaicPackAction::Scan => {
                    ui.heading(loc("Scan sample packs for Mosaic presets?"));
                    ui.label(loc("Read the installed packs in the selected Samples folder and write new presets in the selected Mosaic Packs folder."));
                }
                MosaicPackAction::Load { row, track, chain, .. } => {
                    ui.heading(loc("Load a Mosaic preset for MCP?"));
                    ui.label(format!("{} · {}", row.name, row.folder));
                    ui.label(destination(session, *track, *chain));
                }
            }
            if can_locate {
                ui.label(loc("To substitute samples for this load, choose a folder with matching WAV files."));
            }
            ui.horizontal(|ui| {
                if ui.button(loc("Allow")).clicked() {
                    Some(Decision::Allow)
                } else if can_locate && ui.button(loc("Locate samples and load…")).clicked() {
                    Some(Decision::Locate)
                } else if ui.button(loc("Decline")).clicked() {
                    Some(Decision::Decline)
                } else {
                    None
                }
            }).inner
        });
        match response.inner {
            Some(Decision::Allow) => self.approve(ctx, request, session, None),
            Some(Decision::Locate) => {
                let path = crate::chooser::FileDialog::new()
                    .set_title("Select replacement samples for this load")
                    .pick_folder();
                match path {
                    _ if request.is_cancelled() => {
                        request.finish(Err(HostRequestError::Disconnected), stamp);
                    }
                    Some(path) => match Directory::open(&path) {
                        Ok(folder) => self.approve(ctx, request, session, Some(folder)),
                        Err(_) => {
                            self.message =
                                Some("Could not open the replacement samples folder safely.");
                            request.finish(Err(HostRequestError::Failed), stamp);
                        }
                    },
                    None => self.pending = Some(request),
                }
            }
            Some(Decision::Decline) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        (true, false)
    }

    fn approve(
        &mut self,
        ctx: &Context,
        request: HostRequest,
        session: &ProjectSession,
        replacement: Option<Directory>,
    ) {
        let stamp = session.stamp();
        let HostAction::MosaicPack(action) = request.action() else {
            return;
        };
        let ctx = ctx.clone();
        match action {
            MosaicPackAction::Scan => {
                let (Some(samples), Some(presets)) = (self.samples.clone(), self.presets.clone())
                else {
                    request.finish(Err(HostRequestError::Unavailable), stamp);
                    return;
                };
                self.launch(move || {
                    let result = Scan::generate(&samples, &presets, || request.is_cancelled());
                    ctx.request_repaint();
                    Some(Finished::Scan(request, result))
                });
            }
            MosaicPackAction::Load { preset, row, .. } => {
                let (source, factory) = match preset {
                    MosaicPresetSelection::Factory(index) => (None, Some(*index)),
                    MosaicPresetSelection::Library(index) => {
                        let Some(entry) =
                            self.entries.get(*index).filter(|entry| &entry.row == row)
                        else {
                            request.finish(Err(HostRequestError::Disconnected), stamp);
                            return;
                        };
                        (Some(entry.preset.clone()), None)
                    }
                };
                let Ok(work) = request.prepare_mosaic_preset_at(session) else {
                    return;
                };
                let samples = self.samples.clone();
                self.launch(move || {
                    let prepared = if let Some(preset) = source {
                        preset.plan().ok().and_then(|plan| {
                            let cancelled = || work.is_cancelled();
                            let sources = match &replacement {
                                Some(folder) => {
                                    library::prepare_relocated_audio(folder, &plan, cancelled)
                                }
                                None => {
                                    library::prepare_audio(samples.as_deref(), &plan, cancelled)
                                }
                            }
                            .ok()?;
                            let (plan, sources) = plan.with_readable(sources);
                            Some((
                                plan,
                                sources.into_iter().map(Into::into).collect::<Vec<_>>(),
                            ))
                        })
                    } else {
                        factory.and_then(|index| {
                            let (plan, sources) =
                                prepare_mosaic_factory(index, || work.is_cancelled()).ok()?;
                            Some((plan, sources.into_iter().map(MosaicSample::from).collect()))
                        })
                    };
                    let result = if let Some((plan, sources)) = prepared {
                        work.prepare(plan, sources).ok().map(Finished::Load)
                    } else {
                        work.reject(HostRequestError::Failed);
                        None
                    };
                    ctx.request_repaint();
                    result
                });
            }
        }
    }

    fn launch(&mut self, work: impl FnOnce() -> Option<Finished> + Send + 'static) {
        let (send, receive) = mpsc::channel();
        if std::thread::Builder::new()
            .name("ndms-mosaic-packs".into())
            .spawn(move || {
                if let Some(result) = work() {
                    let _ = send.send(result);
                }
            })
            .is_ok()
        {
            self.work = Some(receive);
        } else {
            self.message = Some("Could not start Mosaic preset preparation.");
        }
    }
}

fn destination(
    session: &ProjectSession,
    track: Option<ndms_session::TrackId>,
    chain: Option<usize>,
) -> String {
    let name = track
        .and_then(|track| session.track_index(track))
        .map(|index| &session.document().manifest()["tracks"][index]);
    let name = name
        .filter(|track| chain.is_some() || track["instrument"]["kind"] == 17)
        .and_then(|track| track["name"].as_str());
    match (name, chain) {
        (Some(name), Some(chain)) => {
            format!("{name} · Instrument Rack chain {}", chain.saturating_add(1))
        }
        (None, Some(chain)) => format!("Instrument Rack chain {}", chain.saturating_add(1)),
        (Some(name), None) => format!("Replace Mosaic preset on {name}"),
        _ => "New Mosaic track".into(),
    }
}
