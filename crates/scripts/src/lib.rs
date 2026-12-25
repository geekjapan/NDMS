// SPDX-License-Identifier: AGPL-3.0-only

mod process;
mod wire;
#[cfg(feature = "worker")]
pub mod worker;
#[cfg(feature = "worker")]
mod worker_heap;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ndms_session::{Command, ProjectSession, SessionError, Stamp, TrackId};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use wire::{MAX_ARGUMENTS, MAX_EDITS, MAX_SOURCE, MAX_TRACKS, Request, Track, Transport};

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
    #[error("script host failed: {0}")]
    Host(#[from] std::io::Error),
    #[error("script host protocol error: {0}")]
    Protocol(#[from] serde_json::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Local, in-memory approvals. Construct with the trusted installed worker path.
#[derive(Clone)]
pub struct ScriptHost {
    executable: PathBuf,
    approvals: Arc<Mutex<HashMap<Fingerprint, Arc<()>>>>,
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

    pub fn revoke(&self, fingerprint: Fingerprint) {
        self.approvals.lock().unwrap().remove(&fingerprint);
    }

    pub fn prepare(
        &self,
        session: &ProjectSession,
        source: &str,
        arguments: Value,
    ) -> Result<ScriptRun, ScriptError> {
        let fingerprint = Fingerprint::of(source)?;
        let approval = self
            .approvals
            .lock()
            .unwrap()
            .get(&fingerprint)
            .cloned()
            .ok_or(ScriptError::Unapproved(fingerprint))?;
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
        for (index, track) in tracks.into_iter().flatten().enumerate() {
            let id = session
                .track_id(index)
                .ok_or(ScriptError::Input("track has no session identity"))?;
            let public_id = serde_json::to_value(id)?
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or(ScriptError::Input(
                    "track identity exceeds the script range",
                ))?;
            ids.push((public_id, id));
            views.push(Track::new(public_id, track));
        }
        Ok(ScriptRun {
            request: Request {
                source: source.into(),
                arguments,
                tracks: views,
                transport: Transport::new(&session.document().manifest()["transport"]),
            },
            stamp: session.stamp(),
            fingerprint,
            approval,
            ids,
        })
    }

    /// Evaluate away from the UI and audio threads. The session is never shared with the worker.
    pub fn execute(&self, run: ScriptRun, cancel: &Cancellation) -> Result<StagedRun, ScriptError> {
        let check = || {
            if cancel.is_cancelled() {
                return Err(ScriptError::Cancelled);
            }
            check_approval(
                &self.approvals.lock().unwrap(),
                run.fingerprint,
                &run.approval,
            )
        };
        check()?;
        let outcome = process::evaluate(&self.executable, &run.request, check)?;
        let output = outcome.map_err(ScriptError::Rejected)?;
        if output.edits.len() > MAX_EDITS {
            return Err(ScriptError::Input("too many staged edits"));
        }
        let commands = output
            .edits
            .into_iter()
            .map(|edit| edit.command(&run.ids))
            .collect::<Result<_, _>>()?;
        Ok(StagedRun {
            commands,
            stamp: run.stamp,
            fingerprint: run.fingerprint,
            approval: run.approval,
            result: output.result,
            log: output.log,
        })
    }

    /// Apply a successful run against the captured revision in one undo step.
    pub fn commit(
        &self,
        session: &mut ProjectSession,
        staged: StagedRun,
        cancel: &Cancellation,
    ) -> Result<RunResult, ScriptError> {
        let preview = session.preview(staged.stamp, &staged.commands)?;
        let cancelled = cancel.0.lock().unwrap();
        if *cancelled {
            return Err(ScriptError::Cancelled);
        }
        let approvals = self.approvals.lock().unwrap();
        check_approval(&approvals, staged.fingerprint, &staged.approval)?;
        let stamp = session.commit_preview(preview)?;
        Ok(RunResult {
            stamp,
            fingerprint: staged.fingerprint,
            result: staged.result,
            log: staged.log,
        })
    }
}

fn check_approval(
    approvals: &HashMap<Fingerprint, Arc<()>>,
    fingerprint: Fingerprint,
    approval: &Arc<()>,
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

pub struct ScriptRun {
    request: Request,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<()>,
    ids: Vec<(u32, TrackId)>,
}

pub struct StagedRun {
    commands: Vec<Command>,
    stamp: Stamp,
    fingerprint: Fingerprint,
    approval: Arc<()>,
    result: Value,
    log: Vec<String>,
}

#[derive(Debug)]
pub struct RunResult {
    pub stamp: Stamp,
    pub fingerprint: Fingerprint,
    pub result: Value,
    pub log: Vec<String>,
}
