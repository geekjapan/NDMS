// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Weak, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Ui};
use ndms_assistant::{
    ActProposal, Cancellation, Conversation, Decision, Grounding, Mode, ToolCall, ToolDescriptor,
    ToolSelector, propose_act,
};
use ndms_mcp::{SkillSource, Toolsets, TransportView, UserTool};
use ndms_scripts::{ApprovalLease, ScriptTransport, StagedRun};
use ndms_session::{ProjectSession, Stamp, TrackId, UndoGroup};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AssistantAction, AssistantPanel, Status, device::Device, history::Turn, model_summary,
};
use crate::playback::DeviceMeters;
use crate::{
    mcp_scripts::public_script_error,
    scripting::{ScriptPanel, ScriptPublication},
    theme,
};

static SELECTOR: LazyLock<ToolSelector> =
    LazyLock::new(|| ToolSelector::new(Toolsets::default().assistant_tools()));

/// Act can work on the selected track and on tracks the request creates. Each call checks which.
fn in_scope(tool: &ToolDescriptor, mode: Mode, device: Option<Device>) -> bool {
    if tool.group == "User" {
        return true;
    }
    let fields = &tool.schema["properties"];
    let device_edit = matches!(
        tool.name.as_str(),
        "set_device_bypass" | "set_midi_fx_bypass"
    );
    (mode == Mode::Act || fields.get("trackId").is_none())
        && (device.is_some() || fields.get("device").is_none() && !device_edit)
}

/// Built-in reads and edit previews need no click. Nothing leaves this computer and nothing
/// changes until the user approves that. A published script tool, and any tool from elsewhere,
/// waits for the user.
pub(super) fn runs_on_arrival(tool: &ToolDescriptor) -> bool {
    tool.group != "User" && (tool.name == "find_tools" || SELECTOR.contains(&tool.name))
}

#[derive(Clone)]
struct Grant {
    publication: Weak<ScriptPublication>,
    lease: ApprovalLease,
}

impl Grant {
    fn matches(&self, live: &Self) -> bool {
        self.lease.is_current() && self.publication.ptr_eq(&live.publication)
    }

    fn current(
        &self,
        scripts: &ScriptPanel,
        session: &ProjectSession,
    ) -> Result<Arc<ScriptPublication>, String> {
        let publication = self
            .publication
            .upgrade()
            .filter(|p| {
                self.lease.is_current()
                    && scripts.mcp_publications().any(|live| Arc::ptr_eq(live, p))
            })
            .ok_or("Tool approval or publication ended.")?;
        publication
            .bundle
            .verify_session(session)
            .map_err(public_script_error)?;
        Ok(publication)
    }
}

#[derive(Default)]
pub(super) struct Sharing {
    selected: HashMap<String, Grant>,
}

#[derive(Default)]
pub(super) struct Published {
    tools: Vec<ToolDescriptor>,
    grants: HashMap<String, Grant>,
}

impl Published {
    pub fn collect(scripts: Option<&ScriptPanel>, session: &ProjectSession) -> Self {
        let mut published = Self::default();
        let Some(scripts) = scripts else {
            return published;
        };
        for p in scripts.mcp_publications() {
            let Some(lease) = p.host.approval_lease(p.bundle.fingerprint()) else {
                continue;
            };
            if !p.bundle.enabled() || p.bundle.verify_session(session).is_err() {
                continue;
            }
            let Ok(tool) = p.descriptor() else {
                continue;
            };
            if !tool.validate()
                || published.grants.contains_key(&tool.name)
                || published.tools.len() >= UserTool::MAX_PUBLISHED
            {
                return Self::default();
            }
            published.grants.insert(
                tool.name.clone(),
                Grant {
                    publication: Arc::downgrade(p),
                    lease,
                },
            );
            published.tools.push(ToolDescriptor {
                name: tool.name,
                description: tool.description,
                schema: tool.input_schema,
                group: "User".into(),
                read_only: tool.read_only,
            });
        }
        published
    }

