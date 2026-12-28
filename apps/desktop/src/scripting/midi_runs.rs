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

pub(crate) fn midi_tool_label(session: &ProjectSession, id: &str) -> Option<String> {
    Some(display_source(Entry(item(session, id)?).label()))
}

struct Queued {
    input: Trigger,
    approval: ApprovalLease,
    at: Instant,
}

#[derive(Clone)]
pub(super) struct Active {
    pub approval: ApprovalLease,
    pub movement: Option<Movement>,
}

#[derive(Clone)]
pub(super) struct Movement {
    source: LaunchSource,
    at: Instant,
    approval: ApprovalLease,
    pub previous: Option<Stamp>,
}

#[derive(Default)]
pub(super) struct Runs {
    queue: VecDeque<Queued>,
    movement: Option<Movement>,
}

impl Runs {
    fn push(&mut self, input: Trigger, approval: ApprovalLease, at: Instant) {
        if self.queue.back().is_some_and(|last| {
            last.input.stamp == input.stamp
                && last.input.id == input.id
                && last.input.source == input.source
                && last.input.value.is_some()
                && input.value.is_some()
                && last.approval.is_current()
                && at.duration_since(last.at) < MOVEMENT_PAUSE
        }) {
            self.queue.pop_back();
        }
        if self.queue.len() < MAX_QUEUED {
            self.queue.push_back(Queued {
                input,
                approval,
                at,
            });
        }
    }

    fn take(&mut self, stamp: Stamp) -> Option<(Trigger, Active)> {
        self.queue
            .retain(|entry| entry.input.stamp == stamp && entry.approval.is_current());
        let Queued {
            input,
            approval,
            at,
        } = self.queue.pop_front()?;
        let previous = self.movement.take().and_then(|movement| {
            (movement.source == input.source
                && at.duration_since(movement.at) < MOVEMENT_PAUSE
                && movement.previous == Some(stamp)
                && movement.approval.is_current())
            .then_some(stamp)
        });
        let movement = input.value.map(|_| Movement {
            source: input.source,
            at,
            approval: approval.clone(),
            previous,
        });
        Some((input, Active { approval, movement }))
    }

    pub(super) fn finish(&mut self, active: Active, before: Stamp, after: Stamp, ok: bool) {
        if !ok || !active.approval.is_current() {
            *self = Self::default();
            return;
        }
        for entry in &mut self.queue {
            if entry.input.stamp == before && entry.approval.is_current() {
                entry.input.stamp = after;
            }
        }
        self.movement = active.movement.map(|mut movement| {
            if before != after {
                movement.previous = Some(after);
            }
            movement
        });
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
    fn midi_review<'a>(&self, session: &'a ProjectSession) -> Option<(&'a str, ApprovalLease)> {
        let review = self.review.as_ref()?;
        let id = entries(session.document())
            .get(review.bundle.project_index()?)
            .filter(|entry| authoring::has_editable_id(entry))?["id"]
            .as_str()?;
        item(session, id)?;
        let fingerprint = review.bundle.fingerprint();
        let inspection = review.inspection.as_ref()?;
        if self.draft.is_some()
            || inspection.fingerprint != fingerprint
            || inspection.tool.as_ref()?.can == ToolAccess::Destroy
            || review.verify(session).is_err()
        {
            return None;
        }
        let approval = review.approval.as_ref()?.approval_lease(fingerprint)?;
        Some((id, approval))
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
        if triggers.is_empty()
            || self.busy()
                && !self
                    .pending
                    .as_ref()
                    .is_some_and(|run| matches!(run.purpose, Purpose::Midi(_)))
        {
            return;
        }
        if let Some((id, approval)) = self.midi_review(session) {
            for trigger in triggers {
                if trigger.stamp == session.stamp() && trigger.id == id {
                    self.midi_runs
                        .push(trigger, approval.clone(), Instant::now());
                }
            }
            ctx.request_repaint();
        }
    }

    pub(crate) fn cancel_midi_tools(&mut self) {
        self.midi_runs = Runs::default();
        if let Some(run) = &self.pending
            && matches!(run.purpose, Purpose::Midi(_))
        {
            run.cancel.cancel();
        }
    }

    pub(super) fn poll_midi_tools(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
        server: Option<&ndms_mcp::McpServer>,
    ) {
        if self.busy() {
            return;
        }
        let Some((trigger, active)) = self.midi_runs.take(session.stamp()) else {
            return;
        };
        if self
            .midi_review(session)
            .is_some_and(|(id, _)| id == trigger.id)
            && let Some(tool) = self.palette_tool(session)
        {
            let arguments = arguments(&tool.declaration, trigger.value);
            let action = ScriptAction {
                stamp: session.stamp(),
                intent: Intent::RunMidi {
                    tool,
                    arguments,
                    active,
                },
            };
            self.dispatch_with_capture(action, session, ctx, transport, |session| RunInputs {
                live: server.and_then(|server| server.script_live_publication(session)),
                ..RunInputs::default()
            });
        }
        if self.pending.is_none() {
            self.midi_runs = Runs::default();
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
