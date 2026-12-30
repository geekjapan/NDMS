// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Sampler card behavior follows Nota at ea4778c2.

use crate::settings::loc;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, ComboBox, DragValue, Ui};
use ndms_instruments::{SamplerLoopMode, SamplerPlayback, SamplerProgram, SamplerSlicePolicy};
use ndms_racks::EmbeddedSample;
use ndms_session::{Command, DeviceId, SampleInstrumentKind, SessionNote, Stamp};

use super::{
    Card, Chain, envelope, filter_graph,
    parameters::{Parameter, child_touch, held_slider, instrument_control, record_touch},
    sample_selector,
};
use crate::theme;

pub(super) mod keyboard;
mod modulation;
mod slicing;
pub(super) mod source;
#[cfg(test)]
mod tests;
mod wave;

use source::{Input, Sample, Source};
use wave::{Bounds, Change, MARKERS, Wave};

pub(super) const KIND: i32 = 1;

#[derive(Clone)]
pub(crate) struct FileDrop {
    pub(crate) stamp: Stamp,
    pub(crate) target: ndms_session::PreparedSampleTarget,
    pub(crate) path: PathBuf,
}

impl FileDrop {
    fn key() -> egui::Id {
        egui::Id::new("sampler-file-drop")
    }

    pub(crate) fn take(ctx: &egui::Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(Self::key()).flatten())
    }

    pub(super) fn drop_on(
        ui: &Ui,
        rect: egui::Rect,
        stamp: Stamp,
        target: ndms_session::PreparedSampleTarget,
    ) {
        use crate::browser::{AudioDrop, BrowserAudio, ClipSample, kit_samples, take_audio_drop};
        if !egui::DragAndDrop::has_payload_of_type::<kit_samples::Drag>(ui.ctx())
            && let Some((AudioDrop::Library(path) | AudioDrop::File(path), _)) =
                take_audio_drop(ui, rect)
        {
            let drop = Self {
                stamp,
                target,
                path,
            };
            ui.data_mut(|data| data.insert_temp(Self::key(), Some(drop)));
            ui.ctx().request_repaint();
            return;
        }
        if ui.is_enabled()
            && ui.rect_contains_pointer(rect)
            && egui::DragAndDrop::has_payload_of_type::<BrowserAudio>(ui.ctx())
        {
            ui.painter().rect_stroke(
                rect,
                2.,
                egui::Stroke::new(1.5, crate::theme::color(crate::theme::AMBER)),
                egui::StrokeKind::Inside,
            );
        }
        ClipSample::drop_on(ui, rect, target);
    }
}

#[derive(Default)]
pub(super) struct Editor {
    source: Source,
    program: Option<(Stamp, DeviceId, Result<SamplerProgram, String>)>,
}

pub(super) struct RackSample {
    embedded: Option<Arc<EmbeddedSample>>,
    program: Result<SamplerProgram, String>,
}

