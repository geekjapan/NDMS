// SPDX-License-Identifier: AGPL-3.0-only
// MIDI wire behavior follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_engine::{ExpressionDimension, ExternalMidiEvent, MidiEventKind, PedalRoutes};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Zone {
    configured: bool,
    dirty: u16,
}

impl Zone {
    /// Set up the lower zone before the first message to it (ExternalMidi.cpp:153, 243-258).
    fn configure(&mut self, send: &mut impl FnMut(u32) -> bool) -> bool {
        if !self.configured {
            for (cc, value) in [(101, 0), (100, 6), (6, 15), (101, 127), (100, 127)] {
                if !send(word(0xb0, cc, value)) {
                    return false;
                }
            }
            self.configured = true;
        }
        true
    }
}

pub(super) struct Voices {
    pub(super) fixed: Option<u8>,
    /// Open presses with the channel that they left on.
    notes: BTreeMap<(u64, u8), (u16, u8)>,
    held: [[u16; 128]; 16],
    pedals: [u8; 16],
    pedal_routes: [PedalRoutes; 2],
    // Overlapping strikes of a pitch share one member until its last release.
    member: [u8; 128],
    strikes: [u16; 128],
    uses: [u8; 16],
    sustained: u16,
    lru: [u8; 15],
}

impl Voices {
    pub(super) fn new(channel: u8) -> Self {
        Self {
            fixed: channel.checked_sub(1),
            notes: BTreeMap::new(),
            held: [[0; 128]; 16],
            pedals: [0; 16],
            pedal_routes: Default::default(),
            member: [0; 128],
            strikes: [0; 128],
            uses: [0; 16],
            sustained: 0,
            lru: std::array::from_fn(|i| i as u8 + 1),
        }
    }

    pub(super) fn members(&self) -> u16 {
        self.uses
            .iter()
            .enumerate()
            .fold(self.sustained, |mask, (channel, &uses)| {
                mask | (u16::from(uses != 0) << channel)
            })
    }

    pub(super) fn deliver(
        &mut self,
        event: ExternalMidiEvent,
        occupied: u16,
        zone: &mut Zone,
        send: &mut impl FnMut(u32) -> bool,
    ) -> bool {
        use MidiEventKind::*;
        let (kind, action) = match event.kind.with_wire_controller() {
            ArticulationAction { action, addressed } => (action.as_midi(), Some(addressed)),
            kind => (kind, None),
        };
        // An action goes to the channel that its map names, past the members of an MPE zone.
        let named = (action == Some(true)).then_some(event.channel & 15);
        let fixed = named.or(self.fixed);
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
        let master = fixed.unwrap_or(0);
        let (status, ch, a, b) = match kind {
            AllNotesOff => return self.release(send),
            NoteOn {
                note_id,
                pitch,
                velocity,
            } if pitch < 128 && velocity > 0.0 => {
                let member = self.member[usize::from(pitch)];
                let channel = if let Some(channel) = fixed {
                    channel
                } else if member != 0 {
                    member
                } else {
                    let busy = occupied | self.members();
                    // If every member is in use, share the oldest one on this route.
                    let Some(index) = self
                        .lru
                        .iter()
                        .position(|&ch| busy & (1 << ch) == 0)
                        .or_else(|| self.lru.iter().position(|&ch| occupied & (1 << ch) == 0))
                    else {
                        return true;
                    };
                    if !zone.configure(send) {
                        return false;
                    }
                    let channel = self.lru[index];
                    self.lru[index..].rotate_left(1);
                    if busy & (1 << channel) == 0 && zone.dirty & (1 << channel) != 0 {
                        if !send(word(0xe0 | channel, 0, 64))
                            || !send(word(0xd0 | channel, 0, 0))
                            || !send(word(0xb0 | channel, 74, 64))
                        {
                            return false;
                        }
                        zone.dirty &= !(1 << channel);
                    }
                    self.member[usize::from(pitch)] = channel;
                    self.uses[usize::from(channel)] += 1;
                    channel
                };
                let (count, _) = self.notes.entry((note_id, pitch)).or_insert((0, channel));
                *count = count.saturating_add(1);
                if fixed.is_none() {
                    let strikes = &mut self.strikes[usize::from(pitch)];
                    *strikes = strikes.saturating_add(1);
                }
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
                let Some((count, _)) = self.notes.get_mut(&(note_id, pitch)) else {
                    return true;
                };
                *count -= 1;
                if *count == 0 {
                    self.notes.remove(&(note_id, pitch));
                }
                let ch = fixed.unwrap_or(self.member[usize::from(pitch)]);
                (0x80, ch, pitch, velocity)
            }
            ControlChange { controller, value } | AddressedPedal { controller, value } => {
                // A pedal that an articulation moves is not one that the player holds.
                if action.is_none()
                    && matches!(controller, 64 | 66)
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
                if self.fixed.is_some() {
                    return dimension != ExpressionDimension::Pressure
                        || send(word(0xa0 | master, pitch, pressure));
                }
                if !self.notes.contains_key(&(note_id, pitch)) {
                    return true;
                }
                let ch = self.member[usize::from(pitch)];
                zone.dirty |= 1 << ch;
                match dimension {
                    ExpressionDimension::Pressure => (0xd0, ch, pressure, 0),
                    ExpressionDimension::Timbre => (0xb0, ch, 74, pressure),
                    ExpressionDimension::Pitch => {
                        let bend = (((value / 48.0).clamp(-1.0, 1.0) + 1.0) * 8191.5)
                            .round()
                            .clamp(0.0, 16383.0) as u16;
                        (0xe0, ch, bend as u8 & 127, (bend >> 7) as u8)
                    }
                }
            }
            _ => return true,
        };
        if self.fixed.is_none() && !zone.configure(send) || !send(word(status | ch, a, b)) {
            return false;
        }
        let ch = usize::from(ch);
        match status {
            0x90 => self.held[ch][usize::from(a)] = self.held[ch][usize::from(a)].saturating_add(1),
            0x80 => {
                self.held[ch][usize::from(a)] = self.held[ch][usize::from(a)].saturating_sub(1);
                if fixed.is_none() {
                    let strikes = &mut self.strikes[usize::from(a)];
                    *strikes = strikes.saturating_sub(1);
                    if *strikes == 0 {
                        self.member[usize::from(a)] = 0;
                        self.uses[ch] -= 1;
                        if self.pedals[0] & 3 != 0 {
                            self.sustained |= 1 << ch;
                        }
                    }
                }
            }
            0xb0 => {
                if let Some(bit) = [64, 66, 67].iter().position(|cc| *cc == a) {
                    self.pedals[ch] = (self.pedals[ch] & !(1 << bit)) | (u8::from(b >= 64) << bit);
                    if ch == 0 && self.pedals[0] & 3 == 0 {
                        self.sustained = 0;
                    }
                } else if matches!(a, 120 | 123) {
                    // A channel-mode message on the MPE master also releases its members.
                    if self.fixed.is_none() && ch == 0 {
                        return self.release(send);
                    }
                    self.held[ch].fill(0);
                    if self.fixed.is_some() {
                        self.notes.retain(|_, (_, at)| usize::from(*at) != ch);
                    }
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
        self.member.fill(0);
        self.strikes.fill(0);
        self.uses.fill(0);
        self.sustained = 0;
        self.notes.clear();
        self.pedal_routes.fill(PedalRoutes::default());
        true
    }
}

pub(super) fn word(status: u8, first: u8, second: u8) -> u32 {
    0x2000_0000 | u32::from(status) << 16 | u32::from(first & 127) << 8 | u32::from(second & 127)
}
