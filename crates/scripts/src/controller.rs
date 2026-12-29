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
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MidiControllerAction {
    ClearActivity,
    ReloadProfiles,
    SetLearn(bool),
    ClearMappings,
    RemoveMapping(i32),
    SetMappingRange {
        index: i32,
        min: f64,
        max: f64,
        invert: bool,
    },
    #[serde(rename_all = "camelCase")]
    SetController {
        port_uid: String,
        profile_id: Option<String>,
        enabled: Option<bool>,
        pickup: Option<bool>,
    },
    #[serde(rename = "step_controller_device", rename_all = "camelCase")]
    StepDevice {
        direction: i8,
        port_uid: Option<String>,
    },
    SetDeviceEnabled {
        uid: String,
        enabled: bool,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ControlOffer {
    pub uid: String,
    pub remove: bool,
    pub reload_profiles: bool,
    pub mapping_count: Option<usize>,
}

impl ControlOffer {
    pub(crate) fn check_mappings(&mut self, mappings: Option<&serde_json::Value>) {
        // A size-limited publication may omit the controller snapshot entirely.
        self.mapping_count = self.mapping_count.filter(|count| {
            mappings.and_then(|v| v.as_array()).is_some_and(|rows| {
                rows.len() >= *count
                    && rows
                        .iter()
                        .enumerate()
                        .all(|(i, row)| row["index"] == i && row["selectedInput"] == (i < *count))
            })
        });
    }
}

impl MidiControllerAction {
    pub fn mapping_index(&self) -> Option<i32> {
        match self {
            Self::RemoveMapping(index) | Self::SetMappingRange { index, .. } => Some(*index),
            _ => None,
        }
    }

    pub fn removes_mappings(&self) -> bool {
        matches!(self, Self::ClearMappings | Self::RemoveMapping(_))
    }

    pub(crate) fn in_bounds(&self, offer: &ControlOffer) -> bool {
        self.mapping_index().is_none_or(|i| {
            offer
                .mapping_count
                .is_some_and(|count| i >= 0 && (i as usize) < count)
        })
    }

    pub(crate) fn permitted(
        &self,
        offer: &ControlOffer,
        access: Option<crate::ToolAccess>,
    ) -> bool {
        use crate::ToolAccess;

        if self.mapping_index().is_some() && offer.mapping_count.is_none() {
            return false;
        }
        match self {
            Self::ReloadProfiles if !offer.reload_profiles => false,
            action if action.removes_mappings() => {
                offer.remove && access == Some(ToolAccess::Destroy)
            }
            Self::SetMappingRange { min, max, .. }
                if !(0.0..=1.0).contains(min) || !(0.0..=1.0).contains(max) =>
            {
                false
            }
            Self::SetController {
                port_uid,
                profile_id,
                ..
            } if port_uid != &offer.uid
                || profile_id.as_ref().is_some_and(|id| {
                    id.is_empty()
                        || id.len() > 80
                        || id.starts_with('.')
                        || !id.bytes().all(|b| {
                            b.is_ascii_alphanumeric()
                                || matches!(b, b' ' | b'-' | b'_' | b':' | b'.')
                        })
                }) =>
            {
                false
            }
            Self::StepDevice {
                direction,
                port_uid,
            } if !matches!(direction, -1 | 1)
                || port_uid.as_ref().is_some_and(|uid| uid != &offer.uid) =>
            {
                false
            }
            Self::SetDeviceEnabled { uid, .. } if uid != &offer.uid => false,
            _ => matches!(access, Some(ToolAccess::Change | ToolAccess::Destroy)),
        }
    }
}

#[cfg(feature = "worker")]
pub(crate) const CHANGE_OPERATIONS: &[(&str, &[&str])] = &[
    ("clear_midi_activity", &[]),
    ("reload_controller_profiles", &[]),
    ("set_midi_learn", &["armed"]),
    (
        "set_midi_mapping_range",
        &["index", "rangeMin", "rangeMax", "invert"],
    ),
    ("set_midi_device_enabled", &["uid", "enabled"]),
    (
        "set_controller",
        &["portUid", "profileId", "enabled", "pickup"],
    ),
    ("step_controller_device", &["direction", "portUid"]),
];

#[cfg(feature = "worker")]
pub(crate) const DESTROY_OPERATIONS: &[(&str, &[&str])] = &[
    ("clear_midi_mappings", &[]),
    ("remove_midi_mapping", &["index"]),
];

#[cfg(feature = "worker")]
pub(crate) fn is_control(name: &str) -> bool {
    CHANGE_OPERATIONS
        .iter()
        .chain(DESTROY_OPERATIONS)
        .any(|(operation, _)| *operation == name)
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

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Remove {
        index: i32,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Range {
        index: i32,
        range_min: f64,
        range_max: f64,
        invert: bool,
    }

    match name {
        "remove_midi_mapping" => {
            let Remove { index } = serde_json::from_str(arguments).ok()?;
            Some(RemoveMapping(index))
        }
        "set_midi_mapping_range" => {
            let Range {
                index,
                range_min,
                range_max,
                invert,
            } = serde_json::from_str(arguments).ok()?;
            Some(SetMappingRange {
                index,
                min: range_min,
                max: range_max,
                invert,
            })
        }
        "clear_midi_activity" | "clear_midi_mappings" | "reload_controller_profiles" => {
            let fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(arguments).ok()?;
            fields.is_empty().then_some(match name {
                "clear_midi_activity" => ClearActivity,
                "clear_midi_mappings" => ClearMappings,
                _ => ReloadProfiles,
            })
        }
        "set_midi_learn" => {
            let Learn { armed } = serde_json::from_str(arguments).ok()?;
            Some(SetLearn(armed))
        }
        "set_controller" | "step_controller_device" => {
            let args: serde_json::Value = serde_json::from_str(arguments).ok()?;
            serde_json::from_value(serde_json::json!({(name): args})).ok()
        }
        "set_midi_device_enabled" => {
            let Device { uid, enabled } = serde_json::from_str(arguments).ok()?;
            Some(SetDeviceEnabled { uid, enabled })
        }
        _ => None,
    }
}