impl RackSample {
    pub(super) fn new(
        embedded: Option<EmbeddedSample>,
        settings: &serde_json::Value,
        state: Option<&[u8]>,
    ) -> Self {
        Self {
            embedded: embedded
                .filter(|sample| !sample.samples.is_empty())
                .map(Arc::new),
            program: ndms_instruments::sampler_editor_program(settings, state)
                .map_err(|error| error.to_string()),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target<'a> {
    Track {
        live: Option<(&'a [f32], f64, &'a [f32])>,
        lfo: Option<ndms_instruments::LfoPlayback>,
        actions: Option<&'a ndms_effects::ActionSender>,
    },
    Rack {
        sample: &'a RackSample,
        scope: &'a [f32],
        lfo: Option<ndms_instruments::LfoPlayback>,
        actions: Option<&'a ndms_effects::ActionSender>,
        position: Option<f32>,
        destination: &'a ndms_session::PreparedSampleTarget,
    },
}

impl<'a> Target<'a> {
    fn live(self) -> Option<(&'a [f32], f64, &'a [f32])> {
        match self {
            Self::Track { live, .. } => live,
            Self::Rack { .. } => None,
        }
    }

    fn scope(self) -> &'a [f32] {
        match self {
            Self::Track { live, .. } => live.map_or(&[], |(scope, ..)| scope),
            Self::Rack { scope, .. } => scope,
        }
    }

    fn position(self) -> Option<f32> {
        match self {
            Self::Track { live, .. } => live.and_then(|(scope, ..)| scope.get(1).copied()),
            Self::Rack { position, .. } => position,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Sample,
    Pitch,
    Envelope,
    Filter,
    Mod,
}

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        commands: &mut Vec<Command>,
        target: Target<'_>,
    ) {
        let stamp = chain.session.stamp();
        let program = match target {
            Target::Track { .. } => {
                if !self
                    .program
                    .as_ref()
                    .is_some_and(|(at, id, _)| *at == stamp && *id == card.id)
                {
                    let program = chain
                        .session
                        .sampler_editor_program(chain.track)
                        .map(|(program, _)| program)
                        .map_err(|error| error.to_string());
                    self.program = Some((stamp, card.id, program));
                }
                &self.program.as_ref().expect("current Sampler program").2
            }
            Target::Rack { sample, .. } => &sample.program,
        };
        let original = match program {
            Ok(program) => program,
            Err(error) => {
                ui.label(error);
                return;
            }
        };
        let mut program = original.clone();
        let controls = Controls {
            card,
            chain,
            params,
        };
        let owner = match target {
            Target::Rack {
                destination:
                    ndms_session::PreparedSampleTarget::RackSamplerPopup {
                        rack,
                        outer_chain,
                        chain,
                    },
                ..
            } => egui::Id::new((rack, outer_chain, chain)),
            _ => egui::Id::new(card.id),
        };
        let panel = ui.push_id(("nota-sampler", stamp.generation, owner), |ui| {
            let tab_id = ui.id().with("tab");
            let mut tab = ui.data(|data| data.get_temp::<Tab>(tab_id).unwrap_or_default());
            ui.horizontal_wrapped(|ui| {
                for (page, label) in [
                    (Tab::Sample, "Sample"),
                    (Tab::Pitch, "Pitch"),
                    (Tab::Envelope, "Env"),
                    (Tab::Filter, "Filter"),
                    (Tab::Mod, "Mod"),
                ] {
                    ui.selectable_value(&mut tab, page, label);
                }
            });
            ui.data_mut(|data| data.insert_temp(tab_id, tab));

            let reference = card.value["sampler"]["sample"].as_str().unwrap_or_default();
            let input = match target {
                Target::Track { .. } => {
                    if tab == Tab::Sample {
                        sample_selector(ui, card, chain.tracks, commands);
                    }
                    (!reference.is_empty())
                        .then_some(Input::Project(chain.session.document(), reference))
                }
                Target::Rack {
                    sample,
                    destination,
                    ..
                } => {
                    if tab == Tab::Sample {
                        ui.label(if sample.embedded.is_some() {
                            "Sample · Embedded sample"
                        } else {
                            "No sample"
                        });
                        project_clip_selector(ui, chain, destination);
                    }
                    sample.embedded.as_ref().map(Input::Embedded)
                }
            };
            if let Some(input) = input {
                match self.source.get(ui.ctx(), stamp.generation, input) {
                    Some(Ok(sample)) => {
                        ui.push_id(reference, |ui| {
                            let frames = sample.frames();
                            let bounds =
                                Bounds::new(MARKERS.map(|(_, i)| controls.value(i)), frames);
                            let next =
                                slicing::update(ui, chain.session, sample, &mut program, bounds);
                            controls.set_bounds(commands, bounds, next, frames);
                            if tab == Tab::Sample {
                                sample_page(
                                    ui,
                                    sample,
                                    &mut program,
                                    controls,
                                    commands,
                                    target,
                                    next,
                                );
                            } else if sample.pending.is_some() {
                                ui.small(loc("Analyzing…"));
                            }
                        });
                    }
                    Some(Err(error)) if tab == Tab::Sample => {
                        let text = format!("Waveform unavailable · {error}");
                        page_without_sample(ui, &program, controls, target, &text);
                    }
                    None if tab == Tab::Sample => {
                        page_without_sample(ui, &program, controls, target, "Loading waveform…");
                    }
                    _ => {}
                }
            }
            match tab {
                Tab::Sample => {
                    controls.sliders(
                        ui,
                        commands,
                        &[("Gain", 21), ("Vel → Start", 60), ("Random Start", 61)],
                    );
                }
                Tab::Pitch => {
                    root_keyboard(ui, card, chain, commands, target.scope());
                    controls.sliders(
                        ui,
                        commands,
                        &[
                            ("Transpose", 2),
                            ("Detune", 3),
                            ("Keytrack", 23),
                            ("Bend range", 45),
                            ("Pitch attack", 38),
                            ("Pitch decay", 39),
                            ("Pitch envelope", 40),
                        ],
                    );
                }
                Tab::Envelope => {
                    envelope::show(ui, card, chain, params, commands, target.scope());
                    controls.sliders(
                        ui,
                        commands,
                        &[
                            ("Attack", 10),
                            ("Decay", 11),
                            ("Sustain", 12),
                            ("Release", 13),
                            ("Decay curve", 27),
                            ("Release curve", 28),
                        ],
                    );
                }
                Tab::Filter => {
                    let live = filter_graph::Live {
                        spectrum: target.live().map(|(_, rate, audio)| (rate, audio)),
                        scope: target.scope(),
                    };
                    filter_graph::show(ui, card, chain, params, commands, live);
                    controls.choice(ui, commands, "Filter type", 14, &["Off", "LP", "HP", "BP"]);
                    ui.horizontal_wrapped(|ui| {
                        controls.flag(ui, commands, "Notch", 58);
                        controls.flag(ui, commands, "24 dB/oct", 57);
                        controls.flag(ui, commands, "Env → Cutoff", 24);
                    });
                    controls.sliders(
                        ui,
                        commands,
                        &[
                            ("Cutoff", 15),
                            ("Resonance", 16),
                            ("Drive", 41),
                            ("Keytrack", 19),
                            ("Vel → Cutoff", 59),
                            ("Env depth", 25),
                            ("Filter attack", 53),
                            ("Filter decay", 54),
                            ("Filter sustain", 55),
                            ("Filter release", 56),
                            ("Pressure → Cutoff", 50),
                            ("Slide → Cutoff", 52),
                        ],
                    );
                }
                Tab::Mod => {
                    let (Target::Track { lfo, .. } | Target::Rack { lfo, .. }) = target;
                    modulation::show(ui, chain, controls, lfo);
                    controls.sliders(
                        ui,
                        commands,
                        &[
                            ("Pitch attack", 38),
                            ("Pitch decay", 39),
                            ("Pitch envelope", 40),
                        ],
                    );
                    controls.choice(ui, commands, "LFO shape", 32, &modulation::SHAPES);
                    ui.horizontal_wrapped(|ui| {
                        controls.flag(ui, commands, "Tempo sync", 31);
                        controls.flag(ui, commands, "Retrigger", 33);
                    });
                    if controls.value(31) >= 0.5 {
                        controls.choice(ui, commands, "LFO division", 30, &modulation::DIVISIONS);
                    } else {
                        controls.sliders(ui, commands, &[("LFO rate", 30)]);
                    }
                    controls.sliders(
                        ui,
                        commands,
                        &[
                            ("LFO → Pitch", 34),
                            ("LFO → Cutoff", 35),
                            ("LFO → Volume", 36),
                            ("LFO → Pan", 37),
                            ("Wheel → LFO", 47),
                            ("Pressure → Level", 51),
                            ("Spread", 42),
                            ("Pan random", 43),
                        ],
                    );
                }
            }

            ui.collapsing("Voices and output", |ui| {
                controls.choice(ui, commands, "Voice mode", 17, &["Poly", "Mono", "Choke"]);
                if controls.value(17) < 0.25 {
                    let max = if program.playback == SamplerPlayback::Repitch {
                        16
                    } else {
                        4
                    };
                    let mut voice_limit = program.voice_limit.min(max);
                    if integer(ui, "Polyphony", &mut voice_limit, 1..=max) {
                        program.voice_limit = voice_limit;
                    }
                }
                controls.flag(ui, commands, "Sustain pedal", 49);
                controls.sliders(
                    ui,
                    commands,
                    &[
                        ("Level", 0),
                        ("Pan", 1),
                        ("Glide", 22),
                        ("Output", 26),
                        ("Vel → Volume", 20),
                    ],
                );
            });
            ui.collapsing(loc("Wheels"), |ui| {
                controls.sliders(
                    ui,
                    commands,
                    &[
                        ("Pitch bend", 44),
                        ("Mod wheel", 46),
                        ("Wheel → LFO", 47),
                        ("Wheel → Cutoff", 48),
                    ],
                );
            });
        });
        let destination = match target {
            Target::Track { .. } => ndms_session::PreparedSampleTarget::Instrument {
                track: chain.track,
                kind: ndms_session::SampleInstrumentKind::Sampler,
            },
            Target::Rack { destination, .. } => destination.clone(),
        };
        FileDrop::drop_on(ui, panel.response.rect, stamp, destination);
        if program != *original {
            commands.push(Command::SetSamplerProgram {
                device: card.id,
                program,
            });
        }
    }
}

fn project_clip_selector(
    ui: &mut Ui,
    chain: Chain<'_>,
    destination: &ndms_session::PreparedSampleTarget,
) {
    use crate::browser::{ClipSample, ClipSampleDrop};
    use ndms_session::ClipKind;

    let session = chain.session;
    let document = session.document();
    let mut clips = chain
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(index, node)| Some((session.track_id(index)?, node)))
        .flat_map(|(track, node)| {
            let arrangement = super::array(&node["audioClips"])
                .iter()
                .enumerate()
                .filter_map(move |(index, row)| {
                    Some((session.clip_id(track, ClipKind::Audio, index)?, row))
                });
            let slots = super::array(&node["sessionSlots"])
                .iter()
                .filter_map(move |row| {
                    let scene = usize::try_from(row["scene"].as_u64().unwrap_or(0)).ok()?;
                    Some((session.session_clip_id(track, scene)?, &row["audio"]))
                });
            arrangement.chain(slots)
        })
        .filter_map(|(clip, row)| {
            let reference = row["sample"].as_str().filter(|sample| !sample.is_empty())?;
            let path = Path::new(reference);
            if document.prepared_audio(path).is_none()
                && (path.is_absolute() || document.root().as_os_str().is_empty())
            {
                return None;
            }
            let name = row["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .or_else(|| path.file_name().and_then(|name| name.to_str()))
                .unwrap_or("Audio clip");
            Some((clip, name))
        })
        .peekable();
    ui.add_enabled_ui(clips.peek().is_some(), |ui| {
        ComboBox::from_id_salt("rack-sampler-source")
            .selected_text(loc("Choose project clip"))
            .width(ui.available_width().min(185.0))
            .height(220.0)
            .show_ui(ui, |ui| {
                for (clip, name) in clips {
                    if ui.selectable_label(false, name).clicked() {
                        ClipSampleDrop {
                            source: ClipSample {
                                stamp: session.stamp(),
                                clip,
                            },
                            target: destination.clone(),
                        }
                        .enqueue(ui.ctx());
                    }
                }
            });
    });
}

#[derive(Clone, Copy)]
struct Controls<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
}

