// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_import::Preview;
use ndms_io::Output;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_realtime::GraphStamp;
use ndms_session::preset::{PresetPatch, PresetTarget};
use ndms_session::{ClipKind, Command, DeviceKind, ProjectSession, TrackKind};

const PREVIEW_SECONDS: u32 = 6;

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
    pub(super) fn start(ctx: &Context, source: PathBuf) -> Result<Self, String> {
        Self::spawn(ctx, move || excerpt(source))
    }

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
                if snapshot.sample_rate > 0
                    && snapshot.position as f64
                        >= duration.as_secs_f64() * f64::from(snapshot.sample_rate)
                {
                    let queued = status.latency_frames.unwrap_or(snapshot.sample_rate / 10);
                    let drain = Duration::from_secs_f64(
                        f64::from(queued) / f64::from(snapshot.sample_rate),
                    );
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

fn excerpt(source: PathBuf) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let mut preview = Preview::open(&source)?;
        let meta = preview.metadata();
        let max_frames = usize::try_from(meta.sample_rate.saturating_mul(PREVIEW_SECONDS))?;
        let samples = preview.read_frames(0, max_frames)?;
        let duration = Duration::from_secs_f64(samples.len() as f64 / f64::from(meta.sample_rate));
        let asset = PreparedAudio::stage(
            Audio {
                sample_rate: meta.sample_rate,
                frames: samples,
            }
            .into(),
            meta.channels,
        )?;
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Sample audition".into(),
            }],
        )?;
        let (document, _) = session.document().with_prepared_audio_clip(0, asset, 0.0)?;
        Ok(Excerpt { document, duration })
    };
    result().map_err(|error| error.to_string())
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

    #[test]
    #[ignore = "measure selection to the first computed block in release mode, excluding the output device"]
    fn audition_first_block_latency() {
        let ctx = Context::default();
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("試聴.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25]; 48_000 * PREVIEW_SECONDS as usize],
        }
        .write_wav(&path)
        .unwrap();
        let mut trials = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            let State::Preparing(worker) = Audition::start(&ctx, path.clone()).unwrap().state
            else {
                panic!("audition should start on the worker");
            };
            let excerpt = worker
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
            let block = renderer.render(128, 128).unwrap();
            trials.push(start.elapsed());
            assert!(block.frames.iter().any(|[l, r]| *l > 0.001 && *r < -0.001));
        }
        trials.sort_unstable();
        eprintln!(
            "audition selection to PCM p95 {:?}, max {:?}",
            trials[18], trials[19]
        );
        assert!(trials[19] < Duration::from_millis(300));
    }

    #[test]
    fn audition_prepares_a_bounded_separate_document() {
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("impulse.wav");
        let sample_rate = 8_000;
        let mut frames = vec![[0.0; 2]; (sample_rate * (PREVIEW_SECONDS + 1)) as usize];
        frames[10] = [0.5; 2];
        Audio {
            sample_rate,
            frames,
        }
        .write_wav(&path)
        .unwrap();
        let excerpt = excerpt(path).unwrap();
        assert_eq!(
            excerpt.duration,
            Duration::from_secs(u64::from(PREVIEW_SECONDS))
        );
        let clip = &excerpt.document.manifest()["tracks"][0]["audioClips"][0];
        let wav = excerpt
            .document
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let audio = excerpt.document.prepared_audio(&wav).unwrap().audio();
        assert_eq!(audio.frames.len(), (sample_rate * PREVIEW_SECONDS) as usize);
        assert_eq!(audio.frames[10], [0.5; 2]);
    }
}
