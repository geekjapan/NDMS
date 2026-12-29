// SPDX-License-Identifier: AGPL-3.0-only
// MIDI wire behavior follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_engine::{ExpressionDimension, ExternalMidiEvent, MidiEventKind, PedalRoutes};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Member {
    note: u64,
    released: bool,
}

pub(super) struct Voices {
    pub(super) fixed: Option<u8>,
    notes: BTreeMap<(u64, u8), u8>,
    held: [[u8; 128]; 16],
    pedals: [u8; 16],
    pedal_routes: [PedalRoutes; 2],
    mpe: [Option<Member>; 16],
}

impl Voices {
    pub(super) fn new(channel: u8) -> Self {
        Self {
            fixed: channel.checked_sub(1),
            notes: BTreeMap::new(),
            held: [[0; 128]; 16],
            pedals: [0; 16],
            pedal_routes: Default::default(),
            mpe: [None; 16],
        }
    }

    pub(super) fn members(&self) -> u16 {
        self.mpe
            .iter()
            .enumerate()
            .fold(0, |mask, (channel, member)| {
                mask | (u16::from(member.is_some()) << channel)
            })
    }

    pub(super) fn deliver(
        &mut self,
        event: ExternalMidiEvent,
        occupied: u16,
        configured: &mut bool,
        send: &mut impl FnMut(u32) -> bool,
    ) -> bool {
        use MidiEventKind::*;
        let kind = match event.kind {
            ArticulationAction(action) => action.as_midi(),
            kind => kind,
        };
        let kind = match kind {
            NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } => NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
            kind => kind,
        };
        let master = self.fixed.unwrap_or(0);
        let note_channel = |note| {
            self.mpe.iter().position(|member| {
                member.is_some_and(|member| member.note == note && !member.released)
            })
        };
        let (status, ch, a, b) = match kind {
            AllNotesOff => return self.release(send),
            NoteOn {
                note_id,
                pitch,
                velocity,
            } if pitch < 128 && velocity > 0.0 => {
                let channel = if let Some(channel) = self.fixed {
                    let count = self.notes.entry((note_id, pitch)).or_default();
                    *count = count.saturating_add(1);
                    channel
                } else {
                    let available = !(occupied | self.members());
                    if available == 0 {
                        return true;
                    }
                    if !*configured {
                        for (cc, value) in [(101, 0), (100, 6), (6, 15), (101, 127), (100, 127)] {
                            if !send(word(0xb0, cc, value)) {
                                return false;
                            }
                        }
                        *configured = true;
                    }
                    let channel = available.trailing_zeros() as u8;
                    if !send(word(0xe0 | channel, 0, 64))
                        || !send(word(0xd0 | channel, 0, 0))
                        || !send(word(0xb0 | channel, 74, 64))
                    {
                        return false;
                    }
                    self.mpe[usize::from(channel)] = Some(Member {
                        note: note_id,
                        released: false,
                    });
                    channel
                };
                (
                    0x90,
                    channel,
                    pitch,
                    (velocity * 127.0).round().clamp(1.0, 127.0) as u8,
                )
            }
            NoteOff {
                note_id,
                pitch,
                velocity,
            } if pitch < 128 => {
                if self.fixed.is_some() {
                    let Some(count) = self.notes.get_mut(&(note_id, pitch)) else {
                        return true;
                    };
                    *count -= 1;
                    if *count == 0 {
                        self.notes.remove(&(note_id, pitch));
                    }
                }
                let ch = match self
                    .fixed
                    .or_else(|| note_channel(note_id).map(|ch| ch as u8))
                {
                    Some(ch) => ch,
                    None => return true,
                };
                (0x80, ch, pitch, velocity)
            }
            ControlChange { controller, value } | AddressedPedal { controller, value } => {
                if matches!(controller, 64 | 66)
                    && !self.pedal_routes[usize::from(controller == 66)]
                        .apply(
                            event.channel,
                            matches!(kind, AddressedPedal { .. }),
                            value >= 64,
                        )
                        .0
                {
                    return true;
                }
                (0xb0, master, controller, value)
            }
            PitchBend { value } => (0xe0, master, value as u8 & 127, (value >> 7) as u8 & 127),
            ChannelPressure { value } => (0xd0, master, value, 0),
            PolyPressure { pitch, value } => (0xa0, master, pitch, value),
            ProgramChange { program } => (0xc0, master, program, 0),
            Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                let pressure = (value.clamp(0.0, 1.0) * 127.0).round() as u8;
                let Some(ch) = note_channel(note_id).map(|ch| ch as u8) else {
                    return dimension != ExpressionDimension::Pressure
                        || send(word(0xa0 | master, pitch, pressure));
                };
                match dimension {
                    ExpressionDimension::Pressure => (0xd0, ch, pressure, 0),
                    ExpressionDimension::Timbre => (0xb0, ch, 74, pressure),
                    ExpressionDimension::Pitch => {
                        let bend = (8192.0 + (value / 48.0).clamp(-1.0, 1.0) * 8192.0)
                            .round()
                            .clamp(0.0, 16383.0) as u16;
                        (0xe0, ch, bend as u8 & 127, (bend >> 7) as u8)
                    }
                }
            }
            _ => return true,
        };
        if !send(word(status | ch, a, b)) {
            return false;
        }
        let ch = usize::from(ch);
        match status {
            0x90 => self.held[ch][usize::from(a)] = self.held[ch][usize::from(a)].saturating_add(1),
            0x80 => {
                self.held[ch][usize::from(a)] = self.held[ch][usize::from(a)].saturating_sub(1);
                if self.pedals[0] & 3 != 0 {
                    if let Some(member) = &mut self.mpe[ch] {
                        member.released = true;
                    }
                } else {
                    self.mpe[ch] = None;
                }
            }
            0xb0 => {
                if let Some(bit) = [64, 66, 67].iter().position(|cc| *cc == a) {
                    self.pedals[ch] = (self.pedals[ch] & !(1 << bit)) | (u8::from(b >= 64) << bit);
                    if ch == 0 && self.pedals[0] & 3 == 0 {
                        for member in &mut self.mpe {
                            if member.is_some_and(|member| member.released) {
                                *member = None;
                            }
                        }
                    }
                } else if matches!(a, 120 | 123) {
                    // A channel-mode message on the MPE master also releases its members.
                    if self.fixed.is_none() {
                        return self.release(send);
                    }
                    self.held[ch].fill(0);
                    self.notes.clear();
                }
            }
            _ => {}
        }
        true
    }

    pub(super) fn release(&mut self, send: &mut impl FnMut(u32) -> bool) -> bool {
        for (channel, held) in self.held.iter_mut().enumerate() {
            for (pitch, count) in held.iter_mut().enumerate() {
                while *count > 0 {
                    if !send(word(0x80 | channel as u8, pitch as u8, 0)) {
                        return false;
                    }
                    *count -= 1;
                }
            }
            for (bit, controller) in [64, 66, 67].into_iter().enumerate() {
                if self.pedals[channel] & (1 << bit) != 0 {
                    if !send(word(0xb0 | channel as u8, controller, 0)) {
                        return false;
                    }
                    self.pedals[channel] &= !(1 << bit);
                }
            }
        }
        self.mpe.fill(None);
        self.notes.clear();
        self.pedal_routes.fill(PedalRoutes::default());
        true
    }
}

pub(super) fn word(status: u8, first: u8, second: u8) -> u32 {
    0x2000_0000 | u32::from(status) << 16 | u32::from(first & 127) << 8 | u32::from(second & 127)
}
