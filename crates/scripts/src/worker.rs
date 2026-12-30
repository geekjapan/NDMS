// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use ndms_session::TrackKind;
use rquickjs::{
    Context, Ctx, Error, Exception, Function, IntoJs, Object, Persistent, Runtime, Value,
    context::EvalOptions,
};
use serde::Deserialize;

use crate::arrangement::Arrangement;
use crate::listeners::MAX_LISTENERS;
use crate::playback::{SESSION_OPERATIONS, session_action};
use crate::process::{read_bounded, read_frame, write_frame};
use crate::project_view::ProjectView;
use crate::sample_info::{library as project_samples, publication as sample_publication};
use crate::track_inputs::{self, InputChange};
use crate::track_order::TrackOrder;
use crate::wire::{
    DESTROY_OPERATIONS, DeviceAddress, EDIT_OPERATIONS, Edit, Failure, GrantedEdit, MAX_ARGUMENTS,
    MAX_BATCH_ITEMS, MAX_EDIT_BYTES, MAX_EDITS, MAX_OUTPUT, MAX_REQUEST, MAX_RESPONSE, MAX_TRACKS,
    Outcome, Output, READ_OPERATIONS, Request, RunMode, UserTool,
};
use crate::{Fingerprint, ListenerSpec, PlaybackAction, StopMode, ToolAccess, ToolDeclaration};

use crate::worker_heap::LimitedHeap;

mod syntax;
mod user_tools;

const STACK_BYTES: usize = 128 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const MAX_LOG_BYTES: usize = 256 * 1024;
const MAX_LOG_LINES: usize = 4096;
const LOG_FULL: &str = "The log is full. Later lines are not shown.";
// A complete factory preset listing fits within the existing bounded reply.
const MAX_RESULT_BYTES: usize = MAX_RESPONSE / 2;
const MAX_OPERATION_BYTES: usize = 512;
const MAX_EDIT_OPERATION_BYTES: usize = 64 * 1024;

// Array edits share the run's reply budget. Leave room for JSON field names,
// decimal values and (for sections) escaped UTF-8 names.
struct BatchLimit {
    field: &'static str,
    items: usize,
    bytes: usize,
}

fn batch_limit(operation: &str) -> Option<BatchLimit> {
    use crate::arrangement::{MAX_CONTROLLER_POINTS_PER_CLIP, MAX_NOTES_PER_CLIP};

    let (field, items, bytes) = match operation {
        "add_notes" | "set_clip_notes" | "set_session_notes" => {
            ("notes", MAX_NOTES_PER_CLIP, MAX_RESPONSE)
        }
        "set_clip_controller" => ("points", MAX_CONTROLLER_POINTS_PER_CLIP, MAX_RESPONSE),
        "set_automation_points" => (
            "points",
            ndms_session::MAX_AUTOMATION_EDIT_POINTS,
            MAX_RESPONSE,
        ),
        "set_sections" => ("sections", MAX_BATCH_ITEMS, MAX_RESPONSE),
        "set_device_params" => ("raw", MAX_BATCH_ITEMS, MAX_EDIT_OPERATION_BYTES),
        "group_tracks" | "consolidate_clips" => {
            ("trackIds", MAX_BATCH_ITEMS, MAX_EDIT_OPERATION_BYTES)
        }
        _ => return None,
    };
    Some(BatchLimit {
        field,
        items,
        bytes,
    })
}

/// Run a single framed job after the executable has entered its OS sandbox.
pub fn serve(input: impl Read, mut output: impl Write) -> io::Result<()> {
    let input = read_bounded(input, MAX_REQUEST)?;
    let request: Request = serde_json::from_slice(&input).map_err(io::Error::other)?;
    output.write_all(&reply(evaluate(request, Instant::now))?)
}

/// Answer one listening script's events until the host closes the pipe. The interpreter lasts, so
/// top-level variables keep their values between events (Nota ScriptHost.Listeners.cs 151-176).
/// `deadline` starts a watchdog before each event and stops it after the reply.
pub fn serve_listener(
    mut input: impl Read,
    mut output: impl Write,
    mut deadline: impl FnMut(bool) -> io::Result<()>,
) -> io::Result<()> {
    let mut engine: Option<Engine> = None;
    while let Some(frame) = read_frame(&mut input, MAX_REQUEST)? {
        deadline(true)?;
        let request: Request = serde_json::from_slice(&frame).map_err(io::Error::other)?;
        drop(frame);
        let outcome = answer(&mut engine, request, Instant::now);
        write_frame(&mut output, &reply(outcome)?)?;
        deadline(false)?;
    }
    Ok(())
}

/// One event of a listening script, in the interpreter that the earlier events left.
fn answer(
    engine: &mut Option<Engine>,
    request: Request,
    clock: fn() -> Instant,
) -> Outcome<Failure> {
    let outcome = check_request(&request).and_then(|()| {
        if !matches!(request.mode, RunMode::Event { .. }) {
            return Err("invalid worker request".into());
        }
        if engine
            .as_ref()
            .is_none_or(|engine| !engine.serves(&request))
        {
            // Release the previous heap before the next interpreter takes its own.
            *engine = None;
            *engine = Some(Engine::new(&request, clock)?);
        }
        engine.as_mut().expect("listening engine").run(request)
    });
    // Start over when the script did not load, or left a job that would run in a later event.
    engine.take_if(|engine| engine.finish.is_none() || engine.runtime.is_job_pending());
    outcome
}

fn reply(outcome: Outcome<Failure>) -> io::Result<Vec<u8>> {
    let response = serde_json::to_vec(&outcome).map_err(io::Error::other)?;
    if response.len() > MAX_OUTPUT {
        return Ok(serde_json::to_vec(&Outcome::<Failure>::Err(
            "response size limit reached".into(),
        ))?);
    }
    Ok(response)
}

fn evaluate(request: Request, clock: fn() -> Instant) -> Outcome<Failure> {
    check_request(&request)?;
    if matches!(request.mode, RunMode::CheckSyntax) {
        let engine = Engine::new(&request, clock)?;
        engine
            .context
            .with(|ctx| syntax::compile(&ctx, &request.source))?;
        return Ok(Output::default());
    }
    Engine::new(&request, clock)?.run(request)
}

fn check_request(request: &Request) -> Result<(), Failure> {
    Fingerprint::of(&request.source).map_err(|err| err.to_string())?;
    if request.project.host_replies.len() > crate::MAX_HOST_REQUESTS
        || !request.arguments.is_object()
        || request
            .project
            .shared_versions
            .as_ref()
            .is_some_and(|snapshot| {
                !matches!(request.mode, RunMode::Run)
                    || snapshot.len() > crate::project_history::MAX_BYTES
            })
        || request
            .project
            .shared_samples
            .as_ref()
            .is_some_and(|snapshot| {
                !sample_publication::supports_samples(&request.mode)
                    || snapshot.len() > sample_publication::MAX_BYTES
            })
        || request
            .project
            .shared_live
            .as_ref()
            .is_some_and(|snapshot| {
                !matches!(request.mode, RunMode::Run)
                    || snapshot.len() > crate::live::MAX_SHARED_LIVE_SNAPSHOT_BYTES
            })
        || request
            .project
            .shared_appearance
            .as_ref()
            .is_some_and(|snapshot| {
                !matches!(request.mode, RunMode::Run) || snapshot.len() > crate::theme::MAX_BYTES
            })
        || request
            .project
            .shared_sources
            .as_ref()
            .is_some_and(|snapshot| {
                !matches!(request.mode, RunMode::Run)
                    || snapshot.len() > crate::source_reads::MAX_BYTES
            })
        || (request.project.theme_actions.is_some()
            && (!matches!(request.mode, RunMode::Run) || request.project.can_annotate_versions))
        || (request.project.mosaic_import.is_some()
            && (!matches!(request.mode, RunMode::Run) || request.project.can_annotate_versions))
        || request
            .project
            .multisample
            .as_ref()
            .is_some_and(|snapshot| {
                !matches!(request.mode, RunMode::Run)
                    || request.project.can_annotate_versions
                    || snapshot.len() > crate::mosaic::MAX_SNAPSHOT_BYTES
            })
        || (request.project.sample_import.is_some()
            && (!matches!(request.mode, RunMode::Run) || request.project.shared_samples.is_none()))
        || request.project.tracks.len() > MAX_TRACKS
        || request.project.mosaics.len() > crate::mosaic::MAX_TRACKS
        || request.project.rhythms.len() > crate::rhythm::MAX_RHYTHM_TRACKS
        || request
            .new_track_ids
            .as_ref()
            .is_some_and(|ids| ids.len() > MAX_EDITS)
    {
        return Err("invalid worker request".into());
    }
    if request.arguments.to_string().len() > MAX_ARGUMENTS {
        return Err("tool arguments exceeded their size limit".into());
    }
    if request.project.can_annotate_versions
        && (!matches!(request.mode, RunMode::Run)
            || request.project.shared_versions.is_none()
            || !request.user_tools.is_empty())
    {
        return Err("invalid worker request".into());
    }
    Ok(())
}

/// One interpreter and the script it has loaded.
struct Engine {
    // Values are released before the context and runtime that own them.
    finish: Option<Persistent<Function<'static>>>,
    context: Context,
    runtime: Runtime,
    state: Rc<RefCell<Staging>>,
    budget: Rc<ExecutionBudget>,
    source: String,
    tools: Vec<UserTool>,
    samples: bool,
}

impl Engine {
    fn new(request: &Request, clock: fn() -> Instant) -> Result<Self, String> {
        let listener = matches!(request.mode, RunMode::Event { .. });
        let budget = Rc::new(ExecutionBudget {
            clock,
            running: Cell::new(None),
            spent: Cell::new(Duration::ZERO),
            timeout: request.mode.execution_limit(),
            max_polls: if listener { 50 } else { 1000 },
            polls: Cell::new(0),
            exceeded: Cell::new(None),
            heap: LimitedHeap::new((if listener { 16 } else { 64 }) * 1024 * 1024),
        });
        let runtime = budget.runtime().map_err(|error| error.to_string())?;
        let context = Context::full(&runtime).map_err(|error| error.to_string())?;
        Ok(Self {
            finish: None,
            context,
            runtime,
            state: Rc::default(),
            budget,
            source: request.source.clone(),
            tools: request.user_tools.clone(),
            samples: request.project.shared_samples.is_some(),
        })
    }

    /// Whether the loaded script and the operations it was given still match.
    fn serves(&self, request: &Request) -> bool {
        self.source == request.source
            && self.tools == request.user_tools
            && self.samples == request.project.shared_samples.is_some()
    }

    fn run(&mut self, mut request: Request) -> Outcome<Failure> {
        let listener = matches!(request.mode, RunMode::Event { .. });
        self.budget.reset();
        let tools = std::mem::take(&mut request.user_tools);
        let user_tools = user_tools::Catalog::from_request(tools, &request.mode)?;
        let (declaration, listeners) = {
            let mut loaded = self.state.borrow_mut();
            (
                loaded.declaration.take(),
                std::mem::take(&mut loaded.listeners),
            )
        };
        self.state.replace(Staging {
            budget: Some(self.budget.clone()),
            allow_edits: matches!(request.mode, RunMode::Run),
            local_run: matches!(request.mode, RunMode::Run),
            accepting_declarations: self.finish.is_none(),
            listener,
            user_tools,
            declaration,
            listeners,
            ..Staging::default()
        });
        let max_line = syntax::source_line_limit(&request.source);
        let Self {
            finish,
            context,
            runtime,
            state,
            budget,
            ..
        } = self;
        let result = context.with(|ctx| {
            let reader = syntax::error_reader(&ctx).map_err(|error| error.to_string())?;
            execute(&ctx, request, state, finish, budget).map_err(|error| {
                syntax::diagnostic(&ctx, &reader, error, max_line, 512, "JavaScript exception")
            })
        });
        collect(runtime, budget, state, listener, result)
    }
}

fn collect(
    runtime: &Runtime,
    budget: &ExecutionBudget,
    state: &RefCell<Staging>,
    listener: bool,
    result: Result<serde_json::Value, Failure>,
) -> Outcome<Failure> {
    if runtime.is_job_pending() {
        return Err("asynchronous jobs are unsupported".into());
    }
    if let Some(reason) = budget.failure() {
        return Err(reason.into());
    }
    let mut state = state.borrow_mut();
    if let Some(reason) = state.rejected {
        if state.local_run
            && state.project.patch_diagnostics
            && let Err(Failure::Source(mut diagnostic)) = result
            && diagnostic.message == reason
        {
            state.give_log(&mut diagnostic);
            return Err(Failure::Source(diagnostic));
        }
        return Err(reason.into());
    }
    if let Some((message, reason)) = &state.refusal
        && let Err(failure) = &result
        && failure.message() == message
    {
        // The script did not catch it.
        if state.local_run
            && state.project.patch_diagnostics
            && let Err(Failure::Source(mut diagnostic)) = result
        {
            state.give_log(&mut diagnostic);
            return Err(Failure::Source(diagnostic));
        }
        return Err((*reason).into());
    }
    if (state.history.is_some() || state.transport_action.is_some())
        && (!state.edits.is_empty()
            || state.version_request.is_some()
            || state.draft.is_some()
            || state.user_tools.invoked())
    {
        return Err("history or playback must be the only action in a run".into());
    }
    if state.midi_controller.is_some()
        && (!state.edits.is_empty()
            || state.history.is_some()
            || state.transport_action.is_some()
            || state.version_request.is_some()
            || state.draft.is_some()
            || state.user_tools.invoked())
    {
        return Err("a MIDI controller operation must be the only action in a run".into());
    }
    if state.answered.len() != state.project.host_replies.len() {
        return Err("script skipped an approved host call".into());
    }
    let uses_host = state.host_request.is_some() || !state.answered.is_empty();
    if (state.theme_action.is_some() || uses_host)
        && (!state.edits.is_empty()
            || (state.theme_action.is_some() && uses_host)
            || state.history.is_some()
            || state.transport_action.is_some()
            || state.midi_controller.is_some()
            || state.version_request.is_some()
            || state.draft.is_some()
            || state.user_tools.invoked()
            || !state.listeners.is_empty()
            || state.stop_mode.is_some())
    {
        return Err(if state.theme_action.is_some() {
            "a theme request must be the only action in a run"
        } else {
            "a host request must be the only action in a run"
        }
        .into());
    }
    if state.draft.is_some() && (!state.edits.is_empty() || state.version_request.is_some()) {
        return Err("a draft must be the only edit in a run".into());
    }
    if state.project.can_annotate_versions && !state.edits.is_empty() {
        return Err("a version request must be the only edit in a run".into());
    }
    let result = result.map_err(|mut failure| {
        if state.local_run
            && let Failure::Source(diagnostic) = &mut failure
        {
            state.give_log(diagnostic);
        }
        failure
    })?;
    let result = if state.theme_action.is_some() || state.host_request.is_some() {
        serde_json::Value::Null
    } else {
        result
    };
    Ok(Output {
        edits: std::mem::take(&mut state.edits),
        version_request: state.version_request.take(),
        draft: state.draft.take(),
        history: state.history.take(),
        transport_action: state.transport_action.take(),
        midi_controller: state.midi_controller.take(),
        theme_action: state.theme_action.take(),
        host_request: state.host_request.take(),
        answered: std::mem::take(&mut state.answered),
        granted_edits: std::mem::take(&mut state.granted_edits),
        used_user_tools: state
            .user_tools
            .used
            .take()
            .map(|used| used.into_iter().collect()),
        result,
        log: std::mem::take(&mut state.log),
        warnings: std::mem::take(&mut state.warnings),
        // A listening script registers once and reports the same handlers with every event.
        declaration: if listener {
            state.declaration.clone()
        } else {
            state.declaration.take()
        },
        listeners: if listener {
            state.listeners.clone()
        } else {
            std::mem::take(&mut state.listeners)
        },
        stop_mode: state.stop_mode,
    })
}

struct ExecutionBudget {
    clock: fn() -> Instant,
    /// Since when the script has been running, and its time before that.
    running: Cell<Option<Instant>>,
    spent: Cell<Duration>,
    timeout: Duration,
    max_polls: usize,
    polls: Cell<usize>,
    exceeded: Cell<Option<&'static str>>,
    heap: LimitedHeap,
}

impl ExecutionBudget {
    fn elapsed(&self) -> Duration {
        let running = self.running.get();
        self.spent.get() + running.map_or(Duration::ZERO, |since| (self.clock)() - since)
    }

