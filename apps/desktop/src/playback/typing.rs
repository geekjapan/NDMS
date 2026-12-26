// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Key, Modifiers};
use ndms_engine::LiveMidiEvent;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError};

use super::{array, stamp};
use crate::{Desktop, focused_text};

const CONTROL: u8 = 255;
const LOCAL: usize = 0;
const EDITOR: usize = 1;

pub(super) struct Typing {
    stamp: Option<GraphStamp>,
    armed: Vec<usize>,
    keys: Option<[Key; 17]>,
    holds: [[Option<u8>; 17]; 2],
    octave: i8,
    velocity: u8,
}

impl Default for Typing {
    fn default() -> Self {
        Self {
            stamp: None,
            armed: Vec::new(),
            keys: None,
            holds: [[None; 17]; 2],
            octave: 0,
            velocity: 100,
        }
    }
}

impl Typing {
    fn bind(
        &mut self,
        control: &mut Control,
        ready: Option<&ndms_session::ProjectSession>,
        keys: [Key; 17],
    ) {
        let target = ready.map(stamp);
        if target != self.stamp || self.keys != Some(keys) {
            self.release(control, LOCAL);
            self.release(control, EDITOR);
            self.keys = Some(keys);
            self.stamp = target;
            self.armed.clear();
            if let Some(w) = ready {
                self.armed.extend(
                    array(&w.document().manifest()["tracks"])
                        .iter()
                        .enumerate()
                        .filter(|(_, track)| {
                            track["type"] == 1
                                && track["armed"] == true
                                && ndms_session::MidiInputRouting::from_track(track)
                                    .channels_for(None)
                                    & 1
                                    != 0
                        })
                        .map(|(i, _)| i),
                );
            }
        }
    }

    fn send(
        &self,
        control: &mut Control,
        pitch: u8,
        down: bool,
    ) -> Result<(), LiveMidiSubmitError> {
        let Some(graph) = self.stamp else {
            return Ok(());
        };
        // Namespace 110 separates physical typing from controller and remote voices.
        let note_id = 0xc000_0000_0000_0000 | u64::from(pitch);
        let kind = if down {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: self.velocity,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            }
        };
        let batch = self
            .armed
            .iter()
            .map(|&track| {
                LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track,
                    role: 0,
                    channel: 0,
                    kind,
                })
            })
            .collect::<Vec<_>>();
        let result = control.enqueue_live_midi(graph, &batch);
        if !down && result == Err(LiveMidiSubmitError::Full) {
            control.seek(control.snapshot().position);
        }
        result
    }

    fn key(
        &mut self,
        control: &mut Control,
        hand: usize,
        step: usize,
        down: bool,
    ) -> Result<(), LiveMidiSubmitError> {
        if !down {
            if let Some(pitch) = self.holds[hand][step].take()
                && pitch != CONTROL
                && !self.holds.iter().flatten().any(|&p| p == Some(pitch))
            {
                self.send(control, pitch, false)?;
            }
            return Ok(());
        }
        if self.holds[hand][step].is_some() {
            return Ok(());
        }
        let pitch = match step {
            13 => {
                self.octave = (self.octave - 1).max(-4);
                CONTROL
            }
            14 => {
                self.octave = (self.octave + 1).min(4);
                CONTROL
            }
            15 => {
                self.velocity = self.velocity.saturating_sub(10).max(1);
                CONTROL
            }
            16 => {
                self.velocity = (self.velocity + 10).min(127);
                CONTROL
            }
            _ => {
                let pitch = (60 + self.octave * 12 + step as i8) as u8;
                if !self.holds.iter().flatten().any(|&p| p == Some(pitch)) {
                    self.send(control, pitch, true)?;
                }
                pitch
            }
        };
        self.holds[hand][step] = Some(pitch);
        Ok(())
    }

    fn release(&mut self, control: &mut Control, hand: usize) {
        for step in 0..self.holds[hand].len() {
            let _ = self.key(control, hand, step, false);
        }
    }
}

impl super::Playback {
    pub(crate) fn keyboard_status(&self) -> Option<String> {
        let keys = self.typing.keys?;
        (!self.typing.armed.is_empty()).then(|| {
            format!(
                "Keyboard {}–{}  ·  Octave {:+}  ·  Velocity {}",
                keys[0].name(),
                keys[12].name(),
                self.typing.octave,
                self.typing.velocity
            )
        })
    }
}

