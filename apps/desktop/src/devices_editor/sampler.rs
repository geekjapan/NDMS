// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Sampler card behavior follows Nota at ea4778c2.

use crate::settings::loc;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, ComboBox, DragValue, Ui};
use ndms_instruments::{
    SamplerLoopMode, SamplerPlayback, SamplerProgram, SamplerSlicePolicy, detect_root,
};
use ndms_racks::EmbeddedSample;
use ndms_session::{Command, DeviceId, SampleInstrumentKind, SessionNote, Stamp};

use super::{
    Card, Chain, envelope,
    fields::{
        BIPOLAR, Fields, PERCENT, Unit, dimmed,
        parts::{root_key, step},
        row, tabs_with, tips,
    },
    filter_graph,
    parameters::{Parameter, child_touch, graph_entry},
    sample_selector,
    volt::wheel,
};
use crate::{editor::note_name, theme};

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

const ATTACK: Unit = Unit::Seconds(0.0005, 4.0);
const RELEASE: Unit = Unit::Seconds(0.002, 6.0);
const DECIBELS: Unit = Unit::Tenths(-24.0, 24.0, "dB");
const OCTAVES: Unit = Unit::Tenths(-6.0, 6.0, "oct");
const PRESSURE: Unit = Unit::Tenths(-4.0, 4.0, "oct");
const LOOPS: [&str; 4] = ["Off", "Fwd", "Ping", "Rev"];
const FILTERS: [&str; 5] = ["Off", "LP", "HP", "BP", "Notch"];
const WHEELS: f32 = 134.0;
const RAIL: f32 = 190.0;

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
        wheels: Option<[f32; 2]>,
        actions: Option<&'a ndms_effects::ActionSender>,
        playhead: f64,
    },
    Rack {
        sample: &'a RackSample,
        scope: &'a [f32],
        lfo: Option<ndms_instruments::LfoPlayback>,
        wheels: Option<[f32; 2]>,
        position: Option<f32>,
        actions: Option<&'a ndms_effects::ActionSender>,
        pitch_wheel: Option<wheel::Route<'a>>,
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

    /// What the playing instrument publishes: the voices, their note and cutoff, the mod wheel.
    fn scope(self) -> &'a [f32] {
        match self {
            Self::Track { live, .. } => live.map_or(&[], |(scope, ..)| scope),
            Self::Rack { scope, .. } => scope,
        }
    }

    /// A value of the loudest voice, which reads below zero while nothing sounds.
    fn sounding(self, index: usize) -> Option<f32> {
        self.scope()
            .get(index)
            .copied()
            .filter(|value| *value >= 0.)
    }

    fn actions(self) -> Option<&'a ndms_effects::ActionSender> {
        match self {
            Self::Track { actions, .. } | Self::Rack { actions, .. } => actions,
        }
    }

    fn lfo(self) -> Option<ndms_instruments::LfoPlayback> {
        match self {
            Self::Track { lfo, .. } | Self::Rack { lfo, .. } => lfo,
        }
    }

    fn position(self) -> Option<f32> {
        match self {
            Self::Track { live, .. } => live.and_then(|(scope, ..)| scope.get(1).copied()),
            Self::Rack { position, .. } => position,
        }
    }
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
        let Some(mut fields) = Fields::new(card, chain, params, commands) else {
            return;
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
            ui.spacing_mut().interact_size = egui::vec2(0.0, 18.0);
            let width = ui.available_width().min(760.0);
            ui.set_width(width);
            if width >= 600.0 {
                let gap = ui.spacing().item_spacing.x;
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(WHEELS);
                        wheels(ui, &mut fields, target);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(width - WHEELS - RAIL - 2.0 * gap);
                        sound(ui, &mut self.source, &mut fields, &mut program, target);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(RAIL);
                        rail(ui, &mut fields, &mut program);
                    });
                });
            } else {
                sound(ui, &mut self.source, &mut fields, &mut program, target);
                ui.separator();
                wheels(ui, &mut fields, target);
                rail(ui, &mut fields, &mut program);
            }
        });
        let destination = match target {
            Target::Track { .. } => ndms_session::PreparedSampleTarget::Instrument {
                track: chain.track,
                kind: ndms_session::SampleInstrumentKind::Sampler,
            },
            Target::Rack { destination, .. } => destination.clone(),
        };
        let commands = fields.commands;
        FileDrop::drop_on(ui, panel.response.rect, stamp, destination);
        if program != *original {
            commands.push(Command::SetSamplerProgram {
                device: card.id,
                program,
            });
        }
    }
}

