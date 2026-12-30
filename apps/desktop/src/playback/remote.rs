// SPDX-License-Identifier: AGPL-3.0-only

mod input;

pub(super) use input::Input;

use ndms_engine::{MixTarget, NodeId};
use ndms_realtime::Control;
use ndms_remote::{Fader, HostCapabilities, RemoteEvent};
use ndms_session::{AutomationTarget, ProjectSession, TrackId};
use std::collections::{BTreeMap, BTreeSet};

use super::held_keys::Live;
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

    pub(crate) fn remote_slot_positions(&self, session: &ProjectSession) -> BTreeMap<TrackId, u64> {
        if !self.studio_ready(session) {
            return BTreeMap::new();
        }
        self.slots
            .iter()
            .filter_map(|(&index, slot)| {
                Some((session.track_id(index)?, slot.position_millibeats?))
            })
            .collect()
    }

    /// The notes of the clips that play on these tracks now, from the song and from launched
    /// slots (Nota RemoteHub.State.cs 372-400).
    pub(crate) fn clip_notes(
        &self,
        session: &ProjectSession,
        tracks: &BTreeSet<TrackId>,
    ) -> BTreeMap<TrackId, BTreeSet<u8>> {
        let playing = self.snapshot.filter(|snapshot| snapshot.playing);
        let Some(snapshot) = playing.filter(|_| self.studio_ready(session)) else {
            return BTreeMap::new();
        };
        let document = session.document();
        let notes = |&track: &TrackId| {
            let index = session.track_index(track)?;
            let row = &document.manifest()["tracks"][index];
            if row["type"] != 1 {
                return None;
            }
            let mut pitches = BTreeSet::new();
            let mut sound = |beat: f64, start: f64, length: f64, pitch: f64| {
                if (start..start + length).contains(&beat) {
                    pitches.insert(pitch.clamp(0.0, 127.0) as u8);
                }
            };
            let clips = array(&row["midiClips"]).iter().enumerate();
            for (clip, value) in clips.filter(|_| snapshot.arrangement_active) {
                let beat = self.beat - value["startBeat"].as_f64().unwrap_or(0.0);
                let length = value["lengthBeats"].as_f64().unwrap_or(0.0);
                if value["active"] == false || !(0.0..length).contains(&beat) {
                    continue;
                }
                let notes = document.arrangement_midi_notes(index, clip);
                for note in notes.into_iter().flatten() {
                    let start = note.start.unwrap_or(0.0);
                    let pitch = note.pitch.unwrap_or(60.0);
                    sound(beat, start, note.length.unwrap_or(0.0), pitch);
                }
            }
            if let Some(slot) = self.slots.get(&index)
                && let (Some(scene), Some(position)) = (slot.active, slot.position_millibeats)
                && let Some(clip) = array(&row["sessionSlots"])
                    .iter()
                    .find(|clip| clip["scene"].as_u64() == Some(scene as u64))
            {
                for note in array(&clip["notes"]) {
                    let number = |key, missing| note[key].as_f64().unwrap_or(missing);
                    let (start, length) = (number("start", 0.0), number("length", 0.0));
                    sound(
                        position as f64 / 1000.0,
                        start,
                        length,
                        number("pitch", 60.0),
                    );
                }
            }
            Some((track, pitches))
        };
        tracks.iter().filter_map(notes).collect()
    }

    pub(crate) fn remote_meters(&self, session: &ProjectSession) -> (Vec<[f32; 2]>, [f32; 2]) {
        if self.studio_ready(session)
            && let Some(snapshot) = self.snapshot
        {
            (self.remote_levels.clone(), snapshot.peak)
        } else {
            (Vec::new(), [0.0; 2])
        }
    }

    pub(crate) fn remote_input(
        &mut self,
        session: &ProjectSession,
        event: &RemoteEvent,
        recording: &mut crate::record::RecordingState,
    ) {
        let host_time = event.host_time.unwrap_or_else(super::typing::host_time);
        let order = self.live_graph(session).map(|graph| graph.order().to_vec());
        let mut live = self.output.as_mut().map(|output| Live {
            control: output.control(),
            keys: &mut self.held_keys,
        });
        if let (Some(live), Some(order)) = (&mut live, &order) {
            live.follow_graph(order);
        }
        let result = input::route(
            &mut self.remote_input,
            live,
            |input, wire| {
                if recording.capturing() {
                    recording.record_virtual_midi(host_time, input, wire);
                }
            },
            session,
            event,
            host_time,
        );
        if let Err(error) = result {
            self.error = Some(format!("Remote MIDI input was dropped. {error}"));
        }
    }

    pub(crate) fn apply_mix_previews(
        &mut self,
        session: &ProjectSession,
        touches: &[(Fader, f64)],
        master_pan: Option<f32>,
    ) {
        let mut values = Vec::new();
        let mut held_pan = None;
        for &(target, value) in &self.held_mix {
            match target {
                AutomationTarget::Volume { track } => values.push((Fader::Volume(track), value)),
                AutomationTarget::Pan { track } => values.push((Fader::Pan(track), value)),
                AutomationTarget::MasterVolume => values.push((Fader::MasterVolume, value)),
                AutomationTarget::MasterPan => held_pan = Some(value as f32),
                _ => {}
            }
        }
        // The last value for a fader wins, so a live touch moves a held one.
        values.extend_from_slice(touches);
        let master_pan = master_pan.or(held_pan);
        if let Some(output) = &mut self.output {
            let control = output.control();
            // Keep the audible touch until its committed graph arrives, unless preparation failed.
            if !preview_mix(control, session, &values, master_pan) && self.pending.is_none() {
                control.clear_mix_previews();
            }
        }
    }

    /// Whether the running graph can stand for the next revision once `hold_mix` moves its faders.
    pub(crate) fn can_hold_mix(&self, session: &ProjectSession) -> bool {
        self.output.is_some()
            && self.graph_target == Some(stamp(session))
            && self.pending.is_none()
            && self.hosted_install.is_none()
            && self.custom_replacement.is_none()
            && self.unpublished_edit.is_none()
            && self.listener_graph.transport.is_empty()
    }

    /// Keep these faders on the running graph until the next graph brings its own values.
    pub(crate) fn hold_mix(&mut self, faders: Vec<(AutomationTarget, f64)>) {
        self.held_mix
            .retain(|(held, _)| faders.iter().all(|(target, _)| target != held));
        self.held_mix.extend(faders);
    }

    pub(crate) fn clear_mix_previews(&mut self) {
        if let Some(output) = &mut self.output {
            output.control().clear_mix_previews();
        }
    }
}