    /// Each part of a listening session gets its own time and work. Its preparation is free.
    fn reset(&self) {
        self.spent.set(Duration::ZERO);
        self.running.set(None);
        self.polls.set(0);
        self.exceeded.set(None);
        self.heap.exceeded.set(false);
    }

    /// Start to charge the script. Nota does so once its interpreter is ready, ScriptHost.cs
    /// line 150, and again for each event, ScriptHost.Listeners.cs line 253.
    fn restart(&self) {
        self.reset();
        self.running.set(Some((self.clock)()));
    }

    /// Charge the script only for its own work until the guard is dropped, ScriptClock.cs lines 28
    /// to 41.
    fn pause(self: Rc<Self>) -> Paused {
        self.spent.set(self.elapsed());
        let running = self.running.take().is_some();
        Paused {
            budget: self,
            running,
        }
    }

    fn uncharged<T>(self: &Rc<Self>, work: impl FnOnce() -> T) -> T {
        let _paused = self.clone().pause();
        work()
    }

    fn failure(&self) -> Option<&'static str> {
        if self.heap.exceeded.get() {
            Some("memory limit reached")
        } else {
            let late = || (self.elapsed() >= self.timeout).then_some("time limit reached");
            self.exceeded.get().or_else(late)
        }
    }

    fn charge_poll(&self) -> bool {
        let polls = self.polls.get() + 1;
        self.polls.set(polls);
        if self.elapsed() >= self.timeout {
            self.exceeded.set(Some("time limit reached"));
        } else if polls >= self.max_polls {
            self.exceeded.set(Some("interpreter work limit reached"));
        }
        self.exceeded.get().is_some()
    }

    fn runtime(self: &Rc<Self>) -> rquickjs::Result<Runtime> {
        let runtime = Runtime::new_with_alloc(self.heap.clone())?;
        runtime.set_max_stack_size(STACK_BYTES);
        let budget = self.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || budget.charge_poll())));
        Ok(runtime)
    }
}

struct Paused {
    budget: Rc<ExecutionBudget>,
    running: bool,
}

impl Drop for Paused {
    fn drop(&mut self) {
        self.budget
            .running
            .set(self.running.then(self.budget.clock));
    }
}

#[derive(Default)]
struct Staging {
    budget: Option<Rc<ExecutionBudget>>,
    edits: Vec<Edit>,
    edit_argument_bytes: usize,
    version_request: Option<crate::VersionRequest>,
    history: Option<crate::HistoryAction>,
    transport_action: Option<PlaybackAction>,
    midi_controller: Option<crate::MidiControllerAction>,
    theme_action: Option<crate::theme::Action>,
    host_request: Option<crate::host_tools::Request>,
    answered: Vec<crate::host_tools::Request>,
    draft: Option<crate::tool_draft::Proposal>,
    granted_edits: Vec<GrantedEdit>,
    arrangement: Arrangement,
    project: ProjectView,
    plugin_catalog: crate::plugin_edits::Catalog,
    user_presets: Option<std::collections::BTreeMap<String, ndms_session::preset::PresetPatch>>,
    new_track_ids: Option<std::vec::IntoIter<u32>>,
    log: Vec<String>,
    /// The lines of the log that `warn` wrote.
    warnings: Vec<usize>,
    log_bytes: usize,
    log_full: bool,
    base: Option<Box<Checkpoint>>,
    calls: Vec<StagedCall>,
    /// The caller of an accepted edit while it is staged again.
    replayed: Option<Caller>,
    /// The last refusal a script could catch, with the reason to report if it did not.
    refusal: Option<(String, &'static str)>,
    rejected: Option<&'static str>,
    allow_edits: bool,
    staged_kit_pads: usize,
    sample_frames: usize,
    samples_shared: bool,
    sample_catalog: Option<Rc<ndms_mcp::ApprovedSampleCatalog>>,
    staged_mosaic_programs: usize,
    local_run: bool,
    accepting_declarations: bool,
    listener: bool,
    declaration: Option<ToolDeclaration>,
    listeners: Vec<ListenerSpec>,
    stop_mode: Option<StopMode>,
    user_tools: user_tools::Catalog,
}

impl Staging {
    fn give_log(&mut self, diagnostic: &mut crate::SourceDiagnostic) {
        diagnostic.log = std::mem::take(&mut self.log);
        diagnostic.warnings = std::mem::take(&mut self.warnings);
    }

    /// Leave a catalogue operation out of the time limit, CatalogBridge.cs line 115. Its arguments
    /// can run a getter of the script, so call this once they are encoded.
    fn operation(&self) -> Option<Paused> {
        self.budget.clone().map(ExecutionBudget::pause)
    }

    /// A limit or a missing permission. It ends the run even if the script catches the error.
    fn deny<'js>(&mut self, ctx: &Ctx<'js>, reason: &'static str) -> Error {
        self.rejected = Some(reason);
        Exception::throw_type(ctx, reason)
    }

    /// An operation that cannot work. The script may catch this error and go on, as with the
    /// NotaError of Nota's CatalogBridge.cs 176-186.
    fn reject<'js>(&mut self, ctx: &Ctx<'js>, reason: &'static str) -> Error {
        if OWNER_DECISIONS.contains(&reason) {
            return self.deny(ctx, reason);
        }
        self.refuse(ctx, reason, reason)
    }

    fn access(&self) -> Option<ToolAccess> {
        match self.replayed {
            Some(caller) => caller.access,
            None => self.declaration.as_ref().map(|tool| tool.can),
        }
    }

    fn caller(&self, tool: Option<[u8; 16]>) -> Caller {
        Caller {
            tool,
            access: self.access(),
            allow_edits: self.allow_edits,
            local_run: self.local_run,
            accepting_declarations: self.accepting_declarations,
        }
    }

    /// Act for another caller, or for the current one again.
    fn act_as(&mut self, caller: Caller, replayed: bool) {
        self.allow_edits = caller.allow_edits;
        self.local_run = caller.local_run;
        self.accepting_declarations = caller.accepting_declarations;
        self.replayed = replayed.then_some(caller);
    }

    fn refuse<'js>(&mut self, ctx: &Ctx<'js>, message: &str, reason: &'static str) -> Error {
        self.refusal = Some((message.into(), reason));
        Exception::throw_type(ctx, message)
    }
}

/// Refusals that come from what the owner allowed for this run, and not from the project.
const OWNER_DECISIONS: &[&str] = &[
    "MIDI output role assignment requires a stopped local tool run",
    "sample is not approved for this local run",
    "sampleFile is unavailable in scripts",
    "track input edits require a local change tool run",
    "unknown or unapproved MIDI output for stopped local tool",
    "unknown shared instrument plug-in index",
];

/// What the script or user tool that stages an edit may do.
#[derive(Clone, Copy)]
struct Caller {
    tool: Option<[u8; 16]>,
    access: Option<ToolAccess>,
    allow_edits: bool,
    local_run: bool,
    accepting_declarations: bool,
}

/// An accepted edit, kept to build the staged project again without a refused one.
struct StagedCall {
    caller: Caller,
    operation: String,
    arguments: String,
}

/// The staged project before the calls that may have to be undone.
#[derive(Clone)]
struct Checkpoint {
    edits: Vec<Edit>,
    edit_argument_bytes: usize,
    granted_edits: Vec<GrantedEdit>,
    arrangement: Arrangement,
    project: ProjectView,
    plugin_catalog: crate::plugin_edits::Catalog,
    new_track_ids: Option<std::vec::IntoIter<u32>>,
    staged_kit_pads: usize,
    sample_frames: usize,
    staged_mosaic_programs: usize,
}

impl Checkpoint {
    fn take(state: &Staging) -> Self {
        Self {
            edits: state.edits.clone(),
            edit_argument_bytes: state.edit_argument_bytes,
            granted_edits: state.granted_edits.clone(),
            arrangement: state.arrangement.clone(),
            project: state.project.clone(),
            plugin_catalog: state.plugin_catalog.clone(),
            new_track_ids: state.new_track_ids.clone(),
            staged_kit_pads: state.staged_kit_pads,
            sample_frames: state.sample_frames,
            staged_mosaic_programs: state.staged_mosaic_programs,
        }
    }

    fn restore(self, state: &mut Staging) {
        state.edits = self.edits;
        state.edit_argument_bytes = self.edit_argument_bytes;
        state.granted_edits = self.granted_edits;
        state.arrangement = self.arrangement;
        state.project = self.project;
        state.plugin_catalog = self.plugin_catalog;
        state.new_track_ids = self.new_track_ids;
        state.staged_kit_pads = self.staged_kit_pads;
        state.sample_frames = self.sample_frames;
        state.staged_mosaic_programs = self.staged_mosaic_programs;
    }
}

/// Stage one edit. A refused edit leaves nothing behind.
#[inline(never)]
fn stage_call<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    call: StagedCall,
) -> rquickjs::Result<Value<'js>> {
    if state.base.is_none() {
        state.base = Some(Box::new(Checkpoint::take(state)));
    }
    let result = apply_call(ctx.clone(), state, &call);
    if result.is_ok() {
        state.calls.push(call);
    } else {
        undo_calls(&ctx, state, state.calls.len())?;
    }
    result
}

/// Keep the first `kept` accepted edits of this run and drop whatever came after them.
#[inline(never)]
fn undo_calls(ctx: &Ctx<'_>, state: &mut Staging, kept: usize) -> rquickjs::Result<()> {
    if state.rejected.is_some() {
        return Ok(());
    }
    let Some(base) = state.base.take() else {
        return Ok(());
    };
    // The refusal waits in the interpreter while the kept edits produce their replies again.
    let refusal = ctx.catch();
    let mut calls = std::mem::take(&mut state.calls);
    calls.truncate(kept);
    let nested = state.user_tools.is_running();
    let again = nested.then(|| base.clone());
    base.restore(state);
    let current = state.caller(None);
    for call in &calls {
        state.act_as(call.caller, true);
        let staged = apply_call(ctx.clone(), state, call);
        state.act_as(current, false);
        if staged.is_err() {
            let _ = ctx.catch();
            return Err(state.deny(ctx, "accepted edits could not be staged again"));
        }
    }
    if let Some(base) = again {
        // An outer tool may still fail and take these edits back too.
        state.base = Some(base);
        state.calls = calls;
    }
    ctx.throw(refusal);
    Ok(())
}

fn apply_call<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    call: &StagedCall,
) -> rquickjs::Result<Value<'js>> {
    let start = state.edits.len();
    let value = stage_operation(ctx, state, call.operation.clone(), &call.arguments)?;
    // An event may only change restorable values, whoever does it.
    if let Some(tool_id) = call.caller.tool
        && !state.listener
    {
        let Staging {
            edits,
            granted_edits,
            ..
        } = state;
        granted_edits.extend(
            edits
                .iter()
                .enumerate()
                .skip(start)
                .filter(|(_, edit)| edit.requires_change_tool())
                .map(|(index, _)| GrantedEdit { index, tool_id }),
        );
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendQuery {
    track_id: u32,
    bus: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClipQuery {
    track_id: u32,
    clip_index: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionNoteQuery {
    track_id: u32,
    scene: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrackQuery {
    track_id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutomationQuery {
    track_id: u32,
    lane_index: usize,
}

fn track_argument<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<u32> {
    let encoded = encoded_json(ctx, value)?;
    if encoded.len() > MAX_OPERATION_BYTES {
        return Err(Exception::throw_range(
            ctx,
            "track arguments exceed their size limit",
        ));
    }
    serde_json::from_str::<TrackQuery>(&encoded)
        .map(|query| query.track_id)
        .map_err(|_| Exception::throw_type(ctx, "expected a single trackId"))
}

fn device_page_argument<'js>(
    ctx: &Ctx<'js>,
    value: Option<serde_json::Value>,
    default: usize,
) -> rquickjs::Result<usize> {
    value
        .filter(|value| !value.is_null())
        .map_or(Ok(default), |value| {
            value
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or_else(|| {
                    Exception::throw_type(ctx, "expected a nonnegative page offset or limit")
                })
        })
}

// Limit native stack use on the bounded QuickJS call path.
fn stage_edit<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    mut fields: serde_json::Map<String, serde_json::Value>,
) -> rquickjs::Result<Value<'js>> {
    let values = if fields["operation"] == "set_device_params" {
        let values = fields.remove("values").unwrap_or_default();
        if !values.is_null() {
            fields.entry("raw").or_insert(serde_json::Value::Null);
        }
        values
    } else {
        serde_json::Value::Null
    };
    let output = (fields["operation"] == "create_midi_output_role")
        .then(|| fields.remove("outputUid"))
        .flatten()
        .filter(|v| !v.is_null());
    let Ok(mut edit) = serde_json::from_value::<Edit>(serde_json::Value::Object(fields)) else {
        return Err(state.reject(&ctx, "invalid Nota edit arguments"));
    };
    if edit.destructive_operation().is_some()
        && (state.listener
            || state.accepting_declarations
            || state.access() != Some(ToolAccess::Destroy))
    {
        return Err(state.deny(&ctx, "this edit requires a local destroy tool run"));
    }
    if state.listener && !edit.listener_edit() {
        return Err(state.deny(&ctx, "listeners can only change restorable values"));
    }
    if edit.requires_change_tool() && state.accepting_declarations && edit.mosaic_import().is_none()
    {
        return Err(state.deny(&ctx, "this edit requires a change tool run"));
    }
    if let Some(output) = output {
        let serde_json::Value::String(output_uid) = output else {
            return Err(state.deny(&ctx, "expected an approved MIDI output handle"));
        };
        if state.edits.len() + 2 > MAX_EDITS {
            return Err(state.deny(&ctx, "edit size or count limit reached"));
        }
        let Some(serde_json::Value::String(role)) =
            stage_project_edit(state, edit).map_err(|reason| state.reject(&ctx, reason))?
        else {
            return Err(state.reject(&ctx, "failed to create MIDI output role"));
        };
        stage_project_edit(
            state,
            Edit::RebindMidiOutputRole {
                role: role.clone(),
                output_uid,
                preview: false,
            },
        )
        .map_err(|reason| state.reject(&ctx, reason))?;
        return role.into_js(&ctx);
    }
    if let Edit::SetDeviceParams { device, raw } = &mut edit {
        let result = state
            .project
            .stage_device_parameters(*device, &values, raw)
            .map_err(|reason| {
                state.refuse(&ctx, &reason, "invalid built-in device parameter edit")
            })?;
        state
            .project
            .sidechains
            .device_parameters(*device, raw)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return ctx.json_parse(serialize(&result)?);
    }
    stage_other_edit(ctx, state, edit)
}

// Keep the larger import and arrangement frame off the bounded device reply path.
#[inline(never)]
fn stage_other_edit<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    edit: Edit,
) -> rquickjs::Result<Value<'js>> {
    if matches!(
        edit,
        Edit::ApplyUserPreset { .. }
            | Edit::ApplyFactoryPreset { .. }
            | Edit::ApplyFactoryPresetInPlace { .. }
    ) {
        return stage_preset(ctx, state, edit);
    }
    if matches!(edit, Edit::LoadMosaicPreset { .. }) || edit.mosaic_import().is_some() {
        return stage_mosaic_load(ctx, state, edit);
    }
    let assignment = crate::sample_info::import::Assignment::parse(&edit)
        .map_err(|reason| state.reject(&ctx, reason))?;
    let destination = crate::sample_info::import::stage_destination(
        &mut state.project,
        &mut state.arrangement,
        &edit,
        &mut state.sample_frames,
    )
    .map_err(|reason| state.reject(&ctx, reason))?;
    if (assignment.is_some() || destination.is_some())
        && (!state.local_run
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            ))
    {
        return Err(state.deny(&ctx, "sample import requires a local change tool"));
    }
    if destination.is_some() {
        state.edits.push(edit);
        return true.into_js(&ctx);
    }
    if let Some(assignment) = assignment {
        let new = assignment.track.is_none();
        let Some(track) = assignment
            .track
            .or_else(|| state.new_track_ids.as_mut().and_then(Iterator::next))
        else {
            return Err(state.deny(&ctx, "track creation exceeds its limit"));
        };
        assignment
            .stage(
                &mut state.project,
                &mut state.arrangement,
                track,
                &mut state.sample_frames,
            )
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return ctx.json_parse(if new {
            track.to_string()
        } else {
            "true".into()
        });
    }
    if let Some(kit) = crate::factory_kits::KitTrack::from_edit(&edit) {
        if !state.local_run
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            )
        {
            return Err(state.deny(&ctx, "factory kits require a local change tool run"));
        }
        use crate::factory_kits::Destination;
        let kit = match kit {
            Ok(kit) => kit,
            Err(Destination::Existing(track)) => {
                let reply = crate::factory_kits::unknown_kit_reply(&state.project, track)
                    .map_err(|reason| state.reject(&ctx, reason))?;
                return ctx.json_parse(serialize(&reply)?);
            }
            Err(Destination::New { .. }) => {
                return Err(state.reject(&ctx, "unknown factory drum kit"));
            }
        };
        let track = match kit.destination {
            Destination::New { .. } => state
                .new_track_ids
                .as_mut()
                .and_then(Iterator::next)
                .ok_or_else(|| state.deny(&ctx, "track creation exceeds its limit"))?,
            Destination::Existing(track) => track,
        };
        let pads = kit
            .stage(
                &mut state.project,
                &mut state.arrangement,
                track,
                &mut state.staged_kit_pads,
            )
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return ctx.json_parse(serialize(
            &serde_json::json!({"trackId":track,"pads":pads,"warning":""}),
        )?);
    }
    if matches!(edit, Edit::AddPluginParamAutomation { .. })
        || state
            .plugin_catalog
            .automation
            .as_ref()
            .is_some_and(|grant| grant.covers(&state.project, &edit))
    {
        if !state.local_run
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            )
        {
            return Err(state.deny(&ctx, "plug-in edits require a local change tool run"));
        }
        let grant = state
            .plugin_catalog
            .automation
            .as_ref()
            .ok_or_else(|| Exception::throw_type(&ctx, "hosted automation is not shared"))?;
        let result = grant
            .stage(&mut state.project, &edit)
            .map_err(|reason| state.reject(&ctx, reason))?;
        return match result {
            Some((index, target)) => {
                if target.is_some() {
                    state.edits.push(edit);
                }
                ctx.json_parse(serialize(&index)?)
            }
            None => ctx.json_parse("-1"),
        };
    }
    if (edit.maps_plugin(&mut state.project)
        || edit.regroups_plugin(&state.project)
        || edit.transfers_plugin(&state.project))
        && (!state.local_run
            || !matches!(
                state.declaration.as_ref().map(|tool| tool.can),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            ))
    {
        return Err(state.reject(&ctx, "plug-in edits require a local change tool run"));
    }
    if let Some(action) = crate::plugin_edits::Action::from_edit(&edit) {
        if !state.local_run
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            )
        {
            return Err(state.deny(&ctx, "plug-in edits require a local change tool run"));
        }
        let staged = action
            .stage(
                &state.plugin_catalog,
                &mut state.project,
                &mut state.arrangement,
                || state.new_track_ids.as_mut().and_then(Iterator::next),
            )
            .map_err(|reason| state.reject(&ctx, reason))?;
        let result = if let Some(staged) = staged {
            state.edits.push(edit);
            staged.result()
        } else {
            action.unavailable_result()
        };
        return ctx.json_parse(serialize(&result)?);
    }
    state.project.sidechains.observe_edit(&edit);
    if let Some(change) =
        crate::sidechains::Change::from_edit(&edit).map_err(|reason| state.reject(&ctx, reason))?
    {
        crate::sidechains::Sidechains::stage(&mut state.project, change)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return Ok(Value::new_null(ctx));
    }
    if let Some((id, change)) =
        InputChange::from_edit(&edit).map_err(|reason| state.reject(&ctx, reason))?
    {
        let local_change = state.local_run
            && matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            );
        change
            .stage(&mut state.project, id, local_change)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return Ok(Value::new_null(ctx));
    }
    if let Edit::GroupTracks { ref track_ids } = edit {
        let Some(id) = state.new_track_ids.as_mut().and_then(Iterator::next) else {
            return Err(state.deny(&ctx, "group creation exceeds its limit"));
        };
        let Staging {
            project,
            arrangement,
            ..
        } = state;
        TrackOrder::group(project, arrangement, track_ids, id)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return id.into_js(&ctx);
    }
    if let Some((kind, name)) = edit.new_track() {
        if state.new_track_ids.is_none() {
            return Err(state.deny(&ctx, "track creation requires a tool run"));
        }
        if kind == TrackKind::Return && !state.project.has_return_slot() {
            return 0_u32.into_js(&ctx);
        }
        let Some(id) = state.new_track_ids.as_mut().and_then(Iterator::next) else {
            return Err(state.deny(&ctx, "track creation exceeds its limit"));
        };
        let instrument = match edit {
            Edit::AddInstrumentTrack { kind } => Some(kind),
            _ => None,
        };
        state.project.add_track(id, kind, name, instrument);
        state.arrangement.add_track(id, kind);
        state.edits.push(edit);
        return id.into_js(&ctx);
    }
    if let Edit::SetTrackInstrument { track_id, kind } = edit {
        state
            .project
            .replace_track_instrument(track_id, kind)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(edit);
        return true.into_js(&ctx);
    }
    if let Some((track, _, root)) = edit
        .sample_root(&state.project)
        .map_err(|reason| state.reject(&ctx, reason))?
    {
        if let Some(sample) = state.project.sample_infos.get_mut(&track) {
            sample.stage_root(root);
        }
        state.edits.push(edit);
        return true.into_js(&ctx);
    }
    match stage_project_edit(state, edit).map_err(|reason| state.reject(&ctx, reason))? {
        Some(value) => ctx.json_parse(serialize(&value)?),
        None => Ok(Value::new_undefined(ctx)),
    }
}