fn sound(
    ui: &mut Ui,
    source: &mut Source,
    fields: &mut Fields<'_>,
    program: &mut SamplerProgram,
    target: Target<'_>,
) {
    let (card, chain) = (fields.card, fields.chain);
    let stamp = chain.session.stamp();
    let titles = ["Sample", "Pitch", "Env", "Filter", "Mod"];
    let tab = tabs_with(ui, &titles, |ui, tab| {
        ui.label(theme::secondary(summary(fields, program, tab)));
    });
    ui.separator();
    let reference = card.value["sampler"]["sample"].as_str().unwrap_or_default();
    let input = match target {
        Target::Track { .. } => {
            if tab == 0 {
                sample_selector(ui, card, chain.tracks, fields.commands);
            }
            (!reference.is_empty()).then_some(Input::Project(chain.session.document(), reference))
        }
        Target::Rack {
            sample,
            destination,
            ..
        } => {
            if tab == 0 {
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
        match source.get(ui.ctx(), stamp.generation, input) {
            Some(Ok(sample)) => {
                ui.push_id(reference, |ui| {
                    let frames = sample.frames();
                    let stored = MARKERS.map(|(_, i)| fields.params[i].value());
                    let bounds = Bounds::new(stored, frames);
                    let next = slicing::update(ui, chain.session, sample, program, bounds);
                    set_bounds(fields, bounds, next, frames);
                    if tab == 0 {
                        sample_page(ui, sample, program, fields, target, next);
                    } else if sample.pending.is_some() {
                        ui.small(loc("Analyzing…"));
                    }
                });
            }
            Some(Err(error)) if tab == 0 => {
                let text = format!("Waveform unavailable · {error}");
                page_without_sample(ui, program, fields, target, &text);
            }
            None if tab == 0 => {
                page_without_sample(ui, program, fields, target, "Loading waveform…");
            }
            _ => {}
        }
    }
    match tab {
        0 => {}
        1 => pitch_page(ui, fields, target),
        2 => envelope_page(ui, fields, target),
        3 => filter_page(ui, fields, target),
        _ => modulation::show(ui, fields, target),
    }
}

/// The controller moves the Mod Wheel control itself (SamplerVoices.cpp:15), so the wheel
/// follows it.
fn wheels(ui: &mut Ui, fields: &mut Fields<'_>, target: Target<'_>) {
    let (live, route) = match target {
        Target::Track { wheels, .. } => (
            wheels,
            Some(wheel::Route::Track(fields.chain.track, fields.card.id)),
        ),
        Target::Rack {
            wheels,
            pitch_wheel,
            ..
        } => (wheels, pitch_wheel),
    };
    let [bend, amount] = fields.live_wheels(ui, live);
    let bend = wheel::Pitch::Added(bend);
    let modulates = "Mod wheel · opens the LFO and the cutoff as far as Wheel says";
    fields.wheels(ui, route, bend, amount, modulates);
}

fn rail(ui: &mut Ui, fields: &mut Fields<'_>, program: &mut SamplerProgram) {
    let repitch = program.playback == SamplerPlayback::Repitch;
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Voices", 12.0));
        fields.chips(ui, "voicemode", "Voice", &["Poly", "Mono", "Choke"]);
    });
    if step(fields.value("voicemode"), 3) == 0 {
        let max = if repitch { 16 } else { 4 };
        let mut voice_limit = program.voice_limit.min(max);
        if integer(ui, "Polyphony", &mut voice_limit, 1..=max) {
            program.voice_limit = voice_limit;
        }
    }
    row(ui, |ui| {
        fields.number(ui, "volume", "Level", Unit::Gain);
        fields.number(ui, "pan", "Pan", Unit::Pan);
        dimmed(ui, !repitch || program.sliced, |ui| {
            fields.number(ui, "glide", "Glide", Unit::Lag(0.001, 2.0));
        });
    });
    fields.toggle(ui, "pedal", "Sustain pedal");
    ui.label(theme::strong("Output", 12.0));
    row(ui, |ui| {
        fields.number(ui, "output", "Volume", PERCENT);
        fields.number(ui, "velamount", "Vel → Vol", PERCENT);
    });
}

