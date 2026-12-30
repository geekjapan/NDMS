// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// External MIDI wire conventions follow Nota ea4778c2.

use super::{MidiEvent, MidiEventKind, RoutedEvent, wire_word, word};
use ndms_midi::{ExpressionDimension, PedalRoutes};
use std::collections::{BTreeMap, BTreeSet};

const LATCHES: [u8; 4] = [64, 65, 66, 67];

pub(super) struct WireState {
    channel: u8,
    pub(super) book: ReleaseBook,
    mpe: Option<MpeChannels>,
    pedals: [PedalRoutes; 4],
    pedal_holds: BTreeSet<(u8, u8, bool, i32)>,
    notes: BTreeMap<(i32, u8, u8, u64), u16>,
    detached: [u16; 128],
    configured: bool,
    pub(super) fan_in: bool,
}

impl WireState {
    pub(super) fn new(channel: u8, fan_in: bool) -> Self {
        Self {
            channel: channel.saturating_sub(1),
            book: ReleaseBook::default(),
            mpe: (channel == 0).then(MpeChannels::default),
            pedals: Default::default(),
            pedal_holds: BTreeSet::new(),
            notes: BTreeMap::new(),
            detached: [0; 128],
            configured: false,
            fan_in,
        }
    }

    pub(super) fn finish_reconnect(&mut self) {
        self.clear_input_state();
        self.configured = false;
    }

