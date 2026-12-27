// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/devices/CustomMidiEffectDsp.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;
use crate::format::{Image, Role};
use crate::verify::MAX_BLOCK_COST;
use crate::vm::{self, Machine, Signal};
use ndms_midi::{MidiEvent, MidiEventKind};

const MAX_QUEUED: usize = 512;
const MAX_SOUNDING: usize = 512;
const MAX_PER_INPUT: usize = 16;

#[derive(Clone, Copy)]
struct Scheduled {
    frame: u64,
    order: u64,
    event: MidiEvent,
}

#[derive(Clone, Copy)]
struct Release {
    input: MidiEvent,
    output: MidiEvent,
    delay: i64,
}

pub(crate) struct Midi {
    pending: Vec<Scheduled>,
    sounding: Vec<MidiEvent>,
    staged_sounding: Vec<MidiEvent>,
    staged_output: Vec<MidiEvent>,
    auto_release: Vec<Release>,
    order: u64,
    next_frame: Option<u64>,
    reset: bool,
}

impl Midi {
    pub(crate) fn new() -> Self {
        Self {
            pending: Vec::with_capacity(MAX_QUEUED),
            sounding: Vec::with_capacity(MAX_SOUNDING),
            staged_sounding: Vec::with_capacity(MAX_SOUNDING),
            staged_output: Vec::with_capacity(MAX_QUEUED),
            auto_release: Vec::with_capacity(MAX_QUEUED),
            order: 0,
            next_frame: None,
            reset: false,
        }
    }

    pub(crate) fn request_reset(&mut self) {
        self.reset = true;
    }

    pub(crate) fn release(&mut self, mut emit: impl FnMut(MidiEvent)) {
        self.pending.clear();
        self.auto_release.clear();
        self.reset = false;
        self.next_frame = None;
        for event in self.sounding.drain(..) {
            emit(note_off(event, 0, 0));
        }
    }

    fn queue(&mut self, frame: u64, event: MidiEvent) -> Result<(), Error> {
        if self.pending.len() == MAX_QUEUED {
            return Err(Error::Limit("queued MIDI events"));
        }
        self.pending.push(Scheduled {
            frame,
            order: self.order,
            event,
        });
        self.order = self.order.wrapping_add(1);
        Ok(())
    }

    fn queue_record(
        &mut self,
        start: u64,
        input: Option<MidiEvent>,
        automatic: bool,
        record: [f64; 6],
    ) -> Result<(), Error> {
        if record[..5].iter().any(|value| !value.is_finite()) {
            return Err(Error::Fault("non-finite MIDI event"));
        }
        let pitch = record[1].round();
        if !(0.0..=127.0).contains(&pitch) {
            return Ok(());
        }
        let frame = start.saturating_add(record[4].clamp(0.0, 1e9).round() as u64);
        let [track, role, channel, note_id] = input.map_or([0; 4], |event| {
            [
                event.track as u64,
                u64::from(event.role),
                u64::from(event.channel),
                note_id(event).unwrap_or(0),
            ]
        });
        let velocity = record[2].clamp(0.0, 1.0) as f32;
        let on = record[0] != 0.0;
        let kind = if on {
            MidiEventKind::NoteOn {
                note_id,
                pitch: pitch as u8,
                velocity: velocity.max(1.0 / 127.0),
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch: pitch as u8,
                velocity: ndms_midi::velocity_byte(velocity),
            }
        };
        let event = MidiEvent {
            frame_offset: 0,
            track: track as usize,
            role: role as u16,
            channel: channel as u8,
            kind,
        };
        if automatic
            && on
            && let Some(input) = input
        {
            self.remember(start, frame, input, event)?;
        }
        self.queue(frame, event)
    }