#[inline(never)]
fn stage_mosaic_load<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    edit: Edit,
) -> rquickjs::Result<Value<'js>> {
    let allowed = match state.access() {
        None => edit.mosaic_import().is_some(),
        Some(ToolAccess::Change | ToolAccess::Destroy) => !state.accepting_declarations,
        Some(ToolAccess::Read) => false,
    };
    if !state.local_run || !allowed {
        return Err(state.deny(&ctx, "Mosaic loads require local change permission"));
    }
    if let Some(args) = edit.multisample_args() {
        let catalog = state
            .project
            .multisample
            .as_deref()
            .and_then(|snapshot| {
                serde_json::from_str::<ndms_mcp::ScriptMultisampleCatalog>(snapshot).ok()
            })
            .ok_or_else(|| state.deny(&ctx, "select a published sample collection for this run"))?;
        let (report, program) = catalog
            .project(args)
            .map_err(|reason| state.refuse(&ctx, &reason, "invalid multisample request"))?;
        let Some(program) = program else {
            return ctx.json_parse(serialize(&report)?);
        };
        if state
            .edits
            .iter()
            .any(|edit| matches!(edit, Edit::CreateMultisample { .. }))
        {
            return Err(state.deny(
                &ctx,
                "only one multisample apply is permitted per reviewed run",
            ));
        }
        state.project.mosaic_import = Some(crate::mosaic::import::Descriptor {
            operation: crate::mosaic::import::MULTISAMPLE_OPERATION.into(),
            program,
            overrides: Vec::new(),
            report,
        });
    }
    let staged = crate::mosaic::Load::stage(
        &mut state.project,
        &mut state.arrangement,
        &edit,
        || state.new_track_ids.as_mut().and_then(Iterator::next),
        &mut state.staged_mosaic_programs,
    )
    .map_err(|reason| state.reject(&ctx, reason))?;
    let Some(staged) = staged else {
        return (-1_i32).into_js(&ctx);
    };
    state.edits.push(edit);
    match staged.source {
        crate::mosaic::Source::Factory(_) => staged.track.into_js(&ctx),
        crate::mosaic::Source::Selected(report) => ctx.json_parse(serialize(&report)?),
    }
}

// Keep the preset staging frame off other operations' QuickJS call paths.
#[inline(never)]
fn stage_preset<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    edit: Edit,
) -> rquickjs::Result<Value<'js>> {
    use crate::factory_presets::{PresetRequest, StagedPreset};
    let request = PresetRequest::from_edit(&edit).expect("preset edit");
    if matches!(request, PresetRequest::User { .. })
        && (!state.local_run
            || state.user_presets.is_none()
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            ))
    {
        return Err(state.deny(
            &ctx,
            "user preset edits require an approved local change tool run",
        ));
    }
    if request.mosaic_sound().is_some()
        && (!state.local_run
            || !matches!(
                state.declaration.as_ref().map(|tool| tool.can),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            ))
    {
        return Err(state.reject(
            &ctx,
            "factory Mosaic presets require an approved local change tool run",
        ));
    }
    let result = request
        .stage(
            &mut state.project,
            &mut state.arrangement,
            &mut state.staged_mosaic_programs,
            || state.new_track_ids.as_mut().and_then(Iterator::next),
            |reference| state.user_presets.as_ref()?.get(reference).cloned(),
        )
        .map_err(|reason| state.reject(&ctx, reason))?;
    match result {
        StagedPreset::Warning(warning) => warning.into_js(&ctx),
        StagedPreset::Applied { .. } => {
            state.edits.push(edit);
            "".into_js(&ctx)
        }
    }
}

// Return before QuickJS parses the reply on its bounded stack.
#[inline(never)]
fn stage_project_edit(
    state: &mut Staging,
    edit: Edit,
) -> Result<Option<serde_json::Value>, &'static str> {
    if let Some((_, reply)) = state.project.midi_roles.stage(
        &state.project.tracks,
        &edit,
        state.local_run && !state.project.transport.playing,
    )? {
        if !matches!(edit, Edit::RebindMidiOutputRole { preview: true, .. }) {
            state.edits.push(edit);
        }
        return Ok(Some(reply));
    }
    if crate::midi_routes::stage(&mut state.project, &edit, state.local_run)?.is_some() {
        state.edits.push(edit);
        return Ok(Some(serde_json::Value::Null));
    }
    let Staging {
        project,
        arrangement,
        ..
    } = state;
    let order = TrackOrder::stage(project, arrangement, &edit)?;
    if let Some(order) = order {
        let (changed, result) = order.reply();
        if changed {
            state.edits.push(edit);
        }
        return Ok(Some(result));
    }
    if let Some((track_id, action)) = edit.device_edit() {
        let result = project.stage_device_edit(track_id, action)?;
        project.sidechains.device_edit(track_id, action);
        state.edits.push(edit);
        return Ok(Some(result));
    }
    if let Some((_, reply)) = edit.stage_device_move(project, arrangement)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if let Edit::ReenableAutomation {
        track_id,
        lane_index,
    } = edit
    {
        let resumed = state.project.reenable_automation(track_id, lane_index)?;
        if resumed != 0 {
            state.edits.push(edit);
        }
        return Ok(Some(serde_json::json!(resumed)));
    }
    if let Some((id, action)) = edit.automation_edit()? {
        let mut automation = std::mem::take(&mut state.project.automation);
        let staged = automation.stage(&state.project, id, action.as_ref());
        if id == 0
            && let Some((active, overridden)) = automation.tempo()
        {
            state.project.tempo_automated = active
                && !overridden
                && !(state.project.initial_tempo_curve && state.project.tempo_override_requested);
        }
        state.project.automation = automation;
        let (key, result) = staged?;
        if key.is_some() {
            state.edits.push(edit);
        }
        return Ok(Some(result));
    }
    if let Some((_, reply)) = edit.stage_rack_grouping(&mut state.project)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if let Some((_, reply)) = edit.stage_insert_macros(&mut state.project)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if let Some((_, reply)) = edit.stage_effect_rack(&mut state.project)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if let Some((staged, reply)) = edit.stage_midi_rack(&mut state.project)? {
        if staged.changed() {
            state.edits.push(edit);
        }
        return Ok(Some(reply));
    }
    if let Some((_, reply)) = edit.stage_instrument_macros(&mut state.project)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if let Some((_, _, reply)) = edit.stage_rack_chain(&mut state.project)? {
        state.edits.push(edit);
        return Ok(Some(reply));
    }
    if edit.stage_track_rack(&mut state.project)?.is_some() {
        let named = matches!(edit, Edit::SetChainName { .. });
        state.edits.push(edit);
        return Ok(Some(if named {
            serde_json::Value::Bool(true)
        } else {
            serde_json::Value::Null
        }));
    }
    state.project.check(&edit)?;
    let bpm = state.project.transport.bpm;
    let result = state.arrangement.stage(&edit, bpm)?;
    if let crate::arrangement::EditResult::ClipMoved(moved) = &result {
        state.project.automation.follow_clip(moved);
    }
    let (changed, reply) = result.into_reply();
    if changed {
        state.project.stage(&edit);
        state.edits.push(edit);
    }
    Ok(reply)
}

// JSON.stringify can run JavaScript callbacks. Keep the larger edit dispatch
// frame off the bounded interpreter stack until serialization is complete.
#[inline(never)]
fn stage_operation<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    operation: String,
    arguments: &str,
) -> rquickjs::Result<Value<'js>> {
    if !state.allow_edits {
        return Err(state.deny(&ctx, "edit needs change capability"));
    }
    let twin = matches!(
        operation.as_str(),
        "set_twin_pattern"
            | "twin_pattern_to_clip"
            | "set_twin_route"
            | "copy_twin_side"
            | "copy_twin_part"
            | "set_twin_morph_side"
    );
    let rhythm = crate::rhythm::is_edit(&operation);
    let batch = batch_limit(&operation);
    let max_bytes = batch
        .as_ref()
        .map_or(MAX_EDIT_OPERATION_BYTES, |limit| limit.bytes);
    if arguments.len() > max_bytes || state.edits.len() >= MAX_EDITS {
        return Err(state.deny(&ctx, "edit size or count limit reached"));
    }
    // All nested tools use the same staging area. Charge after any getters
    // have finished and before allocating a second copy in the JSON parser.
    state.edit_argument_bytes += arguments.len();
    if state.edit_argument_bytes > MAX_EDIT_BYTES {
        return Err(state.deny(&ctx, "total edit argument size limit reached"));
    }
    let Ok(mut fields) =
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(arguments)
    else {
        return Err(state.reject(&ctx, "expected plain edit arguments"));
    };
    if let Some(limit) = batch
        && fields
            .get(limit.field)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|items| items.len() > limit.items)
    {
        return Err(state.deny(&ctx, "edit item count limit reached"));
    }
    if crate::mosaic::is_edit(&operation) {
        if state.listener || state.accepting_declarations {
            return Err(state.deny(&ctx, "this edit requires a change tool run"));
        }
        let (track_id, parsed) = crate::mosaic::parse(&operation, fields)
            .map_err(|reason| state.reject(&ctx, reason))?;
        match parsed {
            crate::mosaic::ParsedEdit::Edit(edit) => {
                let summary = state
                    .project
                    .stage_mosaic(track_id, &edit)
                    .map_err(|reason| {
                        state.refuse(&ctx, &reason.to_string(), "invalid Mosaic edit")
                    })?;
                state.edits.push(Edit::Mosaic { track_id, edit });
                return summary.into_js(&ctx);
            }
            crate::mosaic::ParsedEdit::AddZone { path, changes } => {
                if !state.local_run
                    || !matches!(
                        state.access(),
                        Some(ToolAccess::Change | ToolAccess::Destroy)
                    )
                {
                    return Err(state.deny(&ctx, "sample import requires a local change tool run"));
                }
                if state
                    .project
                    .sample_import
                    .as_ref()
                    .and_then(|source| source.preview_id(&path))
                    .is_none()
                {
                    return Err(state.deny(&ctx, "sample is not approved for this local run"));
                }
                let mut used = state.sample_frames;
                let mut preview = state.project.clone();
                let summary = crate::sample_info::import::stage_mosaic_zone(
                    &mut preview,
                    track_id,
                    &path,
                    &changes,
                    &mut used,
                )
                .map_err(|reason| state.reject(&ctx, reason))?;
                state.project = preview;
                state.sample_frames = used;
                state.edits.push(Edit::AddMosaicZone {
                    track_id,
                    path,
                    changes,
                });
                return summary.into_js(&ctx);
            }
        }
    }
    if rhythm {
        let access = state.access();
        if state.listener
            || state.accepting_declarations
            || !matches!(access, Some(ToolAccess::Change | ToolAccess::Destroy))
        {
            return Err(state.deny(&ctx, "this edit requires a change tool run"));
        }
        if crate::rhythm::is_control(&operation) {
            if operation == "remove_rhythm_voice_fx" && access != Some(ToolAccess::Destroy) {
                return Err(state.deny(&ctx, "this edit requires a local destroy tool run"));
            }
            let (track_id, edit, mut result, voice) = ndms_mcp::parse_script_rhythm_control(
                &operation,
                serde_json::Value::Object(fields),
                |id| state.project.rhythm_controls(id),
            )
            .map_err(|reason| state.refuse(&ctx, &reason, "invalid Rhythm control edit"))?;
            if let Some(edit) = edit {
                let staged = state
                    .project
                    .stage_rhythm_control(track_id, &edit)
                    .map_err(|reason| state.reject(&ctx, reason))?;
                if matches!(
                    operation.as_str(),
                    "set_rhythm_voice" | "set_rhythm_perform"
                ) {
                    result = state
                        .project
                        .rhythm_control_summary(track_id, voice)
                        .map_err(|reason| {
                            state.refuse(&ctx, &reason, "invalid Rhythm control result")
                        })?;
                } else if result.is_null() {
                    result = staged;
                }
                state.edits.push(Edit::Rhythm { track_id, edit });
            }
            return ctx.json_parse(serialize(&result)?);
        }
        let (track_id, edit, result) =
            ndms_mcp::parse_script_rhythm_edit(&operation, serde_json::Value::Object(fields))
                .map_err(|reason| state.refuse(&ctx, &reason, "invalid Rhythm edit"))?;
        if matches!(
            edit,
            ndms_session::RhythmEdit::ClearBank { .. }
                | ndms_session::RhythmEdit::ClearVoice { .. }
        ) && access != Some(ToolAccess::Destroy)
        {
            return Err(state.deny(&ctx, "this edit requires a local destroy tool run"));
        }
        state
            .project
            .stage_rhythm(track_id, &edit)
            .map_err(|reason| state.reject(&ctx, reason))?;
        state.edits.push(Edit::Rhythm { track_id, edit });
        return ctx.json_parse(serialize(&result)?);
    }
    if twin {
        use crate::twin::TwinReply;

        if state.listener
            || state.accepting_declarations
            || !matches!(
                state.access(),
                Some(ToolAccess::Change | ToolAccess::Destroy)
            )
        {
            return Err(state.deny(&ctx, "this edit requires a change tool run"));
        }
        let Some((track_id, edit, result)) =
            ndms_mcp::parse_script_twin_edit(&operation, serde_json::Value::Object(fields))
                .map_err(|reason| state.refuse(&ctx, &reason, "invalid Twin edit"))?
        else {
            return (-1_i32).into_js(&ctx);
        };
        let Staging {
            project,
            arrangement,
            ..
        } = &mut *state;
        let result = match project
            .stage_twin(arrangement, track_id, &edit)
            .map_err(|reason| state.reject(&ctx, reason))?
        {
            TwinReply::Unchanged => return (-1_i32).into_js(&ctx),
            TwinReply::FullMatrix => {
                return "error: matrix full (64 routes) — remove one first".into_js(&ctx);
            }
            TwinReply::Changed => result,
            TwinReply::Route(slot) => ndms_mcp::script_twin_route_response(&edit, slot)
                .ok_or_else(|| state.reject(&ctx, "invalid Twin route response"))?,
            TwinReply::Clip(index) => serde_json::json!(index),
        };
        state.edits.push(Edit::Twin { track_id, edit });
        return ctx.json_parse(serialize(&result)?);
    }
    if operation == "set_device_params"
        && ["part", "partIndex"]
            .into_iter()
            .any(|field| fields.remove(field).is_some_and(|value| !value.is_null()))
    {
        return Err(state.reject(&ctx, "device changes require raw parameter edits"));
    }
    if fields
        .insert("operation".into(), operation.into())
        .is_some()
    {
        return Err(state.reject(&ctx, "unexpected edit argument"));
    }
    stage_edit(ctx, state, fields)
}