/// What the open tab holds, in a few words.
fn summary(fields: &Fields<'_>, program: &SamplerProgram, tab: usize) -> String {
    let read = |id: &str, unit: Unit| unit.format(fields.value(id));
    match tab {
        0 => {
            let mode = if program.sliced {
                "sliced"
            } else {
                match program.playback {
                    SamplerPlayback::Repitch => return String::new(),
                    SamplerPlayback::Stretch => "stretch",
                    SamplerPlayback::Sync => "sync",
                }
            };
            if program.source_bpm > 0.0 {
                format!("{mode} · {:.1} BPM", program.source_bpm)
            } else {
                mode.into()
            }
        }
        1 => {
            let root = root_of(fields);
            format!(
                "root {} · keytrack {}",
                note_name(root),
                read("pitchtrack", PERCENT)
            )
        }
        3 => match filter_kind(fields) {
            0 => "off · the sample passes untouched".into(),
            kind => format!(
                "{} {} dB/oct · {} · reso {}",
                FILTERS[kind],
                if fields.on("filterslope") { 24 } else { 12 },
                read("cutoff", filter_graph::SAMPLER),
                read("resonance", PERCENT)
            ),
        },
        _ => String::new(),
    }
}

/// The name that the sample was brought in with, or that of its file.
fn sample_name(sampler: &serde_json::Value) -> &str {
    let file = || {
        let reference = Path::new(sampler["sample"].as_str()?);
        reference.file_name()?.to_str()
    };
    let prepared = sampler["ndmsPreparedSample"]["name"].as_str();
    prepared.or_else(file).unwrap_or_default()
}

fn root_of(fields: &Fields<'_>) -> u8 {
    let root = fields.card.value["sampler"]["rootNote"].as_u64();
    root.unwrap_or(60).min(127) as u8
}

fn pitch_page(ui: &mut Ui, fields: &mut Fields<'_>, target: Target<'_>) {
    let root = root_of(fields);
    let name = sample_name(&fields.card.value["sampler"]);
    // The key that plays the sample at its own pitch.
    let track = fields.value("pitchtrack");
    let shift = (fields.value("transpose") - 0.5) * 48. + (fields.value("detune") - 0.5);
    let natural = (track >= 0.01).then(|| (f64::from(root) - shift / track).round());
    let playing = target.sounding(4).map(f32::round);
    let mut next = keyboard::show(ui, root, natural, playing, Some(track));
    row(ui, |ui| {
        let semitones = Unit::Range(-24.0, 24.0, "st", 0);
        fields.number(ui, "transpose", "Transpose", semitones);
        fields.number(ui, "detune", "Detune", Unit::Range(-50.0, 50.0, "c", 0));
        fields.number(ui, "pitchtrack", "Keytrack", PERCENT);
        fields.number(ui, "bendrange", "Bend range", Unit::Steps(0.0, 24.0, "st"));
        root_key(ui, fields, SampleInstrumentKind::Sampler, root, name);
    });
    let named = detect_root(name);
    let help = match named {
        Some(note) => format!("The file's name makes {} the root", note_name(note)),
        None => "The file's name holds no note such as C4, F#3 or Eb2".into(),
    };
    let detect = egui::Button::new("Detect from file name").selected(named == Some(root));
    let detect = ui.add_enabled(named.is_some(), detect);
    if detect
        .on_hover_text(&help)
        .on_disabled_hover_text(&help)
        .clicked()
    {
        next = named;
    }
    if let Some(root) = next.filter(|&note| note != root) {
        fields.commands.push(Command::SetSampleRoot {
            track: fields.chain.track,
            kind: SampleInstrumentKind::Sampler,
            root,
        });
    }
}

