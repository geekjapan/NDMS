// SPDX-License-Identifier: AGPL-3.0-only
// Value feedback adapted from Nota ControllerService and ControlFeedback.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_session::ProjectSession;
use serde_json::Value;

use super::{Address, Mode, ProfileAction, Role, Runtime, Target};
use crate::midi_monitor::mapping::{Control, Kind, Parameter, current};
use crate::midi_monitor::surface::DeviceKnob;

#[derive(Clone, Copy, Default)]
pub(in crate::midi_monitor) struct Transport {
    pub playing: bool,
    pub recording: bool,
}

#[derive(Clone, Copy)]
struct Lamp {
    output: Control,
    on: u8,
    off: u8,
}

impl Lamp {
    fn read(entry: &Value) -> Option<Self> {
        let fixed = |text: &str| {
            let mut parts = text.split_ascii_whitespace();
            let status = u8::from_str_radix(parts.next()?, 16).ok()?;
            let number = u8::from_str_radix(parts.next()?, 16).ok()?;
            let value = u8::from_str_radix(parts.next()?, 16).ok()?;
            if parts.next().is_some() || value > 127 {
                return None;
            }
            Some((channel_output(status, number)?, value))
        };
        let (output, on) = fixed(entry["on"].as_str()?)?;
        let (other, off) = fixed(entry["off"].as_str()?)?;
        (output == other).then_some(Self { output, on, off })
    }
}

fn channel_output(status: u8, number: u8) -> Option<Control> {
    let kind = match status >> 4 {
        0xB if number < 120 => Kind::Cc,
        9 if number < 128 => Kind::Note,
        _ => return None,
    };
    Some(Control {
        kind,
        channel: status & 15,
        number,
    })
}

/// Motors and rings belong to physical addresses, including after swapping roles.
#[derive(Clone, Default)]
pub(super) struct Hardware {
    pub motorised: BTreeSet<Address>,
    outputs: BTreeMap<Address, Control>,
    lamps: BTreeMap<Address, Lamp>,
}

impl Hardware {
    pub fn read(&mut self, address: Address, entry: &Value) -> Result<(), &'static str> {
        if entry["motorised"] == true {
            self.motorised.insert(address);
        }
        if let Some(feedback) = entry.get("feedback") {
            if feedback.get("value").is_none() {
                let lamp = Lamp::read(feedback)
                    .ok_or("Use on and off messages with the same CC or note address.")?;
                self.lamps.insert(address, lamp);
                return Ok(());
            }
            let output = feedback["value"].as_str().and_then(template).ok_or(
                "Unsupported feedback. Use a CC or note value (vv) or pitch bend (ll hh).",
            )?;
            self.outputs.insert(address, output);
        }
        Ok(())
    }
}

// Accept one channel message. A profile cannot send arbitrary bytes or program changes.
fn template(text: &str) -> Option<Control> {
    let mut parts = text.split_ascii_whitespace();
    let status = u8::from_str_radix(parts.next()?, 16).ok()?;
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match status >> 4 {
        0xE if first.eq_ignore_ascii_case("ll") && second.eq_ignore_ascii_case("hh") => {
            Some(Control {
                kind: Kind::PitchBend,
                channel: status & 15,
                number: 0,
            })
        }
        0xB | 9 if second.eq_ignore_ascii_case("vv") || second.eq_ignore_ascii_case("hh") => {
            channel_output(status, u8::from_str_radix(first, 16).ok()?)
        }
        _ => None,
    }
}