    pub(super) fn event(&mut self, routed: RoutedEvent, mut send: impl FnMut(u32) -> bool) -> bool {
        let RoutedEvent {
            event,
            source,
            replayed,
            addressed,
        } = routed;
        let event = MidiEvent {
            kind: event.kind.with_wire_controller(),
            ..event
        };
        // An action is no note or pedal of the player, so the books of their sources skip it.
        if let MidiEventKind::ArticulationAction { action, addressed } = event.kind {
            return if addressed {
                self.send_event(event, event.channel, &mut send)
            } else {
                let kind = action.as_midi();
                self.send_event(MidiEvent { kind, ..event }, self.channel, &mut send)
            };
        }
        let addressed = addressed || matches!(event.kind, MidiEventKind::AddressedPedal { .. });
        let channel = if addressed {
            event.channel
        } else {
            self.channel
        };
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0.0 => {
                let held = self
                    .notes
                    .entry((source, event.channel, pitch, note_id))
                    .or_default();
                if replayed && *held != 0 {
                    return true;
                }
                *held = held.saturating_add(1);
            }
            MidiEventKind::NoteOff { note_id, pitch, .. }
            | MidiEventKind::NoteOn { note_id, pitch, .. } => {
                let address = (source, event.channel, pitch, note_id);
                let Some(held) = self.notes.get_mut(&address) else {
                    // Keep a release addressed to an idle pitch on the wire without
                    // lifting a note that belongs to another input.
                    return note_id & (1 << 63) != 0
                        || self.detached[usize::from(pitch)] != 0
                        || self.notes.keys().any(|key| key.2 == pitch)
                        || self.send_event(event, channel, &mut send);
                };
                *held -= 1;
                if *held == 0 {
                    self.notes.remove(&address);
                }
                if self
                    .notes
                    .keys()
                    .any(|key| key.2 == pitch && (self.fan_in || key.0 != source))
                {
                    let debt = &mut self.detached[usize::from(pitch)];
                    *debt = debt.saturating_add(1);
                    return true;
                }
                return self.send_event(event, channel, &mut send)
                    && self.release_detached_pitch(pitch, event, &mut send);
            }
            MidiEventKind::ControlChange {
                controller: controller @ 64..=67,
                value,
            }
            | MidiEventKind::AddressedPedal {
                controller: controller @ 64..=67,
                value,
            } => {
                let owner = (channel, controller, addressed, source);
                if value >= 64 {
                    self.pedal_holds.insert(owner);
                } else {
                    self.pedal_holds.remove(&owner);
                    if self
                        .pedal_holds
                        .range(
                            (channel, controller, addressed, i32::MIN)
                                ..=(channel, controller, addressed, i32::MAX),
                        )
                        .next()
                        .is_some()
                    {
                        return true;
                    }
                }
                if !self.pedal(channel, controller, addressed, value) {
                    return true;
                }
            }
            _ => {}
        }
        self.send_event(event, channel, &mut send)
    }

    fn release_detached_pitch(
        &mut self,
        pitch: u8,
        event: MidiEvent,
        send: &mut impl FnMut(u32) -> bool,
    ) -> bool {
        let index = usize::from(pitch);
        if self.detached[index] == 0 || self.notes.keys().any(|key| key.2 == pitch) {
            return true;
        }
        // The receiver's ordinary Note Off closes only its own voice. Close the extra
        // voices owed by detached sources without cutting a survivor on this pitch.
        while self.detached[index] != 0 {
            if !self.send_event(event, self.channel, &mut *send) {
                return false;
            }
            self.detached[index] -= 1;
        }
        true
    }

    fn send_event(
        &mut self,
        event: MidiEvent,
        channel: u8,
        mut send: impl FnMut(u32) -> bool,
    ) -> bool {
        if let Some(mpe) = &mut self.mpe {
            if !self.configured {
                for (controller, value) in [(101, 0), (100, 6), (6, 15), (101, 127), (100, 127)] {
                    if !send(word(0xb0, controller, value)) {
                        return false;
                    }
                }
                self.configured = true;
            }
            let book = &mut self.book;
            let mut sent = true;
            mpe.submit(event, channel, |value| {
                sent = sent && send(value);
                if sent {
                    book.track_delivery(value);
                }
            });
            return sent;
        } else if let Some(value) = fixed_word(channel, event.kind) {
            if !send(value) {
                return false;
            }
            self.book.track_delivery(value);
        }
        true
    }

    fn pedal(&mut self, channel: u8, controller: u8, addressed: bool, value: u8) -> bool {
        // The route's fixed channel shares the default and addressed pedal alias.
        let combined = (channel + 16 - self.channel) & 15;
        let index = usize::from(controller - 64);
        self.pedals[index].apply(combined, addressed, value >= 64).1
            && (value < 64 || self.book.controls[usize::from(channel)][index] != value)
    }

    pub(super) fn disconnect_sources(
        &mut self,
        sources: &[i32],
        mut send: impl FnMut(u32) -> bool,
    ) -> bool {
        let mut ended_notes = [false; 128];
        self.notes.retain(|&(source, _, pitch, _), count| {
            let keep = sources.contains(&source);
            if !keep {
                let pitch = usize::from(pitch);
                ended_notes[pitch] = true;
                self.detached[pitch] = self.detached[pitch].saturating_add(*count);
            }
            keep
        });
        for (pitch, ended) in ended_notes.into_iter().enumerate() {
            let pitch = pitch as u8;
            if ended
                && !self.release_detached_pitch(
                    pitch,
                    MidiEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: MidiEventKind::NoteOff {
                            note_id: 0,
                            pitch,
                            velocity: 0,
                        },
                    },
                    &mut send,
                )
            {
                return false;
            }
        }
        let ended: Vec<_> = self
            .pedal_holds
            .iter()
            .copied()
            .filter(|&(_, _, _, source)| !sources.contains(&source))
            .collect();
        for (channel, controller, addressed, source) in ended {
            if !self.event(
                RoutedEvent {
                    event: MidiEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel,
                        kind: if addressed {
                            MidiEventKind::AddressedPedal {
                                controller,
                                value: 0,
                            }
                        } else {
                            MidiEventKind::ControlChange {
                                controller,
                                value: 0,
                            }
                        },
                    },
                    source,
                    replayed: false,
                    addressed,
                },
                &mut send,
            ) {
                return false;
            }
        }
        true
    }

    pub(super) fn release(&mut self, send: impl FnMut(u32) -> bool) -> bool {
        self.clear_input_state();
        self.book.release(send)
    }

    fn clear_input_state(&mut self) {
        self.pedals.fill(PedalRoutes::default());
        self.pedal_holds.clear();
        self.notes.clear();
        self.detached.fill(0);
        if let Some(mpe) = &mut self.mpe {
            mpe.notes.fill(Member::default());
            mpe.uses.fill(0);
        }
    }
}

/// MIDI messages actually delivered to a destination, independent of its current handle.
pub(super) struct ReleaseBook {
    held: [[u16; 128]; 16],
    controls: [[u8; 4]; 16],
    used: u16,
}

impl Default for ReleaseBook {
    fn default() -> Self {
        Self {
            held: [[0; 128]; 16],
            controls: [[0; 4]; 16],
            used: 0,
        }
    }
}

impl ReleaseBook {
    pub(super) fn merge(&mut self, incoming: Self) {
        self.used |= incoming.used;
        for (channel, notes) in incoming.held.into_iter().enumerate() {
            for (target, count) in self.held[channel].iter_mut().zip(notes) {
                *target = target.saturating_add(count);
            }
            for (target, value) in self.controls[channel]
                .iter_mut()
                .zip(incoming.controls[channel])
            {
                *target = (*target).max(value);
            }
        }
    }

    pub(super) fn has_pending_reset(&self) -> bool {
        self.used != 0
    }

    pub(super) fn held_channels(&self) -> u16 {
        (0..16).fold(0, |channels, ch| {
            let held = self.held[ch].iter().any(|&count| count != 0)
                || self.controls[ch].iter().any(|&value| value >= 64);
            channels | (u16::from(held) << ch)
        })
    }

