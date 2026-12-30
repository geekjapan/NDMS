// SPDX-License-Identifier: AGPL-3.0-only

mod arrangement;
mod automation;
mod bundle;
mod controller;
pub use controller::MidiControllerAction;
mod declaration;
mod device_move;
mod effect_rack;
mod exchange;
mod factory_kits;
mod factory_presets;
mod host_tools;
pub use host_tools::{HostContinuation, HostReview, HostStep, MAX_HOST_REQUESTS};
mod insert_macros;
mod instrument_macros;
mod library_directory;
mod links;
pub use library_directory::{LibraryDirectory, LibraryDirectoryIdentity, LibraryFileIdentity};
mod listeners;
mod midi_rack;
mod midi_roles;
mod midi_routes;
mod mosaic;
mod patch;
mod plugin_edits;
pub use patch::{
    MAX_TOOL_PATCH_BLOCKS, MAX_TOOL_PATCH_WIRES, PatchValueKind, ToolPatchPorts,
    preview_tool_patch, preview_tool_patch_with_tools, tool_patch_block_at, tool_patch_block_kinds,
    tool_patch_errors, tool_patch_ports, tool_patch_value_wire_error,
    validate_reviewable_tool_patch, validate_tool_patch,
};
mod process;
#[cfg(feature = "worker")]
#[doc(hidden)]
pub use process::LISTENER_WORKER;
#[cfg(all(windows, feature = "worker"))]
#[doc(hidden)]
pub use process::windows::serve_windows_worker;
mod project_history;
mod tool_draft;
pub use project_history::{HistoryAction, VersionAnnotation, VersionRequest};
pub use tool_draft::{DraftContent, EditorDraft, ToolDraft};
mod project_view;
mod rack;
mod rack_grouping;
mod rack_reads;
mod rhythm;
mod sample_info;
mod sample_roots;
mod sections;
pub use sections::listener_sections;
mod sidechains;
mod source_reads;
pub use arrangement::launcher::{SessionRuntimeView, SessionSlotState, SessionSlotView};
pub use bundle::{
    BundleScript, BundleScriptKind, new_script_id, review_bundle_script, review_library_script,
    review_library_script_in, review_session_script,
};
pub use declaration::{ParameterKind, ToolAccess, ToolDeclaration, ToolParameter};
pub use exchange::{ImportedTool, read_nota_tool};
pub use listeners::{ListenerOverlay, ListenerSession, ListenerSpec, ScriptInspection, StopMode};
pub use midi_routes::{SharedMidiInput, SharedMidiOutput};
pub use source_reads::{
    SharedCustomDeviceSource, SharedCustomDeviceState, SharedUserToolDeclaration,
    SharedUserToolDraft, SharedUserToolSource,
};
mod live;
pub use live::MAX_SHARED_LIVE_SNAPSHOT_BYTES;
mod playback;
mod theme;
mod track_inputs;
mod track_instrument;
mod track_order;
mod twin;
mod wire;
pub use playback::{PlaybackAction, ProcessorCommand, RecorderCommand};
#[cfg(feature = "worker")]
pub mod worker;
#[cfg(feature = "worker")]
mod worker_heap;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use ndms_session::{
    Command, CommandSnapshot, EditPreview, ProjectSession, SessionError, Stamp, TrackId,
    TrackReservation,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use arrangement::Arrangement;
use listeners::EventPermit;
use project_view::{DeviceChain, ProjectView, Track, Transport};
use wire::{MAX_ARGUMENTS, MAX_EDITS, MAX_SOURCE, MAX_TRACKS, Request, RunMode};

pub struct CheckedJavaScript(String);

impl CheckedJavaScript {
    pub fn into_source(self) -> String {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Fingerprint the exact source bytes displayed for approval.
    pub fn of(source: &str) -> Result<Self, ScriptError> {
        if source.len() > MAX_SOURCE || source.contains('\0') {
            return Err(ScriptError::Input("source is too large or contains NUL"));
        }
        Ok(Self(Sha256::digest(source).into()))
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<Mutex<bool>>);

impl Cancellation {
    pub fn cancel(&self) {
        *self.0.lock().unwrap() = true;
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.lock().unwrap()
    }
}

#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("script {0} needs explicit approval")]
    Unapproved(Fingerprint),
    #[error("script {0} approval was revoked")]
    Revoked(Fingerprint),
    #[error("script was cancelled")]
    Cancelled,
    #[error("script reached its time limit")]
    Timeout,
    #[error("invalid script input: {0}")]
    Input(&'static str),
    #[error("script rejected: {0}")]
    Rejected(String),
    #[error("script rejected: {0}")]
    Source(SourceDiagnostic),
    #[error("script host failed: {0}")]
    Host(#[from] std::io::Error),
    #[error("script host protocol error: {0}")]
    Protocol(#[from] serde_json::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDiagnostic {
    pub line: std::num::NonZeroU32,
    pub column: Option<std::num::NonZeroU32>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<String>,
    /// The lines of the log that `warn` wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<usize>,
}

impl std::fmt::Display for SourceDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}", self.line)?;
        if let Some(column) = self.column {
            write!(f, ", column {column}")?;
        }
        write!(f, ": {}", self.message)
    }
}

/// Byte offsets just after each ECMAScript line terminator.
pub fn javascript_line_breaks(source: &str) -> impl Iterator<Item = usize> + '_ {
    source
        .char_indices()
        .filter_map(|(offset, character)| match character {
            '\r' if source.as_bytes().get(offset + 1) == Some(&b'\n') => None,
            '\r' | '\n' | '\u{2028}' | '\u{2029}' => Some(offset + character.len_utf8()),
            _ => None,
        })
}

#[derive(Debug, Default)]
struct Approval(AtomicBool);

impl Approval {
    fn revoked(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Identity of one already granted approval, invalidated when it is revoked.
#[derive(Clone)]
pub struct ApprovalLease(std::sync::Weak<Approval>);

impl ApprovalLease {
    pub fn is_current(&self) -> bool {
        self.0.upgrade().is_some_and(|approval| !approval.revoked())
    }
}

/// One explicitly published, exact-source grant, owned by its local publication.
pub struct CallableTool {
    id: [u8; 16],
    review: BundleScript,
    declaration: ToolDeclaration,
    approvals: Arc<Mutex<HashMap<Fingerprint, Arc<Approval>>>>,
    approval: Arc<Approval>,
    generation: u64,
}

impl CallableTool {
    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    pub fn declaration(&self) -> &ToolDeclaration {
        &self.declaration
    }

    fn verify_session(&self, session: &ProjectSession) -> Result<(), ScriptError> {
        if session.stamp().generation != self.generation
            || self.review.unambiguous_id(session) != Some(self.id)
        {
            return Err(ScriptError::Input(
                "user tool belongs to another session or has an ambiguous ID",
            ));
        }
        self.review.verified_relocation(session)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
struct ToolGrants(Vec<Weak<CallableTool>>);

impl ToolGrants {
    fn upgrade(&self) -> Result<Vec<Arc<CallableTool>>, ScriptError> {
        self.0
            .iter()
            .map(|tool| {
                tool.upgrade()
                    .ok_or(ScriptError::Input("a user tool publication ended"))
            })
            .collect()
    }

    fn check(&self) -> Result<(), ScriptError> {
        for tool in self.upgrade()? {
            if tool.approval.revoked() {
                return Err(ScriptError::Revoked(tool.review.fingerprint()));
            }
        }
        Ok(())
    }
}

/// Local, in-memory approvals. Construct with the trusted installed worker path.
#[derive(Clone)]
pub struct ScriptHost {
    executable: PathBuf,
    approvals: Arc<Mutex<HashMap<Fingerprint, Arc<Approval>>>>,
}

impl ScriptHost {
    pub fn new(executable: &Path) -> Result<Self, ScriptError> {
        if !executable.is_absolute() || !executable.is_file() {
            return Err(ScriptError::Input(
                "expected an absolute, installed worker path",
            ));
        }
        Ok(Self {
            executable: executable.canonicalize()?,
            approvals: Arc::default(),
        })
    }

    /// Verify the trusted installed worker can complete an isolated job before
    /// offering execution. The probe carries no project data or script approval.
    pub fn verify_sandbox(&self) -> Result<(), ScriptError> {
        process::probe_sandbox(&self.executable)
    }

    /// Compile JavaScript in the sandbox without evaluating it or granting approval.
    pub fn check_javascript(
        &self,
        source: String,
        cancel: &Cancellation,
    ) -> Result<CheckedJavaScript, ScriptError> {
        self.check_javascript_with_source_diagnostics(source, cancel)
            .map_err(|error| match error {
                ScriptError::Source(diagnostic) => ScriptError::Rejected(diagnostic.to_string()),
                other => other,
            })
    }

    /// Check the exact editor text without evaluating it or changing approval.
    pub fn check_javascript_with_source_diagnostics(
        &self,
        source: String,
        cancel: &Cancellation,
    ) -> Result<CheckedJavaScript, ScriptError> {
        Fingerprint::of(&source)?;
        if cancel.is_cancelled() {
            return Err(ScriptError::Cancelled);
        }
        let request = Request {
            mode: RunMode::CheckSyntax,
            source,
            arguments: serde_json::json!({}),
            project: ProjectView::default(),
            arrangement: Arrangement::default(),
            new_track_ids: None,
            user_tools: Vec::new(),
        };
        let result = process::evaluate(&self.executable, &request, || {
            if cancel.is_cancelled() {
                Err(ScriptError::Cancelled)
            } else {
                Ok(())
            }
        })?;
        let output = result.map_err(|failure| {
            failure.into_error(javascript_line_breaks(&request.source).count() + 1)
        })?;
        if !output.result.is_null()
            || !output.edits.is_empty()
            || !output.granted_edits.is_empty()
            || output.version_request.is_some()
            || output.draft.is_some()
            || !output.log.is_empty()
            || output.declaration.is_some()
            || !output.listeners.is_empty()
            || output.stop_mode.is_some()
        {
            return Err(ScriptError::Input("expected a syntax-only worker response"));
        }
        Ok(CheckedJavaScript(request.source))
    }

    /// Call only from a local control surface after the user reviews these exact bytes.
    pub fn approve(&self, fingerprint: Fingerprint) {
        self.approvals
            .lock()
            .unwrap()
            .entry(fingerprint)
            .or_default();
    }

    pub fn is_approved(&self, fingerprint: Fingerprint) -> bool {
        self.approvals.lock().unwrap().contains_key(&fingerprint)
    }

    pub fn approval_lease(&self, fingerprint: Fingerprint) -> Option<ApprovalLease> {
        let approval = self.require_approval(fingerprint).ok()?;
        Some(ApprovalLease(Arc::downgrade(&approval)))
    }

    pub fn revoke(&self, fingerprint: Fingerprint) {
        if let Some(approval) = self.approvals.lock().unwrap().remove(&fingerprint) {
            approval.0.store(true, Ordering::Release);
        }
    }

    /// Capture a grant only after the local owner explicitly publishes a reviewed tool.
    pub fn callable_tool(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        declaration: &ToolDeclaration,
    ) -> Result<Arc<CallableTool>, ScriptError> {
        declaration.validate(true).map_err(ScriptError::Input)?;
        if declaration.can == ToolAccess::Destroy {
            return Err(ScriptError::Input(
                "destroy tools cannot be called by scripts",
            ));
        }
        let id = review.unambiguous_id(session).ok_or(ScriptError::Input(
            "user tools require an unambiguous stable ID",
        ))?;
        let grant = CallableTool {
            id,
            review: review.clone(),
            declaration: declaration.clone(),
            approvals: self.approvals.clone(),
            approval: self.require_approval(review.fingerprint())?,
            generation: session.stamp().generation,
        };
        grant.verify_session(session)?;
        Ok(Arc::new(grant))
    }

    pub fn prepare(
        &self,
        session: &ProjectSession,
        source: &str,
        arguments: Value,
    ) -> Result<ScriptRun, ScriptError> {
        let fingerprint = Fingerprint::of(source)?;
        let approval = self.require_approval(fingerprint)?;
        self.prepare_run(
            session,
            RunSource {
                code: source.into(),
                fingerprint,
                approval,
                review: None,
            },
            arguments,
            RunMode::Run,
        )
    }

    pub fn prepare_imported(
        &self,
        session: &ProjectSession,
        imported: &ImportedTool,
        arguments: Value,
    ) -> Result<ScriptRun, ScriptError> {
        let fingerprint = imported.fingerprint();
        let approval = self.require_approval(fingerprint)?;
        let code = imported.javascript()?.into_owned();
        self.prepare_run(
            session,
            RunSource {
                code,
                fingerprint,
                approval,
                review: None,
            },
            arguments,
            RunMode::Run,
        )
    }

    pub fn prepare_bundle(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        arguments: Value,
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_bundle_with_tools(session, review, arguments, &[])
    }

    pub fn prepare_bundle_with_tools(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        arguments: Value,
        tools: &[Arc<CallableTool>],
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_reviewed(session, review, arguments, RunMode::Run, tools)
    }

    pub fn prepare_bundle_inspection(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_bundle_inspection_with_tools(session, review, &[])
    }

    pub fn prepare_bundle_inspection_with_tools(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        tools: &[Arc<CallableTool>],
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_reviewed(
            session,
            review,
            serde_json::json!({}),
            RunMode::Inspect,
            tools,
        )
    }

    pub fn prepare_published_tool(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        declaration: &ToolDeclaration,
        arguments: Value,
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_published_tool_with_tools(session, review, declaration, arguments, &[])
    }

    pub fn prepare_published_tool_with_tools(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        declaration: &ToolDeclaration,
        arguments: Value,
        tools: &[Arc<CallableTool>],
    ) -> Result<ScriptRun, ScriptError> {
        declaration.validate(true).map_err(ScriptError::Input)?;
        if declaration.can == ToolAccess::Destroy {
            return Err(ScriptError::Input("destroy tools cannot be published"));
        }
        let fields = arguments
            .as_object()
            .ok_or(ScriptError::Input("expected tool arguments object"))?;
        declaration
            .validate_arguments(fields)
            .map_err(ScriptError::Input)?;
        self.prepare_reviewed(
            session,
            review,
            arguments,
            RunMode::Published {
                expected: declaration.clone(),
            },
            tools,
        )
    }

    pub fn finish_inspection(
        &self,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<ScriptInspection, ScriptError> {
        if !matches!(staged.mode, RunMode::Inspect) || !staged.commands.is_empty() {
            return Err(ScriptError::Input(
                "expected a side-effect-free script inspection",
            ));
        }
        self.verify_staged(&staged, cancel)?;
        if let Some(tool) = &staged.declaration {
            tool.validate(true).map_err(ScriptError::Input)?;
        }
        if staged.listeners.len() > listeners::MAX_LISTENERS {
            return Err(ScriptError::Input("too many listeners"));
        }
        for listener in &staged.listeners {
            listener.validate().map_err(ScriptError::Input)?;
        }
        Ok(ScriptInspection {
            stamp: staged.stamp,
            fingerprint: staged.fingerprint,
            tool: staged.declaration,
            listeners: staged.listeners,
            approval: staged.approval,
            tool_grants: staged.tool_grants,
        })
    }

    pub fn start_listeners(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        inspection: &ScriptInspection,
    ) -> Result<ListenerSession, ScriptError> {
        review.verify_session(session)?;
        if inspection.stamp.generation != session.stamp().generation
            || inspection.fingerprint != review.fingerprint()
            || inspection.listeners.is_empty()
        {
            return Err(ScriptError::Input(
                "expected a current inspection with listeners",
            ));
        }
        check_approval(
            &self.approvals.lock().unwrap(),
            review.fingerprint(),
            &inspection.approval,
        )?;
        inspection.tool_grants.check()?;
        Ok(ListenerSession {
            review: review.clone(),
            tool_grants: inspection.tool_grants.clone(),
            declaration: inspection.tool.clone(),
            generation: session.stamp().generation,
            cancel: Cancellation::default(),
            overlay: ListenerOverlay::default(),
            listeners: inspection.listeners.clone(),
            approval: inspection.approval.clone(),
            in_flight: Arc::default(),
            worker: Arc::default(),
        })
    }

    fn lower(review: &BundleScript, tools: &[Arc<CallableTool>]) -> Result<String, ScriptError> {
        if review.kind() == BundleScriptKind::ToolPatch && !tools.is_empty() {
            patch::preview_tool_patch_with_tools(review.source(), tools)
        } else {
            Ok(review.javascript()?.into_owned())
        }
    }

    fn lower_tools(
        root: Option<&BundleScript>,
        tools: &[Arc<CallableTool>],
    ) -> Result<Vec<wire::UserTool>, ScriptError> {
        tools
            .iter()
            .map(|tool| {
                Ok(wire::UserTool {
                    id: tool.id,
                    root: root.and_then(BundleScript::stable_id) == Some(tool.id),
                    source: Self::lower(&tool.review, tools)?,
                    declaration: tool.declaration.clone(),
                })
            })
            .collect()
    }

    /// Check the whole proposed list before it can prevent unrelated scripts from running.
    pub fn check_callable_tools(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        tools: &[Arc<CallableTool>],
    ) -> Result<(), ScriptError> {
        let mut request = self
            .prepare_bundle_inspection_with_tools(session, review, tools)?
            .request;
        request.user_tools = Self::lower_tools(None, tools)?;
        // Leave room for a caller, its arguments and track IDs without reserving session IDs.
        request.source.clear();
        request.new_track_ids = Some(vec![u32::MAX; MAX_TRACKS]);
        // A control byte in a valid JS comment can become six JSON bytes (\\u00xx).
        if serde_json::to_vec(&request)?.len() + 6 * MAX_SOURCE + MAX_ARGUMENTS > wire::MAX_REQUEST
        {
            return Err(ScriptError::Input(
                "callable tools exceed the script request budget; disable another tool first",
            ));
        }
        Ok(())
    }

    fn prepare_reviewed(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        arguments: Value,
        mode: RunMode,
        tools: &[Arc<CallableTool>],
    ) -> Result<ScriptRun, ScriptError> {
        let fingerprint = review.fingerprint();
        let approval = self.require_approval(fingerprint)?;
        review.verify_session(session)?;
        if tools.len() > wire::MAX_USER_TOOLS {
            return Err(ScriptError::Input("too many callable user tools"));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for tool in tools {
            if !ids.insert(tool.id) || !names.insert(tool.declaration.mcp_name()) {
                return Err(ScriptError::Input(
                    "duplicate callable user tool ID or name",
                ));
            }
            tool.verify_session(session)?;
        }
        let grants = ToolGrants(tools.iter().map(Arc::downgrade).collect());
        grants.check()?;
        let code = Self::lower(review, tools)?;
        let mut run = self.prepare_run(
            session,
            RunSource {
                code,
                fingerprint,
                approval,
                review: Some(review.clone()),
            },
            arguments,
            mode,
        )?;
        if run.request.mode.allows_user_tools() {
            run.request.user_tools = Self::lower_tools(Some(review), tools)?;
        }
        run.tool_grants = grants;
        Ok(run)
    }

    fn require_approval(&self, fingerprint: Fingerprint) -> Result<Arc<Approval>, ScriptError> {
        self.approvals
            .lock()
            .unwrap()
            .get(&fingerprint)
            .cloned()
            .ok_or(ScriptError::Unapproved(fingerprint))
    }

    fn prepare_run(
        &self,
        session: &ProjectSession,
        source: RunSource,
        arguments: Value,
        mode: RunMode,
    ) -> Result<ScriptRun, ScriptError> {
        let RunSource {
            code,
            fingerprint,
            approval,
            review,
        } = source;
        if !arguments.is_object() || serde_json::to_vec(&arguments)?.len() > MAX_ARGUMENTS {
            return Err(ScriptError::Input("expected a bounded arguments object"));
        }
        let tracks = session.document().manifest()["tracks"].as_array();
        let count = tracks.map_or(0, Vec::len);
        if count > MAX_TRACKS {
            return Err(ScriptError::Input("project contains too many tracks"));
        }
        let mut ids = Vec::with_capacity(count);
        let mut views = Vec::with_capacity(count);
        let mut racks = std::collections::BTreeMap::new();
        let mut rack_chains = std::collections::BTreeMap::new();
        let mut rack_layouts = std::collections::BTreeMap::new();
        let mut instrument_restorations = std::collections::BTreeMap::new();
        let mut rack_budget = rack_grouping::RackBudget::default();
        let mut rack_chain_budget = rack::MAX_PROJECT_CHAIN_ROWS;
        let mut macro_budget = instrument_macros::MAX_MACRO_SNAPSHOT_BYTES;
        let mut rhythms = std::collections::BTreeMap::new();
        let mut rhythm_budget = rhythm::MAX_RHYTHM_TRACKS;
        let mut mosaics = std::collections::BTreeMap::new();
        let mut mosaic_attempts = mosaic::MAX_TRACKS;
        let mut mosaic_bytes = mosaic::MAX_SNAPSHOT_BYTES;
        let mut sample_infos = std::collections::BTreeMap::new();
        let mut sample_budget = sample_info::MAX_SAMPLE_INFO_TRACKS;
        let mut twins = std::collections::BTreeMap::new();
        let mut twin_budget = twin::MAX_TWIN_TRACKS;
        let mut device_budget = project_view::MAX_DEVICES;
        let mut midi_source_budget = wire::MAX_RESPONSE / 8;
        let mut parameter_budget = project_view::MAX_DEVICE_PARAMETERS;
        let mut master_devices = DeviceChain::capture(
            &session.document().manifest()["master"]["devices"],
            "builtinKind",
            &mut device_budget,
            |_| None,
        );
        for (index, device) in master_devices.0.iter_mut().flatten().enumerate() {
            device.id = session.master_audio_device_id(index);
        }
        for (index, track) in tracks.into_iter().flatten().enumerate() {
            let id = session
                .track_id(index)
                .ok_or(ScriptError::Input("track has no session identity"))?;
            let public_id = script_track_id(id).ok_or(ScriptError::Input(
                "track identity exceeds the script range",
            ))?;
            ids.push((public_id, id));
            let mut view = Track::new(public_id, track, |index| {
                session.track_id(index).and_then(script_track_id)
            });
            if view.kind == "instrument" {
                view.midi_sources = midi_routes::capture_sources(
                    track,
                    public_id,
                    &mut midi_source_budget,
                    |index| session.track_id(index).and_then(script_track_id),
                );
            }
            view.group_id = track["groupId"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| session.track_id(index))
                .and_then(script_track_id)
                .map_or(-1, i64::from);
            view.capture_devices(
                track,
                &mut device_budget,
                session,
                id,
                &mut parameter_budget,
            );
            view.capture_insert_racks(session, id, &mut rack_budget);
            if twin_budget > 0 && view.is_builtin_twin() {
                twin_budget -= 1;
                if let Ok(snapshot) = session.script_twin_snapshot(id) {
                    twins.insert(public_id, snapshot.into());
                }
            }
            if rack_chain_budget > 0
                && let Some(rack) = rack::RackKind::capture(track)
                && let Some(device) = session.device_id(id, ndms_session::DeviceKind::Instrument, 0)
                && let Ok(state) = session.rack_state_with_budget(device, &mut rack_budget.reads)
                && let Some(mut chains) =
                    rack::RackChains::capture(&state, &mut rack_chain_budget, &mut macro_budget)
            {
                if let Some(macros) = &mut chains.macros {
                    let document = session.document();
                    macros.read_custom(&state, |child| {
                        ndms_session::custom_rack_slots(document, document.manifest(), child)
                    });
                }
                racks.insert(public_id, rack);
                rack_chains.insert(public_id, chains);
                if let Some(mut layout) = rack_reads::capture(&state, &mut rack_budget.layout) {
                    layout.hide_local_names(session.document().manifest());
                    rack_layouts.insert(public_id, layout);
                    if rack == rack::RackKind::Instrument
                        && let Some(restoration) = rack_budget.capture(&state, &track["instrument"])
                    {
                        if state.chains[0]
                            .sampler
                            .as_ref()
                            .is_some_and(|sample| sample.frames > 0)
                        {
                            sample_infos
                                .insert(public_id, sample_info::SampleSnapshot::Unavailable);
                        }
                        instrument_restorations.insert(public_id, restoration);
                    }
                }
            }
            if rhythm_budget > 0
                && track["type"].as_u64() == Some(1)
                && track["instrument"]["kind"].as_u64() == Some(12)
                && (track["instrument"]["pluginId"].is_null()
                    || track["instrument"]["pluginId"].as_str() == Some(""))
            {
                rhythm_budget -= 1;
                if let Ok(snapshot) = session.script_rhythm_pattern(id) {
                    rhythms.insert(
                        public_id,
                        rhythm::RhythmTrack::from(snapshot)
                            .with_controls(session.script_rhythm_controls(id).ok()),
                    );
                }
            }
            if let Some(snapshot) =
                mosaic::capture(session, id, track, &mut mosaic_attempts, &mut mosaic_bytes)
            {
                mosaics.insert(public_id, snapshot);
            }
            if let Some(sample) = sample_info::SampleSnapshot::capture(
                session,
                id,
                track,
                &mut sample_budget,
                !matches!(mode, RunMode::Published { .. }),
                matches!(mode, RunMode::Run),
            ) {
                sample_infos.insert(public_id, sample);
            }
            views.push(view);
        }
        rack_grouping::capture_master(session, &mut master_devices, &mut rack_budget);
        let sidechains = sidechains::Sidechains::capture(session, &ids);
        let links = links::Links::capture(session, &ids);
        let arrangement = Arrangement::capture(
            session.document(),
            session.tempo_overridden(),
            views
                .iter()
                .zip(tracks.into_iter().flatten())
                .map(|(view, track)| (view.id, track)),
        );
        let automation = automation::AutomationView::capture(
            session,
            std::iter::once((0, None, &session.document().manifest()["master"])).chain(
                ids.iter()
                    .zip(tracks.into_iter().flatten())
                    .map(|(&(id, track), node)| (id, Some(track), node)),
            ),
        );
        let transport = Transport::capture(session, ScriptTransport::default())?;
        let mut reserved = Vec::new();
        let new_track_ids = matches!(mode, RunMode::Run | RunMode::Published { .. }).then(|| {
            let mut public_ids = Vec::new();
            for _ in count..MAX_TRACKS {
                let reservation = session.reserve_track();
                let Some(public_id) = script_track_id(reservation.id()) else {
                    break;
                };
                reserved.push((public_id, reservation));
                public_ids.push(public_id);
            }
            public_ids
        });
        let midi_roles = midi_roles::MidiRoles::capture(session, &views);
        Ok(ScriptRun {
            sample_import: None,
            mosaic_import: None,
            multisample: None,
            tool_grants: ToolGrants::default(),
            command_source: matches!(mode, RunMode::Run).then(|| session.command_snapshot()),
            request: Request {
                mode,
                source: code,
                arguments,
                project: ProjectView {
                    tracks: views,
                    midi_roles,
                    sidechains,
                    links,
                    transport,
                    session_selection: None,
                    tempo_automated: session.tempo_automated(),
                    key: session.document().project_key(),
                    master_devices,
                    master_layout_changed: false,
                    racks,
                    rack_chains,
                    rack_layouts,
                    instrument_restorations,
                    twins,
                    mosaics,
                    rhythms,
                    sample_infos,
                    shared_versions: None,
                    can_annotate_versions: false,
                    patch_diagnostics: review
                        .as_ref()
                        .is_some_and(|bundle| bundle.kind() == BundleScriptKind::ToolPatch),
                    can_copy_versions: false,
                    draft_id: None,
                    history_actions: None,
                    playback_epoch: None,
                    recorder_epoch: None,
                    recorder_only: false,
                    queued_launches: Default::default(),
                    midi_controller: None,
                    theme_actions: None,
                    host_tools: Vec::new(),
                    host_replies: Vec::new(),
                    shared_appearance: None,
                    shared_live: None,
                    shared_samples: None,
                    shared_sources: None,
                    sample_import: None,
                    mosaic_import: None,
                    multisample: None,
                    factory_drum_kits: ndms_session::factory_kit_catalog(),
                    automation,
                    instrument_copy_bytes: 0,
                    tempo_override_requested: false,
                    initial_tempo_curve: session.tempo_automated() || session.tempo_overridden(),
                },
                arrangement,
                new_track_ids,
                user_tools: Vec::new(),
            },
            stamp: session.stamp(),
            fingerprint,
            approval,
            ids,
            reserved,
            review,
            event_permit: None,
            listener_worker: None,
            version_publication: None,
            midi_controller_lease: None,
            theme_action_lease: None,
            host_lease: None,
            appearance_publication: None,
            live_publication: None,
            user_preset_resolver: None,
            sample_publication: None,
            source_publication: None,
        })
    }

    /// Evaluate away from the UI and audio threads. The session is never shared with the worker.
    pub fn execute(&self, run: ScriptRun, cancel: &Cancellation) -> Result<StagedRun, ScriptError> {
        self.execute_with_source_diagnostics(run, cancel)
            .map_err(|error| match error {
                ScriptError::Source(diagnostic) => ScriptError::Rejected(diagnostic.message),
                error => error,
            })
    }

    /// Evaluate with a source location for local editors that can display it.
    pub fn execute_with_source_diagnostics(
        &self,
        mut run: ScriptRun,
        cancel: &Cancellation,
    ) -> Result<StagedRun, ScriptError> {
        let multisample = run.multisample.take();
        let (multisample_access, capture_multisample) = match multisample {
            Some(grant) => (Some(grant.access), Some(grant.capture)),
            None => (None, None),
        };
        let check = || {
            mosaic::import::check_multisample(multisample_access.as_ref())?;
            if cancel.is_cancelled() {
                return Err(ScriptError::Cancelled);
            }
            if run
                .theme_action_lease
                .as_ref()
                .is_some_and(|lease| lease.strong_count() == 0)
            {
                return Err(ScriptError::Input("theme action permission was withdrawn"));
            }
            run.tool_grants.check()?;
            project_history::check(run.version_publication.as_deref())?;
            theme::check(run.appearance_publication.as_deref())?;
            live::check(run.live_publication.as_deref(), false)?;
            source_reads::check(run.source_publication.as_deref())?;
            sample_info::publication::check(run.sample_publication.as_deref())?;
            check_approval(
                &self.approvals.lock().unwrap(),
                run.fingerprint,
                &run.approval,
            )
        };
        check()?;
        if let Some(offer) = &mut run.request.project.midi_controller
            && offer.mapping_count.is_some()
        {
            let live = run
                .request
                .project
                .shared_live
                .as_deref()
                .filter(|_| run.live_publication.is_some())
                .and_then(|raw| serde_json::from_str(raw).ok());
            offer.check_mappings(
                live.as_ref()
                    .and_then(|v: &serde_json::Value| v.pointer("/controller/mappings")),
            );
        }
        let mut instrument = run
            .mosaic_import
            .take()
            .map(|grant| grant.prepare(&mut run.request.project, || check().is_err()))
            .transpose()?;
        check()?;
        let mut prepare_multisample = if let Some(capture) = capture_multisample {
            let (snapshot, prepare) = capture(&|| check().is_err())?;
            run.request.project.multisample = Some(snapshot);
            Some(prepare)
        } else {
            None
        };
        let sample = if let Some(grant) = run.sample_import.take() {
            let snapshot = run
                .command_source
                .as_ref()
                .ok_or(ScriptError::Input("sample import requires a local run"))?;
            Some(grant.prepare(&mut run.request.project, snapshot, &run.ids, check)?)
        } else {
            None
        };
        check()?;
        let plugin_catalog =
            plugin_edits::Catalog::decode(run.request.project.shared_live.as_deref())
                .map_err(ScriptError::Input)?;
        if !plugin_catalog.is_current(run.stamp) {
            return Err(ScriptError::Input(
                "plug-in parameters are not shared for this revision",
            ));
        }
        let outcome = match &run.listener_worker {
            Some(worker) => worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .evaluate(&self.executable, &run.request, check)?,
            None => process::evaluate(&self.executable, &run.request, check)?,
        };
        let output = outcome.map_err(|failure| {
            failure.into_error(javascript_line_breaks(&run.request.source).count() + 1)
        })?;
        if !output.answered.is_empty() {
            return Err(ScriptError::Input("unexpected host replies"));
        }
        if output.edits.len() > MAX_EDITS {
            return Err(ScriptError::Input("too many staged edits"));
        }
        let (destructive_operations, validate_clip_edits) =
            validate_edit_access(&run.request, &output)?;
        if run.request.project.can_annotate_versions && !output.edits.is_empty() {
            return Err(ScriptError::Input(
                "version annotation must be the only edit in a run",
            ));
        }
        if (output.history.is_some() || output.transport_action.is_some())
            && (!matches!(run.request.mode, RunMode::Run)
                || run.request.project.can_annotate_versions
                || !matches!(
                    output.declaration.as_ref().map(|tool| tool.can),
                    Some(ToolAccess::Change | ToolAccess::Destroy)
                )
                || (output.history.is_some() && output.transport_action.is_some())
                || !output.edits.is_empty()
                || output.version_request.is_some()
                || output.draft.is_some()
                || !output.granted_edits.is_empty())
        {
            return Err(ScriptError::Input(
                "history or playback must be the only action in a direct change run",
            ));
        }
        if (output.theme_action.is_some() || output.host_request.is_some())
            && (!matches!(run.request.mode, RunMode::Run)
                || (output.theme_action.is_some() && output.host_request.is_some())
                || run.request.project.can_annotate_versions
                || !output.standalone()
                || !output.result.is_null())
        {
            return Err(ScriptError::Input("expected one standalone owner request"));
        }
        let access = output.declaration.as_ref().map(|tool| tool.can);
        let host_request = if let Some(request) = output.host_request {
            if !request.permitted(&run.request.project.host_tools, access) {
                return Err(ScriptError::Input("unapproved host operation"));
            }
            let lease = run
                .host_lease
                .take()
                .filter(|lease| lease.strong_count() != 0)
                .ok_or(ScriptError::Input("host permission was withdrawn"))?;
            let input = request
                .needs_result()
                .then(|| serde_json::to_vec(&run.request))
                .transpose()?;
            Some(host_tools::Pending {
                request,
                lease,
                input,
                receipts: Vec::new(),
            })
        } else {
            None
        };
        let theme_action = if let Some(action) = output.theme_action {
            if !action.valid()
                || !run
                    .request
                    .project
                    .theme_actions
                    .is_some_and(|offer| offer.permits(&action.name, access))
            {
                return Err(ScriptError::Input(
                    "a theme request must be the only action in an approved local run",
                ));
            }
            let lease = run
                .theme_action_lease
                .clone()
                .filter(|lease| lease.strong_count() != 0)
                .ok_or(ScriptError::Input("theme action permission was withdrawn"))?;
            Some((action, lease))
        } else {
            None
        };
        let midi_controller = if let Some(action) = output.midi_controller {
            if !matches!(run.request.mode, RunMode::Run)
                || run.request.project.can_annotate_versions
                || output.history.is_some()
                || output.transport_action.is_some()
                || output.version_request.is_some()
                || output.draft.is_some()
                || !output.edits.is_empty()
                || !output.granted_edits.is_empty()
                || !run
                    .request
                    .project
                    .midi_controller
                    .as_ref()
                    .is_some_and(|offer| {
                        action.in_bounds(offer)
                            && action
                                .permitted(offer, output.declaration.as_ref().map(|tool| tool.can))
                    })
            {
                return Err(ScriptError::Input(
                    "a MIDI controller operation must be the only action in an approved local run",
                ));
            }
            let lease = run
                .midi_controller_lease
                .take()
                .filter(|lease| lease.strong_count() != 0)
                .ok_or(ScriptError::Input(
                    "MIDI controller permission was withdrawn",
                ))?;
            // check_mappings only keeps this count for a published, complete input snapshot.
            let shared = run
                .request
                .project
                .midi_controller
                .as_ref()
                .is_some_and(|offer| offer.mapping_count.is_some());
            Some(ControllerRequest {
                action,
                lease,
                shared,
            })
        } else {
            None
        };
        let history = if let Some(action) = output.history {
            let offered =
                run.request
                    .project
                    .history_actions
                    .as_ref()
                    .ok_or(ScriptError::Input(
                        "history actions were not enabled for this run",
                    ))?;
            Some((action, offered.contains(&action)))
        } else {
            None
        };
        let playback = if let Some(command) = output.transport_action {
            let project = &run.request.project;
            command
                .validate(&run.request.arrangement, project, |id, track| {
                    run.ids.contains(&(id, track))
                })
                .map_err(ScriptError::Input)?;
            if command.cancellation_pending(project) == Some(false) {
                return Err(ScriptError::Input("no matching queued Session launch"));
            }
            Some(PlaybackRequest {
                queue_revision: project.queued_launches.revision,
                command,
                epoch: match command {
                    PlaybackAction::Recorder(_) => project.recorder_epoch,
                    _ => project.playback_epoch,
                }
                .ok_or(ScriptError::Input(
                    "this live control was not enabled for this run",
                ))?,
                playing: project.transport.playing,
                beat: project.transport.position_beats,
                loop_record_replace: project.transport.loop_record_replace,
            })
        } else {
            None
        };
        let draft = if let Some(draft) = output.draft {
            if !matches!(run.request.mode, RunMode::Run)
                || run.request.project.can_annotate_versions
                || !matches!(
                    output.declaration.as_ref().map(|tool| tool.can),
                    Some(ToolAccess::Change | ToolAccess::Destroy)
                )
                || !output.edits.is_empty()
                || output.version_request.is_some()
                || !output.granted_edits.is_empty()
            {
                return Err(ScriptError::Input(
                    "a draft must be the only edit in a direct change run",
                ));
            }
            let draft = draft.check(&run, self, cancel)?;
            check()?;
            Some(draft)
        } else {
            None
        };
        if let Some(annotation) = &output.version_request {
            let snapshot = run
                .request
                .project
                .shared_versions
                .as_deref()
                .filter(|_| {
                    run.request.project.can_annotate_versions
                        && run.version_publication.is_some()
                        && matches!(run.request.mode, RunMode::Run)
                        && matches!(
                            output.declaration.as_ref().map(|tool| tool.can),
                            Some(ToolAccess::Change | ToolAccess::Destroy)
                        )
                })
                .ok_or(ScriptError::Input("invalid staged version annotation"))?;
            annotation.project(
                &mut serde_json::from_str(snapshot)?,
                run.request.project.can_copy_versions,
                output
                    .declaration
                    .as_ref()
                    .is_some_and(|tool| tool.can == ToolAccess::Destroy),
            )?;
        }
        let mut arrangement = run.request.arrangement;
        let mut project = run.request.project;
        let mut ids = run.ids;
        let mut reserved = run.reserved.into_iter();
        let mut commands = Vec::with_capacity(output.edits.len());
        let mut staged_kit_pads = 0;
        let mut staged_mosaic_programs = 0;
        let mut loaded_mosaic_preset = false;
        let mut mosaic_destination = None;
        let mut multisample_presets = None;
        let mut sample_frames = 0;
        let mut renders_audio = false;
        let direct_change = matches!(run.request.mode, RunMode::Run)
            && matches!(
                output.declaration.as_ref().map(|tool| tool.can),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            );
        plugin_catalog.mark_rack_plugins(&mut project);
        for (index, mut edit) in output.edits.into_iter().enumerate() {
            let plugins = edit.maps_plugin(&mut project)
                || edit.regroups_plugin(&project)
                || edit.transfers_plugin(&project);
            let places_plugins = direct_change
                && run.live_publication.is_some()
                && (output.granted_edits.iter()).all(|grant| grant.index != index);
            if plugins && !places_plugins {
                return Err(ScriptError::Input("edits exceed the tool capability"));
            }
            if matches!(edit, wire::Edit::RebindMidiOutputRole { preview: true, .. }) {
                return Err(ScriptError::Input("MIDI previews cannot make changes"));
            }
            project.sidechains.observe_edit(&edit);
            if matches!(edit, wire::Edit::AddPluginParamAutomation { .. })
                || plugin_catalog
                    .current_automation(run.stamp)
                    .is_some_and(|grant| grant.covers(&project, &edit))
            {
                let grant = plugin_catalog
                    .current_automation(run.stamp)
                    .filter(|_| run.live_publication.is_some())
                    .ok_or(ScriptError::Input(
                        "hosted automation is not shared for this revision",
                    ))?;
                let (_, target) = grant
                    .stage(&mut project, &edit)
                    .map_err(ScriptError::Input)?
                    .ok_or(ScriptError::Input("invalid hosted automation target"))?;
                let target =
                    target.ok_or(ScriptError::Input("duplicate staged hosted automation"))?;
                commands.push(Command::AddAutomationLane { target });
            } else if let Some(action) = plugin_edits::Action::from_edit(&edit) {
                if run.live_publication.is_none() {
                    return Err(ScriptError::Input("plug-in catalog is not shared"));
                }
                let mut reservation = None;
                let staged = action
                    .stage(&plugin_catalog, &mut project, &mut arrangement, || {
                        let (id, reserved) = reserved.next()?;
                        reservation = Some(reserved);
                        Some(id)
                    })
                    .map_err(ScriptError::Input)?
                    .ok_or(ScriptError::Input("invalid shared plug-in edit"))?;
                staged.append_commands(&mut ids, reservation, &mut commands)?;
            } else if let Some((edit, _)) = project
                .midi_roles
                .stage(
                    &project.tracks,
                    &edit,
                    matches!(run.request.mode, RunMode::Run) && !project.transport.playing,
                )
                .map_err(ScriptError::Input)?
            {
                commands.push(Command::EditMidiOutputRole { edit });
            } else if let Some((id, destination)) = midi_routes::stage(
                &mut project,
                &edit,
                matches!(run.request.mode, RunMode::Run),
            )
            .map_err(ScriptError::Input)?
            {
                commands.push(Command::SetExternalMidi {
                    track: track_order::resolve_track(&ids, id)?,
                    destination,
                });
            } else if matches!(edit, wire::Edit::LoadMosaicPreset { .. })
                || edit.mosaic_import().is_some()
            {
                if !matches!(run.request.mode, RunMode::Run) {
                    return Err(ScriptError::Input(
                        "factory Mosaic presets require a local tool run",
                    ));
                }
                let mapped = if let Some(args) = edit.multisample_args() {
                    let prepare = prepare_multisample.take().ok_or(ScriptError::Input(
                        "only one multisample apply is permitted per reviewed run",
                    ))?;
                    let (preset, report, publish) = prepare(args, &|| check().is_err())?;
                    multisample_presets = publish;
                    project.mosaic_import = Some(mosaic::import::Descriptor::from_preset(
                        mosaic::import::MULTISAMPLE_OPERATION,
                        &preset,
                        report,
                    )?);
                    Some(preset)
                } else {
                    None
                };
                let mut reservation = None;
                let load = mosaic::Load::stage(
                    &mut project,
                    &mut arrangement,
                    &edit,
                    || {
                        let (id, reserved) = reserved.next()?;
                        reservation = Some(reserved);
                        Some(id)
                    },
                    &mut staged_mosaic_programs,
                )
                .map_err(ScriptError::Input)?
                .ok_or(ScriptError::Input("expected a staged Mosaic instrument"))?;
                let track = if let Some(reservation) = reservation {
                    let track = reservation.id();
                    commands.push(Command::CreateReservedInstrumentTrack {
                        reservation,
                        kind: 17,
                    });
                    ids.push((load.track, track));
                    track
                } else {
                    track_order::resolve_track(&ids, load.track)?
                };
                check()?;
                let preset = match load.source {
                    mosaic::Source::Factory(factory) => {
                        ndms_session::PreparedFactoryMosaicPreset::prepare(factory, || {
                            check().is_err()
                        })?
                    }
                    mosaic::Source::Selected(_) if mapped.is_some() => {
                        mosaic_destination = load.zones.map(|zones| (track, zones));
                        mapped.expect("prepared multisample")
                    }
                    mosaic::Source::Selected(report) => {
                        let (preset, approved) = instrument
                            .take()
                            .ok_or(ScriptError::Input("Mosaic instrument is not selected"))?;
                        let (_, _, _, selection) =
                            edit.mosaic_import().expect("selected Mosaic edit");
                        if selection.is_some_and(|value| value != approved) {
                            return Err(ScriptError::Input(
                                "use the owner's selected preset or controllers",
                            ));
                        }
                        let count = report["imported"]
                            .as_u64()
                            .ok_or(ScriptError::Input("invalid Mosaic import count"))?;
                        mosaic_destination = Some((track, count));
                        preset
                    }
                };
                check()?;
                commands.push(Command::LoadFactoryMosaicPreset {
                    track,
                    chain: load.chain,
                    preset,
                });
                loaded_mosaic_preset = true;
            } else if let Some(request) = factory_presets::PresetRequest::from_edit(&edit) {
                if matches!(request, factory_presets::PresetRequest::User { .. })
                    && run.user_preset_resolver.is_none()
                {
                    return Err(ScriptError::Input("user preset edits are not approved"));
                }
                if request.mosaic_sound().is_some() {
                    if !matches!(run.request.mode, RunMode::Run) {
                        return Err(ScriptError::Input(
                            "factory Mosaic presets require a local tool run",
                        ));
                    }
                    loaded_mosaic_preset = true;
                }
                let mut reservation = None;
                let staged = request
                    .stage(
                        &mut project,
                        &mut arrangement,
                        &mut staged_mosaic_programs,
                        || {
                            let (id, reserved) = reserved.next()?;
                            reservation = Some(reserved);
                            Some(id)
                        },
                        |reference| (run.user_preset_resolver.as_deref()?)(reference),
                    )
                    .map_err(ScriptError::Input)?;
                staged.append_commands(&mut ids, reservation, &mut commands, |sound| {
                    check()?;
                    Ok(ndms_session::PreparedFactoryMosaicPreset::prepare(
                        sound,
                        || check().is_err(),
                    )?)
                })?;
            } else if let Some((track, destination)) = sample_info::import::stage_destination(
                &mut project,
                &mut arrangement,
                &edit,
                &mut sample_frames,
            )
            .map_err(ScriptError::Input)?
            {
                let asset = sample
                    .as_ref()
                    .ok_or(ScriptError::Input("sample import requires owner approval"))?;
                let track = if track == 0
                    && matches!(
                        destination,
                        sample_info::import::SampleDestination::Chamber { .. }
                    ) {
                    TrackId::MASTER
                } else {
                    track_order::resolve_track(&ids, track)?
                };
                commands.push(destination.command(track, asset.clone()));
            } else if let Some(assignment) =
                sample_info::import::Assignment::parse(&edit).map_err(ScriptError::Input)?
            {
                let asset = sample
                    .as_ref()
                    .ok_or(ScriptError::Input("sample import requires owner approval"))?;
                let (track, reservation) = match assignment.track {
                    Some(track) => (track, None),
                    None => {
                        let (id, reserved) = reserved
                            .next()
                            .ok_or(ScriptError::Input("track creation exceeds its limit"))?;
                        (id, Some(reserved))
                    }
                };
                let (root, name) = assignment
                    .stage(&mut project, &mut arrangement, track, &mut sample_frames)
                    .map_err(ScriptError::Input)?;
                commands.push(if let Some(reservation) = reservation {
                    ids.push((track, reservation.id()));
                    Command::create_reserved_sample_track(
                        reservation,
                        assignment.kind,
                        asset.clone(),
                        root,
                        name,
                    )
                } else {
                    Command::load_instrument_sample(
                        track_order::resolve_track(&ids, track)?,
                        assignment.kind,
                        asset.clone(),
                        root,
                        name,
                    )
                });
            } else if let Some(kit) = factory_kits::KitTrack::from_edit(&edit) {
                if !matches!(run.request.mode, RunMode::Run) {
                    return Err(ScriptError::Input("factory kits require a local tool run"));
                }
                use factory_kits::Destination;
                let kit = kit.map_err(|_| ScriptError::Input("unknown factory drum kit"))?;
                let (track, reservation) = match kit.destination {
                    Destination::New { .. } => {
                        let (track, reservation) = reserved
                            .next()
                            .ok_or(ScriptError::Input("track creation exceeds its limit"))?;
                        (track, Some(reservation))
                    }
                    Destination::Existing(track) => (track, None),
                };
                kit.stage(&mut project, &mut arrangement, track, &mut staged_kit_pads)
                    .map_err(ScriptError::Input)?;
                check()?;
                let prepared = kit.recipe.prepare(|| check().is_err());
                check()?;
                commands.push(
                    if let (Destination::New { rhythm }, Some(reservation)) =
                        (kit.destination, reservation)
                    {
                        ids.push((track, reservation.id()));
                        Command::CreateReservedFactoryKitTrack {
                            reservation,
                            rhythm,
                            kit: prepared?,
                        }
                    } else {
                        Command::LoadFactoryKit {
                            track: track_order::resolve_track(&ids, track)?,
                            kit: prepared?,
                        }
                    },
                );
            } else if let Some((kind, name)) = edit.new_track() {
                let (public_id, reservation) = reserved
                    .next()
                    .ok_or(ScriptError::Input("track creation exceeds its limit"))?;
                let mut instrument = None;
                commands.push(match edit {
                    wire::Edit::AddInstrumentTrack { kind } => {
                        instrument = Some(kind);
                        let access = match &run.request.mode {
                            RunMode::Published { expected } => Some(expected.can),
                            _ => output.declaration.as_ref().map(|tool| tool.can),
                        };
                        if access == Some(ToolAccess::Read) {
                            return Err(ScriptError::Input("edit needs change capability"));
                        }
                        Command::CreateReservedInstrumentTrack { reservation, kind }
                    }
                    _ => Command::CreateReservedTrack {
                        reservation,
                        kind,
                        name: name.into(),
                    },
                });
                ids.push((public_id, reservation.id()));
                project.add_track(public_id, kind, name, instrument);
                if validate_clip_edits {
                    arrangement.add_track(public_id, kind);
                }
            } else if let wire::Edit::GroupTracks { track_ids } = &edit {
                let (public_id, reservation) = reserved
                    .next()
                    .ok_or(ScriptError::Input("group creation exceeds its limit"))?;
                track_order::TrackOrder::group(
                    &mut project,
                    &mut arrangement,
                    track_ids,
                    public_id,
                )
                .map_err(ScriptError::Input)?;
                let tracks = track_ids
                    .iter()
                    .map(|&id| track_order::resolve_track(&ids, id))
                    .collect::<Result<_, _>>()?;
                ids.push((public_id, reservation.id()));
                commands.push(Command::GroupReservedTracks {
                    reservation,
                    tracks,
                });
            } else if let Some(order) =
                track_order::TrackOrder::stage(&mut project, &mut arrangement, &edit)
                    .map_err(ScriptError::Input)?
            {
                order.append_commands(&ids, &mut commands)?;
            } else if let Some(change) =
                sidechains::Change::from_edit(&edit).map_err(ScriptError::Input)?
            {
                commands.push(change.command(&ids)?);
                sidechains::Sidechains::stage(&mut project, change).map_err(ScriptError::Input)?;
            } else if let wire::Edit::Mosaic {
                track_id,
                edit: change,
            } = &edit
            {
                project.stage_mosaic(*track_id, change)?;
                commands.push(edit.command(&ids)?);
            } else if let Some((id, kind, root)) =
                edit.sample_root(&project).map_err(ScriptError::Input)?
            {
                commands.push(Command::SetSampleRoot {
                    track: track_order::resolve_track(&ids, id)?,
                    kind,
                    root,
                });
            } else if let wire::Edit::SetTrackInstrument { track_id, kind } = edit {
                project
                    .replace_track_instrument(track_id, kind)
                    .map_err(ScriptError::Input)?;
                commands.push(Command::ReplaceBuiltinInstrument {
                    track: track_order::resolve_track(&ids, track_id)?,
                    kind,
                });
            } else if let Some((track_id, action)) = edit.device_edit() {
                project
                    .stage_device_edit(track_id, action)
                    .map_err(ScriptError::Input)?;
                project.sidechains.device_edit(track_id, action);
                commands.push(edit.command(&ids)?);
            } else if let Some((transfer, _)) = edit
                .stage_device_move(&mut project, &mut arrangement)
                .map_err(ScriptError::Input)?
            {
                let approved = match places_plugins {
                    true => plugin_catalog.editable(),
                    false => Default::default(),
                };
                commands.push(transfer.command(&ids, approved)?);
            } else if let Some((id, action)) = edit.automation_edit().map_err(ScriptError::Input)? {
                let action =
                    action.ok_or(ScriptError::Input("unexpected no-op automation edit"))?;
                let mut automation = std::mem::take(&mut project.automation);
                let (staged, _) = automation
                    .stage(&project, id, Some(&action))
                    .map_err(ScriptError::Input)?;
                project.automation = automation;
                let track = (id != 0)
                    .then(|| track_order::resolve_track(&ids, id))
                    .transpose()?;
                match staged.ok_or(ScriptError::Input("unexpected no-op automation edit"))? {
                    automation::StagedLane::Builtin(expected) => {
                        commands.push(Command::EditBuiltinAutomation {
                            track,
                            expected,
                            action,
                        });
                    }
                    automation::StagedLane::Rack(address) => {
                        commands.extend(automation::rack_lane_commands(track, address, action));
                    }
                }
            } else if let Some((staged, _)) = edit
                .stage_rack_grouping(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(staged.command(&ids, || plugin_catalog.editable())?);
            } else if let Some((staged, _)) = edit
                .stage_insert_macros(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(staged.command(&ids)?);
            } else if let Some((staged, _)) = edit
                .stage_effect_rack(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(staged.command(&ids)?);
            } else if let Some((staged, _)) = edit
                .stage_midi_rack(&mut project)
                .map_err(ScriptError::Input)?
            {
                let track = track_order::resolve_track(&ids, staged.track_id)?;
                commands.extend(staged.edits.into_iter().flatten().map(|edit| {
                    Command::EditInsertRack {
                        track,
                        kind: ndms_session::DeviceKind::Midi,
                        index: staged.index,
                        expected: staged.expected,
                        edit,
                    }
                }));
            } else if let Some((staged, _)) = edit
                .stage_instrument_macros(&mut project)
                .map_err(ScriptError::Input)?
            {
                let track = track_order::resolve_track(&ids, staged.track_id)?;
                commands.extend(
                    staged
                        .edits
                        .into_iter()
                        .flatten()
                        .map(|edit| Command::EditTrackRack { track, edit }),
                );
            } else if let Some((track_id, edit, _)) = edit
                .stage_rack_chain(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(Command::EditTrackRack {
                    track: track_order::resolve_track(&ids, track_id)?,
                    edit,
                });
            } else if let Some((id, change)) =
                track_inputs::InputChange::from_edit(&edit).map_err(ScriptError::Input)?
            {
                change
                    .stage(&mut project, id, matches!(run.request.mode, RunMode::Run))
                    .map_err(ScriptError::Input)?;
                commands.push(
                    change.command(track_order::resolve_track(&ids, id)?, |source| {
                        track_order::resolve_track(&ids, source)
                    })?,
                );
            } else if let Some((track_id, edit)) = edit
                .stage_track_rack(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(Command::EditTrackRack {
                    track: track_order::resolve_track(&ids, track_id)?,
                    edit,
                });
            } else {
                match &mut edit {
                    wire::Edit::Rhythm { track_id, edit } => {
                        if rhythm::is_control_edit(edit) {
                            project
                                .stage_rhythm_control(*track_id, edit)
                                .map_err(ScriptError::Input)?;
                        } else {
                            project
                                .stage_rhythm(*track_id, edit)
                                .map_err(ScriptError::Input)?;
                        }
                    }
                    wire::Edit::Twin { track_id, edit } => {
                        match project
                            .stage_twin(&mut arrangement, *track_id, edit)
                            .map_err(ScriptError::Input)?
                        {
                            twin::TwinReply::Unchanged | twin::TwinReply::FullMatrix => {
                                return Err(ScriptError::Input("unexpected no-op Twin edit"));
                            }
                            twin::TwinReply::Route(resolved) => {
                                let ndms_session::twin::TwinEdit::SetRoute { slot, .. } = edit
                                else {
                                    unreachable!()
                                };
                                *slot = Some(resolved);
                            }
                            twin::TwinReply::Clip(index) => {
                                let _ = i32::try_from(index).map_err(|_| {
                                    ScriptError::Input(
                                        "Twin clip index exceeds the supported integer range",
                                    )
                                })?;
                            }
                            twin::TwinReply::Changed => {}
                        }
                    }
                    wire::Edit::SetDeviceParams { device, raw } => {
                        project
                            .sidechains
                            .device_parameters(*device, raw)
                            .map_err(ScriptError::Input)?;
                        project
                            .stage_rhythm_raw_parameters(*device, raw)
                            .map_err(ScriptError::Input)?;
                        project
                            .stage_twin_raw_parameters(*device)
                            .map_err(ScriptError::Input)?;
                    }
                    _ => {}
                }
                if let wire::Edit::SetSend {
                    track_id,
                    return_bus,
                    level,
                } = edit
                {
                    project.set_sidechain_send(track_id, return_bus, level);
                }
                if let wire::Edit::SetTrackGroup { track_id, group_id } = edit {
                    project.set_track_group(track_id, group_id);
                }
                // A copied audio clip lasts as long as it plays at the tempo staged so far.
                match edit {
                    wire::Edit::SetTempo { bpm } => project.hold_tempo(bpm),
                    wire::Edit::ReenableAutomation {
                        track_id,
                        lane_index,
                    } => {
                        project
                            .reenable_automation(track_id, lane_index)
                            .map_err(ScriptError::Input)?;
                    }
                    _ => {}
                }
                let staged_command = if validate_clip_edits {
                    match arrangement
                        .stage(&edit, project.transport.bpm)
                        .map_err(ScriptError::Input)?
                    {
                        arrangement::EditResult::ArrangementClipCopy { length, bpm } => {
                            let wire::Edit::ArrangementClipToSession {
                                track_id,
                                clip_index,
                                scene,
                            } = edit
                            else {
                                unreachable!()
                            };
                            Some(Command::ArrangementClipToSessionAt {
                                track: track_order::resolve_track(&ids, track_id)?,
                                index: clip_index,
                                scene,
                                bpm,
                                expected_length: length,
                            })
                        }
                        arrangement::EditResult::Consolidated {
                            renders_audio: renders,
                            ..
                        } => {
                            renders_audio |= renders;
                            None
                        }
                        arrangement::EditResult::CaptureScene { at, active } => {
                            let active = active
                                .into_iter()
                                .map(|(track, scene)| {
                                    Ok((track_order::resolve_track(&ids, track)?, scene))
                                })
                                .collect::<Result<_, ScriptError>>()?;
                            Some(Command::CaptureSessionScene { at, active })
                        }
                        staged => {
                            let (changed, _) = staged.into_reply();
                            if !changed {
                                return Err(ScriptError::Input("unexpected no-op clip edit"));
                            }
                            None
                        }
                    }
                } else {
                    None
                };
                let mut command = match staged_command {
                    Some(command) => command,
                    None => edit.command(&ids)?,
                };
                if let Command::ConsolidateClips { sample_rate, .. } = &mut command
                    && let Some(source) = &run.command_source
                {
                    *sample_rate = source.render_sample_rate();
                }
                commands.push(command);
            }
            if commands.len() > MAX_EDITS {
                return Err(ScriptError::Input("too many staged commands"));
            }
        }
        // Verifying backing WAVs and serializing rack state must stay off the UI thread.
        let prepared = if staged_kit_pads == 0
            && sample_frames == 0
            && !loaded_mosaic_preset
            && !renders_audio
        {
            None
        } else {
            check()?;
            let source = run.command_source.ok_or(ScriptError::Input(
                "audio preparation requires a local tool run",
            ))?;
            let preview = source.preview(&commands)?;
            check()?;
            Some(preview)
        };
        let tool_grants = if (mosaic_destination.is_some() || !destructive_operations.is_empty())
            && let Some(used) = output.used_user_tools
        {
            if run.tool_grants.0.len() != run.request.user_tools.len() {
                return Err(ScriptError::Input("inconsistent user tool grants"));
            }
            // Preparation preserves grant order so an unused weak lease need not be upgraded.
            ToolGrants(
                run.tool_grants
                    .0
                    .into_iter()
                    .zip(&run.request.user_tools)
                    .filter_map(|(grant, tool)| used.contains(&tool.id).then_some(grant))
                    .collect(),
            )
        } else {
            run.tool_grants
        };
        Ok(StagedRun {
            prepared,
            mosaic_destination,
            multisample_access,
            multisample_presets,
            destructive_operations,
            commands,
            stamp: run.stamp,
            fingerprint: run.fingerprint,
            approval: run.approval,
            review: run.review,
            tool_grants,
            event_permit: run.event_permit,
            version_publication: run.version_publication,
            appearance_publication: run.appearance_publication,
            live_publication: run.live_publication,
            sample_publication: run.sample_publication,
            source_publication: run.source_publication,
            mode: run.request.mode,
            cancel: cancel.clone(),
            declaration: output.declaration,
            version_request: output.version_request,
            history,
            playback,
            midi_controller,
            theme_action,
            host_request,
            draft,
            listeners: output.listeners,
            stop_mode: output.stop_mode,
            result: output.result,
            log: output.log,
            warnings: output.warnings,
        })
    }

    /// Apply a successful run against the captured revision in one undo step.
    /// MIDI output routing edits require the current transport state.
    pub fn commit(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(session, staged, cancel, None, CommitKind::Regular)
    }

    /// Apply a successful run with the transport state at commit time.
    pub fn commit_with_transport(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: ScriptTransport,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            Some(transport),
            CommitKind::Regular,
        )
    }

    /// Apply this exact local batch once after confirming its destructive edits.
    /// MIDI output routing edits require the current transport state.
    pub fn commit_with_destroy_confirmation(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(session, staged, cancel, None, CommitKind::Confirmed)
    }

    /// Apply this exact confirmed local batch with the transport state at commit time.
    pub fn commit_with_destroy_confirmation_and_transport(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: ScriptTransport,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            Some(transport),
            CommitKind::Confirmed,
        )
    }

    /// Issue the reviewed request on the owner thread after rechecking the run's grants.
    pub fn commit_transport_action(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        epoch: u64,
        live: ScriptTransport,
        apply: &mut impl FnMut(&ProjectSession, PlaybackAction) -> Result<(), ScriptError>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            Some(live),
            CommitKind::Transport(epoch, apply),
        )
    }

    /// Apply exactly the requested action after the owner confirms its current MIDI input scope.
    pub fn commit_midi_controller_action(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        apply: &mut MidiControllerOwner<'_>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            None,
            CommitKind::MidiController(&mut |session, action| apply(session, action).map(|_| None)),
        )
    }

    /// Return the confirmed controller, profile list or focus to the local console.
    /// Only a run with the matching, still-live controller read grant can receive it.
    pub fn commit_midi_controller_with_result(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        apply: &mut MidiControllerOwner<'_, Value>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            None,
            CommitKind::MidiController(&mut |session, action| apply(session, action).map(Some)),
        )
    }

    /// Recheck a standalone request before the owner dispatches it. Its receipt is still pending.
    pub fn authorize_host_request(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<RunResult, ScriptError> {
        self.authorize_with_continuation(session, staged, cancel)
            .map(|(outcome, _)| outcome)
    }

    /// Apply the single theme request after explicit owner confirmation.
    pub fn commit_theme_action(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        apply: &mut ThemeActionOwner<'_>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(session, staged, cancel, None, CommitKind::Theme(apply))
    }

    /// Apply exactly the history step confirmed by the project owner.
    pub fn commit_history_action(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(session, staged, cancel, None, CommitKind::History)
    }

    /// Apply the one confirmed history request. Only the owner knows the destination.
    pub fn commit_version_request(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        write: &mut VersionOwner<'_>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(session, staged, cancel, None, CommitKind::Version(write))
    }

    /// Apply a validated, non-destructive controller run in its current movement's undo step.
    pub fn commit_controller_with_transport(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: ScriptTransport,
        previous: Option<Stamp>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_tool(
            session,
            staged,
            cancel,
            Some(transport),
            CommitKind::Controller(previous),
        )
    }

    fn commit_tool(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: Option<ScriptTransport>,
        kind: CommitKind<'_>,
    ) -> Result<RunResult, ScriptError> {
        if staged.version_request.is_some() != matches!(kind, CommitKind::Version(_)) {
            return Err(ScriptError::Input(
                "confirm this run's version annotation first",
            ));
        }
        if matches!(kind, CommitKind::Confirmed) {
            if !matches!(staged.mode, RunMode::Run)
                || (staged.mosaic_destination.is_none() && staged.destructive_operations.is_empty())
            {
                return Err(ScriptError::Input("expected a destructive local tool run"));
            }
        } else {
            if !matches!(staged.mode, RunMode::Run | RunMode::Published { .. }) {
                return Err(ScriptError::Input(
                    "result requires its inspection or listener owner",
                ));
            }
            if staged.mosaic_destination.is_some() {
                return Err(ScriptError::Input(
                    "confirm the selected Mosaic import first",
                ));
            }
            if !staged.destructive_operations.is_empty() {
                return Err(ScriptError::Input(
                    "confirm this run's destructive edits first",
                ));
            }
        }
        self.commit_run_with_kind(session, staged, cancel, transport, kind)
    }

    fn commit_run(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: Option<ScriptTransport>,
    ) -> Result<RunResult, ScriptError> {
        self.commit_run_with_kind(session, staged, cancel, transport, CommitKind::Regular)
    }

    fn commit_run_with_kind(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
        transport: Option<ScriptTransport>,
        kind: CommitKind<'_>,
    ) -> Result<RunResult, ScriptError> {
        if staged.playback.is_some() != matches!(kind, CommitKind::Transport(..)) {
            return Err(ScriptError::Input(
                "confirm this run's playback request first",
            ));
        }
        if staged.history.is_some() != matches!(kind, CommitKind::History) {
            return Err(ScriptError::Input("confirm this run's undo or redo first"));
        }
        if staged.midi_controller.is_some() != matches!(kind, CommitKind::MidiController(_)) {
            return Err(ScriptError::Input(
                "confirm this run's MIDI controller request first",
            ));
        }
        if staged.host_request.is_some() != matches!(kind, CommitKind::HostRequest(_)) {
            return Err(ScriptError::Input("confirm this run's host request first"));
        }
        if staged.theme_action.is_some() != matches!(kind, CommitKind::Theme(_)) {
            return Err(ScriptError::Input("confirm this run's theme request first"));
        }
        self.verify_staged(&staged, cancel)?;
        let mut staged = staged;
        project_history::check(staged.version_publication.as_deref())?;
        let needs_port = staged.commands.iter().any(|command| {
            matches!(
                command,
                Command::SetExternalMidi {
                    destination: ndms_session::ExternalMidiDestination::Port { .. },
                    ..
                } | Command::EditMidiOutputRole {
                    edit: ndms_session::MidiOutputRoleEdit::Rebind { .. }
                }
            )
        });
        let edits_route = needs_port
            || staged
                .commands
                .iter()
                .any(|command| matches!(command, Command::SetExternalMidi { .. }));
        if edits_route && transport.is_none_or(|live| live.playing) {
            return Err(ScriptError::Input(
                "MIDI output routing edits require a current stopped transport state",
            ));
        }
        if let Some(review) = &staged.review {
            review.verify_session(session)?;
        }
        let tools = staged.tool_grants.upgrade()?;
        for tool in &tools {
            tool.verify_session(session)?;
        }
        enum Preview {
            Project(EditPreview),
            Listener(ndms_session::ListenerEdit),
        }
        let preview = match staged.prepared.take() {
            None if matches!(staged.mode, RunMode::Event { .. }) => {
                Preview::Listener(session.preview_listener_edit(staged.stamp, &staged.commands)?)
            }
            Some(preview) => Preview::Project(preview),
            None => Preview::Project(session.preview(staged.stamp, &staged.commands)?),
        };
        let cancelled = cancel.0.lock().unwrap();
        if *cancelled {
            return Err(ScriptError::Cancelled);
        }
        let mut registries: Vec<_> = std::iter::once(&self.approvals)
            .chain(tools.iter().map(|tool| &tool.approvals))
            .collect();
        registries.sort_unstable_by_key(|registry| Arc::as_ptr(registry));
        registries.dedup_by(|a, b| Arc::ptr_eq(a, b));
        let approvals: Vec<_> = registries
            .iter()
            .map(|registry| registry.lock().unwrap())
            .collect();
        let check = |registry: &Arc<_>, fingerprint, approval: &Arc<Approval>| {
            let index = registries
                .binary_search_by_key(&Arc::as_ptr(registry), |registry| Arc::as_ptr(registry))
                .expect("approval registry is locked");
            check_approval(&approvals[index], fingerprint, approval)
        };
        check(&self.approvals, staged.fingerprint, &staged.approval)?;
        for tool in &tools {
            check(&tool.approvals, tool.review.fingerprint(), &tool.approval)?;
        }
        theme::check(staged.appearance_publication.as_deref())?;
        live::check(staged.live_publication.as_deref(), needs_port)?;
        source_reads::check(staged.source_publication.as_deref())?;
        sample_info::publication::check(staged.sample_publication.as_deref())?;
        mosaic::import::check_multisample(staged.multisample_access.as_ref())?;
        if let CommitKind::HostRequest(next) = kind {
            let pending = staged.host_request.as_ref().expect("matched host request");
            if staged.stamp != session.stamp() || staged.host_permission_expired() {
                return Err(ScriptError::Input("host permission or project changed"));
            }
            if pending.input.is_none() {
                return Ok(staged.into_result(session.stamp()));
            }
            let outcome = RunResult {
                stamp: staged.stamp,
                fingerprint: staged.fingerprint,
                result: Value::Null,
                draft: None,
                log: Vec::new(),
                warnings: Vec::new(),
            };
            *next = Some(HostContinuation::new(self.clone(), staged));
            return Ok(outcome);
        }
        if let CommitKind::Theme(apply) = kind {
            let (action, lease) = staged.theme_action.take().expect("confirmed theme request");
            if staged.stamp != session.stamp() || lease.strong_count() == 0 {
                return Err(ScriptError::Input(
                    "theme action permission or project changed",
                ));
            }
            staged.result = apply(session, &action.name, &action.arguments)?;
            return Ok(staged.into_result(session.stamp()));
        }
        if let CommitKind::MidiController(apply) = kind {
            let ControllerRequest {
                action,
                lease,
                shared,
            } = staged
                .midi_controller
                .take()
                .expect("confirmed MIDI request");
            if staged.stamp != session.stamp() || lease.strong_count() == 0 {
                return Err(ScriptError::Input(
                    "MIDI controller permission or project changed",
                ));
            }
            if let Some(result) = apply(session, &action)?
                && matches!(
                    action,
                    MidiControllerAction::SetController { .. }
                        | MidiControllerAction::StepDevice { .. }
                        | MidiControllerAction::ReloadProfiles
                )
            {
                staged.result = if shared { result } else { Value::Null };
            }
            return Ok(staged.into_result(session.stamp()));
        }
        if let CommitKind::Transport(epoch, apply) = kind {
            let request = staged.playback.take().expect("confirmed playback request");
            let live = transport.expect("current transport");
            if staged.stamp != session.stamp()
                || epoch != request.epoch
                || (matches!(request.command, PlaybackAction::SetLoopRecordMode { .. })
                    && live.loop_record_replace != request.loop_record_replace)
                || live.playing != request.playing
                || (!live.playing && live.position_beats != request.beat)
            {
                return Err(ScriptError::Input("playback changed before confirmation"));
            }
            apply(session, request.command)?;
            return Ok(staged.into_result(session.stamp()));
        }
        if let Some((action, available)) = staged.history {
            if staged.stamp != session.stamp() || available != action.available(session) {
                return Err(ScriptError::Input(
                    "project history changed before confirmation",
                ));
            }
            let stamp = match (available, action) {
                (false, _) => session.stamp(),
                (true, HistoryAction::Undo) => session.undo(staged.stamp)?,
                (true, HistoryAction::Redo) => session.redo(staged.stamp)?,
            };
            return Ok(staged.into_result(stamp));
        }
        if let CommitKind::Version(write) = kind {
            project_history::check(staged.version_publication.as_deref())?;
            if staged.stamp != session.stamp() {
                return Err(ScriptError::Input(
                    "project changed before version annotation",
                ));
            }
            write(
                session,
                staged
                    .version_request
                    .as_ref()
                    .expect("confirmed version request"),
            )?;
            return Ok(staged.into_result(session.stamp()));
        }
        let tempo = staged
            .commands
            .iter()
            .any(|op| matches!(op, Command::SetTempo { .. }));
        let keep_presets = if let Some(publish) = staged.multisample_presets.take() {
            if staged.stamp != session.stamp() {
                return Err(ScriptError::Input(
                    "project changed before saving the multisample presets",
                ));
            }
            Some(publish()?)
        } else {
            None
        };
        let stamp = match (preview, kind) {
            (Preview::Listener(edit), _) => session.commit_listener_edit(edit)?,
            (Preview::Project(edit), CommitKind::Controller(previous)) => {
                session.commit_controller_preview(edit, previous, tempo)?
            }
            (Preview::Project(edit), _) if tempo => session.commit_tempo_preview(edit)?,
            (Preview::Project(edit), _) => session.commit_preview(edit)?,
        };
        if let Some(keep) = keep_presets {
            keep();
        }
        Ok(staged.into_result(stamp))
    }

    fn verify_staged(&self, staged: &StagedRun, cancel: &Cancellation) -> Result<(), ScriptError> {
        if !Arc::ptr_eq(&staged.cancel.0, &cancel.0) {
            return Err(ScriptError::Input(
                "incorrect cancellation token for this result",
            ));
        }
        if cancel.is_cancelled() {
            return Err(ScriptError::Cancelled);
        }
        sample_info::publication::check(staged.sample_publication.as_deref())?;
        mosaic::import::check_multisample(staged.multisample_access.as_ref())?;
        staged.tool_grants.check()?;
        check_approval(
            &self.approvals.lock().unwrap(),
            staged.fingerprint,
            &staged.approval,
        )
    }
}

type TransportOwner<'a> =
    dyn FnMut(&ProjectSession, PlaybackAction) -> Result<(), ScriptError> + 'a;

type MidiControllerOwner<'a, T = ()> =
    dyn FnMut(&ProjectSession, &MidiControllerAction) -> Result<T, ScriptError> + 'a;

type ThemeActionOwner<'a> =
    dyn FnMut(&ProjectSession, &str, &Value) -> Result<Value, ScriptError> + 'a;

type VersionOwner<'a> = dyn FnMut(&ProjectSession, &VersionRequest) -> Result<(), ScriptError> + 'a;

enum CommitKind<'a> {
    Regular,
    Confirmed,
    History,
    Transport(u64, &'a mut TransportOwner<'a>),
    MidiController(&'a mut MidiControllerOwner<'a, Option<Value>>),
    HostRequest(&'a mut Option<HostContinuation>),
    Theme(&'a mut ThemeActionOwner<'a>),
    Version(&'a mut VersionOwner<'a>),
    Controller(Option<Stamp>),
}

fn script_track_id(id: TrackId) -> Option<u32> {
    u32::try_from(u64::from(id)).ok()
}

fn validate_edit_access(
    request: &Request,
    output: &wire::Output,
) -> Result<(Vec<&'static str>, bool), ScriptError> {
    let (direct_change, direct_destroy, granted_change) = match &request.mode {
        RunMode::Run => {
            let access = output.declaration.as_ref().map(|tool| tool.can);
            let change = access == Some(ToolAccess::Change);
            let destroy = access == Some(ToolAccess::Destroy);
            (change || destroy, destroy, access != Some(ToolAccess::Read))
        }
        RunMode::Published { expected } => {
            let change =
                expected.can == ToolAccess::Change && output.declaration.as_ref() == Some(expected);
            (change, false, change)
        }
        _ => (false, false, false),
    };
    if let Some(used) = &output.used_user_tools
        && (used.len() > request.user_tools.len()
            || used.iter().enumerate().any(|(index, id)| {
                used[..index].contains(id)
                    || !request
                        .user_tools
                        .iter()
                        .any(|tool| tool.id == *id && !tool.root)
            })
            || output
                .granted_edits
                .iter()
                .any(|edit| !used.contains(&edit.tool_id)))
    {
        return Err(ScriptError::Input("invalid user tool usage"));
    }
    let denied = || ScriptError::Input("edits exceed the tool capability");
    let mut provenance = output.granted_edits.iter().peekable();
    let mut destructive = Vec::new();
    let mut validate_clip_edits = false;
    for (index, edit) in output.edits.iter().enumerate() {
        if matches!(request.mode, RunMode::Event { .. })
            && (!edit.listener_edit()
                || output
                    .declaration
                    .as_ref()
                    .is_some_and(|tool| tool.can == ToolAccess::Read))
        {
            return Err(denied());
        }
        // These edits may also come from a plain script, without a tool
        // declaration. Replay their clip and linked-row limits in either case.
        if matches!(
            edit,
            wire::Edit::AddNotes { .. } | wire::Edit::SetClipController { .. }
        ) {
            if !granted_change {
                return Err(denied());
            }
            validate_clip_edits = true;
        }
        let operation = edit.destructive_operation();
        // Events were limited to restorable values above.
        let requires_change =
            edit.requires_change_tool() && !matches!(request.mode, RunMode::Event { .. });
        let grant = provenance.next_if(|grant| grant.index == index);
        if edit.mosaic_import().is_some() {
            let selected = if matches!(edit, wire::Edit::CreateMultisample { dry_run: false, .. }) {
                request.project.multisample.is_some()
            } else {
                !matches!(edit, wire::Edit::CreateMultisample { .. })
                    && request.project.mosaic_import.is_some()
            };
            // The one-shot owner selection also permits direct scripts without a tool declaration.
            if !matches!(request.mode, RunMode::Run)
                || !selected
                || !granted_change
                || grant.is_some()
            {
                return Err(denied());
            }
            validate_clip_edits = true;
            continue;
        }
        if (matches!(
            edit,
            wire::Edit::ApplyUserPreset { .. } | wire::Edit::AddPluginParamAutomation { .. }
        ) || plugin_edits::Action::from_edit(edit).is_some())
            && (!matches!(request.mode, RunMode::Run)
                || request.project.shared_live.is_none()
                || !direct_change
                || grant.is_some())
        {
            return Err(denied());
        }
        if let Some(grant) = grant {
            if !granted_change
                || !requires_change
                || operation.is_some()
                || !request.user_tools.iter().any(|tool| {
                    tool.id == grant.tool_id
                        && !tool.root
                        && tool.declaration.can == ToolAccess::Change
                })
            {
                return Err(denied());
            }
        } else if let Some(operation) = operation {
            if !direct_destroy {
                return Err(denied());
            }
            destructive.push(operation);
        } else if requires_change && !direct_change {
            return Err(denied());
        }
        validate_clip_edits |= edit.requires_change_tool() || operation.is_some();
    }
    if provenance.next().is_some() {
        return Err(denied());
    }
    Ok((destructive, validate_clip_edits))
}

fn check_approval(
    approvals: &HashMap<Fingerprint, Arc<Approval>>,
    fingerprint: Fingerprint,
    approval: &Arc<Approval>,
) -> Result<(), ScriptError> {
    if approvals
        .get(&fingerprint)
        .is_some_and(|current| Arc::ptr_eq(approval, current))
    {
        Ok(())
    } else {
        Err(ScriptError::Revoked(fingerprint))
    }
}

struct RunSource {
    code: String,
    fingerprint: Fingerprint,
    approval: Arc<Approval>,
    review: Option<BundleScript>,
}

/// Playback state supplied by the owner when dispatching a script.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptTransport {
    pub playing: bool,
    pub position_beats: f64,
    pub loop_record_replace: bool,
    pub session_selection: Option<ScriptSessionSelection>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub enum ScriptSessionSelection {
    None,
    Scene(usize),
    Slot { track: TrackId, scene: usize },
}

pub struct ScriptRun {
    tool_grants: ToolGrants,
    command_source: Option<CommandSnapshot>,
    sample_import: Option<sample_info::import::Grant>,
    mosaic_import: Option<mosaic::import::Grant>,
    multisample: Option<mosaic::import::MultisampleGrant>,
    request: Request,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<Approval>,
    ids: Vec<(u32, TrackId)>,
    reserved: Vec<(u32, TrackReservation)>,
    review: Option<BundleScript>,
    event_permit: Option<EventPermit>,
    listener_worker: Option<Arc<Mutex<process::ListenerWorker>>>,
    midi_controller_lease: Option<Weak<()>>,
    theme_action_lease: Option<Weak<()>>,
    host_lease: Option<Weak<()>>,
    version_publication: Option<project_history::PublicationCheck>,
    appearance_publication: Option<theme::PublicationCheck>,
    live_publication: Option<Box<live::PublicationCheck>>,
    user_preset_resolver: Option<Box<live::UserPresetResolver>>,
    sample_publication: Option<sample_info::publication::PublicationCheck>,
    source_publication: Option<source_reads::PublicationCheck>,
}

impl ScriptRun {
    /// Offer standalone controller operations for the selected input until the owner revokes access.
    pub fn with_midi_controller_controls(
        mut self,
        stamp: Stamp,
        uid: String,
        remove: bool,
        mapping_count: Option<usize>,
        lease: Weak<()>,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp
            || !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
            || !uid
                .strip_prefix("controller-")
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            || lease.strong_count() == 0
        {
            return Err(ScriptError::Input(
                "MIDI controller controls require a current local grant",
            ));
        }
        self.request.project.midi_controller = Some(controller::ControlOffer {
            uid,
            remove,
            reload_profiles: false,
            mapping_count,
        });
        self.midi_controller_lease = Some(lease);
        Ok(self)
    }

    /// Permit a reload of the owner's selected profiles under the existing controller grant.
    pub fn with_controller_profile_reload(mut self) -> Result<Self, ScriptError> {
        let offer = self
            .request
            .project
            .midi_controller
            .as_mut()
            .ok_or(ScriptError::Input(
                "profile reload requires a MIDI controller grant",
            ))?;
        offer.reload_profiles = true;
        Ok(self)
    }

    /// Offer local playback only until the owner's next transport change.
    pub fn with_playback_controls(
        mut self,
        session: &ProjectSession,
        epoch: u64,
    ) -> Result<Self, ScriptError> {
        if self.stamp != session.stamp()
            || !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
        {
            return Err(ScriptError::Input(
                "playback controls require a current local run",
            ));
        }
        self.request.project.playback_epoch = Some(epoch);
        Ok(self)
    }

    /// Offer standalone recorder requests to the local owner for confirmation.
    pub fn with_recorder_controls(
        mut self,
        session: &ProjectSession,
        epoch: u64,
    ) -> Result<Self, ScriptError> {
        if self.stamp != session.stamp()
            || !matches!(self.request.mode, RunMode::Run)
            || self.request.project.can_annotate_versions
        {
            return Err(ScriptError::Input(
                "recorder controls require a current local run",
            ));
        }
        self.request.project.recorder_epoch = Some(epoch);
        Ok(self)
    }

    /// Restrict a local run during capture to the recorder and read-only operations.
    pub fn with_active_recorder_controls(
        self,
        session: &ProjectSession,
        epoch: u64,
    ) -> Result<Self, ScriptError> {
        let mut run = self.with_recorder_controls(session, epoch)?;
        run.request.project.recorder_only = true;
        Ok(run)
    }

    /// Capture pending launches from one callback. Direct slots also count towards their row.
    pub fn with_queued_launches(
        mut self,
        stamp: Stamp,
        revision: u64,
        scene: Option<usize>,
        slots: Vec<(TrackId, usize, bool)>,
    ) -> Result<Self, ScriptError> {
        let project = &mut self.request.project;
        if stamp != self.stamp
            || !matches!(self.request.mode, RunMode::Run)
            || slots.len() > self.ids.len()
        {
            return Err(ScriptError::Input("invalid pending Session snapshot"));
        }
        project.queued_launches =
            playback::QueuedLaunches::capture(revision, scene, slots, project)?;
        Ok(self)
    }

    /// Show the script what the owner's Session playback does at this revision.
    pub fn with_session_runtime(mut self, view: &SessionRuntimeView) -> Result<Self, ScriptError> {
        if view.stamp != self.stamp || !view.validate() {
            return Err(ScriptError::Input("invalid Session playback snapshot"));
        }
        self.request.arrangement.slot_states = view
            .active_slots
            .iter()
            .filter_map(|slot| {
                let track = script_track_id(slot.track)
                    .filter(|id| self.ids.iter().any(|pair| pair.0 == *id))?;
                Some(arrangement::launcher::SlotState {
                    track,
                    scene: slot.scene,
                    state: slot.state,
                    beats: slot.position_beats,
                })
            })
            .collect();
        Ok(self)
    }

    /// Attach the local owner's active-slot snapshot from this project's revision.
    pub fn with_session_capture(
        mut self,
        stamp: Stamp,
        active: Vec<(TrackId, usize)>,
    ) -> Result<Self, ScriptError> {
        if self.stamp != stamp
            || !matches!(self.request.mode, RunMode::Run)
            || active.len() > self.ids.len()
        {
            return Err(ScriptError::Input("invalid Session playback snapshot"));
        }
        let mut slots = std::collections::BTreeMap::new();
        for (track, scene) in active {
            let Some(id) =
                script_track_id(track).filter(|id| self.ids.iter().any(|pair| pair.0 == *id))
            else {
                return Err(ScriptError::Input("unknown active Session track"));
            };
            if slots.insert(id, scene).is_some() {
                return Err(ScriptError::Input("duplicate active Session track"));
            }
        }
        self.request.arrangement.active_slots = Some(slots);
        Ok(self)
    }

    pub fn with_transport(
        mut self,
        session: &ProjectSession,
        live: ScriptTransport,
    ) -> Result<Self, ScriptError> {
        if self.stamp != session.stamp() {
            return Err(ScriptError::Input(
                "the project changed before script dispatch",
            ));
        }
        self.request.project.session_selection = matches!(self.request.mode, RunMode::Run)
            .then_some(live.session_selection)
            .flatten();
        self.request.project.transport = Transport::capture(session, live)?;
        Ok(self)
    }
}

struct PlaybackRequest {
    queue_revision: Option<u64>,
    command: PlaybackAction,
    loop_record_replace: bool,
    epoch: u64,
    playing: bool,
    beat: f64,
}

struct ControllerRequest {
    action: MidiControllerAction,
    lease: Weak<()>,
    shared: bool,
}

pub struct StagedRun {
    tool_grants: ToolGrants,
    prepared: Option<EditPreview>,
    destructive_operations: Vec<&'static str>,
    mosaic_destination: Option<(TrackId, u64)>,
    multisample_access: Option<mosaic::import::MultisampleAccess>,
    multisample_presets: Option<mosaic::import::PublishMultisamplePresets>,
    commands: Vec<Command>,
    event_permit: Option<EventPermit>,
    version_publication: Option<project_history::PublicationCheck>,
    appearance_publication: Option<theme::PublicationCheck>,
    live_publication: Option<Box<live::PublicationCheck>>,
    sample_publication: Option<sample_info::publication::PublicationCheck>,
    source_publication: Option<source_reads::PublicationCheck>,
    review: Option<BundleScript>,
    mode: RunMode,
    cancel: Cancellation,
    declaration: Option<ToolDeclaration>,
    version_request: Option<VersionRequest>,
    history: Option<(HistoryAction, bool)>,
    playback: Option<PlaybackRequest>,
    midi_controller: Option<ControllerRequest>,
    theme_action: Option<(theme::Action, Weak<()>)>,
    host_request: Option<host_tools::Pending>,
    draft: Option<EditorDraft>,
    listeners: Vec<ListenerSpec>,
    stop_mode: Option<StopMode>,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<Approval>,
    result: Value,
    log: Vec<String>,
    warnings: Vec<usize>,
}

impl StagedRun {
    /// The edits that a commit applies as one undo step.
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// Whether an event handler left edits that stay in the project.
    pub fn keeps_edits(&self) -> bool {
        self.stop_mode == Some(StopMode::Keep) && !self.commands.is_empty()
    }

    pub fn declaration(&self) -> Option<&ToolDeclaration> {
        self.declaration.as_ref()
    }

    pub fn queue_revision(&self) -> Option<u64> {
        self.playback.as_ref()?.queue_revision
    }

    pub fn transport_action(&self) -> Option<PlaybackAction> {
        self.playback.as_ref().map(|request| request.command)
    }

    pub fn midi_controller_action(&self) -> Option<&MidiControllerAction> {
        self.midi_controller.as_ref().map(|request| &request.action)
    }

    /// The pending owner request. Script results carry no theme action receipt.
    /// Check the original request before opening a native chooser. Commit rechecks after it closes.
    pub fn theme_action_is_current(&self, lease: &Weak<()>) -> bool {
        !self.cancel.is_cancelled()
            && self
                .theme_action
                .as_ref()
                .is_some_and(|(_, granted)| granted.strong_count() > 0 && granted.ptr_eq(lease))
    }

    pub fn host_request(&self) -> Option<(&str, &Value)> {
        self.host_request
            .as_ref()
            .map(|pending| (pending.request.name.as_str(), &pending.request.arguments))
    }

    pub fn theme_action(&self) -> Option<(&str, &Value)> {
        self.theme_action
            .as_ref()
            .map(|(action, _)| (action.name.as_str(), &action.arguments))
    }

    pub fn history_action(&self) -> Option<(HistoryAction, bool)> {
        self.history
    }

    pub fn version_request(&self) -> Option<&VersionRequest> {
        self.version_request.as_ref()
    }

    /// Owner-side destination and number of imported zones, before subsequent edits.
    pub fn mosaic_destination(&self) -> Option<(TrackId, u64)> {
        self.mosaic_destination
    }

    pub fn uses_multisample_collection(&self) -> bool {
        self.multisample_access.is_some()
    }

    pub fn saves_multisample_presets(&self) -> bool {
        self.multisample_presets.is_some()
    }

    pub fn destructive_operations(&self) -> &[&'static str] {
        &self.destructive_operations
    }

    fn into_result(self, stamp: Stamp) -> RunResult {
        RunResult {
            stamp,
            fingerprint: self.fingerprint,
            draft: self.draft,
            result: self.result,
            log: self.log,
            warnings: self.warnings,
        }
    }
}

#[derive(Debug)]
pub struct RunResult {
    pub stamp: Stamp,
    pub fingerprint: Fingerprint,
    pub draft: Option<EditorDraft>,
    pub result: Value,
    pub log: Vec<String>,
    /// The lines of the log that `warn` wrote.
    pub warnings: Vec<usize>,
}

#[cfg(test)]
mod edit_access_tests {
    use super::*;
    use crate::wire::{Edit, GrantedEdit, Output, UserTool};
    use serde_json::json;

    #[test]
    fn forged_plugin_edits_need_a_direct_current_catalog() {
        let id = [1; 16];
        let declaration: ToolDeclaration = serde_json::from_value(json!({"can":"change"})).unwrap();
        let mut request = Request {
            mode: RunMode::Run,
            source: String::new(),
            arguments: json!({}),
            project: ProjectView::default(),
            new_track_ids: None,
            arrangement: Arrangement::default(),
            user_tools: vec![UserTool {
                id,
                root: false,
                source: String::new(),
                declaration: declaration.clone(),
            }],
        };
        let mut output = Output {
            edits: vec![Edit::AddPluginInstrument { catalog_index: 20 }],
            declaration: Some(declaration.clone()),
            ..Output::default()
        };
        assert!(validate_edit_access(&request, &output).is_err());
        request.project.shared_live = Some(
            json!({"plugin_project_edits":true,"plugins":[{
                "index":21,"id":ndms_session::PluginId::Vst3([1; 16]),
                "description":"Fixture Keys | VST3 | inst | ? | ",
            }]})
            .to_string(),
        );
        request.mode = RunMode::Published {
            expected: declaration,
        };
        assert!(validate_edit_access(&request, &output).is_err());
        request.mode = RunMode::Run;
        output.granted_edits.push(GrantedEdit {
            index: 0,
            tool_id: id,
        });
        assert!(validate_edit_access(&request, &output).is_err());

        let catalog =
            plugin_edits::Catalog::decode(request.project.shared_live.as_deref()).unwrap();
        let action = plugin_edits::Action::from_edit(&output.edits[0]).unwrap();
        assert!(
            action
                .stage(
                    &catalog,
                    &mut request.project,
                    &mut request.arrangement,
                    || { panic!("a retired index cannot reserve a track") }
                )
                .unwrap()
                .is_none()
        );
        assert!(request.project.tracks.is_empty());
        assert!(
            serde_json::from_value::<Edit>(json!({
                "operation":"add_plugin_instrument","catalogIndex":21,
                "pluginId":ndms_session::PluginId::Vst3([2; 16]),
            }))
            .is_err()
        );
    }

    #[test]
    fn worker_edit_provenance_must_match_a_change_grant_and_its_edit() {
        let id = [1; 16];
        let mut request = Request {
            mode: RunMode::Run,
            source: String::new(),
            arguments: json!({}),
            project: ProjectView::default(),
            new_track_ids: None,
            arrangement: Arrangement::default(),
            user_tools: vec![UserTool {
                id,
                root: false,
                source: String::new(),
                declaration: serde_json::from_value(json!({"can":"change"})).unwrap(),
            }],
        };
        let clip = |scene| Edit::AddSessionMidiClip {
            track_id: 1,
            scene,
            length_beats: 4.0,
        };
        let mut output = Output {
            edits: vec![clip(0)],
            granted_edits: vec![GrantedEdit {
                index: 0,
                tool_id: id,
            }],
            ..Output::default()
        };
        assert!(validate_edit_access(&request, &output).is_ok());

        for used in [vec![], vec![[2; 16]], vec![id, id]] {
            output.used_user_tools = Some(used);
            assert!(validate_edit_access(&request, &output).is_err());
        }
        output.used_user_tools = Some(vec![id]);
        assert!(validate_edit_access(&request, &output).is_ok());

        output.edits.push(clip(1));
        assert!(validate_edit_access(&request, &output).is_err());
        output.edits.pop();

        output.granted_edits[0].tool_id = [2; 16];
        assert!(validate_edit_access(&request, &output).is_err());
        output.granted_edits[0].tool_id = id;

        output.granted_edits[0].index = 1;
        assert!(validate_edit_access(&request, &output).is_err());
        output.granted_edits[0].index = 0;
        output.granted_edits.push(GrantedEdit {
            index: 0,
            tool_id: id,
        });
        assert!(validate_edit_access(&request, &output).is_err());
        output.granted_edits.pop();

        request.user_tools[0].root = true;
        assert!(validate_edit_access(&request, &output).is_err());
        request.user_tools[0].root = false;
        request.user_tools[0].declaration.can = ToolAccess::Read;
        assert!(validate_edit_access(&request, &output).is_err());
        request.user_tools[0].declaration.can = ToolAccess::Change;

        output.edits[0] = Edit::ClearSessionSlot {
            track_id: 1,
            scene: 0,
        };
        output.declaration = Some(serde_json::from_value(json!({"can":"destroy"})).unwrap());
        assert!(validate_edit_access(&request, &output).is_err());
        output.granted_edits.clear();
        assert_eq!(
            validate_edit_access(&request, &output).unwrap().0,
            ["clear_session_slot"]
        );
    }
}
