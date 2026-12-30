// SPDX-License-Identifier: AGPL-3.0-only

// Hosted expression follows Nota ea4778c2, PluginInstrument.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::VecDeque;

use ndms_midi::{
    BendRoute, ExpressionDimension, MidiEvent, MidiEventKind, MidiTimeline, PedalRoutes,
    velocity_byte,
};
use ndms_plugins::{MidiEvent as Message, wire::MAX_MIDI_EVENTS};

const MAX_KEYS: usize = 512;
const MAX_DEFERRED_RELEASES: usize = MAX_KEYS + 256;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    id: u64,
    channel: u8,
    pitch: u8,
    articulation: bool,
}

#[derive(Clone, Copy)]
struct Held {
    key: Key,
    output: u8,
}

#[derive(Clone, Copy)]
struct Voice {
    pressed: Option<Key>,
    route: BendRoute,
    pressure: bool,
    slide: bool,
}

pub(super) struct MidiBlock {
    keys: [Option<Held>; MAX_KEYS],
    voices: [Option<Voice>; 16],
    releasing: [bool; MAX_KEYS],
    messages: [Message; MAX_MIDI_EVENTS],
    len: usize,
    pedals: [PedalRoutes; 2],
    mirrored_sustain: u16,
    deferred: VecDeque<Message>,
    suppressed: Vec<Key>,
    dropped: bool,
}

impl MidiBlock {
    pub(super) fn new() -> Self {
        Self {
            keys: [None; MAX_KEYS],
            voices: [None; 16],
            releasing: [false; MAX_KEYS],
            messages: [Message::default(); MAX_MIDI_EVENTS],
            len: 0,
            pedals: [PedalRoutes::default(); 2],
            mirrored_sustain: 0,
            deferred: VecDeque::with_capacity(MAX_DEFERRED_RELEASES),
            suppressed: Vec::with_capacity(MAX_KEYS),
            dropped: false,
        }
    }

    pub(super) fn messages(&self) -> &[Message] {
        &self.messages[..self.len]
    }

    pub(super) fn incomplete(&self) -> bool {
        self.dropped || !self.deferred.is_empty()
    }

    pub(super) fn take_dropped(&mut self) -> bool {
        std::mem::take(&mut self.dropped)
    }

    pub(super) fn finish(&mut self) {
        self.len = 0;
        // A release that could not fit gets offset zero and first claim on the next packet.
        while self.len < MAX_MIDI_EVENTS {
            let Some(message) = self.deferred.pop_front() else {
                break;
            };
            self.complete_release(message);
        }
    }

    pub(super) fn reset(&mut self) {
        self.len = 0;
        self.keys.fill(None);
        self.voices.fill(None);
        self.releasing.fill(false);
        self.pedals.fill(PedalRoutes::default());
        self.mirrored_sustain = 0;
        self.deferred.clear();
        self.suppressed.clear();
        self.dropped = false;
    }