impl Desktop {
    pub(crate) fn typing_input(&mut self, ctx: &Context) {
        let keys = self.settings.current.piano_keys();
        let ws = self.workspace.as_ref();
        let available = !self.exit_approved
            && self.modal.is_none()
            && !self.settings.is_open()
            && !self.recording.busy()
            && self.after_export.is_none()
            && !self.ime_active
            && !self.ime_input
            && focused_text(ctx).is_none()
            && !eframe::egui::Popup::is_any_open(ctx);
        let ready = ws.filter(|w| available && self.playback.studio_ready(&w.session));
        let typing = &mut self.playback.typing;
        let output = self.playback.output.as_mut().map(|output| output.control());
        let Some(control) = output else {
            self.playback.typing = Typing::default();
            #[cfg(target_os = "macos")]
            self.device_editor.editor_input(ctx, None);
            return;
        };
        typing.bind(control, ready.map(|w| &w.session), keys);
        let enabled = !typing.armed.is_empty();
        #[cfg(target_os = "macos")]
        let editor = self
            .device_editor
            .editor_input(ctx, enabled.then_some(&keys));
        #[cfg(not(target_os = "macos"))]
        let editor: Option<Vec<ndms_plugins::EditorKeyEvent>> = None;
        if !enabled {
            return;
        }
        let mut submit = |hand, step, down| {
            if let Err(e) = typing.key(control, hand, step, down) {
                self.playback.error = Some(format!("Keyboard note was dropped. {e}"));
            }
        };
        if let Some(events) = &editor {
            for event in events {
                if let Some(step) = keys
                    .iter()
                    .position(|key| i32::from(key.name().as_bytes()[0]) == event.token)
                {
                    submit(EDITOR, step, event.down);
                }
            }
        }
        let focused = ctx.input(|input| {
            if input.focused {
                for event in &input.events {
                    if let Event::Key {
                        key,
                        pressed,
                        repeat: false,
                        modifiers,
                        ..
                    } = event
                        && (!pressed || *modifiers == Modifiers::NONE)
                        && let Some(step) = keys.iter().position(|k| k == key)
                    {
                        submit(LOCAL, step, *pressed);
                    }
                }
            }
            input.focused
        });
        if editor.is_none() {
            typing.release(control, EDITOR);
        }
        if !focused {
            typing.release(control, LOCAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Preferences;
    use ndms_engine::{LIVE_MIDI_CAPACITY, Renderer};
    use ndms_project::ProjectDocument;
    use ndms_realtime::{AudioEndpoint, connect};
    use ndms_session::ProjectSession;
    use serde_json::json;

    fn setup() -> (Typing, ProjectSession, Control, AudioEndpoint) {
        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[
                        {"type":1,"instrument":{"kind":0}},
                        {"type":1,"armed":true,"instrument":{"kind":0}},
                        {"type":0,"armed":true}
                    ]
                }))
                .unwrap(),
        );
        let (mut control, audio) = connect(
            Renderer::prepare(session.document(), 48_000).unwrap(),
            stamp(&session),
        );
        let mut typing = Typing::default();
        typing.bind(
            &mut control,
            Some(&session),
            Preferences::default().piano_keys(),
        );
        (typing, session, control, audio)
    }

    fn peak(audio: &mut AudioEndpoint, blocks: usize) -> f32 {
        let mut frames = [[0.; 2]; 128];
        for _ in 0..blocks {
            audio.process(&mut frames);
        }
        frames.iter().flatten().map(|x| x.abs()).fold(0., f32::max)
    }

    #[test]
    fn local_and_editor_holds_share_pitch_and_do_not_move_the_playhead() {
        let (mut typing, _session, mut control, mut audio) = setup();
        assert_eq!(typing.armed, [1]);
        typing.key(&mut control, LOCAL, 0, true).unwrap();
        typing.key(&mut control, EDITOR, 0, true).unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        typing.key(&mut control, LOCAL, 14, true).unwrap();
        typing.key(&mut control, LOCAL, 14, true).unwrap();
        assert_eq!(typing.octave, 1);
        assert_eq!(typing.holds[LOCAL][0], Some(60));
        typing.release(&mut control, LOCAL);
        assert!(peak(&mut audio, 1300) > 1e-3);
        typing.release(&mut control, EDITOR);
        assert!(peak(&mut audio, 1300) < 1e-6);
        assert!(!control.snapshot().playing);
        assert_eq!(control.snapshot().position, 0);
    }

    #[test]
    fn rebind_focus_loss_and_full_release_queue_cannot_strand_notes() {
        let (mut typing, session, mut control, mut audio) = setup();
        let mut keys = typing.keys.unwrap();
        typing.key(&mut control, EDITOR, 12, true).unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        keys[12] = Key::R;
        typing.bind(&mut control, Some(&session), keys);
        assert!(peak(&mut audio, 1300) < 1e-6);
        for _ in 0..20 {
            for step in [13, 15] {
                typing.key(&mut control, LOCAL, step, true).unwrap();
                typing.key(&mut control, LOCAL, step, false).unwrap();
            }
        }
        assert_eq!((typing.octave, typing.velocity), (-4, 1));
        for _ in 0..20 {
            for step in [14, 16] {
                typing.key(&mut control, LOCAL, step, true).unwrap();
                typing.key(&mut control, LOCAL, step, false).unwrap();
            }
        }
        assert_eq!((typing.octave, typing.velocity), (4, 127));
        typing.key(&mut control, LOCAL, 3, true).unwrap();
        assert!(peak(&mut audio, 4) > 1e-3);
        let filler = LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 1,
            role: 0,
            channel: 0,
            kind: MidiEventKind::ControlChange {
                controller: 17,
                value: 0,
            },
        });
        control
            .enqueue_live_midi(stamp(&session), &vec![filler; LIVE_MIDI_CAPACITY])
            .unwrap();
        typing.bind(&mut control, None, keys);
        assert!(typing.armed.is_empty());
        assert_eq!(peak(&mut audio, 1), 0.);
        assert_eq!(control.live_midi_stats().stale_batches, 1);
        assert_eq!(control.live_midi_stats().rejected, 1);
    }
}
