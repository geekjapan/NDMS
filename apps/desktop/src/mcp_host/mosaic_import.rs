// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::BTreeMap;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io;
#[cfg(not(windows))]
use std::path::Path;
use std::path::{Component, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Context, Ui};
use ndms_mcp::{
    HostAction, HostRequest, HostRequestError, McpServer, MosaicImportEdit, MosaicImportFormat,
    MosaicImportGrant, MosaicImportOptions, PreparedMosaicImport, prepare_local_mosaic_import,
};
use ndms_session::{ProjectSession, Stamp};

use crate::Desktop;
use crate::browser::device_drop::{Source, Target};
use crate::devices_editor::MosaicFileImport;

/// One Mosaic program holds up to 4096 samples.
const MAX_DEPENDENCIES: usize = 4096;

#[derive(Clone)]
struct Inputs {
    source: PathBuf,
    format: MosaicImportFormat,
    dependencies: BTreeMap<String, PathBuf>,
}

impl Inputs {
    fn choose() -> Option<Self> {
        let source = crate::chooser::FileDialog::new()
            .set_title("Choose an SF2 or SFZ instrument")
            .add_filter("Sample instruments", &["sf2", "sfz"])
            .pick_file()?;
        Self::instrument(source)
    }

    fn instrument(source: PathBuf) -> Option<Self> {
        let extension = source.extension()?.to_str()?;
        let format = if extension.eq_ignore_ascii_case("sf2") {
            MosaicImportFormat::Sf2
        } else if extension.eq_ignore_ascii_case("sfz") {
            MosaicImportFormat::Sfz
        } else {
            return None;
        };
        Some(Self {
            source,
            format,
            dependencies: BTreeMap::new(),
        })
    }

    fn options(&self, value: String) -> MosaicImportOptions {
        match self.format {
            MosaicImportFormat::Sf2 => MosaicImportOptions::Sf2(value),
            MosaicImportFormat::Sfz => MosaicImportOptions::Sfz(value),
        }
    }

    fn name(&self) -> String {
        self.source
            .file_name()
            .map(|file| file.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.format.label().into())
    }

    fn add_dependencies(&mut self, selected: Vec<PathBuf>) -> Result<(), &'static str> {
        let root = self
            .source
            .parent()
            .ok_or("The SFZ must have a parent folder.")?;
        if selected.len() > MAX_DEPENDENCIES {
            return Err("Select up to 4096 dependency files.");
        }
        let mut dependencies = self.dependencies.clone();
        for path in selected {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "Choose files inside the SFZ instrument’s folder.")?;
            if path == self.source
                || !relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err("Choose individual dependency files inside the SFZ folder.");
            }
            let name = relative
                .to_str()
                .ok_or("Dependency names must use UTF-8.")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if name.len() > 1024 || name.contains(['\\', ':']) || name.chars().any(char::is_control)
            {
                return Err("A dependency name is outside the SFZ path limits.");
            }
            #[cfg(windows)]
            let path = relative.to_owned();
            dependencies.insert(name, path);
        }
        if dependencies.len() > MAX_DEPENDENCIES {
            return Err("Select up to 4096 dependency files.");
        }
        self.dependencies = dependencies;
        Ok(())
    }

    fn open(&self) -> io::Result<(File, Dependencies<'_>)> {
        #[cfg(windows)]
        let (source, root) = ndms_project::windows_files::open_source(&self.source)?;
        #[cfg(not(windows))]
        let source = open_file(&self.source)?;
        Ok((
            source,
            Dependencies {
                selected: &self.dependencies,
                #[cfg(windows)]
                root,
            },
        ))
    }
}

struct Dependencies<'a> {
    selected: &'a BTreeMap<String, PathBuf>,
    #[cfg(windows)]
    root: File,
}