impl Runtime {
    pub(in crate::midi_monitor) fn has_lamps(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|profile| !profile.hardware.lamps.is_empty())
    }

    pub(in crate::midi_monitor) fn transport_feedback(
        &self,
        session: &ProjectSession,
        state: Transport,
        claimed: impl Fn(Control) -> bool,
        values: &mut BTreeMap<Control, u16>,
    ) {
        let Some(profile) = &self.active else { return };
        for (address, decl) in profile.assignments() {
            let Some(lamp) = profile.hardware.lamps.get(&address) else {
                continue;
            };
            if matches!(address,Address::Plain(source) if claimed(source))
                || address.has_claimed_component(&claimed)
                || claimed(lamp.output)
            {
                continue;
            }
            let lit = match decl.role {
                Role::Action(ProfileAction::Play) => state.playing,
                Role::Action(ProfileAction::Stop) => !state.playing,
                Role::Action(ProfileAction::Record) => state.recording,
                Role::Action(ProfileAction::Loop) => {
                    session.document().manifest()["transport"]["loopOn"] == true
                }
                _ => continue,
            };
            values.insert(lamp.output, u16::from(if lit { lamp.on } else { lamp.off }));
        }
    }

    pub(in crate::midi_monitor) fn value_feedback(
        &self,
        session: &ProjectSession,
        knobs: &[DeviceKnob],
        claimed: impl Fn(Control) -> bool,
        pin: impl Fn(Address) -> Option<Option<f64>>,
        blocked: impl Fn(Target) -> bool,
        values: &mut BTreeMap<Control, u16>,
    ) {
        let Some(profile) = &self.active else { return };
        if profile.hardware.outputs.is_empty() {
            return;
        }
        let bank = self.bank_origin(session);
        let track_value = |index, parameter| {
            let track = session.track_id(bank + index)?;
            if blocked(Target::Track(track, parameter)) {
                return None;
            }
            current(session, track, parameter)
        };
        let mut outputs = BTreeMap::new();
        for (address, decl) in profile.assignments() {
            let Some(&output) = profile.hardware.outputs.get(&address) else {
                continue;
            };
            if address.has_claimed_component(&claimed) || claimed(output) {
                continue;
            }
            let normalized = match address {
                Address::Plain(source) if claimed(source) => {
                    values.get(&source).map(|&value| f64::from(value) / 127.0)
                }
                _ => pin(address).unwrap_or_else(|| match decl.role {
                    Role::MasterFader if !blocked(Target::Master) => Some(
                        session.document().manifest()["transport"]["masterVolume"]
                            .as_f64()
                            .unwrap_or(1.0)
                            / 1.5,
                    ),
                    Role::Fader(index) => track_value(index, Parameter::Gain),
                    Role::Knob(index) => match self.knob_mode() {
                        Mode::Volume => track_value(index, Parameter::Gain),
                        Mode::Pan => track_value(index, Parameter::Pan),
                        Mode::Device => knobs.get(index).and_then(|k| k.normalized_at(None)),
                        Mode::Send(bus) => session
                            .track_id(bank + index)
                            .filter(|&track| !blocked(Target::Send(track, bus)))
                            .and_then(|track| {
                                crate::midi_monitor::surface::send_level(session, track, bus)
                            })
                            .map(|level| level / 2.0),
                    },
                    _ => None,
                }),
            };
            if let Some(position) = normalized {
                let value = (position.clamp(0.0, 1.0) * 16383.0).round() as u16;
                outputs.insert(
                    output,
                    if output.kind == Kind::PitchBend {
                        value
                    } else {
                        value >> 7
                    },
                );
            }
        }
        values.extend(outputs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1055_transport_lamps_require_a_single_safe_matching_address() {
        for on in [
            "F0 00 F7",
            "B0 78 01",
            "90 80 01",
            "B0 01 FF",
            "B0 01 7F B0 01 00",
            "B0 01 vv",
            "90 01 7F",
            "B0 02 7F",
            "B1 01 7F",
        ] {
            assert!(
                Lamp::read(&serde_json::json!({"on":on,"off":"B0 01 00"})).is_none(),
                "{on}"
            );
        }
        assert!(Lamp::read(&serde_json::json!({"on":"B0 01 01"})).is_none());
    }

    #[test]
    fn f1055_value_templates_reject_extra_bytes_and_channel_mode_messages() {
        assert_eq!(template("E1 LL hH").unwrap().kind, Kind::PitchBend);
        assert_eq!(template("90 7f vv").unwrap().number, 127);
        for bad in [
            "F0 12 vv",
            "B0 78 vv",
            "90 80 vv",
            "E0 ll",
            "B0 00 vv C0 02",
            "C0 01 vv",
        ] {
            assert_eq!(template(bad), None);
        }
    }
}
