// SPDX-License-Identifier: AGPL-3.0-only
// Controller run coalescing adapted from Nota ControlRuns.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ndms_scripts::{ApprovalLease, ParameterKind};
use ndms_session::LaunchSource;
use serde_json::{Map, Value};

use super::*;
use crate::midi_monitor::tool_learn::{Pick, Trigger};

const MOVEMENT_PAUSE: Duration = Duration::from_secs(1);
const MAX_QUEUED: usize = 128;

fn item<'a>(session: &'a ProjectSession, id: &str) -> Option<&'a Value> {
    let mut matches = entries(session.document())
        .iter()
        .filter(|entry| entry["id"] == id);
    let entry = matches.next()?;
    (matches.next().is_none() && Entry(entry).enabled()).then_some(entry)
}

pub(crate) fn valid_midi_tool_id(id: &str) -> bool {
    authoring::valid_script_id(id.strip_prefix("library/").unwrap_or(id))
}

pub(crate) fn midi_tool_label(session: &ProjectSession, id: &str) -> Option<String> {
    if let Some(local) = id.strip_prefix("library/") {
        return valid_midi_tool_id(id).then(|| format!("library tool {}", &local[..8]));
    }
    Some(display_source(Entry(item(session, id)?).label()))
}

fn midi_id<'a>(session: &'a ProjectSession, bundle: &'a BundleScript) -> Option<&'a str> {
    if let Some(index) = bundle.project_index() {
        bundle.unambiguous_id(session)?;
        let entry = entries(session.document()).get(index)?;
        entry["id"]
            .as_str()
            .filter(|id| authoring::valid_script_id(id) && Entry(entry).enabled())
    } else {
        bundle
            .reference()
            .strip_suffix(".tool.json")
            .filter(|id| valid_midi_tool_id(id))
    }
}

/// A control that asked for a tool. A button and the newest value wait side by side, and the
/// button goes first (ControlRuns.cs 54-113).
struct Control {
    generation: u64,
    id: String,
    approval: ApprovalLease,
    button: Option<LaunchSource>,
    value: Option<(f64, LaunchSource, Instant)>,
}

/// Tools that wait for the current run, in the order they were asked for. Nota's host runs
/// everything from one queue (ScriptHost.cs 120-190).
enum Waiting {
    Control(Control),
    /// A key or the palette, with the arguments of its form.
    Asked {
        generation: u64,
        intent: Box<Intent>,
    },
}

#[derive(Clone)]
pub(super) struct Active {
    pub id: String,
    pub approval: ApprovalLease,
    pub movement: Option<Movement>,
}

impl Active {
    /// A run that fails takes back the movement that it belongs to
    /// (Nota.Scripting/Tools/ControlRuns.cs 119-124). A newer change stays.
    pub(super) fn take_back(&self, session: &mut ProjectSession) {
        let stamp = session.stamp();
        let previous = self.movement.as_ref().and_then(|m| m.previous);
        if previous == Some(stamp) && session.can_undo() {
            // The error of the run is what the user has to see.
            let _ = session.undo(stamp);
        }
    }
}

#[derive(Clone)]
pub(super) struct Movement {
    id: String,
    source: LaunchSource,
    at: Instant,
    approval: ApprovalLease,
    pub previous: Option<Stamp>,
}

enum Next {
    Control(Option<f64>, Active),
    Asked(Box<Intent>),
}

#[derive(Default)]
pub(super) struct Runs {
    queue: VecDeque<Waiting>,
    movement: Option<Movement>,
}

impl Runs {
    fn push(&mut self, input: Trigger, approval: ApprovalLease, at: Instant) {
        let full = self.queue.len() >= MAX_QUEUED;
        let waiting = self.queue.iter_mut().find_map(|entry| match entry {
            Waiting::Control(control)
                if control.id == input.id
                    && control.generation == input.stamp.generation
                    && control.approval.is_current() =>
            {
                Some(control)
            }
            _ => None,
        });
        let control = match waiting {
            Some(control) => control,
            None if !full => {
                self.queue.push_back(Waiting::Control(Control {
                    generation: input.stamp.generation,
                    id: input.id,
                    approval,
                    button: None,
                    value: None,
                }));
                let Some(Waiting::Control(control)) = self.queue.back_mut() else {
                    unreachable!("the control was just added");
                };
                control
            }
            None => return,
        };
        match input.value {
            Some(value) => control.value = Some((value, input.source, at)),
            None => control.button = Some(input.source),
        }
    }