    pub fn choose(&self, ui: &mut Ui, mode: Mode, sharing: &mut Sharing) {
        sharing.selected.retain(|name, grant| {
            self.grants
                .get(name)
                .is_some_and(|live| grant.matches(live))
        });
        let mut shown = false;
        for tool in self.tools.iter().filter(|tool| tool.allowed(mode)) {
            if !shown {
                ui.label(theme::secondary(crate::settings::loc(
                    "Choose published tools to share in this chat. Each call needs your approval.",
                )));
                shown = true;
            }
            let mut selected = sharing.selected.contains_key(&tool.name);
            let access = if tool.read_only {
                "Read only"
            } else {
                "Can change the project"
            };
            if ui
                .checkbox(&mut selected, format!("Offer {}", tool.name))
                .on_hover_text(format!("{access} · {}", tool.description))
                .changed()
            {
                if selected {
                    sharing
                        .selected
                        .insert(tool.name.clone(), self.grants[&tool.name].clone());
                } else {
                    sharing.selected.remove(&tool.name);
                }
            }
        }
    }

    pub fn shared(mut self, sharing: &Sharing) -> Self {
        self.grants.retain(|name, live| {
            sharing
                .selected
                .get(name)
                .is_some_and(|grant| grant.matches(live))
        });
        self.tools
            .retain(|tool| self.grants.contains_key(&tool.name));
        self
    }
}

pub(super) struct Offer {
    pub tools: Vec<ToolDescriptor>,
    grants: HashMap<String, Grant>,
    stamp: Stamp,
    undo: UndoGroup,
    mode: Mode,
    track: Option<TrackId>,
    /// Tracks this request added. It may work on them like on the selected one.
    created: Vec<TrackId>,
    device: Option<Device>,
    pub question: String,
    pub script_context: Option<String>,
    pub expires: Instant,
    failures: u8,
}

pub(super) struct Run {
    pub offer: Offer,
    pub chat: Conversation,
    pub grounding: Grounding,
    /// The user approved the latest result and its destination together with the edit.
    pub send: bool,
    /// What the model wrote beside the calls of its latest reply.
    words: String,
    /// The calls of that reply that still have to run, in the model's order.
    waiting: VecDeque<ToolCall>,
    /// The calls that ran, with what the model hears of each.
    done: Vec<(ToolCall, Value)>,
}

impl Offer {
    #[expect(clippy::too_many_arguments, reason = "one call from the request form")]
    pub fn new(
        session: &ProjectSession,
        mut published: Published,
        mode: Mode,
        track: Option<TrackId>,
        device: Option<Device>,
        question: &str,
        previous: Option<&str>,
        pinned: &[String],
    ) -> Self {
        let pinned = pinned
            .iter()
            .map(String::as_str)
            .chain(published.tools.iter().map(|tool| tool.name.as_str()))
            .chain([
                "get_transport",
                "apply_edits",
                "list_devices",
                "list_midi_fx",
                "describe_device",
                "get_device_state",
                "set_device_params",
            ])
            .collect::<Vec<_>>();
        let mut tools = SELECTOR
            .pick(question, previous, mode, &pinned, &published.tools)
            .into_iter()
            .filter(|tool| in_scope(tool, mode, device))
            .cloned()
            .collect::<Vec<_>>();
        tools.push(ToolDescriptor {
            name: "find_tools".into(),
            group: "Assistant".into(),
            read_only: true,
            description: "Search available tools by English keywords. Matches are offered on the next request.".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string"},
                    "limit":{"type":"integer","minimum":1,"maximum":10,"default":6}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        });
        published
            .grants
            .retain(|name, _| tools.iter().any(|t| t.name == *name));
        Self {
            tools,
            grants: published.grants,
            stamp: session.stamp(),
            undo: UndoGroup::default(),
            mode,
            track,
            created: Vec::new(),
            device,
            question: question.into(),
            script_context: None,
            expires: Instant::now() + Duration::from_secs(300),
            failures: 0,
        }
    }