    fn remember(
        &mut self,
        start: u64,
        frame: u64,
        input: MidiEvent,
        output: MidiEvent,
    ) -> Result<(), Error> {
        if self.auto_release.len() == MAX_QUEUED
            || self
                .auto_release
                .iter()
                .filter(|release| same_note(release.input, input))
                .count()
                >= MAX_PER_INPUT
        {
            return Err(Error::Limit("automatic MIDI note releases"));
        }
        let anchor = start.saturating_add(u64::from(input.frame_offset));
        let delay = if frame >= anchor {
            (frame - anchor) as i64
        } else {
            -((anchor - frame) as i64)
        };
        self.auto_release.push(Release {
            input,
            output,
            delay,
        });
        Ok(())
    }

    fn note(&mut self, runner: &mut Run<'_>, event: MidiEvent) -> Result<(), Error> {
        let MidiEvent {
            frame_offset,
            channel,
            kind,
            ..
        } = event;
        let (pitch, velocity, on) = match kind {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => (pitch, velocity, velocity > 0.0),
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => (
                pitch,
                ndms_midi::normalized_velocity(velocity.min(127)),
                false,
            ),
            MidiEventKind::AllNotesOff => {
                let frame = runner.start.saturating_add(u64::from(frame_offset));
                self.pending.retain(|queued| queued.frame < frame);
                self.auto_release.clear();
                return self.queue(frame, event);
            }
            _ => return self.queue(runner.start.saturating_add(u64::from(frame_offset)), event),
        };
        if pitch > 127 {
            return Err(Error::Format("MIDI pitch"));
        }
        let automatic = runner.image.entry(Role::OnNoteOff).is_none();
        let role = if on { Role::OnNote } else { Role::OnNoteOff };
        if runner.image.entry(role).is_some() {
            runner.signal.event = [
                f64::from(on),
                f64::from(pitch),
                f64::from(velocity.min(1.0)),
                f64::from(channel) + 1.0,
                f64::from(frame_offset),
                note_id(event).unwrap_or(0) as f64,
                0.0,
                0.0,
            ];
            runner.signal.globals[2] = runner.beat + runner.step * f64::from(frame_offset);
            self.run_entry(runner, role, Some(event), automatic)?;
        } else if on {
            let frame = runner.start.saturating_add(u64::from(frame_offset));
            if automatic {
                self.remember(runner.start, frame, event, event)?;
            }
            self.queue(frame, event)?;
        } else {
            let frame = runner.start.saturating_add(u64::from(frame_offset));
            let mut index = 0;
            while index < self.auto_release.len() {
                if same_note(self.auto_release[index].input, event) {
                    let release = self.auto_release.remove(index);
                    let when = frame.saturating_add_signed(release.delay).max(runner.start);
                    self.queue(
                        when,
                        note_off(
                            release.output,
                            frame_offset,
                            ndms_midi::velocity_byte(velocity),
                        ),
                    )?;
                } else {
                    index += 1;
                }
            }
        }
        Ok(())
    }

    fn run_entry(
        &mut self,
        runner: &mut Run<'_>,
        role: Role,
        input: Option<MidiEvent>,
        automatic: bool,
    ) -> Result<(), Error> {
        if let Some(entry) = runner.image.entry(role) {
            let mut result = Ok(());
            vm::run(
                runner.machine,
                runner.image,
                entry,
                &mut runner.signal,
                None,
                &mut runner.budget,
                |record| {
                    if result.is_ok() {
                        result = self.queue_record(runner.start, input, automatic, record);
                    }
                },
            )?;
            result?;
        }
        Ok(())
    }