fn stage_tool_draft<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    can_draft: bool,
    sources: Option<&crate::source_reads::SourceSnapshot>,
    operation: &str,
    args: &str,
) -> rquickjs::Result<Value<'js>> {
    if !can_draft
        || state.accepting_declarations
        || !matches!(
            state.access(),
            Some(ToolAccess::Change | ToolAccess::Destroy)
        )
    {
        return Err(state.deny(&ctx, "a draft requires a direct change tool run"));
    }
    if !state.edits.is_empty() || state.draft.is_some() || state.version_request.is_some() {
        return Err(state.deny(&ctx, "a draft must be the only edit in a run"));
    }
    let draft = crate::tool_draft::Proposal::parse(operation, args)
        .ok_or_else(|| state.reject(&ctx, "invalid draft arguments"))?;
    let id = match draft.target(&state.project, sources) {
        Ok(id) => id.to_owned(),
        Err(reason) => return Err(state.reject(&ctx, reason)),
    };
    state.draft = Some(draft);
    ctx.json_parse(serialize(&id)?)
}

fn stage_version_request<'js>(
    ctx: Ctx<'js>,
    state: &mut Staging,
    can_annotate: bool,
    operation: &str,
    args: &str,
) -> rquickjs::Result<Value<'js>> {
    if !can_annotate
        || state.accepting_declarations
        || !matches!(
            state.access(),
            Some(ToolAccess::Change | ToolAccess::Destroy)
        )
    {
        return Err(state.deny(&ctx, "version review requires a direct change tool run"));
    }
    if state.version_request.is_some() || !state.edits.is_empty() {
        return Err(state.deny(&ctx, "a version request must be the only edit in a run"));
    }
    let arguments: serde_json::Value =
        serde_json::from_str(args).map_err(|_| state.reject(&ctx, "invalid history arguments"))?;
    let request: crate::VersionRequest =
        serde_json::from_value(serde_json::json!({(operation): arguments}))
            .map_err(|_| state.reject(&ctx, "invalid history arguments"))?;
    let mut history = state
        .project
        .shared_versions
        .as_deref()
        .and_then(|snapshot| serde_json::from_str(snapshot).ok())
        .ok_or_else(|| state.deny(&ctx, "version history is not shared"))?;
    let result = request
        .project(
            &mut history,
            state.project.can_copy_versions,
            state
                .declaration
                .as_ref()
                .is_some_and(|tool| tool.can == ToolAccess::Destroy),
        )
        .map_err(|error| state.refuse(&ctx, &error.to_string(), "invalid version request"))?;
    state.project.shared_versions = Some(history.to_string());
    state.version_request = Some(request);
    ctx.json_parse(serialize(&result)?)
}

