// SPDX-License-Identifier: AGPL-3.0-only
// Controller tool conventions adapted from Nota DAW Team and contributors (2026).

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControllerPoint<V = f32> {
    pub beat: f64,
    pub value: V,
}

pub(crate) fn replacement(
    ctl: &str,
    points: &[ControllerPoint<f64>],
) -> Result<(u16, Vec<ControllerPoint>), &'static str> {
    let key = ctl.trim().to_lowercase().replace(' ', "_");
    let key = key
        .strip_prefix("cc")
        .map_or(key.as_str(), |suffix| suffix.trim_start_matches('_'));
    let id = match key {
        "sustain" | "sustain_pedal" | "pedal" => 64,
        "mod" | "mod_wheel" | "modwheel" | "modulation" => 1,
        "pitch_wheel" | "pitchwheel" | "pitch_bend" | "bend" | "wheel" => 128,
        "channel_pressure" | "pressure" | "aftertouch" => 129,
        "breath" => 2,
        "expression" => 11,
        _ => key.parse::<i32>().map_err(|_| "unknown MIDI controller")?,
    };
    if !matches!(id, 0..=129) || matches!(id, 6 | 38 | 96..=101 | 120..=127) {
        return Err("unknown or reserved MIDI controller");
    }
    if points
        .iter()
        .any(|p| !p.beat.is_finite() || !p.value.is_finite())
    {
        return Err("controller points must be finite");
    }

    let min = if id == 128 { -1. } else { 0. };
    let mut sorted: Vec<_> = points
        .iter()
        .map(|p| ControllerPoint {
            beat: p.beat.max(-64.),
            value: p.value.clamp(min, 1.) as f32,
        })
        .collect();
    sorted.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    let mut normalized: Vec<ControllerPoint> = Vec::with_capacity(sorted.len());
    for point in sorted {
        if let Some(last) = normalized
            .last_mut()
            .filter(|last| (point.beat - last.beat).abs() < 1e-9)
        {
            *last = point;
        } else {
            normalized.push(point);
        }
    }
    Ok((id as u16, normalized))
}

#[cfg(feature = "worker")]
pub(crate) fn name(id: u16) -> String {
    match id {
        0 => "Bank select",
        1 => "Mod wheel",
        2 => "Breath",
        4 => "Foot",
        5 => "Portamento time",
        7 => "Volume",
        8 => "Balance",
        10 => "Pan",
        11 => "Expression",
        12 => "Effect 1",
        13 => "Effect 2",
        64 => "Sustain",
        65 => "Portamento",
        66 => "Sostenuto",
        67 => "Soft pedal",
        68 => "Legato",
        69 => "Hold 2",
        71 => "Resonance",
        72 => "Release",
        73 => "Attack",
        74 => "Brightness",
        75 => "Decay",
        76 => "Vibrato rate",
        77 => "Vibrato depth",
        78 => "Vibrato delay",
        84 => "Portamento control",
        91 => "Reverb",
        92 => "Tremolo",
        93 => "Chorus",
        94 => "Detune",
        95 => "Phaser",
        128 => "Pitch wheel",
        129 => "Channel pressure",
        _ => return format!("CC {id}"),
    }
    .into()
}

/// A standalone request for the currently approved MIDI input.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MidiControllerAction {
    ClearActivity,
    SetLearn(bool),
    ClearMappings,
    SetDeviceEnabled { uid: String, enabled: bool },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControlOffer {
    pub uid: String,
    pub remove: bool,
}

impl MidiControllerAction {
    pub(crate) fn permitted(
        &self,
        offer: &ControlOffer,
        access: Option<crate::ToolAccess>,
    ) -> bool {
        use crate::ToolAccess;

        match self {
            Self::ClearMappings => offer.remove && access == Some(ToolAccess::Destroy),
            Self::SetDeviceEnabled { uid, .. } if uid != &offer.uid => false,
            _ => matches!(access, Some(ToolAccess::Change | ToolAccess::Destroy)),
        }
    }
}

#[cfg(feature = "worker")]
pub(crate) const CHANGE_OPERATIONS: &[(&str, &[&str])] = &[
    ("clear_midi_activity", &[]),
    ("set_midi_learn", &["armed"]),
    ("set_midi_device_enabled", &["uid", "enabled"]),
];

#[cfg(feature = "worker")]
pub(crate) const DESTROY_OPERATION: (&str, &[&str]) = ("clear_midi_mappings", &[]);

#[cfg(feature = "worker")]
pub(crate) fn is_control(name: &str) -> bool {
    CHANGE_OPERATIONS
        .iter()
        .any(|(operation, _)| *operation == name)
        || name == DESTROY_OPERATION.0
}

#[cfg(feature = "worker")]
pub(crate) fn parse_control(name: &str, arguments: &str) -> Option<MidiControllerAction> {
    use MidiControllerAction::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Learn {
        armed: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Device {
        uid: String,
        enabled: bool,
    }

    match name {
        "clear_midi_activity" | "clear_midi_mappings" => {
            let fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(arguments).ok()?;
            fields
                .is_empty()
                .then_some(if name == "clear_midi_activity" {
                    ClearActivity
                } else {
                    ClearMappings
                })
        }
        "set_midi_learn" => {
            let Learn { armed } = serde_json::from_str(arguments).ok()?;
            Some(SetLearn(armed))
        }
        "set_midi_device_enabled" => {
            let Device { uid, enabled } = serde_json::from_str(arguments).ok()?;
            Some(SetDeviceEnabled { uid, enabled })
        }
        _ => None,
    }
}
