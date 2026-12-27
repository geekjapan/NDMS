// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Pad effect and macro recipes adapted from KitFx.cs and KitMacros.cs at ea4778c2.

use ndms_effects::builtin_parameters;
use ndms_instruments::factory_kits::{DrumModel, Kit, Pad};

use crate::SessionError;

const REVERB: u32 = 2;
const DELAY: u32 = 3;
const FORGE: u32 = 17;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Kick,
    Sub,
    Snare,
    Clap,
    ClosedHat,
    OpenHat,
    Tom,
    Cymbal,
    Perc,
}

fn role(pad: &Pad) -> Role {
    match pad.model {
        DrumModel::KickAnalog | DrumModel::KickPunch | DrumModel::KickAcoustic => Role::Kick,
        DrumModel::SubHit => Role::Sub,
        DrumModel::SnareAnalog | DrumModel::SnarePunch | DrumModel::SnareAcoustic => Role::Snare,
        DrumModel::Clap => Role::Clap,
        DrumModel::HatMetal | DrumModel::HatNoise => {
            if pad.name.to_ascii_lowercase().contains("open") {
                Role::OpenHat
            } else {
                Role::ClosedHat
            }
        }
        DrumModel::Cymbal => Role::Cymbal,
        DrumModel::Tom if matches!(pad.note, 41 | 43 | 45 | 47 | 48 | 50) => Role::Tom,
        _ => Role::Perc,
    }
}

pub(super) fn rhythm_pads(kit: &Kit) -> [Option<usize>; 8] {
    let at = |note| kit.pads.iter().position(|pad| pad.note == note);
    let pitches = [36, 38, 39, 37, 42, 46, 45, 41];
    let mut pads = pitches.map(at);
    pads[6] = pads[6].or_else(|| [43, 41, 47, 48, 50].into_iter().find_map(at));
    pads[7] = [47, 50, 48, 51, 41]
        .into_iter()
        .filter_map(at)
        .find(|&pad| role(&kit.pads[pad]) == Role::Perc)
        .or_else(|| at(47))
        .or(pads[7]);
    pads
}

pub(crate) struct EffectRecipe {
    pub kind: u32,
    pub values: Vec<f32>,
}

#[derive(Clone, Copy)]
pub(crate) enum Surface {
    Tune,
    Decay,
    Effect(usize),
}

pub(crate) struct Mapping {
    pub slot: usize,
    pub knob: usize,
    pub surface: Surface,
    pub min: f32,
    pub max: f32,
}

