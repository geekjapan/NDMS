// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    collections::BTreeSet,
    io,
    sync::{Arc, Mutex, mpsc},
};

use eframe::egui::{self, Context, Id, Ui};
use ndms_catalog::{Cancellation, Catalog, Error, Installed, Key, Kind, Package, Progress, Store};
use ndms_mcp::{
    DownloadCatalog, DownloadEntry, DownloadOperation, DownloadRequest, DownloadResult,
    DownloadSource, DownloadStatus, HostAction, HostOutcome, HostRequest, HostRequestError,
    McpServer, SkillSource,
};
use ndms_session::Stamp;

use super::{Downloads, checkbox, included_skill, show_package};

#[derive(Default)]
pub(super) struct Sharing {
    sources: BTreeSet<DownloadSource>,
    install: bool,
    remove: bool,
    stamp: Option<Stamp>,
    published: bool,
    review: Option<Review>,
    worker: Option<Worker>,
}

struct Review {
    request: HostRequest,
    operation: DownloadOperation,
    items: Vec<Item>,
    chosen: BTreeSet<Key>,
}

struct Item {
    key: Key,
    installed: Option<Installed>,
    package: Option<Package>,
}

struct Worker {
    request: Arc<Mutex<Option<HostRequest>>>,
    result: mpsc::Receiver<Result<Completion, Error>>,
    cancel: Cancellation,
    progress: Arc<Mutex<Option<Progress>>>,
}

struct Completion {
    installed: Vec<Installed>,
    receipts: Vec<DownloadResult>,
}

fn scope(source: DownloadSource) -> (&'static str, &'static str, Kind) {
    match source {
        DownloadSource::Skills => ("skills", "Skills", Kind::Skill),
        DownloadSource::Packs => ("library", "Sample packs", Kind::SamplePack),
        DownloadSource::Plugins => ("plugins", "Plug-ins", Kind::Plugin),
    }
}

impl Downloads {
    pub(crate) fn mcp_sharing(&mut self, ui: &mut Ui, server: &mut McpServer) {
        let old_sources = self.mcp.sources.clone();
        let old_install = self.mcp.install;
        let old_remove = self.mcp.remove;
        ui.label(loc("MCP downloads"));
        ui.horizontal_wrapped(|ui| {
            for source in [
                DownloadSource::Skills,
                DownloadSource::Packs,
                DownloadSource::Plugins,
            ] {
                let (toolset, label, _) = scope(source);
                let mut checked = self.mcp.sources.contains(&source);
                if ui
                    .add_enabled(
                        server.has_toolset(toolset),
                        egui::Checkbox::new(&mut checked, label),
                    )
                    .changed()
                {
                    if checked {
                        self.mcp.sources.insert(source);
                    } else {
                        self.mcp.sources.remove(&source);
                    }
                }
            }
        });
        if self.mcp.sources.contains(&DownloadSource::Skills) {
            ui.small(loc("Shares the catalog listing and verified reference text from the Nota skill registry."));
        }
        let local = self.catalog.as_ref().is_some_and(local_catalog);
        let any = !self.mcp.sources.is_empty() && self.store.is_some();
        if !any {
            self.mcp.remove = false;
        }
        if !any || !local {
            self.mcp.install = false;
        }
        ui.add_enabled(
            any && local,
            egui::Checkbox::new(&mut self.mcp.install, "Review install and update requests"),
        );
        ui.add_enabled(
            any,
            egui::Checkbox::new(&mut self.mcp.remove, "Review removal requests"),
        );
        if any && !local {
            ui.label(loc(
                "Select a catalog file in Downloads to review install requests.",
            ));
        }
        if old_sources != self.mcp.sources
            || old_install != self.mcp.install
            || old_remove != self.mcp.remove
        {
            self.revoke_mcp_request();
            self.mcp.published = false;
            // Withdraw the existing publication before the next sync can expose changed scopes.
            server.set_download_request_permissions(false, false);
            server.set_download_catalog(None);
            server.set_skill_source(None);
        }
    }