fn envelope_page(ui: &mut Ui, fields: &mut Fields<'_>, target: Target<'_>) {
    envelope::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        target.scope(),
    );
    row(ui, |ui| {
        fields.number(ui, "attack", "Attack", ATTACK);
        fields.number(ui, "decay", "Decay", RELEASE);
        fields.number(ui, "sustain", "Sustain", Unit::Gain);
        fields.number(ui, "release", "Release", RELEASE);
        fields.number(ui, "dcurve", "Decay curve", BIPOLAR);
        fields.number(ui, "rcurve", "Rel curve", BIPOLAR);
        fields.number(ui, "pressurelevel", "Press → Level", PERCENT);
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::secondary("Curve"));
        fields.chips(ui, "envexp", "Envelope", &["Lin", "Exp"]);
        velocity_switch(ui, fields);
    });
}

/// Velocity off and back on at the depth it had.
fn velocity_switch(ui: &mut Ui, fields: &mut Fields<'_>) {
    let key = ui.id().with("velocity-depth");
    let amount = fields.value("velamount");
    let mut on = amount > 0.005;
    if on {
        ui.data_mut(|data| data.insert_temp(key, amount));
    }
    let response = ui
        .checkbox(&mut on, "Velocity → Volume")
        .on_hover_text("Velocity sets the level · Vel → Vol says how much");
    fields.control(ui, &response, "velamount");
    if response.changed() {
        let depth = ui.data(|data| data.get_temp::<f64>(key)).unwrap_or(1.0);
        fields.set("velamount", if on { depth } else { 0.0 });
    }
}

/// Off, low, high, band or notch. The notch is a switch of its own over the other four.
fn filter_kind(fields: &Fields<'_>) -> usize {
    if fields.on("filternotch") {
        4
    } else {
        step(fields.value("filtertype"), 4)
    }
}

fn filter_page(ui: &mut Ui, fields: &mut Fields<'_>, target: Target<'_>) {
    let kind = filter_kind(fields);
    let live = filter_graph::Live {
        spectrum: target.live().map(|(_, rate, audio)| (rate, audio)),
        scope: target.scope(),
    };
    filter_graph::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        live,
    );
    ui.horizontal_wrapped(|ui| {
        for (index, label) in FILTERS.into_iter().enumerate() {
            let id = if index == 4 {
                "filternotch"
            } else {
                "filtertype"
            };
            if fields.choice(ui, id, "Filter", label, index == kind) {
                fields.set("filternotch", f64::from(index == 4));
                if index < 4 {
                    fields.set("filtertype", index as f64 / 3.0);
                }
            }
        }
        fields.chips(ui, "filterslope", "Filter", &["12 dB", "24 dB"]);
        fields.toggle(ui, "envcutoff", "Env → Cutoff");
    });
    let off = kind == 0;
    let still = off || !fields.on("envcutoff");
    row(ui, |ui| {
        dimmed(ui, off, |ui| {
            fields.number(ui, "cutoff", "Cutoff", filter_graph::SAMPLER);
            fields.number(ui, "resonance", "Reso", PERCENT);
            fields.number(ui, "filterdrive", "Drive", Unit::Range(0.0, 24.0, "dB", 1));
            fields.number(ui, "keytrack", "Keytrack", PERCENT);
            fields.number(ui, "wheelcutoff", "Wheel", OCTAVES);
            fields.number(ui, "velfilter", "Velocity", OCTAVES);
            fields.number(ui, "mpepressure", "Pressure", PRESSURE);
            fields.number(ui, "mpeslide", "Slide", PRESSURE);
        });
    });
    row(ui, |ui| {
        dimmed(ui, still, |ui| {
            fields.number(ui, "envamount", "Env", OCTAVES);
            fields.number(ui, "fattack", "Attack", ATTACK);
            fields.number(ui, "fdecay", "Decay", RELEASE);
            fields.number(ui, "fsustain", "Sustain", Unit::Gain);
            fields.number(ui, "frelease", "Release", RELEASE);
        });
    });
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

