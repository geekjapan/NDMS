// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm card behavior follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui};
use ndms_effects::ParameterInfo;
use ndms_session::{
    Command, DeviceKind, FactoryKitDestination, RackRhythm, RhythmEdit, RhythmFx,
    RhythmMacroEditor, RhythmRow, RhythmState, RhythmStep, SessionError, Stamp,
};

use super::{
    Card, Chain, device_name,
    effect_panel::preview::Audition,
    factory_kits::{self, Target},
    parameters::{
        Parameter,
        graph_entry::{self, Edit, Field, Menu},
        units::Quantity,
    },
    sampler::source,
    window::{ChildAddress, DockControls},
};
use crate::{
    browser::{self, device_drop},
    card_actions::rhythm::Source as SampleSource,
    mixer, theme,
};

mod macros;
#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 12;
const STEPS: usize = 16;
const PERCENT: Quantity = Quantity::Linear(0., 100., "%", 0);
const BANK_NAMES: [&str; 4] = ["A", "B", "C", "D"];
const VOICES: [&str; 8] = [
    "Kick",
    "Snare",
    "Clap",
    "Rim",
    "Closed Hat",
    "Open Hat",
    "Tom",
    "Perc",
];
/// The notes that play the voices, from the General MIDI drum map.
const NOTES: [u8; VOICES.len()] = [36, 38, 39, 37, 42, 46, 45, 41];
const VOICE_CONTROLS: [(&str, &str); 9] = [
    ("tune", "Tune"),
    ("decay", "Decay"),
    ("punch", "Punch"),
    ("tone", "Tone"),
    ("drive", "Drive"),
    ("level", "Level"),
    ("pan", "Pan"),
    ("start", "Start"),
    ("length", "Length"),
];
const KIT_CONTROLS: [(&str, &str); 5] = [
    ("swing", "Swing"),
    ("humanize", "Humanize"),
    ("accent", "Accent"),
    ("volume", "Volume"),
    ("glue", "Glue"),
];
const NORMAL: f32 = 0.7;
const QUIET: f32 = 0.3;
const QUIET_BELOW: f32 = 0.45;
const STEP_HEIGHT: f32 = 24.0;
const VELOCITY_HEIGHT: f32 = 26.0;

type Row = [RhythmStep; STEPS];

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Sound,
    Fx,
    Macros,
}

pub(super) struct Live<'a> {
    pub waveform: &'a mut source::Source,
    pub scope: &'a [f32],
    pub actions: Option<&'a ndms_effects::ActionSender>,
}

/// Where the machine of a card is: in the instrument slot of its track, or in a rack chain.
pub(super) enum Host<'a> {
    Track(Option<DockControls>),
    Rack(&'a RackRhythm, Audition),
}

/// The machine that a card shows, with the track that plays it.
#[derive(Clone, Copy)]
struct Machine<'a> {
    chain: Chain<'a>,
    rack: Option<(&'a RackRhythm, Audition)>,
}

impl<'a> std::ops::Deref for Machine<'a> {
    type Target = Chain<'a>;

    fn deref(&self) -> &Self::Target {
        &self.chain
    }
}