    pub(super) fn ask(&mut self, session: &ProjectSession, intent: Intent) -> Result<(), String> {
        if self.queue.len() >= MAX_QUEUED {
            return Err("Too many tools are waiting. Stop the current run first.".into());
        }
        self.queue.push_back(Waiting::Asked {
            generation: session.stamp().generation,
            intent: Box::new(intent),
        });
        Ok(())
    }

    fn take(&mut self, stamp: Stamp) -> Option<Next> {
        loop {
            let mut control = match self.queue.pop_front()? {
                Waiting::Asked {
                    generation,
                    mut intent,
                } => {
                    self.movement = None;
                    if generation != stamp.generation {
                        continue;
                    }
                    // The last run may have moved the project on. The tool is checked again.
                    if let Intent::RunPalette { tool, .. } = &mut *intent {
                        tool.stamp = stamp;
                    }
                    return Some(Next::Asked(intent));
                }
                Waiting::Control(control) => control,
            };
            if control.generation != stamp.generation || !control.approval.is_current() {
                continue;
            }
            if control.button.take().is_some() {
                self.movement = None;
                let active = Active {
                    id: control.id.clone(),
                    approval: control.approval.clone(),
                    movement: None,
                };
                if control.value.is_some() {
                    self.queue.push_back(Waiting::Control(control));
                }
                return Some(Next::Control(None, active));
            }
            let (value, source, at) = control.value?;
            let previous = self.movement.take().and_then(|movement| {
                (movement.id == control.id
                    && movement.source == source
                    && at.saturating_duration_since(movement.at) < MOVEMENT_PAUSE
                    && movement.previous == Some(stamp)
                    && movement.approval.is_current())
                .then_some(stamp)
            });
            let movement = Movement {
                id: control.id.clone(),
                source,
                at,
                approval: control.approval.clone(),
                previous,
            };
            return Some(Next::Control(
                Some(value),
                Active {
                    id: control.id,
                    approval: control.approval,
                    movement: Some(movement),
                },
            ));
        }
    }

    /// A failed run drops what its own tool still waits for. Other tools keep their turn.
    fn drop_tool(&mut self, id: &str) {
        self.movement = None;
        self.queue
            .retain(|entry| !matches!(entry, Waiting::Control(control) if control.id == id));
    }

    pub(super) fn finish(&mut self, active: Active, before: Stamp, after: Stamp, ok: bool) {
        if !ok || !active.approval.is_current() {
            self.drop_tool(&active.id);
            return;
        }
        self.movement = active.movement.map(|mut movement| {
            if before != after {
                movement.previous = Some(after);
            }
            movement
        });
    }