    pub(crate) fn sync_mcp(&mut self, server: &mut McpServer, stamp: Stamp) -> io::Result<()> {
        if self
            .mcp
            .stamp
            .is_some_and(|prior| prior.generation != stamp.generation)
        {
            self.clear_mcp();
        }
        self.mcp.stamp = Some(stamp);
        if self.mcp.published {
            return Ok(());
        }
        let sources: Vec<_> = self
            .mcp
            .sources
            .iter()
            .copied()
            .filter(|source| server.has_toolset(scope(*source).0))
            .collect();
        server.set_skill_source(None);
        let installed = &self.installed;
        let local = self.catalog.as_ref().is_some_and(local_catalog);
        let mut entries = Vec::new();
        for source in &sources {
            let kind = scope(*source).2;
            if let Some(catalog) = &self.catalog {
                for package in catalog
                    .packages()
                    .iter()
                    .filter(|package| package.key.kind == kind)
                {
                    let prior = installed.iter().find(|prior| prior.key == package.key);
                    entries.push(DownloadEntry {
                        source: *source,
                        id: package.key.id.clone(),
                        name: public_name(&package.name, &package.key.id),
                        version: package.version.clone(),
                        installed_version: prior.map(|prior| prior.version.clone()),
                        available: local
                            && package.unavailable_reason().is_none()
                            && prior.map_or_else(
                                || !included_skill(package),
                                |prior| catalog.can_update(package, prior),
                            ),
                    });
                }
            }
            for item in installed.iter().filter(|item| item.key.kind == kind) {
                if !entries
                    .iter()
                    .any(|entry| entry.source == *source && entry.id == item.key.id)
                {
                    entries.push(DownloadEntry {
                        source: *source,
                        id: item.key.id.clone(),
                        name: public_name(&item.name, &item.key.id),
                        version: item.version.clone(),
                        installed_version: Some(item.version.clone()),
                        available: false,
                    });
                }
            }
        }
        let has_installable = entries.iter().any(|entry| entry.available);
        let has_installed = entries.iter().any(|entry| {
            entry.source != DownloadSource::Plugins && entry.installed_version.is_some()
        });
        let catalog = if sources.is_empty() || entries.is_empty() {
            None
        } else {
            match DownloadCatalog::new(entries, false) {
                Ok(catalog) => Some(catalog),
                Err(error) => {
                    server.set_download_request_permissions(false, false);
                    server.set_download_catalog(None);
                    return Err(error);
                }
            }
        };
        let install =
            self.mcp.install && has_installable && catalog.is_some() && self.store.is_some();
        let remove = self.mcp.remove && has_installed && catalog.is_some() && self.store.is_some();
        server.set_download_catalog(catalog);
        if sources.contains(&DownloadSource::Skills)
            && let Some(store) = self.store.clone()
        {
            server.set_skill_source(Some(SkillSource::new(move || {
                super::official_skills(&store)
            })));
        }
        server.set_download_request_permissions(install, remove);
        self.mcp.published = true;
        Ok(())
    }

    pub(crate) fn clear_mcp(&mut self) {
        self.revoke_mcp_request();
        self.mcp.sources.clear();
        self.mcp.install = false;
        self.mcp.remove = false;
        self.mcp.stamp = None;
        self.mcp.published = false;
    }

    fn revoke_mcp_request(&mut self) {
        if let Some(review) = self.mcp.review.take() {
            let stamp = review.request.expected_stamp();
            review
                .request
                .finish(Err(HostRequestError::Disconnected), stamp);
        }
        if let Some(worker) = &self.mcp.worker {
            worker.cancel.cancel();
        }
    }

