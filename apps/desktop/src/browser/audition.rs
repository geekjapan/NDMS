// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Relaxed},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::{self, Context, Ui};
use ndms_io::SamplePreview;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::preset::{PresetPatch, PresetTarget};
use ndms_session::{ClipKind, Command, DeviceKind, ProjectSession, TrackKind};

use crate::{playback::Playback, theme, workspace_ui::project_focus};

pub(super) struct DevicePreview {
    pub(super) name: String,
    pub(super) patch: PresetPatch,
}

impl DevicePreview {
    pub(super) const BUTTON_WIDTH: f32 = 40.0;

    pub(super) fn supports(kind: DeviceKind, builtin_kind: i32) -> bool {
        // Empty racks, sample-dependent instruments, and custom code have no self-contained demo.
        match kind {
            DeviceKind::Instrument => !matches!(builtin_kind, 1 | 3 | 4 | 10 | 12 | 17 | 20),
            DeviceKind::Audio => !matches!(builtin_kind, 5 | 28),
            DeviceKind::Midi => !matches!(builtin_kind, 6 | 7),
        }
    }

    pub(super) fn builtin(name: &str, kind: DeviceKind, builtin_kind: i32) -> Option<Self> {
        let defaults = kind.builtin_parameter_defaults(builtin_kind)?;
        let patch = PresetPatch::from_values(kind, builtin_kind, &defaults)?;
        Some(Self {
            name: name.into(),
            patch,
        })
    }

    pub(super) fn button(ui: &mut Ui, name: &str, enabled: bool, reason: Option<&str>) -> bool {
        let enabled = enabled && reason.is_none();
        let label = format!("Preview {name}");
        let response = ui
            .add_enabled(
                enabled,
                egui::Button::new(theme::secondary("Play"))
                    .min_size(egui::vec2(Self::BUTTON_WIDTH, 20.0)),
            )
            .on_hover_text(&label)
            .on_disabled_hover_text(
                reason.unwrap_or("Preview is unavailable during the current operation."),
            );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label.as_str())
        });
        if let Some(reason) = reason {
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_description(reason));
        }
        project_focus(ui, response).clicked()
    }

    pub(super) fn checks_preset(kind: DeviceKind, builtin_kind: i32) -> bool {
        matches!(
            (kind, builtin_kind),
            (DeviceKind::Audio, 2 | 3) | (DeviceKind::Midi, 0)
        )
    }

    pub(super) fn unavailable_reason(patch: &PresetPatch) -> Option<&'static str> {
        if !Self::checks_preset(patch.kind, patch.builtin_kind) {
            return None;
        }
        if patch.kind == DeviceKind::Midi {
            let arp = ndms_midi_effects::MidiEffectKind::Arpeggiator;
            let hold = patch.values.iter().enumerate().find_map(|(index, value)| {
                arp.param(index)
                    .filter(|param| param.name == "Hold")
                    .and(*value)
            });
            return hold.is_some_and(|hold| hold > 0.5).then_some(
                "Preview unavailable. Arp Hold can sustain notes until playback stops.",
            );
        }
        let parameters = ndms_effects::builtin_parameters(patch.builtin_kind as u32)?;
        let value = |name| {
            parameters
                .iter()
                .zip(&patch.values)
                .find_map(|(parameter, value)| {
                    (parameter.name == name).then_some(value.unwrap_or(parameter.default))
                })
        };
        (value("Freeze")? >= 0.5 && value("Dry Level")? == 0.0 && value("Dry/Wet")? == 1.0)
            .then_some("Preview unavailable. This preset freezes audio already in the effect.")
    }
}

struct Excerpt {
    document: ProjectDocument,
    duration: Duration,
}

pub(super) struct Audition {
    pub(super) generation: u64,
    state: State,
}

enum State {
    Preparing(Preparation),
    Playing(SamplePreview),
}