impl Machine<'_> {
    fn state(self) -> Result<RhythmState, SessionError> {
        match self.rack {
            Some((rhythm, _)) => rhythm.state(),
            None => self.session.rhythm_state(self.track),
        }
    }

    fn voice_fx(self, voice: u8) -> Result<Vec<RhythmFx>, SessionError> {
        match self.rack {
            Some((rhythm, _)) => rhythm.voice_fx(voice),
            None => self.session.rhythm_voice_fx(self.track, voice),
        }
    }

    fn macro_editor(self) -> Result<RhythmMacroEditor, SessionError> {
        match self.rack {
            Some((rhythm, _)) => rhythm.macro_editor(),
            None => self.session.rhythm_macro_editor(self.track),
        }
    }

    /// The song keeps voice files for the machine of a track only.
    fn takes_samples(self) -> bool {
        self.rack.is_none()
    }

    fn can_audition(self) -> bool {
        match self.rack {
            Some(_) => self.node["instrument"]["bypassed"] != true,
            None => ndms_session::can_audition_rhythm(self.node),
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    host: Host<'_>,
) -> Option<ChildAddress> {
    let (rack, dock) = match host {
        Host::Track(dock) => (None, dock),
        Host::Rack(rhythm, audition) => (Some((rhythm, audition)), None),
    };
    let chain = Machine { chain, rack };
    let state = match chain.state() {
        Ok(state) => state,
        Err(error) => {
            ui.label(theme::secondary(error.to_string()));
            return None;
        }
    };
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
        .expect("registered Rhythm instrument");
    let parameter = |id: &str| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((index, params.get(index)?.value()))
    };
    let stamp = chain.session.stamp();
    let mut edit = |edit| {
        commands.push(Command::EditRhythm {
            track: chain.track,
            edit,
        })
    };
    let scope = (live.scope.len() == 21).then_some(live.scope);
    let audition = live.actions.filter(|_| chain.can_audition());
    let head = scope
        .and_then(|s| scope_index(s[0], STEPS))
        .zip(scope.and_then(|s| scope_index(s[1], BANK_NAMES.len())));
    let voice = state.selected_voice;

    let mut open = None;
    ui.push_id(("rhythm", card.id, stamp.generation), |ui| {
        ui.set_width(ui.available_width().min(700.0));
        if chain.takes_samples() {
            factory_kits::picker(
                ui,
                stamp,
                Target::TopLevel(FactoryKitDestination::Existing(chain.track)),
                state.factory_kit_id.as_deref(),
            );
        }
        let samples: [_; VOICES.len()] =
            std::array::from_fn(|i| voice_sample(ui, chain, card, i as u8));
        let sampled = std::array::from_fn(|i| {
            state.sample_sources[i] && samples[i].is_some_and(|file| !file.missing)
        });
        let macros = chain.macro_editor();
        let effects = |voice: usize| {
            macros
                .as_ref()
                .map_or(&[][..], |editor| editor.effects[voice].as_slice())
        };
        ui.horizontal_wrapped(|ui| {
            for (index, label) in VOICES.into_iter().enumerate() {
                let pad = index as u8;
                let asset = samples[index];
                let sample = asset.is_some() && state.sample_sources[index];
                let playing = sampled[index];
                let name = asset.filter(|_| playing).map_or(label, |file| file.name);
                let effects: Vec<_> = effects(index)
                    .iter()
                    .map(|fx| {
                        fx.as_ref()
                            .and_then(|fx| ndms_effects::builtin_id(fx.kind))
                            .map_or_else(|| "Effect".into(), device_name)
                    })
                    .collect();
                let mut text = egui::RichText::new(name);
                if scope.is_some_and(|s| s[5 + index] > 0.1) {
                    text = text.color(theme::color(theme::GREEN));
                }
                let mut label_row = egui::Atoms::new(text);
                if !effects.is_empty() {
                    label_row.push_right(theme::secondary("fx").size(9.0));
                }
                let response = ui.add(egui::Button::selectable(voice == pad, label_row).truncate());
                sample_drop(ui, &response, chain, pad);
                super::factory_kits::KitDrop::swallow(ui, response.rect);
                response.context_menu(|ui| {
                    let voice = pad;
                    if ui
                        .add_enabled(chain.takes_samples(), egui::Button::new(loc("Load sample…")))
                        .clicked()
                    {
                        choose_sample(ui, chain, voice);
                        ui.close();
                    }
                    let action = if sample { "Play synth" } else { "Play sample" };
                    if ui
                        .add_enabled(asset.is_some(), egui::Button::new(action))
                        .clicked()
                    {
                        if sample {
                            edit(RhythmEdit::SetVoiceSource {
                                voice,
                                sample: false,
                            });
                        } else {
                            play_sample(ui, chain, voice, asset, &mut edit);
                        }
                        ui.close();
                    }
                    let bank = BANK_NAMES[usize::from(state.current_bank)];
                    if ui.button(format!("Clear steps in {bank}")).clicked() {
                        edit(RhythmEdit::ClearVoice { voice });
                        ui.close();
                    }
                });
                if response.clicked() {
                    if let Some(actions) = audition
                        && !actions.enqueue(8, index as i32, 0.8)
                    {
                        ui.label(loc("Rhythm preview queue is busy"));
                    }
                    if voice != pad {
                        edit(RhythmEdit::SelectVoice { voice: pad });
                    }
                }
                let mut tip = if chain.takes_samples() {
                    format!(
                        "{label} · {} · MIDI {} · Click to select and play · Drop audio or right-click to load",
                        if playing { "Sample" } else { "Synth" },
                        crate::editor::note_name(NOTES[index])
                    )
                } else {
                    format!(
                        "{label} · Synth · MIDI {} · Click to select and play",
                        crate::editor::note_name(NOTES[index])
                    )
                };
                if !effects.is_empty() {
                    tip += &format!("\nEffects: {}", effects.join(" → "));
                }
                response.on_hover_text(tip);
            }
        });
        let tab_id = ui.id().with("tab");
        let mut tab = ui.data(|d| d.get_temp::<Tab>(tab_id)).unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut tab, Tab::Sound, "Sound");
            let title = match effects(usize::from(voice)).len() {
                0 => "FX".to_owned(),
                count => format!("FX {count}"),
            };
            ui.selectable_value(&mut tab, Tab::Fx, title);
            ui.selectable_value(&mut tab, Tab::Macros, "Macros");
        });
        ui.data_mut(|d| d.insert_temp(tab_id, tab));

        ui.push_id(("voice-controls", voice), |ui| match tab {
            Tab::Sound => sound(
                ui,
                (card, chain),
                samples[usize::from(voice)],
                &state,
                live,
                parameter,
                &mut edit,
            ),
            Tab::Fx => {
                let page = ui.scope(|ui| voice_fx(ui, chain, voice, &mut edit, dock));
                let mut area = page.response.rect;
                area.max.x = area.max.x.max(ui.max_rect().right());
                device_drop::drop_on(
                    ui,
                    area,
                    chain.session,
                    device_drop::Target::RhythmVoice {
                        track: chain.track,
                        voice,
                    },
                    Some(DeviceKind::Audio),
                    None,
                );
                open = page.inner;
            }
            Tab::Macros => match &macros {
                Ok(editor) => macros::show(
                    ui,
                    (card, chain),
                    &state,
                    registration.parameters,
                    sampled,
                    editor,
                    &mut edit,
                ),
                Err(error) => {
                    ui.label(theme::secondary(error.to_string()));
                }
            },
        });
        ui.collapsing("Perform", |ui| {
            ui.scope(|ui| {
                for (id, label) in KIT_CONTROLS {
                    if let Some((index, value)) = parameter(id) {
                        let (changed, response, touch) =
                            number_with_touch(ui, stamp, label, value, Scale::Normalized);
                        if chain.rack.is_none() {
                            super::parameters::instrument_control(
                                ui, &response, card, *chain, index,
                            );
                        }
                        if let Some((value, released)) = touch {
                            record_drag(
                                ui,
                                chain,
                                RhythmEdit::SetParameters {
                                    values: vec![(index, value as f32)],
                                },
                                released,
                            );
                        }
                        if let Some(value) = changed {
                            edit(RhythmEdit::SetParameters {
                                values: vec![(index, value as f32)],
                            });
                        }
                    }
                }
            });
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Bank"));
            for (bank, label) in BANK_NAMES.into_iter().enumerate() {
                let mut label = egui::RichText::new(label);
                if head.is_some_and(|(_, playing)| playing == bank) {
                    label = label.color(theme::color(theme::GREEN));
                }
                let bank = bank as u8;
                let button = ui.selectable_label(state.current_bank == bank, label);
                if button.clicked() && state.current_bank != bank {
                    edit(RhythmEdit::SelectBank { bank });
                }
                button.context_menu(|ui| {
                    for (to, label) in BANK_NAMES.into_iter().enumerate() {
                        if to != usize::from(bank)
                            && ui.button(format!("Copy to {label}")).clicked()
                        {
                            edit(RhythmEdit::CopyBank {
                                from: bank,
                                to: to as u8,
                            });
                            ui.close();
                        }
                    }
                    if let Some((index, value)) = parameter("bank_switch") {
                        for (label, next) in [
                            ("Switch at next step", 0.0),
                            ("Switch at pattern start", 1.0),
                        ] {
                            if ui
                                .selectable_label((value >= 0.5) == (next >= 0.5), label)
                                .clicked()
                            {
                                edit(RhythmEdit::SetParameters {
                                    values: vec![(index, next)],
                                });
                                ui.close();
                            }
                        }
                    }
                    if ui.button(loc("Clear bank")).clicked() {
                        edit(RhythmEdit::ClearBank { bank });
                        ui.close();
                    }
                });
            }
        });
        let current = state.banks[usize::from(state.current_bank)][usize::from(voice)];
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary("Steps and velocity"));
            ui.label(theme::secondary(format!(
                "{} · {} of {STEPS} · bank {}",
                VOICES[usize::from(voice)],
                current.iter().filter(|step| step.on).count(),
                BANK_NAMES[usize::from(state.current_bank)]
            )));
        });
        pattern(
            ui,
            (stamp, state.current_bank, voice),
            current,
            head.filter(|(_, bank)| *bank == usize::from(state.current_bank))
                .map(|(step, _)| step),
            &mut edit,
        );
        if scope.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
        }
    });
    open
}

fn scope_index(index: f32, count: usize) -> Option<usize> {
    ((0.0..count as f32).contains(&index) && index.fract() == 0.0).then_some(index as usize)
}

fn record_drag(ui: &Ui, chain: Machine<'_>, edit: RhythmEdit, released: bool) {
    if let Some((_, audition)) = chain.rack {
        let touch = match edit {
            RhythmEdit::SetParameters { values } => values.first().copied(),
            RhythmEdit::SetMacro { index, value, .. } => {
                value.map(|value| (macros::PARAMETER + usize::from(index), value))
            }
            _ => None,
        };
        if let Some((index, value)) = touch {
            audition.number_touch(ui.ctx(), index, f64::from(value), released);
        }
        return;
    }
    crate::record::parameters::touch(
        ui.ctx(),
        chain.session.stamp(),
        Command::EditRhythm {
            track: chain.track,
            edit,
        },
        released,
    );
}

