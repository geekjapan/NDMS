// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_io::Output;
#[cfg(test)]
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use ndms_session::preset::{PresetPatch, PresetTarget};
use ndms_session::{ClipKind, Command, DeviceKind, ProjectSession, TrackKind};

struct Excerpt {
    document: ProjectDocument,
    duration: Duration,
}

pub(super) struct Audition {
    state: State,
}

enum State {
    Preparing(Receiver<Result<Excerpt, String>>),
    Playing {
        output: Box<Output>,
        duration: Duration,
        started: Instant,
        drain_started: Option<Instant>,
    },
}

impl Audition {
    pub(super) fn preset(ctx: &Context, patch: PresetPatch) -> Result<Self, String> {
        Self::spawn(ctx, move || preset_excerpt(patch))
    }

    fn spawn(
        ctx: &Context,
        prepare: impl FnOnce() -> Result<Excerpt, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-audition".into())
            .spawn(move || {
                let result = prepare();
                if sender.send(result).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            state: State::Preparing(receiver),
        })
    }

    pub(super) fn pump(&mut self, ctx: &Context) -> Result<bool, String> {
        match &mut self.state {
            State::Preparing(receiver) => {
                let Some(prepared) = poll_prepared(receiver)? else {
                    return Ok(true);
                };
                let stamp = GraphStamp {
                    generation: 0,
                    revision: 0,
                };
                let mut output = Output::open_default(&prepared.document, stamp)
                    .map_err(|error| error.to_string())?;
                output.control().play();
                self.state = State::Playing {
                    output: Box::new(output),
                    duration: prepared.duration,
                    started: Instant::now(),
                    drain_started: None,
                };
            }
            State::Playing {
                output,
                duration,
                started,
                drain_started,
            } => {
                let status = output.status();
                if let Some(problem) = status.problem {
                    return Err(format!("Audition output failed: {problem:?}"));
                }
                let snapshot = output.control().snapshot();
                if snapshot.sample_rate > 0.0
                    && snapshot.position as f64 >= duration.as_secs_f64() * snapshot.sample_rate
                {
                    let queued = status
                        .latency_frames
                        .map_or((snapshot.sample_rate / 10.0).floor(), f64::from);
                    let drain = Duration::from_secs_f64(queued / snapshot.sample_rate);
                    if drain_started.get_or_insert_with(Instant::now).elapsed() >= drain {
                        return Ok(false);
                    }
                } else if started.elapsed() >= *duration + Duration::from_secs(1) {
                    return Err("Audition output did not finish.".into());
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(30));
        Ok(true)
    }

    #[cfg(test)]
    pub(super) fn render_prepared(&mut self) -> Result<Option<Audio>, String> {
        let State::Preparing(receiver) = &self.state else {
            panic!("synthetic audition must never open system output");
        };
        let Some(prepared) = poll_prepared(receiver)? else {
            return Ok(None);
        };
        let renderer = ndms_engine::Renderer::prepare(&prepared.document, 48_000)
            .map_err(|error| error.to_string())?;
        let (mut control, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 0,
                revision: 0,
            },
        );
        control.play();
        let mut frames = vec![[0.0; 2]; 2048];
        endpoint.process(&mut frames);
        Ok(Some(Audio {
            sample_rate: 48_000,
            frames,
        }))
    }
}

fn poll_prepared(receiver: &Receiver<Result<Excerpt, String>>) -> Result<Option<Excerpt>, String> {
    match receiver.try_recv() {
        Ok(prepared) => prepared.map(Some),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err("Audition worker stopped.".into()),
    }
}

fn preset_excerpt(patch: PresetPatch) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Preset audition".into(),
            }],
        )?;
        let track = session.track_id(0).expect("audition track");
        let (builtin_kind, target) = if patch.kind == DeviceKind::Instrument {
            (
                patch.builtin_kind,
                PresetTarget::InPlace { track, index: 0 },
            )
        } else {
            (0, PresetTarget::Append(track))
        };
        session.apply(
            session.stamp(),
            &[
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Instrument,
                    builtin_kind,
                    index: 0,
                },
                Command::ApplyDevicePreset {
                    target,
                    patch,
                    tag: None,
                },
                Command::SetVolume { track, value: 0.4 },
                Command::CreateMidiClip {
                    track,
                    start_beat: 0.0,
                    length_beats: 4.0,
                },
            ],
        )?;
        let clip = session
            .clip_id(track, ClipKind::Midi, 0)
            .expect("audition clip");
        session.apply(
            session.stamp(),
            &[Command::CreateNote {
                clip,
                pitch: 60,
                start: 0.0,
                length: 1.0,
                velocity: 0.7,
            }],
        )?;
        Ok(Excerpt {
            document: session.document().clone(),
            duration: Duration::from_secs(2),
        })
    };
    result().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::presets::Preset;
    use super::*;

    #[test]
    fn instrument_preset_audition_builds_one_isolated_note() {
        let params = ndms_instruments::parameter_values(0, None).unwrap();
        let preset: Preset = serde_json::from_value(serde_json::json!({
            "name": "Preview", "family": "Instrument", "kind": 0, "params": params
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
        let tracks = excerpt.document.manifest()["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 1);
        let clips = tracks[0]["midiClips"].as_array().unwrap();
        let notes = clips[0]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["pitch"], 60);
        let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
        let rendered = renderer.render(2_048, 128).unwrap();
        assert!(rendered.frames.iter().any(|frame| frame[0].abs() > 0.001));
    }

    #[test]
    fn midi_effect_preset_audition_plays_through_an_instrument() {
        let params = ndms_midi_effects::parameter_values(&serde_json::json!({"kind": 2})).unwrap();
        let preset: Preset = serde_json::from_value(serde_json::json!({
            "name": "MIDI preview", "family": "Midi", "kind": 2, "params": params
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
        let rendered = renderer.render(12_000, 128).unwrap();
        assert!(rendered.frames.iter().any(|frame| frame[0].abs() > 0.001));
    }

    #[test]
    fn audio_effect_preset_audition_processes_its_isolated_source() {
        let params: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        let peak = |params| {
            let preset: Preset = serde_json::from_value(serde_json::json!({
                "name": "Utility preview", "family": "Audio", "kind": 4, "params": params
            }))
            .unwrap();
            let excerpt = preset_excerpt(preset.audition_patch().unwrap()).unwrap();
            let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
            renderer
                .render(2_048, 128)
                .unwrap()
                .frames
                .iter()
                .map(|frame| frame[0].abs())
                .fold(0.0_f32, f32::max)
        };

        assert!(peak(&params) > 0.001);
        let mut muted = params.clone();
        muted[6] = 1.0;
        assert!(peak(&muted) < 1e-6);
    }
}