    pub fn current(
        &self,
        session: Option<&ProjectSession>,
        track: Option<TrackId>,
        device: Option<Device>,
        scripts: Option<&ScriptPanel>,
        script_context: Option<&str>,
    ) -> Result<(), &'static str> {
        if self.script_context.as_deref() != script_context {
            return Err("The focused script changed. Send a fresh request.");
        }
        if Instant::now() >= self.expires {
            return Err("Tool request expired. Send a fresh request.");
        }
        let session = session
            .filter(|session| {
                session.stamp() == self.stamp && track == self.track && device == self.device
            })
            .ok_or("The project or target changed. Send a fresh request.")?;
        if self
            .grants
            .values()
            .any(|grant| scripts.is_none_or(|scripts| grant.current(scripts, session).is_err()))
        {
            return Err("Tool approval or publication ended.");
        }
        Ok(())
    }

    pub fn definitions(&self, ui: &mut Ui) {
        ui.label(crate::settings::loc(
            "Tool definitions shared with this request",
        ));
        for tool in &self.tools {
            ui.monospace(tool.function().to_string());
        }
    }
}

impl Run {
    pub fn new(offer: Offer, chat: Conversation, grounding: Grounding) -> Self {
        Self {
            offer,
            chat,
            grounding,
            send: false,
            words: String::new(),
            waiting: VecDeque::new(),
            done: Vec::new(),
        }
    }

    pub fn steps(&self) -> usize {
        self.chat.steps() + self.done.len()
    }

    pub fn progress(&self, ui: &mut Ui) {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let left = self
            .offer
            .expires
            .saturating_duration_since(Instant::now())
            .as_secs();
        ui.label(theme::secondary(format!(
            "{} of {} steps complete · expires in {}:{:02}",
            self.steps(),
            Conversation::MAX_STEPS,
            left / 60,
            left % 60,
        )));
    }

    /// Take the calls of the model's latest reply.
    pub fn take(&mut self, words: String, calls: Vec<ToolCall>) {
        self.words = words;
        self.waiting = calls.into();
        self.done.clear();
    }

    /// The next call of the reply, or why the request ends before it.
    pub fn next_call(mut self) -> Result<Call, &'static str> {
        if self.steps() >= Conversation::MAX_STEPS {
            return Err("Tool step limit reached. Start a new request.");
        }
        let asked = self
            .waiting
            .pop_front()
            .ok_or("The model asked for no tool.")?;
        let offered = self
            .offer
            .tools
            .iter()
            .find(|tool| tool.name == asked.name)
            .filter(|tool| tool.group != "User" || self.offer.grants.contains_key(&tool.name))
            .cloned();
        let phase = match &offered {
            None => Phase::Refused("This tool was not offered."),
            Some(_) if asked.arguments.is_none() => {
                Phase::Refused("The arguments are not a JSON object.")
            }
            Some(tool) if runs_on_arrival(tool) => Phase::Running {
                started: Instant::now(),
                worker: None,
                approved: None,
                send: None,
            },
            Some(_) => Phase::Review,
        };
        let tool = offered.unwrap_or_else(|| ToolDescriptor {
            name: asked.name.clone(),
            description: String::new(),
            schema: Value::Null,
            group: String::new(),
            read_only: false,
        });
        let arguments = asked.arguments.clone().unwrap_or_else(|| json!({}));
        Ok(Call {
            turn: Turn::tool(
                self.offer.question.clone(),
                tool.name.clone(),
                arguments.clone(),
                tool.read_only,
            ),
            run: self,
            asked,
            tool,
            arguments,
            phase,
        })
    }

    /// Put the results of the whole reply into the chat for the model.
    fn finish_reply(&mut self) -> Result<(), ndms_assistant::AssistantError> {
        self.chat
            .push_results(&self.words, &std::mem::take(&mut self.done))?;
        self.chat.fit(&self.offer.tools);
        Ok(())
    }

    /// The results that the user has not agreed to send yet.
    pub fn unsent_results(&self) -> impl Iterator<Item = &str> {
        let messages = self.chat.messages();
        let from = messages
            .iter()
            .rposition(|message| message["role"] != "tool")
            .map_or(0, |last| last + 1);
        messages[from..]
            .iter()
            .filter_map(|message| message["content"].as_str())
    }
}