fn normalized_number(
    ui: &mut Ui,
    owner: (Card<'_>, Machine<'_>),
    parameter: (usize, &str),
    value: f64,
    change: impl Fn(f32) -> RhythmEdit,
) -> Option<RhythmEdit> {
    number(ui, owner, parameter, value, Scale::Normalized, change)
}

#[derive(Clone, Copy)]
enum Scale {
    Normalized,
    Percent,
    Semitones,
}

fn number(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Machine<'_>),
    (index, label): (usize, &str),
    value: f64,
    scale: Scale,
    change: impl Fn(f32) -> RhythmEdit,
) -> Option<RhythmEdit> {
    let (changed, response, touch) =
        number_with_touch(ui, chain.session.stamp(), label, value, scale);
    if chain.rack.is_none() {
        super::parameters::instrument_control(ui, &response, card, *chain, index);
    }
    if let Some((value, released)) = touch {
        record_drag(ui, chain, change(value as f32), released);
    }
    changed.map(|value| change(value as f32))
}

fn number_with_touch(
    ui: &mut Ui,
    stamp: Stamp,
    label: &str,
    value: f64,
    scale: Scale,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    let (min, max, decimals, unit) = match scale {
        Scale::Normalized => (0., 1., 3, None),
        Scale::Percent => (0., 100., 1, Some("%")),
        Scale::Semitones => (-12., 12., 2, Some("st")),
    };
    let span = max - min;
    let normalized = |v: f64| ((v - min) / span).clamp(0., 1.);
    ui.horizontal_wrapped(|ui| {
        let (changed, response, touch) = ui
            .push_id(stamp.revision, |ui| {
                mixer::number_response_with_unit(
                    ui,
                    min + span * value,
                    min..=max,
                    0.004 * span,
                    decimals,
                    label,
                    unit,
                )
            })
            .inner;
        if let Some(unit) = unit {
            ui.label(theme::secondary(unit));
        }
        ui.add(egui::Label::new(theme::secondary(label)).truncate())
            .on_hover_text(label);
        (
            changed.map(normalized),
            response,
            touch.map(|(v, up)| (normalized(v), up)),
        )
    })
    .inner
}

fn choose_sample(ui: &Ui, chain: Machine<'_>, voice: u8) {
    if !chain.takes_samples() {
        return;
    }
    SampleSource::Choose(VOICES[usize::from(voice)]).enqueue(
        ui.ctx(),
        chain.session.stamp(),
        chain.track,
        voice,
    );
}

fn sample_resolves(chain: Machine<'_>, path: &str) -> bool {
    let document = chain.session.document();
    document
        .resident_sample(std::path::Path::new(path))
        .is_some()
        || document.resolve_sample(path).is_ok()
}

fn play_sample(
    ui: &Ui,
    chain: Machine<'_>,
    voice: u8,
    asset: Option<VoiceSample<'_>>,
    edit: &mut impl FnMut(RhythmEdit),
) {
    if asset.is_some_and(|file| sample_resolves(chain, file.path)) {
        edit(RhythmEdit::SetVoiceSource {
            voice,
            sample: true,
        });
    } else {
        choose_sample(ui, chain, voice);
    }
}

fn sample_drop(ui: &Ui, response: &Response, chain: Machine<'_>, voice: u8) {
    if !ui.is_enabled() || !chain.takes_samples() {
        return;
    }
    let track = chain.track;
    let rect = response.rect;
    browser::ClipSample::drop_on(
        ui,
        rect,
        ndms_session::PreparedSampleTarget::RhythmVoice { track, voice },
    );
    let audio = |path: &std::path::Path| {
        path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("wave")
                || browser::AUDIO_EXTENSIONS
                    .iter()
                    .any(|known| ext.eq_ignore_ascii_case(known))
        })
    };
    let browser = response.dnd_hover_payload::<browser::BrowserAudio>();
    let hover = browser.is_some()
        || (ui.rect_contains_pointer(rect)
            && ui.input(|i| {
                i.raw
                    .hovered_files
                    .iter()
                    .any(|file| file.path.as_deref().is_some_and(audio))
            }));
    if hover {
        ui.painter().rect_stroke(
            rect,
            2.,
            // RhythmInstrumentCard.cs:287.
            Stroke::new(1.5, theme::role("TextTertiary")),
            StrokeKind::Inside,
        );
    }
    let source = if let Some(payload) = browser
        && ui.input(|i| i.pointer.primary_released())
    {
        egui::DragAndDrop::clear_payload(ui.ctx());
        SampleSource::Browser(payload.0.clone())
    } else {
        if ui.input(|i| i.raw.dropped_files.is_empty())
            || !crate::midi_drop::external_drop_position(ui).is_some_and(|point| {
                ui.clip_rect().intersect(rect).contains(point)
                    && ui.ctx().layer_id_at(point) == Some(ui.layer_id())
            })
        {
            return;
        }
        let paths: Vec<_> = ui.input_mut(|i| {
            i.raw
                .dropped_files
                .extract_if(.., |file| file.path.as_deref().is_some_and(audio))
                .filter_map(|file| file.path)
                .collect()
        });
        if paths.is_empty() {
            return;
        }
        SampleSource::Files(paths)
    };
    source.enqueue(ui.ctx(), chain.session.stamp(), track, voice);
}

#[derive(Clone, Copy)]
struct VoiceSample<'a> {
    name: &'a str,
    path: &'a str,
    missing: bool,
}

fn sample_missing(ui: &Ui, chain: Machine<'_>, path: &str) -> bool {
    if chain.session.document().warnings().is_empty() {
        return false;
    }
    let key = ui.id().with(("rhythm-file", path));
    let stamp = chain.session.stamp();
    if let Some((cached, missing)) = ui.data(|data| data.get_temp::<(Stamp, bool)>(key))
        && cached == stamp
    {
        return missing;
    }
    let missing = !sample_resolves(chain, path);
    ui.data_mut(|data| data.insert_temp(key, (stamp, missing)));
    missing
}

fn voice_sample<'a>(
    ui: &Ui,
    chain: Machine<'_>,
    card: Card<'a>,
    voice: u8,
) -> Option<VoiceSample<'a>> {
    let rows = super::array(&card.value["voiceSamples"]);
    ndms_instruments::rhythm_voice_row(rows, voice.into())
        .map(|row| &rows[row])
        .and_then(|row| {
            let path = row["sample"].as_str().filter(|path| !path.is_empty())?;
            let name = row["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    let source = row["source"].as_str()?.rsplit(['/', '\\']).next()?;
                    std::path::Path::new(source).file_stem()?.to_str()
                })
                .unwrap_or(VOICES[usize::from(voice)]);
            let name = name
                .split_once(char::is_whitespace)
                .filter(|(prefix, rest)| {
                    !prefix.is_empty()
                        && prefix.bytes().all(|b| b.is_ascii_digit())
                        && !rest.trim().is_empty()
                })
                .map_or(name, |(_, rest)| rest.trim_start());
            Some(VoiceSample {
                name,
                path,
                missing: sample_missing(ui, chain, path),
            })
        })
}

