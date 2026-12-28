// SPDX-License-Identifier: AGPL-3.0-only

mod arrangement;
mod automation;
mod bundle;
mod controller;
mod declaration;
mod device_move;
mod effect_rack;
mod exchange;
mod factory_kits;
mod factory_presets;
mod insert_macros;
mod instrument_macros;
mod library_directory;
pub use library_directory::{LibraryDirectory, LibraryDirectoryIdentity};
mod listeners;
mod midi_rack;
mod midi_roles;
mod midi_routes;
mod mosaic;
mod patch;
pub use patch::{
    MAX_TOOL_PATCH_BLOCKS, MAX_TOOL_PATCH_WIRES, ToolPatchPorts, preview_tool_patch,
    tool_patch_block_kinds, tool_patch_ports, validate_reviewable_tool_patch, validate_tool_patch,
};
mod process;
#[cfg(all(windows, feature = "worker"))]
#[doc(hidden)]
pub use process::windows::serve_windows_worker;
mod project_history;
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
pub use bundle::{
    BundleScript, BundleScriptKind, new_script_id, review_bundle_script, review_library_script,
    review_library_script_in, review_session_script,
};
pub use declaration::{ParameterKind, ToolAccess, ToolDeclaration, ToolParameter};
pub use exchange::{ImportedTool, read_nota_tool};
pub use listeners::{ListenerSession, ListenerSpec, ScriptInspection, StopMode};
pub use source_reads::{
    SharedCustomDeviceSource, SharedCustomDeviceState, SharedUserToolDeclaration,
    SharedUserToolSource,
};
mod live;
mod theme;
mod track_inputs;
mod track_instrument;
mod track_order;
mod twin;
mod wire;
#[cfg(feature = "worker")]
pub mod worker;
#[cfg(feature = "worker")]
mod worker_heap;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
        };
        let result = process::evaluate(&self.executable, &request, || {
            if cancel.is_cancelled() {
                Err(ScriptError::Cancelled)
            } else {
                Ok(())
            }
        })?;
        let output = result.map_err(|failure| {
            match failure.into_error(javascript_line_breaks(&request.source).count() + 1) {
                ScriptError::Source(diagnostic) => ScriptError::Rejected(diagnostic.to_string()),
                error => error,
            }
        })?;
        if !output.result.is_null()
            || !output.edits.is_empty()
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
        self.prepare_reviewed(session, review, arguments, RunMode::Run)
    }

    pub fn prepare_bundle_inspection(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
    ) -> Result<ScriptRun, ScriptError> {
        self.prepare_reviewed(session, review, serde_json::json!({}), RunMode::Inspect)
    }

    pub fn prepare_published_tool(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        declaration: &ToolDeclaration,
        arguments: Value,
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
        })
    }

    pub fn start_listeners(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        inspection: &ScriptInspection,
    ) -> Result<ListenerSession, ScriptError> {
        review.verify_session(session)?;
        if inspection.stamp != session.stamp()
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
        Ok(ListenerSession {
            review: review.clone(),
            generation: session.stamp().generation,
            cancel: Cancellation::default(),
            preview: None,
            listeners: inspection.listeners.clone(),
            approval: inspection.approval.clone(),
            in_flight: Arc::default(),
        })
    }

    fn prepare_reviewed(
        &self,
        session: &ProjectSession,
        review: &BundleScript,
        arguments: Value,
        mode: RunMode,
    ) -> Result<ScriptRun, ScriptError> {
        let fingerprint = review.fingerprint();
        let approval = self.require_approval(fingerprint)?;
        review.verify_session(session)?;
        let code = review.javascript()?.into_owned();
        self.prepare_run(
            session,
            RunSource {
                code,
                fingerprint,
                approval,
                review: Some(review.clone()),
            },
            arguments,
            mode,
        )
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
                && let Some(chains) =
                    rack::RackChains::capture(&state, &mut rack_chain_budget, &mut macro_budget)
            {
                racks.insert(public_id, rack);
                rack_chains.insert(public_id, chains);
                if let Some(layout) = rack_reads::capture(&state, &mut rack_budget.layout) {
                    rack_layouts.insert(public_id, layout);
                    if rack == rack::RackKind::Instrument
                        && let Some(restoration) = rack_budget.capture(&state)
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
        let arrangement = Arrangement::capture(
            session.document(),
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
            for _ in 0..MAX_EDITS.min(MAX_TRACKS - count) {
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
            command_source: matches!(mode, RunMode::Run).then(|| session.command_snapshot()),
            request: Request {
                mode,
                source: code,
                arguments,
                project: ProjectView {
                    tracks: views,
                    midi_roles,
                    sidechains,
                    transport,
                    session_selection: None,
                    tempo_automated: session.tempo_automated(),
                    key: session.document().project_key(),
                    master_devices,
                    racks,
                    rack_chains,
                    rack_layouts,
                    instrument_restorations,
                    twins,
                    mosaics,
                    rhythms,
                    sample_infos,
                    shared_versions: None,
                    shared_appearance: None,
                    shared_live: None,
                    shared_samples: None,
                    shared_sources: None,
                    sample_import: None,
                    factory_drum_kits: ndms_session::factory_kit_catalog(),
                    automation,
                    instrument_copy_bytes: 0,
                    tempo_override_requested: false,
                    initial_tempo_curve: session.tempo_automated() || session.tempo_overridden(),
                },
                arrangement,
                new_track_ids,
            },
            stamp: session.stamp(),
            fingerprint,
            approval,
            ids,
            reserved,
            review,
            event_permit: None,
            version_publication: None,
            appearance_publication: None,
            live_publication: None,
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
        let check = || {
            if cancel.is_cancelled() {
                return Err(ScriptError::Cancelled);
            }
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
        let outcome = process::evaluate(&self.executable, &run.request, check)?;
        let output = outcome.map_err(|failure| {
            failure.into_error(javascript_line_breaks(&run.request.source).count() + 1)
        })?;
        if output.edits.len() > MAX_EDITS {
            return Err(ScriptError::Input("too many staged edits"));
        }
        let destructive_operations: Vec<_> = output
            .edits
            .iter()
            .filter_map(wire::Edit::destructive_operation)
            .collect();
        let destructive = !destructive_operations.is_empty();
        let validate_clip_edits =
            destructive || output.edits.iter().any(wire::Edit::requires_change_tool);
        if validate_clip_edits {
            let allowed = match &run.request.mode {
                RunMode::Run => match output.declaration.as_ref().map(|tool| tool.can) {
                    Some(ToolAccess::Destroy) => true,
                    Some(ToolAccess::Change) => !destructive,
                    _ => false,
                },
                RunMode::Published { expected } => {
                    !destructive
                        && expected.can == ToolAccess::Change
                        && output.declaration.as_ref() == Some(expected)
                }
                _ => false,
            };
            if !allowed {
                return Err(ScriptError::Input("edits exceed the tool capability"));
            }
        }
        let mut arrangement = run.request.arrangement;
        let mut project = run.request.project;
        let mut ids = run.ids;
        let mut reserved = run.reserved.into_iter();
        let mut commands = Vec::with_capacity(output.edits.len());
        let mut staged_kit_pads = 0;
        let mut staged_mosaic_programs = 0;
        let mut loaded_mosaic_preset = false;
        let mut sample_frames = 0;
        for mut edit in output.edits {
            if matches!(edit, wire::Edit::RebindMidiOutputRole { preview: true, .. }) {
                return Err(ScriptError::Input("MIDI previews cannot make changes"));
            }
            project.sidechains.observe_edit(&edit);
            if let Some((edit, _)) = project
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
            } else if matches!(edit, wire::Edit::LoadMosaicPreset { .. }) {
                if !matches!(run.request.mode, RunMode::Run) {
                    return Err(ScriptError::Input(
                        "factory Mosaic presets require a local tool run",
                    ));
                }
                let mut reservation = None;
                let load = mosaic::FactoryLoad::stage(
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
                .ok_or(ScriptError::Input(
                    "expected a staged factory Mosaic preset",
                ))?;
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
                let preset =
                    ndms_session::PreparedFactoryMosaicPreset::prepare(load.preset, || {
                        check().is_err()
                    });
                check()?;
                commands.push(Command::LoadFactoryMosaicPreset {
                    track,
                    chain: load.chain,
                    preset: preset?,
                });
                loaded_mosaic_preset = true;
            } else if let Some(request) = factory_presets::FactoryRequest::from_edit(&edit) {
                let mut reservation = None;
                let staged = request
                    .stage(&mut project, &mut arrangement, || {
                        let (id, reserved) = reserved.next()?;
                        reservation = Some(reserved);
                        Some(id)
                    })
                    .map_err(ScriptError::Input)?;
                staged.append_commands(&mut ids, reservation, &mut commands)?;
            } else if let wire::Edit::AddSessionAudioFile {
                track_id,
                scene,
                path,
            } = &edit
            {
                let asset = sample
                    .as_ref()
                    .ok_or(ScriptError::Input("sample import requires owner approval"))?;
                let length = sample_info::import::stage_slot(
                    &project,
                    &mut arrangement,
                    *track_id,
                    *scene,
                    path,
                    &mut sample_frames,
                )
                .map_err(ScriptError::Input)?;
                commands.push(Command::add_prepared_session_audio(
                    track_order::resolve_track(&ids, *track_id)?,
                    *scene,
                    asset.clone(),
                    length,
                ));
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
            } else if let Some(kit) =
                factory_kits::KitTrack::from_edit(&edit).map_err(ScriptError::Input)?
            {
                if !matches!(run.request.mode, RunMode::Run) {
                    return Err(ScriptError::Input(
                        "factory kit creation requires a local tool run",
                    ));
                }
                let (track, reservation) = reserved
                    .next()
                    .ok_or(ScriptError::Input("track creation exceeds its limit"))?;
                kit.stage(&mut project, &mut arrangement, track, &mut staged_kit_pads)
                    .map_err(ScriptError::Input)?;
                check()?;
                let prepared = kit.recipe.prepare(|| check().is_err());
                check()?;
                ids.push((track, reservation.id()));
                commands.push(Command::CreateReservedFactoryKitTrack {
                    reservation,
                    rhythm: kit.rhythm,
                    kit: prepared?,
                });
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
                commands.push(transfer.command(&ids)?);
            } else if let Some((id, action)) = edit.automation_edit().map_err(ScriptError::Input)? {
                let action =
                    action.ok_or(ScriptError::Input("unexpected no-op automation edit"))?;
                let mut automation = std::mem::take(&mut project.automation);
                let (key, _) = automation
                    .stage(&project, id, Some(&action))
                    .map_err(ScriptError::Input)?;
                project.automation = automation;
                commands.push(Command::EditBuiltinAutomation {
                    track: (id != 0)
                        .then(|| track_order::resolve_track(&ids, id))
                        .transpose()?,
                    expected: key.ok_or(ScriptError::Input("unexpected no-op automation edit"))?,
                    action,
                });
            } else if let Some((staged, _)) = edit
                .stage_rack_grouping(&mut project)
                .map_err(ScriptError::Input)?
            {
                commands.push(staged.command(&ids)?);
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
                            .stage_rhythm_raw_parameters(*device)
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
                let staged_command = if validate_clip_edits {
                    match arrangement.stage(&edit).map_err(ScriptError::Input)? {
                        arrangement::EditResult::ArrangementClipCopy(expected_length) => {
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
                                expected_length,
                            })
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
                commands.push(match staged_command {
                    Some(command) => command,
                    None => edit.command(&ids)?,
                });
            }
            if commands.len() > MAX_EDITS {
                return Err(ScriptError::Input("too many staged commands"));
            }
        }
        // Verifying backing WAVs and serializing rack state must stay off the UI thread.
        let prepared = if staged_kit_pads == 0 && sample_frames == 0 && !loaded_mosaic_preset {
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
        Ok(StagedRun {
            prepared,
            destructive_operations,
            commands,
            stamp: run.stamp,
            fingerprint: run.fingerprint,
            approval: run.approval,
            review: run.review,
            event_permit: run.event_permit,
            version_publication: run.version_publication,
            appearance_publication: run.appearance_publication,
            live_publication: run.live_publication,
            sample_publication: run.sample_publication,
            source_publication: run.source_publication,
            mode: run.request.mode,
            cancel: cancel.clone(),
            declaration: output.declaration,
            listeners: output.listeners,
            stop_mode: output.stop_mode,
            result: output.result,
            log: output.log,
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
        kind: CommitKind,
    ) -> Result<RunResult, ScriptError> {
        if matches!(kind, CommitKind::Confirmed) {
            if !matches!(staged.mode, RunMode::Run) || staged.destructive_operations.is_empty() {
                return Err(ScriptError::Input("expected a destructive local tool run"));
            }
        } else {
            if !matches!(staged.mode, RunMode::Run | RunMode::Published { .. }) {
                return Err(ScriptError::Input(
                    "result requires its inspection or listener owner",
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
        kind: CommitKind,
    ) -> Result<RunResult, ScriptError> {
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
        let preview = match staged.prepared.take() {
            Some(preview) => preview,
            None => session.preview(staged.stamp, &staged.commands)?,
        };
        let cancelled = cancel.0.lock().unwrap();
        if *cancelled {
            return Err(ScriptError::Cancelled);
        }
        let approvals = self.approvals.lock().unwrap();
        check_approval(&approvals, staged.fingerprint, &staged.approval)?;
        theme::check(staged.appearance_publication.as_deref())?;
        live::check(staged.live_publication.as_deref(), needs_port)?;
        source_reads::check(staged.source_publication.as_deref())?;
        sample_info::publication::check(staged.sample_publication.as_deref())?;
        let tempo = staged
            .commands
            .iter()
            .any(|op| matches!(op, Command::SetTempo { .. }));
        let stamp = if let CommitKind::Controller(previous) = kind {
            session.commit_controller_preview(preview, previous, tempo)?
        } else if tempo {
            session.commit_tempo_preview(preview)?
        } else {
            session.commit_preview(preview)?
        };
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
        check_approval(
            &self.approvals.lock().unwrap(),
            staged.fingerprint,
            &staged.approval,
        )
    }
}

enum CommitKind {
    Regular,
    Confirmed,
    Controller(Option<Stamp>),
}

fn script_track_id(id: TrackId) -> Option<u32> {
    u32::try_from(u64::from(id)).ok()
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
    command_source: Option<CommandSnapshot>,
    sample_import: Option<sample_info::import::Grant>,
    request: Request,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<Approval>,
    ids: Vec<(u32, TrackId)>,
    reserved: Vec<(u32, TrackReservation)>,
    review: Option<BundleScript>,
    event_permit: Option<EventPermit>,
    version_publication: Option<project_history::PublicationCheck>,
    appearance_publication: Option<theme::PublicationCheck>,
    live_publication: Option<Box<live::PublicationCheck>>,
    sample_publication: Option<sample_info::publication::PublicationCheck>,
    source_publication: Option<source_reads::PublicationCheck>,
}

impl ScriptRun {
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

pub struct StagedRun {
    prepared: Option<EditPreview>,
    destructive_operations: Vec<&'static str>,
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
    listeners: Vec<ListenerSpec>,
    stop_mode: Option<StopMode>,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<Approval>,
    result: Value,
    log: Vec<String>,
}

impl StagedRun {
    pub fn declaration(&self) -> Option<&ToolDeclaration> {
        self.declaration.as_ref()
    }

    pub fn destructive_operations(&self) -> &[&'static str] {
        &self.destructive_operations
    }

    fn into_result(self, stamp: Stamp) -> RunResult {
        RunResult {
            stamp,
            fingerprint: self.fingerprint,
            result: self.result,
            log: self.log,
        }
    }
}

#[derive(Debug)]
pub struct RunResult {
    pub stamp: Stamp,
    pub fingerprint: Fingerprint,
    pub result: Value,
    pub log: Vec<String>,
}
