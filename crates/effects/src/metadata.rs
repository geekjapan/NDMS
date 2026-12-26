// SPDX-License-Identifier: AGPL-3.0-only

#[path = "metadata_data.rs"]
mod data;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterInfo {
    pub name: &'static str,
    pub minimum: f32,
    pub maximum: f32,
    pub default: f32,
    pub flags: u32,
}

impl ParameterInfo {
    pub const EDITOR_VIEW: u32 = 1 << 0;
    pub const DISPLAY_STATE: u32 = 1 << 1;
    pub const CONFIG: u32 = 1 << 2;
    pub const NO_PRESET: u32 = 1 << 3;
}

struct DeviceInfo {
    accepts_sidechain: bool,
    parameters: &'static [ParameterInfo],
}

const fn parameter(
    name: &'static str,
    minimum: f32,
    maximum: f32,
    default: f32,
    flags: u32,
) -> ParameterInfo {
    ParameterInfo {
        name,
        minimum,
        maximum,
        default,
        flags,
    }
}

pub fn builtin_parameters(kind: u32) -> Option<&'static [ParameterInfo]> {
    data::DEVICES
        .get(kind as usize)
        .map(|device| device.parameters)
}

/// Whether the builtin accepts a sidechain, including MIDI-only keys.
pub fn builtin_accepts_sidechain(kind: u32) -> Option<bool> {
    data::DEVICES
        .get(kind as usize)
        .map(|device| device.accepts_sidechain)
}

/// Initial tap on a newly created effect. Saved settings use their authored value.
pub fn builtin_default_sidechain_tap_pre(kind: i32) -> bool {
    matches!(kind, 26 | 29)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiKeyMode {
    PitchClasses,
    Note,
    Tuning,
    Trigger,
}

pub fn builtin_midi_key_mode(
    kind: u32,
    parameter: impl Fn(usize) -> Option<f32>,
) -> Option<MidiKeyMode> {
    match kind {
        10 => Some(MidiKeyMode::Tuning),
        19 if parameter(16).unwrap_or(0.0) >= 0.25 && parameter(24).unwrap_or(0.0) >= 0.5 => {
            Some(MidiKeyMode::Trigger)
        }
        27 => Some(MidiKeyMode::PitchClasses),
        30 => Some(MidiKeyMode::Note),
        _ => None,
    }
}

/// Whether the builtin accepts routed MIDI instead of a PCM key.
pub fn builtin_accepts_midi_key(kind: u32) -> bool {
    builtin_midi_key_mode(kind, |_| None).is_some()
}
