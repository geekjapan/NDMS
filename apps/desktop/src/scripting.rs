// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::{Translation, loc};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak, mpsc};

use eframe::egui::{self, Context, ScrollArea, Ui};
use ndms_mcp::{McpServer, SamplePublication, ThemeReadPublication};
use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, BundleScriptKind, CallableTool, Cancellation, Fingerprint, ListenerSession,
    PlaybackAction, RunResult, ScriptError, ScriptHost, ScriptInspection, ScriptRun,
    ScriptTransport, StagedRun, ToolAccess, ToolDeclaration, review_session_script,
};
use ndms_session::{DeviceId, ProjectSession, Stamp};
use serde_json::Value;

use crate::theme;

mod appearance;
mod authoring;
mod code_editor;
mod console;
mod event_watch;
pub(crate) use event_watch::ListenerPlayback;
mod host_tools;
mod item_menu;
mod library;
mod midi_runs;
mod project_trust;
mod recorder;
mod remembered;
mod samples;
mod scene_capture;
mod source_reads;
mod tool_info;
mod versions;

pub(crate) use authoring::DraftOrigin;
pub(crate) use midi_runs::{midi_tool_label, valid_midi_tool_id};
pub(crate) use scene_capture::SceneCapture;

const PAGE_BYTES: usize = 4096;
const OUTPUT_LIMIT: usize = 8192;
static NEXT_CONFIRMATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct ScriptPanel {
    #[cfg(unix)]
    multisample_destination: Option<Arc<crate::mcp_host::mosaic_packs::generated::Destination>>,
    #[cfg(unix)]
    generated_multisample: bool,
    pub(crate) record_version_history: bool,
    scope: Option<(u64, PathBuf)>,
    review: Option<Review>,
    project_trust: project_trust::ProjectTrust,
    remembered: remembered::Store,
    kept: Vec<Arc<ScriptPublication>>,
    script_calls: Vec<Arc<CallableTool>>,
    pending_approval: Option<PendingApproval>,
    pending: Option<Pending>,
    confirmation: Option<RunConfirmation>,
    host_job: Option<host_tools::Running>,
    listening: event_watch::Listening,
    feedback: Option<Result<Completion, String>>,
    /// What each Session slot does now. Tools read it in `get_session`.
    pub(crate) session_runtime: Option<ndms_mcp::SessionRuntimeView>,
    console: console::Console,
    draft: Option<authoring::Draft>,
    source_editor: Option<egui::Id>,
    library: library::Library,
    search: String,
    item_menu: item_menu::ItemMenu,
    mcp_drafts: authoring::Pending,
    authoring_notice: Option<&'static str>,
    last_polled: Option<Stamp>,
    midi_runs: midi_runs::Runs,
    theme_previews: crate::workspace_ui::ScriptPreviews,
}

pub(crate) struct ScriptAction {
    stamp: Stamp,
    intent: Intent,
}

#[derive(Clone, PartialEq)]
pub(crate) struct PaletteTool {
    pub(crate) title: String,
    pub(crate) stable_id: Option<[u8; 16]>,
    pub(crate) declaration: ToolDeclaration,
    stamp: Stamp,
    reference: String,
    fingerprint: Fingerprint,
    kept: Option<KeptPaletteTool>,
}

#[derive(Clone)]
enum KeptPaletteTool {
    Mcp(Weak<ScriptPublication>),
    Local(Weak<ScriptInspection>),
}

struct ToolRef<'a> {
    host: &'a ScriptHost,
    bundle: Cow<'a, BundleScript>,
    declaration: &'a ToolDeclaration,
}

impl PartialEq for KeptPaletteTool {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Mcp(a), Self::Mcp(b)) => a.ptr_eq(b),
            (Self::Local(a), Self::Local(b)) => a.ptr_eq(b),
            _ => false,
        }
    }
}

impl PaletteTool {
    #[cfg(test)]
    pub(crate) fn synthetic_form(session: &ProjectSession, declaration: ToolDeclaration) -> Self {
        Self {
            title: declaration.name.clone(),
            stable_id: None,
            declaration,
            stamp: session.stamp(),
            reference: "scripting/synthetic.js".into(),
            fingerprint: Fingerprint::of("// synthetic").unwrap(),
            kept: None,
        }
    }

    pub(crate) fn run(self, arguments: serde_json::Map<String, Value>) -> ScriptAction {
        ScriptAction {
            stamp: self.stamp,
            intent: match self.kept {
                Some(tool) => Intent::RunKeptPalette {
                    tool,
                    arguments,
                    midi: None,
                },
                None => Intent::RunPalette {
                    tool: self,
                    arguments,
                },
            },
        }
    }
}

impl ScriptAction {
    pub(crate) fn requested_source(&self) -> Option<DeviceId> {
        match self.intent {
            Intent::RunWithSources(device) => device,
            Intent::RunWithPluginState(device) => Some(device),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn synthetic_form_arguments(&self) -> Option<&serde_json::Map<String, Value>> {
        if let Intent::RunPalette { arguments, .. } = &self.intent {
            Some(arguments)
        } else {
            None
        }
    }
}

enum Intent {
    New,
    NewPatch,
    Edit(usize),
    Import(PathBuf),
    RefreshLibrary,
    CloseLibrary,
    OpenLibrary(library::Entry),
    ExportLibrary(library::Entry, crate::custom_devices::export::Destination),
    SaveLibrary,
    SaveLibraryCopy,
    UpdateLibrary,
    UseLibraryVersion,
    ExportTool(crate::custom_devices::export::Destination),
    ReviewMcpDraft(String),
    DiscardMcpDraft(String),
    HoldMcpDraft,
    DiscardDraft,
    SaveDraft,
    ContinueDraft,
    SaveAndRemember(Box<ndms_session::ScriptAsset>),
    RemoveDraft,
    Open(item_menu::Item),
    Review(usize),
    ReviewLibrary(library::Entry),
    ReviewProject,
    ApproveProject,
    KeepProjectScriptsOff,
    Approve,
    ApproveAndRemember,
    Revoke,
    Inspect,
    Publish,
    Unpublish,
    KeepPublished,
    WithdrawKept(Arc<ScriptPublication>),
    SetCallable(Arc<ScriptPublication>, bool),
    ToggleSourceShare,
    Run,
    RunWithSources(Option<DeviceId>),
    RunWithPluginState(DeviceId),
    RunWithVersionReview,
    RunPalette {
        tool: PaletteTool,
        arguments: serde_json::Map<String, Value>,
    },
    RunMidi {
        tool: PaletteTool,
        arguments: serde_json::Map<String, Value>,
        active: midi_runs::Active,
    },
    RunKeptPalette {
        tool: KeptPaletteTool,
        midi: Option<midi_runs::Active>,
        arguments: serde_json::Map<String, Value>,
    },
    Cancel,
    ResolveEdits {
        id: u64,
        confirm: bool,
    },
    ResolveVersion {
        id: u64,
        confirm: bool,
    },
    StartWatch,
    StopWatch,
    StopListening(BundleScript),
}

struct SourceErrorMark {
    line: usize,
    first_frame: Option<u64>,
}

struct Review {
    bundle: BundleScript,
    validation_error: Option<String>,
    library_checked: Option<std::time::Instant>,
    page: usize,
    source_error: Option<SourceErrorMark>,
    failed_block: Option<String>,
    arguments: String,
    approval: Option<ScriptHost>,
    inspection: Option<Arc<ScriptInspection>>,
    publication: Option<Arc<ScriptPublication>>,
    share_source: bool,
    share_versions: Option<Arc<()>>,
    appearance: appearance::Access,
    host_tools: host_tools::Access,
    share_samples: Option<Arc<SamplePublication>>,
    sample_import: Option<samples::Selection>,
    mosaic_import: Option<crate::mcp_host::mosaic_import::Selection>,
    multisample: Option<samples::MultisampleSelection>,
    device_command: Option<ndms_realtime::DeviceActionPermit>,
    audition: Option<ndms_io::SamplePreview>,
}

pub(crate) struct SourceShare<'a> {
    pub(crate) bundle: &'a BundleScript,
    pub(crate) declaration: &'a ToolDeclaration,
    pub(crate) id: &'a str,
    pub(crate) draft: Option<(&'a str, &'a str)>,
}

#[derive(Clone)]
pub(crate) struct ScriptPublication {
    pub(crate) host: ScriptHost,
    pub(crate) bundle: BundleScript,
    pub(crate) declaration: ToolDeclaration,
}

struct Completion {
    outcome: RunResult,
    effect: CompletionEffect,
}

enum CompletionEffect {
    PreparingVoice {
        stamp: Stamp,
        epoch: u64,
        source: Fingerprint,
        pcm: crate::playback::RhythmPreview,
    },
    AwaitingPlayback(mpsc::Receiver<Result<(), String>>),
    AwaitingRecorder {
        reply: mpsc::Receiver<Result<serde_json::Value, String>>,
        _lease: Arc<()>,
    },
    Recorder,
    None,
    ProjectEdit,
    HostSequence,
    VersionAnnotation,
    Playback,
}

impl Completion {
    fn run(outcome: RunResult, edited: bool) -> Self {
        let effect = if edited {
            CompletionEffect::ProjectEdit
        } else {
            CompletionEffect::None
        };
        Self { outcome, effect }
    }
}

enum Purpose {
    Inspect,
    Reinspect(Box<BundleScript>),
    Run,
    ClosedRun,
    Recorder,
    Annotation(Arc<()>),
    KeptPalette(KeptPaletteTool, Option<midi_runs::Active>),
    Midi(midi_runs::Active),
    Event,
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::mcp_host::controllers::ScriptControllerRun;
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
type ScriptControllerRun = ();

struct RunConfirmation {
    id: u64,
    run: Pending,
    staged: StagedRun,
    version_writer: Option<versions::Writer>,
    theme: Option<Box<ndms_mcp::HostAction>>,
}

struct PendingApproval {
    remember: bool,
    stamp: Stamp,
    cancelled: bool,
    result: mpsc::Receiver<Result<ScriptHost, String>>,
}

#[derive(Default)]
struct RunInputs {
    record_version_history: bool,
    playback_epoch: Option<u64>,
    recorder: Option<crate::record::ScriptRecorderSnapshot>,
    controller: Option<ScriptControllerRun>,
    versions: Option<Weak<()>>,
    session: scene_capture::Snapshot,
    appearance: Option<ThemeReadPublication>,
    live: Option<ndms_mcp::LiveReadPublication>,
    selected_state: Option<(DeviceId, String)>,
    shared_custom_source: Option<(ndms_scripts::SharedCustomDeviceSource, Weak<()>)>,
    expected_tool: Option<ToolDeclaration>,
}

struct Pending {
    recorder: Option<crate::record::ScriptRecorderSnapshot>,
    multisample: Option<samples::MultisampleReview>,
    mosaic_label: Option<String>,
    sample: Option<samples::Selection>,
    started: std::time::Instant,
    stamp: Stamp,
    cancel: Cancellation,
    purpose: Purpose,
    result: mpsc::Receiver<Result<(StagedRun, Option<versions::Writer>), ScriptError>>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Option<ScriptControllerRun>,
}

impl Pending {
    fn midi(&self) -> Option<&midi_runs::Active> {
        match &self.purpose {
            Purpose::Midi(active) | Purpose::KeptPalette(_, Some(active)) => Some(active),
            _ => None,
        }
    }

    fn is_reinspection(&self) -> bool {
        matches!(self.purpose, Purpose::Reinspect(_))
    }

    fn can_stop_script(&self) -> bool {
        !matches!(
            self.purpose,
            Purpose::Inspect | Purpose::Reinspect(_) | Purpose::Event
        ) && !self.cancel.is_cancelled()
    }

    fn spawn(
        session: &ProjectSession,
        ctx: &Context,
        host: ScriptHost,
        run: ScriptRun,
        cancel: Cancellation,
        purpose: Purpose,
        inputs: RunInputs,
    ) -> Result<Self, String> {
        let stamp = session.stamp();
        let history = match &purpose {
            Purpose::Annotation(lease) => Some(versions::Snapshot::new(
                session,
                Arc::downgrade(lease),
                true,
                inputs.record_version_history,
            )),
            _ => inputs.versions.map(|lease| {
                versions::Snapshot::new(session, lease, false, inputs.record_version_history)
            }),
        };
        let worker_cancel = cancel.clone();
        let (sender, result) = mpsc::channel();
        let wake = ctx.clone();
        let source_diagnostics = matches!(
            purpose,
            Purpose::Run | Purpose::Recorder | Purpose::Inspect | Purpose::Annotation(_)
        );
        let direct_run = matches!(purpose, Purpose::Run);
        let recorder = inputs.recorder;
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let controller = inputs.controller;
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let run = match &controller {
            Some(controller) => controller
                .attach(run, stamp)
                .map_err(|error| error.to_string())?,
            None => run,
        };
        let run = if let Some(publication) = &inputs.live {
            let (raw_inputs, raw_outputs) = publication.shared_midi_routes();
            if !raw_inputs.is_empty() || !raw_outputs.is_empty() {
                let shared_inputs: Vec<_> = raw_inputs
                    .into_iter()
                    .map(|(project_uid, handle, name, availability)| {
                        ndms_scripts::SharedMidiInput {
                            project_uid,
                            handle,
                            name,
                            availability: availability.to_owned(),
                        }
                    })
                    .collect();
                let shared_outputs: Vec<_> = raw_outputs
                    .into_iter()
                    .map(
                        |(project_uid, handle, name)| ndms_scripts::SharedMidiOutput {
                            project_uid,
                            handle,
                            name,
                        },
                    )
                    .collect();
                run.with_shared_midi_routes(session, &shared_inputs, &shared_outputs)
                    .map_err(|error| error.to_string())?
            } else {
                run
            }
        } else {
            run
        };
        std::thread::Builder::new()
            .name("ndms-script-control".into())
            .spawn(move || {
                let mut version_writer = None;
                let result = inputs
                    .session
                    .attach(run, stamp)
                    .and_then(|run| {
                        if let Some(history) = history {
                            let (run, writer) = history.attach(run)?;
                            version_writer = writer;
                            Ok(run)
                        } else {
                            Ok(run)
                        }
                    })
                    .and_then(|run| match inputs.live {
                        Some(publication) => {
                            let sharing_state = inputs.selected_state.is_some();
                            let (snapshot, preset_edits) = if sharing_state {
                                publication
                                    .snapshot_for_selected_state(
                                        ndms_scripts::MAX_SHARED_LIVE_SNAPSHOT_BYTES,
                                    )
                                    .map(|snapshot| (snapshot, false))
                            } else if direct_run {
                                publication.snapshot_with_catalog_project_edits(
                                    ndms_scripts::MAX_SHARED_LIVE_SNAPSHOT_BYTES,
                                )
                            } else {
                                publication.snapshot().map(|snapshot| (snapshot, false))
                            }
                            .map_err(|_| {
                                ScriptError::Input("live engine data is no longer shared")
                            })?;
                            let publication = Arc::new(publication);
                            let (run, output) = if let Some((device, state)) = inputs.selected_state
                            {
                                let lease = Arc::clone(&publication);
                                let run =
                                    run.with_saved_insert_state(stamp, device, state, move || {
                                        lease.is_current()
                                    })?;
                                (run, None)
                            } else {
                                (run, publication.editable_midi_output())
                            };
                            let preset_source = preset_edits.then(|| Arc::clone(&publication));
                            let run = run
                                .with_shared_live(snapshot, move |edits_output| {
                                    if edits_output {
                                        publication.editable_midi_output().is_some()
                                    } else {
                                        publication.is_current()
                                    }
                                })?
                                .with_midi_output(output)?;
                            match preset_source {
                                Some(source) => run.with_user_preset_edits(move |reference| {
                                    source.user_preset_patch(reference)
                                }),
                                None => Ok(run),
                            }
                        }
                        None => Ok(run),
                    })
                    .and_then(|run| match inputs.appearance {
                        Some(publication) => {
                            let snapshot = publication.snapshot().map_err(|_| {
                                ScriptError::Input("desktop appearance is no longer shared")
                            })?;
                            run.with_shared_appearance(snapshot, move || publication.is_current())
                        }
                        None => Ok(run),
                    });
                let result = result
                    .and_then(|run| {
                        if source_diagnostics {
                            host.execute_with_source_diagnostics(run, &worker_cancel)
                        } else {
                            host.execute(run, &worker_cancel)
                        }
                    })
                    .and_then(|staged| {
                        if let Some(expected) = &inputs.expected_tool
                            && staged.declaration() != Some(expected)
                        {
                            return Err(ScriptError::Input("reviewed tool declaration changed"));
                        }
                        Ok((staged, version_writer))
                    });
                let _ = sender.send(result);
                wake.request_repaint();
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            recorder,
            mosaic_label: None,
            multisample: None,
            sample: None,
            started: std::time::Instant::now(),
            stamp: session.stamp(),
            cancel,
            purpose,
            result,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            controller,
        })
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        // A watch owns one cancellation token across all its events.
        if !matches!(self.purpose, Purpose::Event) {
            self.cancel.cancel();
        }
    }
}

#[derive(Clone, Copy)]
struct Entry<'a>(&'a Value);

impl<'a> Entry<'a> {
    fn kind(self) -> Result<&'static str, &'static str> {
        let (kind, suffix) = match self.0["kind"].as_str() {
            None | Some("script" | "tool") => ("JavaScript", ".js"),
            Some("toolPatch") => ("Tool patch", ".patch.json"),
            _ => return Err("This script kind is unsupported."),
        };
        let reference = self.0["file"]
            .as_str()
            .ok_or("No bundle source is declared.")?;
        let Some(name) = reference.strip_prefix("scripting/") else {
            return Err("Expected a file under scripting/.");
        };
        if !name.ends_with(suffix) || name.contains(['/', '\\']) {
            return Err("File type or location is incorrect.");
        }
        Ok(kind)
    }