pub(crate) fn preview_mix(
    control: &mut Control,
    session: &ProjectSession,
    touches: &[(Fader, f64)],
    master_pan: Option<f32>,
) -> bool {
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
        .chain(master_pan.map(|pan| (MixTarget::Pan(NodeId::Master), pan)))
        .collect::<Vec<_>>();
    control.preview_mix(stamp(session), &values)
}

#[cfg(test)]
mod tests {
    use super::super::held_keys::HeldKeys;
    use super::*;
    use ndms_engine::{LIVE_MIDI_CAPACITY, Renderer};
    use ndms_project::ProjectDocument;
    use ndms_realtime::{AudioEndpoint, LiveMidiSubmitError, connect};
    use ndms_remote::HostAction;
    use serde_json::json;

    fn enqueue(
        (input, held): &mut (Input, HeldKeys),
        control: &mut Control,
        session: &ProjectSession,
        event: &RemoteEvent,
    ) -> Result<(), LiveMidiSubmitError> {
        input::route(input, Some(held.on(control)), |_, _| {}, session, event, 0)
    }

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
        let mut input = <(Input, HeldKeys)>::default();
        let track = session.track_id(0).unwrap();
        enqueue(
            &mut input,
            &mut control,
            &session,
            &RemoteEvent {
                host_time: None,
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
            assert!(preview_mix(&mut control, &session, &[(fader, 0.0)], None));
            assert_eq!(render(&mut audio, 2), 0.0);
            control.clear_mix_previews();
            assert!(render(&mut audio, 2) > 1e-3);
        }
        // A remote touch follows the scripted fader in the same block. Releasing
        // the touch restores the script; stopping the script restores the project.
        let script = (Fader::Volume(track), 0.0);
        let finger = (Fader::Volume(track), 0.8);
        assert!(preview_mix(&mut control, &session, &[script, finger], None));
        assert!(render(&mut audio, 2) > 1e-3);
        assert!(preview_mix(&mut control, &session, &[script], None));
        assert_eq!(render(&mut audio, 2), 0.0);
        assert!(preview_mix(&mut control, &session, &[], None));
        assert!(render(&mut audio, 2) > 1e-3);
        assert!(preview_mix(
            &mut control,
            &session,
            &[(Fader::Pan(track), -1.0)],
            None,
        ));
        let mut frames = [[0.0; 2]; 128];
        audio.process(&mut frames);
        assert!(frames.iter().any(|frame| frame[0].abs() > 1e-3));
        assert!(frames.iter().all(|frame| frame[1].abs() < 1e-6));
        assert!(!session.can_undo());
    }