impl Controls<'_> {
    fn value(self, index: usize) -> f64 {
        self.params[index].value()
    }

    fn set(self, commands: &mut Vec<Command>, index: usize, value: f64) {
        if self.value(index) != value {
            commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn sliders(self, ui: &mut Ui, commands: &mut Vec<Command>, entries: &[(&str, usize)]) {
        for &(label, index) in entries {
            let stamp = self.chain.session.stamp();
            let (changed, response, touch) = ui
                .scope(|ui| {
                    ui.spacing_mut().slider_width =
                        (ui.available_width() * 0.48).clamp(35.0, 100.0);
                    let label = ui.label(label);
                    held_slider(ui, stamp, self.value(index), |ui, value| {
                        ui.add(egui::Slider::new(value, 0.0..=1.0))
                            .labelled_by(label.id)
                    })
                })
                .inner;
            instrument_control(ui, &response, self.card, self.chain, index);
            record_touch(ui, self.card, self.chain, index, touch);
            if let Some(value) = changed {
                self.set(commands, index, value);
            }
        }
    }

    fn flag(self, ui: &mut Ui, commands: &mut Vec<Command>, label: &str, index: usize) {
        let mut on = self.value(index) >= 0.5;
        if ui.checkbox(&mut on, label).changed() {
            self.set(commands, index, f64::from(on));
        }
    }

    fn choice(
        self,
        ui: &mut Ui,
        commands: &mut Vec<Command>,
        label: &str,
        index: usize,
        choices: &[&str],
    ) {
        let steps = (choices.len() - 1) as f64;
        let mut current = (self.value(index) * steps).round() as usize;
        if choose(ui, label, &mut current, choices) {
            self.set(commands, index, current as f64 / steps);
        }
    }

    /// Range and loop points held on the waveform or in a field.
    fn hold_bounds(self, ui: &Ui, saved: Bounds, held: Bounds, frames: usize) {
        for (i, &(_, index)) in MARKERS.iter().enumerate() {
            if saved.0[i] != held.0[i] {
                let value = held.0[i] as f64 / frames as f64;
                child_touch(ui, self.card, self.chain, index, value);
            }
        }
    }

    fn set_bounds(
        self,
        commands: &mut Vec<Command>,
        previous: Bounds,
        next: Bounds,
        frames: usize,
    ) {
        for (i, &(_, index)) in MARKERS.iter().enumerate() {
            if previous.0[i] != next.0[i] {
                self.set(commands, index, next.0[i] as f64 / frames as f64);
            }
        }
    }
}

fn choose(ui: &mut Ui, label: &str, selected: &mut usize, choices: &[&str]) -> bool {
    let label = ui.label(label);
    ComboBox::from_id_salt(label.id)
        .width(ui.available_width().min(116.0))
        .truncate()
        .show_index(ui, selected, choices.len(), |index| choices[index])
        .labelled_by(label.id)
        .changed()
}

fn integer(
    ui: &mut Ui,
    label: &str,
    value: &mut usize,
    range: std::ops::RangeInclusive<usize>,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(label);
        ui.add(
            DragValue::new(value)
                .range(range)
                .clamp_existing_to_range(false),
        )
        .labelled_by(label.id)
        .changed()
    })
    .inner
}