    fn release(&mut self, mut send: impl FnMut(u32) -> bool) -> bool {
        for (channel, notes) in self.held.iter_mut().enumerate() {
            for (pitch, count) in notes.iter_mut().enumerate() {
                while *count != 0 {
                    if !send(word(0x80 | channel as u8, pitch as u8, 0)) {
                        return false;
                    }
                    *count -= 1;
                }
            }
            for (index, controller) in LATCHES.into_iter().enumerate() {
                if self.controls[channel][index] >= 64 {
                    if !send(word(0xb0 | channel as u8, controller, 0)) {
                        return false;
                    }
                    self.controls[channel][index] = 0;
                }
            }
        }
        true
    }
}

fn fixed_word(channel: u8, kind: MidiEventKind) -> Option<u32> {
    match kind {
        MidiEventKind::Expression {
            pitch,
            dimension: ExpressionDimension::Pressure,
            value,
            ..
        } => Some(word(
            0xa0 | channel,
            pitch,
            (value.clamp(0.0, 1.0) * 127.0).round() as u8,
        )),
        _ => wire_word(channel, kind),
    }
}

impl ReleaseBook {
    fn track_delivery(&mut self, value: u32) {
        let [_, status, first, second] = value.to_be_bytes();
        let channel = usize::from(status & 15);
        self.used |= 1 << channel;
        let note = &mut self.held[channel][usize::from(first)];
        match status & 0xf0 {
            0x90 if second != 0 => *note = note.saturating_add(1),
            0x80 | 0x90 => *note = note.saturating_sub(1),
            0xb0 if matches!(first, 120 | 123) => self.held[channel].fill(0),
            0xb0 if let Some(index) = LATCHES.iter().position(|&cc| cc == first) => {
                self.controls[channel][index] = second;
            }
            _ => {}
        }
    }
}

/// For one returning destination, release the owed messages before resetting its idle channels.
/// Keep unsent releases and resets in the books when the transport fails again.
pub(super) fn reconnect(
    books: &mut [&mut ReleaseBook],
    healthy: u16,
    mut send: impl FnMut(u32) -> bool,
) -> bool {
    let mut reset = 0;
    for book in &mut *books {
        if !book.release(&mut send) {
            return false;
        }
        reset |= book.used;
    }
    reset &= !healthy;
    for channel in 0..16 {
        let bit = 1 << channel;
        if reset & bit == 0 {
            continue;
        }
        if !send(word(0xb0 | channel, 64, 0)) || !send(word(0xb0 | channel, 123, 0)) {
            return false;
        }
        for book in &mut *books {
            book.used &= !bit;
        }
    }
    for book in books {
        book.used = 0;
    }
    true
}

#[derive(Clone, Copy, Default)]
struct Member {
    channel: u8,
    owners: u16,
    inputs: u16,
}

struct MpeChannels {
    notes: [Member; 128],
    lru: [u8; 15],
    uses: [u8; 16],
    dirty: u16,
}

impl Default for MpeChannels {
    fn default() -> Self {
        Self {
            notes: [Member::default(); 128],
            lru: std::array::from_fn(|index| index as u8 + 1),
            uses: [0; 16],
            dirty: 0,
        }
    }
}