    pub(crate) fn process(
        &mut self,
        machine: &mut Machine,
        image: &Image,
        initialised: &mut bool,
        timing: Timing,
        input: &[MidiEvent],
        mut emit: impl FnMut(MidiEvent),
    ) -> Result<(), Error> {
        let Timing {
            globals,
            step,
            start,
        } = timing;
        if self.reset || self.next_frame.is_some_and(|expected| expected != start) {
            self.release(&mut emit);
        }
        let frames = globals[4] as u64;
        let end = start.saturating_add(frames);
        self.next_frame = Some(end);
        machine.snap_smoothing();
        let beat = globals[2];
        let mut runner = Run {
            machine,
            image,
            start,
            step,
            beat,
            budget: MAX_BLOCK_COST,
            signal: Signal {
                globals,
                ..Default::default()
            },
        };
        if !*initialised {
            self.run_entry(&mut runner, Role::Init, None, false)?;
            *initialised = true;
        }
        runner.signal.event[6] = beat;
        runner.signal.event[7] = beat + step * frames as f64;
        self.run_entry(&mut runner, Role::OnTick, None, false)?;
        for &event in input {
            self.note(&mut runner, event)?;
        }
        self.pending
            .sort_unstable_by_key(|scheduled| (scheduled.frame, scheduled.order));
        let count = self
            .pending
            .partition_point(|scheduled| scheduled.frame < end);
        if count == 0 {
            return Ok(());
        }
        self.staged_sounding.clear();
        self.staged_sounding.extend_from_slice(&self.sounding);
        self.staged_output.clear();
        for scheduled in &self.pending[..count] {
            let mut event = scheduled.event;
            event.frame_offset = scheduled.frame.saturating_sub(start) as u32;
            match event.kind {
                MidiEventKind::NoteOn { .. } => {
                    if self.staged_sounding.len() == MAX_SOUNDING {
                        return Err(Error::Limit("sounding MIDI notes"));
                    }
                    self.staged_sounding.push(event);
                }
                MidiEventKind::NoteOff { velocity, .. } => {
                    let exact = self
                        .staged_sounding
                        .iter()
                        .position(|note| same_note(*note, event));
                    let fallback = || {
                        self.staged_sounding
                            .iter()
                            .position(|note| pitch(*note) == pitch(event))
                    };
                    if let Some(i) = exact.or_else(fallback) {
                        let known = self.staged_sounding.remove(i);
                        event = note_off(known, event.frame_offset, velocity);
                    } else {
                        continue;
                    }
                }
                MidiEventKind::AllNotesOff => self.staged_sounding.clear(),
                _ => {}
            }
            self.staged_output.push(event);
        }
        std::mem::swap(&mut self.sounding, &mut self.staged_sounding);
        for event in self.staged_output.drain(..) {
            emit(event);
        }
        self.pending.drain(..count);
        Ok(())
    }
}

pub(crate) struct Timing {
    pub(crate) globals: [f64; 5],
    pub(crate) step: f64,
    pub(crate) start: u64,
}

struct Run<'a> {
    machine: &'a mut Machine,
    image: &'a Image,
    start: u64,
    beat: f64,
    step: f64,
    budget: usize,
    signal: Signal<'a>,
}

fn note_off(note: MidiEvent, frame_offset: u32, velocity: u8) -> MidiEvent {
    let kind = MidiEventKind::NoteOff {
        note_id: note_id(note).unwrap_or(0),
        pitch: pitch(note).unwrap_or(0),
        velocity,
    };
    MidiEvent {
        frame_offset,
        kind,
        ..note
    }
}

fn same_note(a: MidiEvent, b: MidiEvent) -> bool {
    (a.track, a.role, a.channel, note_id(a), pitch(a))
        == (b.track, b.role, b.channel, note_id(b), pitch(b))
}

fn note_id(event: MidiEvent) -> Option<u64> {
    match event.kind {
        MidiEventKind::NoteOn { note_id, .. } | MidiEventKind::NoteOff { note_id, .. } => {
            Some(note_id)
        }
        _ => None,
    }
}

fn pitch(event: MidiEvent) -> Option<u8> {
    match event.kind {
        MidiEventKind::NoteOn { pitch, .. } | MidiEventKind::NoteOff { pitch, .. } => Some(pitch),
        _ => None,
    }
}
