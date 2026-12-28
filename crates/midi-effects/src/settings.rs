// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// DeviceIds.cpp, the six MIDI effect implementations, and PresetService.cs at Nota ea4778c2.

use serde_json::{Value, json};
use std::borrow::Cow;

use crate::MidiEffectError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MidiEffectKind {
    Arpeggiator = 0,
    Chord = 1,
    Scale = 2,
    NoteLength = 3,
    Velocity = 4,
    Random = 5,
}

impl MidiEffectKind {
    pub const ALL: [Self; 6] = [
        Self::Arpeggiator,
        Self::Chord,
        Self::Scale,
        Self::NoteLength,
        Self::Velocity,
        Self::Random,
    ];
    pub const CATEGORY: &str = "builtin-midi-effect";

    pub fn slug(self) -> &'static str {
        [
            "arpeggiator",
            "chord",
            "scale",
            "note-length",
            "velocity",
            "random",
        ][self as usize]
    }

    pub fn from_identity(category: &str, kind: i64, slug: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|item| category == Self::CATEGORY && *item as i64 == kind && item.slug() == slug)
    }

    /// Authoring lanes preserve a bounded MIDI event tail and avoid editor commands.
    pub fn automation_parameter_supported(self, index: usize) -> bool {
        let Some(parameter) = self.param(index) else {
            return false;
        };
        !matches!(parameter.name.as_ref(), "View" | "Learn")
            && match self {
                Self::Arpeggiator => matches!(index, 0 | 3..=7 | 9 | 10 | 12 | 13 | 111..=126),
                Self::Chord => index != 6,
                Self::NoteLength => false,
                Self::Random => !matches!(index, 0 | 3),
                Self::Scale | Self::Velocity => true,
            }
    }

    /// Control-rate targets with a fixed render timing bound.
    pub fn cv_parameter(self, index: usize) -> Option<Parameter> {
        let info = self.param(index)?;
        let supported = match self {
            Self::Arpeggiator | Self::NoteLength => false,
            Self::Chord => index != 6,
            Self::Random => !matches!(index, 0 | 3),
            Self::Scale | Self::Velocity => true,
        };
        (supported && info.name != "View").then_some(info)
    }

    pub fn param_count(self) -> usize {
        match self {
            Self::Arpeggiator => 127,
            _ => self.table().len(),
        }
    }

    pub fn param(self, index: usize) -> Option<Parameter> {
        let mut param = self.info(index)?;
        if self == Self::Arpeggiator && (13..125).contains(&index) {
            param.name = format!("{} {}", param.name, (index - 13) % 16 + 1).into();
        }
        Some(param)
    }

    fn info(self, index: usize) -> Option<Parameter> {
        if self != Self::Arpeggiator {
            return self.table().get(index).cloned();
        }
        match index {
            0..13 => ARP.get(index).cloned(),
            13..125 => ARP_LANES.get((index - 13) / 16).cloned(),
            125..127 => ARP.get(index - 112).cloned(),
            _ => None,
        }
    }

    fn table(self) -> &'static [Parameter] {
        match self {
            Self::Arpeggiator => ARP,
            Self::Chord => CHORD,
            Self::Scale => SCALE,
            Self::NoteLength => LENGTH,
            Self::Velocity => VELOCITY,
            Self::Random => RANDOM,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Cow<'static, str>,
    pub unit: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

macro_rules! param {
    ($name:literal, $unit:literal, $min:expr, $max:expr, $default:expr) => {
        Parameter {
            name: Cow::Borrowed($name),
            unit: $unit,
            min: $min,
            max: $max,
            default: $default,
        }
    };
    ($name:literal, $default:expr) => {
        param!($name, "ratio", 0.0, 1.0, $default)
    };
}

const VELOCITY: &[Parameter] = &[
    param!("Drive", "ratio", 0.25, 4.0, 1.0),
    param!("Fixed", 100.0 / 127.0),
    param!("Out Low", 0.0),
    param!("Random", 0.25),
    param!("Mode", "choice", 0.0, 2.0, 0.0),
    param!("Out High", 1.0),
    param!("Random Dir", "choice", 0.0, 2.0, 0.0),
    param!("Random On", 0.0),
    param!("View", 0.0),
];

const CHORD: &[Parameter] = &[
    param!("Voice 1", "semitones", -12.0, 12.0, 4.0),
    param!("Voice 2", "semitones", -12.0, 12.0, 7.0),
    param!("Voice 3", "semitones", -12.0, 12.0, 11.0),
    param!("Voice 4", "semitones", -12.0, 12.0, 0.0),
    param!("Voice 5", "semitones", -12.0, 12.0, 0.0),
    param!("Voice 6", "semitones", -12.0, 12.0, 0.0),
    param!("Strum", "ms", 0.0, 100.0, 30.0),
    param!("Keep Root", 1.0),
    param!("Spread", "%", 0.0, 100.0, 0.0),
    param!("Fold", 0.0),
    param!("Vel 1", "velocity", -64.0, 63.0, 0.0),
    param!("Vel 2", "velocity", -64.0, 63.0, 0.0),
    param!("Vel 3", "velocity", -64.0, 63.0, 0.0),
    param!("Vel 4", "velocity", -64.0, 63.0, 0.0),
    param!("Vel 5", "velocity", -64.0, 63.0, 0.0),
    param!("Vel 6", "velocity", -64.0, 63.0, 0.0),
    param!("On 1", 1.0),
    param!("On 2", 1.0),
    param!("On 3", 1.0),
    param!("On 4", 0.0),
    param!("On 5", 0.0),
    param!("On 6", 0.0),
    param!("Fold Key", "pitch class", 0.0, 11.0, 0.0),
    param!("Fold Mode", 0.0),
    param!("View", 0.0),
];

const SCALE: &[Parameter] = &[
    param!("Root", "pitch class", 0.0, 11.0, 0.0),
    param!("Scale", "choice", 0.0, 10.0, 1.0),
    param!("Transpose", "semitones", -24.0, 24.0, 0.0),
    param!("Mask 0", 1.0),
    param!("Mask 1", 0.0),
    param!("Mask 2", 1.0),
    param!("Mask 3", 0.0),
    param!("Mask 4", 1.0),
    param!("Mask 5", 1.0),
    param!("Mask 6", 0.0),
    param!("Mask 7", 1.0),
    param!("Mask 8", 0.0),
    param!("Mask 9", 1.0),
    param!("Mask 10", 0.0),
    param!("Mask 11", 1.0),
    param!("Fold", "choice", 0.0, 2.0, 0.0),
    param!("Follow Key", 0.0),
    param!("Range Low", "pitch", 0.0, 127.0, 0.0),
    param!("Range High", "pitch", 0.0, 127.0, 127.0),
    param!("Learn", 0.0),
    param!("View", 0.0),
];

const LENGTH: &[Parameter] = &[
    param!("Rate", "choice", 0.0, 3.0, 1.0),
    param!("Gate", "ratio", 0.0, 2.0, 1.0),
    param!("Mode", "choice", 0.0, 2.0, 0.0),
    param!("Ms", "ms", 10.0, 2000.0, 250.0),
    param!("Percent", "%", 10.0, 200.0, 100.0),
    param!("Trigger", 0.0),
    param!("Vel to Len", "ratio", -1.0, 1.0, 0.0),
    param!("Key to Len", "ratio", -1.0, 1.0, 0.0),
    param!("Random", 0.0),
    param!("Legato", 0.0),
    param!("Clip Limit", 0.0),
    param!("Division", "choice", 0.0, 7.0, 2.0),
    param!("View", 0.0),
];

const RANDOM: &[Parameter] = &[
    param!("Chance", 0.5),
    param!("Note Range", "semitones", 0.0, 12.0, 7.0),
    param!("Vel Amt", 0.0),
    param!("Time Amt", 0.0),
    param!("Skip", 0.0),
    param!("Oct Amt", 0.0),
    param!("Dist", "choice", 0.0, 2.0, 0.0),
    param!("Rate", 0.0),
    param!("Stay In Scale", 0.0),
    param!("Locked", 0.0),
    param!("Seed", "integer", 0.0, 999.0, 1.0),
    param!("View", 0.0),
    param!("Lock Bar", "bars", 0.0, 9999.0, 0.0),
];

const ARP: &[Parameter] = &[
    param!("Rate", "choice", 0.0, 7.0, 5.0),
    param!("Sync", 1.0),
    param!("FreeRate", "Hz", 0.1, 50.0, 8.0),
    param!("Gate", "ratio", 0.0, 2.0, 0.9),
    param!("Octaves", "octaves", 0.0, 8.0, 1.0),
    param!("OctMode", "choice", 0.0, 3.0, 0.0),
    param!("Order", "choice", 0.0, 8.0, 0.0),
    param!("Swing", 0.0),
    param!("Hold", 0.0),
    param!("Retrig", "choice", 0.0, 2.0, 1.0),
    param!("Transpose", "semitones", -24.0, 24.0, 0.0),
    param!("Loop", "steps", 1.0, 16.0, 16.0),
    param!("LoopMode", "choice", 0.0, 3.0, 0.0),
    param!("VelAmt", 1.0),
    param!("View", 0.0),
];
const ARP_LANES: &[Parameter] = &[
    param!("Vel", 0.8),
    param!("Len", "ratio", 0.0, 2.0, 1.0),
    param!("Chn", 1.0),
    param!("Rat", "integer", 1.0, 8.0, 1.0),
    param!("Trn", "semitones", -24.0, 24.0, 0.0),
    param!("On", 1.0),
    param!("CC", "integer", 0.0, 127.0, 0.0),
];

pub(crate) struct Settings {
    pub kind: MidiEffectKind,
    pub bypassed: bool,
    pub params: Vec<f32>,
    properties: Value,
}

impl Settings {
    pub(crate) fn set_parameter(&mut self, index: usize, value: f32) -> bool {
        if !value.is_finite() || value.abs() > 1_000_000.0 {
            return false;
        }
        if self.kind == MidiEffectKind::Arpeggiator && index == 2 && value > 50.0 {
            return false;
        }
        let Some(slot) = self.params.get_mut(index) else {
            return false;
        };
        *slot = value;
        true
    }

    fn new(kind: MidiEffectKind, properties: Value) -> Self {
        let params = (0..kind.param_count())
            .map(|i| kind.info(i).unwrap().default)
            .collect();
        Self {
            kind,
            bypassed: false,
            params,
            properties,
        }
    }

    pub(crate) fn manifest(value: &Value) -> Result<Self, MidiEffectError> {
        if !value.is_object() {
            return Err(MidiEffectError::Field("midiEffects"));
        }
        let kind = kind(value.get("kind"))?;
        if value
            .get("category")
            .is_some_and(|v| v.as_str() != Some(MidiEffectKind::CATEGORY))
            || value
                .get("slug")
                .is_some_and(|v| v.as_str() != Some(kind.slug()))
        {
            return Err(MidiEffectError::Field("category/kind/slug"));
        }
        if value.get("state").is_some_and(|v| !v.is_null()) {
            return Err(MidiEffectError::Unsupported("MIDI effect state blob"));
        }
        integer(value, "ccDestDevice", -2)?;
        integer(value, "ccDestParam", -1)?;
        let mut settings = Self::new(kind, value.clone());
        settings.bypassed = match value.get("bypassed") {
            None => false,
            Some(v) => v.as_bool().ok_or(MidiEffectError::Field("bypassed"))?,
        };
        let n = match value.get("params") {
            None => 0,
            Some(value) => {
                let values = value.as_array().ok_or(MidiEffectError::Field("params"))?;
                if values.len() > kind.param_count() {
                    return Err(MidiEffectError::Unsupported(
                        "additional MIDI effect parameters",
                    ));
                }
                for (slot, value) in settings.params.iter_mut().zip(values) {
                    *slot = number(value)?;
                }
                values.len()
            }
        };
        settings.legacy(n <= 16, n <= 11, n <= 7);
        settings.validate()?;
        Ok(settings)
    }

    pub(crate) fn preset(value: &Value) -> Result<Self, MidiEffectError> {
        if value.get("Type").and_then(Value::as_str) != Some(MidiEffectKind::CATEGORY) {
            return Err(MidiEffectError::Field("Type"));
        }
        if value
            .get("FormatVersion")
            .is_some_and(|v| v.as_u64() != Some(1))
        {
            return Err(MidiEffectError::Unsupported("MIDI effect preset format"));
        }
        let kind = kind(value.get("BuiltinKind"))?;
        if value
            .get("StateBase64")
            .is_some_and(|v| v.as_str() != Some(""))
        {
            return Err(MidiEffectError::Unsupported(
                "MIDI effect preset state blob",
            ));
        }
        let mut settings = Self::new(kind, json!({"kind": kind as u8}));
        if let Some(named) = value.get("NamedParams").filter(|v| !v.is_null()) {
            let named = named
                .as_object()
                .ok_or(MidiEffectError::Field("NamedParams"))?;
            for (name, value) in named {
                let index = (0..kind.param_count())
                    .find(|&i| {
                        kind.param(i)
                            .is_some_and(|param| param.name == name.as_str())
                    })
                    .ok_or(MidiEffectError::Unsupported(
                        "unknown named MIDI effect parameter",
                    ))?;
                settings.params[index] = number(value)?;
            }
            if !named.is_empty() {
                settings.legacy(
                    !named.contains_key("On 1"),
                    named.contains_key("Rate") && !named.contains_key("Division"),
                    !named.contains_key("Random On"),
                );
            }
        }
        settings.validate()?;
        Ok(settings)
    }

    fn legacy(&mut self, chord: bool, length: bool, velocity: bool) {
        let p = &mut self.params;
        match self.kind {
            MidiEffectKind::Chord if chord => {
                for v in 0..6 {
                    p[16 + v] = (p[v].abs() >= 0.5) as u8 as f32;
                }
            }
            MidiEffectKind::NoteLength if length => {
                p[11] = [1.0, 2.0, 6.0, 3.0][(p[0].round_ties_even() as i32).clamp(0, 3) as usize];
                p[7] = -p[7];
            }
            MidiEffectKind::Velocity if velocity => p[7] = (p[3] > 0.0) as u8 as f32,
            _ => {}
        }
    }

    fn validate(&self) -> Result<(), MidiEffectError> {
        // Knob limits differ from the playback clamps in the pinned implementations.
        // Keep finite historical values, including legacy Velocity drive and Chord offsets.
        if self.params.iter().any(|value| value.abs() > 1_000_000.0) {
            return Err(MidiEffectError::Field("params"));
        }
        if self.kind == MidiEffectKind::Arpeggiator && self.params[2] > 50.0 {
            return Err(MidiEffectError::Unsupported("Arp free rate above 50 Hz"));
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Value {
        let mut value = self.properties.clone();
        value["kind"] = json!(self.kind as u8);
        value["bypassed"] = json!(self.bypassed);
        value["params"] = json!(self.params);
        value
    }
}

fn kind(value: Option<&Value>) -> Result<MidiEffectKind, MidiEffectError> {
    let kind = value
        .and_then(Value::as_u64)
        .ok_or(MidiEffectError::Field("kind"))?;
    MidiEffectKind::ALL
        .get(kind as usize)
        .copied()
        .ok_or(MidiEffectError::Kind(kind))
}

fn integer(value: &Value, name: &'static str, default: i64) -> Result<i64, MidiEffectError> {
    value.get(name).map_or(Ok(default), |v| {
        v.as_i64().ok_or(MidiEffectError::Field(name))
    })
}

fn number(value: &Value) -> Result<f32, MidiEffectError> {
    value
        .as_f64()
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .ok_or(MidiEffectError::Field("params"))
}