    fn enabled(self) -> bool {
        self.0.get("enabled").is_none_or(|value| value == true)
    }

    fn label(self) -> &'a str {
        self.0["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .or_else(|| self.0["file"].as_str())
            .unwrap_or("Unnamed script")
    }
}

fn entries(document: &ProjectDocument) -> &[Value] {
    document.manifest()["scripting"]["items"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

impl Review {
    fn load(
        session: &ProjectSession,
        index: usize,
        tools: &[Arc<CallableTool>],
    ) -> Result<Self, String> {
        let bundle = review_session_script(session, index).map_err(|error| error.to_string())?;
        Ok(Self::new(bundle, tools))
    }

    /// The same review after the open project was written, without what it shared.
    fn after_save(self, session: &ProjectSession) -> Option<Self> {
        let bundle = self.bundle.after_save(session).ok()?;
        Some(Self {
            validation_error: self.validation_error,
            page: self.page,
            source_error: self.source_error,
            failed_block: self.failed_block,
            arguments: self.arguments,
            approval: self
                .approval
                .filter(|host| host.is_approved(bundle.fingerprint())),
            inspection: self.inspection,
            ..Self::new(bundle, &[])
        })
    }

    fn patch_error(bundle: &BundleScript, tools: &[Arc<CallableTool>]) -> Option<String> {
        (bundle.kind() == BundleScriptKind::ToolPatch)
            .then(|| {
                ndms_scripts::preview_tool_patch_with_tools(bundle.source(), tools)
                    .err()
                    .map(|error| error.to_string())
            })
            .flatten()
    }

    fn new(bundle: BundleScript, tools: &[Arc<CallableTool>]) -> Self {
        let validation_error = Self::patch_error(&bundle, tools);
        Self {
            bundle,
            validation_error,
            library_checked: None,
            page: 0,
            source_error: None,
            failed_block: None,
            arguments: "{}".into(),
            approval: None,
            inspection: None,
            publication: None,
            share_source: false,
            share_versions: None,
            appearance: appearance::Access::default(),
            host_tools: host_tools::Access::default(),
            share_samples: None,
            sample_import: None,
            mosaic_import: None,
            multisample: None,
            device_command: None,
            audition: None,
        }
    }

    fn run_enabled(&self, scripts: &[Value]) -> bool {
        self.bundle.enabled()
            && self.validation_error.is_none()
            && self.bundle.project_index().is_none_or(|index| {
                scripts
                    .get(index)
                    .is_some_and(|entry| Entry(entry).enabled())
            })
    }

    fn show_source(&mut self, ui: &mut Ui, previous: Option<&str>) -> egui::Id {
        if let Some(previous) = previous.filter(|old| *old != self.bundle.source()) {
            authoring::line_diff::show_changes(
                ui,
                "Changes since last approval on this PC",
                previous,
                self.bundle.source(),
            );
        }
        ui.label(theme::digits(display_source(self.bundle.reference()), 12.0));
        ui.label(theme::digits(
            format!("SHA-256  {}", self.bundle.fingerprint()),
            11.0,
        ));
        let source = self.bundle.source();
        let pages = source.len().max(1).div_ceil(PAGE_BYTES);
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary(format!(
                "{} bytes · Escaped UTF-8 · Page {} of {pages}",
                source.len(),
                self.page + 1,
            )));
            if ui
                .add_enabled(self.page > 0, theme::quiet_button(loc("Previous")))
                .clicked()
            {
                self.page -= 1;
            }
            if ui
                .add_enabled(self.page + 1 < pages, theme::quiet_button(loc("Next")))
                .clicked()
            {
                self.page += 1;
            }
        });
        let start = code_page_start(source, self.page);
        let end = code_page_start(source, self.page + 1);
        let first_line = ndms_scripts::javascript_line_breaks(&source[..start]).count() + 1;
        let frame = ui.ctx().cumulative_frame_nr();
        let (error_line, reveal) = self.source_error.as_mut().map_or((None, false), |error| {
            (
                Some(error.line),
                *error.first_frame.get_or_insert(frame) == frame,
            )
        });
        theme::panel(theme::WELL, 8, 6)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt((self.bundle.fingerprint().to_string(), self.page))
                    .animated(!reveal)
                    .max_height(152.0)
                    .show(ui, |ui| {
                        ui.set_min_height(92.0);
                        code_editor::review(ui, source, start..end, first_line, error_line, reveal)
                    })
                    .inner
            })
            .inner
    }

    fn mark_source_error(&mut self, line: usize) -> bool {
        let source = self.bundle.source();
        let offset = if line == 1 {
            0
        } else if let Some(offset) = ndms_scripts::javascript_line_breaks(source).nth(line - 2) {
            offset
        } else {
            return false;
        };
        let mut page = offset.min(source.len().saturating_sub(1)) / PAGE_BYTES;
        if code_page_start(source, page) > offset {
            page = page.saturating_sub(1);
        }
        self.page = page;
        self.source_error = Some(SourceErrorMark {
            line,
            first_frame: None,
        });
        true
    }

    fn shareable_declaration(&self) -> Option<&ToolDeclaration> {
        self.bundle.project_index()?;
        let declaration = self.inspection.as_ref()?.tool.as_ref()?;
        (declaration.can != ToolAccess::Destroy
            && self
                .approval
                .as_ref()?
                .is_approved(self.bundle.fingerprint()))
        .then_some(declaration)
    }

    fn verify(&self, session: &ProjectSession) -> Result<(), String> {
        self.bundle.verify_session(session).map_err(|error| {
            if self.bundle.project_index().is_none()
                && let Some(host) = &self.approval
            {
                host.revoke(self.bundle.fingerprint());
            }
            error.to_string()
        })
    }

    fn approval_error(
        &mut self,
        session: &ProjectSession,
        project_changed: bool,
        ctx: &Context,
    ) -> Option<String> {
        let host = self.approval.as_ref()?;
        if !host.is_approved(self.bundle.fingerprint()) {
            return Some("Approval for this script has ended.".into());
        }
        if self.bundle.project_index().is_none() {
            const INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
            ctx.request_repaint_after(INTERVAL);
            if !project_changed
                && self
                    .library_checked
                    .is_some_and(|last| last.elapsed() < INTERVAL)
            {
                return None;
            }
            self.library_checked = Some(std::time::Instant::now());
        } else if !project_changed {
            return None;
        }
        self.verify(session).err()
    }

    fn revoke(&mut self) {
        self.inspection = None;
        self.publication = None;
        self.share_source = false;
        self.share_versions = None;
        self.appearance = appearance::Access::default();
        self.host_tools = host_tools::Access::default();
        self.share_samples = None;
        self.sample_import = None;
        self.mosaic_import = None;
        self.multisample = None;
        self.device_command = None;
        self.audition = None;
        if let Some(host) = self.approval.take() {
            host.revoke(self.bundle.fingerprint());
        }
    }
}

pub(crate) fn installed_worker() -> Result<PathBuf, String> {
    crate::playback::installed_worker("ndms-script-host")
}

fn spawn_check<T: Send + 'static>(
    ctx: &Context,
    check: impl FnOnce() -> T + Send + 'static,
) -> Result<mpsc::Receiver<T>, String> {
    let (sender, result) = mpsc::channel();
    let wake = ctx.clone();
    std::thread::Builder::new()
        .name("ndms-script-check".into())
        .spawn(move || {
            let _ = sender.send(check());
            wake.request_repaint();
        })
        .map_err(|error| error.to_string())?;
    Ok(result)
}

fn code_page_start(source: &str, page: usize) -> usize {
    let boundary = source.ceil_char_boundary((page * PAGE_BYTES).min(source.len()));
    if boundary > 0 && source.as_bytes().get(boundary - 1..boundary + 1) == Some(b"\r\n") {
        boundary + 1
    } else {
        boundary
    }
}

/// A snapshot of an older revision is left out, so every slot with a clip reads as filled.
pub(crate) fn with_runtime(
    run: ScriptRun,
    runtime: Option<&ndms_mcp::SessionRuntimeView>,
    session: &ProjectSession,
) -> Result<ScriptRun, ScriptError> {
    match runtime.filter(|view| view.stamp == session.stamp()) {
        Some(view) => {
            let view = ndms_scripts::SessionRuntimeView {
                stamp: view.stamp,
                position_beats: view.position_beats,
                active_slots: view
                    .active_slots
                    .iter()
                    .map(|slot| ndms_scripts::SessionSlotView {
                        track: slot.track,
                        scene: slot.scene,
                        state: match slot.state {
                            ndms_mcp::SessionSlotState::Queued => {
                                ndms_scripts::SessionSlotState::Queued
                            }
                            ndms_mcp::SessionSlotState::Playing => {
                                ndms_scripts::SessionSlotState::Playing
                            }
                            ndms_mcp::SessionSlotState::Recording => {
                                ndms_scripts::SessionSlotState::Recording
                            }
                            ndms_mcp::SessionSlotState::RecordPending => {
                                ndms_scripts::SessionSlotState::RecordPending
                            }
                        },
                        position_beats: slot.position_beats,
                    })
                    .collect(),
            };
            run.with_session_runtime(&view)
        }
        None => Ok(run),
    }
}

fn display_source(source: &str) -> String {
    let mut display = String::new();
    for character in source.chars() {
        match character {
            '\n' => display.push_str("\\n\n"),
            ' '..='~' if character != '\\' => display.push(character),
            _ => display.extend(character.escape_default()),
        }
    }
    display
}

impl ScriptPublication {
    fn palette_bundle(&self, session: &ProjectSession) -> Option<Cow<'_, BundleScript>> {
        if self.declaration.can == ToolAccess::Destroy
            || !self.host.is_approved(self.bundle.fingerprint())
        {
            return None;
        }
        let bundle = match self.bundle.verified_relocation(session).ok()? {
            Some(bundle) => Cow::Owned(bundle),
            None => Cow::Borrowed(&self.bundle),
        };
        entries(session.document())
            .get(bundle.project_index()?)
            .is_some_and(authoring::has_editable_id)
            .then_some(bundle)
    }
}

fn playback_prompt(session: &ProjectSession, action: PlaybackAction) -> (String, &'static str) {
    use PlaybackAction::{Session, Transport};
    use ndms_session::{SessionAction as S, TransportCommand as T};
    let label = |track: ndms_session::TrackId| {
        session.track_index(track).map_or_else(
            || "a missing track".to_owned(),
            |i| format!("track {}", i + 1),
        )
    };
    match action {
        PlaybackAction::Device {
            track,
            slot,
            command,
        } => {
            use ndms_scripts::ProcessorCommand;
            let location = if track == ndms_session::TrackId::MASTER {
                "master".into()
            } else {
                label(track)
            };
            let detail = match command {
                ProcessorCommand::Audio {
                    kind,
                    id,
                    int_arg,
                    float_arg,
                } => {
                    let name = ndms_effects::builtin_actions(kind)
                        .get(id as usize)
                        .copied()
                        .unwrap_or("Unknown action");
                    format!(
                        "{name} on {location}, audio insert {} (id {id}, intArg {int_arg}, floatArg {float_arg})",
                        slot + 1
                    )
                }
                ProcessorCommand::RestartArp => {
                    format!("Restart the Arp on {location}, MIDI effect {}", slot + 1)
                }
            };
            (
                format!("{detail}? This changes live processing and cannot be undone."),
                "Run command",
            )
        }
        PlaybackAction::Recorder(action) => recorder::prompt(session, action, label),
        PlaybackAction::SetLoopRecordMode { replace } => (
            if replace {
                "Replace existing MIDI notes when recording in a loop?"
            } else {
                "Keep existing MIDI notes and overdub when recording in a loop?"
            }
            .into(),
            "Change recording mode",
        ),
        PlaybackAction::AuditionRhythmVoice {
            track,
            voice,
            velocity,
        } => {
            let action = ndms_mcp::RhythmAudition {
                track,
                voice,
                velocity,
            };
            (
                format!(
                    "Play the Rhythm {} voice on {} at {:.0}% velocity? This replaces the current sample preview.",
                    action.voice_name(),
                    label(track),
                    velocity * 100.
                ),
                "Preview voice",
            )
        }
        PlaybackAction::PreviewFile { .. } => (
            "Play this sample on the active output? This replaces the current sample preview."
                .into(),
            "Preview sample",
        ),
        PlaybackAction::StopPreview => {
            ("Stop this script’s sample preview?".into(), "Stop preview")
        }
        Transport(T::Play) => (
            "Start playback? This may connect to an audio device.".into(),
            "Play",
        ),
        Transport(T::Stop) => (
            "Stop playback? A second stop returns to beat 0.".into(),
            "Stop",
        ),
        Transport(T::Seek { beat }) => (format!("Move the playhead to beat {beat}?"), "Seek"),
        Session(S::LaunchScene { scene }) => (
            format!("Launch scene {}? This can start playback.", scene + 1),
            "Launch scene",
        ),
        Session(S::LaunchSlot {
            track,
            scene,
            velocity,
        }) => (
            format!(
                "Launch {} in scene {} at velocity {velocity}? This can start playback.",
                label(track),
                scene + 1
            ),
            "Launch slot",
        ),
        Session(S::StopScene { scene }) => (
            format!("Stop Session clips in scene {}?", scene + 1),
            "Stop scene",
        ),
        Session(S::StopSlot { track }) => (
            format!("Stop the Session clip on {}?", label(track)),
            "Stop slot",
        ),
        Session(S::ReleaseSlot { track, scene }) => (
            format!("Release {} in scene {}?", label(track), scene + 1),
            "Release slot",
        ),
        Session(S::StopAll) => ("Stop all Session clips?".into(), "Stop clips"),
        Session(S::BackToArrangement { track }) => (
            format!(
                "Return {} to the Arrangement?",
                track.map_or_else(|| "all tracks".into(), label)
            ),
            "Return",
        ),
        Session(S::CancelSlot { track, scene }) => (
            format!(
                "Cancel the queued launch on {} in scene {}, including any child tracks?",
                label(track),
                scene + 1
            ),
            "Cancel launch",
        ),
        Session(S::CancelScene { scene }) => (
            format!(
                "Cancel the queued launches in scene {}, including individually queued slots?",
                scene + 1
            ),
            "Cancel launch",
        ),
    }
}