impl Dependencies<'_> {
    fn open(&self, name: &str) -> io::Result<Option<File>> {
        #[cfg(windows)]
        let open = |path: &PathBuf| ndms_project::windows_files::open_dependency(&self.root, path);
        #[cfg(not(windows))]
        let open = |path: &PathBuf| open_file(path);
        // Nota finds a name in another case (SfzImporter.cs FindFile). Take it from the selected
        // files only when one of them matches.
        let folded = || {
            let name = name.to_lowercase();
            let mut matches = self
                .selected
                .iter()
                .filter(|(selected, _)| selected.to_lowercase() == name);
            let (_, path) = matches.next()?;
            matches.next().is_none().then_some(path)
        };
        self.selected
            .get(name)
            .or_else(folded)
            .map(open)
            .transpose()
    }
}

#[cfg(unix)]
pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};

    let mut components = path.components().peekable();
    if components.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let mut directory = open("/", flags | OFlags::DIRECTORY, Mode::empty())?;
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_some() {
            directory = openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty())?;
        } else {
            let file = File::from(openat(&directory, name, flags, Mode::empty())?);
            if file.metadata()?.is_file() {
                return Ok(file);
            }
            break;
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(not(any(unix, windows)))]
fn open_file(_path: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

enum Purpose {
    Import,
    Grant,
    Script,
}

pub(crate) struct Selection {
    inputs: Inputs,
    purpose: Purpose,
    stamp: Stamp,
    options: String,
    error: Option<&'static str>,
}

impl Selection {
    fn choose(stamp: Stamp, purpose: Purpose) -> Option<Self> {
        Some(Self {
            inputs: Inputs::choose()?,
            stamp,
            purpose,
            options: String::new(),
            error: None,
        })
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.label(self.inputs.name());
        if self.inputs.format == MosaicImportFormat::Sfz {
            ui.label(format!(
                "{} SFZ dependencies selected",
                self.inputs.dependencies.len()
            ));
            if ui
                .button(crate::settings::loc("Add samples and include files…"))
                .clicked()
            {
                let mut picker = crate::chooser::FileDialog::new()
                    .set_title("Choose exact SFZ dependency files");
                if let Some(root) = self.inputs.source.parent() {
                    picker = picker.set_directory(root);
                }
                if let Some(files) = picker.pick_files() {
                    self.error = self.inputs.add_dependencies(files).err();
                }
            }
        }
        if !matches!(self.purpose, Purpose::Grant) {
            ui.label(match self.inputs.format {
                MosaicImportFormat::Sf2 => "Preset bank:program or name (optional)",
                MosaicImportFormat::Sfz => "Articulation controllers, e.g. 110=64 (optional)",
            });
            ui.add(egui::TextEdit::singleline(&mut self.options).char_limit(512));
            if matches!(self.purpose, Purpose::Import) {
                ui.label(loc("This adds a new Mosaic track."));
            }
        }
        if let Some(error) = self.error {
            ui.label(error);
        }
    }

    pub(crate) fn script_controls(ui: &mut Ui, stamp: Stamp, selected: &mut Option<Self>) {
        if let Some(input) = selected {
            input.fields(ui);
            ui.label(loc("The next Run can import this instrument once using ndms-mosaic:selection. Only numeric instrument settings and import counts are shared. Confirm the target before applying the run."));
            if ui.button(loc("Forget instrument")).clicked() {
                *selected = None;
            }
        } else if ui.button(loc("Select SF2 or SFZ for next Run…")).clicked() {
            *selected = Self::choose(stamp, Purpose::Script);
        }
    }

    pub(crate) fn script_label(&self) -> String {
        let mut label = self.inputs.name();
        if !self.options.is_empty() {
            label.push_str(" · ");
            label.push_str(&self.options);
        }
        label.retain(|c| !c.is_control());
        label
    }

    pub(crate) fn attach(
        self,
        stamp: Stamp,
        run: ndms_scripts::ScriptRun,
    ) -> Result<ndms_scripts::ScriptRun, ndms_scripts::ScriptError> {
        use ndms_scripts::ScriptError;
        if stamp != self.stamp || !matches!(self.purpose, Purpose::Script) || self.error.is_some() {
            return Err(ScriptError::Input(
                "Select the instrument again for this project revision.",
            ));
        }
        let op = match self.inputs.format {
            MosaicImportFormat::Sf2 => "import_sf2",
            MosaicImportFormat::Sfz => "import_sfz",
        };
        let options = self.inputs.options(self.options.clone());
        run.with_mosaic_import(op, self.options, move |cancelled| {
            let (source, dependencies) = self
                .inputs
                .open()
                .map_err(|_| ScriptError::Input("Could not open the selected instrument."))?;
            ndms_mcp::prepare_script_mosaic_import(
                &options,
                source,
                |path| dependencies.open(path),
                cancelled,
            )
            .map_err(ScriptError::Input)
        })
    }
}

struct Grant {
    generation: u64,
    inputs: Inputs,
    publication: MosaicImportGrant,
}

struct Job {
    stamp: Stamp,
    reference: Option<String>,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Completion>,
}

enum Completion {
    Local(Result<Box<MosaicImportEdit>, &'static str>),
    Mcp(Result<Box<PreparedMosaicImport>, HostRequestError>),
}

/// A dropped file normally reads faster than this, and then no window appears.
const QUIET_READ: std::time::Duration = std::time::Duration::from_millis(300);

struct Local {
    selection: Selection,
    draft: MosaicFileImport,
    target: Option<Target>,
    library: bool,
    started: std::time::Instant,
}

#[derive(Default)]
pub(crate) struct Imports {
    local: Option<Local>,
    selection: Option<Selection>,
    grants: BTreeMap<MosaicImportFormat, Grant>,
    pending: Option<HostRequest>,
    job: Option<Job>,
    status: Option<String>,
}

impl Imports {
    pub(crate) fn choose_local(&mut self, stamp: Stamp) {
        if let Some(inputs) = Inputs::choose() {
            self.open_local(stamp, inputs.source, false);
        }
    }

    /// Reads an instrument file in a window that picks a preset for a new track.
    pub(crate) fn open_local(&mut self, stamp: Stamp, source: PathBuf, library: bool) {
        self.read_local(stamp, source, library, None);
    }

    /// Reads an instrument file and puts it on `target`, as the browser does with any
    /// other instrument.
    pub(crate) fn place_local(
        &mut self,
        stamp: Stamp,
        source: PathBuf,
        library: bool,
        target: Target,
    ) {
        self.read_local(stamp, source, library, Some(target));
    }

    fn read_local(&mut self, stamp: Stamp, source: PathBuf, library: bool, target: Option<Target>) {
        if self.selection.is_some()
            || self.pending.is_some()
            || self.job.is_some()
            || self.local.is_some()
        {
            return;
        }
        let Some(inputs) = Inputs::instrument(source.clone()) else {
            return;
        };
        let selection = Selection {
            inputs,
            stamp,
            purpose: Purpose::Import,
            options: String::new(),
            error: None,
        };
        self.local = Some(Local {
            selection,
            draft: MosaicFileImport::new(stamp, source, library),
            target,
            library,
            started: std::time::Instant::now(),
        });
    }

    fn review_local(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
    ) -> Option<Result<ndms_session::TrackId, String>> {
        let mut local = self.local.take()?;
        if local.selection.stamp != session.stamp() {
            return local
                .target
                .map(|_| Err("The project changed before the instrument was placed.".into()));
        }
        if let Some(target) = local.target {
            match local.draft.placed(ctx) {
                Some(Ok(preset)) => {
                    Source::SoundFont(preset).queue(ctx, local.selection.stamp, target);
                    return None;
                }
                // A file from outside may still need its samples chosen.
                Some(Err(error)) if local.library => return Some(Err(error)),
                Some(Err(_)) => {}
                None => {
                    if let Some(wait) = QUIET_READ.checked_sub(local.started.elapsed()) {
                        ctx.request_repaint_after(wait);
                        self.local = Some(local);
                        return None;
                    }
                }
            }
        }
        let Local {
            selection,
            mut draft,
            target,
            ..
        } = local;
        let mut result = None;
        let response = egui::Modal::new("mosaic-file-picker".into()).show(ctx, |ui| {
            ui.set_width(340.);
            ui.heading(loc("Import a Mosaic instrument"));
            ui.label(selection.inputs.name());
            let close = draft.review(ui, session, &mut result);
            let manual = target.is_none()
                && ui
                    .link("Enter a preset name, number or CC manually…")
                    .clicked();
            (close, manual)
        });
        if response.inner.1 {
            self.selection = Some(selection);
        } else if !response.inner.0 && !response.should_close() {
            self.local = Some(Local {
                selection,
                draft,
                ..local
            });
        }
        result
    }

    fn choose(&mut self, stamp: Stamp, purpose: Purpose) {
        if self.selection.is_none()
            && self.pending.is_none()
            && self.job.is_none()
            && let Some(selection) = Selection::choose(stamp, purpose)
        {
            self.status = None;
            self.selection = Some(selection);
        }
    }

    pub(crate) fn grant_controls(&mut self, ui: &mut Ui, stamp: Option<Stamp>) {
        let Some(stamp) = stamp.filter(|_| cfg!(unix)) else {
            return;
        };
        if ui.button(loc("Grant an SF2 or SFZ instrument…")).clicked() {
            self.choose(stamp, Purpose::Grant);
        }
        let mut revoke = None;
        for (format, grant) in &self.grants {
            if grant.generation != stamp.generation {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(grant.inputs.name());
                if ui
                    .button(format!("Copy {} reference", format.label()))
                    .clicked()
                {
                    ui.ctx().copy_text(grant.publication.reference.clone());
                }
                if ui.button(loc("Revoke")).clicked() {
                    revoke = Some(*format);
                }
            });
        }
        if let Some(format) = revoke {
            self.grants.remove(&format);
        }
        if !self.grants.is_empty() {
            ui.small(loc(
                "Use the copied reference as the MCP path. Each import needs your confirmation.",
            ));
        }
    }

    pub(crate) fn sync(&mut self, server: &mut McpServer, stamp: Stamp) -> io::Result<()> {
        self.grants
            .retain(|_, grant| grant.generation == stamp.generation);
        let grants: Vec<_> = self
            .grants
            .values()
            .map(|grant| grant.publication.clone())
            .collect();
        server.set_mosaic_import_publication(stamp, &grants)
    }

    pub(crate) fn revoke(&mut self) {
        self.grants.clear();
        if let Some(request) = self.pending.take() {
            let stamp = request.expected_stamp();
            request.finish(Err(HostRequestError::Disconnected), stamp);
        }
        if let Some(job) = &self.job
            && job.reference.is_some()
        {
            job.cancel.store(true, Ordering::Release);
        }
        if self
            .selection
            .as_ref()
            .is_some_and(|draft| matches!(draft.purpose, Purpose::Grant))
        {
            self.selection = None;
        }
    }

    pub(crate) fn submit(&mut self, request: HostRequest, stamp: Stamp) {
        let HostAction::MosaicImport(action) = request.action() else {
            unreachable!("only Mosaic import requests are routed to the import host");
        };
        if self.selection.is_none()
            && self.pending.is_none()
            && self.job.is_none()
            && self.authorized(&action.reference, stamp)
        {
            self.status = None;
            self.pending = Some(request);
        } else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        }
    }

    fn authorized(&self, reference: &str, stamp: Stamp) -> bool {
        self.grants.values().any(|grant| {
            grant.generation == stamp.generation && grant.publication.reference == reference
        })
    }

    fn show(&mut self, ctx: &Context, session: &mut ProjectSession, busy: bool) -> bool {
        let stamp = session.stamp();
        if let Some(job) = self.job.take() {
            if busy
                || stamp != job.stamp
                || job
                    .reference
                    .as_ref()
                    .is_some_and(|id| !self.authorized(id, stamp))
            {
                job.cancel.store(true, Ordering::Release);
            }
            let active = !job.cancel.load(Ordering::Acquire);
            return match job.result.try_recv() {
                Ok(Completion::Local(Ok(edit))) if active => {
                    let summary = edit.summary().to_owned();
                    match edit.commit(session) {
                        Ok(new_stamp) => {
                            self.status = Some(summary);
                            new_stamp != stamp
                        }
                        Err(_) => {
                            self.status = Some("Could not install the Mosaic instrument.".into());
                            false
                        }
                    }
                }
                Ok(Completion::Local(Err(message))) if active => {
                    self.status = Some(message.into());
                    false
                }
                Ok(Completion::Mcp(Ok(edit))) if active => edit
                    .commit(session)
                    .is_ok_and(|new_stamp| new_stamp != stamp),
                Ok(Completion::Mcp(Ok(edit))) => {
                    edit.reject(HostRequestError::Disconnected);
                    false
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.job = Some(job);
                    false
                }
                Err(mpsc::TryRecvError::Disconnected) if job.reference.is_none() && active => {
                    self.status = Some("The instrument import worker stopped.".into());
                    false
                }
                _ => false,
            };
        }
        if busy {
            if let Some(request) = self.pending.take() {
                request.finish(Err(HostRequestError::Unavailable), stamp);
            }
            return false;
        }
        if let Some(request) = self.pending.take() {
            self.review(ctx, session, request);
        } else if let Some(selection) = self.selection.take().filter(|draft| draft.stamp == stamp) {
            self.review_selection(ctx, session, selection);
        }
        false
    }

    fn review_selection(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        mut selection: Selection,
    ) {
        let grant = matches!(selection.purpose, Purpose::Grant);
        let response = egui::Modal::new("mosaic-import-inputs".into()).show(ctx, |ui| {
            ui.heading(if grant {
                "Grant a Mosaic instrument"
            } else {
                "Import a Mosaic instrument"
            });
            selection.fields(ui);
            buttons(ui, if grant { "Grant reference" } else { "Import" })
        });
        match response.inner {
            Some(true) if grant => {
                let nonce = RandomState::new().hash_one(());
                self.grants.insert(
                    selection.inputs.format,
                    Grant {
                        generation: selection.stamp.generation,
                        publication: MosaicImportGrant {
                            format: selection.inputs.format,
                            reference: format!("ndms-mosaic:{nonce:016x}"),
                        },
                        inputs: selection.inputs,
                    },
                );
            }
            Some(true) => self.start_local(ctx, session, selection),
            Some(false) => (),
            None if !response.should_close() => self.selection = Some(selection),
            None => (),
        }
    }

    fn start_local(&mut self, ctx: &Context, session: &ProjectSession, selection: Selection) {
        let stamp = selection.stamp;
        let Ok(target) = session.prepare_mosaic_program(stamp, None) else {
            return;
        };
        let options = selection.inputs.options(selection.options);
        let inputs = selection.inputs;
        self.start(ctx, stamp, None, move |cancelled| {
            let cancel = || cancelled.load(Ordering::Acquire);
            let result = if cancel() {
                Err("The instrument import was cancelled.")
            } else {
                inputs
                    .open()
                    .map_err(|_| "Could not open the selected instrument file.")
                    .and_then(|(file, dependencies)| {
                        prepare_local_mosaic_import(
                            target,
                            &options,
                            file,
                            |name| dependencies.open(name),
                            cancel,
                        )
                    })
            };
            Completion::Local(result.map(Box::new))
        });
    }

    fn review(&mut self, ctx: &Context, session: &ProjectSession, request: HostRequest) {
        let stamp = session.stamp();
        let HostAction::MosaicImport(action) = request.action() else {
            unreachable!("only Mosaic import requests are routed to the import host");
        };
        if request.is_cancelled()
            || stamp != request.expected_stamp()
            || !self.authorized(&action.reference, stamp)
        {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let grant = &self.grants[&action.options.format()];
        let target = match action.destination(session) {
            Ok(target) => target,
            Err(_) => {
                let _ = request.prepare_mosaic_import(session);
                return;
            }
        };
        let response = egui::Modal::new("mcp-mosaic-import-approval".into()).show(ctx, |ui| {
            ui.heading(loc("Import a Mosaic instrument for the local MCP client?"));
            ui.label(grant.inputs.name());
            if let Some(index) = target.and_then(|track| session.track_index(track)) {
                let name = session.document().manifest()["tracks"][index]["name"]
                    .as_str()
                    .unwrap_or("Mosaic track");
                ui.label(format!("Replace the Mosaic program on {name}."));
            } else {
                ui.label(loc("Add a new Mosaic track."));
            }
            match &action.options {
                MosaicImportOptions::Sf2(preset) if !preset.is_empty() => {
                    ui.label(format!("Preset · {preset}"));
                }
                MosaicImportOptions::Sfz(controllers) => {
                    ui.label(format!(
                        "{} selected dependency files",
                        grant.inputs.dependencies.len()
                    ));
                    if !controllers.is_empty() {
                        ui.label(format!("Controllers · {controllers}"));
                    }
                }
                _ => (),
            }
            buttons(ui, "Import")
        });
        match response.inner {
            Some(true) => {
                let inputs = grant.inputs.clone();
                let reference = action.reference.clone();
                let Ok(work) = request.prepare_mosaic_import(session) else {
                    return;
                };
                self.start(ctx, stamp, Some(reference), move |cancelled| {
                    let cancel = || cancelled.load(Ordering::Acquire);
                    let result = if cancel() || work.is_cancelled() {
                        work.reject(HostRequestError::Disconnected);
                        Err(HostRequestError::Disconnected)
                    } else {
                        match inputs.open() {
                            Ok((source, dependencies)) => {
                                work.prepare(source, |name| dependencies.open(name), cancel)
                            }
                            Err(_) => {
                                work.reject(HostRequestError::Failed);
                                Err(HostRequestError::Failed)
                            }
                        }
                    };
                    Completion::Mcp(result.map(Box::new))
                });
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        reference: Option<String>,
        task: impl FnOnce(Arc<AtomicBool>) -> Completion + Send + 'static,
    ) {
        let ctx = ctx.clone();
        let (sender, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        if std::thread::Builder::new()
            .name("ndms-import-mosaic".into())
            .spawn(move || {
                let completed = task(worker_cancel);
                let _ = sender.send(completed);
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.job = Some(Job {
                stamp,
                reference,
                cancel,
                result,
            });
        } else {
            self.status = Some("Could not start the instrument import worker.".into());
        }
    }
}

fn buttons(ui: &mut Ui, approve: &str) -> Option<bool> {
    ui.horizontal(|ui| {
        if ui.button(approve).clicked() {
            Some(true)
        } else if ui.button(loc("Cancel")).clicked() {
            Some(false)
        } else {
            None
        }
    })
    .inner
}

impl Desktop {
    pub(crate) fn mosaic_import_window(&mut self, ctx: &Context) -> bool {
        let Some(workspace) = self.workspace.as_mut() else {
            return false;
        };
        let busy = self.recording.busy() || self.export.is_some() || self.after_export.is_some();
        if self.mosaic_import.local.is_some() && !busy {
            match self.mosaic_import.review_local(ctx, &mut workspace.session) {
                Some(Ok(track)) => {
                    workspace.arrangement.select_added_track(track);
                    self.revision_changed(ctx);
                }
                Some(Err(error)) => self.status(error),
                None => {}
            }
            return true;
        }
        let reviewing =
            self.mosaic_import.selection.is_some() || self.mosaic_import.pending.is_some();
        let changed = self.mosaic_import.show(ctx, &mut workspace.session, busy);
        if changed {
            self.revision_changed(ctx);
        }
        if let Some(status) = self.mosaic_import.status.take() {
            self.status(status);
        }
        reviewing
    }
}

#[cfg(all(test, any(unix, windows)))]
#[path = "mosaic_import_tests.rs"]
pub(crate) mod tests;
