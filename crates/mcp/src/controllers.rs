// SPDX-License-Identifier: AGPL-3.0-only
// Tool contracts adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ControllerGrants {
    pub share: bool,
    pub change: bool,
    pub remove: bool,
    pub simulate: bool,
    pub reload_scope: Option<u64>,
}

impl ControllerGrants {
    pub(crate) fn enabled(self, name: &str) -> bool {
        self.share
            && match name {
                "controller_inject" => self.change && self.simulate,
                "controller_sent" => self.simulate,
                "reload_controller_profiles" => self.change && self.reload_scope.is_some(),
                "remove_midi_mapping" | "clear_midi_mappings" => self.change && self.remove,
                "clear_midi_activity"
                | "set_midi_learn"
                | "set_midi_mapping_range"
                | "set_controller"
                | "set_midi_device_enabled"
                | "step_controller_device" => self.change,
                _ => true,
            }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ControllerAction {
    Activity,
    ClearActivity,
    Mappings,
    ArmLearn(bool),
    RemoveMapping(i32),
    ClearMappings,
    SetRange {
        index: i32,
        min: f64,
        max: f64,
        invert: bool,
    },
    Devices,
    SetDevice {
        uid: String,
        enabled: bool,
    },
    Controllers,
    Profiles,
    ReloadProfiles,
    SetController {
        uid: String,
        profile: Option<String>,
        enabled: Option<bool>,
        pickup: Option<bool>,
    },
    SessionSelection,
    Focus {
        port: Option<String>,
        direction: Option<i8>,
    },
    Inject {
        port: String,
        packets: Vec<[u8; 3]>,
    },
    Sent {
        port: String,
    },
}

impl ControllerAction {
    pub(crate) fn is_tool(name: &str) -> bool {
        matches!(
            name,
            "get_midi_activity"
                | "clear_midi_activity"
                | "get_midi_mappings"
                | "set_midi_learn"
                | "remove_midi_mapping"
                | "clear_midi_mappings"
                | "set_midi_mapping_range"
                | "list_midi_devices"
                | "set_midi_device_enabled"
                | "list_controllers"
                | "list_controller_profiles"
                | "reload_controller_profiles"
                | "set_controller"
                | "get_session_selection"
                | "get_controller_focus"
                | "step_controller_device"
                | "controller_inject"
                | "controller_sent"
        )
    }

    pub(crate) fn parse(name: &str, args: &Value) -> Result<Self, String> {
        let index = || {
            args["index"]
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .ok_or("Expected a 32-bit index")
        };
        let number = |key: &str| {
            args[key]
                .as_f64()
                .filter(|n| (0.0..=1.0).contains(n))
                .ok_or("Mapping range must be within 0..1")
        };
        let token = |key: &str| {
            args[key]
                .as_str()
                .filter(|value| valid_identifier(key, value))
                .map(str::to_owned)
                .ok_or("Invalid controller identifier")
        };
        Ok(match name {
            "get_midi_activity" => Self::Activity,
            "clear_midi_activity" => Self::ClearActivity,
            "get_midi_mappings" => Self::Mappings,
            "set_midi_learn" => Self::ArmLearn(args["armed"] == true),
            "remove_midi_mapping" => Self::RemoveMapping(index()?),
            "clear_midi_mappings" => Self::ClearMappings,
            "set_midi_mapping_range" => Self::SetRange {
                index: index()?,
                min: number("rangeMin")?,
                max: number("rangeMax")?,
                invert: args["invert"] == true,
            },
            "list_midi_devices" => Self::Devices,
            "set_midi_device_enabled" => Self::SetDevice {
                uid: token("uid")?,
                enabled: args["enabled"] == true,
            },
            "list_controllers" => Self::Controllers,
            "list_controller_profiles" => Self::Profiles,
            "reload_controller_profiles"
                if args.as_object().is_some_and(|args| args.is_empty()) =>
            {
                Self::ReloadProfiles
            }
            "reload_controller_profiles" => return Err("Reload takes no arguments".into()),
            "set_controller" => Self::SetController {
                uid: token("portUid")?,
                profile: (!args["profileId"].is_null())
                    .then(|| token("profileId"))
                    .transpose()?,
                enabled: args["enabled"].as_bool(),
                pickup: args["pickup"].as_bool(),
            },
            "get_session_selection" => Self::SessionSelection,
            "get_controller_focus" | "step_controller_device" => Self::Focus {
                port: (!args["portUid"].is_null())
                    .then(|| token("portUid"))
                    .transpose()?,
                direction: if name == "step_controller_device" {
                    Some(match args["direction"].as_i64() {
                        Some(1) => 1,
                        Some(-1) => -1,
                        _ => return Err("direction must be 1 or -1".into()),
                    })
                } else {
                    None
                },
            },
            "controller_inject" => Self::Inject {
                port: token("portName")?,
                packets: parse_packets(args["bytes"].as_str().unwrap_or_default())?,
            },
            "controller_sent" => Self::Sent {
                port: token("portName")?,
            },
            _ => return Err("Unknown controller operation".into()),
        })
    }
}

fn valid_identifier(key: &str, value: &str) -> bool {
    let test_port = match key {
        "portName" => Some(value),
        "uid" | "portUid" => value.strip_prefix("test:"),
        _ => None,
    };
    let token = test_port.unwrap_or(value);
    if token.is_empty() || token.len() > 80 || token.starts_with('.') {
        return false;
    }
    let label = test_port
        .and_then(|port| port.strip_suffix(" MCU/HUI"))
        .unwrap_or(token);
    label.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || b" -_:.".contains(&byte)
            || test_port.is_some() && b"()".contains(&byte)
    })
}

fn parse_packets(bytes: &str) -> Result<Vec<[u8; 3]>, String> {
    if bytes.len() > 1024 || !bytes.is_ascii() {
        return Err("Controller hex input is too long or contains non-ASCII text".into());
    }
    let hex: Vec<_> = bytes
        .bytes()
        .filter(|b| !matches!(b, b' ' | b','))
        .collect();
    let mut data = Vec::new();
    for chunk in hex.chunks(6) {
        let packet = || {
            let mut pairs = chunk.chunks_exact(2);
            let mut byte = || u8::from_str_radix(std::str::from_utf8(pairs.next()?).ok()?, 16).ok();
            let message = [byte()?, byte()?, byte()?];
            (chunk.len() == 6
                && matches!(message[0] & 0xF0, 0x80 | 0x90 | 0xB0 | 0xE0)
                && message[1] < 128
                && message[2] < 128
                && (message[0] & 0xF0 != 0xB0 || message[1] < 120))
                .then_some(message)
        };
        data.push(
            packet()
                .ok_or("Use complete MIDI note, CC or pitch bend messages in hex, e.g. B0 07 7F")?,
        );
    }
    Ok(data)
}