struct Worker {
    cancel: ndms_scripts::Cancellation,
    result: mpsc::Receiver<Result<StagedRun, String>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

enum Edit {
    Project(ProjectEdit),
    Device(ndms_mcp::DeviceParameterEdit, Value),
}

impl Edit {
    /// The result the model would get, known before the user applies the edit.
    fn result(&self) -> &Value {
        match self {
            Self::Project(edit) => &edit.result,
            Self::Device(_, state) => state,
        }
    }
}

struct ProjectEdit {
    proposal: ActProposal,
    result: Value,
    /// The position and id of a track the edit adds.
    created: Option<(usize, TrackId)>,
}

impl ProjectEdit {
    fn new(name: &str, args: &Value, session: &ProjectSession, proposal: ActProposal) -> Self {
        let before = session.document().manifest();
        let after = proposal.preview_manifest();
        let count = |value: &Value| value.as_array().map_or(0, Vec::len);
        let mut result = json!({"changed": before != after});
        let tracks = count(&before["tracks"]);
        let created = (count(&after["tracks"]) > tracks)
            .then(|| proposal.track_id(tracks))
            .flatten()
            .map(|id| (tracks, id));
        if let Some((_, id)) = created {
            result["trackId"] = json!(id);
        }
        if name == "add_midi_clip"
            && let Ok(track) = serde_json::from_value(args["trackId"].clone())
            && let Some(track) = session.track_index(track)
        {
            result["clipIndex"] = json!(count(&before["tracks"][track]["midiClips"]));
        }
        Self {
            proposal,
            result,
            created,
        }
    }
}

enum Phase {
    /// The call cannot run. The model hears why.
    Refused(&'static str),
    Review,
    Running {
        started: Instant,
        worker: Option<Worker>,
        approved: Option<Edit>,
        /// The exact result the user agreed to send once the edit is in.
        send: Option<Value>,
    },
    Preview {
        edit: Edit,
        summary: Vec<String>,
    },
}

pub(super) struct Call {
    turn: Turn,
    run: Run,
    asked: ToolCall,
    tool: ToolDescriptor,
    arguments: Value,
    phase: Phase,
}

impl Call {
    #[cfg(test)]
    pub fn expire(&mut self) {
        self.run.offer.expires = Instant::now();
    }

    pub fn running(&self) -> Option<&Turn> {
        matches!(self.phase, Phase::Running { .. } | Phase::Refused(_)).then_some(&self.turn)
    }

    fn elapsed(&self) -> u64 {
        match &self.phase {
            Phase::Running { started, .. } => started.elapsed().as_millis() as u64,
            _ => 0,
        }
    }

    fn mode(&self) -> Mode {
        self.run.offer.mode
    }

    /// Whether this is the only call of the model's reply.
    fn alone(&self) -> bool {
        self.run.done.is_empty() && self.run.waiting.is_empty()
    }

    /// The tracks this request may change: the selected one and those it created.
    fn scope(&self) -> Vec<TrackId> {
        let offer = &self.run.offer;
        offer
            .track
            .into_iter()
            .chain(offer.created.iter().copied())
            .collect()
    }

