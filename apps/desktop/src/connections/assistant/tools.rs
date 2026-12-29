// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Weak, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Ui};
use ndms_assistant::{
    ActProposal, Cancellation, Decision, Mode, ToolDescriptor, ToolSelector, propose_act,
};
use ndms_mcp::{Toolsets, TransportView, UserTool};
use ndms_scripts::{ApprovalLease, ScriptTransport, StagedRun};
use ndms_session::{ProjectSession, Stamp, TrackId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{AssistantAction, AssistantPanel, Status, history::Turn, model_summary};
use crate::{
    mcp_scripts::public_script_error,
    scripting::{ScriptPanel, ScriptPublication},
    theme,
};

static SELECTOR: LazyLock<ToolSelector> =
    LazyLock::new(|| ToolSelector::new(Toolsets::default().assistant_tools()));

struct Grant {
    publication: Weak<ScriptPublication>,
    lease: ApprovalLease,
}

impl Grant {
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
struct Published {
    tools: Vec<ToolDescriptor>,
    grants: HashMap<String, Grant>,
}

impl Published {
    fn collect(scripts: Option<&ScriptPanel>, session: &ProjectSession) -> Self {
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
}

pub(super) struct Offer {
    pub tools: Vec<ToolDescriptor>,
    grants: HashMap<String, Grant>,
    stamp: Stamp,
    track: Option<TrackId>,
    question: String,
}

impl Offer {
    pub fn new(
        session: &ProjectSession,
        scripts: Option<&ScriptPanel>,
        track: Option<TrackId>,
        question: &str,
        previous: Option<&str>,
        pinned: &[String],
    ) -> Self {
        let mut published = Published::collect(scripts, session);
        let mode = if track.is_some() {
            Mode::Act
        } else {
            Mode::Ask
        };
        let pinned = pinned.iter().map(String::as_str).collect::<Vec<_>>();
        let mut tools = SELECTOR
            .pick(question, previous, mode, &pinned, &published.tools)
            .into_iter()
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
            track,
            question: question.into(),
        }
    }

    pub fn proposal(mut self, name: &str, arguments: Value) -> Option<Call> {
        let tool = self.tools.into_iter().find(|tool| tool.name == name)?;
        let grant = self.grants.remove(name);
        if !arguments.is_object() || (tool.group == "User" && grant.is_none()) {
            return None;
        }
        Some(Call {
            turn: Turn::tool(
                self.question,
                tool.name.clone(),
                arguments.clone(),
                tool.read_only,
            ),
            stamp: self.stamp,
            track: self.track,
            tool,
            arguments,
            grant,
            phase: Phase::Review,
        })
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

enum Phase {
    Review,
    Running {
        started: Instant,
        worker: Option<Worker>,
        approved: Option<ActProposal>,
    },
    Preview {
        edit: ActProposal,
        summary: Vec<String>,
    },
}

pub(super) struct Call {
    turn: Turn,
    stamp: Stamp,
    track: Option<TrackId>,
    tool: ToolDescriptor,
    arguments: Value,
    grant: Option<Grant>,
    phase: Phase,
}

impl Call {
    pub fn running(&self) -> Option<&Turn> {
        matches!(self.phase, Phase::Running { .. }).then_some(&self.turn)
    }

    fn elapsed(&self) -> u64 {
        match &self.phase {
            Phase::Running { started, .. } => started.elapsed().as_millis() as u64,
            _ => 0,
        }
    }

    fn mode(&self) -> Mode {
        if self.track.is_some() {
            Mode::Act
        } else {
            Mode::Ask
        }
    }

    fn execute(
        &mut self,
        session: &mut ProjectSession,
        scripts: &ScriptPanel,
        transport: ScriptTransport,
        pinned: &mut Vec<String>,
    ) -> Result<Option<Value>, String> {
        if session.stamp() != self.stamp || !self.tool.allowed(self.mode()) {
            return Err("The project changed. Send a fresh request.".into());
        }
        let Phase::Running {
            worker, approved, ..
        } = &mut self.phase
        else {
            return Err("Review the tool call first.".into());
        };
        if let Some(edit) = approved.take() {
            if edit.stamp() != self.stamp {
                return Err("The preview expired.".into());
            }
            edit.resolve(session, Decision::Confirm, &Cancellation::default())
                .map_err(|e| e.to_string())?;
            return Ok(Some(json!({"changed":session.stamp()!=self.stamp})));
        }
        if let Some(grant) = &self.grant {
            let p = grant.current(scripts, session)?;
            if let Some(worker) = worker {
                return match worker.result.try_recv() {
                    Ok(staged) => p
                        .host
                        .commit_with_transport(session, staged?, &worker.cancel, transport)
                        .map(|out| Some(out.result))
                        .map_err(public_script_error),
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
        if !self.tool.read_only {
            let track = self.track.ok_or("Select a track first.")?;
            let command = tools.assistant_control(name, args, track)?;
            let edit = propose_act(
                Mode::Act,
                session,
                self.stamp,
                &[command],
                &Cancellation::default(),
            )
            .map_err(|e| e.to_string())?;
            let summary = model_summary(
                session.document().manifest(),
                edit.preview_manifest(),
                session.track_index(track),
            );
            self.phase = Phase::Preview { edit, summary };
            return Ok(None);
        }
        let value = match name {
            "get_overview" => tools.assistant_overview(
                args,
                session,
                TransportView {
                    playing: transport.playing,
                    position_beats: transport.position_beats,
                },
            )?,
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
                let published = Published::collect(Some(scripts), session);
                let hits = SELECTOR.rank(&find.query, self.mode(), limit, &published.tools);
                *pinned = hits.iter().map(|tool| tool.name.clone()).collect();
                Value::Array(
                    hits.into_iter()
                        .map(|t| json!({"name":t.name,"description":t.description}))
                        .collect(),
                )
            }
            _ => tools.bundled_reference(name, args)?,
        };
        Ok(Some(value))
    }
}

impl AssistantPanel {
    pub(super) fn show_tool(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
    ) -> Option<AssistantAction> {
        let call = self.tool.as_mut()?;
        if session.is_none_or(|s| s.stamp() != call.stamp) || call.mode() != self.mode {
            self.finish_tool(Err("The project changed. Send a fresh request.".into()));
            return None;
        }
        if call.running().is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
            if ui.add(theme::quiet_button("Stop tool")).clicked() {
                self.finish_tool(Err("Stopped".into()));
                return None;
            }
            return Some(AssistantAction::PollTool);
        }
        ui.label(theme::strong("Review tool call", 14.));
        ui.label(&call.turn.question);
        ui.monospace(&call.tool.name);
        ui.label(&call.tool.description);
        ui.label(if call.tool.read_only {
            "Read only"
        } else {
            "Changes the project"
        });
        egui::ScrollArea::vertical()
            .max_height(140.)
            .id_salt("tool-args")
            .show(ui, |ui| {
                ui.monospace(serde_json::to_string_pretty(&call.arguments).unwrap());
            });
        let label = match &call.phase {
            Phase::Preview { summary, .. } => {
                for change in summary {
                    ui.label(change);
                }
                "Apply as one edit"
            }
            _ if call.tool.read_only => "Run tool",
            _ if call.grant.is_some() => "Run and apply approved tool",
            _ => "Preview tool edit",
        };
        if ui.add(theme::primary_button(label)).clicked() {
            let approved = match std::mem::replace(&mut call.phase, Phase::Review) {
                Phase::Preview { edit, .. } => Some(edit),
                _ => None,
            };
            call.phase = Phase::Running {
                started: Instant::now(),
                worker: None,
                approved,
            };
            ui.ctx().request_repaint();
        } else if ui.add(theme::quiet_button("Decline tool")).clicked() {
            self.finish_tool(Err("Declined".into()));
        }
        None
    }

    fn finish_tool(&mut self, result: Result<Value, String>) {
        let Some(mut call) = self.tool.take() else {
            return;
        };
        call.turn.finish_tool(result, call.elapsed());
        if self.history.record(call.turn).is_err() {
            self.status = Some(Status {
                text: "The tool step could not be added to this chat.".into(),
                error: true,
            });
        }
    }

    pub(crate) fn poll_tool(
        &mut self,
        session: &mut ProjectSession,
        scripts: &ScriptPanel,
        recording: bool,
        transport: ScriptTransport,
    ) -> bool {
        let Some(call) = self.tool.as_mut() else {
            return false;
        };
        if recording || call.mode() != self.mode || !self.local.enabled() {
            self.finish_tool(Err("Stopped".into()));
            return false;
        }
        if call.running().is_none() {
            return false;
        }
        let stamp = session.stamp();
        match call.execute(session, scripts, transport, &mut self.local.pinned) {
            Ok(None) => return false,
            Ok(Some(result)) => self.finish_tool(Ok(result)),
            Err(error) => self.finish_tool(Err(error)),
        }
        session.stamp() != stamp
    }
}