fn sound(
    ui: &mut Ui,
    (card, chain): (Card<'_>, Machine<'_>),
    asset: Option<VoiceSample<'_>>,
    state: &RhythmState,
    live: Live<'_>,
    parameter: impl Fn(&str) -> Option<(usize, f64)>,
    edit: &mut impl FnMut(RhythmEdit),
) {
    let stamp = chain.session.stamp();
    let voice = state.selected_voice;
    let region = asset.is_some() && state.sample_sources[usize::from(voice)];
    let sample = region && asset.is_some_and(|file| !file.missing);
    let lookup = |id: &str| parameter(&format!("v{voice}_{id}"));
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(!sample, "Synth").clicked() && sample {
            edit(RhythmEdit::SetVoiceSource {
                voice,
                sample: false,
            });
        }
        if !chain.takes_samples() {
            return;
        }
        if ui.selectable_label(sample, loc("Sample")).clicked() {
            play_sample(ui, chain, voice, asset, edit);
        }
        let label = asset
            .filter(|_| sample)
            .map_or("Load file…", |file| file.name);
        let file = ui.add(egui::Button::new(label).truncate());
        if file.clicked() {
            choose_sample(ui, chain, voice);
        }
        file.on_hover_text(if sample {
            "Load another file"
        } else {
            "Load a one-shot"
        });
        if !sample && let Some(file) = asset {
            ui.add(egui::Label::new(theme::secondary(file.name)).truncate());
        }
        if sample && let Some((index, value)) = lookup("reverse") {
            let mut reverse = value >= 0.5;
            let response = ui.checkbox(&mut reverse, "Reverse");
            if chain.rack.is_none() {
                super::parameters::instrument_control(ui, &response, card, *chain, index);
            }
            if response.changed() {
                edit(RhythmEdit::SetParameters {
                    values: vec![(index, if reverse { 1.0 } else { 0.0 })],
                });
            }
        }
    });
    if region && !sample {
        ui.label(theme::secondary(loc("Missing sample · Playing synth")));
    }
    let graph = ui.collapsing(
        if region {
            "Sample region"
        } else {
            "Hit contour"
        },
        |ui| {
            let waveform = asset.filter(|_| region).and_then(|file| {
                live.waveform.get(
                    ui.ctx(),
                    stamp.generation,
                    source::Input::Project(chain.session.document(), file.path),
                )
            });
            let unavailable = matches!(waveform, Some(Err(_)));
            let wave = match waveform {
                Some(Ok(wave)) => Some(wave),
                Some(Err(error)) => {
                    ui.label(theme::secondary(loc("Waveform unavailable")))
                        .on_hover_text(error);
                    None
                }
                None => None,
            };
            let loading = region && wave.is_none() && !unavailable;
            if let Some(response) = sound_graph(
                ui,
                region,
                wave.as_deref(),
                [5, 13].map(|first| live.scope.get(first + usize::from(voice)).copied()),
                (chain, voice),
                lookup,
                edit,
            ) {
                if loading {
                    let place =
                        Rect::from_center_size(response.rect.center(), egui::Vec2::splat(18.0));
                    egui::Spinner::new().paint_at(ui, place);
                }
                sample_drop(ui, &response, chain, voice);
                if region && (response.double_clicked() || unavailable && response.clicked()) {
                    choose_sample(ui, chain, voice);
                }
            }
        },
    );
    graph.header_response.on_hover_text(if region && !sample {
        "Click the waveform or drop audio to replace the missing sample"
    } else if sample {
        "Click or drag to edit start and end · Alt-click to type · Double-click to replace · Drop audio to load"
    } else {
        "Drag across for decay, up for tune · Shift for fine · Alt-click to type"
    });
    ui.collapsing("Voice controls", |ui| {
        let mut controls = VOICE_CONTROLS;
        if sample {
            controls.rotate_right(2);
        }
        for (id, label) in controls {
            let scale = match (sample, id) {
                (false, "start" | "length") | (true, "punch" | "tone") => continue,
                (false, _) | (_, "pan") => Scale::Normalized,
                (true, "tune") => Scale::Semitones,
                (true, _) => Scale::Percent,
            };
            if let Some((index, value)) = lookup(id)
                && let Some(change) =
                    number(ui, (card, chain), (index, label), value, scale, |value| {
                        RhythmEdit::SetParameters {
                            values: vec![(index, value)],
                        }
                    })
            {
                edit(change);
            }
        }
    });
}

#[derive(Clone, Copy)]
struct GraphGesture {
    origin: Pos2,
    values: [f32; 2],
    stamp: Stamp,
    frame: u64,
    first: bool,
    moved: [bool; 2],
}