    #[test]
    fn remote_pad_retrigger_and_final_release_can_share_audio_blocks() {
        let (session, mut control, mut audio) = setup();
        let mut input = <(Input, HeldKeys)>::default();
        let track = session.track_id(0).unwrap();
        let on = HostAction::NoteOn {
            track,
            pitch: 60,
            velocity: 0.8,
        };
        let off = HostAction::NoteOff { track, pitch: 60 };
        let mut send = |control: &mut Control, action| {
            enqueue(
                &mut input,
                control,
                &session,
                &RemoteEvent {
                    host_time: None,
                    connection: 1,
                    generation: session.stamp().generation,
                    action,
                },
            )
            .unwrap()
        };
        send(&mut control, on.clone());
        assert!(render(&mut audio, 4) > 1e-3);
        send(&mut control, off.clone());
        send(&mut control, on.clone());
        assert!(render(&mut audio, 4) > 1e-3);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 1 << 60);
        send(&mut control, off.clone());
        send(&mut control, on);
        send(&mut control, off);
        assert!(render(&mut audio, 1300) < 1e-6);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 0);
    }

    #[test]
    fn same_pitch_release_expression_and_sustain_follow_client_ownership() {
        let (session, mut control, mut audio) = setup();
        let mut input = <(Input, HeldKeys)>::default();
        let track = session.track_id(0).unwrap();
        let mut send = |control: &mut Control, connection, action| {
            enqueue(
                &mut input,
                control,
                &session,
                &RemoteEvent {
                    host_time: None,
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
        send(&mut control, 1, on.clone());
        send(&mut control, 2, on.clone());
        send(
            &mut control,
            1,
            HostAction::Expression {
                track,
                pitch: 69,
                dimension: 0,
                value: 1.0,
            },
        );
        assert!(render(&mut audio, 4) > 1e-3);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 1 << 69);
        // Every client's note-off goes straight to the instrument (RemoteHub.cs:153,
        // EngineRecordingMidi.cpp:343-346), and Synth ends each voice of that pitch
        // (Synth.cpp:153-154). The second client's key stays down.
        send(&mut control, 1, off.clone());
        assert!(render(&mut audio, 1300) < 1e-6);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 1 << 69);
        send(&mut control, 2, off.clone());
        send(&mut control, 2, on);
        assert!(render(&mut audio, 4) > 1e-3);
        send(&mut control, 2, pedal(127));
        send(&mut control, 2, off);
        assert!(render(&mut audio, 1300) > 1e-3);
        assert_eq!(control.pressed_pitches(stamp(&session), 0), 0);
        send(&mut control, 2, pedal(0));
        assert!(render(&mut audio, 1300) < 1e-6);
        assert!(!control.snapshot().playing);
        assert_eq!(control.live_midi_stats().rejected_batches, 0);
    }

    #[test]
    fn key_up_before_a_routing_graph_is_published_releases_the_continued_press() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":1,
                "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                    {"scene":0,"lengthBeats":4,"launchMode":1,"notes":[]}
                ]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let initial = stamp(&session);
        let (mut control, mut audio) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            initial,
        );
        control.queue_scene(initial, 0).unwrap();
        control.play();
        let mut input = <(Input, HeldKeys)>::default();
        let event = |action| RemoteEvent {
            host_time: None,
            connection: 1,
            generation: initial.generation,
            action,
        };
        for pitch in [60, 64] {
            enqueue(
                &mut input,
                &mut control,
                &session,
                &event(HostAction::NoteOn {
                    track,
                    pitch,
                    velocity: 0.8,
                }),
            )
            .unwrap();
        }
        assert!(render(&mut audio, 2) > 1e-3);
        assert_eq!(control.snapshot().active_scene, Some(0));
        assert_eq!(control.pressed_pitches(initial, 0), (1 << 60) | (1 << 64));

        let old = session.document().clone();
        session
            .apply(
                session.stamp(),
                &[ndms_session::Command::SetVolume { track, value: 0.7 }],
            )
            .unwrap();
        enqueue(
            &mut input,
            &mut control,
            &session,
            &event(HostAction::NoteOff { track, pitch: 60 }),
        )
        .unwrap();
        let edited = stamp(&session);
        control
            .publish_edit(
                edited,
                Renderer::prepare(session.document(), 48_000).unwrap(),
                ndms_engine::GraphMap::in_place(&old, session.document()),
            )
            .unwrap();
        assert!(render(&mut audio, 2) > 1e-3);
        assert_eq!(control.snapshot().active_scene, Some(0));
        assert_eq!(control.pressed_pitches(edited, 0), 1 << 64);

        enqueue(
            &mut input,
            &mut control,
            &session,
            &event(HostAction::NoteOff { track, pitch: 64 }),
        )
        .unwrap();
        assert!(render(&mut audio, 1300) < 1e-6);
        assert_eq!(control.pressed_pitches(edited, 0), 0);
        assert_eq!(stamp(&session), edited);
    }

    #[test]
    fn stale_or_saturated_input_does_not_strand_a_voice() {
        let (session, mut control, mut audio) = setup();
        let mut input = <(Input, HeldKeys)>::default();
        let track = session.track_id(0).unwrap();
        let mut event = RemoteEvent {
            host_time: None,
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
            enqueue(&mut input, &mut control, &session, &event),
            Err(LiveMidiSubmitError::Stale)
        );
        assert_eq!(render(&mut audio, 1), 0.0);
        event.generation -= 1;
        enqueue(&mut input, &mut control, &session, &event).unwrap();
        assert!(render(&mut audio, 4) > 1e-3);
        event.action = HostAction::ControlChange {
            track,
            channel: 1,
            cc: 17,
            value: 1,
        };
        for _ in 0..LIVE_MIDI_CAPACITY {
            enqueue(&mut input, &mut control, &session, &event).unwrap();
        }
        event.action = HostAction::NoteOff { track, pitch: 69 };
        assert_eq!(
            enqueue(&mut input, &mut control, &session, &event),
            Err(LiveMidiSubmitError::Full)
        );
        assert_eq!(render(&mut audio, 1), 0.0);
        assert_eq!(
            control.live_midi_stats().stale_batches,
            LIVE_MIDI_CAPACITY as u64
        );
    }
}
