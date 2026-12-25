// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_import::Preview;
use ndms_io::Output;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use ndms_session::{ClipKind, Command, ProjectSession, TrackKind};

use super::presets::Preset;

const PREVIEW_SECONDS: u32 = 6;

struct Excerpt {
    document: ProjectDocument,
    duration: Duration,
    _files: Option<tempfile::TempDir>,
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

    pub(super) fn preset(ctx: &Context, preset: Preset) -> Result<Self, String> {
        Self::spawn(ctx, move || preset_excerpt(preset))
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
            State::Preparing(receiver) => match receiver.try_recv() {
                Ok(prepared) => {
                    let prepared = prepared?;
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
                Err(TryRecvError::Empty) => return Ok(true),
                Err(TryRecvError::Disconnected) => {
                    return Err("Audition worker stopped.".into());
                }
            },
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
}

fn excerpt(source: PathBuf) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let mut preview = Preview::open(&source)?;
        let meta = preview.metadata();
        let max_frames = usize::try_from(meta.sample_rate.saturating_mul(PREVIEW_SECONDS))?;
        let samples = preview.read_frames(0, max_frames)?;
        let duration = Duration::from_secs_f64(samples.len() as f64 / f64::from(meta.sample_rate));
        let files = tempfile::tempdir()?;
        let path = files.path().join("audition.wav");
        Audio {
            sample_rate: meta.sample_rate,
            frames: samples,
        }
        .write_wav_with_channels(&path, meta.channels)?;
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Sample audition".into(),
            }],
        )?;
        let track = session.track_id(0).expect("audition track");
        session.import_audio(session.stamp(), track, 0.0, files.path(), &path)?;
        Ok(Excerpt {
            document: session.document().clone(),
            duration,
            _files: Some(files),
        })
    };
    result().map_err(|error| error.to_string())
}

fn preset_excerpt(preset: Preset) -> Result<Excerpt, String> {
    let result = || -> Result<Excerpt, Box<dyn std::error::Error>> {
        let (kind, builtin_kind) = preset
            .audition_kind()
            .ok_or("This preset needs a source track to audition")?;
        let mut session = ProjectSession::new(ProjectDocument::new());
        session.apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Preset audition".into(),
            }],
        )?;
        let track = session.track_id(0).expect("audition track");
        session.apply(
            session.stamp(),
            &[
                Command::InsertDevice {
                    track,
                    kind,
                    builtin_kind,
                    index: 0,
                },
                Command::SetVolume { track, value: 0.4 },
                Command::CreateMidiClip {
                    track,
                    start_beat: 0.0,
                    length_beats: 4.0,
                },
            ],
        )?;
        let device = session
            .device_id(track, kind, 0)
            .ok_or("Preset device unavailable")?;
        let clip = session
            .clip_id(track, ClipKind::Midi, 0)
            .expect("audition clip");
        let mut commands = preset.parameter_commands(device);
        commands.push(Command::CreateNote {
            clip,
            pitch: 60,
            start: 0.0,
            length: 1.0,
            velocity: 0.7,
        });
        session.apply(session.stamp(), &commands)?;
        Ok(Excerpt {
            document: session.document().clone(),
            duration: Duration::from_secs(2),
            _files: None,
        })
    };
    result().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instrument_preset_audition_builds_one_isolated_note() {
        let params = ndms_instruments::parameter_values(0, None).unwrap();
        let preset = serde_json::from_value(serde_json::json!({
            "name": "Preview", "family": "Instrument", "kind": 0, "params": params
        }))
        .unwrap();
        let excerpt = preset_excerpt(preset).unwrap();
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
        let audio = Audio::read(&wav).unwrap();
        assert_eq!(audio.frames.len(), (sample_rate * PREVIEW_SECONDS) as usize);
        assert_eq!(audio.frames[10], [0.5; 2]);
    }
}
