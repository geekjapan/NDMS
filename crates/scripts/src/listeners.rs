// SPDX-License-Identifier: AGPL-3.0-only
// Listener names, filters and stop modes adapted from Nota DAW Team and contributors (2026).

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use ndms_project::ProjectDocument;
use ndms_session::{EditPreview, ProjectSession, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    BundleScript, Cancellation, Fingerprint, RunResult, ScriptError, ScriptHost, ScriptRun,
    ScriptTransport, StagedRun, ToolDeclaration,
};
use crate::{sample_info::publication, wire::RunMode};

/// Nota has no such limit. This one only bounds the memory of a runaway loop.
pub(crate) const MAX_LISTENERS: usize = 1024;

mod overlay;
pub use overlay::ListenerOverlay;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    #[default]
    Restore,
    Keep,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerSpec {
    pub event: String,
    pub filter: Map<String, Value>,
    pub on_stop: StopMode,
}

impl ListenerSpec {
    pub fn matches(&self, name: &str, payload: &Map<String, Value>) -> bool {
        self.event == name
            && self.filter.iter().all(|(key, expected)| {
                let key = if key == "section" { "name" } else { key };
                payload
                    .get(key)
                    .is_some_and(|actual| match (expected.as_f64(), actual.as_f64()) {
                        (Some(a), Some(b)) => (a - b).abs() < 1e-9,
                        _ => expected == actual,
                    })
            })
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        let fields = event_fields(&self.event).ok_or("unknown listener event")?;
        if self.filter.len() > fields.len()
            || self.filter.iter().any(|(key, value)| {
                let key = if key == "section" { "name" } else { key };
                !fields.contains(&key)
                    || match value {
                        Value::String(value) => value.len() > 256,
                        Value::Number(value) => value.as_f64().is_none_or(|x| !x.is_finite()),
                        Value::Bool(_) | Value::Null => false,
                        _ => true,
                    }
            })
        {
            return Err("invalid listener filter");
        }
        Ok(())
    }
}

pub(crate) fn supported_event(name: &str) -> bool {
    event_fields(name).is_some()
}

pub(crate) fn event_fields(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "transportStart" | "transportStop" => &["beat"],
        "bar" | "beat" => &["bar", "beat"],
        "section" => &["name", "index", "entering"],
        "tempo" => &["bpm"],
        "macro" | "param" => &["track", "device", "param", "value"],
        "midiNote" => &["pitch", "velocity", "channel", "on", "track"],
        "midiCc" => &["cc", "value", "channel", "track"],
        "selection" => &["tracks", "clips"],
        "clipLaunch" => &["track", "scene"],
        "sceneLaunch" => &["scene"],
        _ => return None,
    })
}

#[derive(Debug)]
pub struct ScriptInspection {
    pub stamp: Stamp,
    pub fingerprint: Fingerprint,
    pub tool: Option<ToolDeclaration>,
    pub listeners: Vec<ListenerSpec>,
    pub(crate) approval: Arc<crate::Approval>,
    pub(crate) tool_grants: crate::ToolGrants,
}

impl ScriptInspection {
    /// A saved reference held by another caller must not keep a withdrawn grant usable.
    pub fn retains_tool_grants(&self, current: &[Arc<crate::CallableTool>]) -> bool {
        self.tool_grants.0.iter().all(|grant| {
            current
                .iter()
                .any(|tool| grant.ptr_eq(&Arc::downgrade(tool)))
        })
    }
}

struct Call<'a> {
    event: &'a str,
    payload: Value,
    target: Option<(usize, ListenerSpec)>,
    transport: Option<ScriptTransport>,
}

/// One listening script. Its Restore edits go to a [`ListenerOverlay`], not to the project.
pub struct ListenerSession {
    pub(crate) review: BundleScript,
    pub(crate) declaration: Option<ToolDeclaration>,
    pub(crate) tool_grants: crate::ToolGrants,
    pub(crate) generation: u64,
    pub(crate) cancel: Cancellation,
    /// The edits of a script that listens alone. Several scripts share the caller's overlay.
    pub(crate) overlay: ListenerOverlay,
    pub(crate) listeners: Vec<ListenerSpec>,
    pub(crate) approval: Arc<crate::Approval>,
    pub(crate) in_flight: Arc<AtomicBool>,
    /// Keeps the script's top-level variables between events.
    pub(crate) worker: Arc<Mutex<crate::process::ListenerWorker>>,
}

pub(crate) struct EventPermit(Arc<AtomicBool>);

impl Drop for EventPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ListenerSession {
    pub fn cancellation(&self) -> &Cancellation {
        &self.cancel
    }

    pub fn bundle(&self) -> &BundleScript {
        &self.review
    }

    /// Go on listening after the open project was written with the same script.
    pub fn follow_save(&mut self, session: &ProjectSession) -> Result<(), ScriptError> {
        self.review = self.review.after_save(session)?;
        Ok(())
    }

    /// Whether the approval and the tool grants still allow another event.
    pub fn is_current(&self) -> bool {
        !self.cancel.is_cancelled() && !self.approval.revoked() && self.tool_grants.check().is_ok()
    }

    pub fn preview(&self, session: &ProjectSession) -> Option<&ProjectDocument> {
        self.overlay.document(session)
    }

    pub fn refresh_preview(&mut self, session: &ProjectSession) -> Result<(), ScriptError> {
        self.verify(session)?;
        self.overlay.refresh(session);
        Ok(())
    }

    /// Check that this listener may continue on the current revision of its project.
    pub fn verify(&self, session: &ProjectSession) -> Result<(), ScriptError> {
        if !self.is_current() || session.stamp().generation != self.generation {
            return Err(ScriptError::Cancelled);
        }
        self.review.verify_session(session)
    }