fn number(
    ui: &mut Ui,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(label);
        ui.add(
            DragValue::new(value)
                .range(range)
                .clamp_existing_to_range(false)
                .speed(0.01)
                .suffix(suffix),
        )
        .labelled_by(label.id)
        .changed()
    })
    .inner
}

/// The Sample page while its waveform is missing. Only the graph depends on the sample, so what
/// follows it stays in place when the waveform arrives. SamplerInstrumentCard.cs 226 and 227.
fn page_without_sample(
    ui: &mut Ui,
    program: &SamplerProgram,
    controls: Controls<'_>,
    target: Target<'_>,
    text: &str,
) {
    let mut sample = Sample::silent();
    let bounds = Bounds::new(MARKERS.map(|(_, i)| controls.value(i)), sample.frames());
    let page = ui.push_id("no-sample", |ui| {
        ui.disable();
        let (program, commands) = (&mut program.clone(), &mut Vec::new());
        sample_page(ui, &mut sample, program, controls, commands, target, bounds);
    });
    let size = egui::vec2(page.response.rect.width(), wave::HEIGHT);
    let graph = egui::Rect::from_min_size(page.response.rect.min, size);
    let layout = egui::Layout::centered_and_justified(egui::Direction::TopDown);
    ui.new_child(egui::UiBuilder::new().max_rect(graph).layout(layout))
        .add(egui::Label::new(text).truncate());
}