    pub(crate) fn submit_mcp(&mut self, request: HostRequest, stamp: Stamp, ctx: &Context) {
        let HostAction::Downloads(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        if request.expected_stamp() != stamp || request.is_cancelled() {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        if self.mcp.review.is_some()
            || self.mcp.worker.is_some()
            || self.active.is_some()
            || self.confirmation.is_some()
            || self.store.is_none()
            || !self.mcp.sources.contains(&action.source)
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let eligible = match action.operation {
            DownloadOperation::Install { .. } => {
                self.mcp.install && self.catalog.as_ref().is_some_and(local_catalog)
            }
            DownloadOperation::Remove => self.mcp.remove,
        };
        if !eligible {
            request.finish(Err(HostRequestError::Denied), stamp);
            return;
        }
        let operation = action.operation;
        let items = self.review_items(action);
        let Some(items) = items else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        self.mcp.review = Some(Review {
            request,
            operation,
            items,
            chosen: BTreeSet::new(),
        });
        ctx.request_repaint();
    }

    fn review_items(&self, action: &DownloadRequest) -> Option<Vec<Item>> {
        let kind = scope(action.source).2;
        if kind == Kind::Plugin {
            return None;
        }
        action
            .ids
            .iter()
            .map(|id| {
                let key = Key {
                    kind,
                    id: id.clone(),
                };
                let installed = self.installed.iter().find(|row| row.key == key).cloned();
                let package = match action.operation {
                    DownloadOperation::Install { update } => {
                        let catalog = self.catalog.as_ref()?;
                        let package = catalog
                            .packages()
                            .iter()
                            .find(|package| package.key == key)?;
                        if package.unavailable_reason().is_some()
                            || (installed.is_none() && included_skill(package))
                            || installed.as_ref().is_some_and(|prior| {
                                (!update && kind == Kind::Skill)
                                    || !catalog.can_update(package, prior)
                            })
                        {
                            return None;
                        }
                        Some(package.clone())
                    }
                    DownloadOperation::Remove if installed.is_some() => None,
                    DownloadOperation::Remove => return None,
                };
                Some(Item {
                    key,
                    installed,
                    package,
                })
            })
            .collect()
    }

    pub(crate) fn show_mcp_confirmation(&mut self, ctx: &Context, stamp: Stamp) -> bool {
        self.poll_mcp_worker(stamp);
        if self.mcp.review.as_ref().is_some_and(|review| {
            review.request.expected_stamp() != stamp || review.request.is_cancelled()
        }) {
            self.revoke_mcp_request();
        }
        if let Some(review) = &mut self.mcp.review {
            let removing = review.operation == DownloadOperation::Remove;
            let modal = egui::Modal::new(Id::new("mcp-download-confirmation")).show(ctx, |ui| {
                ui.heading(if removing {
                    "MCP removal request"
                } else {
                    "MCP install request"
                });
                ui.label(loc("Select the packages you want to approve."));
                egui::ScrollArea::vertical()
                    .max_height(330.)
                    .show(ui, |ui| {
                        for item in &review.items {
                            ui.push_id((&item.key.id, item.key.kind.label()), |ui| {
                                ui.horizontal(|ui| {
                                    let name = item
                                        .package
                                        .as_ref()
                                        .map(|package| package.name.as_str())
                                        .or_else(|| {
                                            item.installed.as_ref().map(|row| row.name.as_str())
                                        })
                                        .unwrap_or(&item.key.id);
                                    checkbox(ui, &mut review.chosen, &item.key, true, name);
                                    ui.label(name);
                                });
                                if let Some(package) = &item.package {
                                    show_package(ui, package);
                                }
                                if let Some(installed) = &item.installed {
                                    already_installed(ui, installed);
                                }
                                ui.separator();
                            });
                        }
                    });
                ui.horizontal(|ui| {
                    let count = review.chosen.len();
                    let label = if removing {
                        format!("Remove selected ({count})")
                    } else {
                        format!("Install selected ({count})")
                    };
                    let button = egui::Button::new(label);
                    let button = if removing {
                        // InstallApprovalPrompt.cs:58, NotaTheme.axaml:446.
                        button.fill(crate::theme::role("WellTrack"))
                    } else {
                        button
                    };
                    let accept = ui.add_enabled(count > 0, button).clicked();
                    let decline = ui.button(loc("Decline")).clicked();
                    (accept, decline)
                })
                .inner
            });
            if modal.inner.0 {
                self.approve_mcp(ctx, stamp);
            } else if (modal.inner.1 || modal.should_close())
                && let Some(review) = self.mcp.review.take()
            {
                review.request.finish(Err(HostRequestError::Denied), stamp);
            }
            return true;
        }
        if let Some(worker) = &self.mcp.worker {
            egui::Window::new(loc("MCP package operation"))
                .id(Id::new("mcp-download-progress"))
                .collapsible(false)
                .show(ctx, |ui| {
                    if let Some(progress) = worker
                        .progress
                        .lock()
                        .ok()
                        .and_then(|progress| progress.clone())
                    {
                        let fraction =
                            (progress.received as f64 / progress.expected.max(1) as f64) as f32;
                        ui.add(egui::ProgressBar::new(fraction).text(progress.package));
                    } else {
                        ui.spinner();
                    }
                    if ui.button(loc("Cancel operation")).clicked() {
                        worker.cancel.cancel();
                    }
                });
        }
        false
    }

    fn approve_mcp(&mut self, ctx: &Context, stamp: Stamp) {
        let Some(review) = self.mcp.review.take() else {
            return;
        };
        if review.request.expected_stamp() != stamp || review.request.is_cancelled() {
            review
                .request
                .finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let Some(store) = self.store.clone() else {
            review
                .request
                .finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        if review.chosen.is_empty() || self.mcp.worker.is_some() || self.active.is_some() {
            review
                .request
                .finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let (send, result) = mpsc::sync_channel(1);
        let request = Arc::new(Mutex::new(Some(review.request)));
        let guard = request.clone();
        let cancel = Cancellation::with_guard(move || {
            guard
                .lock()
                .ok()
                .and_then(|request| request.as_ref().map(|request| !request.is_cancelled()))
                .unwrap_or(false)
        });
        let progress = Arc::new(Mutex::new(None));
        let worker_progress = progress.clone();
        let worker_cancel = cancel.clone();
        let catalog = self.catalog.clone();
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("ndms-mcp-downloads".into())
            .spawn(move || {
                let outcome = apply_approved(
                    &store,
                    catalog.as_ref(),
                    review.operation,
                    &review.items,
                    &review.chosen,
                    &worker_cancel,
                    |value| {
                        if let Ok(mut progress) = worker_progress.lock() {
                            *progress = Some(value);
                        }
                        ctx.request_repaint();
                    },
                );
                let _ = send.send(outcome);
                ctx.request_repaint();
            });
        if worker.is_ok() {
            self.mcp.worker = Some(Worker {
                request,
                result,
                cancel,
                progress,
            });
        } else if let Some(request) = take_request(&request) {
            request.finish(Err(HostRequestError::Failed), stamp);
        }
    }

    fn poll_mcp_worker(&mut self, stamp: Stamp) {
        let Some(worker) = &self.mcp.worker else {
            return;
        };
        let stale = worker.request.lock().ok().is_none_or(|request| {
            request
                .as_ref()
                .is_none_or(|request| request.expected_stamp() != stamp || request.is_cancelled())
        });
        if stale {
            worker.cancel.cancel();
        }
        let outcome = match worker.result.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Error::Invalid("MCP package operation stopped"))
            }
        };
        let request = take_request(&worker.request);
        self.mcp.worker = None;
        let receipt = match outcome {
            Ok(completion) => {
                self.set_installed(completion.installed);
                self.mcp.published = false;
                self.notice = Some(Ok("MCP package operation complete.".into()));
                Ok(HostOutcome::Downloads(completion.receipts))
            }
            Err(Error::Cancelled) => Err(if stale {
                HostRequestError::Disconnected
            } else {
                HostRequestError::Denied
            }),
            Err(error) => {
                self.notice = Some(Err(error.to_string()));
                Err(HostRequestError::Failed)
            }
        };
        if let Some(request) = request {
            request.finish(receipt, stamp);
        }
    }
}

fn already_installed(ui: &mut Ui, installed: &Installed) {
    ui.label(format!(
        "Installed: {} · {}",
        installed.version, installed.author
    ));
    ui.label(format!("License: {}", installed.license));
    ui.label(format!("SHA-256 {}", installed.sha256));
}

fn take_request(slot: &Mutex<Option<HostRequest>>) -> Option<HostRequest> {
    slot.lock().ok()?.take()
}

fn local_catalog(catalog: &Catalog) -> bool {
    catalog.source().is_file()
}

fn public_name(name: &str, fallback: &str) -> String {
    let name = name.trim();
    if name.starts_with('.')
        || name.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
    {
        return fallback.into();
    }
    let mut clean = String::new();
    for ch in name.chars() {
        if clean.len() + ch.len_utf8() > 160 {
            break;
        }
        clean.push(ch);
    }
    if clean.is_empty() {
        fallback.into()
    } else {
        clean
    }
}

fn apply_approved(
    store: &Store,
    catalog: Option<&Catalog>,
    operation: DownloadOperation,
    items: &[Item],
    chosen: &BTreeSet<Key>,
    cancel: &Cancellation,
    progress: impl FnMut(Progress),
) -> Result<Completion, Error> {
    cancel.check()?;
    let selected: Vec<_> = items
        .iter()
        .filter(|item| chosen.contains(&item.key))
        .map(|item| item.key.clone())
        .collect();
    let plan = match operation {
        DownloadOperation::Install { .. } => {
            let catalog = catalog
                .filter(|catalog| local_catalog(catalog))
                .ok_or(Error::Unavailable)?;
            store.plan_install(catalog, &selected)?
        }
        DownloadOperation::Remove => store.plan_remove(&selected)?,
    };
    for item in items.iter().filter(|item| chosen.contains(&item.key)) {
        let current = plan
            .prior_installations()
            .iter()
            .find(|current| current.key == item.key);
        if current != item.installed.as_ref() {
            return Err(Error::Changed);
        }
    }
    let authorization = plan.confirmation();
    let installed = store.apply(plan, authorization, cancel, progress)?;
    let receipts = items
        .iter()
        .map(|item| {
            let status = if !chosen.contains(&item.key) {
                DownloadStatus::Skipped
            } else {
                match operation {
                    DownloadOperation::Remove => DownloadStatus::Removed,
                    DownloadOperation::Install { .. } if item.installed.is_some() => {
                        DownloadStatus::Updated
                    }
                    DownloadOperation::Install { .. } => DownloadStatus::Installed,
                }
            };
            DownloadResult {
                id: item.key.id.clone(),
                status,
            }
        })
        .collect();
    Ok(Completion {
        installed,
        receipts,
    })
}

#[cfg(test)]
mod tests;