// Drop the native binding frames before user code runs on the bounded QuickJS stack.
fn install_bridge<'js>(
    ctx: &Ctx<'js>,
    state: &Rc<RefCell<Staging>>,
    inspect_only: bool,
    tool_id: Option<[u8; 16]>,
) -> rquickjs::Result<Function<'js>> {
    let source_snapshot = state
        .borrow_mut()
        .project
        .shared_sources
        .take()
        .as_deref()
        .map(crate::source_reads::SourceSnapshot::decode)
        .transpose()
        .map_err(|reason| Exception::throw_type(ctx, reason))?
        .map(Rc::new);
    let can_draft =
        tool_id.is_none() && state.borrow().local_run && state.borrow().project.draft_id.is_some();
    let can_draft_device = can_draft
        && source_snapshot
            .as_ref()
            .is_some_and(|view| view.has_device_source());
    let drafts = crate::tool_draft::OPERATIONS
        .iter()
        .filter(|(op, _)| can_draft && (*op != "draft_custom_device" || can_draft_device));
    let annotation = crate::project_history::ANNOTATE_OPERATION;
    let can_annotate = tool_id.is_none() && state.borrow().project.can_annotate_versions;
    let can_copy = can_annotate && state.borrow().project.can_copy_versions;
    let direct = tool_id.is_none() && state.borrow().local_run && !can_annotate;
    let theme_offer = state
        .borrow()
        .project
        .theme_actions
        .filter(|_| direct)
        .unwrap_or_default();
    let theme_available = move |name: &str| theme_offer.offers(name);
    let can_history = direct && state.borrow().project.history_actions.is_some();
    let can_control = direct && state.borrow().project.playback_epoch.is_some();
    let can_record = direct && state.borrow().project.recorder_epoch.is_some();
    let recorder_only = state.borrow().project.recorder_only;
    let mut live_snapshot = state
        .borrow_mut()
        .project
        .shared_live
        .take()
        .map(|snapshot| serde_json::from_str::<ndms_mcp::LiveReadSnapshot>(&snapshot))
        .transpose()
        .map_err(|_| Exception::throw_type(ctx, "Invalid live engine snapshot"))?;
    if let Some(offer) = state.borrow_mut().project.midi_controller.as_mut() {
        let mappings = live_snapshot.as_ref().and_then(|view| {
            view.query("get_midi_mappings", serde_json::json!({}), |_| false)
                .ok()
        });
        offer.check_mappings(mappings.as_deref());
    }
    let (can_midi_control, can_midi_destroy, can_index_mappings, can_reload_profiles) = state
        .borrow()
        .project
        .midi_controller
        .as_ref()
        .filter(|_| direct)
        .map_or((false, false, false, false), |offer| {
            (
                true,
                offer.remove,
                offer.mapping_count.is_some(),
                offer.reload_profiles,
            )
        });
    let midi_available = move |name: &str| {
        let destructive = crate::controller::DESTROY_OPERATIONS
            .iter()
            .any(|(op, _)| *op == name);
        let indexed = matches!(name, "set_midi_mapping_range" | "remove_midi_mapping");
        can_midi_control
            && (!destructive || can_midi_destroy)
            && (!indexed || can_index_mappings)
            && (name != "reload_controller_profiles" || can_reload_profiles)
    };
    let offered = state.borrow().project.host_tools.clone();
    let host_available =
        move |name: &str| direct && offered.iter().any(|operation| operation == name);
    let stage = Function::new(ctx.clone(), {
        let state = state.clone();
        let sources = source_snapshot.clone();
        move |ctx: Ctx<'js>,
              operation: String,
              value: Value<'js>,
              check_number: Function<'js>,
              pending: rquickjs::function::Opt<Value<'js>>| {
            let theme_action = crate::theme::is_action(&operation);
            let host_request = crate::host_tools::access(&operation).is_some();
            let midi_control = crate::controller::is_control(&operation);
            let recorder_control = crate::playback::is_recorder_control(&operation);
            if recorder_only && !recorder_control {
                return Err(state
                    .borrow_mut()
                    .deny(&ctx, "only recorder controls are available during capture"));
            }
            let transport_control = crate::playback::is_transport_control(&operation);
            if !value.is_object()
                || ((midi_control
                    || transport_control
                    || recorder_control
                    || theme_action
                    || host_request)
                    && value.is_array())
            {
                return Err(state
                    .borrow_mut()
                    .reject(&ctx, "expected an arguments object"));
            }
            let session_control = SESSION_OPERATIONS
                .iter()
                .any(|(name, _)| *name == operation);
            let mosaic = crate::mosaic::is_edit(&operation);
            if operation == "set_mosaic_zone" {
                let sample: Value = value
                    .as_object()
                    .expect("object checked")
                    .get("sampleFile")
                    .map_err(|_| {
                        let _ = ctx.catch();
                        state
                            .borrow_mut()
                            .reject(&ctx, "expected plain edit arguments")
                    })?;
                if !sample.is_null()
                    && !sample.is_undefined()
                    && (state.borrow().project.sample_import.is_none() || !sample.is_string())
                {
                    return Err(state
                        .borrow_mut()
                        .deny(&ctx, "sampleFile is unavailable in scripts"));
                }
            }
            let is_draft = crate::tool_draft::OPERATIONS
                .iter()
                .any(|(name, _)| *name == operation);
            let arguments = if mosaic
                || host_request
                || theme_action
                || transport_control
                || session_control
                || is_draft
                || operation == annotation.0
                || crate::project_history::copy_operation(&operation)
                || crate::plugin_edits::OPERATIONS
                    .iter()
                    .any(|(name, _)| *name == operation)
                || crate::rhythm::is_control(&operation)
                || matches!(
                    operation.as_str(),
                    "group_devices"
                        | "ungroup_rack"
                        | "set_midi_rack_macro"
                        | "set_midi_rack_mapping"
                        | "add_midi_rack_mapping"
                        | "add_macro_mapping"
                        | "add_effect_rack_mapping"
                        | "set_mapping_range"
                        | "set_macro_curve"
                        | "set_device_sidechain"
                        | "set_device_params"
                        | "set_instrument_sidechain"
                        | "move_device_to_track"
                        | "load_mosaic_preset"
                        | "create_multisample"
                        | "import_sf2"
                        | "import_sfz"
                        | "apply_user_preset"
                        | "apply_factory_preset"
                        | "apply_factory_preset_in_place"
                ) {
                ctx.json_stringify_replacer(value, check_number)
                    .and_then(|value| value.map(|value| value.to_string()).transpose())
                    .map(Option::unwrap_or_default)
            } else {
                encoded_json(&ctx, value)
            }
            .map_err(|_| {
                let _ = ctx.catch();
                let message = if operation == "set_device_params" {
                    "invalid built-in device parameter edit"
                } else {
                    "expected plain edit arguments"
                };
                state.borrow_mut().reject(&ctx, message)
            })?;
            let _paused = state.borrow().operation();
            // Argument getters can stage edits before this bridge call finishes serialization.
            let mut state = state.borrow_mut();
            if host_request {
                if !direct
                    || state.accepting_declarations
                    || state.host_request.is_some()
                    || arguments.len() > crate::host_tools::argument_limit(&operation)
                {
                    return Err(state.deny(&ctx, "expected one direct host request"));
                }
                let Ok(mut arguments) = serde_json::from_str(&arguments) else {
                    return Err(state.reject(&ctx, "invalid host arguments"));
                };
                if ndms_mcp::McpServer::bind_script_host_arguments(&operation, &mut arguments)
                    .is_err()
                {
                    return Err(state.reject(&ctx, "invalid host arguments"));
                }
                let request = crate::host_tools::Request {
                    name: operation,
                    arguments,
                };
                if !request.permitted(&state.project.host_tools, state.access()) {
                    return Err(state.deny(&ctx, "unapproved script host operation"));
                }
                if let Some(receipt) = state.project.host_replies.get(state.answered.len()) {
                    if receipt.request != request || !request.needs_result() {
                        return Err(state.deny(&ctx, "host request differs from the approved call"));
                    }
                    let value = ctx.json_parse(serialize(&receipt.value)?)?;
                    state.answered.push(request);
                    return Ok(value);
                }
                if state.answered.len() >= crate::MAX_HOST_REQUESTS {
                    return Err(state.deny(&ctx, "host request limit reached"));
                }
                if !state.answered.is_empty() && !request.needs_result() {
                    return Err(state.deny(&ctx, "plug-in requests must run separately"));
                }
                let result = if request.needs_result() {
                    let marker = pending
                        .0
                        .ok_or_else(|| state.deny(&ctx, "missing host review"))?;
                    Err(ctx.throw(marker))
                } else {
                    Ok(Value::new_null(ctx))
                };
                state.host_request = Some(request);
                return result;
            }
            if theme_action {
                let access = state.access();
                if !theme_offer.permits(&operation, access)
                    || (state.accepting_declarations && state.declaration.is_some())
                    || state.theme_action.is_some()
                    || arguments.len() > MAX_RESPONSE
                {
                    return Err(state.deny(&ctx, "expected one permitted direct theme request"));
                }
                let Ok(mut arguments) = serde_json::from_str(&arguments) else {
                    return Err(state.reject(&ctx, "invalid theme arguments"));
                };
                if ndms_mcp::bind_script_theme_arguments(&operation, &mut arguments).is_err() {
                    return Err(state.reject(&ctx, "invalid theme arguments"));
                }
                let action = crate::theme::Action {
                    name: operation,
                    arguments,
                };
                if !action.valid() {
                    return Err(state.reject(&ctx, "invalid theme arguments"));
                }
                state.theme_action = Some(action);
                return Ok(Value::new_null(ctx));
            }
            if midi_control {
                let access = state.access();
                if can_midi_control
                    && state.allow_edits
                    && !state.accepting_declarations
                    && arguments.len() <= MAX_OPERATION_BYTES
                    && arguments.starts_with('{')
                    && let Some(action) = crate::controller::parse_control(&operation, &arguments)
                    && let Some(offer) = &state.project.midi_controller
                    && action.permitted(offer, access)
                {
                    if !action.in_bounds(offer) {
                        return Ok(Value::new_bool(ctx, false));
                    }
                    if state.midi_controller.is_some() {
                        return Err(state.deny(&ctx, "only one MIDI controller request is allowed"));
                    }
                    let result = if action.mapping_index().is_some() {
                        Value::new_bool(ctx, true)
                    } else {
                        Value::new_null(ctx)
                    };
                    state.midi_controller = Some(action);
                    return Ok(result);
                }
                return Err(state.deny(&ctx, "invalid or unapproved MIDI controller request"));
            }
            if session_control
                || transport_control
                || recorder_control
                || matches!(operation.as_str(), "undo" | "redo")
            {
                if !state.allow_edits
                    || state.accepting_declarations
                    || !matches!(
                        state.access(),
                        Some(ToolAccess::Change | ToolAccess::Destroy)
                    )
                    || state.history.is_some()
                    || state.transport_action.is_some()
                    || (!session_control
                        && !transport_control
                        && !recorder_control
                        && arguments != "{}")
                {
                    return Err(
                        state.deny(&ctx, "expected a single direct history or playback request")
                    );
                }
                if session_control || transport_control || recorder_control {
                    if !(if recorder_control {
                        can_record
                    } else {
                        can_control
                    }) {
                        return Err(state.deny(&ctx, "live controls are unavailable"));
                    }
                    let action = if recorder_control {
                        if !arguments.starts_with('{') || arguments.len() > 512 {
                            return Err(state.reject(&ctx, "invalid recorder arguments"));
                        }
                        let wire = format!("{{\"{operation}\":{arguments}}}");
                        PlaybackAction::Recorder(
                            serde_json::from_str(&wire)
                                .map_err(|_| state.reject(&ctx, "invalid recorder arguments"))?,
                        )
                    } else if session_control {
                        if arguments.len() > MAX_OPERATION_BYTES {
                            return Err(state.reject(
                                &ctx,
                                "Session playback arguments exceed their size limit",
                            ));
                        }
                        PlaybackAction::Session(
                            session_action(&operation, &arguments)
                                .map_err(|error| state.reject(&ctx, error))?,
                        )
                    } else {
                        crate::playback::transport_action(&operation, &arguments, &state.project)
                            .map_err(|error| state.reject(&ctx, error))?
                    };
                    action
                        .validate(&state.arrangement, &state.project, |_, _| true)
                        .map_err(|error| state.reject(&ctx, error))?;
                    // The script sees the captured queue. The callback still checks it after approval.
                    let pending = action.cancellation_pending(&state.project);
                    if pending != Some(false) {
                        state.transport_action = Some(action);
                    }
                    if let PlaybackAction::AuditionRhythmVoice {
                        track,
                        voice,
                        velocity,
                    } = action
                    {
                        let audition = ndms_mcp::RhythmAudition {
                            track,
                            voice,
                            velocity,
                        };
                        return format!("played {}", audition.voice_name()).into_js(&ctx);
                    }
                    return Ok(match pending {
                        Some(queued) => Value::new_bool(ctx, queued),
                        None => Value::new_null(ctx),
                    });
                }
                if !can_history {
                    return Err(state.deny(&ctx, "history controls are unavailable"));
                }
                let action = if operation == "undo" {
                    crate::HistoryAction::Undo
                } else {
                    crate::HistoryAction::Redo
                };
                state.history = Some(action);
                return Ok(Value::new_bool(
                    ctx,
                    state
                        .project
                        .history_actions
                        .as_ref()
                        .is_some_and(|steps| steps.contains(&action)),
                ));
            }
            if is_draft {
                return stage_tool_draft(
                    ctx,
                    &mut state,
                    can_draft,
                    sources.as_deref(),
                    &operation,
                    &arguments,
                );
            }
            if operation == annotation.0 || crate::project_history::copy_operation(&operation) {
                return stage_version_request(
                    ctx,
                    &mut state,
                    can_annotate,
                    &operation,
                    &arguments,
                );
            }
            let call = StagedCall {
                caller: state.caller(tool_id),
                operation,
                arguments,
            };
            stage_call(ctx, &mut state, call)
        }
    })?;
    let write_log = Function::new(ctx.clone(), {
        let state = state.clone();
        move |line: String, warning: bool| {
            let mut state = state.borrow_mut();
            // A long log loses its last lines. The run goes on, as with Nota's console.
            state.log_bytes = state.log_bytes.saturating_add(line.len());
            if state.log_bytes <= MAX_LOG_BYTES && state.log.len() < MAX_LOG_LINES {
                if warning {
                    let index = state.log.len();
                    state.warnings.push(index);
                }
                state.log.push(line);
            } else if !state.log_full {
                state.log_full = true;
                state.log.push(LOG_FULL.into());
            }
        }
    })?;
    let declare = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value.clone())?;
            let mut state = state.borrow_mut();
            if !state.accepting_declarations || state.declaration.is_some() {
                return Err(state.deny(&ctx, "only one top-level tool declaration is allowed"));
            }
            if encoded.len() > MAX_METADATA_BYTES {
                return Err(state.deny(&ctx, "tool declaration exceeds its size limit"));
            }
            if state.theme_action.is_some() {
                return Err(state.deny(&ctx, "stage the theme request inside the declared tool"));
            }
            let Ok(mut declaration) = serde_json::from_str::<ToolDeclaration>(&encoded) else {
                return Err(state.deny(&ctx, "invalid tool declaration"));
            };
            if let Err(reason) = declaration.validate(false) {
                return Err(state.deny(&ctx, reason));
            }
            if declaration.can == ToolAccess::Read {
                if state.local_run && !state.edits.is_empty() {
                    return Err(state.deny(&ctx, "edit needs change capability"));
                }
                state.allow_edits = false;
            }
            let params = value
                .into_object()
                .and_then(|item| item.get::<_, rquickjs::Object>("params").ok());
            declaration.parameter_order = params
                .into_iter()
                .flat_map(|params| params.keys::<String>())
                .filter_map(Result::ok)
                .filter(|name| declaration.params.contains_key(name))
                .collect();
            declaration.first_numeric = declaration
                .parameter_order
                .iter()
                .find(|name| {
                    declaration.params.get(*name).is_some_and(|param| {
                        matches!(
                            param.kind,
                            crate::ParameterKind::Number | crate::ParameterKind::Int
                        )
                    })
                })
                .cloned();
            state.declaration = Some(declaration);
            Ok(())
        }
    })?;
    let register = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, event: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let mut state = state.borrow_mut();
            if !state.accepting_declarations || state.listeners.len() >= MAX_LISTENERS {
                return Err(state.deny(
                    &ctx,
                    "listener registrations exceed their scope or count limit",
                ));
            }
            if encoded.len() > MAX_METADATA_BYTES {
                return Err(state.deny(&ctx, "listener options exceed their size limit"));
            }
            let Ok(mut filter) =
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&encoded)
            else {
                return Err(state.deny(&ctx, "expected listener options object"));
            };
            let on_stop = match filter.remove("onStop") {
                None => StopMode::Restore,
                Some(word) if word.as_str() == Some("restore") => StopMode::Restore,
                Some(word) if word.as_str() == Some("keep") => StopMode::Keep,
                _ => return Err(state.deny(&ctx, "invalid listener stop mode")),
            };
            let listener = ListenerSpec {
                event,
                filter,
                on_stop,
            };
            if let Err(reason) = listener.validate() {
                return Err(state.deny(&ctx, reason));
            }
            state.listeners.push(listener);
            Ok(())
        }
    })?;
    let prepare: Function = ctx.eval(include_str!("prelude.js"))?;
    let selection = {
        let state = state.borrow();
        state
            .local_run
            .then_some(state.project.session_selection)
            .flatten()
    };
    // A user tool called by the script has no sample access of its own.
    let (history_shared, samples_shared, samples_available) = {
        let state = state.borrow();
        (
            state.local_run && state.project.shared_versions.is_some(),
            tool_id.is_none() && state.samples_shared,
            tool_id.is_none() && state.sample_catalog.is_some(),
        )
    };
    let user_preset_edits = if tool_id.is_none() && state.borrow().local_run {
        let presets = live_snapshot
            .as_mut()
            .and_then(ndms_mcp::LiveReadSnapshot::take_user_preset_edits);
        let available = presets.is_some();
        state.borrow_mut().user_presets = presets;
        available
    } else {
        false
    };
    let live_reads = crate::live::READ_OPERATIONS.iter().filter(|(name, _)| {
        live_snapshot
            .as_ref()
            .is_some_and(|view| view.provides(name))
    });
    let theme_snapshot = state
        .borrow_mut()
        .project
        .shared_appearance
        .take()
        .map(|snapshot| serde_json::from_str::<ndms_mcp::ThemeReadSnapshot>(&snapshot))
        .transpose()
        .map_err(|_| Exception::throw_type(ctx, "Invalid desktop appearance snapshot"))?;
    let theme_list_available = theme_snapshot.is_some();
    let theme_file_available = theme_snapshot
        .as_ref()
        .is_some_and(ndms_mcp::ThemeReadSnapshot::has_templates);
    let source_operations = crate::source_reads::READ_OPERATIONS
        .iter()
        .filter(|(name, _)| {
            source_snapshot
                .as_ref()
                .is_some_and(|view| view.provides(name))
        });
    let sample_operations = if samples_available {
        project_samples::READ_OPERATIONS
    } else {
        &[]
    };
    let reads: Vec<_> = READ_OPERATIONS
        .iter()
        .filter(|(name, _)| history_shared || *name != "list_versions")
        .filter(|(name, _)| selection.is_some() || *name != "get_session_selection")
        .chain(
            crate::theme::READ_OPERATIONS
                .iter()
                .filter(|(name, _)| match *name {
                    "list_themes" => theme_list_available,
                    "get_theme" => theme_file_available,
                    _ => false,
                }),
        )
        .chain(
            crate::theme::RENDER_OPERATIONS
                .iter()
                .filter(|(name, _)| theme_available(name)),
        )
        .chain(
            crate::host_tools::READ_OPERATIONS
                .iter()
                .filter(|(name, _)| host_available(name)),
        )
        .chain(live_reads.clone())
        .chain(source_operations.clone())
        .chain(sample_operations)
        .chain(samples_shared.then_some(&project_samples::SIMILAR))
        .collect();
    let local_run = state.borrow().local_run;
    let local_kits = if local_run {
        crate::factory_kits::OPERATIONS
    } else {
        &[]
    };
    let instrument = crate::mosaic::import::OPERATIONS.iter().find(|(name, _)| {
        direct
            && state
                .borrow()
                .project
                .mosaic_import
                .as_ref()
                .is_some_and(|input| input.operation == *name)
    });
    let imports = if samples_shared && state.borrow().project.sample_import.is_some() {
        crate::sample_info::import::OPERATIONS
    } else {
        &[]
    };
    let multisample = direct && state.borrow().project.multisample.is_some();
    let midi_output_edit = local_run
        && !state.borrow().project.transport.playing
        && state.borrow().project.midi_roles.has_output();
    let available = move |name: &str| {
        (!matches!(name, "import_sf2" | "import_sfz")
            || instrument.is_some_and(|(op, _)| name == *op))
            && (name != crate::mosaic::import::MULTISAMPLE_OPERATION || multisample)
            && (midi_output_edit
                || !matches!(name, "set_external_midi" | "rebind_midi_output_role"))
            && (can_history || !matches!(name, "undo" | "redo"))
            && (!imports.is_empty() || name != "preview_file")
            && (can_control
                || !(crate::playback::is_transport_control(name)
                    || is_session_playback_operation(name)))
            && (can_record || !crate::playback::is_recorder_control(name))
    };
    let plugin_edits: Vec<_> = crate::plugin_edits::OPERATIONS
        .iter()
        .filter(|(name, _)| {
            local_run && tool_id.is_none() && state.borrow().plugin_catalog.enables(name)
        })
        .collect();
    let edits: Vec<_> = EDIT_OPERATIONS
        .iter()
        .filter(|(name, _)| available(name))
        .chain(SESSION_OPERATIONS.iter().filter(|_| can_control))
        .chain(
            crate::playback::RECORDER_OPERATIONS
                .iter()
                .filter(|_| can_record),
        )
        .chain(
            crate::controller::CHANGE_OPERATIONS
                .iter()
                .filter(|(name, _)| midi_available(name)),
        )
        .chain(
            crate::theme::CHANGE_OPERATIONS
                .iter()
                .filter(|(name, _)| theme_available(name)),
        )
        .chain(
            crate::host_tools::CHANGE_OPERATIONS
                .iter()
                .filter(|(name, _)| host_available(name)),
        )
        .chain(local_kits)
        .chain(local_run.then_some(&crate::mosaic::LOAD_OPERATION))
        .chain(instrument)
        .chain(imports)
        .chain(plugin_edits.iter().copied())
        .chain(user_preset_edits.then_some(&crate::factory_presets::APPLY_USER))
        .chain(can_annotate.then_some(&annotation))
        .chain(can_copy.then_some(&crate::project_history::SAVE_OPERATION))
        .chain(drafts)
        .filter(|(name, _)| !recorder_only || crate::playback::is_recorder_control(name))
        .collect();
    let catalog = state.borrow().user_tools.tools.clone();
    let user_operations: Vec<_> = catalog
        .iter()
        .map(|(name, tool)| {
            (
                name,
                tool.declaration.published_description(),
                tool.declaration.can,
            )
        })
        .collect();
    let destructive: Vec<_> = DESTROY_OPERATIONS
        .iter()
        .chain(can_copy.then_some(&crate::project_history::SWITCH_OPERATION))
        .chain(
            crate::controller::DESTROY_OPERATIONS
                .iter()
                .filter(|(name, _)| midi_available(name)),
        )
        .chain(
            crate::theme::DESTROY_OPERATIONS
                .iter()
                .filter(|(name, _)| theme_available(name)),
        )
        .chain(
            crate::host_tools::DESTROY_OPERATIONS
                .iter()
                .filter(|(name, _)| host_available(name)),
        )
        .collect();
    let operations = serialize(&(edits, reads, destructive, user_operations))?;
    let read_insert_macros = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, operation: String, args: Value<'js>| {
            let encoded = encoded_json(&ctx, args)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "rack arguments exceed their size limit",
                ));
            }
            let result =
                crate::insert_macros::read(&mut state.borrow_mut().project, &operation, &encoded)
                    .map_err(|reason| Exception::throw_type(&ctx, reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let get_instrument_macros = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>, mappings: bool| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "rack arguments exceed their size limit",
                ));
            }
            let query: crate::instrument_macros::MacroQuery = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "expected trackId"))?;
            let result = query
                .read(&state.borrow().project, mappings)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let list_rack_chain_midi_fx = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "rack arguments exceed their size limit",
                ));
            }
            let query: crate::rack::RackChainQuery = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "expected trackId and chain"))?;
            let result = query
                .list_midi(&state.borrow().project)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let get_sample_info = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, name: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "sample info arguments exceed their size limit",
                ));
            }
            let info = crate::sample_info::query(&state.borrow().project, &name, &encoded)
                .map_err(|reason| Exception::throw_type(&ctx, reason))?;
            ctx.json_parse(serialize(&info)?)
        }
    })?;
    let get_rack_layout = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, name: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "rack arguments exceed their size limit",
                ));
            }
            let view = crate::rack_reads::query(&state.borrow().project, &name, encoded.as_bytes())
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&view)?)
        }
    })?;
    let get_tracks = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>| {
            let _paused = state.borrow().operation();
            ctx.json_parse(serialize(&state.borrow().project.tracks)?)
        }
    })?;
    let get_overview_tracks = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>| {
            let _paused = state.borrow().operation();
            let state = state.borrow();
            let tracks = state
                .project
                .tracks
                .iter()
                .map(|track| track.overview(&state.arrangement))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::Unknown)?;
            ctx.json_parse(serialize(&tracks)?)
        }
    })?;
    let get_transport = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, overview: bool| {
            let _paused = state.borrow().operation();
            let state = state.borrow();
            let transport = &state.project.transport;
            let value = if overview {
                serialize(&serde_json::json!({
                    "bpm": transport.bpm,
                    "playing": transport.playing,
                    "positionBeats": transport.position_beats,
                    "masterTrackId": 0,
                    "tempoAutomated": state.project.tempo_automated,
                }))?
            } else {
                serialize(transport)?
            };
            ctx.json_parse(value)
        }
    })?;
    let get_send = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "get_send arguments exceed their size limit",
                ));
            }
            let query: SendQuery = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid get_send arguments"))?;
            Ok(state.borrow().project.send(query.track_id, query.bus))
        }
    })?;
    let get_sections = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>| {
            let _paused = state.borrow().operation();
            let sections = state
                .borrow()
                .arrangement
                .sections
                .list()
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&sections)?)
        }
    })?;
    let get_project_key = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>| {
            let _paused = state.borrow().operation();
            ctx.json_parse(serialize(&state.borrow().project.key)?)
        }
    })?;
    let get_track_flag = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>, group: bool| -> rquickjs::Result<bool> {
            let id = track_argument(&ctx, value)?;
            let _paused = state.borrow().operation();
            let state = state.borrow();
            let track = state
                .project
                .tracks
                .iter()
                .find(|t| t.id == id)
                .ok_or_else(|| Exception::throw_range(&ctx, "unknown trackId"))?;
            Ok(if group {
                track.edit_link
            } else {
                track.piano_fold
            })
        }
    })?;
    let get_track_input = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, operation: String, value: Value<'js>| {
            let id = track_argument(&ctx, value)?;
            let _paused = state.borrow().operation();
            let view = track_inputs::query(&state.borrow().project, id, &operation)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&view)?)
        }
    })?;
    let get_rhythm = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, operation: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "Rhythm query exceeds its size limit",
                ));
            }
            let args = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid Rhythm query arguments"))?;
            let mut state = state.borrow_mut();
            let result = if operation == "get_rhythm" {
                let (id, bank) = ndms_mcp::bind_script_rhythm_pattern(args)
                    .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
                state.project.rhythm_pattern(id, bank).map_err(String::from)
            } else {
                let (id, query) = ndms_mcp::ScriptRhythmControlQuery::bind(&operation, args)
                    .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
                state.project.rhythm_control_read(id, query)
            }
            .map_err(|reason| Exception::throw_range(&ctx, &reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let get_twin_pattern = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "Twin query exceeds its size limit",
                ));
            }
            let args = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid Twin query arguments"))?;
            let (id, pattern) = ndms_mcp::bind_script_twin_pattern(args)
                .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
            let result = state
                .borrow()
                .project
                .twin_pattern(id, pattern)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let get_device_parameters = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, name: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "device query exceeds its size limit",
                ));
            }
            let mut args: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&encoded)
                    .map_err(|_| Exception::throw_type(&ctx, "expected device query arguments"))?;
            let device: DeviceAddress = serde_json::from_value(
                args.remove("device").unwrap_or_default(),
            )
            .map_err(|_| Exception::throw_type(&ctx, "expected a top-level device address"))?;
            let mut state = state.borrow_mut();
            let live = state.project.transport.playing;
            let parameters = |project: &mut ProjectView| {
                project
                    .device_parameters(device)
                    .map_err(|reason| Exception::throw_range(&ctx, &reason))
            };
            let result = match name.as_str() {
                "describe_device" => {
                    let offset = device_page_argument(&ctx, args.remove("offset"), 0)?;
                    let limit = args.remove("limit");
                    if args.remove("group").is_some_and(|value| !value.is_null())
                        || !args.is_empty()
                    {
                        return Err(Exception::throw_type(
                            &ctx,
                            "only ungrouped parameters can be described",
                        ));
                    }
                    if local_run
                        && tool_id.is_none()
                        && let Some(grant) = state.plugin_catalog.automation.as_ref()
                    {
                        let limit = device_page_argument(&ctx, limit.clone(), 64)?;
                        if let Some(result) = grant.describe(&state.project, device, offset, limit)
                        {
                            let result =
                                result.map_err(|reason| Exception::throw_range(&ctx, reason))?;
                            return ctx.json_parse(serialize(&result)?);
                        }
                    }
                    parameters(&mut state.project)?
                        .describe(offset, device_page_argument(&ctx, limit, 256)?)
                        .map_err(|reason| Exception::throw_range(&ctx, &reason))?
                }
                "get_device_state" => {
                    let raw = args
                        .remove("raw")
                        .filter(|value| !value.is_null())
                        .map_or(Some(false), |value| value.as_bool())
                        .ok_or_else(|| Exception::throw_type(&ctx, "raw must be a boolean"))?;
                    let text = args.remove("text").filter(|value| !value.is_null());
                    let options = args.remove("options").filter(|value| !value.is_null());
                    if text.is_some_and(|value| !value.as_array().is_some_and(Vec::is_empty))
                        || options.is_some_and(|value| {
                            !value.as_object().is_some_and(serde_json::Map::is_empty)
                        })
                        || !args.is_empty()
                    {
                        return Err(Exception::throw_type(
                            &ctx,
                            "device text and profile options are unavailable",
                        ));
                    }
                    parameters(&mut state.project)?.state(raw, live)
                }
                _ => {
                    return Err(Exception::throw_type(
                        &ctx,
                        "unknown device parameter query",
                    ));
                }
            };
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let get_device_list = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>, midi: bool| {
            let track_id = track_argument(&ctx, value)?;
            let _paused = state.borrow().operation();
            let devices = state
                .borrow()
                .project
                .list_devices(track_id, midi)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&devices)?)
        }
    })?;
    let get_clip_data = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>, controllers: bool| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            let (invalid, too_large) = if controllers {
                (
                    "invalid get_clip_controllers arguments",
                    "get_clip_controllers arguments exceed their size limit",
                )
            } else {
                (
                    "invalid get_clip_notes arguments",
                    "get_clip_notes arguments exceed their size limit",
                )
            };
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(&ctx, too_large));
            }
            let state = state.borrow();
            let error = |reason| Exception::throw_range(&ctx, reason);
            let data = if controllers {
                let query: ClipQuery = serde_json::from_str(&encoded)
                    .map_err(|_| Exception::throw_type(&ctx, invalid))?;
                let index = usize::try_from(query.clip_index).unwrap_or(usize::MAX);
                serialize(
                    &state
                        .arrangement
                        .controllers(query.track_id, index)
                        .map_err(error)?,
                )?
            } else {
                let query: ClipQuery = serde_json::from_str(&encoded)
                    .map_err(|_| Exception::throw_type(&ctx, invalid))?;
                let index = usize::try_from(query.clip_index).unwrap_or(usize::MAX);
                serialize(
                    &state
                        .arrangement
                        .notes(query.track_id, index)
                        .map_err(error)?,
                )?
            };
            ctx.json_parse(data)
        }
    })?;
    let get_session = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>| {
            let _paused = state.borrow().operation();
            let state = state.borrow();
            let view = state
                .arrangement
                .session_snapshot()
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&view)?)
        }
    })?;
    let get_session_notes = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "get_session_notes arguments exceed their size limit",
                ));
            }
            let query: SessionNoteQuery = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid get_session_notes arguments"))?;
            let state = state.borrow();
            let notes = state
                .arrangement
                .session_notes(query.track_id, query.scene)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&notes)?)
        }
    })?;
    let get_automation = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>, points: bool| {
            let (id, index) = if points {
                let encoded = encoded_json(&ctx, value)?;
                let _paused = state.borrow().operation();
                if encoded.len() > MAX_OPERATION_BYTES {
                    return Err(Exception::throw_range(
                        &ctx,
                        "automation read arguments exceed their size limit",
                    ));
                }
                let query: AutomationQuery = serde_json::from_str(&encoded).map_err(|_| {
                    Exception::throw_type(&ctx, "invalid get_automation_points arguments")
                })?;
                (query.track_id, Some(query.lane_index))
            } else {
                (track_argument(&ctx, value)?, None)
            };
            let _paused = state.borrow().operation();
            let state = state.borrow();
            let value = state
                .project
                .automation
                .query(&state.project, id, index)
                .map_err(|reason| Exception::throw_range(&ctx, reason))?;
            ctx.json_parse(serialize(&value)?)
        }
    })?;
    let get_sidechain = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, operation: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "sidechain read arguments are too large",
                ));
            }
            let args = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid sidechain read arguments"))?;
            let result =
                crate::sidechains::Sidechains::query(&state.borrow().project, &operation, args)
                    .map_err(|reason| Exception::throw_type(&ctx, reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let live_names: Vec<_> = live_reads.map(|(name, _)| *name).collect();
    let source_tool_names: Vec<_> = source_operations.map(|(name, _)| *name).collect();
    let selected_instrument = source_snapshot
        .as_ref()
        .is_some_and(|s| s.shares_instrument());
    let tool_state = state.clone();
    let definition = Function::new(ctx.clone(), move |ctx: Ctx<'js>, name: String| {
        let _paused = tool_state.borrow().operation();
        if let Some(tool) = catalog.get(&name) {
            tool_state.borrow_mut().user_tools.record_use(tool);
            return ctx.json_parse(serialize(&serde_json::json!({
                "description": tool.declaration.published_description(),
                "inputSchema": tool.declaration.input_schema(),
            }))?);
        }
        if (crate::host_tools::access(&name).is_some() && !host_available(&name))
            || !available(&name)
            || (crate::controller::is_control(&name) && !midi_available(&name))
            || (crate::theme::is_action(&name) && !theme_available(&name))
            || (!user_preset_edits && name == crate::factory_presets::APPLY_USER.0)
            || (crate::plugin_edits::OPERATIONS
                .iter()
                .any(|(operation, _)| *operation == name)
                && !plugin_edits.iter().any(|(operation, _)| *operation == name))
            || (!local_run && name == crate::mosaic::LOAD_OPERATION.0)
            || (!can_annotate && name == annotation.0)
            || (!can_copy && crate::project_history::copy_operation(&name))
            || (!can_draft_device && name == "draft_custom_device")
            || (!can_draft
                && crate::tool_draft::OPERATIONS
                    .iter()
                    .any(|(op, _)| *op == name))
            || (!history_shared && name == "list_versions")
            || (selection.is_none() && name == "get_session_selection")
            || (crate::live::READ_OPERATIONS
                .iter()
                .any(|(id, _)| *id == name)
                && !live_names.contains(&name.as_str()))
            || (!theme_list_available && name == "list_themes")
            || (!theme_file_available && name == "get_theme")
            || (crate::source_reads::READ_OPERATIONS
                .iter()
                .any(|(operation, _)| *operation == name)
                && !source_tool_names.contains(&name.as_str()))
            || (!samples_available && project_samples::description(&name).is_some())
            || (imports.is_empty()
                && crate::sample_info::import::OPERATIONS
                    .iter()
                    .any(|(operation, _)| *operation == name))
            || (local_kits.is_empty()
                && crate::factory_kits::OPERATIONS
                    .iter()
                    .any(|(operation, _)| *operation == name))
        {
            return Err(Exception::throw_range(&ctx, "unknown script operation"));
        }
        let catalog = ndms_mcp::Toolsets::default();
        let is_library_operation =
            project_samples::description(&name).is_some() || name == project_samples::SIMILAR.0;
        let mut tool = if samples_shared && is_library_operation {
            catalog.definition(&name)
        } else {
            script_definition(&catalog, &name)
        }
        .ok_or_else(|| Exception::throw_range(&ctx, "unknown script operation"))?;
        if name == "get_plugin_state" && selected_instrument {
            tool["description"] = "Read the project-saved base64 state of the selected instrument shared for this local run.".into();
            let index = &mut tool["inputSchema"]["properties"]["deviceIndex"];
            index["minimum"] = (-1).into();
            index["maximum"] = (-1).into();
            index["description"] = "Use -1 for the shared instrument on this track.".into();
        }
        if name == "create_midi_output_role" && !midi_output_edit {
            tool["description"] =
                "Create an unbound project MIDI output role and return its id.".into();
            if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
                properties.remove("outputUid");
            }
        }
        ctx.json_parse(serialize(&tool)?)
    })?;
    let reference = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, name: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            let sample_catalog = samples_available
                .then(|| state.borrow().sample_catalog.clone())
                .flatten();
            if let Some(catalog) = &sample_catalog
                && (project_samples::description(&name).is_some()
                    || (samples_shared && name == project_samples::SIMILAR.0))
            {
                let result = project_samples::query(catalog, &name, &encoded)
                    .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
                return ctx.json_parse(serialize(&result)?);
            }
            // Internal reference calls also carry theme JSON or DSP source.
            // A tool's external invocation arguments retain their smaller wire limit.
            if encoded.len() > MAX_RESPONSE {
                return Err(Exception::throw_range(
                    &ctx,
                    "reference arguments too large",
                ));
            }
            let args = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "invalid reference arguments"))?;
            if let Some(view) = live_snapshot.as_ref().filter(|v| v.provides(&name)) {
                let result = view
                    .query(&name, args, |id| {
                        state.borrow().project.tracks.iter().any(|t| t.id == id)
                    })
                    .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
                return ctx.json_parse(serialize(&result)?);
            }
            if matches!(name.as_str(), "list_themes" | "get_theme") {
                let snapshot = theme_snapshot.as_ref().ok_or(Error::Unknown)?;
                let result = snapshot
                    .query(&name, args)
                    .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
                return ctx.json_parse(serialize(result)?);
            }
            if let Some(view) = source_snapshot.as_ref().filter(|view| view.provides(&name)) {
                let result = view
                    .query(&name, args, &state.borrow().project)
                    .map_err(|reason| Exception::throw_type(&ctx, reason))?;
                return ctx.json_parse(serialize(&result)?);
            }
            if history_shared && name == "list_versions" {
                let state = state.borrow();
                let versions = state
                    .project
                    .shared_versions
                    .as_deref()
                    .ok_or(Error::Unknown)?;
                return ctx.json_parse(versions);
            }
            if matches!(name.as_str(), "get_external_midi" | "get_midi_routes") {
                if encoded.len() > MAX_OPERATION_BYTES {
                    return Err(Exception::throw_range(
                        &ctx,
                        "MIDI route query exceeds its size limit",
                    ));
                }
                let result = crate::midi_routes::query(&state.borrow().project, &name, args)
                    .map_err(|reason| Exception::throw_type(&ctx, reason))?;
                return ctx.json_parse(serialize(&result)?);
            }
            if name == "get_session_selection" {
                use crate::ScriptSessionSelection::{None, Scene, Slot};
                let selection = selection.ok_or(Error::Unknown)?;
                let result = match selection {
                    None => serde_json::json!({"kind":"none","track":null,"scene":null}),
                    Scene(scene) => serde_json::json!({"kind":"scene","track":null,"scene":scene}),
                    Slot { track, scene } => {
                        serde_json::json!({"kind":"slot","track":track,"scene":scene})
                    }
                };
                return ctx.json_parse(serialize(&result)?);
            }
            if name == "list_midi_output_roles" {
                let state = state.borrow();
                let roles = state
                    .project
                    .midi_roles
                    .list(&state.project.tracks)
                    .map_err(|reason| Exception::throw_type(&ctx, reason))?;
                return ctx.json_parse(serialize(&roles)?);
            }
            if name == "list_drum_kits" {
                if !matches!(&args, serde_json::Value::Object(fields) if fields.is_empty()) {
                    return Err(Exception::throw_type(
                        &ctx,
                        "expected empty drum kit arguments",
                    ));
                }
                return ctx.json_parse(serialize(&state.borrow().project.factory_drum_kits)?);
            }
            let result = ndms_mcp::Toolsets::default()
                .bundled_reference(&name, args)
                .map_err(|reason| Exception::throw_type(&ctx, &reason))?;
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    let commands = Object::new(ctx.clone())?;
    commands.set("reference", reference)?;
    commands.set("historyShared", history_shared)?;
    commands.set("definition", definition)?;
    commands.set("stage", stage)?;
    if !state.borrow().user_tools.tools.is_empty() {
        let tool_state = state.clone();
        commands.set(
            "useUserToolCatalog",
            Function::new(ctx.clone(), move || {
                tool_state.borrow_mut().user_tools.used = None;
            })?,
        )?;
        let state = state.clone();
        commands.set(
            "callUserTool",
            Function::new(ctx.clone(), move |ctx, name, value, check_number| {
                user_tools::invoke(ctx, &state, tool_id, name, value, check_number)
            })?,
        )?;
    }
    commands.set("getTracks", get_tracks)?;
    commands.set("getInstrumentMacros", get_instrument_macros)?;
    commands.set("listRackChainMidiFx", list_rack_chain_midi_fx)?;
    commands.set("getRackLayout", get_rack_layout)?;
    commands.set("getSampleInfo", get_sample_info)?;
    commands.set("readInsertMacros", read_insert_macros)?;
    commands.set("getAutomation", get_automation)?;
    commands.set("getTransport", get_transport)?;
    commands.set("getSend", get_send)?;
    commands.set("getOverviewTracks", get_overview_tracks)?;
    commands.set("getClipData", get_clip_data)?;
    commands.set("getProjectKey", get_project_key)?;
    commands.set("getSections", get_sections)?;
    commands.set("getTrackFlag", get_track_flag)?;
    commands.set("getTrackInput", get_track_input)?;
    commands.set("getSidechain", get_sidechain)?;
    let get_preset_state = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let _paused = state.borrow().operation();
            if encoded.len() > MAX_OPERATION_BYTES {
                return Err(Exception::throw_range(
                    &ctx,
                    "preset arguments exceed their size limit",
                ));
            }
            let query: crate::factory_presets::PresetQuery = serde_json::from_str(&encoded)
                .map_err(|_| Exception::throw_type(&ctx, "expected trackId and deviceIndex"))?;
            let result = query.read(&mut state.borrow_mut().project);
            ctx.json_parse(serialize(&result)?)
        }
    })?;
    commands.set("getPresetState", get_preset_state)?;
    commands.set("getDeviceList", get_device_list)?;
    commands.set("getDeviceParameters", get_device_parameters)?;
    commands.set("getTwinPattern", get_twin_pattern)?;
    commands.set("getRhythm", get_rhythm)?;
    commands.set("getSession", get_session)?;
    commands.set("getSessionNotes", get_session_notes)?;
    prepare.call((
        commands,
        write_log,
        declare,
        register,
        ctx.json_parse(operations)?,
        inspect_only,
    ))
}