    pub(super) fn push(
        &mut self,
        event: &MidiEvent,
        offset: usize,
        timeline: Option<&MidiTimeline>,
    ) -> bool {
        let channel = event.channel;
        if channel >= 16 || offset >= ndms_plugins::BLOCK_FRAMES {
            return false;
        }
        let (kind, articulation) = match event.kind.with_wire_controller() {
            MidiEventKind::ArticulationAction { action, .. } => (action.as_midi(), true),
            MidiEventKind::AddressedPedal { controller, value } => {
                if !matches!(controller, 64 | 66) {
                    return false;
                }
                return self.pedal(channel, controller, value, true, offset);
            }
            kind => (kind, false),
        };
        let route = |id| {
            timeline
                .filter(|_| !articulation)
                .and_then(|t| t.bend_route(id))
        };
        let kind = match kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } => MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
            kind => kind,
        };
        match kind {
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            } => self.press(
                Key {
                    id,
                    channel,
                    pitch,
                    articulation,
                },
                route(id),
                velocity_byte(velocity).max(1),
                offset,
            ),
            MidiEventKind::NoteOff {
                note_id: id,
                pitch,
                velocity,
            } => {
                let key = Key {
                    id,
                    channel,
                    pitch,
                    articulation,
                };
                if let Some(index) = self
                    .keys
                    .iter()
                    .position(|active| active.is_some_and(|held| held.key == key))
                {
                    self.release_key(velocity, index, offset)
                } else if let Some(index) = self
                    .suppressed
                    .iter()
                    .position(|candidate| *candidate == key)
                {
                    self.suppressed.swap_remove(index);
                    true
                } else if articulation {
                    self.release(message(offset, [0x80 | channel, pitch, velocity], None))
                } else {
                    true
                }
            }
            MidiEventKind::ControlChange { controller, value } => {
                if !articulation && matches!(controller, 64 | 66) {
                    self.pedal(channel, controller, value, false, offset)
                } else if matches!(controller, 120 | 123) {
                    self.release(message(offset, [0xb0 | channel, controller, value], None))
                } else {
                    self.optional(message(offset, [0xb0 | channel, controller, value], None))
                }
            }
            MidiEventKind::PolyPressure { pitch, value } => {
                self.optional(message(offset, [0xa0 | channel, pitch, value], None))
            }
            MidiEventKind::ChannelPressure { value } => {
                self.optional(message(offset, [0xd0 | channel, value, 0], None))
            }
            MidiEventKind::PitchBend { value } if value < 16_384 => self.optional(message(
                offset,
                [0xe0 | channel, (value & 127) as u8, (value >> 7) as u8],
                None,
            )),
            MidiEventKind::ProgramChange { program } => {
                self.optional(message(offset, [0xc0 | channel, program, 0], None))
            }
            MidiEventKind::AllNotesOff => {
                for index in 0..self.keys.len() {
                    if self.keys[index].is_some_and(|held| held.key.channel == channel)
                        && !self.release_key(0, index, offset)
                    {
                        return false;
                    }
                }
                self.release(message(offset, [0xb0 | channel, 123, 0], None))
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } if value.is_finite() => {
                if let Some(route) = route(note_id) {
                    self.expression(note_id, route, dimension, value, offset)
                } else if dimension == ExpressionDimension::Pressure {
                    self.optional(message(
                        offset,
                        [0xa0 | channel, pitch, velocity_byte(value)],
                        None,
                    ))
                } else {
                    true
                }
            }
            MidiEventKind::Articulation { .. }
            | MidiEventKind::ArticulationAction { .. }
            | MidiEventKind::Expression { .. } => true,
            MidiEventKind::Controller { .. }
            | MidiEventKind::PitchBend { .. }
            | MidiEventKind::AddressedPedal { .. } => false,
        }
    }

    fn pedal(
        &mut self,
        channel: u8,
        controller: u8,
        value: u8,
        addressed: bool,
        offset: usize,
    ) -> bool {
        let down = value >= 64;
        let event = message(offset, [0xb0 | channel, controller, value], None);
        if !event.is_valid() {
            return false;
        }
        if down && self.len == MAX_MIDI_EVENTS {
            self.dropped = true;
            return true;
        }
        if !self.pedals[usize::from(controller == 66)]
            .apply(channel, addressed, down)
            .1
        {
            return true;
        }
        if down {
            return self.optional(event);
        }
        if controller != 64 {
            return self.release(event);
        }
        if self.mirrored_sustain & (1 << channel) != 0 {
            return true;
        }
        if !self.release(event) {
            return false;
        }
        let master = self.pedals[0].held(0);
        for member in 0..16 {
            if self.pedals[0].held(member) {
                continue;
            }
            if channel == 0
                && self.mirrored_sustain & (1 << member) != 0
                && !self.release(message(offset, [0xb0 | member, 64, 0], None))
            {
                return false;
            }
            if !master
                && self.voices[member as usize].is_some_and(|voice| voice.pressed.is_none())
                && !self.release_route(member, offset)
            {
                return false;
            }
        }
        if channel == 0 {
            self.mirrored_sustain = 0;
        }
        true
    }

    fn press(&mut self, key: Key, route: Option<BendRoute>, velocity: u8, offset: usize) -> bool {
        let existing = self
            .keys
            .iter()
            .position(|active| active.is_some_and(|held| held.key == key));
        let retrigger = existing.is_some() && !key.articulation;
        let free = existing.or_else(|| self.keys.iter().position(Option::is_none));
        let Some(index) = free.filter(|index| {
            !self.releasing[*index] && self.len + 1 + usize::from(retrigger) <= MAX_MIDI_EVENTS
        }) else {
            self.dropped = true;
            if existing.is_none() && key.articulation && !self.suppressed.contains(&key) {
                if self.suppressed.len() == self.suppressed.capacity() {
                    return false;
                }
                self.suppressed.push(key);
            }
            return true;
        };
        if retrigger && !self.release_key(0, index, offset) {
            return false;
        }
        if let Some(channel) = route.and_then(|route| route.channel().checked_sub(1))
            && self.voices[channel as usize].is_some_and(|voice| {
                voice.pressed.is_none() && voice.route.channel() == channel + 1
            })
            && !self.release_route(channel, offset)
        {
            return false;
        }
        if self.len == MAX_MIDI_EVENTS {
            self.dropped = true;
            return true;
        }
        let output = match route {
            Some(route) => self.assign(key, route),
            None => key.channel,
        };
        let on = message(
            offset,
            [0x90 | output, key.pitch, velocity],
            Some(index as i32),
        );
        if !on.is_valid() {
            return false;
        }
        if let Some(index) = self
            .suppressed
            .iter()
            .position(|candidate| *candidate == key)
        {
            self.suppressed.swap_remove(index);
        }
        self.keys[index] = Some(Held { key, output });
        self.append(on);
        true
    }

    fn assign(&mut self, key: Key, route: BendRoute) -> u8 {
        let member = match route.channel() {
            0 => (1..16).find(|&i| self.voices[i].is_none()),
            fixed => Some(usize::from(fixed - 1)).filter(|&i| self.voices[i].is_none()),
        };
        let Some(index) = member else {
            return 0;
        };
        self.voices[index] = Some(Voice {
            pressed: Some(key),
            route,
            pressure: false,
            slide: false,
        });
        index as u8
    }

    fn expression(
        &mut self,
        id: u64,
        route: BendRoute,
        dimension: ExpressionDimension,
        value: f32,
        offset: usize,
    ) -> bool {
        for index in 0..self.voices.len() {
            let Some(mut voice) =
                self.voices[index].filter(|voice| voice.pressed.is_some_and(|key| key.id == id))
            else {
                continue;
            };
            let channel = index as u8;
            if voice.route.controller() != route.controller()
                && let Some(reset) = bend(channel, voice.route, 0.0, offset)
                && !self.release(reset)
            {
                return false;
            }
            voice.route = voice.route.with_bend_target(route);
            let event = match dimension {
                ExpressionDimension::Pitch => bend(channel, route, value, offset),
                ExpressionDimension::Pressure => {
                    voice.pressure = true;
                    Some(message(
                        offset,
                        [0xd0 | channel, velocity_byte(value), 0],
                        None,
                    ))
                }
                ExpressionDimension::Timbre if route.controller() != Some(74) => {
                    voice.slide = true;
                    Some(message(
                        offset,
                        [0xb0 | channel, 74, velocity_byte(value)],
                        None,
                    ))
                }
                ExpressionDimension::Timbre => None,
            };
            self.voices[index] = Some(voice);
            if let Some(event) = event
                && !self.optional(event)
            {
                return false;
            }
        }
        true
    }

    fn release_key(&mut self, velocity: u8, index: usize, offset: usize) -> bool {
        if self.releasing[index] {
            return true;
        }
        let Held { key, output } = self.keys[index].expect("active MIDI key");
        let voice = self.voices[output as usize]
            .as_mut()
            .filter(|voice| voice.pressed == Some(key));
        let mut reset = false;
        if let Some(voice) = voice {
            let master = self.pedals[0].held(0);
            let local = self.pedals[0].held(output);
            if master || local {
                voice.pressed = None;
                if output != 0 && voice.route.channel() != 0 && master {
                    let bit = 1 << output;
                    if !local
                        && self.mirrored_sustain & bit == 0
                        && !self.release(message(offset, [0xb0 | output, 64, 127], None))
                    {
                        return false;
                    }
                    self.mirrored_sustain |= bit;
                }
            } else {
                reset = true;
            }
        }
        self.release(message(
            offset,
            [0x80 | output, key.pitch, velocity],
            Some(index as i32),
        )) && (!reset || self.release_route(output, offset))
    }

    fn release_route(&mut self, channel: u8, offset: usize) -> bool {
        let Some(voice) = self.voices[channel as usize].take() else {
            return true;
        };
        bend(channel, voice.route, 0.0, offset).is_none_or(|event| self.release(event))
            && (!voice.pressure || self.release(message(offset, [0xd0 | channel, 0, 0], None)))
            && (!voice.slide || self.release(message(offset, [0xb0 | channel, 74, 64], None)))
    }

    fn release(&mut self, mut event: Message) -> bool {
        if !event.is_valid() {
            return false;
        }
        if self.len < MAX_MIDI_EVENTS {
            self.complete_release(event);
        } else {
            if self.deferred.len() == self.deferred.capacity() {
                return false;
            }
            if let Some(index) = event.note_id {
                self.releasing[index as usize] = true;
            }
            event.frame_offset = 0;
            self.deferred.push_back(event);
        }
        true
    }

    fn complete_release(&mut self, event: Message) {
        if let Some(index) = event.note_id {
            self.keys[index as usize] = None;
            self.releasing[index as usize] = false;
        }
        self.append(event);
    }

    fn optional(&mut self, event: Message) -> bool {
        if !event.is_valid() {
            return false;
        }
        if self.len < MAX_MIDI_EVENTS {
            self.append(event);
        } else {
            self.dropped = true;
        }
        true
    }

    fn append(&mut self, event: Message) {
        self.messages[self.len] = event;
        self.len += 1;
    }
}

fn bend(channel: u8, route: BendRoute, semitones: f32, offset: usize) -> Option<Message> {
    let wheel = (semitones / f32::from(route.range())).clamp(-1.0, 1.0);
    let data = match route.controller() {
        None => {
            let value = ((wheel + 1.0) * 8191.5).round() as u16;
            [0xe0 | channel, (value & 127) as u8, (value >> 7) as u8]
        }
        Some(6 | 38 | 64..=69 | 96..=101) => return None,
        Some(cc) => [0xb0 | channel, cc, velocity_byte((wheel + 1.0) * 0.5)],
    };
    Some(message(offset, data, None))
}

fn message(offset: usize, data: [u8; 3], note_id: Option<i32>) -> Message {
    Message {
        frame_offset: offset as u32,
        data,
        note_id,
    }
}

#[cfg(test)]
mod tests;