impl crate::Desktop {
    pub(crate) fn poll_script_voice(&mut self, ctx: &Context) {
        let Some(Ok(Completion {
            effect:
                CompletionEffect::PreparingVoice {
                    stamp,
                    epoch,
                    source,
                    pcm,
                },
            ..
        })) = &self.scripts.feedback
        else {
            return;
        };
        let current = self.script_confirmation_allowed()
            && self.script_playback_allowed(false)
            && self.playback.transport_epoch == *epoch
            && self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.session.stamp() == *stamp);
        if !current {
            self.scripts.feedback = Some(Err(
                "The project or output changed before the Rhythm preview.".into(),
            ));
            return;
        }
        let audio = match pcm.try_recv() {
            Ok(Ok(audio)) => audio,
            Err(mpsc::TryRecvError::Empty) => return,
            _ => {
                self.scripts.feedback = Some(Err("Could not prepare the Rhythm voice.".into()));
                return;
            }
        };
        let source = *source;
        let session = &self.workspace.as_ref().expect("current project").session;
        let result = self.scripts.verified_review(session).and_then(|review| {
            if review.bundle.fingerprint() != source
                || !review
                    .approval
                    .as_ref()
                    .is_some_and(|host| host.is_approved(source))
            {
                return Err("Script approval was revoked.".into());
            }
            review.audition = Some(self.playback.start_sample_preview(
                Arc::new(audio.frames),
                audio.sample_rate,
                0,
                false,
                1.0,
            )?);
            Ok(())
        });
        if let Err(error) = result {
            self.scripts.feedback = Some(Err(error));
        } else if let Some(Ok(done)) = &mut self.scripts.feedback {
            done.effect = CompletionEffect::Playback;
        }
        ctx.request_repaint();
    }

    pub(crate) fn resolve_script_transport(
        &mut self,
        action: &ScriptAction,
        ctx: &Context,
        allowed: bool,
    ) {
        use ndms_session::TransportCommand;
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return;
        };
        let can_play = self.play_ready();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let playback = &mut self.playback;
        let recording = &mut self.recording;
        let scripts = &mut self.scripts;
        scripts.feedback = Some((|| {
            let RunConfirmation { run, staged, .. } = scripts
                .confirmation
                .take_if(|pending| pending.id == id && pending.staged.transport_action().is_some())
                .ok_or("This playback request is no longer pending.")?;
            let end = workspace.end_beat();
            let session = &mut workspace.session;
            if !allowed || action.stamp != session.stamp() || run.stamp != session.stamp() {
                return Err(
                    "Playback request discarded. Review the current project and transport.".into(),
                );
            }
            let review = scripts.verified_review(session)?;
            let host = review
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let live = ScriptTransport {
                playing: playback.playing,
                position_beats: playback.beat,
                loop_record_replace: recording.loop_record_replace(),
                ..Default::default()
            };
            let mut effect = CompletionEffect::Playback;
            let queue_revision = staged.queue_revision();
            host.commit_transport_action(
                session,
                staged,
                &run.cancel,
                playback.transport_epoch,
                live,
                &mut |session, request| {
                    match request {
                        PlaybackAction::Recorder(_) => {
                            return Err(ScriptError::Input(
                                "confirm recording with the project owner",
                            ));
                        }
                        PlaybackAction::SetLoopRecordMode { replace } => {
                            recording
                                .set_loop_record_mode(replace)
                                .map_err(|error| ScriptError::Rejected(error.to_string()))?;
                        }
                        PlaybackAction::AuditionRhythmVoice {
                            track,
                            voice,
                            velocity,
                        } => {
                            if !playback.browser_preview_output_available() {
                                return Err(ScriptError::Input(
                                    "Connect an audio output to hear the Rhythm preview.",
                                ));
                            }
                            let action = ndms_mcp::RhythmAudition {
                                track,
                                voice,
                                velocity,
                            };
                            effect = CompletionEffect::PreparingVoice {
                                stamp: session.stamp(),
                                epoch: playback.transport_epoch,
                                source: review.bundle.fingerprint(),
                                pcm: crate::playback::render_rhythm_preview(ctx, session, action)
                                    .map_err(ScriptError::Rejected)?,
                            };
                        }
                        PlaybackAction::PreviewFile { .. } => {
                            let sample = run
                                .sample
                                .as_ref()
                                .ok_or(ScriptError::Input("The selected sample expired."))?;
                            review.audition = Some(sample.audition(playback)?);
                        }
                        PlaybackAction::StopPreview => review.audition = None,
                        PlaybackAction::Device {
                            track,
                            slot,
                            command,
                        } => {
                            let pending = playback
                                .script_device_action(session, track, slot, command)
                                .map_err(ScriptError::Rejected)?;
                            review.device_command = Some(pending.permit);
                            effect = CompletionEffect::AwaitingPlayback(pending.reply);
                        }
                        PlaybackAction::Session(action) => {
                            let reply = playback
                                .script_session_action(session, action, queue_revision)
                                .map_err(ScriptError::Rejected)?;
                            effect = CompletionEffect::AwaitingPlayback(reply);
                        }
                        PlaybackAction::Transport(TransportCommand::Play) => playback
                            .request_play(ctx, session, &workspace.song.tempo, end, can_play)
                            .map_err(ScriptError::Rejected)?,
                        PlaybackAction::Transport(TransportCommand::Stop) => playback.stop(),
                        PlaybackAction::Transport(TransportCommand::Seek { beat }) => {
                            playback.seek(beat)
                        }
                    }
                    Ok(())
                },
            )
            .map(|outcome| Completion { outcome, effect })
            .map_err(|error| error.to_string())
        })());
        ctx.request_repaint();
    }
}