fn is_session_playback_operation(name: &str) -> bool {
    SESSION_OPERATIONS
        .iter()
        .any(|(operation, _)| *operation == name)
}

fn script_definition(catalog: &ndms_mcp::Toolsets, name: &str) -> Option<serde_json::Value> {
    if name == "arrangement_clip_to_session" {
        let mut tool = catalog.definition(name)?;
        tool["description"] =
            "Copy an arrangement clip into an empty Session slot. An occupied slot rejects the edit."
                .into();
        tool["annotations"]["destructiveHint"] = false.into();
        return Some(tool);
    }
    if crate::tool_draft::OPERATIONS
        .iter()
        .any(|(op, _)| *op == name)
    {
        let mut tool = catalog.definition(name)?;
        if name == "draft_custom_device" {
            tool["description"] = "Propose a DSP script or device patch for the Custom audio effect shared for this run. The device editor validates it for owner review after this standalone run. The running effect stays unchanged.".into();
            return Some(tool);
        }
        tool["description"] = if name == "draft_user_tool" {
            "Propose JavaScript for owner review. Returns a reserved UUID. The desktop checks syntax without running the source after this local run succeeds. A draft must be the only edit."
        } else {
            "Propose a Nota v1 tool patch as JSON text for owner review. Returns a reserved UUID. The desktop validates the patch after this local run succeeds. A draft must be the only edit."
        }.into();
        tool["inputSchema"]["properties"]["id"]["description"] =
            "Omit for a new item. Only the matching tool shared for this run may be revised."
                .into();
        return Some(tool);
    }
    if crate::project_history::copy_operation(name) {
        let mut tool = catalog.definition(name)?;
        tool["description"] = format!(
            "{} Requires a dedicated version review. Returns null until the owner chooses a fresh copy.",
            tool["description"].as_str()?,
        ).into();
        return Some(tool);
    }
    if name == crate::project_history::ANNOTATE_OPERATION.0 {
        return catalog.definition(name);
    }
    if let Some(description) = project_samples::description(name) {
        let mut tool = catalog.definition(name)?;
        tool["description"] = description.into();
        return Some(tool);
    }
    if crate::sample_info::import::OPERATIONS
        .iter()
        .any(|(operation, _)| *operation == name)
    {
        let mut tool = catalog.definition(name)?;
        tool["description"] = if name == "load_device_file" {
            "Load the sample approved for this local run as the built-in Chamber's impulse response. Use the opaque path from search_samples. Selects the user impulse response and returns true on success."
        } else if name == "load_rhythm_voice_sample" {
            "Load the approved sample from search_samples into a Rhythm voice (clamped to 0–7), resetting the sample region and tuning. Returns true."
        } else if name == "load_chain_sample" {
            "Load the approved sample from search_samples into a rack Sampler. The root defaults to MIDI note 60. Returns true."
        } else if name == "add_session_audio_file" {
            "Load the sample approved for this local run into a vacant Session audio slot using the opaque path from search_samples. The loop length uses the tempo at dispatch. Returns true on success."
        } else {
            "Load the single sample reference approved for this run. Use the opaque path returned by search_samples. Adding a track returns its ID; loading an instrument returns true."
        }.into();
        return Some(tool);
    }
    if crate::factory_kits::OPERATIONS
        .iter()
        .any(|(operation, _)| *operation == name)
    {
        let mut tool = catalog.definition(name)?;
        tool["description"] = if name == "load_drum_kit" {
            "Replace the sounds of a Drum Rack or Rhythm with a bundled factory kit in an approved local change tool. Keeps Rhythm patterns. Returns the track ID, loaded pad or voice count, and warning."
        } else {
            "Add an instrument track from a bundled factory kit in an approved local change tool. Returns its track ID, loaded pad or voice count, and warning."
        }.into();
        return Some(tool);
    }
    if name == crate::mosaic::import::MULTISAMPLE_OPERATION {
        let mut tool = catalog.definition(name)?;
        tool["description"] = "Map the published sample collection selected for this direct local run. Preview by default. Return the proposal from the script to inspect it in Scripts. To install a mapped instrument once, set dryRun to false and confirm the whole run.".into();
        tool["inputSchema"]["properties"]["folder"]["description"] =
            "Only published-samples is accepted.".into();
        return Some(tool);
    }
    if matches!(name, "import_sf2" | "import_sfz") {
        let mut tool = catalog.definition(name)?;
        tool["description"] = "Import the owner's selected Mosaic instrument once. Use ndms-mosaic:selection as path and omit preset or controllers to use the owner's choice. Returns trackId and counts. The owner confirms the whole run before it changes the project.".into();
        let fields = &mut tool["inputSchema"]["properties"];
        fields["path"]["description"] = "Only ndms-mosaic:selection is accepted.".into();
        let option = if name == "import_sf2" {
            "preset"
        } else {
            "controllers"
        };
        fields[option]["description"] = "If supplied, must match the owner's selection.".into();
        return Some(tool);
    }
    if name == crate::mosaic::LOAD_OPERATION.0 {
        let mut tool = catalog.definition(name)?;
        tool["description"] = "Load a bundled Mosaic factory preset by name in an approved local change tool. A missing or non-Mosaic top-level target creates a Mosaic track. A chain must already contain Mosaic. Returns the track ID, or -1 if the name or chain does not match.".into();
        tool["inputSchema"]["properties"]["folder"]["description"] =
            "Factory names are matched without using this argument.".into();
        return Some(tool);
    }
    if crate::theme::is_action(name) {
        let mut tool = catalog.definition(name)?;
        let detail = match name {
            "save_theme" => {
                " Requires a declared destroy tool and permission to save to a new theme file. Overwrite is unavailable."
            }
            "preview_theme" => {
                " The owner sees the requested supported views in the script panel. No image is returned to JavaScript."
            }
            _ => "",
        };
        tool["description"] = format!(
            "{}{} Stages one local request for explicit owner confirmation. Returns null while awaiting approval.",
            tool["description"].as_str()?.replace("offscreen PNGs", "offscreen views"), detail,
        ).into();
        return Some(tool);
    }
    if crate::controller::is_control(name) {
        let mut tool = catalog.definition(name)?;
        let description = match name {
            "remove_midi_mapping" => {
                "Remove one learned mapping by its index in get_midi_mappings. Requires a direct destroy tool and separate owner permission."
            }
            "set_midi_mapping_range" => {
                "Set normalized endpoints and inversion for a learned mapping by its index in get_midi_mappings."
            }
            "reload_controller_profiles" => {
                "Re-read the profile files selected by the owner and re-match connected controllers. Requires separate reload permission."
            }
            "clear_midi_activity" => "Clear recent activity for the owner-selected MIDI input.",
            "set_midi_learn" => {
                "Arm or disarm MIDI Learn for the owner-selected input. The owner selects the target in the MIDI monitor."
            }
            "set_controller" => {
                "Choose auto, none or a loaded profile ID and optionally change monitoring or pickup for the owner-selected MIDI input. Omitted settings stay unchanged."
            }
            "step_controller_device" => {
                "Move the controller focus to the next (1) or previous (-1) device on the selected track. If supplied, portUid must match the owner-selected input."
            }
            "set_midi_device_enabled" => {
                "Resume or pause monitoring the already connected, owner-selected input. Use the approved UID from list_midi_devices."
            }
            _ => {
                "Remove learned mappings for the owner-selected input. Requires a direct destroy tool and separate owner permission."
            }
        };
        let result = match name {
            "remove_midi_mapping" | "set_midi_mapping_range" => {
                "Only rows marked selectedInput in get_midi_mappings are editable. Returns false for a missing index or a simulated input, and true for a staged change."
            }
            "set_controller" | "reload_controller_profiles" | "step_controller_device" => {
                "Returns null while pending. With input read permission the console shows the confirmed state."
            }
            _ => "Returns null.",
        };
        tool["description"] = format!("{description} Requires owner confirmation. {result}").into();
        return Some(tool);
    }
    if crate::host_tools::access(name).is_some() {
        let mut tool = catalog.definition(name)?;
        tool["description"] = format!(
            "{} Each local request needs separate confirmation. Confirmed values are available on the original script snapshot.",
            tool["description"].as_str()?,
        ).into();
        return Some(tool);
    }
    if crate::playback::is_recorder_control(name) {
        let mut tool = catalog.definition(name)?;
        tool["description"] = format!(
            "{} Stages one local request for explicit owner confirmation and returns null while awaiting approval.",
            tool["description"].as_str()?,
        ).into();
        return Some(tool);
    }
    if is_session_playback_operation(name) {
        let mut tool = catalog.definition(name)?;
        let description = match name {
            "cancel_scene_launch" => {
                "Cancel the queued launch for a scene without stopping its playing clips."
            }
            "cancel_slot_launch" => {
                "Cancel a queued slot launch on the track or its group descendants for the specified scene."
            }
            "launch_slot" => "Stage a Session slot launch with a velocity clamped to 0–1.",
            "back_to_arrangement" => {
                "Stage a return to Arrangement playback for one playable track or for all tracks when trackId is omitted or null."
            }
            _ => tool["description"].as_str().unwrap_or_default(),
        };
        let result = if matches!(name, "cancel_scene_launch" | "cancel_slot_launch") {
            "Returns false when no matching launch was queued at capture, or true when staged for confirmation."
        } else {
            "Returns null."
        };
        tool["description"] =
            format!("{description} Requires a direct change tool and owner confirmation. {result}")
                .into();
        return Some(tool);
    }
    crate::wire::operation_fields(name)?;
    let mut tool = catalog.definition(name)?;
    if let Some(limit) = batch_limit(name) {
        tool["inputSchema"]["properties"][limit.field]["maxItems"] = limit.items.into();
    }
    if name == "run_device_action" {
        let fields = &mut tool["inputSchema"]["properties"];
        let device = &mut fields["device"]["properties"];
        device["rack"] = serde_json::json!({"type":"null","default":null});
        device["chain"] = serde_json::json!({
            "type":"string", "pattern":r"^\s*(?:[aA][uU][dD][iI][oO]|[mM][iI][dD][iI])\s*$",
            "examples":["audio","midi"]
        });
        fields["action"] = serde_json::json!({"type":["string","null"],"pattern":"^[rR][eE][sS][tT][aA][rR][tT]$"});
        tool["description"] = "Stage one numbered command on an enabled built-in audio insert, or action restart on an Arp feeding a built-in instrument. Requires a direct change tool and owner confirmation. Level matching, rack contents and external instruments are unavailable. Returns null before the audio graph responds.".into();
    }
    if name == "audition_rhythm_voice" {
        tool["description"] = "Request a one-shot preview of a Rhythm voice by name or index (0–7) at velocity 0–1. Requires a direct change tool, active output and owner confirmation. The script receives no audio data.".into();
    }
    if name == "get_plugin_state" {
        tool["description"] = "Read the project-saved base64 state of the selected top-level audio insert shared for this local run.".into();
        let index = &mut tool["inputSchema"]["properties"]["deviceIndex"];
        index["minimum"] = 0.into();
        index["description"] =
            "Zero-based slot of the shared audio insert on the specified track.".into();
    }
    if name == "get_session" {
        tool["description"] =
            "Read the Session grid: the scenes, every slot with a clip or a take and its state (filled, queued, playing, recording or record pending), and the scene and loop position that each track plays. States and positions are those of the start of the run."
                .into();
    }
    if name == "capture_scene" {
        tool["description"] = "Insert a scene at the given row containing the clips active when the desktop supplied its Session playback snapshot. Returns the new row, or -1 for an invalid row. Requires a local change tool and a current Session snapshot.".into();
    }
    if name == "get_session_selection" {
        tool["description"] = "Read the desktop Session selection captured when this local script started. Returns a slot, scene or no selection.".into();
    }
    if name == "consolidate_clips" {
        tool["description"] =
            "Consolidate the MIDI and audio clips of each track within a beat range into one clip per track. Keep the parts outside it. Audio tracks need a local tool run, which renders the new recording."
                .into();
    }
    if name == "get_rhythm" {
        tool["description"] =
            "Read the selected voice and saved pattern rows for a Rhythm bank.".into();
    }
    if name == "set_rhythm_voice_source" {
        tool["description"] =
            "Switch a saved Rhythm voice between its built-in synth and its loaded sample.".into();
        tool["inputSchema"]["properties"]["source"]["enum"] =
            serde_json::json!(["synth", "sample"]);
    }
    if name == "list_mosaic_presets" {
        tool["description"] = "List the bundled Mosaic factory presets.".into();
    }
    if name == "set_mosaic_zone" {
        tool["description"] =
            "Edit or remove an existing native Mosaic zone. Returns its program summary. Sample assignment is unavailable in scripts.".into();
        tool["inputSchema"]["properties"]["sampleFile"] = serde_json::json!({
            "type": "null",
            "description": "Sample assignment is unavailable in scripts. Omit this field or pass null."
        });
    }
    match name {
        "get_external_midi" => {
            tool["description"] = "Read an External MIDI track's saved project role, channel and configuration status. Port identifiers, port names and live status are unavailable.".into();
        }
        "get_midi_routes" => {
            tool["description"] = "Read saved MIDI routes. Filter by all, track:<id> or role:<id>. Port identifiers, port names and live status are unavailable.".into();
        }
        "set_external_midi_role" => {
            tool["description"] = "Assign an unbound project MIDI output role to an External MIDI track and keep its channel. Stopped local tool runs only.".into();
        }
        "list_midi_output_roles" => {
            tool["description"] = "Read saved MIDI output roles, configured or unbound status, and follower track names.".into();
        }
        "create_midi_output_role" => {
            tool["description"] = "Create a project MIDI output role and return its id. Optionally bind it to the selected output from list_midi_outputs while stopped.".into();
        }
        "rename_midi_output_role" => {
            tool["description"] = "Rename a project MIDI output role by id or name.".into();
        }
        "delete_midi_output_role" => {
            tool["description"] = "Delete an unused project MIDI output role by id or name.".into();
        }
        _ => {}
    }
    track_inputs::describe(name, &mut tool);
    Some(tool)
}