    pub fn listeners(&self) -> &[ListenerSpec] {
        &self.listeners
    }

    /// Run only the reviewed handler for this slot, even when other filters match.
    pub fn prepare_listener(
        &self,
        host: &ScriptHost,
        session: &ProjectSession,
        index: usize,
        payload: Value,
    ) -> Result<Option<ScriptRun>, ScriptError> {
        self.prepare_shared_listener(&self.overlay, host, session, index, payload, None)
    }

    /// Run one handler of a script that shares the project with other listening scripts.
    pub fn prepare_shared_listener(
        &self,
        overlay: &ListenerOverlay,
        host: &ScriptHost,
        session: &ProjectSession,
        index: usize,
        payload: Value,
        transport: Option<ScriptTransport>,
    ) -> Result<Option<ScriptRun>, ScriptError> {
        let listener = self
            .listeners
            .get(index)
            .ok_or(ScriptError::Input("unknown listener"))?;
        let call = Call {
            event: &listener.event,
            payload,
            target: Some((index, listener.clone())),
            transport,
        };
        self.prepare(overlay, host, session, call)
    }

    pub fn prepare_event(
        &self,
        host: &ScriptHost,
        session: &ProjectSession,
        event: &str,
        payload: Value,
    ) -> Result<Option<ScriptRun>, ScriptError> {
        let call = Call {
            event,
            payload,
            target: None,
            transport: None,
        };
        self.prepare(&self.overlay, host, session, call)
    }

    fn prepare(
        &self,
        overlay: &ListenerOverlay,
        host: &ScriptHost,
        session: &ProjectSession,
        call: Call<'_>,
    ) -> Result<Option<ScriptRun>, ScriptError> {
        let Call {
            event,
            payload,
            target,
            transport,
        } = call;
        if self.approval.revoked() {
            return Err(ScriptError::Revoked(self.review.fingerprint()));
        }
        if self.cancel.is_cancelled() {
            return Err(ScriptError::Cancelled);
        }
        if self.generation != session.stamp().generation {
            return Err(ScriptError::Input(
                "listener belongs to another project session",
            ));
        }
        let fields = event_fields(event).ok_or(ScriptError::Input("unknown listener event"))?;
        let payload = payload
            .as_object()
            .ok_or(ScriptError::Input("expected a listener payload object"))?;
        if payload.keys().any(|key| !fields.contains(&key.as_str())) {
            return Err(ScriptError::Input("unknown listener event field"));
        }
        let matches = |listener: &ListenerSpec| listener.matches(event, payload);
        let matched = match &target {
            Some((_, listener)) => matches(listener),
            None => self.listeners.iter().any(matches),
        };
        if !matched {
            return Ok(None);
        }
        if self.in_flight.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        let permit = EventPermit(self.in_flight.clone());
        let tools = self.tool_grants.upgrade()?;
        // A handler reads what the handlers before it left, as it would in Nota's live project.
        let view = overlay.view(session);
        let session = view.as_ref().unwrap_or(session);
        let mut run = host.prepare_reviewed(
            session,
            &self.review,
            Value::Object(payload.clone()),
            RunMode::Event {
                event: event.into(),
                target,
            },
            &tools,
        )?;
        if !Arc::ptr_eq(&self.approval, &run.approval) {
            return Err(ScriptError::Revoked(self.review.fingerprint()));
        }
        run.event_permit = Some(permit);
        run.listener_worker = Some(self.worker.clone());
        if let Some(transport) = transport {
            run = run.with_transport(session, transport)?;
        }
        Ok(Some(run))
    }

    /// Apply a finished handler of a script that listens alone.
    pub fn apply_event(
        &mut self,
        host: &ScriptHost,
        session: &mut ProjectSession,
        staged: StagedRun,
    ) -> Result<RunResult, ScriptError> {
        let mut overlay = std::mem::take(&mut self.overlay);
        let result = self.apply_shared_event(&mut overlay, host, session, staged);
        self.overlay = overlay;
        result
    }

    /// Apply a finished handler to the current project. An unrelated edit made while the handler
    /// ran does not discard it: each command names one control and the value it leaves there.
    pub fn apply_shared_event(
        &self,
        overlay: &mut ListenerOverlay,
        host: &ScriptHost,
        session: &mut ProjectSession,
        mut staged: StagedRun,
    ) -> Result<RunResult, ScriptError> {
        if !staged
            .event_permit
            .as_ref()
            .is_some_and(|permit| Arc::ptr_eq(&permit.0, &self.in_flight))
            || !matches!(staged.mode, RunMode::Event { .. })
            || staged.fingerprint != self.review.fingerprint()
            || staged.stamp.generation != self.generation
        {
            return Err(ScriptError::Input("result belongs to another listener"));
        }
        self.review.verify_session(session)?;
        host.verify_staged(&staged, &self.cancel)?;
        if staged.declaration != self.declaration || staged.listeners != self.listeners {
            return Err(ScriptError::Input("listener changed since inspection"));
        }
        staged.stamp = session.stamp();
        // A read-only handler must not replace another listener's temporary edits.
        if staged.commands.is_empty() {
            return Ok(staged.into_result(session.stamp()));
        }
        match staged.stop_mode {
            Some(StopMode::Restore) => {
                self.restore(overlay, host, session, &mut staged)?;
                Ok(staged.into_result(session.stamp()))
            }
            Some(StopMode::Keep) => self.keep(overlay, host, session, staged),
            None => Err(ScriptError::Input("event edits have no stop mode")),
        }
    }

    pub fn stop(&mut self) {
        self.cancel.cancel();
    }
}

impl Drop for ListenerSession {
    fn drop(&mut self) {
        self.stop();
    }
}
