// SPDX-License-Identifier: AGPL-3.0-only
// Take editing adapted from PianoRollView.Lilt.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
    sync::{Arc, mpsc},
    time::{SystemTime, UNIX_EPOCH},
};

use eframe::egui::{Button, Context, Slider, Ui};
use ndms_analysis::{
    Cancellation, Job, TensorRunner,
    lilt::{Layer, MISSING_MODEL_IDENTITY, Note, RATE, Take, decoder_pins, generate},
};
use ndms_session::{ClipId, Command, NoteId, NoteLiltEdit, Stamp};

use crate::{
    analysis::LiltModels,
    editor::{ClipSet, SelectedClip, array, number},
};

pub(in crate::editor) struct Decoders {
    pub vibrato: Box<dyn TensorRunner>,
    pub expression: Box<dyn TensorRunner>,
}

#[cfg(test)]
type DecoderFactory = fn() -> Decoders;

const SELECT_MODEL_FOLDER: &str =
    "Choose a folder with the verified LILT models and ONNX Runtime in Audio analysis.";
const STALE: &str = "The project or selected notes changed during LILT generation.";

#[derive(Clone, Copy)]
enum Action {
    Generate,
    Retake(Layer),
}

impl Action {
    fn needs_models(self) -> bool {
        !matches!(self, Self::Retake(Layer::Drift))
    }
}

struct Pending {
    stamp: Stamp,
    clip: ClipId,
    selection: BTreeSet<NoteId>,
    cancel: Arc<Cancellation>,
    needs_models: bool,
    result: mpsc::Receiver<Result<Vec<Command>, String>>,
}

#[derive(Default)]
pub(in crate::editor) struct Lilt {
    controls: Take,
    pending: Option<Pending>,
    message: Option<String>,
    models: Option<LiltModels>,
    #[cfg(test)]
    pub(in crate::editor) decoder: Option<DecoderFactory>,
}

impl Drop for Lilt {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Lilt {
    pub(in crate::editor) fn set_models(&mut self, models: Option<LiltModels>) {
        if self.models != models {
            self.models = models;
            if self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.needs_models)
            {
                self.cancel();
            }
            self.message = None;
        }
    }