fn sound_graph(
    ui: &mut Ui,
    sample: bool,
    waveform: Option<&source::Sample>,
    [flash, position]: [Option<f32>; 2],
    (chain, voice): (Machine<'_>, u8),
    parameter: impl Fn(&str) -> Option<(usize, f64)>,
    edit: &mut impl FnMut(RhythmEdit),
) -> Option<Response> {
    let stamp = chain.session.stamp();
    let ids = if sample {
        ["start", "length"]
    } else {
        ["decay", "tune"]
    };
    let [Some((a, x)), Some((b, y))] = ids.map(&parameter) else {
        return None;
    };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 58.0),
        Sense::click_and_drag(),
    );
    let mut values = [x as f32, y as f32];
    let key = response.id.with("gesture");
    let pointer_x = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    let end = |v: [f32; 2]| (v[0] + v[1]).min(1.0);
    let input = pointer(ui);
    let frame = ui.ctx().cumulative_frame_nr();
    let mut gesture = ui
        .data_mut(|data| {
            let gesture = data.get_temp::<GraphGesture>(key);
            data.remove::<GraphGesture>(key);
            gesture
        })
        .filter(|g| g.stamp == stamp && g.frame + 1 >= frame);
    if input.cancelled || (sample && waveform.is_none()) {
        gesture = None;
    } else if let Some((origin, _)) = input
        .press
        .filter(|(_, modifiers)| !modifiers.alt)
        .filter(|_| response.is_pointer_button_down_on() || response.clicked())
    {
        let x = pointer_x(origin.x);
        gesture = Some(GraphGesture {
            origin,
            values,
            stamp,
            frame,
            first: (x - values[0]).abs() <= (x - end(values)).abs(),
            moved: [false; 2],
        });
    }
    if let Some(mut gesture) = gesture {
        // The second press of a double-click only loads a file.
        if let Some(at) = input.at.filter(|_| !sample || !response.double_clicked()) {
            if sample {
                let x = pointer_x(at.x);
                let stop = end(gesture.values).max(0.01);
                let start = gesture.values[0].min(0.99);
                values = if gesture.first {
                    let next = x.min(stop - 0.01);
                    [next, stop - next]
                } else {
                    [start, (x - start).clamp(0.01, 1.0 - start)]
                };
            } else {
                let delta = at - gesture.origin;
                let rate = if ui.input(|i| i.modifiers.shift) {
                    0.25 * CONTOUR_RATE
                } else {
                    CONTOUR_RATE
                };
                let across = rate * delta.x / rect.width().max(40.0);
                let up = -rate * delta.y / rect.height().max(40.0);
                values = [
                    (gesture.values[0] + across).clamp(0.0, 1.0),
                    (gesture.values[1] + up).clamp(0.0, 1.0),
                ];
            }
        }
        let recording = crate::record::parameters::graph_recording(ui.ctx(), stamp);
        // Each axis has its own lane. Keep the release in the same pointer take.
        for (i, index) in [a, b].into_iter().enumerate() {
            gesture.moved[i] |= values[i] != gesture.values[i];
            if gesture.moved[i] {
                let change = || RhythmEdit::SetParameters {
                    values: vec![(index, values[i])],
                };
                record_drag(ui, chain, change(), input.released);
                if recording && input.released {
                    edit(change());
                }
            }
        }
        if !recording && input.released && values != [x as f32, y as f32] {
            edit(RhythmEdit::SetParameters {
                values: [(a, values[0], x), (b, values[1], y)]
                    .into_iter()
                    .filter_map(|(index, value, old)| {
                        (value != old as f32).then_some((index, value))
                    })
                    .collect(),
            });
        }
        if input.down {
            gesture.frame = frame;
            ui.data_mut(|data| data.insert_temp(key, gesture));
        }
    }

    let painter = ui.painter();
    painter.rect_filled(rect, 3, theme::color(theme::WELL));
    // RhythmViews.cs:159, 270 and 280-289.
    let ink = theme::role("VizInk");
    if sample {
        painter.rect_filled(
            Rect::from_min_max(
                egui::pos2(rect.lerp_inside(egui::vec2(values[0], 0.0)).x, rect.top()),
                egui::pos2(
                    rect.lerp_inside(egui::vec2(end(values), 1.0)).x,
                    rect.bottom(),
                ),
            ),
            2,
            theme::color(theme::SELECTED),
        );
        if let Some(wave) = waveform {
            let mid = rect.center().y;
            let amplitude = rect.height() * 0.45;
            let columns = rect.width().ceil().max(1.) as usize;
            let line = Stroke::new(1., theme::color(theme::INK).gamma_multiply(0.72));
            let outside = Stroke::new(1., theme::role("TextDisabled"));
            for i in 0..columns {
                let at = (i as f32 + 0.5) / columns as f32;
                let [lo, hi] = wave.peaks(
                    wave.frames() * i / columns,
                    wave.frames() * (i + 1) / columns,
                );
                painter.vline(
                    rect.left() + i as f32,
                    mid - amplitude * hi.min(1.)..=mid - amplitude * lo.max(-1.),
                    if (values[0]..=end(values)).contains(&at) {
                        line
                    } else {
                        outside
                    },
                );
            }
        }
        let held = gesture
            .filter(|_| input.down)
            .map(|gesture| usize::from(!gesture.first));
        for (line, fraction) in [
            Some(values[0]),
            Some(end(values)),
            position.filter(|p| (0.0..=1.0).contains(p)),
        ]
        .into_iter()
        .flatten()
        .enumerate()
        {
            let ink = if line == 2 {
                theme::role("TextSecondary")
            } else if held == Some(line) {
                theme::role("Accent")
            } else {
                ink
            };
            painter.vline(
                rect.left() + rect.width() * fraction,
                rect.y_range(),
                Stroke::new(1.0, ink),
            );
        }
        // The line is there before the file is read, so that what follows stays in place.
        ui.label(theme::secondary(waveform.map_or_else(
            || "–".to_owned(),
            |wave| {
                let duration = wave.frames() as f64 / wave.rate();
                format!(
                    "{:.3} – {:.3} s",
                    f64::from(values[0]) * duration,
                    f64::from(end(values)) * duration
                )
            },
        )));
    } else {
        let punch = parameter("punch").map_or(0.5, |(_, value)| value as f32);
        let lit = flash.is_some_and(|flash| flash > 0.3);
        contour(painter, rect, usize::from(voice), values, punch, lit);
    }
    if !sample {
        let half = egui::vec2(0.5 * rect.width(), 0.);
        super::parameters::cv_control_region(ui, &response, a, rect.with_max_x(rect.center().x));
        super::parameters::cv_control_region(ui, &response, b, rect.translate(half));
    }

    // RhythmInstrumentCard.cs:423-435 and 451-458: the lines and the contour also take typed values.
    let owner = chain
        .session
        .device_id(chain.track, DeviceKind::Instrument, 0)?;
    let shown = if sample {
        [("Start", values[0]), ("End", end(values))]
    } else {
        [("Decay", values[0]), ("Tune", values[1])]
    };
    let hit = if !sample {
        Some(0)
    } else {
        input.at.filter(|_| waveform.is_some()).map(|at| {
            let x = pointer_x(at.x);
            usize::from((x - shown[0].1).abs() > (x - shown[1].1).abs())
        })
    };
    let fields = shown.map(|(label, value)| Field {
        label,
        center: egui::pos2(
            rect.left() + rect.width() * if sample { value } else { 0.5 },
            rect.center().y,
        ),
        initial: PERCENT.format(f64::from(value)),
    });
    graph_entry::show_with_menu(
        ui,
        &response,
        (owner, stamp),
        rect,
        &fields,
        Menu::Typed(hit),
        |handle, change| {
            let Edit::Type(text) = change else {
                return false;
            };
            let Some(typed) = PERCENT.parse(text).map(|value| value as f32) else {
                return false;
            };
            let edits = match (sample, handle) {
                (true, 0) => {
                    let stop = end(values);
                    let start = typed.min(stop - 0.01).max(0.0);
                    vec![(a, start), (b, stop - start)]
                }
                (true, _) => vec![(b, (typed - values[0]).clamp(0.01, 1.0))],
                (false, 0) => vec![(a, typed)],
                (false, _) => vec![(b, typed)],
            };
            edit(RhythmEdit::SetParameters { values: edits });
            true
        },
    );
    Some(response)
}

/// How far a drag across the whole contour moves decay and tune.
const CONTOUR_RATE: f32 = 1.2;

fn exponential(value: f32, low: f32, high: f32) -> f32 {
    low * (high / low).powf(value.clamp(0.0, 1.0))
}

/// The time that a synth voice takes to fall by 60 dB. RhythmModel.cs DecaySeconds.
fn decay_seconds(voice: usize, decay: f32, punch: f32) -> f32 {
    match voice {
        0 | 6 => exponential(decay, 0.06, 1.2),
        1 => exponential(decay, 0.05, 0.5) * (0.4 + 0.6 * (1.0 - punch)),
        2 => exponential(decay, 0.05, 0.4),
        3 => exponential(decay, 0.02, 0.12),
        4 => exponential(decay, 0.02, 0.16),
        5 => exponential(decay, 0.08, 0.7),
        _ => exponential(decay, 0.05, 0.6),
    }
}

