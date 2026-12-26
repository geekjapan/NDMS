// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{LiveMidiEvent, MixTarget, NodeId};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_realtime::{Control, LiveMidiSubmitError};
use ndms_remote::{Fader, HostAction, HostCapabilities, RemoteEvent};
use ndms_session::ProjectSession;

use super::{Playback, array, stamp};

impl Playback {
    pub(crate) fn remote_capabilities(&self, session: &ProjectSession) -> HostCapabilities {
        let ready = self.studio_ready(session);
        let notes = ready
            && array(&session.document().manifest()["tracks"])
                .iter()
                .any(|track| track["type"] == 1);
        HostCapabilities {
            notes,
            expression: notes,
            cc: notes,
            scenes: ready,
            master_volume: true,
            transport_loop: true,
            metronome: true,
            ..Default::default()
        }
    }

    pub(crate) fn remote_meters(&self, session: &ProjectSession) -> (Vec<[f32; 2]>, [f32; 2]) {
        let (tracks, main) = self.mixer_meters(session);
        (tracks.to_vec(), main)
    }

    pub(crate) fn remote_input(&mut self, session: &ProjectSession, event: &RemoteEvent) {
        if let Some(output) = &mut self.output
            && let Err(error) = enqueue(output.control(), session, event)
        {
            self.error = Some(format!("Remote MIDI input was dropped. {error}"));
        }
    }

    pub(crate) fn apply_mix_previews(
        &mut self,
        session: &ProjectSession,
        touches: &[(Fader, f64)],
    ) {
        if let Some(output) = &mut self.output {
            let control = output.control();
            // Keep the audible touch until its committed graph arrives, unless preparation failed.
            if !preview_mix(control, session, touches) && self.pending.is_none() {
                control.clear_mix_previews();
            }
        }
    }

    pub(crate) fn clear_mix_previews(&mut self) {
        if let Some(output) = &mut self.output {
            output.control().clear_mix_previews();
        }
    }
}

fn preview_mix(control: &mut Control, session: &ProjectSession, touches: &[(Fader, f64)]) -> bool {
    let values = touches
        .iter()
        .filter_map(|&(target, value)| {
            let target = match target {
                Fader::Volume(track) => {
                    MixTarget::Volume(NodeId::Track(session.track_index(track)?))
                }
                Fader::Pan(track) => MixTarget::Pan(NodeId::Track(session.track_index(track)?)),
                Fader::MasterVolume => MixTarget::Volume(NodeId::Master),
            };
            Some((target, value as f32))
        })
        .collect::<Vec<_>>();
    control.preview_mix(stamp(session), &values)
}

