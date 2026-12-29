// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_scripts::{ScriptError, ScriptRun};
use ndms_session::{ProjectSession, Stamp};

use crate::playback::{LaunchSnapshot, Playback, SceneSnapshotOwner};

const TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) enum Snapshot {
    #[default]
    Unavailable,
    Stopped,
    Pending(Receiver<LaunchSnapshot>),
}

impl Snapshot {
    pub(super) fn attach(self, run: ScriptRun, stamp: Stamp) -> Result<ScriptRun, ScriptError> {
        let slots = match self {
            Self::Unavailable => None,
            Self::Stopped => Some(LaunchSnapshot {
                revision: Some(0),
                ..LaunchSnapshot::default()
            }),
            Self::Pending(receiver) => receiver.recv_timeout(TIMEOUT).ok(),
        };
        match slots {
            Some(snapshot) => {
                let run = run.with_session_capture(stamp, snapshot.active)?;
                match snapshot.revision {
                    Some(revision) => {
                        run.with_queued_launches(stamp, revision, snapshot.scene, snapshot.queued)
                    }
                    None => Ok(run),
                }
            }
            None => Ok(run),
        }
    }
}

pub(crate) struct SceneCapture {
    stamp: Stamp,
    started: Instant,
    reply: Sender<LaunchSnapshot>,
}

impl SceneCapture {
    pub(super) fn start(
        capture: &mut Option<Self>,
        playback: &mut Playback,
        session: &ProjectSession,
    ) -> Snapshot {
        if !playback.playing && !playback.has_scene_output() {
            return Snapshot::Stopped;
        }
        if capture.is_some()
            || playback
                .begin_scene_snapshot(session, SceneSnapshotOwner::Script)
                .is_err()
        {
            return Snapshot::Unavailable;
        }
        let (reply, receiver) = mpsc::channel();
        *capture = Some(Self {
            stamp: session.stamp(),
            started: Instant::now(),
            reply,
        });
        Snapshot::Pending(receiver)
    }

    pub(crate) fn poll(
        capture: &mut Option<Self>,
        playback: &mut Playback,
        session: Option<&ProjectSession>,
        ctx: &Context,
    ) {
        let Some(pending) = capture.take() else {
            return;
        };
        let Some(session) = session.filter(|session| {
            session.stamp() == pending.stamp && pending.started.elapsed() < TIMEOUT
        }) else {
            playback.discard_scene_snapshot(SceneSnapshotOwner::Script);
            return;
        };
        match playback.take_scene_snapshot(session, SceneSnapshotOwner::Script) {
            Some(Ok(active)) => {
                let _ = pending.reply.send(active);
            }
            Some(Err(())) => {}
            None => {
                *capture = Some(pending);
                ctx.request_repaint_after(Duration::from_millis(10));
            }
        }
    }
}