/// The pitch drop of Kick and Tom. RhythmModel.cs PitchSeconds.
fn pitch_seconds(voice: usize, tune: f32) -> Option<f32> {
    matches!(voice, 0 | 6).then_some(0.03 + 0.05 * tune)
}

fn seconds(value: f32) -> String {
    if value < 0.9995 {
        format!("{:.0}\u{2009}ms", value * 1000.0)
    } else {
        format!("{value:.2}\u{2009}s")
    }
}

/// The amplitude of a hit over its pitch drop or attack. RhythmViews.cs RhythmHitView.
fn contour(
    painter: &egui::Painter,
    rect: Rect,
    voice: usize,
    [decay, tune]: [f32; 2],
    punch: f32,
    lit: bool,
) {
    const POINTS: usize = 128;
    let decay = decay_seconds(voice, decay, punch);
    let pitch = pitch_seconds(voice, tune);
    let window = (0.8 * decay_seconds(voice, 1.0, 0.0)).max(0.05);
    let quiet = theme::color(theme::SUBTLE);
    let plot = Rect::from_min_max(
        rect.min + egui::vec2(10.0, 8.0),
        rect.max - egui::vec2(4.0, 8.0),
    );
    painter.vline(
        plot.left() - 2.0,
        rect.y_range().shrink(1.0),
        Stroke::new(1.0, quiet),
    );
    let curve = |level: &dyn Fn(f32) -> f32| {
        (0..=POINTS)
            .map(|i| {
                let across = i as f32 / POINTS as f32;
                plot.lerp_inside(egui::vec2(across, 1.0 - level(across * window)))
            })
            .collect()
    };
    let secondary = Stroke::new(1.2, quiet);
    if let Some(pitch) = pitch {
        painter.add(egui::Shape::line(
            curve(&|time| 0.15 + 0.7 * (-3.45 * time / pitch).exp()),
            secondary,
        ));
    } else if punch > 0.02 {
        let top = plot.bottom() - plot.height() * (0.25 + 0.6 * punch);
        painter.vline(plot.left() + 2.0, top..=plot.bottom(), secondary);
    }
    let ink = theme::color(if lit { theme::AMBER } else { theme::GREEN });
    painter.add(egui::Shape::line(
        curve(&|time| (-2.3 * time / decay).exp()),
        Stroke::new(1.5, ink),
    ));
    let times = match pitch {
        Some(pitch) => format!("{} · {}", seconds(pitch), seconds(decay)),
        None => seconds(decay),
    };
    let corner = |at, align, text, ink| {
        painter.text(
            at,
            align,
            text,
            egui::FontId::monospace(10.0),
            theme::color(ink),
        );
    };
    let inner = rect.shrink2(egui::vec2(5.0, 2.0));
    corner(
        inner.right_top(),
        egui::Align2::RIGHT_TOP,
        VOICES[voice].to_owned(),
        theme::INK,
    );
    corner(
        inner.right_bottom(),
        egui::Align2::RIGHT_BOTTOM,
        times,
        theme::MUTED,
    );
}

fn voice_fx(
    ui: &mut Ui,
    chain: Machine<'_>,
    voice: u8,
    edit: &mut impl FnMut(RhythmEdit),
    dock: Option<DockControls>,
) -> Option<ChildAddress> {
    let effects = match chain.voice_fx(voice) {
        Ok(effects) => effects,
        Err(error) => {
            ui.label(theme::secondary(error.to_string()));
            return None;
        }
    };
    let mut open = None;
    ui.add_enabled_ui(effects.len() < 8, |ui| {
        egui::ComboBox::from_id_salt("add-fx")
            .selected_text(loc("Add voice effect"))
            .width(ui.available_width().min(156.0))
            .truncate()
            .show_ui(ui, |ui| {
                for (kind, slug) in (0..)
                    .map_while(|kind| ndms_effects::builtin_id(kind).map(|slug| (kind, slug)))
                    .filter(|(kind, _)| ndms_effects::builtin_is_supported(*kind))
                {
                    if ui.selectable_label(false, device_name(slug)).clicked() {
                        edit(RhythmEdit::AddVoiceFx { voice, kind });
                        ui.close();
                    }
                }
            });
    });
    for (index, fx) in effects.iter().enumerate() {
        let name = ndms_effects::builtin_id(fx.kind)
            .map(device_name)
            .unwrap_or_else(|| format!("Effect {}", fx.kind));
        let index = index as u8;
        ui.push_id(index, |ui| {
            ui.collapsing(&name, |ui| {
                let target = ChildAddress::Rhythm { voice, index };
                // The effects of a chain's machine are edited here only.
                if chain.rack.is_none()
                    && ndms_effects::builtin_is_supported(fx.kind)
                    && super::window::child_pop_out(ui, &name, target, dock)
                {
                    open = Some(target);
                }
                ui.horizontal_wrapped(|ui| {
                    let mut bypassed = fx.bypassed;
                    if ui
                        .checkbox(&mut bypassed, crate::settings::loc("Bypass"))
                        .changed()
                    {
                        edit(RhythmEdit::SetVoiceFx {
                            voice,
                            index,
                            values: vec![],
                            bypassed: Some(bypassed),
                        });
                    }
                    if ui.button(loc("Remove effect")).clicked() {
                        edit(RhythmEdit::RemoveVoiceFx { voice, index });
                    }
                });
                let audition = match chain.rack {
                    Some(_) => Audition::silent(chain.session),
                    None => Audition::rhythm_voice(chain.session, chain.track, voice, index),
                };
                let metadata = ndms_effects::builtin_parameters(fx.kind).unwrap_or_default();
                for (parameter, info) in metadata.iter().enumerate().filter(|(_, info)| {
                    info.minimum < info.maximum
                        && info.flags & (ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE)
                            == 0
                }) {
                    ui.push_id((chain.session.stamp().revision, parameter), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let value = fx
                                .parameters
                                .get(parameter)
                                .copied()
                                .unwrap_or(info.default);
                            let (changed, response, touch) = mixer::number_response_with_touch(
                                ui,
                                f64::from(value),
                                f64::from(info.minimum)..=f64::from(info.maximum),
                                f64::from(info.maximum - info.minimum) / 250.0,
                                3,
                                info.name,
                            );
                            if audition.follow(&response, parameter, touch)
                                && let Some(value) = changed
                            {
                                edit(RhythmEdit::SetVoiceFx {
                                    voice,
                                    index,
                                    values: vec![(parameter, value as f32)],
                                    bypassed: None,
                                });
                            }
                            ui.add(egui::Label::new(theme::secondary(info.name)).truncate())
                                .on_hover_text(info.name);
                        });
                    });
                }
            });
        });
    }
    open
}

struct Pointer {
    press: Option<(Pos2, egui::Modifiers)>,
    at: Option<Pos2>,
    down: bool,
    released: bool,
    cancelled: bool,
}

fn pointer(ui: &Ui) -> Pointer {
    let primary = egui::PointerButton::Primary;
    ui.input(|input| Pointer {
        press: input.events.iter().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            } => Some((*pos, *modifiers)),
            _ => None,
        }),
        at: input.pointer.interact_pos(),
        down: input.pointer.button_down(primary),
        released: input.pointer.button_released(primary),
        cancelled: !input.focused
            || input.key_pressed(egui::Key::Escape)
            || input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::PointerGone)),
    })
}

