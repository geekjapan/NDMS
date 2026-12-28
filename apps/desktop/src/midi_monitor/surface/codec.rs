// SPDX-License-Identifier: AGPL-3.0-only
// Protocol behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_io::MidiEvent;

use super::{ProfileAction, Protocol};
use crate::midi_monitor::mapping::{Control, Kind, Signal};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) enum StripButton {
    Arm,
    Solo,
    Mute,
    Select,
    Center,
    Touch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) enum Button {
    Strip(usize, StripButton),
    Bank(isize),
    Channel(i8),
    Transport(ProfileAction),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::midi_monitor) enum Input {
    Fader(usize, u16),
    Knob(usize, i16),
    Button(Button, bool),
    Jog(i16),
    Alive,
}

#[derive(Default)]
pub(super) struct Decoder {
    zone: Option<u8>,
    coarse: [Option<u8>; 8],
}

impl Decoder {
    pub(super) fn decode(&mut self, protocol: Protocol, event: MidiEvent) -> Option<Input> {
        let [word] = event.words() else { return None };
        let [header, status, a, b] = word.to_be_bytes();
        if header >> 4 != 2 || a >= 128 || b >= 128 {
            return None;
        }
        match protocol {
            Protocol::Mcu => mcu(status, a, b),
            Protocol::Hui => self.hui(status, a, b),
        }
    }

    pub(super) fn mapped_signal(
        &self,
        protocol: Protocol,
        event: MidiEvent,
        input: Option<Input>,
    ) -> Option<Signal> {
        if let Some(Input::Fader(strip, value)) = input {
            return Some(Signal {
                control: Control {
                    kind: Kind::PitchBend,
                    channel: strip as u8,
                    number: 0,
                },
                value: f64::from(value) / 16_383.0,
            });
        }
        let raw = Signal::decode(event)?;
        if protocol != Protocol::Hui || raw.control.kind != Kind::Cc || raw.control.channel != 0 {
            if matches!(
                input,
                Some(Input::Button(Button::Strip(_, StripButton::Touch), _))
            ) {
                return None;
            }
            return Some(raw);
        }
        match raw.control.number {
            // Learn consumes one complete fader motion or zone switch, not its framing.
            0..=7 | 0x20..=0x27 | 0x0f => None,
            0x2f => {
                let zone = self.zone.filter(|zone| *zone < 16)?;
                let value = raw.feedback_value();
                if matches!(
                    input,
                    Some(Input::Button(Button::Strip(_, StripButton::Touch), _))
                ) {
                    return None;
                }
                Some(Signal {
                    control: Control {
                        kind: Kind::HuiSwitch,
                        channel: zone,
                        number: value & 0x0f,
                    },
                    value: if value & 0x40 == 0 { 0.0 } else { 1.0 },
                })
            }
            _ => Some(raw),
        }
    }

    pub(super) fn discard_coarse(&mut self, control: u8) {
        if let Some(coarse) = self.coarse.get_mut(usize::from(control)) {
            *coarse = None;
        }
    }

    pub(super) fn discard_faders(&mut self) {
        self.coarse.fill(None);
    }

    fn hui(&mut self, status: u8, a: u8, b: u8) -> Option<Input> {
        if [status, a, b] == HUI_PONG {
            return Some(Input::Alive);
        }
        if status != 0xb0 {
            return None;
        }
        match a {
            0x0f => self.zone = Some(b),
            0x2f => {
                let zone = self.zone?;
                let port = b & 0x0f;
                let button = match (zone, port) {
                    (0..=7, 0) => Button::Strip(zone.into(), StripButton::Touch),
                    (0..=7, 1) => Button::Strip(zone.into(), StripButton::Select),
                    (0..=7, 2) => Button::Strip(zone.into(), StripButton::Mute),
                    (0..=7, 3) => Button::Strip(zone.into(), StripButton::Solo),
                    (0..=7, 7) => Button::Strip(zone.into(), StripButton::Arm),
                    (0x0a, 0) => Button::Channel(-1),
                    (0x0a, 1) => Button::Bank(-8),
                    (0x0a, 2) => Button::Channel(1),
                    (0x0a, 3) => Button::Bank(8),
                    (0x0e, 1) => Button::Transport(ProfileAction::Bar(-1)),
                    (0x0e, 2) => Button::Transport(ProfileAction::Bar(1)),
                    (0x0e, 3) => Button::Transport(ProfileAction::Stop),
                    (0x0e, 4) => Button::Transport(ProfileAction::Play),
                    (0x0e, 5) => Button::Transport(ProfileAction::Record),
                    (0x0f, 3) => Button::Transport(ProfileAction::Loop),
                    _ => return None,
                };
                return Some(Input::Button(button, b & 0x40 != 0));
            }
            0..=7 => self.coarse[usize::from(a)] = Some(b),
            0x20..=0x27 => {
                let strip = usize::from(a - 0x20);
                let coarse = self.coarse[strip]?;
                return Some(Input::Fader(strip, fader_value(b, coarse)));
            }
            0x40..=0x47 => return Some(Input::Knob(usize::from(a - 0x40), hui_steps(b))),
            0x0d => return Some(Input::Jog(hui_steps(b))),
            _ => {}
        }
        None
    }
}

const HUI_PONG: [u8; 3] = [0x90, 0, 0x7f];
pub(super) const HUI_PING: [u8; 3] = [0x90, 0, 0];
pub(super) const MCU_QUERY: [u8; 7] = [0xf0, 0, 0, 0x66, 0x14, 0, 0xf7];

fn fader_value(low: u8, high: u8) -> u16 {
    u16::from(low) | (u16::from(high) << 7)
}

