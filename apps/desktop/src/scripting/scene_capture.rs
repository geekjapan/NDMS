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
        if (!playback.playing && !playback.has_scene_output())
            || playback.has_nothing_to_launch(session)
        {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn f2228_a_playing_song_with_nothing_to_launch_captures_no_slots() {
        for (tracks, launchable) in [
            (json!([{"type":2,"returnIndex":0}]), false),
            // An empty audio track can launch what is recorded into it, so the clock is read.
            (json!([{"type":0}]), true),
            (json!([{"type":1,"instrument":{"kind":0}}]), true),
        ] {
            let document = ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"sceneCount":2,"tracks":tracks,
                    "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":4}
                }))
                .unwrap();
            let session = ProjectSession::new(document);
            let mut playback = Playback::default();
            playback.connect_recording_test_clock(&session);
            playback.play_recording_test_clock();
            let mut capture = None;
            let snapshot = SceneCapture::start(&mut capture, &mut playback, &session);
            assert_eq!(matches!(snapshot, Snapshot::Pending(_)), launchable);
            assert_eq!(matches!(snapshot, Snapshot::Stopped), !launchable);
            assert_eq!(capture.is_some(), launchable);
        }
    }
}