/// Store a marker on the exact frame it was put on.
fn set_marker(fields: &mut Fields<'_>, index: usize, value: f64) {
    if fields.params[index].value() != value {
        fields.commands.push(Command::SetDeviceParameter {
            device: fields.card.id,
            index,
            value,
        });
    }
}

/// Range and loop points held on the waveform or in a field.
fn hold_bounds(ui: &Ui, fields: &Fields<'_>, saved: Bounds, held: Bounds, frames: usize) {
    for (i, &(_, index)) in MARKERS.iter().enumerate() {
        if saved.0[i] != held.0[i] {
            let value = held.0[i] as f64 / frames as f64;
            child_touch(ui, fields.card, fields.chain, index, value);
        }
    }
}

fn set_bounds(fields: &mut Fields<'_>, previous: Bounds, next: Bounds, frames: usize) {
    for (i, &(_, index)) in MARKERS.iter().enumerate() {
        if previous.0[i] != next.0[i] {
            set_marker(fields, index, next.0[i] as f64 / frames as f64);
        }
    }
}

/// The label of a setting, which tells on hover what it does.
fn setting(ui: &mut Ui, label: &str) -> egui::Response {
    explained(ui.label(label), label)
}

fn explained(response: egui::Response, label: &str) -> egui::Response {
    match tips::setting(label) {
        Some(tip) => response.on_hover_text(tip),
        None => response,
    }
}

/// A button that tells on hover what it does.
fn action(ui: &mut Ui, label: &'static str) -> bool {
    explained(ui.button(loc(label)), label).clicked()
}

