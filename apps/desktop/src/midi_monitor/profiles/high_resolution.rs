// SPDX-License-Identifier: AGPL-3.0-only
// Controller decoding adapted from Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::midi_monitor::mapping::{Control, Kind, Signal};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(in crate::midi_monitor) enum Address {
    Plain(Control),
    Cc14 { channel: u8, number: u8 },
    Nrpn { channel: u8, parameter: u16 },
}

impl From<Control> for Address {
    fn from(control: Control) -> Self {
        Self::Plain(control)
    }
}

const NRPN_CONTROLS: [u8; 6] = [6, 38, 96, 97, 98, 99];

impl Address {
    pub(super) fn fields(self) -> (&'static str, u8, u16) {
        match self {
            Self::Plain(control) => (
                if control.kind == Kind::Cc {
                    "cc"
                } else {
                    "note"
                },
                control.channel,
                u16::from(control.number),
            ),
            Self::Cc14 { channel, number } => ("cc14", channel, u16::from(number)),
            Self::Nrpn { channel, parameter } => ("nrpn", channel, parameter),
        }
    }

    pub(in crate::midi_monitor) fn key(self) -> String {
        let (message, channel, number) = self.fields();
        format!("{message}:{}:{number}", channel + 1)
    }

    pub(in crate::midi_monitor) fn label(self) -> String {
        match self {
            Self::Plain(control) => control.label(),
            Self::Cc14 { channel, number } => format!("14-bit CC {number} · Ch {}", channel + 1),
            Self::Nrpn { channel, parameter } => format!("NRPN {parameter} · Ch {}", channel + 1),
        }
    }

    pub(super) fn carries(self, control: Control) -> bool {
        if control.kind != Kind::Cc {
            return false;
        }
        match self {
            Self::Plain(_) => false,
            Self::Cc14 { channel, number } => {
                control.channel == channel
                    && (control.number == number || control.number == number + 32)
            }
            Self::Nrpn { channel, .. } => control.channel == channel && nrpn_packet(control.number),
        }
    }

    pub(super) fn has_claimed_component(self, claimed: impl Fn(Control) -> bool) -> bool {
        let check = |channel, number| {
            claimed(Control {
                kind: Kind::Cc,
                channel,
                number,
            })
        };
        match self {
            Self::Plain(_) => false,
            Self::Cc14 { channel, number } => [number, number + 32]
                .into_iter()
                .any(|number| check(channel, number)),
            Self::Nrpn { channel, .. } => NRPN_CONTROLS
                .into_iter()
                .any(|number| check(channel, number)),
        }
    }

    pub(super) fn conflicts(self, other: Self) -> bool {
        self == other
            || match (self, other) {
                (Self::Plain(control), extended) | (extended, Self::Plain(control)) => {
                    extended.carries(control)
                }
                (Self::Cc14 { channel, number: 6 }, Self::Nrpn { channel: other, .. })
                | (Self::Nrpn { channel: other, .. }, Self::Cc14 { channel, number: 6 }) => {
                    channel == other
                }
                _ => false,
            }
    }
}

pub(super) fn nrpn_packet(number: u8) -> bool {
    NRPN_CONTROLS.contains(&number) || matches!(number, 100 | 101)
}

fn combine(msb: u8, lsb: u8) -> u16 {
    (u16::from(msb) << 7) | u16::from(lsb)
}

fn position(msb: u8, lsb: u8) -> f64 {
    f64::from(combine(msb, lsb)) / 16383.0
}

#[derive(Default)]
pub(super) struct Nrpn {
    msb: Option<u8>,
    lsb: Option<u8>,
    data: Option<u8>,
    selected: bool,
}

impl Nrpn {
    pub(super) fn parameter(&self) -> Option<u16> {
        self.selected.then_some(combine(self.msb?, self.lsb?))
    }

    pub(super) fn select(&mut self, number: u8, value: u8) -> bool {
        match number {
            98 => self.lsb = Some(value),
            99 => self.msb = Some(value),
            100 | 101 => (),
            _ => return false,
        }
        self.selected = matches!(number, 98 | 99);
        self.data = None;
        true
    }
}

pub(super) enum Value {
    Absolute(f64),
    Relative(i16),
}

#[derive(Default)]
struct Cc14 {
    msb: Option<u8>,
    lsb: Option<u8>,
}

#[derive(Default)]
pub(super) struct Decoder {
    cc14: BTreeMap<Address, Cc14>,
    nrpn: BTreeMap<u8, Nrpn>,
    held: BTreeSet<Address>,
    positions: BTreeMap<Address, i16>,
}

impl Decoder {
    pub(super) fn discard(&mut self, control: Control, claims: impl Iterator<Item = Address>) {
        self.positions.remove(&Address::Plain(control));
        for address in claims.filter(|address| address.carries(control)) {
            match address {
                Address::Cc14 { .. } => {
                    self.cc14.remove(&address);
                }
                Address::Nrpn { channel, .. } => {
                    self.nrpn.remove(&channel);
                }
                Address::Plain(_) => (),
            }
            self.positions.remove(&address);
            self.held.remove(&address);
        }
    }

    pub(super) fn movement(&mut self, address: Address, value: f64) -> i16 {
        let position = (value * 127.0).round() as i16;
        position - self.positions.insert(address, position).unwrap_or(position)
    }

    pub(super) fn rising_edge(&mut self, address: Address, pressed: bool) -> bool {
        if pressed {
            self.held.insert(address)
        } else {
            self.held.remove(&address);
            false
        }
    }

    pub(super) fn decode(
        &mut self,
        signal: Signal,
        has_address: impl Fn(Address) -> bool,
        has_nrpn: impl FnOnce(u8) -> bool,
    ) -> Option<(Address, Value)> {
        let Control {
            kind: Kind::Cc,
            channel,
            number,
        } = signal.control
        else {
            return None;
        };
        let value = signal.feedback_value();
        if nrpn_packet(number) && has_nrpn(channel) {
            if matches!(number, 98..=101) {
                self.nrpn.entry(channel).or_default().select(number, value);
                return None;
            }
            if let Some(state) = self.nrpn.get_mut(&channel) {
                let address = Address::Nrpn {
                    channel,
                    parameter: state.parameter()?,
                };
                if !has_address(address) {
                    return None;
                }
                let movement = match number {
                    6 => {
                        state.data = Some(value);
                        Value::Absolute(position(value, 0))
                    }
                    38 => Value::Absolute(position(state.data?, value)),
                    96 => Value::Relative(i16::from(value.max(1))),
                    97 => Value::Relative(-i16::from(value.max(1))),
                    _ => return None,
                };
                return Some((address, movement));
            }
        }
        let address = Address::Cc14 {
            channel,
            number: number % 32,
        };
        if number >= 64 || !has_address(address) {
            return None;
        }
        let state = self.cc14.entry(address).or_default();
        let value = if number >= 32 {
            state.lsb = Some(value);
            position(state.msb?, value)
        } else {
            state.msb = Some(value);
            state.lsb.map_or(signal.value, |lsb| position(value, lsb))
        };
        Some((address, Value::Absolute(value)))
    }
}