    fn execute(
        &mut self,
        session: &mut ProjectSession,
        scripts: &ScriptPanel,
        transport: ScriptTransport,
        meters: Option<&DeviceMeters>,
        skills: &SkillSource,
        pinned: &mut Vec<String>,
    ) -> Result<Option<Value>, String> {
        if let Phase::Refused(reason) = self.phase {
            return Err(reason.into());
        }
        if !self.tool.allowed(self.mode()) {
            return Err("The project changed. Send a fresh request.".into());
        }
        let Phase::Running {
            worker, approved, ..
        } = &mut self.phase
        else {
            return Err("Review the tool call first.".into());
        };
        if let Some(edit) = approved.take() {
            let offer = &mut self.run.offer;
            return offer.undo.commit(session, |session| match edit {
                Edit::Project(edit) => {
                    edit.proposal
                        .resolve(session, Decision::Confirm, &Cancellation::default())
                        .map_err(|e| e.to_string())?;
                    let mut result = edit.result;
                    result["changed"] = json!(session.stamp() != offer.stamp);
                    if let Some((index, track)) = edit.created {
                        if session.track_id(index) != Some(track) {
                            return Err("The new track could not be found.".into());
                        }
                        offer.created.push(track);
                    }
                    Ok(Some(result))
                }
                Edit::Device(edit, state) => {
                    edit.commit_with_playback(
                        session,
                        None,
                        |_| false,
                        |session, track, chain| {
                            let sender = meters.and_then(|m| m.actions(session, track, chain));
                            (sender.cloned(), None)
                        },
                    )?;
                    Ok(Some(state))
                }
            });
        }
        if let Some(grant) = self.run.offer.grants.get(&self.tool.name) {
            let p = grant.current(scripts, session)?;
            if let Some(worker) = worker {
                return match worker.result.try_recv() {
                    Ok(staged) => {
                        let staged = staged?;
                        let commit = |session: &mut ProjectSession| {
                            p.host
                                .commit_with_transport(session, staged, &worker.cancel, transport)
                        };
                        let result = if self.tool.read_only {
                            commit(session)
                        } else {
                            self.run.offer.undo.commit(session, commit)
                        };
                        let out = result.map_err(public_script_error)?;
                        Ok(Some(match out.result {
                            Value::Null => json!("ok"),
                            value => value,
                        }))
                    }
                    Err(mpsc::TryRecvError::Empty) => Ok(None),
                    Err(mpsc::TryRecvError::Disconnected) => Err("The tool worker stopped.".into()),
                };
            }
            let run = p
                .host
                .prepare_published_tool_with_tools(
                    session,
                    &p.bundle,
                    &p.declaration,
                    self.arguments.clone(),
                    &scripts.tools_for(&p.bundle),
                )
                .and_then(|run| run.with_transport(session, transport))
                .map_err(public_script_error)?;
            let cancel = ndms_scripts::Cancellation::default();
            let ticket = cancel.clone();
            let host = p.host.clone();
            let (tx, result) = mpsc::channel();
            std::thread::Builder::new()
                .name("ndms-assistant-tool".into())
                .spawn(move || {
                    let _ = tx.send(host.execute(run, &ticket).map_err(public_script_error));
                })
                .map_err(|_| "Could not start the tool worker.")?;
            *worker = Some(Worker { cancel, result });
            return Ok(None);
        }
        let tools = Toolsets::default();
        let args = self.arguments.clone();
        let name = self.tool.name.as_str();
        let view = TransportView {
            playing: transport.playing,
            position_beats: transport.position_beats,
        };
        let selection = self
            .run
            .offer
            .track
            .map(|track| (track, self.run.offer.device.map(|d| d.id)));
        if name == "set_device_params" {
            let Some((track, Some(device))) = selection else {
                return Err("Choose a device first.".into());
            };
            let (edit, state) =
                tools.assistant_device_preview(args, session, view, track, device)?;
            let before = tools.assistant_read(
                "get_device_state",
                json!({"device":self.arguments["device"],"raw":state["parameters"].is_array()}),
                session,
                view,
                transport.loop_record_replace,
                selection,
            )?;
            self.phase = Phase::Preview {
                summary: super::device::summary(&before, &state),
                edit: Edit::Device(edit, state),
            };
            return Ok(None);
        }
        if !self.tool.read_only {
            let commands = tools.assistant_edits(
                name,
                args,
                session,
                &self.scope(),
                self.run.offer.device.map(|device| device.id),
            )?;
            let proposal = propose_act(
                Mode::Act,
                session,
                self.run.offer.stamp,
                &commands,
                &Cancellation::default(),
            )
            .map_err(|e| e.to_string())?;
            let index = |track: &TrackId| session.track_index(*track);
            let offer = &self.run.offer;
            let summary = model_summary(
                session.document().manifest(),
                proposal.preview_manifest(),
                offer.track.as_ref().and_then(index),
                &offer.created.iter().filter_map(index).collect::<Vec<_>>(),
            );
            let edit = ProjectEdit::new(name, &self.arguments, session, proposal);
            self.phase = Phase::Preview {
                edit: Edit::Project(edit),
                summary,
            };
            return Ok(None);
        }
        let value = match name {
            "find_tools" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Find {
                    query: String,
                    limit: Option<usize>,
                }
                let find: Find = serde_json::from_value(args)
                    .map_err(|_| "Expected query and an optional limit.")?;
                let limit = find.limit.unwrap_or(6);
                if !(1..=10).contains(&limit)
                    || find.query.trim().is_empty()
                    || find.query.len() > 1024
                {
                    return Err("Enter keywords and a limit from 1 to 10.".into());
                }
                let shared = self
                    .run
                    .offer
                    .tools
                    .iter()
                    .filter(|t| t.group == "User")
                    .cloned()
                    .collect::<Vec<_>>();
                let mut hits = SELECTOR.rank(&find.query, self.mode(), limit, &shared);
                hits.retain(|tool| in_scope(tool, self.run.offer.mode, self.run.offer.device));
                *pinned = hits.iter().map(|tool| tool.name.clone()).collect();
                for hit in &hits {
                    if hit.group != "User"
                        && !self
                            .run
                            .offer
                            .tools
                            .iter()
                            .any(|tool| tool.name == hit.name)
                    {
                        self.run.offer.tools.push((*hit).clone());
                    }
                }
                Value::Array(
                    hits.into_iter()
                        .map(|t| json!({"name":t.name,"description":t.description}))
                        .collect(),
                )
            }
            _ => match tools.assistant_reference(name, args.clone(), skills) {
                Some(found) => found?,
                None => tools.assistant_read(
                    name,
                    args,
                    session,
                    view,
                    transport.loop_record_replace,
                    selection,
                )?,
            },
        };
        Ok(Some(value))
    }
}

impl AssistantPanel {
    pub(super) fn show_tool(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        scripts: Option<&ScriptPanel>,
        script_context: Option<&str>,
    ) -> Option<AssistantAction> {
        let call = self.tool.as_mut()?;
        let track = self.draft.track.filter(|_| self.mode == Mode::Act);
        if let Err(reason) = call.run.offer.current(
            session,
            track,
            self.draft.device.filter(|_| track.is_some()),
            scripts,
            script_context,
        ) {
            self.stop_tool(reason);
            return None;
        }
        call.run.progress(ui);
        if call.running().is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
            if ui
                .add(theme::quiet_button(crate::settings::loc("Stop tool")))
                .clicked()
            {
                self.stop_tool("Stopped");
                return None;
            }
            return Some(AssistantAction::PollTool);
        }
        ui.label(theme::strong(crate::settings::loc("Review tool call"), 14.));
        ui.label(&call.turn.question);
        ui.monospace(&call.tool.name);
        ui.label(&call.tool.description);
        ui.label(if call.tool.read_only {
            "Read only"
        } else {
            "Changes the project"
        });
        if !call.tool.read_only && session.is_some_and(|s| call.run.offer.undo.can_continue(s)) {
            ui.label(theme::secondary(loc(
                "Undo will also revert earlier changes in this request.",
            )));
        }
        let waiting = call.run.waiting.len();
        if waiting > 0 {
            let calls = if waiting == 1 { "call" } else { "calls" };
            ui.label(theme::secondary(format!(
                "The model asked for {waiting} more {calls} after this one. Declining ends the request."
            )));
        }
        egui::ScrollArea::vertical()
            .max_height(140.)
            .id_salt("tool-args")
            .show(ui, |ui| {
                ui.monospace(serde_json::to_string_pretty(&call.arguments).unwrap());
            });
        let label = match &call.phase {
            Phase::Preview { summary, edit } => {
                egui::ScrollArea::vertical()
                    .max_height(150.)
                    .id_salt("edit-preview")
                    .show(ui, |ui| {
                        for change in summary {
                            ui.label(change);
                        }
                        ui.label(theme::secondary(format!(
                            "Result for the model at {}",
                            self.local.destination()
                        )));
                        ui.monospace(edit.result().to_string());
                    });
                "Apply as one edit"
            }
            _ if call.tool.read_only => "Run tool",
            _ => "Run and apply approved tool",
        };
        // Other results of the same reply still need the user's review before they go out.
        let sendable = matches!(call.phase, Phase::Preview { .. }) && call.alone();
        let apply = ui.add(theme::primary_button(label)).clicked();
        let send = sendable
            && ui
                .add(theme::quiet_button(loc("Apply and send result")))
                .on_hover_text(loc("Apply this edit, then send the result shown above and the messages so far to the model."))
                .clicked();
        if apply || send {
            let approved = match std::mem::replace(&mut call.phase, Phase::Review) {
                Phase::Preview { edit, .. } => Some(edit),
                _ => None,
            };
            call.phase = Phase::Running {
                started: Instant::now(),
                worker: None,
                send: approved
                    .as_ref()
                    .filter(|_| send)
                    .map(|edit| edit.result().clone()),
                approved,
            };
            ui.ctx().request_repaint();
        } else if ui
            .add(theme::quiet_button(crate::settings::loc("Decline tool")))
            .clicked()
        {
            self.stop_tool("Declined");
        }
        None
    }