    pub(super) fn waiting(&self) -> usize {
        self.queue.len()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

fn arguments(
    declaration: &ToolDeclaration,
    normalized: Option<f64>,
) -> serde_json::Map<String, Value> {
    let mut arguments = Map::new();
    if let Some(normalized) = normalized
        && let Some((name, parameter)) = declaration.first_numeric_parameter()
    {
        let min = parameter.min.unwrap_or(0.0);
        let max = parameter.max.unwrap_or(1.0);
        let value = min * (1.0 - normalized) + max * normalized;
        let value = if parameter.kind == ParameterKind::Int {
            Value::from(value.round_ties_even())
        } else {
            Value::from(value)
        };
        arguments.insert(name.to_owned(), value);
    }
    arguments
}

impl ScriptPanel {
    fn midi_review<'a>(&'a self, session: &'a ProjectSession) -> Option<(&'a str, ApprovalLease)> {
        let review = self.review.as_ref()?;
        let id = midi_id(session, &review.bundle)?;
        let fingerprint = review.bundle.fingerprint();
        let inspection = review.inspection.as_ref()?;
        let tool = inspection.tool.as_ref()?;
        if inspection.fingerprint != fingerprint
            || tool.can == ToolAccess::Destroy
            || self.name_clash(&review.bundle, tool).is_some()
            || review.verify(session).is_err()
        {
            return None;
        }
        let approval = review.approval.as_ref()?.approval_lease(fingerprint)?;
        Some((id, approval))
    }

    fn retained_midi(
        &self,
        session: &ProjectSession,
        id: &str,
    ) -> Option<(KeptPaletteTool, &ToolDeclaration, ApprovalLease)> {
        if !valid_midi_tool_id(id) {
            return None;
        }
        self.project_trust
            .local_tools(session)
            .find_map(|(key, tool)| {
                if midi_id(session, &tool.bundle)? != id {
                    return None;
                }
                Some((
                    key,
                    tool.declaration,
                    tool.host.approval_lease(tool.bundle.fingerprint())?,
                ))
            })
    }

    pub(crate) fn midi_learn_target(&self, session: &ProjectSession) -> Option<Pick> {
        if self.busy() {
            return None;
        }
        let (id, _) = self.midi_review(session)?;
        Some(Pick {
            stamp: session.stamp(),
            id: id.to_owned(),
        })
    }

    pub(crate) fn queue_midi_tools(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        triggers: Vec<Trigger>,
    ) {
        if triggers.is_empty() {
            return;
        }
        let mut approvals = BTreeMap::new();
        if let Some((id, lease)) = self.midi_review(session) {
            approvals.insert(id.to_owned(), Some(lease));
        }
        for trigger in triggers {
            if trigger.stamp.generation != session.stamp().generation {
                continue;
            }
            let lease = approvals.entry(trigger.id.clone()).or_insert_with(|| {
                self.retained_midi(session, &trigger.id)
                    .map(|(_, _, lease)| lease)
            });
            if let Some(approval) = lease {
                self.midi_runs
                    .push(trigger, approval.clone(), Instant::now());
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn cancel_midi_tools(&mut self) {
        self.midi_runs.clear();
        if let Some(run) = &self.pending
            && run.midi().is_some()
        {
            run.cancel.cancel();
        }
    }

    pub(super) fn poll_waiting_tools(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        server: Option<&ndms_mcp::McpServer>,
    ) {
        if self.busy() {
            return;
        }
        let Some(next) = self.midi_runs.take(session.stamp()) else {
            return;
        };
        let (waiting, intent) = match next {
            Next::Asked(intent) => (None, *intent),
            Next::Control(value, active) => {
                let id = active.id.clone();
                let waiting = active.clone();
                let intent = if self
                    .midi_review(session)
                    .is_some_and(|(review, _)| review == id)
                    && let Some(tool) = self.palette_tool(session)
                {
                    Intent::RunMidi {
                        arguments: arguments(&tool.declaration, value),
                        tool,
                        active,
                    }
                } else if let Some((tool, declaration, _)) = self.retained_midi(session, &id) {
                    Intent::RunKeptPalette {
                        tool,
                        arguments: arguments(declaration, value),
                        midi: Some(active),
                    }
                } else {
                    self.midi_runs.drop_tool(&id);
                    ctx.request_repaint();
                    return;
                };
                (Some(waiting), intent)
            }
        };
        let action = ScriptAction {
            stamp: session.stamp(),
            intent,
        };
        self.dispatch_with_capture(action, session, ctx, transport, |session| RunInputs {
            live: server.and_then(|server| server.script_live_publication(session)),
            ..RunInputs::default()
        });
        if self.pending.is_none()
            && let Some(active) = waiting
        {
            active.take_back(session);
            self.midi_runs.drop_tool(&active.id);
        }
    }
}

impl crate::Desktop {
    pub(crate) fn prepare_script_midi_learn(&self, ctx: &Context) {
        let target = self.workspace.as_ref().and_then(|workspace| {
            (!self.recording.busy())
                .then(|| self.scripts.midi_learn_target(&workspace.session))
                .flatten()
        });
        self.midi_monitor.prepare_tool_learn(ctx, target);
    }
}