fn execute<'js>(
    ctx: &Ctx<'js>,
    request: Request,
    state: &Rc<RefCell<Staging>>,
    loaded: &mut Option<Persistent<Function<'static>>>,
    budget: &ExecutionBudget,
) -> rquickjs::Result<serde_json::Value> {
    {
        let mut state = state.borrow_mut();
        state.plugin_catalog =
            crate::plugin_edits::Catalog::decode(request.project.shared_live.as_deref())
                .map_err(|reason| Exception::throw_type(ctx, reason))?;
        state.arrangement = request.arrangement;
        state.project = request.project;
        let Staging {
            plugin_catalog,
            project,
            ..
        } = &mut *state;
        plugin_catalog.mark_rack_plugins(project);
        state.new_track_ids = request.new_track_ids.map(Vec::into_iter);
        state.sample_catalog = sample_catalog(ctx, &mut state)?;
    }
    let finish = if let Some(finish) = loaded {
        finish.clone().restore(ctx)?
    } else {
        let finish = install_bridge(ctx, state, matches!(request.mode, RunMode::Inspect), None)?;
        budget.restart();
        let mut options = EvalOptions::default();
        options.filename = Some(syntax::SOURCE_FILE.into());
        let _: Value = ctx.eval_with_options(strip_export(&request.source).as_ref(), options)?;
        if state.borrow().listener {
            // The handler gets its own budget (Nota ScriptHost.Listeners.cs 153 and 253).
            if let Some(reason) = budget.failure() {
                return Err(state.borrow_mut().deny(ctx, reason));
            }
            *loaded = Some(Persistent::save(ctx, finish.clone()));
        }
        finish
    };
    let given = request.arguments.as_object().ok_or(Error::Unknown)?;
    let handlers = {
        let mut state = state.borrow_mut();
        state.accepting_declarations = false;
        match request.mode {
            RunMode::CheckSyntax => unreachable!("syntax check never reaches the evaluator"),
            RunMode::Inspect => return Ok(serde_json::Value::Null),
            RunMode::Published { expected } => {
                if expected.can == ToolAccess::Destroy
                    || state.declaration.as_ref() != Some(&expected)
                {
                    return Err(state.deny(ctx, "published tool declaration or capability changed"));
                }
                state.allow_edits = expected.can == ToolAccess::Change;
                None
            }
            RunMode::Run => None,
            RunMode::Event { event, target } => {
                if let Some((index, expected)) = &target
                    && (state.listeners.get(*index) != Some(expected)
                        || !expected.matches(&event, given))
                {
                    return Err(state.deny(ctx, "listener changed since inspection"));
                }
                let matching: Vec<_> = state
                    .listeners
                    .iter()
                    .enumerate()
                    .filter(|(index, listener)| match &target {
                        Some((slot, _)) => slot == index,
                        None => listener.matches(&event, given),
                    })
                    .map(|(index, listener)| (index, listener.on_stop))
                    .collect();
                if matching
                    .first()
                    .is_some_and(|(_, first)| matching.iter().any(|(_, mode)| mode != first))
                {
                    return Err(
                        state.deny(ctx, "listeners for this event have conflicting stop modes")
                    );
                }
                state.stop_mode = matching.first().map(|(_, mode)| *mode);
                state.allow_edits = !state
                    .declaration
                    .as_ref()
                    .is_some_and(|tool| tool.can == ToolAccess::Read);
                Some(
                    matching
                        .into_iter()
                        .map(|(index, _)| index)
                        .collect::<Vec<_>>(),
                )
            }
        }
    };
    let arguments = {
        let mut state = state.borrow_mut();
        if handlers.is_none()
            && let Some(declaration) = &state.declaration
            && !declaration.params.is_empty()
            && let Err(reason) = declaration.validate_arguments(given)
        {
            return Err(state.deny(ctx, reason));
        }
        let mut arguments = serde_json::Map::new();
        if handlers.is_none()
            && let Some(declaration) = &state.declaration
        {
            for (key, parameter) in &declaration.params {
                if let Some(default) = &parameter.default {
                    arguments.insert(key.clone(), default.clone());
                }
            }
        }
        arguments.extend(given.clone());
        serialize(&arguments)?
    };
    if handlers.is_some() {
        budget.restart();
    }
    let value: Value = finish.call((ctx.json_parse(arguments)?, handlers))?;
    result_json(ctx, value)
}

