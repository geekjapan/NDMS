// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::Context;
use ndms_engine::MidiPreview;
use ndms_realtime::{Control, GraphStamp};
use ndms_session::{Command, ProjectSession};

use super::stamp;

#[derive(Clone, Copy, PartialEq)]
struct Key {
    graph: GraphStamp,
    edit: u64,
    rate: f64,
}

type Prepared = Result<MidiPreview, String>;

#[derive(Default)]
pub(super) struct PianoPreview {
    wanted: Option<Key>,
    preparing: Option<(Key, Receiver<Prepared>)>,
    submitted: bool,
}

impl PianoPreview {
    pub(super) fn update(
        &mut self,
        ctx: &Context,
        control: Option<&mut Control>,
        request: Option<(&ProjectSession, u64, &Command)>,
    ) -> Result<(), String> {
        let Some(control) = control else {
            *self = Self::default();
            return Ok(());
        };
        let audio = control.snapshot();
        let request = request.filter(|(session, _, _)| {
            audio.stamp == stamp(session)
                && !audio.session_slots_active
                && audio.pending_scene.is_none()
                && audio.active_scene.is_none()
                && !control.count_in_pending()
        });
        let wanted = request.map(|(session, edit, _)| Key {
            graph: stamp(session),
            edit,
            rate: audio.sample_rate,
        });
        if self.wanted != wanted {
            control.cancel_midi_preview();
            self.wanted = wanted;
            self.submitted = false;
        }

        if let Some((key, result)) = &self.preparing {
            let result = match result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Err("The piano preview worker stopped.".into()),
            };
            let key = *key;
            self.preparing = None;
            if wanted == Some(key) {
                self.submitted = true;
                control
                    .preview_midi(key.graph, result?)
                    .map_err(|error| error.to_string())?;
            }
        }
        if self.submitted && control.midi_preview_rejected() {
            control.cancel_midi_preview();
            return Err("Piano preview unavailable while live MIDI or Session is active, or when the edit exceeds the graph's MIDI capacity.".into());
        }
        if let Some((session, _, command)) = request
            && let Some(key) = wanted
            && !self.submitted
        {
            let snapshot = session.command_snapshot();
            let command = command.clone();
            let ctx = ctx.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::Builder::new()
                .name("ndms-piano-preview".into())
                .spawn(move || {
                    let result = snapshot
                        .preview(&[command])
                        .map_err(|error| error.to_string())
                        .and_then(|candidate| {
                            MidiPreview::prepare(candidate.document(), key.rate)
                                .map_err(|error| error.to_string())
                        });
                    if sender.send(result).is_ok() {
                        ctx.request_repaint();
                    }
                })
                .map_err(|error| error.to_string())?;
            self.preparing = Some((key, receiver));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::connect;
    use ndms_session::{ClipKind, SessionNote};
    use serde_json::json;

    use super::*;

    #[test]
    fn stale_worker_completion_cannot_restart_a_cancelled_preview() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":4,"notes":[]}
                ]}
            ]}))
            .unwrap();
        let session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let command = Command::TransformMidiNotes {
            clip,
            changes: Vec::new(),
            additions: vec![(
                None,
                SessionNote {
                    pitch: 60,
                    start: 0.0,
                    length: 4.0,
                    velocity: 0.85,
                    articulation: 0,
                },
            )],
        };
        let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let (mut control, mut audio) = connect(renderer, stamp(&session));
        let mut samples = [[0.0; 2]; 128];
        control.play();
        let ctx = Context::default();
        let mut piano = PianoPreview::default();

        piano
            .update(&ctx, Some(&mut control), Some((&session, 1, &command)))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            piano.update(&ctx, Some(&mut control), None).unwrap();
            audio.process(&mut samples);
            assert!(samples.iter().flatten().all(|&sample| sample == 0.0));
            if piano.preparing.is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "stale preview was never retired");
            std::thread::sleep(Duration::from_millis(1));
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            piano
                .update(&ctx, Some(&mut control), Some((&session, 2, &command)))
                .unwrap();
            audio.process(&mut samples);
            if samples.iter().flatten().any(|sample| sample.abs() > 1e-3) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "current preview never reached playback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        piano.update(&ctx, Some(&mut control), None).unwrap();
        audio.process(&mut samples);
        assert!(samples.iter().flatten().all(|sample| sample.abs() < 1e-6));
        assert!(!session.can_undo());
    }
}