fn choose(ui: &mut Ui, label: &str, selected: &mut usize, choices: &[&str]) -> bool {
    let label = setting(ui, label);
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
        let label = setting(ui, label);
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
        let label = setting(ui, label);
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
    fields: &mut Fields<'_>,
    target: Target<'_>,
    text: &str,
) {
    let mut sample = Sample::silent();
    let stored = MARKERS.map(|(_, i)| fields.params[i].value());
    let bounds = Bounds::new(stored, sample.frames());
    let before = fields.commands.len();
    let page = ui.push_id("no-sample", |ui| {
        ui.disable();
        let mut draft = program.clone();
        sample_page(ui, &mut sample, &mut draft, fields, target, bounds);
    });
    fields.commands.truncate(before);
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
    fields: &mut Fields<'_>,
    target: Target<'_>,
    bounds: Bounds,
) {
    let chain = fields.chain;
    let stamp = chain.session.stamp();
    let tempo = chain.session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap_or(120.0);
    let n = sample.frames();
    let mut next = bounds;
    let warped = !program.sliced && program.playback != SamplerPlayback::Repitch;
    let loop_mode = step(fields.value("loopmode"), 3);
    let looping = !program.sliced && !warped && loop_mode > 0;
    let root = root_of(fields);
    if let Some(change) = wave::show(
        ui,
        stamp,
        Wave {
            sample,
            bounds,
            looping,
            crossfade: if loop_mode < 2 {
                fields.value("loopxfade") * 0.2
            } else {
                0.0
            },
            device: fields.card.id,
            caption: format!(
                "{} · {:.2} s · root {}",
                Unit::Hertz(1.0, 1_000_000.0).format(sample.rate().ln() / 1e6_f64.ln()),
                n as f64 / sample.rate(),
                note_name(root)
            ),
            slices: program.sliced.then_some(program),
            warps: warped.then_some(program.warp_markers()),
            playhead: target.position(),
        },
    ) {
        match change {
            Change::Held(value) => hold_bounds(ui, fields, bounds, value, n),
            Change::Bounds(value) => next = value,
            Change::InsertCut(frame) => add_cut(program, bounds, frame),
            Change::Cut { index, frame } => edit_cut(program, bounds, index, frame),
            Change::Warp { index, frame } => move_warp(program, n, index, frame),
            Change::InsertWarp(frame) => insert_wave_warp(program, frame, sample.rate()),
            Change::RemoveWarp(index) => remove_warp(program, index),
            Change::Audition(frame) => {
                if let Some(actions) = target.actions()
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
        if action(ui, "Snap to zero") {
            for marker in 0..4 {
                let frame = sample.snap(next.0[marker], next.limits(marker, n));
                next = next.at(marker, frame, n);
            }
        }
        let trim = "Trim silence";
        let button = ui.add_enabled(sample.trim.is_some(), egui::Button::new(loc(trim)));
        if explained(button, trim).clicked()
            && let Some([a, b]) = sample.trim
        {
            next = next.with_range(a, b);
        }
    });
    next = sample.window.range_fields(ui, next, n);
    if let Some(held) = sample.window.draft {
        hold_bounds(ui, fields, bounds, held, n);
    }
    fields.toggle(ui, "reverse", "Reverse");
    next = slicing::show(ui, stamp, sample, program, bounds, next);
    set_bounds(fields, bounds, next, n);
    if program.playback != SamplerPlayback::Repitch {
        warp_editor(ui, program, n, sample.rate(), tempo);
    }
    if program.sliced {
        if let Target::Track { playhead, .. } = target {
            slice_export(ui, chain, fields.commands, sample, program, next, playhead);
        }
        slice_editor(ui, program, next);
        row(ui, |ui| fields.number(ui, "gain", "Gain", DECIBELS));
        return;
    }
    let choice = if loop_mode == 1 && fields.on("reverse") {
        3
    } else {
        loop_mode
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::secondary("Loop"));
        dimmed(ui, warped, |ui| {
            ui.add_enabled_ui(!warped, |ui| {
                for (index, label) in LOOPS.into_iter().enumerate() {
                    if fields.choice(ui, "loopmode", "Loop", label, index == choice) {
                        fields.set("loopmode", [0.0, 0.5, 1.0, 0.5][index]);
                        fields.set("reverse", f64::from(index == 3));
                        if index > 0 {
                            for (i, &(_, marker)) in MARKERS.iter().enumerate() {
                                set_marker(fields, marker, next.0[i] as f64 / n as f64);
                            }
                        }
                    }
                }
            });
        });
    });
    row(ui, |ui| {
        dimmed(ui, warped || choice != 1, |ui| {
            let blend = Unit::Range(0.0, 200.0, "ms", 0);
            ui.add_enabled_ui(!warped, |ui| {
                fields.number(ui, "loopxfade", "Crossfade", blend);
            });
        });
        fields.number(ui, "gain", "Gain", DECIBELS);
        fields.number(ui, "velstart", "Vel → Start", BIPOLAR);
        fields.number(ui, "randstart", "Random start", PERCENT);
    });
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
    playhead: f64,
) {
    let clips = super::array(&chain.node["midiClips"]);
    let name = sample_name(&chain.node["instrument"]["sampler"]).to_owned();
    // At the playhead, as SamplerSlicePanel.cs:410 does, until another place is typed.
    let id = ui.id().with("sampler-export-beat");
    let typed = ui.data(|data| data.get_temp::<Option<f64>>(id).flatten());
    let mut beat = typed.unwrap_or(playhead);
    if number(ui, "Export at beat", &mut beat, 0.0..=100_000.0, "") {
        ui.data_mut(|data| data.insert_temp(id, Some(beat)));
    }
    let (midi, rack) = ui
        .horizontal_wrapped(|ui| {
            (
                action(ui, "Create MIDI clip"),
                action(ui, "Slice to Drum Rack"),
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
        let (track, start_beat, length_beats) = (chain.track, beat, offset(b));
        commands.push(if name.trim().is_empty() {
            Command::CreateMidiClip {
                track,
                start_beat,
                length_beats,
            }
        } else {
            Command::CreateNamedMidiClip {
                track,
                start_beat,
                length_beats,
                name,
            }
        });
        commands.push(Command::AppendMidiNotes {
            track: chain.track,
            index: clips.len(),
            notes,
        });
    }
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