    pub(super) fn stop_tool(&mut self, reason: &str) {
        if self.tool.is_some() {
            self.record_step(Err(reason.into()));
        }
    }

    fn record_step(&mut self, result: Result<Value, String>) -> Option<Run> {
        let mut call = self.tool.take()?;
        call.turn.finish_tool(result, call.elapsed());
        if self.history.record(call.turn).is_err() {
            self.status = Some(Status {
                text: "The tool step could not be added to this chat.".into(),
                error: true,
            });
            return None;
        }
        Some(call.run)
    }

    fn finish_tool(&mut self, result: Result<Value, String>) {
        let Some(call) = self.tool.as_mut() else {
            return;
        };
        let refused = match call.phase {
            Phase::Refused(reason) => Some(reason),
            _ => None,
        };
        let value = match &result {
            Ok(value) => {
                call.run.offer.failures = 0;
                value.clone()
            }
            Err(reason) if call.tool.group == "User" && refused.is_none() => {
                self.stop_tool(reason);
                return;
            }
            Err(_) => {
                call.run.offer.failures += 1;
                // Keep local diagnostics out of the model request.
                json!({"error": refused.unwrap_or("Tool call failed. Check the arguments and selected target.")})
            }
        };
        // Send without another click only what the user already saw and approved.
        call.run.send = matches!(
            &call.phase,
            Phase::Running { send: Some(approved), .. } if result.as_ref().ok() == Some(approved)
        );
        call.run.done.push((call.asked.clone(), value));
        let Some(mut run) = self.record_step(result) else {
            return;
        };
        let failed = run.offer.failures > 0;
        let (reason, error) = if run.offer.failures >= 3 {
            ("Stopped after three consecutive tool errors.", true)
        } else if self.history.full() {
            ("Chat full. Start a new chat to continue.", failed)
        } else if !run.waiting.is_empty() {
            match run.next_call() {
                Ok(call) => {
                    self.tool = Some(Box::new(call));
                    return;
                }
                Err(reason) => (reason, failed),
            }
        } else if run.finish_reply().is_err() {
            ("Result too large to send. Start a new request.", true)
        } else {
            self.local.continuation = Some(run);
            return;
        };
        self.status = Some(Status {
            text: reason.into(),
            error,
        });
    }