fn sample_page(
    ui: &mut Ui,
    sample: &mut Sample,
    program: &mut SamplerProgram,
    controls: Controls<'_>,
    commands: &mut Vec<Command>,
    target: Target<'_>,
    bounds: Bounds,
) {
    let chain = controls.chain;
    let stamp = chain.session.stamp();
    let tempo = chain.session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap_or(120.0);
    let n = sample.frames();
    let mut next = bounds;
    let warped = !program.sliced && program.playback != SamplerPlayback::Repitch;
    let looping = !program.sliced && !warped && controls.value(7) >= 0.25;
    if let Some(change) = wave::show(
        ui,
        stamp,
        Wave {
            sample,
            bounds,
            looping,
            crossfade: if controls.value(7) < 0.75 {
                controls.value(18) * 0.2
            } else {
                0.0
            },
            slices: program.sliced.then_some(program),
            warps: warped.then_some(program.warp_markers()),
            playhead: target.position(),
        },
    ) {
        match change {
            Change::Held(value) => controls.hold_bounds(ui, bounds, value, n),
            Change::Bounds(value) => next = value,
            Change::InsertCut(frame) => add_cut(program, bounds, frame),
            Change::Cut { index, frame } => edit_cut(program, bounds, index, frame),
            Change::Warp { index, frame } => move_warp(program, n, index, frame),
            Change::InsertWarp(frame) => insert_wave_warp(program, frame, sample.rate()),
            Change::RemoveWarp(index) => remove_warp(program, index),
            Change::Audition(frame) => {
                if let Target::Track {
                    actions: Some(actions),
                    ..
                }
                | Target::Rack {
                    actions: Some(actions),
                    ..
                } = target
                    && let Some((note, _)) = program
                        .slice_regions(bounds.0[0]..bounds.0[1])
                        .find(|(_, region)| region.contains(&frame))
                    && !actions.enqueue(1, i32::from(note), 1.)
                {
                    ui.label(loc("Sampler preview queue is busy"));
                }
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(loc("Snap to zero")).clicked() {
            for marker in 0..4 {
                let frame = sample.snap(next.0[marker], next.limits(marker, n));
                next = next.at(marker, frame, n);
            }
        }
        if ui
            .add_enabled(
                sample.trim.is_some(),
                egui::Button::new(loc("Trim silence")),
            )
            .clicked()
            && let Some([a, b]) = sample.trim
        {
            next = next.with_range(a, b);
        }
    });
    next = sample.window.range_fields(ui, next, n);
    if let Some(held) = sample.window.draft {
        controls.hold_bounds(ui, bounds, held, n);
    }
    controls.flag(ui, commands, "Reverse", 6);
    next = slicing::show(ui, stamp, sample, program, bounds, next);
    controls.set_bounds(commands, bounds, next, n);
    if program.playback != SamplerPlayback::Repitch {
        warp_editor(ui, program, n, sample.rate(), tempo);
    }
    if program.sliced {
        if matches!(target, Target::Track { .. }) {
            slice_export(ui, chain, commands, sample, program, next);
        }
        slice_editor(ui, program, next);
    } else if program.playback == SamplerPlayback::Repitch {
        let reverse = controls.value(6) >= 0.5;
        let loop_mode = (controls.value(7) * 2.0).round() as usize;
        let mut choice = if loop_mode == 1 && reverse {
            3
        } else {
            loop_mode
        };
        if choose(ui, "Loop", &mut choice, &["Off", "Fwd", "Ping", "Rev"]) {
            let normalized = [0.0, 0.5, 1.0, 0.5][choice];
            controls.set(commands, 7, normalized);
            if choice != 0 {
                controls.set(commands, 6, f64::from(choice == 3));
                for (i, &(_, index)) in MARKERS.iter().enumerate() {
                    controls.set(commands, index, next.0[i] as f64 / n as f64);
                }
            }
        }
        controls.sliders(ui, commands, &[("Crossfade", 18)]);
    }
}

fn slice_editor(ui: &mut Ui, program: &mut SamplerProgram, bounds: Bounds) {
    let [a, b, _, _] = bounds.0;
    let mut policy = program.policy as usize;
    if choose(
        ui,
        "Slice policy",
        &mut policy,
        &["Trigger", "Gate", "Thru"],
    ) {
        program.policy = [
            SamplerSlicePolicy::Trigger,
            SamplerSlicePolicy::Gate,
            SamplerSlicePolicy::Thru,
        ][policy];
    }
    let mut loop_mode = program.loop_mode as usize;
    if choose(ui, "Slice loop", &mut loop_mode, &["Off", "Fwd", "Ping"]) {
        program.loop_mode = [
            SamplerLoopMode::Off,
            SamplerLoopMode::Forward,
            SamplerLoopMode::PingPong,
        ][loop_mode];
    }
    number(ui, "Fade in", &mut program.fade_in, 0.0..=0.5, " s");
    number(ui, "Fade out", &mut program.fade_out, 0.0..=0.5, " s");
    let max_note = 128 - program.slice_regions(a..b).count();
    let mut note = usize::from(program.first_note).min(max_note);
    if integer(ui, "First MIDI note", &mut note, 0..=max_note) {
        program.first_note = note as u8;
    }
    ui.small(
        loc("Click to audition on a Sampler track. Double-click to add or remove a cut. Drag a cut to move it."),
    );
    ui.collapsing(loc("Slice frames"), |ui| {
        let id = ui.id().with("new-slice-frame");
        let mut frame = ui
            .data(|data| data.get_temp::<usize>(id))
            .unwrap_or(a.midpoint(b))
            .clamp(a, b);
        integer(ui, "New cut", &mut frame, a..=b);
        if ui.button(loc("Add cut")).clicked() {
            add_cut(program, bounds, frame);
        }
        ui.data_mut(|data| data.insert_temp(id, frame));
        egui::ScrollArea::vertical()
            .max_height(145.0)
            .show(ui, |ui| {
                for (index, cut) in program.cuts().to_vec().into_iter().enumerate() {
                    ui.push_id(index, |ui| {
                        let mut frame = cut.unsigned_abs() as usize;
                        if integer(ui, &format!("Cut {}", index + 1), &mut frame, a..=b) {
                            edit_cut(program, bounds, index, Some(frame));
                        }
                        if ui
                            .button("Remove")
                            .on_hover_text(format!("Remove cut {}", index + 1))
                            .clicked()
                        {
                            edit_cut(program, bounds, index, None);
                        }
                    });
                }
            });
    });
}

fn slice_export(
    ui: &mut Ui,
    chain: Chain<'_>,
    commands: &mut Vec<Command>,
    sample: &Sample,
    program: &SamplerProgram,
    bounds: Bounds,
) {
    let clips = super::array(&chain.node["midiClips"]);
    let default_beat = clips
        .iter()
        .filter_map(|clip| Some(clip["startBeat"].as_f64()? + clip["lengthBeats"].as_f64()?))
        .fold(0.0, f64::max);
    let id = ui.id().with("sampler-export-beat");
    let mut beat = ui
        .data(|data| data.get_temp::<f64>(id))
        .unwrap_or(default_beat);
    number(ui, "Export at beat", &mut beat, 0.0..=100_000.0, "");
    let (midi, rack) = ui
        .horizontal_wrapped(|ui| {
            (
                ui.button(loc("Create MIDI clip")).clicked(),
                ui.button(loc("Slice to Drum Rack")).clicked(),
            )
        })
        .inner;
    if rack && let Some(sample) = chain.node["instrument"]["sampler"]["sample"].as_str() {
        commands.push(Command::SamplerSlicesToDrumRack {
            track: chain.track,
            sample: sample.to_owned(),
            start_beat: beat,
        });
    }
    if midi
        && let Ok(tempo) =
            ndms_transport::TempoMap::from_manifest(chain.session.document().manifest())
    {
        let [a, b, _, _] = bounds.0;
        let source_bpm = program.source_bpm;
        let seconds = tempo.seconds_at(beat);
        let offset = |frame| {
            let elapsed = (frame - a) as f64 / sample.rate();
            if source_bpm > 0.0 {
                elapsed * source_bpm / 60.0
            } else {
                tempo.beat_at_seconds(seconds + elapsed) - beat
            }
        };
        let notes = program
            .slice_regions(a..b)
            .map(|(pitch, frames)| {
                let start = offset(frames.start);
                SessionNote {
                    pitch,
                    start,
                    length: offset(frames.end) - start,
                    velocity: 1.0,
                    articulation: 0,
                }
            })
            .collect();
        commands.push(Command::CreateMidiClip {
            track: chain.track,
            start_beat: beat,
            length_beats: offset(b),
        });
        commands.push(Command::AppendMidiNotes {
            track: chain.track,
            index: clips.len(),
            notes,
        });
    }
    ui.data_mut(|data| data.insert_temp(id, beat));
}

fn set_cuts(program: &mut SamplerProgram, bounds: Bounds, cuts: Vec<i64>) {
    program.set_cuts(cuts);
    let count = program.slice_regions(bounds.0[0]..bounds.0[1]).count();
    program.first_note = program.first_note.min((128 - count) as u8);
}

fn generate_cuts(
    program: &mut SamplerProgram,
    bounds: Bounds,
    generated: impl IntoIterator<Item = i64>,
) {
    let mut cuts: Vec<_> = program
        .cuts()
        .iter()
        .copied()
        .filter(|cut| *cut > 0)
        .collect();
    for frame in generated {
        if cuts.len() == 63 {
            break;
        }
        if frame > bounds.0[0] as i64
            && frame < bounds.0[1] as i64
            && !cuts.iter().any(|cut| cut.abs() == frame)
        {
            cuts.push(-frame);
        }
    }
    cuts.sort_unstable_by_key(|cut| cut.abs());
    set_cuts(program, bounds, cuts);
}

fn add_cut(program: &mut SamplerProgram, bounds: Bounds, frame: usize) {
    let [a, b, _, _] = bounds.0;
    if frame <= a || frame >= b || program.cuts().len() >= 63 {
        return;
    }
    let mut cuts = program.cuts().to_vec();
    let frame = frame as i64;
    if let Err(index) = cuts.binary_search_by_key(&frame, |cut| cut.abs()) {
        cuts.insert(index, frame);
        set_cuts(program, bounds, cuts);
    }
}

fn edit_cut(program: &mut SamplerProgram, bounds: Bounds, index: usize, frame: Option<usize>) {
    let [a, b, _, _] = bounds.0;
    let mut cuts = program.cuts().to_vec();
    if let Some(frame) = frame {
        let low = cuts
            .get(index.wrapping_sub(1))
            .map_or(a, |cut| a.max(cut.unsigned_abs() as usize))
            + 1;
        let high = cuts
            .get(index + 1)
            .map_or(b, |cut| b.min(cut.unsigned_abs() as usize))
            .saturating_sub(1);
        if low <= high {
            cuts[index] = frame.clamp(low, high) as i64;
        }
    } else {
        cuts.remove(index);
    }
    set_cuts(program, bounds, cuts);
}

fn warp_editor(ui: &mut Ui, program: &mut SamplerProgram, frames: usize, rate: f64, tempo: f64) {
    choose(
        ui,
        "Warp algorithm",
        &mut program.warp_mode,
        &["Complex", "Complex Pro", "Beats", "Tones", "Texture"],
    );
    if program.warp_mode == 1 {
        let mut formant = f64::from(program.formant);
        if number(ui, "Formant", &mut formant, -12.0..=12.0, " st") {
            program.formant = formant as f32;
        }
    }
    if program.sliced {
        return;
    }
    let bpm = if program.source_bpm > 0.0 {
        program.source_bpm
    } else {
        tempo.clamp(20.0, 400.0)
    };
    ui.collapsing(loc("Warp markers"), |ui| {
        let markers = program.warp_markers().to_vec();
        let id = ui.id().with("new-warp-marker");
        let (mut position, mut beat) = ui
            .data(|data| data.get_temp::<(usize, f64)>(id))
            .unwrap_or((frames / 2, (frames / 2) as f64 / rate * bpm / 60.0));
        integer(ui, "New marker frame", &mut position, 0..=frames);
        number(ui, "New marker beat", &mut beat, 0.0..=100_000.0, " beats");
        if ui
            .add_enabled(markers.len() < 64, egui::Button::new("Add warp marker"))
            .clicked()
        {
            insert_warp(program, position, beat);
        }
        ui.data_mut(|data| data.insert_temp(id, (position, beat)));
        egui::ScrollArea::vertical()
            .max_height(145.0)
            .show(ui, |ui| {
                for (index, [frame, beat]) in markers.into_iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let mut next_frame = frame as usize;
                            if integer(
                                ui,
                                &format!("Marker {}", index + 1),
                                &mut next_frame,
                                0..=frames,
                            ) {
                                move_warp(program, frames, index, next_frame);
                            }
                            let mut next_beat = beat;
                            if number(ui, "Beat", &mut next_beat, 0.0..=100_000.0, " beats") {
                                let mut updated = program.warp_markers().to_vec();
                                if updated
                                    .get(index + 1)
                                    .is_none_or(|marker| next_beat < marker[1])
                                    && index
                                        .checked_sub(1)
                                        .is_none_or(|prior| updated[prior][1] < next_beat)
                                {
                                    updated[index][1] = next_beat;
                                    program.set_warp_markers(updated);
                                }
                            }
                            if ui
                                .button("Remove")
                                .on_hover_text(format!("Remove warp marker {}", index + 1))
                                .clicked()
                            {
                                remove_warp(program, index);
                            }
                        })
                    });
                }
            });
    });
}