struct Cell {
    step: Response,
    velocity: Response,
}

#[derive(Clone, Copy)]
enum Mode {
    Paint(bool),
    StepVelocity(f32),
    Velocity,
    Modified,
}

#[derive(Clone, Copy)]
struct Gesture {
    target: (Stamp, u8, u8),
    frame: u64,
    start: usize,
    last: usize,
    origin: Pos2,
    row: Row,
    mode: Mode,
}

fn on_velocity(step: RhythmStep) -> f32 {
    if step.velocity > 0.01 {
        step.velocity
    } else {
        NORMAL
    }
}

fn toggled(step: RhythmStep, modifiers: egui::Modifiers) -> RhythmStep {
    if modifiers.shift {
        let accent = !(step.on && step.accent);
        return RhythmStep {
            on: true,
            accent,
            velocity: if accent {
                on_velocity(step).max(NORMAL)
            } else {
                on_velocity(step)
            },
        };
    }
    if modifiers.alt {
        let quiet = step.on && !step.accent && step.velocity < QUIET_BELOW;
        return RhythmStep {
            on: true,
            accent: false,
            velocity: if quiet { NORMAL } else { QUIET },
        };
    }
    RhythmStep {
        on: !step.on,
        accent: false,
        velocity: on_velocity(step),
    }
}

fn set_velocity(step: &mut RhythmStep, value: f32) {
    step.velocity = value.clamp(0.05, 1.0);
    step.on = true;
}

fn velocity_at(rect: Rect, position: Pos2) -> f32 {
    (rect.bottom() - position.y) / rect.height()
}

fn pattern(
    ui: &mut Ui,
    target: (Stamp, u8, u8),
    current: Row,
    head: Option<usize>,
    edit: &mut impl FnMut(RhythmEdit),
) {
    let (_, bank, voice) = target;
    let key = ui.id().with("pattern-gesture");
    let frame = ui.ctx().cumulative_frame_nr();
    let input = pointer(ui);
    let cells = pattern_cells(ui, bank, voice);
    let mut row = current;
    let mut gesture = ui
        .data_mut(|data| {
            let gesture = data.get_temp::<Gesture>(key);
            data.remove::<Gesture>(key);
            gesture
        })
        .filter(|g| g.target == target && g.frame + 1 >= frame && !input.cancelled);
    let primary = egui::PointerButton::Primary;
    if !input.cancelled
        && let Some((origin, modifiers)) = input.press
    {
        let pressed = |r: &Response| {
            r.rect.contains(origin) && (r.is_pointer_button_down_on() || r.clicked_by(primary))
        };
        if let Some((step, velocity_lane)) = cells.iter().enumerate().find_map(|(index, cell)| {
            if pressed(&cell.step) {
                Some((index, false))
            } else if pressed(&cell.velocity) {
                Some((index, true))
            } else {
                None
            }
        }) {
            let cell = &cells[step];
            if velocity_lane {
                cell.velocity.request_focus();
            } else {
                cell.step.request_focus();
            }
            let mode = if velocity_lane {
                set_velocity(
                    &mut row[step],
                    velocity_at(cells[step].velocity.rect, origin),
                );
                Mode::Velocity
            } else {
                row[step] = toggled(row[step], modifiers);
                if modifiers.shift || modifiers.alt {
                    Mode::Modified
                } else {
                    Mode::Paint(row[step].on)
                }
            };
            gesture = Some(Gesture {
                target,
                frame,
                start: step,
                last: step,
                origin,
                row,
                mode,
            });
        }
    }

    let mut commit = false;
    if let Some(mut gesture) = gesture {
        if let Some(at) = input.at {
            update_gesture(&mut gesture, &cells, at);
        }
        if input.released || input.down {
            row = gesture.row;
        }
        if input.released {
            commit = true;
        } else if input.down {
            gesture.frame = frame;
            ui.data_mut(|d| d.insert_temp(key, gesture));
        }
    }

    for (index, cell) in cells.iter().enumerate() {
        let step = row[index];
        paint_cell(ui, cell, index, step, head == Some(index));
        let focused = [&cell.step, &cell.velocity]
            .into_iter()
            .find(|response| response.has_focus());
        if let Some(response) = focused {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
        }
        if !input.cancelled && gesture.is_none() {
            if cell.step.clicked() && !cell.step.clicked_by(primary) {
                row[index] = toggled(step, ui.input(|input| input.modifiers));
                commit = true;
            }
            if cell.velocity.clicked() && !cell.velocity.clicked_by(primary) {
                set_velocity(
                    &mut row[index],
                    if step.on {
                        step.velocity + 0.05
                    } else {
                        NORMAL
                    },
                );
                commit = true;
            }
            let keyboard = if focused.is_some() {
                ui.input_mut(|i| {
                    f32::from(u8::from(
                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    )) - f32::from(u8::from(
                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    ))
                })
            } else {
                0.0
            };
            let wheel = if step.on && (cell.step.hovered() || cell.velocity.hovered()) {
                ui.input_mut(|i| {
                    let delta = i.raw_scroll_delta.y;
                    if delta != 0.0 {
                        i.smooth_scroll_delta.y = 0.0;
                    }
                    delta
                })
            } else {
                0.0
            };
            let direction = if wheel == 0.0 {
                keyboard
            } else {
                wheel.signum()
            };
            if direction != 0.0 {
                set_velocity(&mut row[index], on_velocity(step) + direction * 0.05);
                commit = true;
            }
        }
        cell.step.context_menu(|ui| {
            commit |= step_menu(ui, &mut row, index);
        });
        cell.velocity.context_menu(|ui| {
            commit |= step_menu(ui, &mut row, index);
        });
    }
    if commit && row != current {
        edit(RhythmEdit::ReplacePattern {
            rows: vec![RhythmRow { voice, steps: row }],
        });
    }
}

fn pattern_cells(ui: &mut Ui, bank: u8, voice: u8) -> [Cell; STEPS] {
    let width = ui.available_width().max(1.0);
    let columns = if width >= 16.0 * 22.0 {
        16
    } else if width >= 8.0 * 22.0 {
        8
    } else {
        4
    };
    let cell_width = width / columns as f32;
    let gap = (cell_width * 0.14).min(4.0);
    let mut area = Rect::NOTHING;
    std::array::from_fn(|index| {
        let column = index % columns;
        if column == 0 {
            area = ui
                .allocate_space(egui::vec2(width, STEP_HEIGHT + VELOCITY_HEIGHT + 3.0))
                .1;
        }
        let top = area.left_top() + egui::vec2(column as f32 * cell_width, 0.0);
        let step = Rect::from_min_size(top, egui::vec2(cell_width - gap, STEP_HEIGHT));
        let velocity = Rect::from_min_size(
            step.left_bottom() + egui::vec2(0.0, 3.0),
            egui::vec2(step.width(), VELOCITY_HEIGHT),
        );
        let id = ui.id().with(("step", bank, voice, index));
        Cell {
            step: ui.interact(step, id, Sense::click_and_drag()),
            velocity: ui.interact(velocity, id.with("velocity"), Sense::click_and_drag()),
        }
    })
}