    pub(crate) fn poll_tool(
        &mut self,
        session: &mut ProjectSession,
        (scripts, visible): (&ScriptPanel, bool),
        recording: bool,
        transport: ScriptTransport,
        meters: Option<&DeviceMeters>,
    ) -> bool {
        let Some(call) = self.tool.as_mut() else {
            return false;
        };
        if recording || call.mode() != self.mode || !self.local.enabled() {
            self.stop_tool("Stopped");
            return false;
        }
        let script_context = if visible {
            scripts.assistant_script_context(session)
        } else {
            None
        };
        let track = self.draft.track.filter(|_| self.mode == Mode::Act);
        if let Err(reason) = call.run.offer.current(
            Some(session),
            track,
            self.draft.device.filter(|_| track.is_some()),
            Some(scripts),
            script_context.as_deref(),
        ) {
            self.stop_tool(reason);
            return false;
        }
        if call.running().is_none() {
            return false;
        }
        let stamp = session.stamp();
        let local = &mut self.local;
        let (skills, pinned) = (&local.skills.source, &mut local.pinned);
        match call.execute(session, scripts, transport, meters, skills, pinned) {
            Ok(None) => return false,
            Ok(Some(result)) => {
                call.run.offer.stamp = session.stamp();
                self.finish_tool(Ok(result));
            }
            Err(error) => self.finish_tool(Err(error)),
        }
        session.stamp() != stamp
    }
}