fn insert_wave_warp(program: &mut SamplerProgram, frame: usize, rate: f64) {
    let markers = program.warp_markers();
    let beat = if markers.len() >= 2 {
        let next = markers
            .partition_point(|m| m[0] < frame as f64)
            .clamp(1, markers.len() - 1);
        let [a, start] = markers[next - 1];
        let [b, end] = markers[next];
        (start + (frame as f64 - a) / (b - a) * (end - start)).max(0.)
    } else {
        let bpm = if program.source_bpm > 0. {
            program.source_bpm
        } else {
            120.
        };
        frame as f64 * bpm / (60. * rate)
    };
    if markers.is_empty() && frame > 0 {
        program.set_warp_markers(vec![[0., 0.]]);
    }
    insert_warp(program, frame, beat);
}

fn insert_warp(program: &mut SamplerProgram, frame: usize, beat: f64) {
    let markers = program.warp_markers();
    let at = markers.partition_point(|m| m[0] < frame as f64);
    if markers.len() < 64
        && beat.is_finite()
        && markers
            .get(at)
            .is_none_or(|m| m[0] > frame as f64 && m[1] > beat)
        && (at == 0 || markers[at - 1][1] < beat)
    {
        let mut updated = markers.to_vec();
        updated.insert(at, [frame as f64, beat]);
        program.set_warp_markers(updated);
    }
}