/// The samples this run may read. A listening script gets the current ones with each event.
fn sample_catalog(
    ctx: &Ctx<'_>,
    state: &mut Staging,
) -> rquickjs::Result<Option<Rc<ndms_mcp::ApprovedSampleCatalog>>> {
    let snapshot = state.project.shared_samples.take();
    state.samples_shared = snapshot.is_some();
    Ok(if let Some(snapshot) = &snapshot {
        Some(
            ndms_mcp::ApprovedSampleCatalog::decode_script_snapshot(snapshot)
                .map_err(|reason| Exception::throw_type(ctx, reason))?,
        )
    } else {
        state
            .local_run
            .then(|| project_samples::capture(&state.project))
            .transpose()
            .map_err(|_| Exception::throw_type(ctx, "Invalid project sample metadata"))?
    }
    .map(Rc::new))
}

fn result_json<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<serde_json::Value> {
    if value.is_promise() {
        return Err(Exception::throw_type(
            ctx,
            "async tool results are unsupported",
        ));
    }
    let Some(encoded) = ctx.json_stringify(value)? else {
        return Ok(serde_json::Value::Null);
    };
    let result = encoded.to_string()?;
    if result.len() > MAX_RESULT_BYTES {
        return Err(Exception::throw_range(ctx, "result size limit reached"));
    }
    serde_json::from_str(&result)
        .map_err(|_| Exception::throw_type(ctx, "expected plain JSON result"))
}

fn encoded_json<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<String> {
    ctx.json_stringify(value)?
        .map(|value| value.to_string())
        .transpose()
        .map(Option::unwrap_or_default)
}

fn serialize(value: &(impl serde::Serialize + ?Sized)) -> rquickjs::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::Unknown)
}

fn strip_export(source: &str) -> std::borrow::Cow<'_, str> {
    let mut body = source.trim_start();
    loop {
        if let Some(comment) = body.strip_prefix("//") {
            body = comment
                .split_once(['\r', '\n', '\u{2028}', '\u{2029}'])
                .map_or("", |(_, body)| body)
                .trim_start();
        } else if let Some(comment) = body.strip_prefix("/*") {
            body = comment
                .split_once("*/")
                .map_or("", |(_, body)| body)
                .trim_start();
        } else {
            break;
        }
    }
    let Some(default) = body
        .strip_prefix("export")
        .filter(|tail| tail.starts_with(char::is_whitespace))
    else {
        return source.into();
    };
    let Some(expression) = default
        .trim_start()
        .strip_prefix("default")
        .filter(|tail| tail.starts_with(char::is_whitespace))
    else {
        return source.into();
    };
    let prefix = source.len() - body.len();
    let end = source.len() - expression.len();
    let mut stripped = source[..prefix].to_owned();
    stripped.extend(
        source[prefix..end]
            .chars()
            .map(|ch| if ch.is_whitespace() { ch } else { ' ' }),
    );
    stripped.push_str(expression);
    stripped.into()
}

#[test]
fn registered_argument_names_match_their_published_contracts() {
    use std::collections::BTreeSet;
    let catalog = ndms_mcp::Toolsets::default();
    let mut registered = BTreeSet::new();
    let mut blocks = crate::tool_patch_block_kinds()
        .filter(|kind| kind.starts_with("op."))
        .collect::<BTreeSet<_>>();
    for &(name, fields) in EDIT_OPERATIONS
        .iter()
        .chain(SESSION_OPERATIONS)
        .chain(crate::playback::RECORDER_OPERATIONS)
        .chain(crate::tool_draft::OPERATIONS)
        .chain(crate::mosaic::import::OPERATIONS)
        .chain([
            &crate::project_history::ANNOTATE_OPERATION,
            &crate::project_history::SAVE_OPERATION,
            &crate::project_history::SWITCH_OPERATION,
            &crate::mosaic::LOAD_OPERATION,
            &crate::factory_presets::APPLY_USER,
            &project_samples::SIMILAR,
        ])
        .chain(crate::host_tools::READ_OPERATIONS)
        .chain(crate::host_tools::CHANGE_OPERATIONS)
        .chain(crate::host_tools::DESTROY_OPERATIONS)
        .chain(crate::controller::CHANGE_OPERATIONS)
        .chain(crate::controller::DESTROY_OPERATIONS)
        .chain(READ_OPERATIONS)
        .chain(project_samples::READ_OPERATIONS)
        .chain(crate::theme::READ_OPERATIONS)
        .chain(crate::theme::CHANGE_OPERATIONS)
        .chain(crate::theme::DESTROY_OPERATIONS)
        .chain(crate::theme::RENDER_OPERATIONS)
        .chain(crate::live::READ_OPERATIONS)
        .chain(crate::plugin_edits::OPERATIONS)
        .chain(crate::source_reads::READ_OPERATIONS)
        .chain(crate::factory_kits::OPERATIONS)
        .chain(crate::sample_info::import::OPERATIONS)
        .chain(DESTROY_OPERATIONS)
    {
        assert!(registered.insert(name), "duplicate registration for {name}");
        // F2344-4 (HistoryTools.cs 48, 64, 85): version operations are now patch blocks too.
        let block = format!("op.{name}");
        assert!(blocks.remove(&block), "missing {block}");
        assert_eq!(
            crate::tool_patch_ports(&block).unwrap().value_inputs,
            fields,
            "{block}"
        );
        let definition = if name == project_samples::SIMILAR.0 {
            catalog.definition(name)
        } else {
            script_definition(&catalog, name)
        }
        .unwrap_or_else(|| panic!("{name}"));
        let read = READ_OPERATIONS
            .iter()
            .chain(project_samples::READ_OPERATIONS)
            .chain([&project_samples::SIMILAR])
            .chain(crate::theme::READ_OPERATIONS)
            .chain(crate::theme::RENDER_OPERATIONS)
            .chain(crate::host_tools::READ_OPERATIONS)
            .chain(crate::live::READ_OPERATIONS)
            .chain(crate::source_reads::READ_OPERATIONS)
            .any(|(operation, _)| *operation == name);
        assert_eq!(definition["annotations"]["readOnlyHint"], read, "{name}");
        assert_eq!(
            definition["annotations"]["destructiveHint"],
            DESTROY_OPERATIONS
                .iter()
                .chain(crate::controller::DESTROY_OPERATIONS)
                .chain(crate::theme::DESTROY_OPERATIONS)
                .chain(crate::host_tools::DESTROY_OPERATIONS)
                .chain([&crate::project_history::SWITCH_OPERATION])
                .any(|(operation, _)| *operation == name),
            "{name}"
        );
        let keys = definition["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            fields.iter().copied().collect::<BTreeSet<_>>(),
            keys,
            "{name}"
        );
    }
    assert!(blocks.is_empty(), "unregistered blocks: {blocks:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local!(static NOW: Cell<Option<Instant>> = const { Cell::new(None) });

    fn now() -> Instant {
        NOW.get().unwrap()
    }

    /// The worker builds an interpreter for each run, and one more for each user tool.
    #[test]
    fn a_script_is_charged_only_for_its_own_work() {
        let wait = |ms| NOW.set(Some(now() + Duration::from_millis(ms)));
        NOW.set(Some(Instant::now()));
        let budget = Rc::new(ExecutionBudget {
            clock: now,
            running: Cell::new(None),
            spent: Cell::new(Duration::ZERO),
            timeout: Duration::from_millis(50),
            max_polls: 50,
            polls: Cell::new(0),
            exceeded: Cell::new(None),
            heap: LimitedHeap::new(1024),
        });
        wait(60);
        assert!(!budget.charge_poll());
        budget.restart();
        wait(30);
        budget.uncharged(|| budget.uncharged(|| wait(60)));
        assert_eq!(budget.elapsed(), Duration::from_millis(30));
        assert!(!budget.charge_poll());
        wait(20);
        assert!(budget.charge_poll());
        assert_eq!(budget.exceeded.get(), Some("time limit reached"));
    }

    /// A clock that only the script's own work moves: 10 ms for each look at it.
    fn ticking() -> Instant {
        let next = now() + Duration::from_millis(10);
        NOW.set(Some(next));
        next
    }

    fn beat(source: &str, beat: u32) -> Request {
        Request {
            mode: RunMode::Event {
                event: "beat".into(),
                target: None,
            },
            source: source.into(),
            arguments: serde_json::json!({"beat":beat}),
            project: ProjectView::default(),
            new_track_ids: None,
            user_tools: Vec::new(),
            arrangement: Arrangement::default(),
        }
    }

    fn log(outcome: Outcome<Failure>) -> Result<Vec<String>, String> {
        outcome
            .map(|output| output.log)
            .map_err(|failure| failure.message().to_owned())
    }

    /// Nota resets the clock of a listening session for each event, ScriptHost.Listeners.cs line
    /// 253, and its interpreter stays. The limit is not a budget for the whole session.
    #[test]
    fn f2337_each_later_event_has_its_own_50_ms() {
        NOW.set(Some(Instant::now()));
        let mut engine = None;
        // QuickJS looks at the clock once in 10,000 steps, here three or four times an event.
        let source = "let count = 0; on('beat', ({beat}) => { count++; \
            for (let i = 0; i < (beat === 9 ? 1e9 : 5000); i++); log(count); });";
        let began = now();
        for count in 1..=20 {
            // The time between two events, and that of the preparation, costs nothing.
            NOW.set(Some(now() + Duration::from_secs(3600)));
            let ran = log(answer(&mut engine, beat(source, 1), ticking));
            assert_eq!(ran, Ok(vec![count.to_string()]));
        }
        assert!(now() - began > Duration::from_secs(20 * 3600) + Duration::from_millis(200));
        let ran = log(answer(&mut engine, beat(source, 9), ticking));
        assert_eq!(ran, Err("time limit reached".to_owned()));
        // The interpreter outlives an event that ran out of time, and the next one starts anew.
        let ran = log(answer(&mut engine, beat(source, 1), ticking));
        assert_eq!(ran, Ok(vec!["22".to_owned()]));
    }

    #[test]
    fn f2337_an_endless_top_level_or_handler_ends_at_50_ms() {
        for source in [
            "for (;;); on('beat', () => {});",
            "on('beat', () => { for (;;); });",
            "on('beat', () => { try { for (;;); } catch {} });",
            "on('beat', () => { while (true) nota.list_scripts; });",
        ] {
            NOW.set(Some(Instant::now()));
            let began = now();
            let ran = log(answer(&mut None, beat(source, 1), ticking));
            assert_eq!(ran, Err("time limit reached".to_owned()), "{source}");
            assert!(now() - began < Duration::from_millis(150), "{source}");
        }
    }

    /// Nota stops the clock while a catalogue operation runs, CatalogBridge.cs line 115, for every
    /// event of a session.
    #[cfg(unix)]
    #[test]
    fn f2337_later_events_are_not_charged_for_the_operations_they_call() {
        let mut engine = None;
        let source = "let count = 0; on('beat', () => { \
            for (let i = 0; i < 12; i++) nota.list(); log(++count); });";
        for count in 1..=4 {
            let from = processor_time();
            let ran = log(answer(&mut engine, beat(source, 1), processor_time));
            assert_eq!(ran, Ok(vec![count.to_string()]));
            let total = processor_time() - from;
            assert!(total > Duration::from_millis(50), "{total:?}");
        }
        // The next event still pays for its own work.
        let source = "on('beat', () => { nota.list(); for (;;); });";
        for _ in 0..2 {
            let ran = log(answer(&mut engine, beat(source, 1), processor_time));
            assert!(ran.unwrap_err().ends_with("limit reached"));
        }
    }

    /// Processor time of this thread, so that a busy machine does not use up the limit.
    #[cfg(unix)]
    fn processor_time() -> Instant {
        use rustix::time::{ClockId, clock_gettime};
        thread_local!(static BASE: Instant = Instant::now());
        let spent = clock_gettime(ClockId::ThreadCPUTime);
        BASE.with(|base| *base)
            + Duration::new(spent.tv_sec as u64, spent.tv_nsec.try_into().unwrap())
    }

    /// Nota does not charge a script for the operations it calls, CatalogBridge.cs line 115.
    #[cfg(unix)]
    #[test]
    fn a_listener_is_not_charged_for_the_catalogue_operations_it_calls() {
        let run = |source: &str| {
            evaluate(
                Request {
                    mode: RunMode::Event {
                        event: "beat".into(),
                        target: None,
                    },
                    source: source.into(),
                    arguments: serde_json::json!({"beat":1}),
                    project: ProjectView::default(),
                    new_track_ids: None,
                    user_tools: Vec::new(),
                    arrangement: Arrangement::default(),
                },
                processor_time,
            )
        };
        let from = processor_time();
        let read = "on('beat', () => { for (let i = 0; i < 12; i++) nota.list(); log('read'); });";
        let ran = run(read).map(|output| output.log);
        assert_eq!(ran.ok(), Some(vec!["read".to_owned()]));
        let total = processor_time() - from;
        assert!(total > Duration::from_millis(50), "{total:?}");
        // The arguments are the script's own work.
        for slow in [
            "for (;;);",
            "nota.get_send({get trackId() { for (;;); }, bus:0});",
        ] {
            let ran = run(&format!("on('beat', () => {{ {slow} }});"));
            assert!(
                matches!(&ran, Err(Failure::Rejected(reason)) if reason.ends_with("limit reached")),
                "{slow}"
            );
        }
    }
}
