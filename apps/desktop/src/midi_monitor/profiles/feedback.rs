// SPDX-License-Identifier: AGPL-3.0-only
// Value feedback adapted from Nota ControllerService and ControlFeedback.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_session::{ProjectSession, TrackId};
use serde_json::Value;

use super::{Address, Mode, Role, Runtime};
use crate::midi_monitor::mapping::{Control, Kind, Parameter, current};
use crate::midi_monitor::surface::DeviceKnob;

/// Motors and rings belong to physical addresses, including after swapping roles.
#[derive(Clone, Default)]
pub(super) struct Hardware {
    pub motorised: BTreeSet<Address>,
    outputs: BTreeMap<Address, Control>,
}

impl Hardware {
    pub fn read(&mut self, address: Address, entry: &Value) -> Result<(), &'static str> {
        if entry["motorised"] == true {
            self.motorised.insert(address);
        }
        if let Some(feedback) = entry.get("feedback") {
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
    let (kind, number) = match status >> 4 {
        0xE if first.eq_ignore_ascii_case("ll") && second.eq_ignore_ascii_case("hh") => {
            (Kind::PitchBend, 0)
        }
        0xB | 9 if second.eq_ignore_ascii_case("vv") || second.eq_ignore_ascii_case("hh") => {
            let n = u8::from_str_radix(first, 16).ok()?;
            match status >> 4 {
                0xB if n < 120 => (Kind::Cc, n),
                9 if n < 128 => (Kind::Note, n),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(Control {
        kind,
        channel: status & 15,
        number,
    })
}

impl Runtime {
    pub(in crate::midi_monitor) fn value_feedback(
        &self,
        session: &ProjectSession,
        knobs: &[DeviceKnob],
        claimed: impl Fn(Control) -> bool,
        target_learned: impl Fn(TrackId, Parameter) -> bool,
        values: &mut BTreeMap<Control, u16>,
    ) {
        let Some(profile) = &self.active else { return };
        if profile.hardware.outputs.is_empty() {
            return;
        }
        let bank = self.bank_origin(session);
        let track_value = |index, parameter| {
            let track = session.track_id(bank + index)?;
            if target_learned(track, parameter) {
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
                _ => match decl.role {
                    Role::MasterFader => Some(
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
                            .and_then(|track| {
                                crate::midi_monitor::surface::send_level(session, track, bus)
                            })
                            .map(|level| level / 2.0),
                    },
                    _ => None,
                },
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