fn remove_warp(program: &mut SamplerProgram, index: usize) {
    let mut markers = program.warp_markers().to_vec();
    markers.remove(index);
    program.set_warp_markers(markers);
}

fn move_warp(program: &mut SamplerProgram, frames: usize, index: usize, frame: usize) {
    let mut markers = program.warp_markers().to_vec();
    let low = index
        .checked_sub(1)
        .map_or(0, |previous| markers[previous][0] as usize + 1);
    let high = markers
        .get(index + 1)
        .map_or(frames, |next| (next[0] as usize).saturating_sub(1))
        .min(frames);
    if low <= high {
        markers[index][0] = frame.clamp(low, high) as f64;
        program.set_warp_markers(markers);
    }
}

fn root_keyboard(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    commands: &mut Vec<Command>,
    scope: &[f32],
) {
    let sounding = scope.get(4).filter(|note| **note >= 0.0);
    let sounding = sounding.map(|note| note.round() as usize);
    let sampler = &card.value["sampler"];
    let mut root = sampler["rootNote"].as_u64().unwrap_or(60).min(127) as usize;
    let committed = root;
    let keys = (root / 12).saturating_sub(1) * 12..=((root / 12 + 2) * 12 - 1).min(127);
    ui.horizontal_wrapped(|ui| {
        for note in keys {
            let mut name = egui::RichText::new(note_name(note));
            if sounding == Some(note) {
                name = name.color(theme::color(theme::GREEN)).underline();
            }
            if ui
                .selectable_label(root == note, name)
                .on_hover_text(format!("Set root to {}", note_name(note)))
                .clicked()
            {
                root = note;
            }
        }
    });
    integer(ui, "Root MIDI note", &mut root, 0..=127);
    let inferred = sampler["sample"].as_str().and_then(detect_root);
    if ui
        .add_enabled(
            inferred.is_some(),
            egui::Button::new(loc("Detect from file name")),
        )
        .clicked()
        && let Some(note) = inferred
    {
        root = note;
    }
    if root != committed {
        commands.push(Command::SetSampleRoot {
            track: chain.track,
            kind: SampleInstrumentKind::Sampler,
            root: root as u8,
        });
    }
}