    pub(in crate::editor) fn cancel(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
        }
    }

    pub(in crate::editor) fn poll(
        &mut self,
        target: SelectedClip<'_>,
        selected: &BTreeSet<NoteId>,
        accept: bool,
    ) -> Option<Vec<Command>> {
        let pending = self.pending.as_ref()?;
        if pending.stamp != target.session.stamp()
            || pending.clip != target.id
            || &pending.selection != selected
        {
            self.cancel();
            self.message = Some(STALE.into());
            return None;
        }
        if !accept {
            return None;
        }
        let result = match pending.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("The LILT worker stopped.".into()),
        };
        self.pending = None;
        match result {
            Ok(commands) => {
                self.message = None;
                Some(commands)
            }
            Err(error) => {
                self.message = Some(error);
                None
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        selected: &BTreeSet<NoteId>,
        existing: bool,
    ) -> bool {
        let unavailable = self.model_unavailable();
        let models_ready = unavailable.is_none();
        let working = self.pending.is_some();
        let mut action = None;
        ui.menu_button(loc("LILT"), |ui| {
            if let Some(reason) = unavailable {
                ui.label(reason);
            }
            if let Some(message) = &self.message {
                ui.label(message);
            }
            if working {
                if ui.button(loc("Cancel LILT generation")).clicked() {
                    self.cancel();
                    self.message = None;
                }
                return;
            }
            if models_ready {
                ui.menu_button(loc("LILT controls"), |ui| {
                    for (index, (name, max, min)) in [
                        ("Speed (Hz)", 12.0, 1.0),
                        ("Depth (cents)", 100.0, 0.0),
                        ("Humanization", 1.0, 0.0),
                        ("Asymmetry", 1.0, 0.0),
                        ("Onset (s)", 30.0, 0.0),
                        ("Fade in (s)", 30.0, 0.0),
                        ("Fade out (s)", 30.0, 0.0),
                        ("Attack", 2.0, 0.0),
                        ("Release", 2.0, 0.0),
                        ("Drift", 2.0, 0.0),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        ui.add(
                            Slider::new(&mut self.controls.controls[index], min..=max).text(name),
                        );
                    }
                });
            }
            for (label, candidate, enabled) in [
                ("Generate LILT", Action::Generate, models_ready),
                (
                    "Retake vibrato",
                    Action::Retake(Layer::Vibrato),
                    models_ready && existing,
                ),
                (
                    "Retake attack",
                    Action::Retake(Layer::Attack),
                    models_ready && existing,
                ),
                (
                    "Retake release",
                    Action::Retake(Layer::Release),
                    models_ready && existing,
                ),
                ("Retake drift", Action::Retake(Layer::Drift), existing),
            ] {
                if ui.add_enabled(enabled, Button::new(label)).clicked() {
                    action = Some(candidate);
                    ui.close();
                }
            }
        });
        if let Some(action) = action {
            self.message = self.start(ui.ctx(), clips, selected, action).err();
            return true;
        }
        false
    }

    fn model_unavailable(&self) -> Option<&'static str> {
        #[cfg(test)]
        if self.decoder.is_some() {
            return None;
        }
        if self.models.is_some() {
            return None;
        }
        Some(if decoder_pins().is_none() {
            MISSING_MODEL_IDENTITY
        } else {
            SELECT_MODEL_FOLDER
        })
    }

    fn start(
        &mut self,
        ctx: &Context,
        clips: &ClipSet<'_>,
        selection: &BTreeSet<NoteId>,
        action: Action,
    ) -> Result<(), String> {
        if action.needs_models()
            && let Some(reason) = self.model_unavailable()
        {
            return Err(reason.into());
        }
        let models = self.models.clone();
        #[cfg(test)]
        let fixture = self.decoder;
        let inputs = selected_takes(clips, selection, action, self.controls)?;
        let target = clips.active.target;
        let snapshot = target.session.command_snapshot();
        let stamp = target.session.stamp();
        let clip = target.id;
        let cancel = Arc::new(Cancellation::default());
        let worker_cancel = cancel.clone();
        let (send, result) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-lilt".into())
            .spawn(move || {
                let open = || {
                    #[cfg(test)]
                    if let Some(fixture) = fixture {
                        return Ok(fixture());
                    }
                    let mut job = Job {
                        cancellation: &worker_cancel,
                        progress: &mut |_| {},
                    };
                    let [vibrato, expression] = models
                        .as_ref()
                        .ok_or(SELECT_MODEL_FOLDER)?
                        .open(&mut job)
                        .map_err(|error| error.to_string())?;
                    Ok(Decoders {
                        vibrato: Box::new(vibrato),
                        expression: Box::new(expression),
                    })
                };
                let output =
                    build_commands(inputs, action, open, &worker_cancel).and_then(|commands| {
                        snapshot.preview(&commands).map_err(|e| e.to_string())?;
                        Ok(commands)
                    });
                let _ = send.send(output);
                ctx.request_repaint();
            })
            .map_err(|_| String::from("Could not start the LILT worker."))?;
        self.pending = Some(Pending {
            stamp,
            clip,
            selection: selection.clone(),
            cancel,
            needs_models: action.needs_models(),
            result,
        });
        Ok(())
    }
}

struct InputTake {
    clip: ClipId,
    id: NoteId,
    note: Note,
    length: f64,
    seconds_per_beat: f64,
    take: Take,
    route: f64,
    bypassed: bool,
}