impl ScriptPanel {
    pub(crate) fn shutdown(&mut self, shutdown: &mut crate::shutdown::Shutdown) {
        if let Some(check) = self.pending_approval.take() {
            shutdown.watch("script verification", move || {
                crate::shutdown::received(&check.result, |_| false)
            });
        }
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
            shutdown.watch("script", move || {
                crate::shutdown::received(&pending.result, |error| {
                    matches!(error, ScriptError::Cancelled)
                })
            });
        }
        self.reset();
    }

    pub(crate) fn reset(&mut self) {
        self.clear_mcp_publication();
        if let Some(review) = &mut self.review {
            review.revoke();
        }
        let mut library = std::mem::take(&mut self.library);
        library.close();
        *self = Self {
            library,
            remembered: std::mem::take(&mut self.remembered),
            record_version_history: self.record_version_history,
            ..Self::default()
        };
    }

    pub(crate) fn with_state_root(root: Option<&std::path::Path>) -> Self {
        Self {
            library: library::Library::new(root),
            remembered: remembered::Store::new(root),
            ..Self::default()
        }
    }

    fn sync_project(&mut self, session: &ProjectSession) {
        self.clear_stale_draft(session.stamp());
        self.follow_scripts(session);
        let generation = session.stamp().generation;
        let root = session.document().root();
        if !self
            .scope
            .as_ref()
            .is_some_and(|(previous, path)| *previous == generation && path == root)
        {
            self.reset();
            self.scope = Some((generation, root.to_path_buf()));
            self.mcp_drafts = authoring::Pending::load(session);
            if let Err(error) = self.remembered.load() {
                self.feedback = Some(Err(format!(
                    "Could not read local script approvals. {error}"
                )));
            }
        }
        if let Some(review) = &mut self.review
            && review
                .share_samples
                .take_if(|scope| !scope.is_current())
                .is_some()
        {
            review.sample_import = None;
            review.audition = None;
            self.confirmation = None;
            self.feedback = None;
        }
        self.listening.end_samples(|samples| !samples.is_current());
    }

    pub(crate) fn assistant_tools(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
    ) -> Option<PaletteTool> {
        let tools = self.palette_tools(session);
        if tools.is_empty() {
            return None;
        }
        ui.collapsing(loc("Project tools"), |ui| {
            ui.label(loc(
                "Review and run a tool locally. No tool data goes to the model.",
            ));
            let mut selected = None;
            for tool in tools {
                if ui
                    .button(&tool.title)
                    .on_hover_text(&tool.declaration.description)
                    .clicked()
                {
                    selected = Some(tool);
                }
            }
            selected
        })
        .body_returned
        .flatten()
    }

    pub(crate) fn palette_tools(&self, session: &ProjectSession) -> Vec<PaletteTool> {
        let mut tools: Vec<_> = self.palette_tool(session).into_iter().collect();
        for (key, tool) in self.retained_tools(session) {
            let bundle = &tool.bundle;
            if tools
                .iter()
                .any(|item| item.reference == bundle.reference())
            {
                continue;
            }
            tools.push(PaletteTool {
                title: display_source(bundle.name()),
                stable_id: bundle.unambiguous_id(session),
                declaration: tool.declaration.clone(),
                stamp: session.stamp(),
                reference: bundle.reference().to_owned(),
                fingerprint: bundle.fingerprint(),
                kept: Some(key),
            });
        }
        tools
    }

    fn name_clash(&self, bundle: &BundleScript, tool: &ToolDeclaration) -> Option<String> {
        Self::name_clash_in(&self.project_trust, &self.kept, bundle, tool)
    }

    fn name_clash_in(
        project_trust: &project_trust::ProjectTrust,
        kept: &[Arc<ScriptPublication>],
        bundle: &BundleScript,
        tool: &ToolDeclaration,
    ) -> Option<String> {
        let published = kept
            .iter()
            .filter(|kept| !kept.bundle.same_item(bundle))
            .map(|kept| &kept.declaration);
        project_trust.name_clash(bundle, tool, published)
    }

    fn retained_tools<'a>(
        &'a self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = (KeptPaletteTool, ToolRef<'a>)> {
        self.kept
            .iter()
            .filter_map(|publication| {
                Some((
                    KeptPaletteTool::Mcp(Arc::downgrade(publication)),
                    ToolRef {
                        host: &publication.host,
                        bundle: publication.palette_bundle(session)?,
                        declaration: &publication.declaration,
                    },
                ))
            })
            .chain(self.project_trust.local_tools(session))
    }

    pub(crate) fn keyboard_tools(&self, session: &ProjectSession) -> Vec<PaletteTool> {
        let mut tools = self.palette_tools(session);
        let mut ids = BTreeMap::new();
        for id in tools.iter().filter_map(|tool| tool.stable_id) {
            *ids.entry(id).or_insert(0) += 1;
        }
        tools.retain(|tool| tool.stable_id.is_some_and(|id| ids[&id] == 1));
        tools
    }

    fn palette_tool(&self, session: &ProjectSession) -> Option<PaletteTool> {
        let review = self.review.as_ref()?;
        let fingerprint = review.bundle.fingerprint();
        let inspection = review.inspection.as_ref()?;
        if !review.approval.as_ref()?.is_approved(fingerprint)
            || inspection.fingerprint != fingerprint
            || review.verify(session).is_err()
        {
            return None;
        }
        let declaration = inspection.tool.clone()?;
        if self.name_clash(&review.bundle, &declaration).is_some() {
            return None;
        }
        Some(PaletteTool {
            title: display_source(review.bundle.name()),
            stable_id: review.bundle.unambiguous_id(session),
            declaration,
            stamp: session.stamp(),
            reference: review.bundle.reference().to_owned(),
            fingerprint,
            kept: None,
        })
    }

    fn retained_tool<'a>(
        &'a self,
        tool: &KeptPaletteTool,
        session: &ProjectSession,
    ) -> Result<ToolRef<'a>, String> {
        self.retained_tools(session)
            .find_map(|(key, item)| (&key == tool).then_some(item))
            .ok_or_else(|| "The kept tool changed or its approval ended.".into())
    }

    pub(crate) fn tools_for(&self, bundle: &BundleScript) -> Vec<Arc<CallableTool>> {
        if bundle.project_index().is_none() {
            return Vec::new();
        }
        self.script_calls.clone()
    }

    fn tools_changed(&mut self) {
        // Drop dependent patch grants too, so they cannot break unrelated runs or revive later.
        while let Some(index) = self.script_calls.iter().position(|tool| {
            self.kept
                .iter()
                .find(|p| p.bundle.stable_id() == Some(tool.id()))
                .is_none_or(|p| Review::patch_error(&p.bundle, &self.script_calls).is_some())
        }) {
            self.script_calls.remove(index);
        }
        if let Some(review) = &mut self.review
            && review.bundle.project_index().is_some()
        {
            review.validation_error = Review::patch_error(&review.bundle, &self.script_calls);
            if review.inspection.as_ref().is_some_and(|inspection| {
                !inspection.listeners.is_empty()
                    && !inspection.retains_tool_grants(&self.script_calls)
            }) {
                review.inspection = None;
            }
        }
        self.listening.end_tool_grants(&self.script_calls);
        if let Some(draft) = &mut self.draft {
            draft.tools_changed();
        }
    }

    pub(crate) fn mcp_publications(&self) -> impl Iterator<Item = &Arc<ScriptPublication>> + Clone {
        self.kept
            .iter()
            .chain(self.review.as_ref().and_then(|r| r.publication.as_ref()))
    }

    pub(crate) fn verify_publications(&mut self, session: &ProjectSession) -> Result<(), String> {
        let mut result = Ok(());
        self.kept.retain_mut(|p| {
            match p.bundle.verified_relocation(session) {
                Ok(Some(bundle)) => Arc::make_mut(p).bundle = bundle,
                Ok(None) => {}
                Err(error) => {
                    p.host.revoke(p.bundle.fingerprint());
                    result = Err(error.to_string());
                    return false;
                }
            }
            true
        });
        let previous = self.script_calls.len();
        self.script_calls.retain(|tool| {
            self.kept
                .iter()
                .any(|p| p.bundle.unambiguous_id(session) == Some(tool.id()))
        });
        if previous != self.script_calls.len() {
            self.tools_changed();
        }
        if let Some(review) = &self.review
            && review.publication.is_some()
            && let Err(error) = review.verify(session)
        {
            self.revoke_review();
            result = Err(error);
        }
        result
    }

    fn withdraw_kept(
        kept: &mut Vec<Arc<ScriptPublication>>,
        calls: &mut Vec<Arc<CallableTool>>,
        item: &BundleScript,
    ) {
        kept.retain(|p| {
            if !p.bundle.same_item(item) {
                return true;
            }
            calls.retain(|c| Some(c.id()) != p.bundle.stable_id());
            p.host.revoke(p.bundle.fingerprint());
            false
        });
    }

    pub(crate) fn mcp_source_share<'a>(
        &'a self,
        session: &'a ProjectSession,
    ) -> Option<SourceShare<'a>> {
        let review = self.review.as_ref().filter(|review| review.share_source)?;
        let entry = entries(session.document())
            .get(review.bundle.project_index()?)
            .filter(|entry| authoring::has_editable_id(entry))?;
        let id = entry["id"].as_str()?;
        Some(SourceShare {
            bundle: &review.bundle,
            declaration: review.shareable_declaration()?,
            id,
            draft: self.proposal(id),
        })
    }

    pub(crate) fn clear_mcp_source_share(&mut self) {
        if let Some(review) = &mut self.review {
            review.share_source = false;
        }
    }

    pub(crate) fn clear_mcp_publication(&mut self) {
        if !self.script_calls.is_empty() {
            self.script_calls.clear();
            self.tools_changed();
        }
        for p in self.kept.drain(..) {
            p.host.revoke(p.bundle.fingerprint());
        }
        if let Some(review) = &mut self.review {
            review.publication = None;
        }
    }

    pub(crate) fn suspend_interaction(&mut self) {
        self.suspend_for_capture(false);
    }

    pub(crate) fn suspend_for_capture(&mut self, keep_recorder: bool) {
        self.clear_host_tools();
        self.project_trust.suspend();
        // Shared samples end with the panel. Every other listener goes on, as in Nota's
        // MainWindow.Scripts.cs 74-84.
        self.listening.end_samples(|_| true);
        if !keep_recorder
            || !self.confirmation.as_ref().is_some_and(|confirmation| {
                matches!(
                    confirmation.staged.transport_action(),
                    Some(PlaybackAction::Recorder(_))
                )
            })
        {
            self.confirmation = None;
        }
        self.theme_previews.clear();
        if self.preparing_voice() || (!keep_recorder && self.awaiting_recorder()) {
            self.feedback = None;
        }
        if let Some(review) = &mut self.review {
            review.audition = None;
            review.appearance = appearance::Access::default();
            review.multisample = None;
            if review.share_samples.take().is_some() {
                review.sample_import = None;
                if !keep_recorder || !self.awaiting_recorder() {
                    self.feedback = None;
                }
            }
        }
        if let Some(run) = &mut self.pending {
            if matches!(run.purpose, Purpose::Run) {
                run.purpose = Purpose::ClosedRun;
            } else if matches!(run.purpose, Purpose::Annotation(_))
                || (!keep_recorder && matches!(run.purpose, Purpose::Recorder))
            {
                run.cancel.cancel();
            }
        }
    }

    fn close_review(&mut self) {
        if let Some(review) = &mut self.review
            && self.project_trust.approval(&review.bundle).is_some()
        {
            review.approval = None;
        }
        self.revoke_review();
        self.review = None;
    }

    fn revoke_approval(&mut self) {
        if let Some(review) = &self.review {
            self.project_trust.revoke(&review.bundle);
            if review.approval.is_some() {
                Self::withdraw_kept(&mut self.kept, &mut self.script_calls, &review.bundle);
            }
        }
        self.revoke_review();
    }

    pub(crate) fn revoke_review(&mut self) {
        self.clear_host_tools();
        if self.awaiting_recorder() {
            self.feedback = None;
        }
        self.project_trust.close();
        self.cancel_midi_tools();
        self.end_reviewed_watches();
        self.confirmation = None;
        if let Some(approval) = &mut self.pending_approval {
            approval.cancelled = true;
        }
        if let Some(review) = &mut self.review {
            review.revoke();
        }
        // A check of another approved script goes on. It ends by itself if that approval ends.
        if let Some(pending) = self.pending.as_ref().filter(|run| !run.is_reinspection()) {
            pending.cancel.cancel();
        }
    }

    pub(crate) fn show_custom_trust(
        ui: &mut Ui,
        reviews: crate::custom_devices::Reviews<'_>,
    ) -> Option<crate::custom_devices::ReviewTarget> {
        let count = reviews.pending.len();
        let label = if count == 1 {
            "1 custom device awaiting approval".to_owned()
        } else {
            format!("{count} custom devices awaiting approval")
        };
        let pending = Self::custom_review_list(ui, &reviews.pending, label, "custom-device-trust");
        let approved = Self::custom_review_list(
            ui,
            &reviews.approved_master,
            "Approved Master custom effects",
            "custom-master-approvals",
        );
        let racks = Self::custom_review_list(
            ui,
            &reviews.approved_racks,
            "Approved rack custom effects",
            "custom-rack-approvals",
        );
        pending.or(approved).or(racks)
    }

    fn custom_review_list(
        ui: &mut Ui,
        devices: &[&crate::custom_devices::ReviewTarget],
        label: impl Into<egui::WidgetText>,
        id: &str,
    ) -> Option<crate::custom_devices::ReviewTarget> {
        if devices.is_empty() {
            return None;
        }
        let mut review = None;
        egui::CollapsingHeader::new(label)
            .id_salt(id)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt(("custom-device-reviews", id))
                    .max_height(110.0)
                    .show_rows(ui, 28.0, devices.len(), |ui, rows| {
                        for &target in &devices[rows] {
                            ui.push_id(target.location, |ui| {
                                let label = format!("Review {}", target.label);
                                if ui
                                    .add(theme::quiet_button(&label).truncate())
                                    .on_hover_text(label)
                                    .clicked()
                                {
                                    review = Some(target.clone());
                                }
                            });
                        }
                    });
            });
        review
    }

    pub(crate) fn source_shortcut(
        &self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> Option<ScriptAction> {
        if self.source_editor.is_none() || self.source_editor != crate::focused_text(ctx) {
            return None;
        }
        let mut intent = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                if !modifiers.matches_exact(egui::Modifiers::CTRL)
                    && !modifiers.matches_exact(egui::Modifiers::COMMAND)
                {
                    return true;
                }
                match key {
                    egui::Key::S if self.draft.is_some() => {
                        if !repeat {
                            intent = Some(if self.has_manual_editor() {
                                Intent::ContinueDraft
                            } else {
                                Intent::SaveDraft
                            });
                        }
                    }
                    egui::Key::Enter if self.draft.is_none() || self.has_manual_editor() => {
                        if !repeat {
                            if self.pending.as_ref().is_some_and(Pending::can_stop_script) {
                                intent = Some(Intent::Cancel);
                            } else if !self.busy()
                                && self.has_manual_editor()
                                && !self.reviewing_editor()
                            {
                                intent = Some(Intent::ContinueDraft);
                            } else if !self.busy()
                                && self.review.as_ref().is_some_and(|review| {
                                    review.approval.is_some()
                                        && review.run_enabled(entries(session.document()))
                                })
                            {
                                intent = Some(Intent::Run);
                            }
                        }
                    }
                    _ => return true,
                }
                false
            });
        });
        intent.map(|intent| ScriptAction {
            stamp: session.stamp(),
            intent,
        })
    }

    fn show_picker(&mut self, ui: &mut Ui, scripts: &[Value], busy: bool) -> Option<Intent> {
        let mut intent = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("New script or tool")))
                .clicked()
            {
                intent = Some(Intent::New);
            }
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("New tool patch")))
                .clicked()
            {
                intent = Some(Intent::NewPatch);
            }
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("Import .notatool…")))
                .clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_title("Import a Nota tool")
                    .add_filter("Nota tool", &["notatool"])
                    .pick_file()
            {
                intent = Some(Intent::Import(path));
            }
            if let Some(notice) = self.authoring_notice {
                ui.colored_label(theme::GREEN, notice);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(loc("Find scripts"))
                    .desired_width(165.),
            );
            if !self.search.is_empty() && ui.button(loc("Clear search")).clicked() {
                self.search.clear();
            }
        });
        let query = self.search.trim().to_lowercase();
        self.library
            .show(ui, busy, &query, self.review.as_ref(), &mut intent);
        ui.label(theme::secondary(
            loc("Approve only code you trust. Remembering saves the reviewed text on this PC and rechecks it when you open the project or library. MCP sharing stays separate."),
        ));
        if scripts.is_empty() {
            ui.label(loc("This project has no embedded scripts."));
        } else {
            if ui
                .add_enabled(!busy, theme::quiet_button(loc("Review project scripts")))
                .clicked()
            {
                intent = Some(Intent::ReviewProject);
            }
            let mut filtered: Vec<_> = scripts
                .iter()
                .enumerate()
                .filter_map(|(index, item)| {
                    let name = Entry(item).label().to_lowercase();
                    name.contains(&query).then_some((name, index))
                })
                .collect();
            filtered.sort_unstable();
            if filtered.is_empty() {
                ui.label(loc("No matching project scripts."));
            }
            theme::panel(theme::WELL, 8, 4).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("embedded-scripts")
                    .max_height(110.0)
                    .show_rows(ui, 30.0, filtered.len(), |ui, rows| {
                        for (_, index) in &filtered[rows] {
                            let index = *index;
                            let entry = Entry(&scripts[index]);
                            let supported = entry.kind();
                            ui.push_id(index, |ui| {
                                ui.horizontal(|ui| {
                                    let selected = self.review.as_ref().is_some_and(|review| {
                                        review.bundle.project_index() == Some(index)
                                    });
                                    let verb = if selected { "Reload" } else { "Review" };
                                    let label = format!("{verb} {}", entry.label());
                                    let response = ui
                                        .add_enabled(
                                            self.pending.is_none()
                                                && self.confirmation.is_none()
                                                && supported.is_ok(),
                                            theme::quiet_button(verb),
                                        )
                                        .on_hover_text(&label);
                                    response.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Button,
                                            response.enabled(),
                                            &label,
                                        )
                                    });
                                    if response.clicked() {
                                        intent = Some(Intent::Review(index));
                                    }
                                    if authoring::has_editable_id(entry.0)
                                        && ui
                                            .add_enabled(
                                                !busy && supported.is_ok(),
                                                theme::quiet_button(loc("Edit")),
                                            )
                                            .on_hover_text(format!("Edit {}", entry.label()))
                                            .clicked()
                                    {
                                        intent = Some(Intent::Edit(index));
                                    }
                                    let status = loc(self.row_status(entry, index));
                                    let label = format!(
                                        "{} · {status} · {}",
                                        entry.label(),
                                        supported.unwrap_or("Unsupported")
                                    );
                                    ui.add(egui::Label::new(theme::strong(label, 13.0)).truncate());
                                });
                            });
                        }
                    });
            });
        }
        intent
    }

    fn row_status(&self, entry: Entry<'_>, index: usize) -> &'static str {
        if let Err(reason) = entry.kind() {
            return reason;
        }
        if entry.0["id"]
            .as_str()
            .is_some_and(|id| self.has_mcp_draft(id))
        {
            return "Draft";
        }
        if !entry.enabled() {
            return "Disabled";
        }
        if self.listening.project_script(index) {
            return "Listening";
        }
        if let Some(review) = self
            .review
            .as_ref()
            .filter(|review| review.bundle.project_index() == Some(index))
        {
            if self.confirmation.is_some() {
                return "Confirm";
            }
            if self.pending.is_some() {
                return "Running";
            }
            if review.validation_error.is_some()
                || review.source_error.is_some()
                || review.failed_block.is_some()
            {
                return "Error";
            }
            if let Some(inspection) = &review.inspection {
                if inspection
                    .tool
                    .as_ref()
                    .is_some_and(|t| t.can == ToolAccess::Destroy)
                {
                    return "Destructive";
                }
                if !inspection.listeners.is_empty() {
                    return "Listens";
                }
            }
            if review.approval.is_some() {
                return "Approved";
            }
        }
        if self.project_trust.approved(index) {
            return "Approved";
        }
        "Not approved"
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        mcp_scripting_available: bool,
        mcp_server: Option<&McpServer>,
        analysis: &crate::analysis::AnalysisPanel,
        shared_device: Option<DeviceId>,
    ) -> Option<ScriptAction> {
        self.sync_project(session);
        self.source_editor = None;
        if self.project_trust.is_open() {
            return self
                .project_trust
                .show(ui, session, &self.remembered)
                .map(|intent| ScriptAction {
                    stamp: session.stamp(),
                    intent,
                });
        }
        if let Some(bundle) = self.show_listening(ui, session) {
            return Some(ScriptAction {
                stamp: session.stamp(),
                intent: Intent::StopListening(bundle),
            });
        }
        if !self.kept.is_empty() {
            let mut withdraw = None;
            ui.label(theme::secondary(loc(
                "Kept on local MCP until withdrawn, edited, or MCP stops",
            )));
            for p in &self.kept {
                let index = p.bundle.reference();
                ui.push_id(("kept-tool", index), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let access = if p.declaration.can == ToolAccess::Read {
                            "read"
                        } else {
                            "read and change"
                        };
                        ui.label(format!("{} ({access})", p.declaration.mcp_name()));
                        let id = p.bundle.unambiguous_id(session);
                        let mut allowed = self.script_calls.iter().any(|call| Some(call.id()) == id);
                        if ui.add_enabled(allowed || (id.is_some() && !self.busy()), egui::Checkbox::new(&mut allowed, "Allow calls from approved project scripts"))
                            .on_hover_text(loc("Includes approved project tools invoked through local MCP. Withdraw to end access."))
                            .changed()
                        {
                            withdraw = Some(Intent::SetCallable(p.clone(), allowed));
                        }
                        if ui.add(theme::quiet_button(loc("Withdraw"))).clicked() {
                            withdraw = Some(Intent::WithdrawKept(p.clone()));
                        }
                    });
                });
            }
            if let Some(intent) = withdraw {
                return Some(ScriptAction {
                    stamp: session.stamp(),
                    intent,
                });
            }
        }
        let mut intent = None;
        self.show_mcp_draft(ui, session, &mut intent);
        let busy = self.busy();
        let scripts = entries(session.document());
        intent = self.show_item_menu(ui, session, busy).or(intent);
        let can_run_patch = !busy
            && self.reviewing_editor()
            && self
                .review
                .as_ref()
                .is_some_and(|review| review.approval.is_some() && review.run_enabled(scripts));
        if let Some(draft) = &mut self.draft {
            intent = ui
                .add_enabled_ui(!busy, |ui| {
                    draft.show(
                        ui,
                        self.library.available(),
                        session,
                        &self.script_calls,
                        &mut self.source_editor,
                        can_run_patch,
                    )
                })
                .inner
                .or(intent);
            self.invalidate_edited_review();
            if let Some(notice) = self.authoring_notice {
                ui.colored_label(theme::GREEN, notice);
            }
            if !self.reviewing_editor() {
                self.console.show(ui);
                if let Some(Err(error)) = &self.feedback {
                    ui.colored_label(theme::DANGER, display_source(error));
                }
                return intent.map(|intent| ScriptAction {
                    stamp: session.stamp(),
                    intent,
                });
            }
        } else {
            intent = self.show_picker(ui, scripts, busy).or(intent);
        }
        if let Some(review) = &mut self.review {
            let previous = self.remembered.previous(session, &review.bundle);
            if self.draft.is_none() {
                self.source_editor = Some(review.show_source(ui, previous));
            } else if review.approval.is_none() {
                ui.label(loc("Review the saved bytes before approval"));
                review.show_source(ui, previous);
            }
            if previous.is_some() {
                if review.approval.is_some() && self.project_trust.remembered(&review.bundle) {
                    ui.label(loc("Remembered on this PC"));
                } else if ui
                    .add_enabled(!busy, theme::quiet_button(loc("Forget saved approval")))
                    .clicked()
                {
                    intent = Some(Intent::Revoke);
                }
            }
            let enabled = review.run_enabled(scripts);
            if let Some(error) = &review.validation_error {
                ui.colored_label(theme::DANGER, error);
            }
            if review.approval.is_some() {
                let mut share = review.share_versions.is_some();
                if ui
                    .checkbox(
                        &mut share,
                        "Share version IDs and dates with this local script",
                    )
                    .on_hover_text(loc(
                        "Run only. Paths, labels and notes stay private. No MCP access.",
                    ))
                    .changed()
                {
                    review.share_versions = share.then(|| Arc::new(()));
                }
                if let Some(voice) = &review.audition
                    && (voice.position_seconds().is_none()
                        || ui.button(loc("Stop script preview")).clicked())
                {
                    review.audition = None;
                }
                if review.bundle.kind() == BundleScriptKind::JavaScript {
                    review.appearance.controls(ui);
                    self.theme_previews.show(ui);
                    ui.add_enabled_ui(enabled && !busy && review.multisample.is_none(), |ui| {
                        crate::mcp_host::mosaic_import::Selection::script_controls(
                            ui,
                            session.stamp(),
                            &mut review.mosaic_import,
                        );
                    });
                }
                review
                    .host_tools
                    .controls(ui, mcp_server, session.stamp(), self.host_job.as_ref());
                let publication = mcp_server.and_then(McpServer::script_sample_publication);
                if review.bundle.kind() == BundleScriptKind::JavaScript {
                    ui.add_enabled_ui(enabled && !busy && review.mosaic_import.is_none(), |ui| {
                        samples::MultisampleSelection::choose(
                            ui,
                            publication.as_ref(),
                            analysis,
                            session.stamp(),
                            &mut review.multisample,
                            #[cfg(unix)]
                            self.multisample_destination.as_ref(),
                        );
                    });
                }
                if let Some(publication) = publication {
                    let mut share = review.share_samples.is_some();
                    if ui
                        .add_enabled(
                            enabled && (!busy || share),
                            egui::Checkbox::new(&mut share, "Share approved sample metadata with this local script"),
                        )
                        .on_hover_text(loc("Applies to local runs and event watches. Only shared labels, metadata and opaque references are returned."))
                        .changed()
                    {
                        review.sample_import = None;
                        review.audition = None;
                        review.share_samples = share.then(|| Arc::new(publication));
                        self.listening
                            .share_samples(&review.bundle, review.share_samples.as_ref());
                        if !share {
                            self.confirmation = None;
                            self.feedback = None;
                        }
                    }
                    if let Some(scope) = &review.share_samples {
                        ui.add_enabled_ui(enabled && !busy, |ui| {
                            samples::choose(ui, scope, analysis, &mut review.sample_import);
                        });
                    }
                }
            }
            ui.horizontal(|ui| {
                if review.approval.is_some() {
                    if ui.add(theme::quiet_button(loc("Revoke approval"))).clicked() {
                        intent = Some(Intent::Revoke);
                    }
                    if ui
                        .add_enabled(enabled && !busy, theme::quiet_button(loc("Inspect tool")))
                        .clicked()
                    {
                        intent = Some(Intent::Inspect);
                    }
                    let run = ui
                        .add_enabled(enabled && !busy, theme::primary_button("Run script"))
                        .on_hover_text(loc("Ctrl+Enter or ⌘+Enter in the source"));
                    crate::midi_monitor::tool_learn::menu(&run, session.stamp());
                    if run.clicked() {
                        intent = Some(Intent::Run);
                    }
                    if versions::can_annotate(session, &review.bundle)
                        && ui
                            .add_enabled(
                                enabled && !busy,
                                theme::quiet_button(loc("Run with version review")),
                            )
                            .on_hover_text(loc("Share version labels and notes for this run. Review one annotation, save or switch. Copies always require a new project destination."))
                            .clicked()
                    {
                        intent = Some(Intent::RunWithVersionReview);
                    }
                    let plug_in = shared_device.filter(|&id|session.plugin_id(id).is_ok_and(|id|id.is_some()));
                    if let Some(device) = plug_in
                        && mcp_scripting_available
                        && ui.add_enabled(enabled && !busy, theme::quiet_button(loc("Run with selected plug-in state")))
                            .on_hover_text(loc("Share only the selected plug-in’s saved state with this run. With restore permission, retain this snapshot until Scripts closes or access ends. State can contain private settings."))
                            .clicked()
                    {
                        intent = Some(Intent::RunWithPluginState(device));
                    }
                    let shared_custom_device=shared_device.filter(|_|plug_in.is_none());
                    if (shared_custom_device.is_some() || source_reads::selected_id(session, review).is_some())
                        && ui.add_enabled(enabled && !busy, theme::quiet_button(loc("Run with reviewed sources")))
                            .on_hover_text(loc("This run can read the reviewed script and selected approved Custom audio effect. Draft text stays private."))
                            .clicked()
                    {
                        intent = Some(Intent::RunWithSources(shared_custom_device));
                    }
                } else if let Some(approval) = &self.pending_approval {
                    if ui
                        .add_enabled(!approval.cancelled, theme::quiet_button(loc("Cancel approval")))
                        .clicked()
                    {
                        intent = Some(Intent::Revoke);
                    }
                    ui.spinner();
                    ui.label(if approval.cancelled {
                        "Finishing sandbox verification…"
                    } else {
                        "Verifying the script sandbox…"
                    });
                } else if ui
                    .add_enabled(
                        enabled && !busy,
                        theme::primary_button("Approve these bytes"),
                    )
                    .clicked()
                {
                    intent = Some(Intent::Approve);
                }
                if review.approval.is_none()
                    && self.pending_approval.is_none()
                    && self.remembered.available(session, &review.bundle)
                    && ui
                        .add_enabled(
                            enabled && !busy,
                            theme::quiet_button(loc("Approve and remember on this PC")),
                        )
                        .clicked()
                {
                    intent = Some(Intent::ApproveAndRemember);
                }
            });
            if let Some(confirmation) = &self.confirmation
                && let Some(request) = confirmation.staged.version_request()
            {
                if let Some(confirm) =
                    versions::review(ui, confirmation.id, request, session.is_dirty())
                {
                    intent = Some(Intent::ResolveVersion {
                        id: confirmation.id,
                        confirm,
                    });
                }
            } else if let Some(confirmation) = &self.confirmation {
                let labels = if let Some(request) = confirmation.theme.as_deref() {
                    let (message, button) = crate::mcp_host::appearance::prompt(request);
                    ui.strong(message);
                    [button, "Cancel"]
                } else if let Some((name, args)) = confirmation.staged.host_request() {
                    let completed = confirmation.staged.completed_host_requests();
                    if completed > 0 {
                        ui.strong(format!("Host request {}", completed + 1));
                        ui.label(loc("The script used earlier results. Cancelling stops here and keeps completed operations."));
                    }
                    host_tools::prompt(ui, name, args)
                } else if let Some(action) = confirmation.staged.midi_controller_action() {
                    use ndms_scripts::MidiControllerAction::*;
                    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                    if let Some(index) = action.mapping_index()
                        && let Some(label) = confirmation
                            .run
                            .controller
                            .as_ref()
                            .and_then(|scope| scope.mapping_label(index))
                    {
                        ui.strong(label);
                    }
                    let (message, label) = match action {
                        ReloadProfiles => (
                            "Reload the selected MIDI profile files and re-match all connected controllers?",
                            "Reload profiles",
                        ),
                        ClearActivity => (
                            "Clear recent activity for the selected MIDI input?",
                            "Clear activity",
                        ),
                        SetLearn(true) => (
                            "Arm MIDI Learn for the selected input? Choose a target in the MIDI monitor.",
                            "Arm MIDI Learn",
                        ),
                        SetLearn(false) => (
                            "Disarm MIDI Learn for the selected input?",
                            "Disarm MIDI Learn",
                        ),
                        RemoveMapping(index) => {
                            ui.strong(format!("MIDI mapping index {index}"));
                            (
                                "Remove this mapping from the selected input? It may be shared across projects. This cannot be undone.",
                                "Remove mapping",
                            )
                        }
                        SetMappingRange {
                            index,
                            min,
                            max,
                            invert,
                        } => {
                            ui.strong(format!(
                                "MIDI mapping index {index} · {min} to {max} · invert {invert}"
                            ));
                            (
                                "Change this mapping's range on the selected input? It may be shared across projects.",
                                "Change range",
                            )
                        }
                        ClearMappings => (
                            "Clear the selected input's learned MIDI mappings, including bindings shared across projects? This cannot be undone.",
                            "Clear mappings",
                        ),
                        SetController {
                            profile_id,
                            enabled,
                            pickup,
                            ..
                        } => {
                            if let Some(profile) = profile_id {
                                ui.label(format!("Profile: {profile}"));
                            }
                            if let Some(enabled) = enabled {
                                ui.label(format!("Monitoring: {enabled}"));
                            }
                            if let Some(pickup) = pickup {
                                ui.label(format!("Pickup: {pickup}"));
                            }
                            (
                                "Change the selected MIDI controller settings?",
                                "Change controller",
                            )
                        }
                        StepDevice { direction: 1, .. } => (
                            "Move controller focus to the next device on the selected track?",
                            "Next device",
                        ),
                        StepDevice { .. } => (
                            "Move controller focus to the previous device on the selected track?",
                            "Previous device",
                        ),
                        SetDeviceEnabled { enabled: true, .. } => (
                            "Resume monitoring the selected MIDI input?",
                            "Resume monitoring",
                        ),
                        SetDeviceEnabled { enabled: false, .. } => (
                            "Pause monitoring the selected MIDI input?",
                            "Pause monitoring",
                        ),
                    };
                    if action.removes_mappings() {
                        ui.colored_label(theme::DANGER, message);
                    } else {
                        ui.label(message);
                    }
                    [label, "Cancel"]
                } else if let Some(request) = confirmation.staged.transport_action() {
                    if matches!(request, PlaybackAction::PreviewFile { .. })
                        && let Some(sample) = &confirmation.run.sample
                    {
                        ui.strong(sample.label());
                    }
                    let (message, verb) = playback_prompt(session, request);
                    ui.label(message);
                    [verb, "Cancel"]
                } else if let Some((step, available)) = confirmation.staged.history_action() {
                    let verb = match step {
                        ndms_scripts::HistoryAction::Undo => "Undo",
                        ndms_scripts::HistoryAction::Redo => "Redo",
                    };
                    if available {
                        ui.colored_label(theme::DANGER, format!("{verb} one project edit?"));
                        ui.label(theme::secondary(loc(
                            "This can change an edit made outside this script.",
                        )));
                    } else {
                        ui.label(format!(
                            "{verb} is unavailable. The project will stay unchanged."
                        ));
                    }
                    [if available { verb } else { "Continue" }, "Cancel"]
                } else {
                    let operations = confirmation.staged.destructive_operations();
                    if let Some((track, zones)) = confirmation.staged.mosaic_destination() {
                        if let Some(label) = &confirmation.run.mosaic_label {
                            ui.strong(label);
                        }
                        ui.label(format!("Imported zones: {zones}"));
                        if let Some(index) = session.track_index(track) {
                            let name = session.document().manifest()["tracks"][index]["name"]
                                .as_str()
                                .unwrap_or("Mosaic");
                            ui.colored_label(
                                theme::DANGER,
                                format!(
                                    "Replace the Mosaic program on track {} ({name})?",
                                    index + 1
                                ),
                            );
                        } else {
                            ui.strong(loc(
                                "Import the selected instrument into a new Mosaic track?",
                            ));
                        }
                    }
                    let saves_presets = confirmation.staged.saves_multisample_presets();
                    if saves_presets
                        && let Some(paths) = confirmation
                            .run
                            .multisample
                            .as_ref()
                            .and_then(|review| review.preset_paths.as_ref())
                    {
                        ui.label(loc("Save generated presets and copies of their samples."));
                        ui.label(format!("Samples · {}", paths[0]));
                        ui.label(format!("Mosaic Packs · {}", paths[1]));
                        ui.small(loc("Project undo keeps the saved library files."));
                    }
                    if !operations.is_empty() {
                        ui.colored_label(
                            theme::DANGER,
                            format!("Destructive operations in this run: {}", operations.len()),
                        );
                    }
                    let mut counts = BTreeMap::new();
                    for &operation in operations {
                        *counts.entry(operation).or_insert(0) += 1;
                    }
                    for (operation, count) in counts {
                        ui.label(format!("{operation} × {count}"));
                    }
                    ui.label(theme::secondary(loc(
                        "Confirm to apply the entire run in one undo step.",
                    )));
                    if saves_presets {
                        ["Confirm edits and save presets", "Cancel"]
                    } else if operations.is_empty() {
                        ["Confirm import and edits", "Cancel"]
                    } else {
                        ["Confirm destructive edits", "Cancel destructive run"]
                    }
                };
                ui.push_id(confirmation.id, |ui| {
                    ui.horizontal(|ui| {
                        for (confirm, label) in [(true, labels[0]), (false, labels[1])] {
                            if ui.add(theme::quiet_button(label)).clicked() {
                                intent = Some(Intent::ResolveEdits {
                                    id: confirmation.id,
                                    confirm,
                                });
                            }
                        }
                    });
                });
            }
            if let Some(inspection) = review
                .inspection
                .as_ref()
                .filter(|inspection| inspection.stamp == session.stamp())
            {
                if let Some(tool) = &inspection.tool
                    && let Some(clash) =
                        Self::name_clash_in(&self.project_trust, &self.kept, &review.bundle, tool)
                {
                    ui.colored_label(theme::DANGER, display_source(&clash));
                }
                ui.collapsing(loc("Tool declaration"), |ui| {
                    if let Some(tool) = &inspection.tool {
                        let fingerprint = review.bundle.fingerprint();
                        let places = tool_info::Places {
                            local: enabled && review.approval.is_some(),
                            mcp: review.publication.is_some()
                                || self
                                    .kept
                                    .iter()
                                    .any(|kept| kept.bundle.fingerprint() == fingerprint),
                        };
                        tool_info::show(ui, tool, places);
                    } else {
                        ui.label(loc("This script declares no tool."));
                    }
                });
            }
            if let Some(watch) = self.listening.find(&review.bundle) {
                if let Some(action) = watch.show(ui, &self.listening, session) {
                    intent = Some(action);
                }
            } else if let Some(inspection) = review.inspection.as_ref()
                && !inspection.listeners.is_empty()
            {
                event_watch::show_declared(ui, &inspection.listeners);
                if ui
                    .add_enabled(
                        enabled
                            && !busy
                            && inspection.stamp == session.stamp()
                            && event_watch::has_supported_listener(inspection),
                        theme::quiet_button(loc("Start event watch")),
                    )
                    .clicked()
                {
                    intent = Some(Intent::StartWatch);
                }
                ui.label(theme::secondary(
                    loc("Watches playback, meter, tempo, sections, MIDI, selection and Session launches until you stop it. Restore previews appear here. Keep changes stay in the project without an Undo step."),
                ));
            }
            if review.shareable_declaration().is_some()
                && review
                    .bundle
                    .project_index()
                    .and_then(|index| scripts.get(index))
                    .is_some_and(authoring::has_editable_id)
            {
                let source_action = if review.share_source {
                    "Stop sharing source"
                } else {
                    "Share source with MCP"
                };
                if ui
                    .add_enabled(mcp_scripting_available, theme::quiet_button(source_action))
                    .on_hover_text(loc(
                        "Clients can read this source and the draft that waits for it.",
                    ))
                    .clicked()
                {
                    intent = Some(Intent::ToggleSourceShare);
                }
            }
            if let Some(publication) = &review.publication {
                ui.label(theme::secondary(format!(
                    "Available on local MCP as {}",
                    publication.declaration.mcp_name(),
                )));
                if ui
                    .add(theme::quiet_button(loc("Withdraw from MCP")))
                    .clicked()
                {
                    intent = Some(Intent::Unpublish);
                }
                if ui.add_enabled(!busy && mcp_scripting_available,
                    theme::quiet_button(loc("Keep published and close review"))).on_hover_text(
                        loc("Keep this tool callable until withdrawn, edited, or MCP stops. Stop sharing its source.")
                    ).clicked() {
                    intent = Some(Intent::KeepPublished);
                }
            } else if review.bundle.project_index().is_some()
                && let Some(tool) = review
                    .inspection
                    .as_ref()
                    .filter(|inspection| inspection.stamp == session.stamp())
                    .and_then(|inspection| inspection.tool.as_ref())
                    .filter(|tool| tool.can != ToolAccess::Destroy)
            {
                let permission = if tool.can == ToolAccess::Read {
                    "read the project"
                } else {
                    "read and change the project"
                };
                ui.label(theme::secondary(format!(
                    "Publishing lets local MCP clients call {} and {permission}.",
                    tool.mcp_name(),
                )));
                if ui
                    .add_enabled(
                        mcp_scripting_available,
                        theme::quiet_button(loc("Publish to MCP")),
                    )
                    .on_disabled_hover_text(loc(
                        "Start the local MCP server with the scripting toolset.",
                    ))
                    .clicked()
                {
                    intent = Some(Intent::Publish);
                }
            }
            ui.collapsing(loc("Script arguments"), |ui| {
                ui.label(theme::secondary(loc(
                    "JSON object. Omitted values use the script’s defaults.",
                )));
                ui.add_enabled_ui(!busy, |ui| {
                    crate::theme::text_edit(
                        ui,
                        egui::TextEdit::multiline(&mut review.arguments)
                            .code_editor()
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .char_limit(16 * 1024),
                    );
                });
            });
        }
        if let Some(job) = &self.host_job {
            ui.horizontal(|ui| {
                ui.spinner();
                let button = if job.reading_result() {
                    ui.label(loc("Host operation completed. Reading the script result…"));
                    "Cancel result"
                } else {
                    ui.label(loc("Waiting for the local host…"));
                    "Cancel request"
                };
                if ui.button(button).clicked() {
                    intent = Some(Intent::Cancel);
                }
            });
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                if let Some(pending) = &self.pending {
                    let cancelled = pending.cancel.is_cancelled();
                    let (label, enabled) =
                        if matches!(pending.purpose, Purpose::Inspect | Purpose::Reinspect(_)) {
                            ("Cancel inspection", !cancelled)
                        } else {
                            ("Stop script", pending.can_stop_script())
                        };
                    if ui
                        .add_enabled(enabled, theme::quiet_button(label))
                        .clicked()
                    {
                        intent = Some(Intent::Cancel);
                    }
                    ui.spinner();
                    ui.label(if cancelled {
                        "Stopping…"
                    } else if matches!(pending.purpose, Purpose::Inspect | Purpose::Reinspect(_)) {
                        "Inspecting in sandbox…"
                    } else {
                        "Running in sandbox…"
                    });
                    match self.midi_runs.waiting() {
                        0 => {}
                        1 => drop(ui.label(loc("1 tool is waiting."))),
                        count => {
                            let count = count.to_string();
                            let text = Translation::shared(ui.ctx());
                            ui.label(text.format("{0} tools are waiting.", &[&count]));
                        }
                    }
                }
            });
        }
        match &self.feedback {
            Some(Err(error)) => {
                let end = error.floor_char_boundary(error.len().min(OUTPUT_LIMIT));
                ui.colored_label(theme::DANGER, display_source(&error[..end]));
                if end < error.len() {
                    ui.label(theme::secondary(loc("Error shortened to 8 KiB.")));
                }
            }
            Some(Ok(completion)) => {
                ui.colored_label(
                    if matches!(
                        completion.effect,
                        CompletionEffect::AwaitingPlayback(_)
                            | CompletionEffect::PreparingVoice { .. }
                            | CompletionEffect::AwaitingRecorder { .. }
                    ) {
                        theme::AMBER
                    } else {
                        theme::GREEN
                    },
                    match completion.effect {
                        CompletionEffect::PreparingVoice { .. } => "Preparing Rhythm preview…",
                        CompletionEffect::AwaitingPlayback(_) => {
                            "Waiting for the audio graph to respond…"
                        }
                        CompletionEffect::ProjectEdit => {
                            "Edits applied. Undo reverts the entire run."
                        }
                        CompletionEffect::HostSequence => {
                            "Host requests completed. Undo applies separately to project edits."
                        }
                        CompletionEffect::AwaitingRecorder { .. } => "Waiting for the recorder…",
                        CompletionEffect::Recorder => "Recorder request completed.",
                        CompletionEffect::VersionAnnotation => "Version annotation applied.",
                        CompletionEffect::Playback => "Playback request accepted.",
                        CompletionEffect::None => "Script completed without edits.",
                    },
                );
                if self.preparing_voice() || self.awaiting_recorder() {
                    let label = if self.awaiting_recorder() {
                        "Cancel recording request"
                    } else {
                        "Cancel preview"
                    };
                    if ui.button(label).clicked() {
                        intent = Some(Intent::Cancel);
                    }
                } else {
                    let result = &completion.outcome.result;
                    samples::show_multisample_proposal(ui, result);
                    if !self.console.displayed {
                        self.console
                            .record_run((&completion.outcome).into(), &result.to_string());
                    }
                }
            }
            None => {}
        }
        self.console.show(ui);
        intent.map(|intent| ScriptAction {
            stamp: session.stamp(),
            intent,
        })
    }

    #[cfg(test)]
    pub(crate) fn dispatch(
        &mut self,
        action: ScriptAction,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
    ) -> bool {
        self.dispatch_with_capture(action, session, ctx, transport, |_| Default::default())
    }

    pub(crate) fn dispatch_local(
        &mut self,
        action: ScriptAction,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        capture: Option<(&mut crate::playback::Playback, &mut Option<SceneCapture>)>,
        shared: impl FnOnce(
            &ProjectSession,
        ) -> (
            Option<ThemeReadPublication>,
            Option<ndms_mcp::LiveReadPublication>,
            Option<ScriptControllerRun>,
            Option<crate::record::ScriptRecorderSnapshot>,
        ),
    ) -> bool {
        let source_device = action.requested_source();
        let direct = matches!(action.intent, Intent::Run);
        self.dispatch_with_capture(action, session, ctx, transport, |session| {
            let (appearance, live, controller, recorder) = shared(session);
            RunInputs {
                controller: if direct { controller } else { None },
                recorder: if direct { recorder } else { None },
                playback_epoch: capture
                    .as_ref()
                    .map(|(playback, _)| playback.transport_epoch),
                shared_custom_source: source_device.and_then(|device| {
                    capture
                        .as_ref()?
                        .0
                        .reviewed_custom_source(session, device)
                        .map(|view| view.snapshot())
                }),
                session: capture
                    .map(|(playback, capture)| SceneCapture::start(capture, playback, session))
                    .unwrap_or_default(),
                appearance,
                live,
                ..RunInputs::default()
            }
        })
    }

    fn dispatch_with_capture(
        &mut self,
        action: ScriptAction,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        capture: impl FnOnce(&ProjectSession) -> RunInputs,
    ) -> bool {
        self.sync_project(session);
        ctx.request_repaint();
        if action.stamp.generation != session.stamp().generation
            || (action.stamp != session.stamp()
                && !matches!(
                    action.intent,
                    Intent::Cancel
                        | Intent::KeepProjectScriptsOff
                        | Intent::Revoke
                        | Intent::Unpublish
                        | Intent::SetCallable(_, false)
                        | Intent::WithdrawKept(_)
                        | Intent::StopWatch
                ))
        {
            self.feedback = Some(Err("The project changed. Try the action again.".into()));
            return false;
        }
        let previous = session.stamp();
        self.console.displayed = false;
        self.feedback = None;
        self.authoring_notice = None;
        let grant_count = self.script_calls.len();
        if let Err(error) =
            self.handle_with_capture(action.intent, session, ctx, transport, capture)
        {
            self.feedback = Some(Err(error));
        }
        if grant_count != self.script_calls.len() {
            self.tools_changed();
        }
        session.stamp() != previous
    }

    #[cfg(test)]
    fn handle(
        &mut self,
        intent: Intent,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
    ) -> Result<(), String> {
        self.handle_with_capture(intent, session, ctx, transport, |_| Default::default())
    }

    fn handle_with_capture(
        &mut self,
        intent: Intent,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        capture: impl FnOnce(&ProjectSession) -> RunInputs,
    ) -> Result<(), String> {
        if self.draft.is_some()
            && matches!(intent, Intent::Run | Intent::Inspect | Intent::Approve)
            && !self.reviewing_editor()
        {
            return Err("Save and review the current source first.".into());
        }
        if self.busy() {
            let available = match &intent {
                Intent::RunPalette { tool, .. } => {
                    Some(self.palette_tool(session).as_ref() == Some(tool))
                }
                Intent::RunKeptPalette {
                    tool, midi: None, ..
                } => Some(self.retained_tool(tool, session).is_ok()),
                _ => None,
            };
            match available {
                Some(true) => return self.midi_runs.ask(session, intent),
                Some(false) => {
                    return Err("The reviewed tool changed or its approval ended.".into());
                }
                None => {}
            }
        }
        match intent {
            Intent::New
            | Intent::NewPatch
            | Intent::Edit(_)
            | Intent::Import(_)
            | Intent::RefreshLibrary
            | Intent::CloseLibrary
            | Intent::OpenLibrary(_)
            | Intent::ExportLibrary(..)
            | Intent::SaveLibrary
            | Intent::SaveLibraryCopy
            | Intent::UpdateLibrary
            | Intent::UseLibraryVersion
            | Intent::ExportTool(_)
            | Intent::ReviewMcpDraft(_)
            | Intent::DiscardMcpDraft(_)
            | Intent::HoldMcpDraft
            | Intent::DiscardDraft
            | Intent::SaveDraft
            | Intent::ContinueDraft
            | Intent::RemoveDraft => {
                self.author(intent, session)?;
            }
            Intent::Open(item) => {
                if self.busy() {
                    return Err("Stop the current run before opening another script.".into());
                }
                let editing = self.draft.is_some();
                self.leave_editor(session)?;
                let next = match item {
                    item_menu::Item::Project(index) if editing => Intent::Edit(index),
                    item_menu::Item::Project(index) => Intent::Review(index),
                    item_menu::Item::Library(entry) => entry.open(),
                };
                return self.handle_with_capture(next, session, ctx, transport, capture);
            }
            Intent::ReviewProject => self.review_project(session)?,
            Intent::ApproveProject => {
                self.begin_project_approval(session, ctx, project_trust::verify_hosts)?
            }
            Intent::KeepProjectScriptsOff => self.project_trust.close(),
            Intent::Review(_) | Intent::ReviewLibrary(_) => {
                if self.draft.is_some()
                    || self
                        .pending
                        .as_ref()
                        .is_some_and(|run| !run.is_reinspection())
                    || self.confirmation.is_some()
                {
                    return Err("Stop the current run before reviewing a script.".into());
                }
                if self.review_holds_a_watch() {
                    return Err("Stop the event watch first, or remember its approval to keep it on while you review another script.".into());
                }
                self.close_review();
                let mut review = match intent {
                    Intent::Review(index) => {
                        self.project_trust.recheck(session, index);
                        Review::load(session, index, &self.script_calls)?
                    }
                    Intent::ReviewLibrary(entry) => {
                        Review::new(self.library.review(session, &entry)?, &[])
                    }
                    _ => unreachable!(),
                };
                if review.validation_error.is_none() {
                    review.approval = self.project_trust.approval(&review.bundle);
                    review.inspection = self.project_trust.inspection(&review.bundle);
                }
                self.review = Some(review);
            }
            Intent::Revoke => {
                if let Some(verification) = &mut self.pending_approval {
                    verification.cancelled = true;
                } else {
                    self.revoke_approval();
                    if let Some(review) = &self.review {
                        self.remembered.forget(session, &review.bundle)?;
                    }
                }
            }
            Intent::StartWatch => self.start_event_watch(session)?,
            Intent::StopWatch => self.stop_reviewed_watch(),
            Intent::StopListening(bundle) => self.stop_listening(&bundle),
            Intent::Cancel => {
                if let Some(job) = self.host_job.take() {
                    return Err(job.cancel());
                }
                if let Some(pending) = &self.pending {
                    pending.cancel.cancel();
                }
            }
            Intent::ResolveVersion { .. } => {
                return Err("Version annotation requires the project owner.".into());
            }
            Intent::ResolveEdits { id, confirm } => {
                let RunConfirmation { run, staged, .. } = self
                    .confirmation
                    .take_if(|pending| pending.id == id)
                    .ok_or("This run is no longer awaiting confirmation.")?;
                if !confirm {
                    if staged.completed_host_requests() > 0 {
                        return Err("Script stopped. Earlier operations still apply.".into());
                    }
                    return Err("Script run cancelled.".into());
                }
                if run.stamp != session.stamp() {
                    return Err("Run discarded because the project changed.".into());
                }
                let host = self
                    .verified_review(session)?
                    .approval
                    .as_ref()
                    .ok_or("Script approval was revoked.")?;
                #[cfg(unix)]
                let saves_presets = staged.saves_multisample_presets();
                let outcome = if staged.history_action().is_some() {
                    host.commit_history_action(session, staged, &run.cancel)
                } else {
                    host.commit_with_destroy_confirmation_and_transport(
                        session,
                        staged,
                        &run.cancel,
                        transport,
                    )
                }
                .map_err(|error| error.to_string())?;
                #[cfg(unix)]
                if saves_presets {
                    self.generated_multisample = true;
                }
                self.feedback = Some(Ok(Completion::run(outcome, session.stamp() != run.stamp)));
            }
            Intent::Unpublish => {
                if let Some(review) = &mut self.review {
                    review.publication = None;
                }
            }
            Intent::WithdrawKept(tool) => {
                Self::withdraw_kept(&mut self.kept, &mut self.script_calls, &tool.bundle)
            }
            Intent::SetCallable(tool, allowed) => {
                if !self.kept.iter().any(|p| Arc::ptr_eq(p, &tool)) {
                    return Err("This publication has ended.".into());
                }
                if allowed {
                    if self.busy() {
                        return Err("Stop the current run before allowing calls.".into());
                    }
                    let bundle = tool
                        .palette_bundle(session)
                        .ok_or("Review this tool again.")?;
                    if let Some(error) = Review::patch_error(&bundle, &self.script_calls) {
                        return Err(error);
                    }
                    let call = tool
                        .host
                        .callable_tool(session, &bundle, &tool.declaration)
                        .map_err(|error| error.to_string())?;
                    if !self.script_calls.iter().any(|c| c.id() == call.id()) {
                        let mut proposed = self.script_calls.clone();
                        proposed.push(call);
                        tool.host
                            .check_callable_tools(session, &bundle, &proposed)
                            .map_err(|error| error.to_string())?;
                        self.script_calls = proposed;
                    }
                } else {
                    self.script_calls
                        .retain(|c| Some(c.id()) != tool.bundle.stable_id());
                }
            }
            Intent::KeepPublished => {
                if self.busy() || self.review_holds_a_watch() {
                    return Err(
                        "Stop the current run or event watch before closing the review.".into(),
                    );
                }
                let publication = self
                    .verified_review(session)?
                    .publication
                    .take()
                    .ok_or("Publish a tool before keeping it on MCP.")?;
                self.kept.push(publication);
                self.review = None;
            }
            Intent::ToggleSourceShare => {
                let review = self.verified_review(session)?;
                if review.shareable_declaration().is_none() {
                    return Err("Approve the source and inspect its tool declaration first.".into());
                }
                review.share_source = !review.share_source;
            }
            Intent::Publish => {
                if self.kept.len() >= ndms_mcp::UserTool::MAX_PUBLISHED {
                    return Err("Withdraw a tool before publishing another one.".into());
                }
                let review = self.verified_review(session)?;
                if review.bundle.project_index().is_none() {
                    return Err("Save a copy to this project before publishing.".into());
                }
                let declaration = review
                    .inspection
                    .as_ref()
                    .filter(|inspection| inspection.stamp == session.stamp())
                    .and_then(|inspection| inspection.tool.as_ref())
                    .filter(|tool| tool.can != ToolAccess::Destroy)
                    .ok_or("Inspect a read or change tool before publishing.")?;
                let publication = Arc::new(ScriptPublication {
                    host: review
                        .approval
                        .clone()
                        .ok_or("Approve these bytes first.")?,
                    declaration: declaration.clone(),
                    bundle: review.bundle.clone(),
                });
                if !publication.descriptor()?.validate() {
                    return Err("This tool declaration exceeds the local MCP schema limits.".into());
                }
                let name = publication.declaration.mcp_name();
                if self.kept.iter().any(|p| p.declaration.mcp_name() == name) {
                    return Err(format!("{name} is already published. Withdraw it first."));
                }
                if let Some(clash) = self.name_clash(&publication.bundle, &publication.declaration)
                {
                    return Err(clash);
                }
                self.review.as_mut().expect("verified review").publication = Some(publication);
            }
            Intent::Approve | Intent::ApproveAndRemember | Intent::SaveAndRemember(_) => {
                let remember = !matches!(intent, Intent::Approve);
                if let Intent::SaveAndRemember(asset) = intent {
                    self.save_new_source(session, &asset)?;
                }
                self.begin_approval(session, ctx, || {
                    let host =
                        ScriptHost::new(&installed_worker()?).map_err(|error| error.to_string())?;
                    host.verify_sandbox().map_err(|error| error.to_string())?;
                    Ok(host)
                })?;
                self.pending_approval.as_mut().unwrap().remember = remember;
            }
            Intent::RunKeptPalette {
                tool,
                arguments,
                midi,
            } => {
                if midi
                    .as_ref()
                    .is_some_and(|active| !active.approval.is_current())
                {
                    return Err("The MIDI tool approval ended.".into());
                }
                let publication = self.retained_tool(&tool, session)?;
                let bundle = publication.bundle;
                let host = publication.host.clone();
                let run = host
                    .prepare_published_tool_with_tools(
                        session,
                        &bundle,
                        publication.declaration,
                        Value::Object(arguments),
                        &self.tools_for(&bundle),
                    )
                    .and_then(|run| {
                        run.with_transport(
                            session,
                            ScriptTransport {
                                session_selection: None,
                                ..transport
                            },
                        )
                    })
                    .and_then(|run| with_runtime(run, self.session_runtime.as_ref(), session))
                    .map_err(|error| error.to_string())?;
                self.pending = Some(Pending::spawn(
                    session,
                    ctx,
                    host,
                    run,
                    Cancellation::default(),
                    Purpose::KeptPalette(tool, midi),
                    RunInputs::default(),
                )?);
            }
            Intent::Inspect
            | Intent::Run
            | Intent::RunWithSources(_)
            | Intent::RunWithPluginState(_)
            | Intent::RunWithVersionReview
            | Intent::RunPalette { .. }
            | Intent::RunMidi { .. } => {
                if self.busy() {
                    return Err("Script approval or execution is in progress.".into());
                }
                let inspect = matches!(intent, Intent::Inspect);
                let annotate = matches!(intent, Intent::RunWithVersionReview);
                let record_history = self.record_version_history;
                let can_history = matches!(intent, Intent::Run);
                let can_draft = matches!(intent, Intent::Run | Intent::RunWithSources(_));
                if let Some(review) = &mut self.review {
                    review.source_error = None;
                    review.failed_block = None;
                }
                if let Some(draft) = &mut self.draft {
                    draft.clear_error();
                }
                let state_device = if let Intent::RunWithPluginState(device) = intent {
                    Some(device)
                } else {
                    None
                };
                let share = matches!(intent, Intent::RunWithSources(_));
                let require_device = matches!(intent, Intent::RunWithSources(Some(_)));
                let draft = share
                    .then_some(self.review.as_ref())
                    .flatten()
                    .and_then(|review| source_reads::selected_id(session, review))
                    .and_then(|id| self.proposal(id))
                    .map(|(source, request)| (source.to_owned(), request.to_owned()));
                let (tool_call, purpose) = match intent {
                    Intent::RunPalette { tool, arguments } => {
                        (Some((tool, arguments)), Purpose::Run)
                    }
                    Intent::RunMidi {
                        tool,
                        arguments,
                        active,
                    } => {
                        if !active.approval.is_current()
                            || tool.declaration.can == ToolAccess::Destroy
                        {
                            return Err("The reviewed tool changed or its approval ended.".into());
                        }
                        (Some((tool, arguments)), Purpose::Midi(active))
                    }
                    Intent::Inspect => (None, Purpose::Inspect),
                    Intent::RunWithVersionReview => (None, Purpose::Annotation(Arc::new(()))),
                    _ => (None, Purpose::Run),
                };
                let (expected_tool, supplied_arguments) = if let Some((tool, arguments)) = tool_call
                {
                    if self.palette_tool(session).as_ref() != Some(&tool) {
                        return Err("The reviewed tool changed or its approval ended.".into());
                    }
                    tool.declaration.validate_arguments(&arguments)?;
                    (Some(tool.declaration), Some(Value::Object(arguments)))
                } else {
                    (None, None)
                };
                let tools = self
                    .review
                    .as_ref()
                    .filter(|_| !annotate)
                    .map(|r| self.tools_for(&r.bundle))
                    .unwrap_or_default();
                let runtime = self.session_runtime.clone();
                let review = self.verified_review(session)?;
                if annotate && !versions::can_annotate(session, &review.bundle) {
                    return Err("Version annotation requires a saved project script.".into());
                }
                let host = review
                    .approval
                    .clone()
                    .ok_or("Approve these bytes first.")?;
                let mut sample = None;
                let mut mosaic_label = None;
                let mut multisample = None;
                let run = if inspect {
                    review.inspection = None;
                    review.publication = None;
                    review.share_source = false;
                    host.prepare_bundle_inspection_with_tools(session, &review.bundle, &tools)
                } else if let Some(arguments) = supplied_arguments {
                    host.prepare_bundle_with_tools(session, &review.bundle, arguments, &tools)
                } else {
                    let arguments = serde_json::from_str(&review.arguments)
                        .map_err(|error| format!("Invalid script arguments. {error}"))?;
                    let run =
                        host.prepare_bundle_with_tools(session, &review.bundle, arguments, &tools);
                    if annotate {
                        run
                    } else {
                        run.and_then(|run| review.appearance.attach(run))
                            .and_then(|run| match review.mosaic_import.take() {
                                Some(input) => {
                                    mosaic_label = Some(input.script_label());
                                    input.attach(session.stamp(), run)
                                }
                                None => Ok(run),
                            })
                            .and_then(|run| match review.multisample.take() {
                                Some(selection) => {
                                    mosaic_label =
                                        Some("Published samples · multisample mapping".into());
                                    multisample = Some(selection.review());
                                    selection.attach(session.stamp(), run)
                                }
                                None => Ok(run),
                            })
                            .and_then(|run| samples::attach(run, review.share_samples.as_ref()))
                            .and_then(|run| {
                                sample = review.sample_import.take();
                                match &sample {
                                    Some(selection) => selection.attach(run),
                                    None => Ok(run),
                                }
                            })
                    }
                }
                .and_then(|run| run.with_transport(session, transport))
                .and_then(|run| {
                    if inspect {
                        Ok(run)
                    } else {
                        with_runtime(run, runtime.as_ref(), session)
                    }
                })
                .map_err(|error| error.to_string())?;
                let run = if can_history {
                    review
                        .host_tools
                        .attach(run)
                        .and_then(|run| run.with_history_actions(session))
                        .map_err(|error| error.to_string())?
                } else {
                    run
                };
                let run = if can_draft {
                    run.with_tool_drafts().map_err(|error| error.to_string())?
                } else {
                    run
                };
                let mut inputs = if inspect || annotate {
                    RunInputs::default()
                } else {
                    RunInputs {
                        versions: if expected_tool.is_none() {
                            review.share_versions.as_ref().map(Arc::downgrade)
                        } else {
                            None
                        },
                        expected_tool,
                        ..capture(session)
                    }
                };
                inputs.record_version_history = record_history;
                let run = if can_history && let Some(epoch) = inputs.playback_epoch {
                    run.with_playback_controls(session, epoch)
                        .map_err(|error| error.to_string())?
                } else {
                    run
                };
                let run = if can_history && let Some(recorder) = &inputs.recorder {
                    run.with_recorder_controls(session, recorder.epoch)
                        .map_err(|error| error.to_string())?
                } else {
                    run
                };
                let run = if let Some(device) = state_device {
                    let publication = inputs
                        .live
                        .as_ref()
                        .ok_or("No current permission to read this plug-in state")?;
                    let state = publication.selected_plugin_state(session, device)?;
                    inputs.selected_state = Some((device, state.base64()));
                    review
                        .host_tools
                        .select_state(state, run)
                        .map_err(|e| e.to_string())?
                } else if share {
                    let device = inputs.shared_custom_source.take();
                    if require_device && device.is_none() {
                        return Err(
                            "The selected Custom audio effect approval is no longer current."
                                .into(),
                        );
                    }
                    source_reads::attach(
                        run,
                        session,
                        review,
                        draft
                            .as_ref()
                            .map(|(source, request)| (source.as_str(), request.as_str())),
                        device,
                    )
                    .map_err(|error| error.to_string())?
                } else {
                    run
                };
                let mut pending = Pending::spawn(
                    session,
                    ctx,
                    host,
                    run,
                    Cancellation::default(),
                    purpose,
                    inputs,
                )?;
                pending.mosaic_label = mosaic_label;
                pending.multisample = multisample;
                pending.sample = sample;
                self.pending = Some(pending);
            }
        }
        Ok(())
    }

    fn begin_approval(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        verify_worker: impl FnOnce() -> Result<ScriptHost, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.busy() {
            return Err("Script approval or execution is in progress.".into());
        }
        let review = self.verified_review(session)?;
        if let Some(error) = &review.validation_error {
            return Err(error.clone());
        }
        if review.approval.is_some() {
            return Err("These bytes are already approved.".into());
        }
        let result = spawn_check(ctx, verify_worker)?;
        self.pending_approval = Some(PendingApproval {
            remember: false,
            stamp: session.stamp(),
            cancelled: false,
            result,
        });
        Ok(())
    }

    fn poll_approval(&mut self, session: &ProjectSession, ctx: &Context) {
        let Some(approval) = &mut self.pending_approval else {
            return;
        };
        if !approval.cancelled && approval.stamp != session.stamp() {
            approval.cancelled = true;
            self.feedback = Some(Err("Approval discarded because the project changed.".into()));
        }
        let result = match approval.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Sandbox verification stopped unexpectedly.".into())
            }
        };
        let cancelled = approval.cancelled;
        let remember = approval.remember;
        self.pending_approval = None;
        if !cancelled {
            self.feedback = result
                .and_then(|host| {
                    let review = self.verified_review(session)?;
                    if remember {
                        let bundle = review.bundle.clone();
                        self.remembered.remember(
                            session,
                            &self.library,
                            std::slice::from_ref(&bundle),
                        )?;
                        self.project_trust.grant(bundle, host.clone(), true);
                        self.authoring_notice = Some("Approval saved on this PC.");
                    } else {
                        host.approve(review.bundle.fingerprint());
                    }
                    self.review.as_mut().unwrap().approval = Some(host);
                    Ok(())
                })
                .err()
                .map(Err);
        }
        ctx.request_repaint();
    }

    fn preparing_voice(&self) -> bool {
        matches!(&self.feedback, Some(Ok(done)) if matches!(done.effect, CompletionEffect::PreparingVoice { .. }))
    }

    fn busy(&self) -> bool {
        self.pending_approval.is_some()
            || self.host_job.is_some()
            || self.pending.is_some()
            || self.confirmation.is_some()
            || self.preparing_voice()
            || self.awaiting_recorder()
            || self.project_trust.is_verifying()
    }

    fn verified_review(&mut self, session: &ProjectSession) -> Result<&mut Review, String> {
        let review = self.review.as_mut().ok_or("Review a script first.")?;
        if let Err(error) = review.verify(session) {
            review.revoke();
            if let Some(approval) = &mut self.pending_approval {
                approval.cancelled = true;
            }
            return Err(format!("{error} Review the source again."));
        }
        Ok(review)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn confirming_midi_controller(&self, action: &ScriptAction) -> bool {
        matches!(action.intent, Intent::ResolveEdits { id, confirm: true }
            if self.confirmation.as_ref().is_some_and(|pending|
                pending.id == id && pending.staged.midi_controller_action().is_some()))
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn resolve_midi_controller(
        &mut self,
        action: &ScriptAction,
        session: &mut ProjectSession,
        ctx: &Context,
        allowed: bool,
        mut apply: impl FnMut(
            &ProjectSession,
            &ScriptControllerRun,
            &ndms_scripts::MidiControllerAction,
        ) -> Result<Value, ScriptError>,
    ) {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return;
        };
        self.feedback = Some((|| {
            let RunConfirmation { run, staged, .. } = self
                .confirmation
                .take_if(|pending| {
                    pending.id == id && pending.staged.midi_controller_action().is_some()
                })
                .ok_or("This MIDI controller request is no longer pending.")?;
            if !allowed || action.stamp != session.stamp() || run.stamp != session.stamp() {
                return Err(
                    "MIDI controller request discarded. Review the current project and input."
                        .into(),
                );
            }
            let scope = run
                .controller
                .as_ref()
                .ok_or("MIDI controller permission ended.")?;
            let host = self
                .verified_review(session)?
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let outcome = host
                .commit_midi_controller_with_result(
                    session,
                    staged,
                    &run.cancel,
                    &mut |session, action| apply(session, scope, action),
                )
                .map_err(|error| error.to_string())?;
            Ok(Completion::run(outcome, false))
        })());
        ctx.request_repaint();
    }

    pub(crate) fn confirming_transport(&self, action: &ScriptAction) -> Option<PlaybackAction> {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return None;
        };
        self.confirmation
            .as_ref()
            .filter(|pending| pending.id == id)?
            .staged
            .transport_action()
    }

    #[cfg(unix)]
    pub(crate) fn sync_multisample_destination(
        &mut self,
        destination: Option<crate::mcp_host::mosaic_packs::generated::Destination>,
    ) {
        if !self
            .multisample_destination
            .as_deref()
            .zip(destination.as_ref())
            .is_some_and(|(old, current)| old.same(current))
        {
            self.multisample_destination = destination.map(Arc::new);
        }
    }

    #[cfg(unix)]
    pub(crate) fn take_generated_multisample(&mut self) -> bool {
        std::mem::take(&mut self.generated_multisample)
    }

    pub(crate) fn has_multisample_selection(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|review| review.multisample.is_some())
            || self
                .pending
                .as_ref()
                .is_some_and(|run| run.multisample.is_some())
            || self
                .confirmation
                .as_ref()
                .is_some_and(|pending| pending.staged.uses_multisample_collection())
    }

    pub(crate) fn discard_busy_multisample(&mut self, action: &ScriptAction) -> bool {
        if matches!(action.intent, Intent::ResolveEdits { id, confirm: true }
            if self.confirmation.as_ref().is_some_and(|pending|
                pending.id == id && pending.staged.uses_multisample_collection()))
        {
            self.confirmation = None;
            self.feedback = Some(Err(
                "Multisample request discarded. Finish the current operation first.".into(),
            ));
            return true;
        }
        false
    }

    pub(crate) fn confirming_history(&self, action: &ScriptAction) -> bool {
        matches!(action.intent, Intent::ResolveEdits { id, confirm: true }
            if self.confirmation.as_ref().is_some_and(|pending|
                pending.id == id && pending.staged.history_action().is_some()))
    }

    pub(crate) fn discard_history(&mut self) {
        self.confirmation = None;
        self.feedback = Some(Err(
            "History request discarded. Finish the current operation first.".into(),
        ));
    }

    pub(crate) fn resolve_annotation(
        &mut self,
        action: &ScriptAction,
        session: &mut ProjectSession,
        ctx: &Context,
        allowed: bool,
        #[cfg(any(target_os = "macos", target_os = "linux"))] mut working_copy: Option<
            &mut ndms_history::WorkingCopy,
        >,
    ) -> Option<bool> {
        let Intent::ResolveVersion { id, confirm } = action.intent else {
            return None;
        };
        let result = (|| {
            let RunConfirmation {
                run,
                staged,
                version_writer,
                ..
            } = self
                .confirmation
                .take_if(|review| review.id == id && review.version_writer.is_some())
                .ok_or("This run is no longer awaiting annotation confirmation.")?;
            if !confirm {
                return Err("Script run cancelled.".into());
            }
            if !allowed || action.stamp != session.stamp() || run.stamp != session.stamp() {
                return Err(
                    "Run discarded because version annotation is no longer available.".into(),
                );
            }
            let host = self
                .verified_review(session)?
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let writer = version_writer.expect("reviewed version writer");
            host.commit_version_request(session, staged, &run.cancel, &mut |_, request| {
                let ndms_scripts::VersionRequest::Annotate(request) = request else {
                    return Err(ScriptError::Input(
                        "A new version copy needs a destination.",
                    ));
                };
                writer.commit(
                    request,
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    working_copy.take(),
                )
            })
            .map(|outcome| Completion {
                outcome,
                effect: CompletionEffect::VersionAnnotation,
            })
            .map_err(|error| error.to_string())
        })();
        let applied = result.is_ok();
        self.feedback = Some(result);
        ctx.request_repaint();
        Some(applied)
    }

    #[cfg(test)]
    fn poll(&mut self, session: &mut ProjectSession, ctx: &Context) -> bool {
        self.poll_run(
            session,
            ctx,
            ScriptTransport::default(),
            &mut Default::default(),
        )
    }

    fn poll_run(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        devices: &mut crate::devices_editor::DeviceEditor,
    ) -> bool {
        self.sync_project(session);
        self.poll_host(session, ctx);
        if self.last_polled.is_none()
            && !self.busy()
            && !self.project_trust.is_open()
            && let Err(error) = self.restore_approvals(session, ctx)
        {
            self.feedback = Some(Err(error));
        }
        self.poll_approval(session, ctx);
        self.poll_project_approval(session, ctx);
        self.inspect_next(session, ctx);
        if let Some(Ok(completion)) = &mut self.feedback
            && let CompletionEffect::AwaitingPlayback(reply) = &completion.effect
        {
            match reply.try_recv() {
                Ok(Ok(())) => completion.effect = CompletionEffect::Playback,
                Ok(Err(reason)) => self.feedback = Some(Err(reason)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.feedback = Some(Err(
                        "Playback changed or disconnected before confirmation.".into(),
                    ))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(16))
                }
            }
        }
        let stamp = session.stamp();
        let project_changed = self.last_polled.replace(stamp) != Some(stamp);
        if project_changed {
            self.project_trust.recheck_all(session);
        }
        if let Some(review) = &mut self.review
            && let Some(error) = review.approval_error(session, project_changed, ctx)
        {
            self.revoke_review();
            self.feedback = Some(Err(format!("{error} Review the source again.")));
            ctx.request_repaint();
        }
        if let Some(confirmation) = &self.confirmation {
            let stale = if confirmation.run.stamp != stamp {
                Err("Run discarded because the project changed.".into())
            } else if confirmation.staged.host_permission_expired() {
                Err("Script stopped because host permission changed.".into())
            } else {
                self.verified_review(session)
                    .and_then(|review| {
                        review
                            .approval
                            .as_ref()
                            .ok_or("Script approval was revoked.".into())
                    })
                    .map(|_| ())
            };
            if let Err(error) = stale {
                self.confirmation = None;
                self.feedback = Some(Err(error));
                ctx.request_repaint();
            }
        }
        let Some(pending) = &self.pending else {
            return false;
        };
        if matches!(pending.purpose, Purpose::Recorder) {
            return false;
        }
        // Checking a declaration reads nothing from the project.
        let stale = pending.stamp != stamp && !pending.is_reinspection();
        if stale {
            pending.cancel.cancel();
            self.feedback
                .get_or_insert_with(|| Err("Run discarded because the project changed.".into()));
        }
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(ScriptError::Host(std::io::Error::other(
                "The script worker stopped unexpectedly.",
            ))),
        };
        let pending = self.pending.take().expect("run is pending");
        if let Purpose::Reinspect(bundle) = &pending.purpose {
            self.finish_reinspection(session, bundle, result.map(|(run, _)| run), &pending.cancel);
            self.inspect_next(session, ctx);
            ctx.request_repaint();
            return false;
        }
        if stale {
            ctx.request_repaint();
            return false;
        }
        let midi = pending.midi().cloned();
        let cancelled = pending.cancel.is_cancelled();
        self.console.displayed = false;
        self.console.took = Some(pending.started.elapsed());
        let outcome = result
            .map_err(|error| {
                let ScriptError::Source(diagnostic) = error else {
                    let message = error.to_string();
                    if matches!(pending.purpose, Purpose::Run | Purpose::Inspect)
                        && !pending.cancel.is_cancelled()
                    {
                        self.console.record_failure(Default::default(), &message);
                    }
                    return message;
                };
                if pending.cancel.is_cancelled() {
                    return "Script run cancelled.".into();
                }
                let line = diagnostic.line.get() as usize;
                if matches!(
                    pending.purpose,
                    Purpose::Run | Purpose::Inspect | Purpose::Annotation(_)
                ) && let Ok(review) = self.verified_review(session)
                {
                    if review.bundle.kind() == BundleScriptKind::ToolPatch {
                        // The reported line belongs to generated JavaScript, never to the JSON.
                        let bundle = review.bundle.clone();
                        let tools = self.tools_for(&bundle);
                        if let Some(id) =
                            ndms_scripts::tool_patch_block_at(bundle.source(), &tools, line)
                        {
                            let message =
                                format!("Failed block {id} (generated JavaScript {diagnostic})");
                            self.console.record_failure((&diagnostic).into(), &message);
                            self.review.as_mut().expect("verified review").failed_block =
                                Some(id.clone());
                            if let Some(draft) = &mut self.draft {
                                draft.mark_failed_block(id);
                            }
                            return message;
                        }
                    } else if review.mark_source_error(line) {
                        self.console
                            .record_failure((&diagnostic).into(), &diagnostic.to_string());
                        if let Some(draft) = &mut self.draft {
                            draft.mark_error(line);
                        }
                        return ScriptError::Source(diagnostic).to_string();
                    }
                }
                ScriptError::Rejected(diagnostic.message).to_string()
            })
            .and_then(|(staged, version_writer)| {
                if pending.cancel.is_cancelled() {
                    return Err("Script run cancelled.".into());
                }
                if let Purpose::KeptPalette(tool, _) = &pending.purpose {
                    let host = self.retained_tool(tool, session)?.host;
                    let result = if let Some(movement) =
                        midi.as_ref().and_then(|active| active.movement.as_ref())
                    {
                        host.commit_controller_with_transport(
                            session,
                            staged,
                            &pending.cancel,
                            transport,
                            movement.previous,
                        )
                    } else {
                        host.commit(session, staged, &pending.cancel)
                    };
                    return result.map(Some).map_err(|error| error.to_string());
                }
                let review = self.verified_review(session)?;
                let host = review
                    .approval
                    .as_ref()
                    .ok_or("Script approval was revoked.")?;
                if matches!(pending.purpose, Purpose::Inspect) {
                    review.inspection = Some(Arc::new(
                        host.finish_inspection(staged, &pending.cancel)
                            .map_err(|error| error.to_string())?,
                    ));
                    Ok(None)
                } else if staged.version_request().is_some() {
                    if !matches!(pending.purpose, Purpose::Annotation(_))
                        || version_writer.is_none()
                    {
                        return Err("This run cannot change version history.".into());
                    }
                    self.confirmation = Some(RunConfirmation {
                        id: NEXT_CONFIRMATION.fetch_add(1, Ordering::Relaxed),
                        run: pending,
                        staged,
                        version_writer,
                        theme: None,
                    });
                    Ok(None)
                } else if staged.history_action().is_some()
                    || staged.transport_action().is_some()
                    || staged.midi_controller_action().is_some()
                    || staged.host_request().is_some()
                    || staged.mosaic_destination().is_some()
                    || staged.theme_action().is_some()
                    || !staged.destructive_operations().is_empty()
                {
                    if !matches!(pending.purpose, Purpose::Run) {
                        return Err(
                            "Run discarded. Start a new local run to confirm its edits.".into()
                        );
                    }
                    self.confirmation = Some(RunConfirmation {
                        id: NEXT_CONFIRMATION.fetch_add(1, Ordering::Relaxed),
                        theme: self.theme_request(&staged)?,
                        run: pending,
                        staged,
                        version_writer: None,
                    });
                    Ok(None)
                } else if let Some(movement) =
                    midi.as_ref().and_then(|active| active.movement.as_ref())
                {
                    host.commit_controller_with_transport(
                        session,
                        staged,
                        &pending.cancel,
                        transport,
                        movement.previous,
                    )
                    .map(Some)
                    .map_err(|error| error.to_string())
                } else {
                    let mut result = host
                        .commit_with_transport(session, staged, &pending.cancel, transport)
                        .map_err(|error| error.to_string())?;
                    if let Some(draft) = result.draft.take() {
                        match draft {
                            ndms_scripts::EditorDraft::Tool(tool) => {
                                self.stage_script_draft(session, tool)?
                            }
                            ndms_scripts::EditorDraft::CustomDevice {
                                track,
                                slot,
                                source,
                                request,
                            } => devices.stage_device_draft(
                                session,
                                track,
                                slot,
                                &source,
                                &request,
                                DraftOrigin::Script,
                            )?,
                        }
                    }
                    Ok(Some(result))
                }
            });
        if let Some(active) = midi {
            if outcome.is_err() && !cancelled {
                active.take_back(session);
            }
            self.midi_runs
                .finish(active, stamp, session.stamp(), outcome.is_ok());
        }
        let edited = session.stamp() != stamp;
        self.feedback = outcome
            .map(|outcome| outcome.map(|outcome| Completion::run(outcome, edited)))
            .transpose();
        ctx.request_repaint();
        edited
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::assert_recovered_script_requires_approval;

#[cfg(test)]
mod mcp_tests;
#[cfg(test)]
pub(crate) use mcp_tests::http as mcp_test_http;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "palette/retained_tests.rs"]
mod retained_palette_tests;

#[cfg(test)]
#[path = "connections/assistant/script_fixture.rs"]
pub(crate) mod assistant_fixture;