fn note_name(note: usize) -> String {
    const NAMES: [&str; 12] = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", NAMES[note % 12], note as i32 / 12 - 1)
}

fn detect_root(reference: &str) -> Option<usize> {
    let name = Path::new(reference.rsplit(['/', '\\']).next()?)
        .file_stem()?
        .to_str()?;
    let mut result = None;
    for (index, letter) in name.char_indices() {
        if name[..index].ends_with(|c: char| c.is_ascii_alphanumeric()) {
            continue;
        }
        let pitch = match letter.to_ascii_lowercase() {
            'c' => 0,
            'd' => 2,
            'e' => 4,
            'f' => 5,
            'g' => 7,
            'a' => 9,
            'b' => 11,
            _ => continue,
        };
        let rest = &name[index + letter.len_utf8()..];
        let (pitch, rest) = match rest.chars().next() {
            Some('#' | '♯') => (pitch + 1, &rest[rest.chars().next()?.len_utf8()..]),
            Some('b' | '♭') => (pitch - 1, &rest[rest.chars().next()?.len_utf8()..]),
            _ => (pitch, rest),
        };
        let (sign, rest) = rest.strip_prefix('-').map_or((1, rest), |rest| (-1, rest));
        if let [digit @ b'0'..=b'9', trailing @ ..] = rest.as_bytes()
            && !trailing.first().is_some_and(u8::is_ascii_digit)
        {
            let note = (sign * i32::from(digit - b'0') + 1) * 12 + pitch;
            if (0..=127).contains(&note) {
                result = Some(note as usize);
            }
        }
    }
    result
}
