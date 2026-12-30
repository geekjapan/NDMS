// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::{self, Context, Ui};
use ndms_plugins::{
    ApprovedBinary, BinaryFormat, PluginDescriptor, PluginError, PluginId, StagedBinary,
};
use ndms_session::{Command, ProjectSession, TrackId};

#[cfg(test)]
use super::WORKER_TIMEOUT;
use super::{POLL, worker};
use crate::devices_editor::BinarySelection;
use crate::settings::{
    Language,
    plugin_scan::{Roots, Store},
};
use crate::theme;

mod inventory;

#[cfg(all(test, target_os = "linux"))]
mod rescan_tests;

#[cfg(all(test, unix))]
mod registered_tests;

use inventory::{Classes, Counts, Event, Job, Outcome, Scan};

#[cfg(all(test, target_os = "linux"))]
#[path = "native_focus_test.rs"]
mod native_focus_test;

#[cfg(all(test, target_os = "linux"))]
mod parameter_editor;

type ScanResult = Result<Vec<PluginDescriptor>, String>;

#[derive(Default)]
pub(super) struct BinaryInspector {
    pub(super) store: Arc<Store>,
    generation: Option<u64>,
    request: Option<(BinarySelection, Option<PathBuf>)>,
    awaiting: Option<BinarySelection>,
    candidate: Option<(BinarySelection, StagedBinary)>,
    confirmed: bool,
    approval_revision: u64,
    scanner: Option<(BinarySelection, ApprovedBinary, Receiver<ScanResult>)>,
    retries: HashMap<PathBuf, Job>,
    approved: HashMap<PluginId, (PluginDescriptor, ApprovedBinary)>,
    from_settings: HashSet<PluginId>,
    inventory: Option<Scan>,
    inventory_report: Option<(Counts, &'static str, bool)>,
    notice: Option<(BinarySelection, String)>,
}

impl BinaryInspector {
    pub(super) fn take_request(&mut self) -> Option<(BinarySelection, Option<PathBuf>)> {
        let (request, path) = self.request.take()?;
        self.awaiting = Some(request);
        Some((request, path))
    }

    pub(super) fn can_choose(&self) -> bool {
        self.request.is_none()
            && self.awaiting.is_none()
            && self.scanner.is_none()
            && self.inventory.is_none()
            && !self.confirmed
    }

    pub(super) fn select_discovered(
        &mut self,
        session: &ProjectSession,
        format: BinaryFormat,
        path: PathBuf,
    ) {
        if self.can_choose() {
            self.request = Some((
                BinarySelection {
                    stamp: session.stamp(),
                    track: None,
                    format,
                    expected: None,
                    from_settings: true,
                },
                Some(path),
            ));
            self.candidate = None;
            self.notice = None;
        }
    }