fn enqueue(
    control: &mut Control,
    session: &ProjectSession,
    event: &RemoteEvent,
) -> Result<(), LiveMidiSubmitError> {
    let graph = stamp(session);
    if event.generation != graph.generation || event.connection >= (1 << 54) {
        return Err(LiveMidiSubmitError::Stale);
    }
    // Keep 101 for remote voices separate from live controllers and scheduled keyswitches.
    let note_id = |pitch: u8| 0xa000_0000_0000_0000 | (event.connection << 7) | u64::from(pitch);
    let (track, channel, kind) = match event.action {
        HostAction::NoteOn {
            track,
            pitch,
            velocity,
        } => (
            track,
            0,
            MidiEventKind::NoteOn {
                note_id: note_id(pitch),
                pitch,
                velocity: (velocity * 127.0).round().clamp(1.0, 127.0) as u8,
            },
        ),
        HostAction::NoteOff { track, pitch } => (
            track,
            0,
            MidiEventKind::NoteOff {
                note_id: note_id(pitch),
                pitch,
                velocity: 0,
            },
        ),
        HostAction::Expression {
            track,
            pitch,
            dimension,
            value,
        } => {
            let dimension = match dimension {
                0 => ExpressionDimension::Pitch,
                1 => ExpressionDimension::Pressure,
                2 => ExpressionDimension::Timbre,
                _ => return Err(LiveMidiSubmitError::Stale),
            };
            (
                track,
                0,
                MidiEventKind::Expression {
                    note_id: note_id(pitch),
                    pitch,
                    dimension,
                    value: value as f32,
                },
            )
        }
        HostAction::ControlChange {
            track,
            channel: channel @ 1..=16,
            cc,
            value,
        } => (
            track,
            channel - 1,
            MidiEventKind::ControlChange {
                controller: cc,
                value,
            },
        ),
        _ => return Err(LiveMidiSubmitError::Stale),
    };
    let track = session
        .track_index(track)
        .ok_or(LiveMidiSubmitError::Stale)?;
    let target = &session.document().manifest()["tracks"][track];
    if target["type"] != 1 {
        return Err(LiveMidiSubmitError::Stale);
    }
    if !matches!(kind, MidiEventKind::NoteOff { .. })
        && ndms_session::MidiInputRouting::from_track(target).channels_for(None) & (1 << channel)
            == 0
    {
        return Ok(());
    }
    let wire = MidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel,
        kind,
    };
    let message = if matches!(kind, MidiEventKind::ControlChange { .. }) {
        LiveMidiEvent::addressed_controller(wire)
    } else {
        LiveMidiEvent::new(wire)
    };
    let result = control.enqueue_live_midi(graph, &[message]);
    if result == Err(LiveMidiSubmitError::Full)
        && matches!(
            kind,
            MidiEventKind::NoteOff { .. }
                | MidiEventKind::ControlChange {
                    controller: 64 | 66 | 69,
                    value: 0..=63
                }
        )
    {
        // A dropped release must not leave an instrument sounding.
        control.seek(control.snapshot().position);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::{LIVE_MIDI_CAPACITY, Renderer};
    use ndms_project::ProjectDocument;
    use ndms_realtime::{AudioEndpoint, connect};
    use serde_json::json;

    fn setup() -> (ProjectSession, Control, AudioEndpoint) {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0}}]
                }))
                .unwrap(),
        );
        let (control, audio) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            stamp(&session),
        );
        (session, control, audio)
    }

    fn render(audio: &mut AudioEndpoint, blocks: usize) -> f32 {
        let mut output = [[0.0; 2]; 128];
        for _ in 0..blocks {
            audio.process(&mut output);
        }
        output.iter().flatten().map(|x| x.abs()).fold(0.0, f32::max)
    }

    #[test]
    fn remote_fader_touches_change_live_audio_without_editing_the_song() {
        let (session, mut control, mut audio) = setup();
        let track = session.track_id(0).unwrap();
        enqueue(
            &mut control,
            &session,
            &RemoteEvent {
                connection: 1,
                generation: session.stamp().generation,
                action: HostAction::NoteOn {
                    track,
                    pitch: 60,
                    velocity: 0.8,
                },
            },
        )
        .unwrap();
        assert!(render(&mut audio, 4) > 1e-3);
        for fader in [Fader::Volume(track), Fader::MasterVolume] {
            assert!(preview_mix(&mut control, &session, &[(fader, 0.0)]));
            assert_eq!(render(&mut audio, 2), 0.0);
            control.clear_mix_previews();
            assert!(render(&mut audio, 2) > 1e-3);
        }
        // A remote touch follows the scripted fader in the same block. Releasing
        // the touch restores the script; stopping the script restores the project.
        let script = (Fader::Volume(track), 0.0);
        let finger = (Fader::Volume(track), 0.8);
        assert!(preview_mix(&mut control, &session, &[script, finger]));
        assert!(render(&mut audio, 2) > 1e-3);
        assert!(preview_mix(&mut control, &session, &[script]));
        assert_eq!(render(&mut audio, 2), 0.0);
        assert!(preview_mix(&mut control, &session, &[]));
        assert!(render(&mut audio, 2) > 1e-3);
        assert!(preview_mix(
            &mut control,
            &session,
            &[(Fader::Pan(track), -1.0)]
        ));
        let mut frames = [[0.0; 2]; 128];
        audio.process(&mut frames);
        assert!(frames.iter().any(|frame| frame[0].abs() > 1e-3));
        assert!(frames.iter().all(|frame| frame[1].abs() < 1e-6));
        assert!(!session.can_undo());
    }

    #[test]
    fn same_pitch_release_expression_and_sustain_follow_client_ownership() {
        let (session, mut control, mut audio) = setup();
        let track = session.track_id(0).unwrap();
        let mut send = |connection, action| {
            enqueue(
                &mut control,
                &session,
                &RemoteEvent {
                    connection,
                    generation: session.stamp().generation,
                    action,
                },
            )
            .unwrap()
        };
        let on = HostAction::NoteOn {
            track,
            pitch: 69,
            velocity: 0.72,
        };
        let off = HostAction::NoteOff { track, pitch: 69 };
        let pedal = |value| HostAction::ControlChange {
            track,
            channel: 1,
            cc: 64,
            value,
        };
        send(1, on.clone());
        send(2, on);
        send(
            1,
            HostAction::Expression {
                track,
                pitch: 69,
                dimension: 0,
                value: 1.0,
            },
        );
        assert!(render(&mut audio, 4) > 1e-3);
        send(1, off.clone());
        assert!(render(&mut audio, 1300) > 1e-3);
        send(2, pedal(127));
        send(2, off);
        assert!(render(&mut audio, 1300) > 1e-3);
        send(2, pedal(0));
        assert!(render(&mut audio, 1300) < 1e-6);
        assert!(!control.snapshot().playing);
        assert_eq!(control.live_midi_stats().rejected_batches, 0);
    }

    #[test]
    fn stale_or_saturated_input_does_not_strand_a_voice() {
        let (session, mut control, mut audio) = setup();
        let track = session.track_id(0).unwrap();
        let mut event = RemoteEvent {
            connection: 1,
            generation: session.stamp().generation,
            action: HostAction::NoteOn {
                track,
                pitch: 69,
                velocity: 0.8,
            },
        };
        event.generation += 1;
        assert_eq!(
            enqueue(&mut control, &session, &event),
            Err(LiveMidiSubmitError::Stale)
        );
        assert_eq!(render(&mut audio, 1), 0.0);
        event.generation -= 1;
        enqueue(&mut control, &session, &event).unwrap();
        assert!(render(&mut audio, 4) > 1e-3);
        event.action = HostAction::ControlChange {
            track,
            channel: 1,
            cc: 17,
            value: 1,
        };
        for _ in 0..LIVE_MIDI_CAPACITY {
            enqueue(&mut control, &session, &event).unwrap();
        }
        event.action = HostAction::NoteOff { track, pitch: 69 };
        assert_eq!(
            enqueue(&mut control, &session, &event),
            Err(LiveMidiSubmitError::Full)
        );
        assert_eq!(render(&mut audio, 1), 0.0);
        assert_eq!(
            control.live_midi_stats().stale_batches,
            LIVE_MIDI_CAPACITY as u64
        );
    }
}