fn selected_takes(
    clips: &ClipSet<'_>,
    selection: &BTreeSet<NoteId>,
    action: Action,
    controls: Take,
) -> Result<Vec<InputTake>, String> {
    let target = clips.active.target;
    let manifest = target.session.document().manifest();
    let bpm = number(&manifest["transport"]["bpm"], 120.0);
    let seconds_per_beat = 60.0 / bpm;
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u32;
    let mut seed = move |previous: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let next = seed >> 8;
        if next == previous {
            (next + 1) & 0xff_ffff
        } else {
            next
        }
    };
    let mut inputs = Vec::new();
    let mut duration = 0.0;
    for selected in super::selected(clips, selection) {
        let id = selected.id;
        let note = selected.data();
        if note["muted"].as_bool() == Some(true) {
            continue;
        }
        let original = target.session.note_lilt_bypassed(id);
        let fields = array(&note["mpe"]["liltSettings"]);
        let field = |i: usize| {
            fields
                .get(2 * i + 1)
                .and_then(|value| value.as_f64())
                .unwrap_or(0.0)
        };
        if original.is_some()
            && !matches!(action, Action::Generate)
            && (1..=4).any(|i| {
                let seed = field(i);
                !(0.0..16_777_216.0).contains(&seed) || seed.fract() != 0.0
            })
        {
            return Err("The selected LILT take has invalid seeds.".into());
        }
        let old_seed = std::array::from_fn(|i| field(i + 1) as u32);
        let mut take = match action {
            Action::Generate => Take {
                seeds: old_seed.map(&mut seed),
                ..controls
            },
            Action::Retake(layer) if original.is_some() => {
                let mut take = Take {
                    seeds: old_seed,
                    controls: std::array::from_fn(|i| field(i + 5)),
                    phase: field(17),
                };
                let index = layer as usize;
                take.seeds[index] = seed(take.seeds[index]);
                take
            }
            _ => continue,
        };
        if matches!(action, Action::Retake(Layer::Vibrato))
            || (matches!(action, Action::Generate) && original.is_some())
        {
            take.phase = (field(17) + TAU * (0.25 + f64::from(take.seeds[0]) / 33_554_432.0))
                .rem_euclid(TAU);
        }
        let length = number(&note["length"], 0.0);
        let seconds = length * seconds_per_beat;
        duration += seconds;
        if inputs.len() == 4096 || duration > 3600.0 || !(0.01..=600.0).contains(&seconds) {
            return Err("LILT needs notes between 0.01 and 600 seconds, up to 4096 notes and 3600 seconds total.".into());
        }
        let route = if original.is_some() {
            field(15)
        } else {
            array(&note["mpe"]["bendRoute"])
                .get(1)
                .and_then(|value| value.as_f64())
                .unwrap_or(65.0)
        };
        let pitch = number(&note["pitch"], 60.0);
        if !(0.0..=127.0).contains(&pitch) || pitch.fract() != 0.0 {
            return Err("The selected note has invalid MIDI pitch.".into());
        }
        inputs.push(InputTake {
            clip: selected.clip.target.id,
            id,
            note: Note {
                duration: seconds,
                midi: pitch as u8,
                dynamics: number(&note["velocity"], 1.0) as f32,
            },
            length,
            seconds_per_beat,
            take,
            route,
            bypassed: !matches!(action, Action::Generate) && original == Some(true),
        });
    }
    if inputs.is_empty() {
        return Err("Select an editable note for LILT.".into());
    }
    Ok(inputs)
}

fn build_commands(
    inputs: Vec<InputTake>,
    action: Action,
    open: impl FnOnce() -> Result<Decoders, String>,
    cancel: &Cancellation,
) -> Result<Vec<Command>, String> {
    let mut decoder = action.needs_models().then(open).transpose()?;
    let mut groups = BTreeMap::new();
    for input in inputs {
        let mut layers = [None, None, None, None];
        for layer in Layer::ALL {
            if let Action::Retake(wanted) = action
                && wanted as usize != layer as usize
            {
                continue;
            }
            let runner: Option<&mut dyn TensorRunner> = match decoder.as_mut() {
                Some(decoder) if matches!(layer, Layer::Vibrato) => Some(&mut *decoder.vibrato),
                Some(decoder) => Some(&mut *decoder.expression),
                None => None,
            };
            let samples = generate(&input.note, input.take, layer, runner, cancel)
                .map_err(|error| error.to_string())?;
            layers[layer as usize] = Some(
                samples
                    .into_iter()
                    .enumerate()
                    .map(|(i, cents)| {
                        [
                            (i as f64 / (RATE * input.seconds_per_beat)).min(input.length),
                            cents / 100.0,
                        ]
                    })
                    .collect(),
            );
        }
        let mut fields = [0.0; 18];
        fields[0] = 5.0;
        fields[1..5].copy_from_slice(&input.take.seeds.map(f64::from));
        fields[5..15].copy_from_slice(&input.take.controls);
        fields[15] = input.route;
        fields[16] = f64::from(input.bypassed);
        fields[17] = input.take.phase;
        groups
            .entry(input.clip)
            .or_insert_with(Vec::new)
            .push(NoteLiltEdit {
                note: input.id,
                fields,
                layers,
            });
    }
    cancel.check().map_err(|error| error.to_string())?;
    Ok(groups
        .into_iter()
        .map(|(clip, takes)| Command::StoreNoteLilt { clip, takes })
        .collect())
}