struct Preparation {
    receiver: Receiver<Result<Audio, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Preparation {
    fn poll(&self) -> Result<Option<Audio>, String> {
        match self.receiver.try_recv() {
            Ok(prepared) => prepared.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("Audition worker stopped.".into()),
        }
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
    }
}

impl Audition {
    pub(super) fn preset(
        ctx: &Context,
        patch: PresetPatch,
        generation: u64,
    ) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-audition".into())
            .spawn(move || {
                let result = render_excerpt(patch, &worker_cancelled);
                if !worker_cancelled.load(Relaxed) && sender.send(result).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            generation,
            state: State::Preparing(Preparation {
                receiver,
                cancelled,
            }),
        })
    }

    pub(super) fn pump(&mut self, ctx: &Context, playback: &mut Playback) -> Result<bool, String> {
        match &self.state {
            State::Preparing(preparation) => {
                let Some(audio) = preparation.poll()? else {
                    return Ok(true);
                };
                if !playback.browser_preview_output_available() {
                    return Err(
                        "Connect an audio output to hear device and preset previews.".into(),
                    );
                }
                self.state = State::Playing(playback.start_browser_preview(
                    Arc::new(audio.frames),
                    audio.sample_rate,
                    0,
                    false,
                    1.0,
                )?);
            }
            State::Playing(voice) => {
                if !playback.browser_preview_output_available() {
                    return Err("The audio output disconnected.".into());
                }
                if voice.position_seconds().is_none() {
                    return Ok(false);
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(30));
        Ok(true)
    }

    #[cfg(test)]
    pub(super) fn render_prepared(&mut self) -> Result<Option<Audio>, String> {
        let State::Preparing(preparation) = &self.state else {
            panic!("expected an audition pending PCM");
        };
        preparation.poll()
    }
}

fn render_excerpt(patch: PresetPatch, cancelled: &AtomicBool) -> Result<Audio, String> {
    const SAMPLE_RATE: u32 = 48_000;
    if cancelled.load(Relaxed) {
        return Err("Audition cancelled.".into());
    }
    if let Some(reason) = DevicePreview::unavailable_reason(&patch) {
        return Err(reason.into());
    }
    let excerpt = preset_excerpt(patch)?;
    let mut renderer = ndms_engine::Renderer::prepare(&excerpt.document, SAMPLE_RATE)
        .map_err(|error| error.to_string())?;
    let frame_count = (excerpt.duration.as_secs_f64() * f64::from(SAMPLE_RATE)) as usize;
    let mut frames = vec![[0.0; 2]; frame_count];
    for block in frames.chunks_mut(128) {
        if cancelled.load(Relaxed) {
            return Err("Audition cancelled.".into());
        }
        renderer
            .process_offline(block)
            .map_err(|error| error.to_string())?;
    }
    if !frames.iter().flatten().any(|&sample| sample != 0.0) {
        return Err("This device or preset produced no preview audio.".into());
    }
    Ok(Audio {
        sample_rate: SAMPLE_RATE,
        frames,
    })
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
    fn browser_play_defaults_produce_audio_for_each_offered_device() {
        let mut silent = Vec::new();
        for stage in [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi] {
            for (kind, slug) in crate::devices_editor::available_devices(stage) {
                if !DevicePreview::supports(stage, kind) {
                    continue;
                }
                let preview = DevicePreview::builtin(slug, stage, kind)
                    .unwrap_or_else(|| panic!("no preview for {slug}"));
                let excerpt = preset_excerpt(preview.patch).unwrap();
                let mut renderer =
                    ndms_engine::Renderer::prepare(&excerpt.document, 48_000).unwrap();
                let rendered = renderer.render(48_000, 128).unwrap();
                if !rendered
                    .frames
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001)
                {
                    silent.push(slug);
                }
            }
        }
        assert!(silent.is_empty(), "silent built-in previews: {silent:?}");
    }

    #[test]
    fn arpeggiator_renders_a_bounded_audible_excerpt() {
        let patch = DevicePreview::builtin("Arp", DeviceKind::Midi, 0)
            .unwrap()
            .patch;
        let pcm = render_excerpt(patch, &AtomicBool::new(false)).unwrap();
        assert_eq!(pcm.frames.len() as f64 / f64::from(pcm.sample_rate), 2.0);
        assert!(
            pcm.frames
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        );
    }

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