fn mcu_steps(value: u8) -> i16 {
    let count = i16::from(value & 0x3f);
    if value & 0x40 == 0 { count } else { -count }
}

fn hui_steps(value: u8) -> i16 {
    let count = i16::from(value & 0x3f);
    if value & 0x40 == 0 { -count } else { count }
}

fn mcu(status: u8, a: u8, b: u8) -> Option<Input> {
    let strip = usize::from(a % 8);
    let button = match (status, a) {
        (0xe0..=0xe8, _) => {
            return Some(Input::Fader(usize::from(status - 0xe0), fader_value(a, b)));
        }
        (0xb0, 16..=23) => return Some(Input::Knob(strip, mcu_steps(b))),
        (0xb0, 60) => return Some(Input::Jog(mcu_steps(b))),
        (0x80 | 0x90, 0..=7) => Button::Strip(strip, StripButton::Arm),
        (0x80 | 0x90, 8..=15) => Button::Strip(strip, StripButton::Solo),
        (0x80 | 0x90, 16..=23) => Button::Strip(strip, StripButton::Mute),
        (0x80 | 0x90, 24..=31) => Button::Strip(strip, StripButton::Select),
        (0x80 | 0x90, 32..=39) => Button::Strip(strip, StripButton::Center),
        (0x80 | 0x90, 46) => Button::Bank(-8),
        (0x80 | 0x90, 47) => Button::Bank(8),
        (0x80 | 0x90, 48) => Button::Channel(-1),
        (0x80 | 0x90, 49) => Button::Channel(1),
        (0x80 | 0x90, 86) => Button::Transport(ProfileAction::Loop),
        (0x80 | 0x90, 91) => Button::Transport(ProfileAction::Bar(-1)),
        (0x80 | 0x90, 92) => Button::Transport(ProfileAction::Bar(1)),
        (0x80 | 0x90, 93) => Button::Transport(ProfileAction::Stop),
        (0x80 | 0x90, 94) => Button::Transport(ProfileAction::Play),
        (0x80 | 0x90, 95) => Button::Transport(ProfileAction::Record),
        (0x80 | 0x90, 104..=112) => Button::Strip(usize::from(a - 104), StripButton::Touch),
        _ => return None,
    };
    Some(Input::Button(button, status == 0x90 && b != 0))
}

pub(super) fn text(value: &str, dest: &mut [u8]) {
    dest.fill(b' ');
    for (byte, character) in dest.iter_mut().zip(value.chars()) {
        *byte = if (' '..='~').contains(&character) {
            character as u8
        } else {
            b'?'
        };
    }
}

impl Protocol {
    pub(super) fn fader(self, strip: u8, value: u16, send: &mut impl FnMut(&[u8])) {
        let low = (value & 0x7f) as u8;
        let high = (value >> 7) as u8;
        match self {
            Self::Mcu => send(&[0xe0 + strip, low, high]),
            Self::Hui if strip < 8 => {
                send(&[0xb0, strip, high]);
                send(&[0xb0, 0x20 + strip, low]);
            }
            Self::Hui => {}
        }
    }

    pub(super) fn ring(self, strip: u8, value: u8, send: &mut impl FnMut(&[u8])) {
        let base = if self == Self::Mcu { 0x30 } else { 0x10 };
        send(&[0xb0, base + strip, value]);
    }

    pub(super) fn strip_led(self, strip: u8, led: usize, on: bool, send: &mut impl FnMut(&[u8])) {
        match self {
            Self::Mcu => send(&[0x90, strip + [0, 8, 16, 24][led], if on { 127 } else { 0 }]),
            Self::Hui => hui_led(strip, [7, 3, 2, 1][led], on, send),
        }
    }

    pub(super) fn transport_led(self, led: usize, on: bool, send: &mut impl FnMut(&[u8])) {
        match self {
            Self::Mcu => send(&[0x90, [94, 93, 95, 86][led], if on { 127 } else { 0 }]),
            Self::Hui => {
                let (zone, port) = [(0x0e, 4), (0x0e, 3), (0x0e, 5), (0x0f, 3)][led];
                hui_led(zone, port, on, send);
            }
        }
    }

    pub(super) fn name(self, strip: u8, name: &str, send: &mut impl FnMut(&[u8])) {
        match self {
            Self::Mcu => {
                let mut buffer = [b' '; 7];
                text(name, &mut buffer[..6]);
                scribble(strip * 7, &buffer, send);
            }
            Self::Hui => {
                let mut message = [0xf0, 0, 0, 0x66, 0x05, 0, 0x10, strip, 0, 0, 0, 0, 0xf7];
                text(name, &mut message[8..12]);
                send(&message);
            }
        }
    }

    pub(super) fn meter(self, strip: u8, level: u8, send: &mut impl FnMut(&[u8])) {
        match self {
            Self::Mcu => send(&[0xd0, (strip << 4) | level]),
            Self::Hui => {
                send(&[0xa0, strip, level]);
                send(&[0xa0, strip, 0x10 | level]);
            }
        }
    }
}

pub(super) fn scribble(offset: u8, text: &[u8], send: &mut impl FnMut(&[u8])) {
    let mut message = [0xf7; 64];
    message[..7].copy_from_slice(&[0xf0, 0, 0, 0x66, 0x14, 0x12, offset]);
    message[7..7 + text.len()].copy_from_slice(text);
    send(&message[..8 + text.len()]);
}

fn hui_led(zone: u8, port: u8, on: bool, send: &mut impl FnMut(&[u8])) {
    send(&[0xb0, 0x0c, zone]);
    send(&[0xb0, 0x2c, port | (u8::from(on) << 6)]);
}