    /// Offers a listed Audio Unit for approval. Nothing is copied, so this needs no wait.
    pub(super) fn select_registered(
        &mut self,
        session: &ProjectSession,
        unit: ndms_plugins::RegisteredUnit,
    ) {
        if !self.can_choose() {
            return;
        }
        let request = BinarySelection {
            stamp: session.stamp(),
            track: None,
            format: BinaryFormat::Au,
            expected: None,
            from_settings: true,
        };
        self.awaiting = Some(request);
        let staged = StagedBinary::registered(unit).map_err(|error| error.to_string());
        self.set_candidate(request, staged, Some(session));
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
                    request,
                    "The selected binary has a different format.".into(),
                ));
            }
            Err(error) => {
                self.candidate = None;
                self.notice = Some((request, error));
            }
        }
    }

    pub(super) fn browser_catalog(
        &self,
        generation: u64,
    ) -> impl Iterator<Item = &PluginDescriptor> {
        self.approved
            .values()
            .filter(move |_| self.generation == Some(generation))
            .map(|(item, _)| item)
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
                .map(|plugin| plugin.with_sidechain(item.sidechain.is_some()))
                .map(|entry| entry.with_metadata(item.vendor.as_deref(), item.category.as_deref()))
            })
            .collect()
    }

    pub(super) fn approved_instrument_name(&self, generation: u64, id: PluginId) -> Option<&str> {
        let (info, _) = self.approved.get(&id)?;
        (self.generation == Some(generation) && info.instrument).then_some(info.name.as_str())
    }

    pub(super) fn name(&self, id: PluginId) -> Option<&str> {
        self.approved.get(&id).map(|(info, _)| info.name.as_str())
    }

    pub(super) fn instrument(&self, id: PluginId) -> Option<bool> {
        self.approved.get(&id).map(|(info, _)| info.instrument)
    }

    pub(super) fn approved(&self, id: PluginId) -> Option<&ApprovedBinary> {
        self.approved.get(&id).map(|(_, binary)| binary)
    }

    pub(super) fn poll(&mut self, ctx: &Context, session: Option<&ProjectSession>) {
        self.poll_with_worker(ctx, session, || worker("ndms-plugin-scan"));
    }

    fn poll_with_worker(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        resolve_worker: impl FnOnce() -> Result<PathBuf, String>,
    ) {
        let generation = session.map(|session| session.stamp().generation);
        if self.generation != generation {
            *self = Self {
                store: Arc::clone(&self.store),
                generation,
                ..Self::default()
            };
        }
        self.poll_inventory(ctx);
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
            let binary = candidate.approve();
            self.retries.remove(binary.source_path());
            let count = self.approved.len();
            self.approved.retain(|id, (_, previous)| {
                if previous.source_path() == binary.source_path() && !previous.same_source(&binary)
                {
                    self.from_settings.remove(id);
                    return false;
                }
                true
            });
            if self.approved.len() != count {
                self.approval_revision += 1;
            }
            match resolve_worker().and_then(|path| {
                scan(
                    path,
                    binary.clone(),
                    request.expected,
                    request.from_settings,
                    Arc::clone(&self.store),
                )
            }) {
                Ok(receiver) => self.scanner = Some((request, binary, receiver)),
                Err(error) => self.finish_scan(request, binary, Err(error)),
            }
        }
        if let Some((_, _, receiver)) = self.scanner.as_ref() {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(POLL);
                    return;
                }
                Err(TryRecvError::Disconnected) => Err("The binary scanner stopped.".into()),
            };
            let (request, binary, _) = self.scanner.take().unwrap();
            if session.is_some_and(|session| matches_selection(session, request)) {
                self.finish_scan(request, binary, result);
            } else if let Err(error) = result
                && session.is_some_and(|session| owner_exists(session, request))
            {
                self.scan_error(request, &binary, error);
            }
        }
    }

    fn scan_error(&mut self, request: BinarySelection, binary: &ApprovedBinary, error: String) {
        let name = binary.source_path().file_name().unwrap().to_string_lossy();
        self.notice = Some((request, format!("Could not scan {name}. {error}")));
    }

    fn finish_scan(
        &mut self,
        request: BinarySelection,
        binary: ApprovedBinary,
        result: ScanResult,
    ) {
        match result {
            Ok(descriptors) => {
                self.register(binary, request.from_settings, descriptors);
                self.notice = None;
            }
            Err(error) => {
                self.scan_error(request, &binary, error);
                if self.approved.iter().any(|(id, (_, current))| {
                    current.same_source(&binary)
                        && request.expected.is_none_or(|expected| *id == expected)
                }) {
                    return;
                }
                self.retries.insert(
                    binary.source_path().to_owned(),
                    Job {
                        approval: binary,
                        from_settings: request.from_settings,
                        classes: Classes::Retry(request.expected),
                    },
                );
            }
        }
    }

    fn register(
        &mut self,
        binary: ApprovedBinary,
        from_settings: bool,
        descriptors: Vec<PluginDescriptor>,
    ) {
        self.approval_revision += 1;
        for descriptor in descriptors {
            if from_settings {
                self.from_settings.insert(descriptor.id);
            } else {
                self.from_settings.remove(&descriptor.id);
            }
            self.approved
                .insert(descriptor.id, (descriptor, binary.clone()));
        }
    }

    pub(super) fn show_inventory(
        &mut self,
        ui: &mut Ui,
        lang: Language,
        roots: impl FnOnce() -> Roots,
        log_dir: Option<PathBuf>,
    ) -> Option<Roots> {
        let mut search = None;
        let tr = |text| lang.text(text);
        let start = ui.add_enabled(
            self.can_choose() && self.candidate.is_none(),
            egui::Button::new(tr("Search saved folders and rescan approved plug-ins")),
        );
        ui.weak(tr(
            "Rescan retries failed scans of approved binaries. New or changed files require review.",
        ));
        if !self.approved.is_empty() || !self.retries.is_empty() {
            ui.collapsing(tr("Binaries included in rescan"), |ui| {
                let mut jobs = self.inventory_jobs();
                jobs.sort_by(|a, b| a.approval.source_path().cmp(b.approval.source_path()));
                egui::ScrollArea::vertical()
                    .id_salt("rescan-scope")
                    .max_height(130.)
                    .show_rows(ui, ui.spacing().interact_size.y, jobs.len(), |ui, rows| {
                        for job in &jobs[rows] {
                            let status = match job.classes {
                                Classes::Retry(_) => tr("Retry failed scan"),
                                Classes::Refresh(_) => tr("Refresh"),
                            };
                            let scope = if job.from_settings {
                                tr("Saved folders only")
                            } else {
                                tr("Manually selected")
                            };
                            let path = job.approval.source_path();
                            let name = path.file_name().unwrap().to_string_lossy();
                            let format = crate::settings::plugin_scan::label(job.approval.format());
                            ui.add(
                                egui::Label::new(format!("{name} · {format} · {scope} · {status}"))
                                    .truncate(),
                            )
                            .on_hover_text(path.display().to_string());
                        }
                    });
            });
        }
        if start.clicked() {
            let jobs = self.inventory_jobs();
            self.inventory_report = None;
            let roots = roots();
            match Scan::start(jobs, roots.clone(), log_dir, Arc::clone(&self.store)) {
                Ok(scan) => {
                    self.inventory = Some(scan);
                    search = Some(roots);
                }
                Err(_) => {
                    self.inventory_report = Some((
                        Counts::default(),
                        "The approved plug-in scan stopped.",
                        false,
                    ))
                }
            }
            ui.ctx().request_repaint_after(POLL);
        }
        if let Some(scan) = &self.inventory {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} {} / {}",
                    tr("Approved binaries checked"),
                    scan.counts.done,
                    scan.counts.total
                ));
                if ui
                    .add_enabled(
                        !scan.cancelling(),
                        egui::Button::new(tr("Cancel approved scan")),
                    )
                    .clicked()
                {
                    scan.cancel();
                }
            });
        }
        if let Some((counts, status, log_failed)) = &self.inventory_report {
            ui.label(tr(status));
            ui.label(format!(
                "{} {} / {} · {} {} · {} {} · {} {} · {} {}",
                tr("Approved binaries checked"),
                counts.done,
                counts.total,
                tr("Refreshed"),
                counts.refreshed,
                tr("Removed"),
                counts.removed,
                tr("Failed"),
                counts.failed,
                tr("Timed out"),
                counts.timed_out,
            ));
            if *log_failed {
                ui.weak(tr("The scan log could not be saved."));
            }
        }
        search
    }

    pub(super) fn cancel_inventory(&mut self) {
        if let Some(scan) = &self.inventory {
            scan.cancel();
        }
    }

    fn inventory_jobs(&self) -> Vec<Job> {
        let mut artifacts: HashMap<_, Vec<Job>> = HashMap::new();
        for (id, (_, approval)) in &self.approved {
            let jobs = artifacts.entry(approval.source_path()).or_default();
            if let Some(Job {
                classes: Classes::Refresh(ids),
                ..
            }) = jobs
                .iter_mut()
                .find(|job| job.approval.same_approval(approval))
            {
                ids.push(*id);
            } else {
                jobs.push(Job {
                    approval: approval.clone(),
                    from_settings: self.from_settings.contains(id),
                    classes: Classes::Refresh(vec![*id]),
                });
            }
        }
        artifacts
            .into_values()
            .flatten()
            .chain(self.retries.values().cloned())
            .collect()
    }

    fn poll_inventory(&mut self, ctx: &Context) {
        for _ in 0..64 {
            let Some(scan) = &mut self.inventory else {
                return;
            };
            let (status, log_failed) = match scan.events.try_recv() {
                Ok(Event::Completed(job, outcome)) => {
                    scan.counts.record(&outcome);
                    self.apply_inventory_result(job, outcome);
                    continue;
                }
                Ok(Event::Finished {
                    cancelled: true,
                    log_failed,
                }) => ("The approved plug-in scan was cancelled.", log_failed),
                Ok(Event::Finished {
                    cancelled: false,
                    log_failed,
                }) => ("The approved plug-in scan finished.", log_failed),
                Err(TryRecvError::Disconnected) => ("The approved plug-in scan stopped.", false),
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(POLL);
                    return;
                }
            };
            let mut scan = self.inventory.take().unwrap();
            self.inventory_report = Some((std::mem::take(&mut scan.counts), status, log_failed));
            return;
        }
        ctx.request_repaint();
    }

    fn apply_inventory_result(&mut self, job: Job, outcome: Outcome) {
        let Classes::Refresh(ids) = job.classes else {
            let path = job.approval.source_path();
            if !self
                .retries
                .get(path)
                .is_some_and(|retry| retry.approval.same_approval(&job.approval))
            {
                return;
            }
            if matches!(
                outcome,
                Outcome::Failed | Outcome::NoAnswer | Outcome::Timeout | Outcome::Unavailable
            ) {
                return;
            }
            self.retries.remove(path);
            if let Outcome::Found(mut descriptors) = outcome {
                descriptors.retain(|entry| !self.approved.contains_key(&entry.id));
                self.register(job.approval, job.from_settings, descriptors);
                self.notice = None;
            }
            return;
        };
        let mut refreshed: HashMap<_, _> = match outcome {
            Outcome::Found(descriptors) => descriptors
                .into_iter()
                .map(|info| (info.id, info))
                .collect(),
            Outcome::OutOfScope | Outcome::Expired => HashMap::new(),
            Outcome::Failed | Outcome::NoAnswer | Outcome::Timeout | Outcome::Unavailable => return,
        };
        let mut changed = false;
        for id in ids {
            if let Some((descriptor, approved)) = self.approved.get_mut(&id)
                && approved.same_approval(&job.approval)
            {
                changed = true;
                if let Some(info) = refreshed.remove(&id) {
                    *descriptor = info;
                } else {
                    self.approved.remove(&id);
                    self.from_settings.remove(&id);
                }
            }
        }
        if changed {
            self.approval_revision += 1;
        }
    }

    pub(super) fn catalog(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        index: usize,
        visibility: &crate::settings::plugin_visibility::Visibility,
        commands: &mut Vec<Command>,
    ) {
        ui.collapsing(loc("Native plug-ins"), |ui| {
            for format in [
                BinaryFormat::Vst3,
                BinaryFormat::Vst2,
                #[cfg(target_os = "macos")]
                BinaryFormat::Au,
            ] {
                self.choose(ui, session, track, format, None);
            }
            self.review(ui, Some(track), None, false);
            let mut found: Vec<_> = self
                .approved
                .values()
                .filter(|(plugin, _)| visibility.enabled(plugin.id))
                .collect();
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
                        .on_disabled_hover_text(loc("Choose an empty instrument track first."))
                        .clicked()
                    {
                        commands.push(Command::InsertNamedHostedPlugin {
                            track,
                            index: None,
                            plugin_id: plugin.id,
                            name: plugin.name.clone(),
                        });
                    }
                } else if ui.button(format!("Add {}", plugin.name)).clicked() {
                    commands.push(Command::InsertNamedHostedPlugin {
                        track,
                        index: Some(index),
                        plugin_id: plugin.id,
                        name: plugin.name.clone(),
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
            self.review(ui, Some(track), Some(id), false);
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
            BinaryFormat::Vst2 => "Choose VST2 plug-in…",
            BinaryFormat::Au => "Choose Audio Unit bundle…",
        };
        if ui
            .add_enabled(self.can_choose(), egui::Button::new(label))
            .clicked()
        {
            self.request = Some((
                BinarySelection {
                    stamp: session.stamp(),
                    track: Some(track),
                    format,
                    expected,
                    from_settings: false,
                },
                None,
            ));
            self.candidate = None;
            self.notice = None;
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn review(
        &mut self,
        ui: &mut Ui,
        track: Option<TrackId>,
        expected: Option<PluginId>,
        from_settings: bool,
    ) {
        let matches = |request: &BinarySelection| {
            request.track == track
                && request.expected == expected
                && request.from_settings == from_settings
        };
        if let Some((_, candidate)) = self
            .candidate
            .as_ref()
            .filter(|(request, _)| matches(request))
        {
            if let Some(unit) = candidate.unit() {
                describe_unit(ui, unit);
            } else {
                let path = candidate.source_path().display().to_string();
                ui.label(theme::secondary(loc(
                    "Approve this exact binary before loading its code.",
                )));
                ui.add(egui::Label::new(theme::secondary(&path)).truncate())
                    .on_hover_text(path);
                ui.label(theme::secondary(loc("SHA-256")));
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
            }
            if ui.button(loc("Approve and scan")).clicked() {
                self.confirmed = true;
                ui.ctx().request_repaint();
            }
            if ui.button(loc("Discard selection")).clicked() {
                self.candidate = None;
                self.confirmed = false;
            }
        }
        if self.awaiting.as_ref().is_some_and(matches) {
            ui.spinner();
            ui.label(theme::secondary(loc("Waiting for the selected binary…")));
        }
        if self
            .scanner
            .as_ref()
            .is_some_and(|(request, _, _)| matches(request))
        {
            ui.spinner();
        }
        if let Some((_, error)) = self.notice.as_ref().filter(|(request, _)| matches(request)) {
            ui.label(egui::RichText::new(error).color(theme::role("Warning")));
        }
    }
}

/// Shows what the user approves when macOS supplies the unit, so there is no file to compare.
fn describe_unit(ui: &mut Ui, unit: &ndms_plugins::RegisteredUnit) {
    let tr = crate::settings::Translation::shared(ui.ctx());
    let plugin = &unit.descriptor;
    ui.label(theme::secondary(
        tr.text("Approve this Audio Unit before loading its code."),
    ));
    let vendor = plugin
        .vendor
        .as_deref()
        .unwrap_or(tr.text("Unknown vendor"));
    ui.label(format!("{} · {vendor}", plugin.name));
    let [major, minor, patch] = [
        plugin.version >> 16,
        plugin.version >> 8 & 0xff,
        plugin.version & 0xff,
    ];
    ui.label(theme::secondary(format!(
        "{} · {} {major}.{minor}.{patch}",
        plugin.id,
        tr.text("Version")
    )));
    ui.label(theme::secondary(tr.text(
        crate::settings::plugin_scan::registered::origin(&unit.source),
    )));
}

fn matches_selection(session: &ProjectSession, request: BinarySelection) -> bool {
    session.stamp() == request.stamp && owner_exists(session, request)
}

fn owner_exists(session: &ProjectSession, request: BinarySelection) -> bool {
    match request.track {
        Some(track) => track == TrackId::MASTER || session.track_index(track).is_some(),
        None => request.from_settings,
    }
}

fn scan(
    path: PathBuf,
    binary: ApprovedBinary,
    expected: Option<PluginId>,
    from_settings: bool,
    store: Arc<Store>,
) -> Result<Receiver<ScanResult>, String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("ndms-approved-plugin-scan".into())
        .spawn(move || {
            let scanned = ndms_plugins::scan_binary(&path, &binary, inventory::PROBE_TIMEOUT);
            // A missing scanner is not evidence of a broken plug-in.
            let launched = !matches!(
                scanned,
                Err(PluginError::Io(_) | PluginError::InvalidRequest(_))
            );
            let timed_out = matches!(scanned, Err(PluginError::Timeout));
            if launched {
                let found = scanned.as_deref().ok().filter(|items| !items.is_empty());
                store.record(&binary, from_settings, found);
            }
            let result = scanned
                .map_err(|error| match error {
                    PluginError::Timeout | PluginError::WorkerExit(_) => error.to_string(),
                    _ => "The scanner could not read the selected plug-in.".into(),
                })
                .and_then(|mut descriptors| {
                    if let Some(id) = expected {
                        descriptors.retain(|plugin| plugin.id == id);
                    }
                    if descriptors.is_empty() {
                        return Err(if expected.is_some() {
                            "The selected binary does not supply the plug-in saved in this project."
                        } else if binary.format() == BinaryFormat::Au {
                            "No supported Audio Unit was found in the selected bundle."
                        } else {
                            "No VST plug-in was found in the selected binary."
                        }
                        .into());
                    }
                    Ok(descriptors)
                });
            if let Some(dir) = store.log_dir() {
                let counts = Counts {
                    total: 1,
                    done: 1,
                    refreshed: usize::from(result.is_ok()),
                    timed_out: usize::from(timed_out),
                    failed: usize::from(result.is_err() && !timed_out),
                    ..Counts::default()
                };
                store.log_failed.store(
                    inventory::write_log(&dir, &counts, 0, false).is_err(),
                    std::sync::atomic::Ordering::Release,
                );
            }
            let _ = sender.send(result);
        })
        .map_err(|error| error.to_string())?;
    Ok(receiver)
}

impl crate::devices_editor::DeviceEditor {
    pub(crate) fn plugin_approval_revision(&self) -> u64 {
        self.plugins.binaries.approval_revision
    }

    pub(crate) fn hosted_sidechain_name(
        &self,
        generation: u64,
        row: &serde_json::Value,
    ) -> Option<&str> {
        if row["builtinKind"] != -1 {
            return None;
        }
        let id = row["pluginId"].as_str()?.parse::<PluginId>().ok()?;
        self.plugins.sidechain_name(generation, id)
    }
}

impl super::PluginInspector {
    pub(in crate::devices_editor) fn sidechain_name(
        &self,
        generation: u64,
        id: PluginId,
    ) -> Option<&str> {
        if self.binaries.generation != Some(generation) {
            return None;
        }
        let (item, _) = self.binaries.approved.get(&id)?;
        (!item.instrument && item.sidechain.is_some()).then_some(item.name.as_str())
    }
}

#[cfg(test)]
impl crate::devices_editor::DeviceEditor {
    #[cfg(target_os = "linux")]
    pub(crate) fn scan_test_effect(
        &mut self,
        session: &ProjectSession,
        format: BinaryFormat,
        variable: &str,
    ) -> ApprovedBinary {
        let path = PathBuf::from(std::env::var_os(variable).expect("self-built fixture"));
        let staged = StagedBinary::stage(format, &path).unwrap();
        let binary = staged.approve();
        let descriptors = scan(
            worker("ndms-plugin-scan").unwrap(),
            binary.clone(),
            None,
            false,
            Arc::default(),
        )
        .unwrap()
        .recv_timeout(WORKER_TIMEOUT)
        .unwrap()
        .unwrap();
        let inspector = &mut self.plugins.binaries;
        inspector.generation = Some(session.stamp().generation);
        inspector.approval_revision += 1;
        for descriptor in descriptors {
            inspector
                .approved
                .insert(descriptor.id, (descriptor, binary.clone()));
        }
        binary
    }

    pub(crate) fn complete_test_vst3_scan(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        descriptors: Vec<PluginDescriptor>,
    ) {
        let inspector = &mut self.plugins.binaries;
        assert!(std::mem::take(&mut inspector.confirmed));
        let (request, candidate) = inspector.candidate.take().unwrap();
        assert!(request.from_settings && request.format == BinaryFormat::Vst3);
        assert!(inspector.scanner.is_none());
        let (tx, rx) = mpsc::channel();
        let binary = candidate.approve();
        let result = binary
            .validate_for_launch()
            .map(|_| ())
            .map_err(|error| error.to_string());
        tx.send(result.map(|()| descriptors)).unwrap();
        inspector.scanner = Some((request, binary, rx));
        inspector.poll_with_worker(ctx, Some(session), || panic!("unexpected scan"));
    }
}

#[cfg(test)]
impl BinaryInspector {
    pub(super) fn withdraw_test_approval(&mut self, plugin: PluginId) {
        self.approved.remove(&plugin);
    }
}

#[cfg(test)]
impl super::PluginInspector {
    pub(in crate::devices_editor) fn seed_reviewed_test_plugin(
        &mut self,
        generation: u64,
        plugin: PluginId,
        instrument: bool,
        binary: ApprovedBinary,
    ) {
        self.binaries.generation = Some(generation);
        self.binaries.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Fixture".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                    instrument,
                },
                binary,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn f1706_vst_card_picture_requires_consent_and_discards_a_revoked_save() {
        use super::super::{
            ActiveEditor, Card, DeviceEditorEdit, DeviceKind, HostCommand, HostEvent,
            ParameterCard, Phase, PluginInspector, Target,
        };
        use egui::accesskit::{Action, ActionRequest, TreeUpdate};
        use std::sync::atomic::Ordering;

        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        let plugin = PluginId::Vst2(42);
        session
            .apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id: plugin,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (_, value) = session.hosted_device(track, device, plugin).unwrap();
        let card = Card {
            id: device,
            stage: DeviceKind::Audio,
            slot: 0,
            value,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join(if cfg!(windows) { "Gain.dll" } else { "Gain.so" });
        std::fs::write(&path, b"synthetic binary identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let (request, commands) = mpsc::sync_channel(1);
        let (send, events) = mpsc::sync_channel(1);
        let mut inspector = PluginInspector::default();
        inspector.binaries.generation = Some(session.stamp().generation);
        inspector.binaries.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Gain".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                    instrument: false,
                },
                binary.clone(),
            ),
        );
        let parameters = ParameterCard::default();
        let consent = parameters.picture_consent.clone();
        inspector.editor = Some(ActiveEditor {
            target: Target::from_card(&session, track, card, plugin, Some(binary)).unwrap(),
            request,
            events,
            phase: Phase::EditorOpen,
            preparation: None,
            capture: None,
            snapshot: None,
            mcp: None,
            parameters,
            claims: vec![],
            claim_version: 0,
            keys: vec![],
            follow: Default::default(),
        });
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |inspector: &mut PluginInspector, events| {
            inspector.poll(&ctx, Some(&session));
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        inspector.show(ui, &session, track, card, None, &mut vec![])
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let button = |tree: &TreeUpdate, text: &str| {
            tree.nodes.iter().find_map(|(id, node)| {
                (node.label() == Some(text) && node.supports_action(Action::Click)).then_some(*id)
            })
        };
        let click = |tree: &TreeUpdate, text: &str| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: button(tree, text).unwrap_or_else(|| panic!("missing {text}")),
                data: None,
            })]
        };
        let label = "Save a card picture on close";
        let mut open = draw(&mut inspector, vec![]);
        assert_eq!(consent.load(Ordering::Acquire), 0);
        if cfg!(target_os = "linux") {
            assert!(button(&open, label).is_none());
            draw(&mut inspector, click(&open, "Close editor"));
            assert!(matches!(commands.try_recv(), Ok(HostCommand::CloseWindow)));
            send.send(HostEvent::Window { open: false }).unwrap();
            let closed = draw(&mut inspector, vec![]);
            let armed = draw(&mut inspector, click(&closed, label));
            assert_eq!(consent.load(Ordering::Acquire), 1);
            draw(&mut inspector, click(&armed, "Open editor"));
            assert!(matches!(commands.try_recv(), Ok(HostCommand::Reopen)));
            send.send(HostEvent::Window { open: true }).unwrap();
            open = draw(&mut inspector, vec![]);
        } else {
            open = draw(&mut inspector, click(&open, label));
        }
        assert_eq!(consent.load(Ordering::Acquire), 1);
        draw(&mut inspector, click(&open, label));
        assert_eq!(consent.load(Ordering::Acquire), 2);
        let revoked = draw(&mut inspector, vec![]);
        if cfg!(target_os = "linux") {
            assert!(button(&revoked, label).is_none());
        }
        draw(&mut inspector, click(&revoked, "Unload plug-in parameters"));
        draw(&mut inspector, vec![]);
        assert!(matches!(commands.try_recv(), Ok(HostCommand::CloseWindow)));
        send.send(HostEvent::Window { open: false }).unwrap();
        let closing = draw(&mut inspector, vec![]);
        assert!(button(&closing, "Open editor").is_none());
        let mut devices = crate::devices_editor::DeviceEditor {
            plugins: inspector,
            ..Default::default()
        };
        assert!(devices.poll_live_moves(&ctx, &session, false).is_none());
        let Ok(HostCommand::Capture(None, reply)) = commands.try_recv() else {
            panic!("the last settings are not read");
        };
        reply
            .send(Ok(super::super::follow::Captured {
                snapshot: super::super::project_save::Snapshot {
                    picture: Some(vec![1, 2, 3]),
                    state: ndms_plugins::PluginState::from_bytes(plugin, vec![42]).unwrap(),
                    values: vec![],
                },
                changed: true,
            }))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let kept = loop {
            if let Some(kept) = devices.poll_live_moves(&ctx, &session, false) {
                break kept;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let Some(DeviceEditorEdit::HostedState { commands, .. }) = kept.unwrap().edit else {
            panic!("expected a saved VST state");
        };
        assert!(matches!(
            commands.as_slice(),
            [Command::SetHostedPluginState { .. }]
        ));
    }

    #[test]
    fn f1669_track_activation_loads_only_the_selected_device_and_undo_keeps_bypass() {
        use crate::{
            Action, Desktop,
            devices_editor::tests::{frame, test_context, text_position},
        };
        use ndms_session::DeviceKind;

        let ctx = test_context();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(crate::project_template::new(), &ctx);
        let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
        let plugin = PluginId::Vst2(42);
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch
            .path()
            .join(if cfg!(windows) { "Gain.dll" } else { "Gain.so" });
        std::fs::write(&path, b"synthetic binary identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let session = &app.workspace.as_ref().unwrap().session;
        let inspector = &mut app.device_editor.plugins.binaries;
        inspector.generation = Some(session.stamp().generation);
        inspector.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Fixture".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                    instrument: false,
                },
                binary,
            ),
        );
        let insert = |name: &str, index| Command::InsertNamedHostedPlugin {
            track,
            index: Some(index),
            plugin_id: plugin,
            name: name.into(),
        };
        app.dispatch(
            Action::Commands(vec![insert("First", 0), insert("Second", 1)]),
            &ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let check = |app: &Desktop, active: bool| {
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(
                app.playback.hosted_plan(session).unwrap().is_active(),
                active
            );
            let devices = &session.document().manifest()["tracks"][1]["devices"];
            assert_eq!(devices[0]["bypassed"], !active);
            assert_eq!(devices[1]["bypassed"], true);
        };
        check(&app, false);
        assert!(app.devices_detail_visible);
        assert_eq!(
            app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        assert_eq!(
            app.device_editor.palette_anchor(session, track),
            Some(device)
        );
        let (shapes, _) = frame(&ctx, &mut app.device_editor, session, track, None);
        let point = text_position(&shapes, "Allow and enable this plug-in");
        let (_, commands) = frame(&ctx, &mut app.device_editor, session, track, Some(point));
        assert!(commands.is_empty());
        check(&app, false);
        let mut actions = Vec::new();
        app.poll_plugin_editor(&ctx, &mut actions);
        app.dispatch_frame_actions(&ctx, actions);
        check(&app, true);
        app.dispatch(Action::Undo, &ctx);
        check(&app, false);
        app.dispatch(Action::Redo, &ctx);
        check(&app, true);
        app.dispatch(
            Action::Commands(vec![Command::RemoveDevice { device }]),
            &ctx,
        );
        app.dispatch(Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        app.device_editor
            .sync_hosted_loading(&ctx, Some(session), &mut app.playback);
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        let restored = session.stamp();
        let press = |app: &mut Desktop, label| {
            let session = &app.workspace.as_ref().unwrap().session;
            let (shapes, _) = frame(&ctx, &mut app.device_editor, session, track, None);
            let point = text_position(&shapes, label);
            frame(&ctx, &mut app.device_editor, session, track, Some(point));
            let mut actions = Vec::new();
            app.poll_plugin_editor(&ctx, &mut actions);
            app.dispatch_frame_actions(&ctx, actions);
            let session = &app.workspace.as_ref().unwrap().session;
            app.device_editor
                .sync_hosted_loading(&ctx, Some(session), &mut app.playback);
            assert_eq!(session.stamp(), restored);
            app.playback.hosted_plan(session).unwrap().is_active()
        };
        assert!(press(&mut app, "Allow this plug-in to process audio"));
        let session = &app.workspace.as_ref().unwrap().session;
        app.device_editor.plugins.playback_loads.insert(
            (track, device),
            crate::playback::hosted_loading::Status::Failed("Selected plug-in changed.".into()),
        );
        let (shapes, _) = frame(&ctx, &mut app.device_editor, session, track, None);
        text_position(&shapes, "Choose VST2 plug-in…");
        text_position(&shapes, "Try again");
        let replacement = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        app.device_editor
            .plugins
            .binaries
            .approved
            .get_mut(&plugin)
            .unwrap()
            .1 = replacement;
        app.poll_plugin_editor(&ctx, &mut Vec::new());
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(app.playback.hosted_load_status(session).is_empty());
        assert!(press(&mut app, "Allow this plug-in to process audio"));
        assert!(!press(&mut app, "Revoke processing approval"));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(app.playback.hosted_load_status(session).is_empty());
        assert_eq!(
            session.document().manifest()["tracks"][1]["devices"][0]["bypassed"],
            false
        );
    }

    #[test]
    fn f1669_approving_a_rack_child_survives_the_desktop_graph_refresh() {
        use crate::devices_editor::RackHostedRequest;
        use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
        use ndms_session::DeviceKind;

        let ctx = Context::default();
        let mut app = crate::Desktop::empty(None, Vec::new());
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join(if cfg!(target_os = "windows") {
            "Gain.dll"
        } else {
            "Gain.so"
        });
        std::fs::write(&path, b"synthetic binary identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        let plugin = PluginId::Vst2(42);
        let mut state = RackState::empty(RackKind::Audio);
        state.chains = vec![Chain {
            effects: vec![Child {
                plugin_id: plugin.to_string(),
                bypassed: true,
                payload: Payload::Bytes(b"saved gain".to_vec()),
                ..Child::default()
            }],
            ..Chain::default()
        }];
        let (document, reference) = ProjectDocument::new()
            .with_plugin_state(&state.encode().unwrap())
            .unwrap();
        let document = document.with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":0, "devices":[{"builtinKind":5,"state":reference}]}]
        })).unwrap();
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let approved = &mut app.device_editor.plugins.binaries;
        approved.generation = Some(stamp.generation);
        approved.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Gain".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                    instrument: false,
                },
                binary.clone(),
            ),
        );
        let request = RackHostedRequest {
            stamp,
            track,
            rack,
            rack_slot: Some(0),
            address: ndms_session::RackHostedAddress {
                drum: None,
                chain: 0,
                slot: Some(0),
            },
            plugin,
            enabled: true,
        };
        app.dispatch(crate::Action::RackHosted(request, Some(binary)), &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let child = session.rack_effect_id(rack, 0, 0).unwrap();
        assert!(
            !session
                .hosted_rack_effect(track, rack, child, plugin)
                .unwrap()
                .bypassed
        );
        assert!(
            app.playback
                .rack_hosted_approvals(session)
                .contains_key(&child)
        );
        let stamp = session.stamp();
        app.dispatch(
            crate::Action::RackHosted(
                RackHostedRequest {
                    stamp,
                    enabled: false,
                    ..request
                },
                None,
            ),
            &ctx,
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(app.playback.rack_hosted_approvals(session).is_empty());
    }

    #[test]
    fn instrument_processing_approval_is_per_device_and_withdrawn_with_the_binary() {
        use super::super::{Card, HostedApproval, PluginInspector};
        use ndms_session::DeviceKind;

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[
                    Command::CreateTrack {
                        kind: TrackKind::Instrument,
                        name: "One".into(),
                    },
                    Command::CreateTrack {
                        kind: TrackKind::Instrument,
                        name: "Two".into(),
                    },
                ],
            )
            .unwrap();
        let check_approval = |format, plugin| {
            let mut session = ProjectSession::new(session.document().clone());
            let tracks = [session.track_id(0).unwrap(), session.track_id(1).unwrap()];
            session
                .apply(
                    session.stamp(),
                    &tracks
                        .iter()
                        .map(|track| Command::InsertHostedInstrument {
                            track: *track,
                            plugin_id: plugin,
                        })
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let card = |track| {
                let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
                let (_, value) = session.hosted_device(track, id, plugin).unwrap();
                assert_eq!(value["bypassed"], true);
                Card {
                    id,
                    stage: DeviceKind::Instrument,
                    slot: 0,
                    value,
                }
            };
            let scratch = tempfile::tempdir().unwrap();
            let path = if format == BinaryFormat::Au {
                let path = scratch.path().join("Fixture.component");
                std::fs::create_dir(&path).unwrap();
                std::fs::write(path.join("fixture"), b"synthetic").unwrap();
                path
            } else {
                let extension = if cfg!(windows) { "dll" } else { "so" };
                let path = scratch.path().join("Fixture").with_extension(extension);
                std::fs::write(&path, b"synthetic").unwrap();
                path
            };
            let binary = StagedBinary::stage(format, &path).unwrap().approve();
            let descriptor = PluginDescriptor {
                sidechain: None,
                id: plugin,
                name: "Fixture".into(),
                vendor: None,
                category: None,
                version: 1,
                instrument: true,
            };
            let ctx = Context::default();
            let mut inspector = PluginInspector::default();
            inspector.binaries.poll(&ctx, Some(&session));
            assert!(!inspector.processing_allowed(&session, card(tracks[0])));
            inspector
                .binaries
                .approved
                .insert(plugin, (descriptor, binary.clone()));
            assert!(!inspector.processing_allowed(&session, card(tracks[0])));
            inspector.confirm_processing(&HostedApproval {
                stamp: session.stamp(),
                track: tracks[0],
                device: card(tracks[0]).id,
                plugin_id: plugin,
                binary: Some(binary),
            });
            assert!(inspector.processing_allowed(&session, card(tracks[0])));
            assert!(!inspector.processing_allowed(&session, card(tracks[1])));
            inspector.poll(&ctx, None);
            assert!(!inspector.processing_allowed(&session, card(tracks[0])));
            assert!(
                inspector
                    .browser_catalog(session.stamp().generation)
                    .is_empty()
            );
        };
        check_approval(BinaryFormat::Vst2, PluginId::Vst2(23));
        #[cfg(target_os = "macos")]
        check_approval(BinaryFormat::Au, "au:aumu:NDN1:Ndms".parse().unwrap());
    }

    #[test]
    fn f1676_refresh_finds_new_candidates_and_expires_only_reviewed_binaries() {
        use crate::{devices_editor::DeviceEditor, settings::Settings};
        use egui::accesskit::{Action, ActionRequest, TreeUpdate};
        use std::time::{Duration, Instant};

        let scratch = tempfile::tempdir().unwrap();
        let path = scratch
            .path()
            .join(if cfg!(windows) { "Old.dll" } else { "Old.so" });
        std::fs::write(&path, b"old synthetic identity").unwrap();
        let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(scratch.path().join("New.vst3")).unwrap();

        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let session = ProjectSession::new(crate::project_template::new());
        let generation = session.stamp().generation;
        let mut editor = DeviceEditor::default();
        let plugin = PluginId::Vst2(33);
        let inspector = &mut editor.plugins.binaries;
        inspector.generation = Some(generation);
        inspector.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Old".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                    instrument: false,
                },
                binary,
            ),
        );

        let mut settings = Settings::default();
        settings.current = serde_json::from_value(serde_json::json!({
            "plugin_scan_paths": {"vst3": [scratch.path()], "vst2": [], "au": []}
        }))
        .unwrap();
        settings.open();
        let mut frame = |editor: &mut DeviceEditor, event: Option<egui::Event>| {
            editor.poll_plugin(&ctx, Some(&session));
            let catalog = editor.browser_plugin_catalog(generation);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 1300.),
                    )),
                    events: event.into_iter().collect(),
                    ..Default::default()
                },
                |ctx| {
                    settings.show(
                        ctx,
                        true,
                        &catalog,
                        &[],
                        Some((editor, &session)),
                        |_, _, _| {},
                    )
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let button = |tree: &TreeUpdate, label: &str| {
            tree.nodes.iter().find_map(|(id, node)| {
                (node.label() == Some(label) && node.supports_action(Action::Click)).then_some(*id)
            })
        };
        frame(&mut editor, None);
        for label in [
            "Plug-ins",
            "Search saved folders and rescan approved plug-ins",
        ] {
            let tree = frame(&mut editor, None);
            let target = button(&tree, label).unwrap_or_else(|| panic!("Missing {label}"));
            frame(
                &mut editor,
                Some(egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target,
                    data: None,
                })),
            );
        }
        let start = Instant::now();
        loop {
            let tree = frame(&mut editor, None);
            if button(&tree, "Review binary · New.vst3").is_some()
                && editor.browser_plugin_catalog(generation).is_empty()
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(editor.take_binary_selection_request().is_none());
        assert!(!session.is_dirty());
    }

    #[test]
    fn plugin_scan_discovered_binary_and_editor_require_exact_approval() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Review".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let plugin = PluginId::Vst2(2076);
        session
            .apply(
                session.stamp(),
                &[Command::InsertNamedHostedPlugin {
                    track,
                    index: Some(0),
                    plugin_id: plugin,
                    name: "Review".into(),
                }],
            )
            .unwrap();
        let device = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let extension = if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(windows) {
            "dll"
        } else {
            "so"
        };
        let path = scratch.path().join("review-only").with_extension(extension);
        std::fs::write(&path, b"non-executable fixture").unwrap();
        let mut inspector = crate::devices_editor::plugins::PluginInspector::default();
        let ctx = Context::default();
        inspector.binaries.poll(&ctx, Some(&session));

        inspector.select_discovered_plugin(&session, BinaryFormat::Vst2, path.clone());
        let (request, selected) = inspector.take_binary_selection_request().unwrap();
        assert_eq!(selected.as_deref(), Some(path.as_path()));
        let staged = StagedBinary::stage(request.format, &path).unwrap();
        inspector.set_binary_candidate(request, Ok(staged), Some(&session));
        inspector
            .binaries
            .poll_with_worker(&ctx, Some(&session), || {
                panic!("Unreviewed discovery must never resolve the scanner worker")
            });
        assert!(
            inspector
                .browser_catalog(session.stamp().generation)
                .is_empty()
        );
        assert!(!inspector.open_inserted(&session, track, device, plugin));
        assert!(inspector.pending_open.is_none());

        let binary = inspector.binaries.candidate.take().unwrap().1.approve();
        inspector.binaries.approved.insert(
            plugin,
            (
                PluginDescriptor {
                    sidechain: None,
                    id: plugin,
                    name: "Review".into(),
                    vendor: None,
                    category: None,
                    version: 0,
                    instrument: false,
                },
                binary,
            ),
        );
        assert!(inspector.open_inserted(&session, track, device, plugin));
        let (target, native) = inspector.pending_open.take().unwrap();
        assert_eq!(target.device, device);
        assert!(native);
        assert!(target.matches(&session, &inspector.binaries, &inspector.rack_approved));
        assert!(inspector.allowed.is_empty());
    }

    #[test]
    #[ignore = "requires the self-built mixed AUv2 bundle and scanner on macOS"]
    fn f1666_au_effect_review_registers_the_selected_class_for_the_editor() {
        use super::super::{Card, HostedApproval, PluginInspector};
        use ndms_session::DeviceKind;
        use std::time::Instant;

        let fixture = PathBuf::from(std::env::var_os("NDMS_TEST_AU_INSTRUMENT_FIXTURE").unwrap());
        let worker = PathBuf::from(std::env::var_os("NDMS_TEST_AU_SCANNER").unwrap());
        let plugin: PluginId = "au:aufx:NDN1:Ndms".parse().unwrap();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Review".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let ctx = Context::default();
        let mut inspector = PluginInspector::default();
        inspector.binaries.poll(&ctx, Some(&session));
        inspector.select_discovered_plugin(&session, BinaryFormat::Au, fixture.clone());
        let (request, selected) = inspector.take_binary_selection_request().unwrap();
        assert_eq!(selected.as_ref(), Some(&fixture));
        let staged = StagedBinary::stage(request.format, &fixture).unwrap();
        inspector.set_binary_candidate(request, Ok(staged), Some(&session));
        inspector
            .binaries
            .poll_with_worker(&ctx, Some(&session), || panic!("unapproved scan"));
        let catalog =
            |inspector: &PluginInspector| inspector.browser_catalog(session.stamp().generation);
        assert!(catalog(&inspector).is_empty());
        inspector.binaries.confirmed = true;
        inspector
            .binaries
            .poll_with_worker(&ctx, Some(&session), || Ok(worker));
        let deadline = Instant::now() + WORKER_TIMEOUT;
        while inspector.binaries.scanner.is_some() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(POLL);
            inspector
                .binaries
                .poll_with_worker(&ctx, Some(&session), || panic!("second scan"));
        }
        let found = catalog(&inspector);
        assert_eq!(found.len(), 3, "{:?}", inspector.binaries.notice);
        let effect = found.iter().find(|item| item.id == plugin).unwrap();
        assert!(!effect.instrument);
        session
            .apply(
                session.stamp(),
                &[Command::InsertNamedHostedPlugin {
                    track,
                    index: Some(0),
                    plugin_id: plugin,
                    name: effect.name.clone(),
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (_, value) = session.hosted_device(track, device, plugin).unwrap();
        assert_eq!(value["bypassed"], true);
        let card = Card {
            id: device,
            stage: DeviceKind::Audio,
            slot: 0,
            value,
        };
        assert!(!inspector.processing_allowed(&session, card));
        assert!(inspector.open_inserted(&session, track, device, plugin));
        let (target, native) = inspector.pending_open.take().unwrap();
        assert!(native);
        assert!(target.matches(&session, &inspector.binaries, &inspector.rack_approved));
        assert!(inspector.allowed.is_empty());
        inspector.confirm_processing(&HostedApproval {
            stamp: session.stamp(),
            track,
            device,
            plugin_id: plugin,
            binary: target.binary.clone(),
        });
        assert_eq!(
            inspector.processing_allowed(&session, card),
            cfg!(target_os = "macos")
        );
        inspector.binaries.poll(&ctx, None);
        assert!(!inspector.processing_allowed(&session, card));
        assert!(!target.matches(&session, &inspector.binaries, &inspector.rack_approved));
    }

    #[test]
    fn plugin_scan_reconciles_only_classes_of_the_exact_existing_approval() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join(if cfg!(windows) {
            "receipt.dll"
        } else {
            "receipt.so"
        });
        std::fs::write(&path, b"synthetic receipt bytes").unwrap();
        let approve = || {
            StagedBinary::stage(BinaryFormat::Vst2, &path)
                .unwrap()
                .approve()
        };
        let receipt = approve();
        let first = PluginId::Vst2(1);
        let second = PluginId::Vst2(2);
        let unknown = PluginId::Vst2(3);
        let info = |id, name: &str| PluginDescriptor {
            sidechain: None,
            id,
            name: name.into(),
            vendor: None,
            category: None,
            version: 0,
            instrument: false,
        };
        let mut inspector = BinaryInspector {
            generation: Some(1),
            ..BinaryInspector::default()
        };
        inspector
            .approved
            .insert(first, (info(first, "First"), receipt.clone()));
        inspector
            .approved
            .insert(second, (info(second, "Second"), receipt));
        let mut jobs = inspector.inventory_jobs();
        assert_eq!(jobs.len(), 1);
        let job = jobs.pop().unwrap();
        assert!(matches!(&job.classes, Classes::Refresh(ids) if ids.len() == 2));
        inspector.apply_inventory_result(
            job.clone(),
            Outcome::Found(vec![info(first, "Updated"), info(unknown, "Unapproved")]),
        );
        let names: Vec<_> = inspector
            .browser_catalog(1)
            .map(|info| info.name.as_str())
            .collect();
        assert_eq!(names, ["Updated"]);
        inspector
            .approved
            .insert(first, (info(first, "Reapproved"), approve()));
        inspector.apply_inventory_result(job.clone(), Outcome::Expired);
        assert_eq!(
            inspector.browser_catalog(1).next().unwrap().name,
            "Reapproved"
        );
        let replacement_job = inspector.inventory_jobs().pop().unwrap();
        inspector.apply_inventory_result(replacement_job, Outcome::OutOfScope);
        assert!(inspector.browser_catalog(1).next().is_none());
    }

    #[test]
    #[ignore = "requires the self-built NDMS scanner, Unicode VST3 fixture, and unresponsive worker"]
    fn unicode_rescans_keep_one_catalog_entry_and_timeout_keeps_editor_usable() {
        use crate::devices_editor::{
            DeviceEditor,
            tests::{find_text_position, frame, test_context, text_position},
        };
        use std::{path::Path, thread, time::Instant};

        let scanner = PathBuf::from(std::env::var_os("NDMS_TEST_SCANNER").unwrap());
        let stalled = PathBuf::from(std::env::var_os("NDMS_TEST_STALLED_SCANNER").unwrap());
        let fixture = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_FIXTURE").unwrap());
        let filename = fixture.file_name().unwrap().to_str().unwrap();
        assert!(!filename.is_ascii());
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Scan fixture".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        editor.poll_plugin(&ctx, Some(&session));
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label: &str| {
            let (shapes, _) = frame(&ctx, editor, session, track, None);
            frame(
                &ctx,
                editor,
                session,
                track,
                Some(text_position(&shapes, label)),
            )
            .1
        };
        click(&mut editor, &session, "Native plug-ins");
        let start = |editor: &mut DeviceEditor, session: &ProjectSession, worker: &Path| {
            click(editor, session, "Choose VST3 bundle…");
            let (request, _) = editor.take_binary_selection_request().unwrap();
            editor.set_binary_candidate(
                request,
                StagedBinary::stage(request.format, &fixture).map_err(|error| error.to_string()),
                Some(session),
            );
            click(editor, session, "Approve and scan");
            editor
                .plugins
                .binaries
                .poll_with_worker(&ctx, Some(session), || Ok(worker.to_owned()));
        };
        let finish = |editor: &mut DeviceEditor, session: &ProjectSession| {
            // An unresponsive scanner ends after the 30 seconds of OutOfProcessScanner.h:19.
            let deadline = Instant::now() + inventory::PROBE_TIMEOUT + WORKER_TIMEOUT;
            while editor.plugins.binaries.scanner.is_some() {
                assert!(Instant::now() < deadline, "scan did not complete");
                editor.poll_plugin(&ctx, Some(session));
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        let id = "vst3:4e444d53544553544741494e56335431"
            .parse::<PluginId>()
            .unwrap();
        for _ in 0..2 {
            start(&mut editor, &session, &scanner);
            finish(&mut editor, &session);
            let catalog = editor
                .plugins
                .binaries
                .mcp_catalog(session.stamp().generation);
            assert_eq!(catalog.len(), 1);
            let detected = editor.browser_plugin_catalog(session.stamp().generation);
            assert_eq!(detected.len(), 1);
            assert_eq!(detected[0].id, id);
            assert_eq!(detected[0].vendor.as_deref(), Some("NDMS"));
            let commands = click(&mut editor, &session, "Add NDMS VST3 Gain");
            assert!(matches!(commands.as_slice(),
                [Command::InsertNamedHostedPlugin { plugin_id, .. }] if *plugin_id == id
            ));
        }
        let commands = click(&mut editor, &session, "Add NDMS VST3 Gain");
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["pluginName"],
            "NDMS VST3 Gain"
        );

        start(&mut editor, &session, &stalled);
        click(&mut editor, &session, "Add audio effect");
        let commands = click(&mut editor, &session, "Compressor");
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
        finish(&mut editor, &session);
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        assert!(
            find_text_position(
                &shapes,
                &format!("Could not scan {filename}. plugin worker timed out"),
            )
            .is_some()
        );
        let commands = click(&mut editor, &session, "Add NDMS VST3 Gain");
        assert!(matches!(commands.as_slice(),
            [Command::InsertNamedHostedPlugin { plugin_id, .. }] if *plugin_id == id
        ));
    }

    #[test]
    #[ignore = "requires the self-built slow VST2 shell and the NDMS scanner"]
    fn f1676_one_approval_lists_every_plugin_of_a_vst2_shell_until_the_file_changes() {
        use crate::devices_editor::{
            DeviceEditor,
            tests::{frame, test_context, text_position},
        };
        use std::{thread, time::Instant};

        let scanner = PathBuf::from(std::env::var_os("NDMS_TEST_SCANNER").unwrap());
        let fixture = PathBuf::from(std::env::var_os("NDMS_TEST_VST2_SLOW_SHELL").unwrap());
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join(fixture.file_name().unwrap());
        std::fs::copy(&fixture, &path).unwrap();
        let ctx = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Shell".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        editor.poll_plugin(&ctx, Some(&session));
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label: &str| {
            let (shapes, _) = frame(&ctx, editor, session, track, None);
            let at = text_position(&shapes, label);
            frame(&ctx, editor, session, track, Some(at)).1
        };
        click(&mut editor, &session, "Native plug-ins");
        let approve = |editor: &mut DeviceEditor| {
            click(editor, &session, "Choose VST2 plug-in…");
            let (request, _) = editor.take_binary_selection_request().unwrap();
            let staged = StagedBinary::stage(request.format, &path).unwrap();
            editor.set_binary_candidate(request, Ok(staged), Some(&session));
            click(editor, &session, "Approve and scan");
        };
        approve(&mut editor);
        editor
            .plugins
            .binaries
            .poll_with_worker(&ctx, Some(&session), || Ok(scanner));
        let deadline = Instant::now() + inventory::PROBE_TIMEOUT;
        while editor.plugins.binaries.scanner.is_some() {
            assert!(Instant::now() < deadline, "scan did not complete");
            editor.poll_plugin(&ctx, Some(&session));
            thread::sleep(std::time::Duration::from_millis(5));
        }

        let note = PluginId::Vst2(u32::from_be_bytes(*b"NDSN"));
        let gain = PluginId::Vst2(u32::from_be_bytes(*b"NDSG"));
        let mut listed = editor.browser_plugin_catalog(session.stamp().generation);
        listed.sort_by(|left, right| left.name.cmp(&right.name));
        let listed: Vec<_> = listed
            .iter()
            .map(|item| (item.id, item.name.as_str(), item.instrument))
            .collect();
        assert_eq!(
            listed,
            [
                (gain, "NDMS Shell Gain", false),
                (note, "NDMS Shell Note", true),
            ]
        );
        for (label, id) in [
            ("Add NDMS Shell Gain", gain),
            ("Use NDMS Shell Note as instrument", note),
        ] {
            let commands = click(&mut editor, &session, label);
            assert!(matches!(commands.as_slice(),
                [Command::InsertNamedHostedPlugin { plugin_id, .. }] if *plugin_id == id
            ));
        }

        // One review covers the file, and another file at the same path ends it for both.
        let binaries = &editor.plugins.binaries;
        let approved = binaries.approved(gain).unwrap().clone();
        assert!(approved.same_approval(binaries.approved(note).unwrap()));
        approved.validate_for_launch().unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.push(0);
        std::fs::write(&path, bytes).unwrap();
        assert!(approved.validate_for_launch().is_err());
        approve(&mut editor);
        editor
            .plugins
            .binaries
            .poll_with_worker(&ctx, Some(&session), || Err("no scanner".into()));
        assert!(
            editor
                .browser_plugin_catalog(session.stamp().generation)
                .is_empty()
        );
    }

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
            track: Some(track),
            format: BinaryFormat::Vst2,
            expected: None,
            from_settings: false,
        };
        let ctx = Context::default();
        let mut inspector = BinaryInspector::default();
        inspector.poll(&ctx, Some(&session));
        inspector.request = Some((request, None));
        assert_eq!(inspector.take_request(), Some((request, None)));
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