pub(crate) struct KitSound {
    pub effects: Vec<Option<EffectRecipe>>,
    pub values: [f32; 8],
    pub names: [&'static str; 8],
    pub mappings: Vec<Mapping>,
}

impl KitSound {
    pub(crate) fn new(kit: &Kit, pads: &[Option<usize>]) -> Result<Self, SessionError> {
        let mut pot = Self {
            effects: Vec::with_capacity(pads.len()),
            values: [0.0; 8],
            names: [""; 8],
            mappings: Vec::new(),
        };
        let drive = if kit.fx_tape { "Tape" } else { "Drive" };
        let space = if kit.fx_space >= 1.3 { "Space" } else { "Room" };
        let echo = if kit.id == "yard" { "Dub" } else { "Echo" };
        let sub = if kit
            .pads
            .iter()
            .any(|pad| role(pad) == Role::Sub && pad.name.starts_with("808"))
        {
            "808"
        } else {
            "Sub"
        };
        let semis = if matches!(
            kit.id.as_str(),
            "atelier" | "terra" | "velvet" | "brass-room" | "pit" | "lagoon"
        ) {
            5.0
        } else {
            12.0
        };
        let decay = match kit.id.as_str() {
            "aether" | "titan" | "volta" | "yard" => 0.15,
            "pixel" | "byte" | "micron" => 0.35,
            _ => 0.25,
        };
        let names = ["Tune", "Decay", "Hats", drive, space, echo, sub, ""];
        for (slot, pad) in pads.iter().enumerate() {
            let Some(index) = *pad else {
                pot.effects.push(None);
                continue;
            };
            let pad = &kit.pads[index];
            let role = role(pad);
            let effect = effect(kit, pad, role)?;
            let mut map = |knob: usize, surface, min, max| {
                pot.names[knob] = names[knob];
                pot.values[knob] = if matches!(knob, 1 | 2) { 1.0 } else { 0.5 };
                pot.mappings.push(Mapping {
                    slot,
                    knob,
                    surface,
                    min,
                    max,
                });
            };
            if role == Role::Sub {
                map(6, Surface::Tune, -12.0, 12.0);
            } else {
                map(0, Surface::Tune, -semis, semis);
            }
            match role {
                Role::Kick | Role::Snare | Role::Clap | Role::Tom | Role::Perc => {
                    map(1, Surface::Decay, decay, 1.0);
                }
                Role::ClosedHat | Role::OpenHat => map(2, Surface::Decay, 0.15, 1.0),
                _ => (),
            }
            if let Some(device) = &effect {
                let parameters = builtin_parameters(device.kind).expect("stock effect recipe");
                let mut around = |knob, name, lo: fn(f32) -> f32| {
                    if let Some(index) = parameters.iter().position(|param| param.name == name) {
                        let value = device.values[index];
                        let delta = (value - lo(value))
                            .max(0.0)
                            .min(value - parameters[index].minimum)
                            .min(parameters[index].maximum - value);
                        let minimum = value - delta;
                        let maximum = value + delta;
                        map(knob, Surface::Effect(index), minimum, maximum);
                    }
                };
                match device.kind {
                    FORGE => {
                        around(3, "S1 Drive", |_| 0.0);
                        around(3, "Amount", |_| 0.0);
                    }
                    REVERB => {
                        around(4, "Dry/Wet", |_| 0.0);
                        around(4, "Dry Level", |_| unity_dry(0.0));
                        around(4, "Decay", |value| (value - 0.2).max(0.0));
                    }
                    DELAY => {
                        around(5, "Dry/Wet", |_| 0.0);
                        around(5, "Dry Level", |_| unity_dry(0.0));
                        around(5, "Feedback", |_| 0.0);
                    }
                    _ => unreachable!("kit effect recipe"),
                }
            }
            pot.effects.push(effect);
        }
        Ok(pot)
    }
}

fn effect(kit: &Kit, pad: &Pad, role: Role) -> Result<Option<EffectRecipe>, SessionError> {
    let space = kit.fx_space;
    let baked = (1.0 - pad.room() / 0.4).clamp(0.0, 1.0);
    let result = match role {
        Role::Kick => stock(
            FORGE,
            &[
                ("Amount", (0.14 * kit.fx_drive).clamp(0.0, 0.5) as f32),
                ("S1 Type", if kit.fx_tape { 2.0 / 5.0 } else { 0.0 }),
                ("S1 Drive", (0.32 * kit.fx_drive).clamp(0.0, 1.0) as f32),
                ("S1 On", 1.0),
                ("S2 On", 0.0),
                ("S3 On", 0.0),
                ("Routing", 0.0),
                ("Tone", 0.46),
                ("Wet", 0.5),
                ("Output", 0.5 - 2.0 / 48.0),
            ],
        ),
        Role::Snare if baked > 0.05 => reverb(
            2,
            0.85 + 0.45 * space,
            18.0,
            0.3 + 0.25 * space,
            [320.0, 9000.0],
            0.2 * space * baked,
        ),
        Role::Clap if baked > 0.05 => reverb(
            1,
            1.0 + 0.6 * space,
            12.0,
            0.45 + 0.25 * space,
            [380.0, 10_000.0],
            0.2 * space * baked,
        ),
        Role::ClosedHat => echo(0, 0.12, [2000.0, 12_000.0], 0.1 * space.sqrt()),
        Role::OpenHat => echo(3, 0.22, [1200.0, 10_000.0], 0.12 * space.sqrt()),
        Role::Perc => echo(3, 0.3, [450.0, 7500.0], 0.16 * space.sqrt()),
        _ => return Ok(None),
    };
    Ok(Some(result?))
}

fn stock(kind: u32, values: &[(&str, f32)]) -> Result<EffectRecipe, SessionError> {
    let metadata =
        builtin_parameters(kind).ok_or(SessionError::InvalidEdit("kit effect unavailable"))?;
    let mut params: Vec<_> = metadata.iter().map(|parameter| parameter.default).collect();
    for &(name, value) in values {
        let index = metadata
            .iter()
            .position(|parameter| parameter.name == name)
            .ok_or(SessionError::InvalidEdit(
                "kit effect parameter unavailable",
            ))?;
        params[index] = value.clamp(metadata[index].minimum, metadata[index].maximum);
    }
    Ok(EffectRecipe {
        kind,
        values: params,
    })
}

fn reverb(
    algorithm: u8,
    seconds: f64,
    pre_ms: f64,
    size: f64,
    cuts: [f64; 2],
    mix: f64,
) -> Result<EffectRecipe, SessionError> {
    let mix = mix.clamp(0.0, 0.6);
    stock(
        REVERB,
        &[
            ("Algorithm", f32::from(algorithm) / 3.0),
            ("Decay", exp(seconds, 0.2, 12.0)),
            ("Pre-Delay", (pre_ms / 200.0) as f32),
            ("Size", size.clamp(0.0, 1.0) as f32),
            ("Diffusion", 0.7),
            ("HF Damp", 0.45),
            ("Low Cut", exp(cuts[0], 20.0, 1000.0)),
            ("High Cut", exp(cuts[1], 1000.0, 20_000.0)),
            ("Width", 0.85),
            ("Dry/Wet", mix as f32),
            ("Dry Level", unity_dry(mix)),
        ],
    )
}

fn echo(
    division: u8,
    feedback: f32,
    cuts: [f64; 2],
    mix: f64,
) -> Result<EffectRecipe, SessionError> {
    let mix = mix.clamp(0.0, 0.6);
    let division = f32::from(division) / 7.0;
    stock(
        DELAY,
        &[
            ("Sync", 1.0),
            ("Div L", division),
            ("Div R", division),
            ("Link L/R", 1.0),
            ("Ping-Pong", 1.0),
            ("Feedback", feedback),
            ("Low Cut", exp(cuts[0], 20.0, 2000.0)),
            ("High Cut", exp(cuts[1], 200.0, 20_000.0)),
            ("Wow Depth", 0.05),
            ("Dry/Wet", mix as f32),
            ("Dry Level", unity_dry(mix)),
        ],
    )
}

fn exp(value: f64, min: f64, max: f64) -> f32 {
    ((value / min).ln() / (max / min).ln()).clamp(0.0, 1.0) as f32
}

fn unity_dry(wet: f64) -> f32 {
    (0.5 / (1.0 - wet)).sqrt().clamp(0.0, 1.0) as f32
}
