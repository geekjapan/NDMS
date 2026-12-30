// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui::Context;
use ndms_engine::{MidiPreview, MixTarget, NodeId, WarpClipId};
use ndms_realtime::{Control, GraphStamp, PublishError};
use ndms_session::{AutomationTarget, ClipEnvelopeLane, ClipId, Command, ProjectSession};
use ndms_transport::TempoMap;

use crate::editor::{AutomationChange, AutomationPreview};

use super::stamp;

#[derive(Clone, Copy, PartialEq)]
struct Key {
    graph: GraphStamp,
    edit: Edit,
    rate: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Edit {
    Piano(u64),
    SlotNotes {
        track: usize,
        scene: usize,
        edit: u64,
    },
    Clip {
        target: WarpClipId,
        clip: ClipId,
        edit: u64,
    },
    MidiClip {
        track: usize,
        clip: ClipId,
        lane: ClipEnvelopeLane,
        edit: u64,
    },
    Automation {
        gesture: (eframe::egui::Id, u64),
        change: AutomationChange,
        source: AutomationSource,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum AutomationSource {
    Mixer(MixTarget),
    Controller,
    Device {
        node: NodeId,
        lane: usize,
        parameter: usize,
    },
}

impl Edit {
    fn automation(self) -> Option<AutomationSource> {
        match self {
            Self::Automation { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl Key {
    fn same_automation_drag(self, other: Self) -> bool {
        self.graph == other.graph
            && self.rate == other.rate
            && match (self.edit, other.edit) {
                (
                    Edit::Automation {
                        gesture: a, source, ..
                    },
                    Edit::Automation {
                        gesture: b,
                        source: next,
                        ..
                    },
                ) => a == b && source == next,
                (Edit::Clip { clip: a, .. }, Edit::Clip { clip: b, .. }) => a == b,
                (
                    Edit::MidiClip { clip: a, lane, .. },
                    Edit::MidiClip {
                        clip: b,
                        lane: next,
                        ..
                    },
                ) => a == b && lane == next,
                (
                    Edit::SlotNotes {
                        track: a, scene: x, ..
                    },
                    Edit::SlotNotes {
                        track: b, scene: y, ..
                    },
                ) => (a, x) == (b, y),
                _ => false,
            }
    }
}

pub(crate) struct Request<'a> {
    session: &'a ProjectSession,
    edit: Edit,
    commands: &'a [Command],
}

impl<'a> Request<'a> {
    pub(super) fn piano(session: &'a ProjectSession, edit: u64, commands: &'a [Command]) -> Self {
        let edit = if let [Command::EditSessionClip { track, scene, .. }] = commands
            && let Some(track) = session.track_index(*track)
        {
            Edit::SlotNotes {
                track,
                scene: *scene,
                edit,
            }
        } else {
            Edit::Piano(edit)
        };
        Self {
            session,
            edit,
            commands,
        }
    }

    pub(super) fn clip(
        session: &'a ProjectSession,
        clip: ClipId,
        edit: u64,
        command: &'a Command,
    ) -> Option<Self> {
        let edit = if let Some(target) = session.active_audio_clip_address(clip) {
            Edit::Clip { target, clip, edit }
        } else {
            let Command::SetClipEnvelope { lane, .. } = command else {
                return None;
            };
            Edit::MidiClip {
                track: session.active_midi_clip_track(clip)?,
                clip,
                lane: *lane,
                edit,
            }
        };
        Some(Self {
            session,
            edit,
            commands: std::slice::from_ref(command),
        })
    }

    pub(crate) fn automation(
        session: &'a ProjectSession,
        preview: &'a AutomationPreview,
    ) -> Option<Self> {
        let automated = |track, target| {
            let doc = session.document().manifest();
            let (node, strip) = if let Some(track) = track {
                let index = session.track_index(track)?;
                (NodeId::Track(index), &doc["tracks"][index])
            } else {
                (NodeId::Master, &doc["master"])
            };
            (!session
                .overridden_automation(track)
                .any(|lane| strip["automation"][lane]["target"].as_i64().unwrap_or(0) == target))
            .then_some(node)
        };
        let device = |parameter| {
            let (node, lane) = preview.device_lane?;
            Some(AutomationSource::Device {
                node,
                lane,
                parameter,
            })
        };
        let source = match preview.target {
            AutomationTarget::Volume { track } => {
                AutomationSource::Mixer(MixTarget::Volume(automated(Some(track), 0)?))
            }
            AutomationTarget::Pan { track } => {
                AutomationSource::Mixer(MixTarget::Pan(automated(Some(track), 1)?))
            }
            AutomationTarget::MasterVolume => {
                AutomationSource::Mixer(MixTarget::Volume(NodeId::Master))
            }
            AutomationTarget::MasterPan => {
                AutomationSource::Mixer(MixTarget::Pan(automated(None, 1)?))
            }
            AutomationTarget::MidiController { .. } => AutomationSource::Controller,
            AutomationTarget::Device { param, .. }
            | AutomationTarget::MasterDevice { param, .. }
            | AutomationTarget::RackAudio { param, .. }
            | AutomationTarget::RackMidi { param, .. } => device(param)?,
            AutomationTarget::RackCustom { control, .. } => device(usize::from(control.parameter))?,
            AutomationTarget::HostedDevice { parameter, .. } => {
                device(usize::try_from(parameter).ok()?)?
            }
            _ => return None,
        };
        Some(Self {
            session,
            edit: Edit::Automation {
                gesture: preview.gesture,
                change: preview.change,
                source,
            },
            commands: &preview.commands,
        })
    }
}

type Prepared = Result<MidiPreview, String>;

#[derive(Default)]
pub(crate) struct PianoPreview {
    wanted: Option<Key>,
    preparing: Option<(Option<Key>, Receiver<Prepared>)>,
    submitted: Option<Key>,
}

impl PianoPreview {
    pub(crate) fn update(
        &mut self,
        ctx: &Context,
        control: Option<&mut Control>,
        request: Option<Request<'_>>,
    ) -> Result<(), String> {
        let Some(control) = control else {
            *self = Self::default();
            return Ok(());
        };
        let audio = control.snapshot();
        let request = request.filter(|request| {
            if audio.stamp != stamp(request.session) || control.count_in_pending() {
                return false;
            }
            match request.edit.automation() {
                // Nota sends lane controllers only while the transport rolls.
                Some(AutomationSource::Controller) => return audio.playing,
                Some(_) => return true,
                None => {}
            }
            let session_clip = matches!(
                request.edit,
                Edit::Clip {
                    target: WarpClipId::Session { .. },
                    ..
                } | Edit::SlotNotes { .. }
            );
            if session_clip {
                audio.session_slots_active || audio.active_scene.is_some()
            } else {
                !audio.session_slots_active
                    && audio.pending_scene.is_none()
                    && audio.active_scene.is_none()
            }
        });
        let wanted = request.as_ref().map(|request| Key {
            graph: stamp(request.session),
            edit: request.edit,
            rate: audio.sample_rate,
        });
        if self.wanted != wanted {
            if !self
                .wanted
                .zip(wanted)
                .is_some_and(|(before, after)| before.same_automation_drag(after))
            {
                control.cancel_midi_preview();
                if let Some((key, _)) = &mut self.preparing {
                    *key = None;
                }
                self.submitted = None;
            }
            self.wanted = wanted;
        }

        if let Some((key, result)) = &self.preparing {
            let result = match result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    Err("The playback preview worker stopped.".into())
                }
            };
            let key = *key;
            self.preparing = None;
            if let Some(key) = key
                && wanted.is_some_and(|wanted| key == wanted || key.same_automation_drag(wanted))
            {
                match control.preview_midi(key.graph, result?) {
                    Ok(()) => self.submitted = Some(key),
                    Err(PublishError::Full) => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        if !control.midi_preview_wanted() {
            self.submitted = None;
        }
        if let Some(submitted) = self.submitted
            && control.midi_preview_rejected()
        {
            control.cancel_midi_preview();
            // CV or a missing approval can leave a valid device lane with no curve to audition.
            if matches!(
                submitted.edit.automation(),
                Some(AutomationSource::Device { .. })
            ) {
                return Ok(());
            }
            return Err(
                "Playback preview is unavailable for the current graph or transport state.".into(),
            );
        }
        if let Some(request) = request
            && let Some(key) = wanted
            && self.submitted != Some(key)
        {
            let snapshot = request.session.command_snapshot();
            let mut commands = request.commands.to_vec();
            if let Edit::Clip {
                target: WarpClipId::Session { track, scene },
                clip,
                ..
            } = key.edit
            {
                let track = request
                    .session
                    .track_id(track)
                    .ok_or("Missing Session preview track")?;
                commands = vec![Command::EditSessionClip {
                    track,
                    scene,
                    clip,
                    edits: commands,
                }];
            }
            let manual_tempo = request.session.manual_tempo_bpm();
            let ctx = ctx.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::Builder::new()
                .name("ndms-playback-preview".into())
                .spawn(move || {
                    let result = snapshot
                        .preview(&commands)
                        .map_err(|error| error.to_string())
                        .and_then(|candidate| {
                            match key.edit {
                                Edit::SlotNotes { track, scene, .. } => {
                                    MidiPreview::prepare_slot_notes(
                                        candidate.document(),
                                        key.rate,
                                        track,
                                        scene,
                                    )
                                }
                                Edit::Clip { target, .. } => {
                                    MidiPreview::prepare_clip_envelopes_at(
                                        candidate.document(),
                                        key.rate,
                                        target,
                                    )
                                }
                                // Velocity changes the notes, so it stages the whole schedule.
                                Edit::MidiClip {
                                    track,
                                    lane: ClipEnvelopeLane::Volume,
                                    ..
                                } => MidiPreview::prepare_midi_clip_volume(
                                    candidate.document(),
                                    key.rate,
                                    manual_tempo,
                                    track,
                                ),
                                Edit::Automation {
                                    source: AutomationSource::Mixer(target),
                                    ..
                                } => MidiPreview::prepare_track_automation(
                                    candidate.document(),
                                    key.rate,
                                    target,
                                ),
                                Edit::Automation {
                                    source:
                                        AutomationSource::Device {
                                            node,
                                            lane,
                                            parameter,
                                        },
                                    ..
                                } => MidiPreview::prepare_device_automation(
                                    candidate.document(),
                                    key.rate,
                                    manual_tempo,
                                    node,
                                    lane,
                                    parameter,
                                ),
                                Edit::Automation {
                                    source: AutomationSource::Controller,
                                    ..
                                } => MidiPreview::prepare_controller_automation(
                                    candidate.document(),
                                    key.rate,
                                    manual_tempo,
                                ),
                                _ if let Some(bpm) = manual_tempo => TempoMap::constant(bpm)
                                    .map_err(ndms_engine::RenderError::from)
                                    .and_then(|tempo| {
                                        MidiPreview::prepare_at_tempo(
                                            candidate.document(),
                                            key.rate,
                                            &tempo,
                                        )
                                    }),
                                _ => MidiPreview::prepare(candidate.document(), key.rate),
                            }
                            .map_err(|error| error.to_string())
                        });
                    if sender.send(result).is_ok() {
                        ctx.request_repaint();
                    }
                })
                .map_err(|error| error.to_string())?;
            self.preparing = Some((Some(key), receiver));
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
    fn held_note_survives_preview_and_cancel_of_a_future_note() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":8,"notes":[
                        {"pitch":60,"start":0,"length":6,"velocity":0.8}
                    ]}
                ]}
            ]}))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let commands = [Command::TransformMidiNotes {
            clip,
            changes: Vec::new(),
            additions: vec![(
                None,
                SessionNote {
                    pitch: 72,
                    start: 7.0,
                    length: 0.5,
                    velocity: 0.85,
                    articulation: 0,
                },
            )],
        }];
        let prepare = || {
            connect(
                Renderer::prepare(session.document(), 48_000).unwrap(),
                stamp(&session),
            )
        };
        let (mut control, mut audio) = prepare();
        let (mut reference, mut plain) = prepare();
        control.play();
        reference.play();
        let mut compare = || {
            let mut actual = [[0.0; 2]; 512];
            let mut expected = actual;
            audio.process(&mut actual);
            plain.process(&mut expected);
            assert!(expected.iter().flatten().any(|s| s.abs() > 1e-3));
            assert!(actual == expected, "preview interrupted the held voice");
        };
        for _ in 0..10 {
            compare();
        }
        let ctx = Context::default();
        let mut preview = PianoPreview::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while preview.submitted.is_none() {
            preview
                .update(
                    &ctx,
                    Some(&mut control),
                    Some(Request::piano(&session, 1, &commands)),
                )
                .unwrap();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        compare();
        assert!(!control.midi_preview_rejected());
        preview.update(&ctx, Some(&mut control), None).unwrap();
        compare();
        assert!(!session.can_undo());

        for step in 0..3 {
            let before = crate::playback::RoutingEdit::before(&session);
            let old = session.document().clone();
            let revision = session.stamp();
            match step {
                0 => session.apply(revision, &commands),
                1 => session.undo(revision),
                _ => session.redo(revision),
            }
            .unwrap();
            assert!(matches!(
                crate::Desktop::classify_edit(Some(before), &session),
                crate::playback::GraphChange::Edit
            ));
            control
                .publish_edit(
                    stamp(&session),
                    Renderer::prepare(session.document(), 48_000).unwrap(),
                    ndms_engine::GraphMap::in_place(&old, session.document()),
                )
                .unwrap();
            compare();
            assert_eq!(control.snapshot().stamp, stamp(&session));
        }
    }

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
            .update(
                &ctx,
                Some(&mut control),
                Some(Request::piano(&session, 1, std::slice::from_ref(&command))),
            )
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
                .update(
                    &ctx,
                    Some(&mut control),
                    Some(Request::piano(&session, 2, std::slice::from_ref(&command))),
                )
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
    #[test]
    fn audio_clip_envelope_preview_changes_rolling_pcm_then_restores_it() {
        check_clip_preview(false);
    }

    #[test]
    fn session_clip_envelope_preview_follows_the_scene_and_rolls_back_without_an_edit() {
        check_clip_preview(true);
    }

    fn check_clip_preview(session_slot: bool) {
        let dir = tempfile::tempdir().unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25]; 480_000],
        }
        .write_wav_with_channels(&dir.path().join("synthetic.wav"), 2)
        .unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"audioClips":[
            {"sample":"synthetic.wav","startBeat":0,"lengthFrames":480000,"active":false},
            {"sample":"synthetic.wav","startBeat":0,"lengthFrames":480000}
        ]}]);
        if session_slot {
            manifest["sceneCount"] = json!(5);
            // Manifest order intentionally differs from the prepared slot order.
            let row = &mut manifest["tracks"][0];
            let mut clip = row["audioClips"][1].clone();
            clip["gain"] = json!(0.5);
            row["sessionSlots"] = json!([
                {"scene":4, "lengthBeats":8, "quant":0, "loop":true, "audio":clip},
                {"scene":0, "lengthBeats":8, "quant":0, "loop":true, "audio":row["audioClips"][1]}
            ]);
        }
        std::fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
        let session = ProjectSession::new(ProjectDocument::open(dir.path()).unwrap());
        let track = session.track_id(0).unwrap();
        let inactive = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        assert!(session.active_audio_clip_address(inactive).is_none());
        let clip = if session_slot {
            session.session_clip_id(track, 4).unwrap()
        } else {
            session.clip_id(track, ClipKind::Audio, 1).unwrap()
        };
        let command = Command::SetClipEnvelope {
            clip,
            lane: ndms_session::ClipEnvelopeLane::Volume,
            points: vec![ndms_session::ClipEnvelopePoint {
                beat: 0.0,
                value: 0.25,
                curve: 0.0,
            }],
        };
        let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let (mut control, mut audio) = connect(renderer, stamp(&session));
        control.play();
        if session_slot {
            control.queue_slot(stamp(&session), 0, 4).unwrap();
        }
        let ctx = Context::default();
        let mut preview = PianoPreview::default();
        let mut samples = [[0.0; 2]; 128];
        for _ in 0..3 {
            audio.process(&mut samples);
        }
        let before = samples[0];
        let expected = if session_slot { 0.125 } else { 0.25 } * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            (before[0] - expected).abs() < 1e-6 && (before[1] + expected).abs() < 1e-6,
            "{before:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            preview
                .update(
                    &ctx,
                    Some(&mut control),
                    Request::clip(&session, clip, 1, &command),
                )
                .unwrap();
            audio.process(&mut samples);
            if (samples[0][0] - before[0] * 0.25).abs() < 1e-6 {
                assert!((samples[0][1] - before[1] * 0.25).abs() < 1e-6);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "clip preview never reached playback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        preview.update(&ctx, Some(&mut control), None).unwrap();
        audio.process(&mut samples);
        assert_eq!(samples[0], before);
        assert!(!session.can_undo());
    }

    // ClipEnvelopeEditor writes every step of a drag live, so a held note follows the pointer.
    #[test]
    fn midi_clip_envelope_previews_change_the_sound_and_leave_no_edit() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":32,"notes":[
                        {"pitch":60,"start":0,"length":30,"velocity":0.8}
                    ]}
                ]},
                {"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":32,"notes":[
                        {"pitch":67,"start":0,"length":30,"velocity":0.8}
                    ]}
                ]}
            ]}))
            .unwrap();
        let session = ProjectSession::new(doc);
        let clip = session
            .clip_id(session.track_id(0).unwrap(), ClipKind::Midi, 0)
            .unwrap();
        for lane in [ClipEnvelopeLane::Volume, ClipEnvelopeLane::Velocity] {
            let command = Command::SetClipEnvelope {
                clip,
                lane,
                points: vec![ndms_session::ClipEnvelopePoint {
                    beat: 0.0,
                    value: 0.25,
                    curve: 0.0,
                }],
            };
            let render = |document: &ProjectDocument| {
                let renderer = Renderer::prepare(document, 48_000).unwrap();
                let (mut control, audio) = connect(renderer, stamp(&session));
                control.play();
                (control, audio)
            };
            // Restarting from the top gives every take the same attack.
            let take = |control: &mut ndms_realtime::Control,
                        audio: &mut ndms_realtime::AudioEndpoint| {
                control.seek_beat(0.0);
                let mut sound = vec![[0.0; 2]; 4_800];
                for block in sound.chunks_mut(480) {
                    audio.process(block);
                }
                sound
            };
            let (mut control, mut audio) = render(session.document());
            let before = take(&mut control, &mut audio);
            let written = session
                .preview(session.stamp(), std::slice::from_ref(&command))
                .unwrap();
            let (mut other, mut plain) = render(written.document());
            let expected = take(&mut other, &mut plain);
            assert!(before != expected);
            let ctx = Context::default();
            let mut preview = PianoPreview::default();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                preview
                    .update(
                        &ctx,
                        Some(&mut control),
                        Request::clip(&session, clip, 1, &command),
                    )
                    .unwrap();
                if take(&mut control, &mut audio) == expected {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "clip preview never reached playback"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(!control.midi_preview_rejected());
            preview.update(&ctx, Some(&mut control), None).unwrap();
            assert!(take(&mut control, &mut audio) == before);
            assert!(!session.can_undo());
        }
    }
}