fn update_gesture(gesture: &mut Gesture, cells: &[Cell; STEPS], at: Pos2) {
    let Gesture {
        start,
        last,
        origin,
        row,
        mode,
        ..
    } = gesture;
    let delta = at - *origin;
    if matches!(mode, Mode::Paint(true))
        && *last == *start
        && delta.y.abs() > 4.0
        && delta.y.abs() > delta.x.abs()
    {
        *mode = Mode::StepVelocity(row[*start].velocity);
    }
    let lane = |cell: &Cell| {
        if matches!(mode, Mode::Velocity) {
            cell.velocity.rect
        } else {
            cell.step.rect
        }
    };
    let step = cells
        .iter()
        .position(|cell| lane(cell).expand(2.0).contains(at));
    match *mode {
        Mode::Paint(on) => {
            if let Some(step) = step.filter(|step| step != last) {
                for value in &mut row[step.min(*last)..=step.max(*last)] {
                    if value.on != on {
                        *value = toggled(*value, egui::Modifiers::NONE);
                    }
                }
                *last = step;
            }
        }
        Mode::StepVelocity(initial) => set_velocity(&mut row[*start], initial - delta.y / 60.0),
        Mode::Velocity => {
            let step = step.unwrap_or(*last);
            let value = velocity_at(cells[step].velocity.rect, at);
            if step == *last {
                set_velocity(&mut row[step], value);
            } else {
                let first = row[*last].velocity;
                let span = step.abs_diff(*last) as f32;
                for (index, cell) in row
                    .iter_mut()
                    .enumerate()
                    .take(step.max(*last) + 1)
                    .skip(step.min(*last))
                {
                    if index != *last {
                        let fraction = index.abs_diff(*last) as f32 / span;
                        set_velocity(cell, egui::lerp(first..=value, fraction));
                    }
                }
                *last = step;
            }
        }
        Mode::Modified => {}
    }
}

fn paint_cell(ui: &Ui, cell: &Cell, index: usize, step: RhythmStep, head: bool) {
    // RhythmViews.cs:411-433.
    let active = theme::role(if step.accent {
        "AccentBright"
    } else {
        "Accent"
    });
    let dark = theme::role(if index.is_multiple_of(4) {
        "Groove"
    } else {
        "BgSunken"
    });
    let fill = match step {
        RhythmStep { on: false, .. } => dark,
        RhythmStep {
            accent: false,
            velocity,
            ..
        } if velocity < QUIET_BELOW => theme::role("AccentSoft"),
        _ => active,
    };
    let painter = ui.painter();
    painter.rect_filled(cell.step.rect, 2, fill);
    let velocity = cell.velocity.rect;
    painter.rect_filled(velocity, 2, theme::role("Rule"));
    if step.on {
        let mut bar = velocity;
        bar.set_top(bar.bottom() - bar.height() * step.velocity);
        let strength = if step.accent {
            0xFF
        } else {
            (60.0 + step.velocity * 140.0).clamp(60.0, 200.0) as u8
        };
        painter.rect_filled(bar, 2, theme::role("VizInk").gamma_multiply_u8(strength));
    }
    for response in [&cell.step, &cell.velocity] {
        if head || response.has_focus() {
            let color = if head {
                theme::role("TextSecondary")
            } else {
                theme::color(theme::INK)
            };
            painter.rect_stroke(
                response.rect,
                2,
                Stroke::new(1.5, color),
                StrokeKind::Inside,
            );
        }
    }
    let number = index + 1;
    if cell.step.rect.width() >= 16.0 {
        let ink = if step.on && (step.accent || step.velocity >= QUIET_BELOW) {
            theme::role("TextOnAccent")
        } else if step.on {
            theme::role("AccentBright")
        } else {
            theme::color(theme::INK)
        };
        painter.text(
            cell.step.rect.center(),
            egui::Align2::CENTER_CENTER,
            number,
            theme::numeric(10.0),
            ink,
        );
    }
    let label = format!("Step {number}");
    let state = if !step.on {
        "Off"
    } else if step.accent {
        "Accent"
    } else if step.velocity < QUIET_BELOW {
        "Quiet"
    } else {
        "On"
    };
    cell.step.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, step.on, &label)
    });
    cell.step.clone().on_hover_text(format!(
        "{label} · {state}\nClick to toggle, Shift for accent, Alt for quiet. Drag across to paint."
    ));
    let label = format!("Step {number} velocity");
    cell.velocity
        .widget_info(|| egui::WidgetInfo::slider(true, f64::from(step.velocity), &label));
    cell.velocity.clone().on_hover_text(format!(
        "{label} · {:.0}%\nDrag or use the arrow keys.",
        step.velocity * 100.0
    ));
}

/// The menu's accent keeps the step at least at the normal velocity both ways.
fn toggle_accent(step: &mut RhythmStep) {
    *step = RhythmStep {
        on: true,
        accent: !(step.on && step.accent),
        velocity: step.velocity.max(NORMAL),
    };
}

fn step_menu(ui: &mut Ui, row: &mut Row, index: usize) -> bool {
    let mut changed = false;
    let step = row[index];
    let accent = step.on && step.accent;
    if ui.selectable_label(accent, "Accent").clicked() {
        toggle_accent(&mut row[index]);
        changed = true;
    }
    let quiet = step.on && !step.accent && step.velocity < QUIET_BELOW;
    if ui.selectable_label(quiet, "Quiet step").clicked() {
        row[index] = RhythmStep {
            on: true,
            velocity: QUIET,
            accent: false,
        };
        changed = true;
    }
    ui.menu_button("Velocity", |ui| {
        for value in [1.0, 0.75, 0.5, 0.25] {
            let current = step.on && (step.velocity - value).abs() < 0.02;
            let label = format!("{:.0}%", value * 100.0);
            if ui.selectable_label(current, label).clicked() {
                set_velocity(&mut row[index], value);
                changed = true;
                ui.close();
            }
        }
    });
    ui.separator();
    for (label, every, offset) in [
        ("Fill every beat", 4, 0),
        ("Fill every eighth", 2, 0),
        ("Fill every sixteenth", 1, 0),
        ("Fill offbeats", 4, 2),
    ] {
        if ui.button(label).clicked() {
            for (index, step) in row.iter_mut().enumerate() {
                let on = index % every == offset;
                *step = RhythmStep {
                    on,
                    accent: false,
                    velocity: if on { NORMAL } else { step.velocity },
                };
            }
            changed = true;
        }
    }
    ui.separator();
    for (label, apply) in [
        (
            "Shift left",
            (|row: &mut Row| row.rotate_left(1)) as fn(&mut Row),
        ),
        ("Shift right", |row| row.rotate_right(1)),
        ("Reverse steps", |row| row.reverse()),
        ("Clear voice", |row| {
            for step in row {
                step.on = false;
                step.accent = false;
            }
        }),
    ] {
        if ui.button(label).clicked() {
            apply(row);
            changed = true;
        }
    }
    if changed {
        ui.close();
    }
    changed
}