impl MpeChannels {
    fn submit(&mut self, event: MidiEvent, channel: u8, mut send: impl FnMut(u32)) {
        let kind = match event.kind {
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
                pitch, velocity, ..
            } => {
                let velocity = ndms_midi::velocity_byte(velocity).max(1);
                let note = &mut self.notes[usize::from(pitch)];
                if note.channel == 0 {
                    let index = self
                        .lru
                        .iter()
                        .position(|&ch| self.uses[usize::from(ch)] == 0)
                        .unwrap_or(0);
                    let ch = self.lru[index];
                    if self.uses[usize::from(ch)] == 0 && self.dirty & (1 << ch) != 0 {
                        send(word(0xe0 | ch, 0, 64));
                        send(word(0xd0 | ch, 0, 0));
                        send(word(0xb0 | ch, 74, 64));
                        self.dirty &= !(1 << ch);
                    }
                    self.lru[index..].rotate_left(1);
                    send(word(0x90 | ch, pitch, velocity));
                    note.channel = ch;
                    self.uses[usize::from(ch)] += 1;
                } else {
                    send(word(0x90 | note.channel, pitch, velocity));
                }
                note.owners = note.owners.saturating_add(1);
                note.inputs |= 1 << event.channel;
            }
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => {
                let note = &mut self.notes[usize::from(pitch)];
                if note.owners > 0 {
                    send(word(0x80 | note.channel, pitch, velocity));
                    note.owners -= 1;
                    if note.owners == 0 {
                        self.uses[usize::from(note.channel)] -= 1;
                        *note = Member::default();
                    }
                }
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                let ch = self.notes[usize::from(pitch)].channel;
                if ch != 0 {
                    self.dirty |= 1 << ch;
                    let unit = (value.clamp(0.0, 1.0) * 127.0).round() as u8;
                    // Two f32 roundings, as in Nota's bend14. A fused multiply-add can land one step away.
                    let bend = (((value / 48.0).clamp(-1.0, 1.0) + 1.0) * 8191.5).round() as u16;
                    send(match dimension {
                        ExpressionDimension::Pitch => {
                            word(0xe0 | ch, bend as u8 & 127, (bend >> 7) as u8)
                        }
                        ExpressionDimension::Pressure => word(0xd0 | ch, unit, 0),
                        ExpressionDimension::Timbre => word(0xb0 | ch, 74, unit),
                    });
                }
            }
            MidiEventKind::PitchBend { .. } | MidiEventKind::ChannelPressure { .. }
                if event.channel != 0 =>
            {
                let members = self
                    .notes
                    .iter()
                    .filter(|note| note.inputs & (1 << event.channel) != 0)
                    .fold(0u16, |mask, note| mask | (1 << note.channel));
                for ch in 1..16 {
                    if members & (1 << ch) != 0 {
                        self.dirty |= 1 << ch;
                        send(wire_word(ch, event.kind).unwrap());
                    }
                }
                if members == 0 {
                    send(wire_word(channel, event.kind).unwrap());
                }
            }
            _ => {
                if let Some(value) = wire_word(channel, event.kind) {
                    send(value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_bend_leaves_on_the_same_14_bit_step_as_nota() {
        // Expected words are bend14 from Nota's ExternalMidi.cpp, which rounds after `v + 1`.
        for (semitones, value) in [
            (-48.0, 0),
            (-24.0, 4096),
            (-0.029_300_451_f32, 8187),
            (-0.017_580_27, 8188),
            (0.0, 8192),
            (24.0, 12287),
            (48.0, 16383),
        ] {
            let mut channels = MpeChannels::default();
            let mut sent = Vec::new();
            for kind in [
                MidiEventKind::NoteOn {
                    note_id: 1,
                    pitch: 60,
                    velocity: 1.0,
                },
                MidiEventKind::Expression {
                    note_id: 1,
                    pitch: 60,
                    dimension: ExpressionDimension::Pitch,
                    value: semitones,
                },
            ] {
                let event = MidiEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind,
                };
                channels.submit(event, 0, |value| sent.push(value));
            }
            let bend = word(0xe1, (value & 127) as u8, (value >> 7) as u8);
            assert_eq!(sent.last(), Some(&bend), "{semitones}");
        }
    }

    #[test]
    fn reconnect_resets_each_idle_channel_once_and_leaves_healthy_channels_alone() {
        let mut first = ReleaseBook::default();
        let mut second = ReleaseBook::default();
        let mut healthy = ReleaseBook::default();
        first.track_delivery(word(0x91, 60, 100));
        second.track_delivery(word(0x91, 62, 100));
        second.track_delivery(word(0x94, 64, 100));
        healthy.track_delivery(word(0xb4, 66, 127));
        let mut sent = Vec::new();
        assert!(reconnect(
            &mut [&mut first, &mut second],
            healthy.held_channels(),
            |value| {
                sent.push(value);
                true
            }
        ));
        assert_eq!(
            sent,
            [
                word(0x81, 60, 0),
                word(0x81, 62, 0),
                word(0x84, 64, 0),
                word(0xb1, 64, 0),
                word(0xb1, 123, 0),
            ]
        );
        assert_eq!(healthy.held_channels(), 1 << 4);
    }

    #[test]
    fn reconnect_retries_only_unsent_note_releases_and_unfinished_channel_resets() {
        let mut book = ReleaseBook::default();
        book.track_delivery(word(0x91, 60, 100));
        book.track_delivery(word(0x94, 64, 100));
        let mut sent = Vec::new();
        assert!(!reconnect(&mut [&mut book], 0, |value| {
            if value == word(0xb4, 64, 0) {
                return false;
            }
            sent.push(value);
            true
        }));
        assert_eq!(
            sent,
            [
                word(0x81, 60, 0),
                word(0x84, 64, 0),
                word(0xb1, 64, 0),
                word(0xb1, 123, 0),
            ]
        );
        sent.clear();
        assert!(reconnect(&mut [&mut book], 0, |value| {
            sent.push(value);
            true
        }));
        assert_eq!(sent, [word(0xb4, 64, 0), word(0xb4, 123, 0)]);
    }
}
