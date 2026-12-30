// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/devices/CustomMidiEffectDsp.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;
use crate::MAX_MIDI_NOTES_PER_BLOCK;
use crate::format::{Image, Role};
use crate::instance::MAX_EVENTS_PER_BLOCK;
use crate::verify::MAX_BLOCK_COST;
use crate::vm::{self, Machine, Signal};
use ndms_midi::{MidiEvent, MidiEventKind};

/// Notes that wait for a later block.
const MAX_QUEUED: usize = 512;
/// Notes that this device has started and not yet ended.
const MAX_SOUNDING: usize = 512;
/// Notes that one input note may start when it also ends them.
const MAX_PER_INPUT: usize = 16;
const MAX_RELEASES: usize = MAX_QUEUED + MAX_SOUNDING;

#[derive(Clone, Copy)]
struct Scheduled {
    frame: u64,
    order: u64,
    event: MidiEvent,
    pitch_only_release: bool,
}

#[derive(Clone, Copy)]
struct Release {
    press: u64,
    input: MidiEvent,
    output: MidiEvent,
    delay: i64,
}

/// A note that does not fit is dropped alone, and its release with it. The device keeps
/// playing the others (CustomMidiEffectDsp.cpp:47-72, 193-225).
pub(crate) struct Midi {
    /// Waiting for a later block.
    pending: Vec<Scheduled>,
    /// This block in the order in which the events were sent.
    block: Vec<Scheduled>,
    block_notes: usize,
    note_limit: usize,
    /// The first frame of the next block.
    end: u64,
    sounding: Vec<MidiEvent>,
    /// `sounding` after the events that `block` holds so far.
    staged_sounding: Vec<MidiEvent>,
    /// Notes that were taken and then had no room. Their note-offs end nothing.
    orphans: Vec<MidiEvent>,
    /// Note-ons minus note-offs per pitch, sounding or waiting.
    sent: [u16; 128],
    auto_release: Vec<Release>,
    press: u64,
    order: u64,
    next_frame: Option<u64>,
    reset: bool,
    passing_through: bool,
}

impl Midi {
    pub(crate) fn new() -> Self {
        Self {
            pending: Vec::with_capacity(MAX_QUEUED),
            block: Vec::with_capacity(MAX_EVENTS_PER_BLOCK + MAX_MIDI_NOTES_PER_BLOCK),
            block_notes: 0,
            note_limit: MAX_MIDI_NOTES_PER_BLOCK,
            end: 0,
            sounding: Vec::with_capacity(MAX_SOUNDING),
            staged_sounding: Vec::with_capacity(MAX_SOUNDING),
            orphans: Vec::with_capacity(MAX_SOUNDING),
            sent: [0; 128],
            auto_release: Vec::with_capacity(MAX_RELEASES),
            press: 0,
            order: 0,
            next_frame: None,
            reset: false,
            passing_through: false,
        }
    }

    /// The transport went back to `start` without a break: what is queued keeps its distance.
    pub(crate) fn continue_at(&mut self, start: u64) {
        if let Some(expected) = self.next_frame.replace(start) {
            for scheduled in &mut self.pending {
                scheduled.frame = start.saturating_add(scheduled.frame.saturating_sub(expected));
            }
        }
    }

    pub(crate) fn request_reset(&mut self) {
        self.reset = true;
    }

    pub(crate) fn release(&mut self, mut emit: impl FnMut(MidiEvent)) {
        self.pending.clear();
        self.block.clear();
        self.auto_release.clear();
        self.orphans.clear();
        self.sent.fill(0);
        self.reset = false;
        self.next_frame = None;
        for event in self.sounding.drain(..) {
            emit(note_off(event, 0, 0));
        }
    }

    /// End the notes that another program or no program at all left sounding here.
    pub(crate) fn end_first(&mut self, notes: &mut Vec<MidiEvent>) {
        self.sounding.clear();
        let room = notes.len().min(MAX_SOUNDING);
        self.sounding.extend(notes.drain(..).take(room));
        self.reset = true;
    }

    pub(crate) fn sounding(&mut self) -> &mut Vec<MidiEvent> {
        &mut self.sounding
    }

    fn begin_block(
        &mut self,
        start: u64,
        frames: u64,
        passing_through: bool,
        emit: &mut impl FnMut(MidiEvent),
    ) {
        self.block_notes = 0;
        if self.reset
            || self.passing_through != passing_through
            || self.next_frame.is_some_and(|expected| expected != start)
        {
            self.block_notes = self.sounding.len();
            self.release(emit);
        }
        self.passing_through = passing_through;
        self.end = start.saturating_add(frames);
        self.next_frame = Some(self.end);
    }

    pub(crate) fn pass_through(
        &mut self,
        start: u64,
        frames: usize,
        input: &[MidiEvent],
        track_panic: bool,
        mut emit: impl FnMut(MidiEvent),
    ) {
        self.begin_block(start, frames as u64, true, &mut emit);
        for &event in input {
            track_output(
                (&mut self.sounding, &mut self.orphans),
                event,
                false,
                track_panic,
                &mut emit,
            );
        }
    }

    /// Take what is due in this block out of the waiting notes.
    fn take_due(&mut self) {
        let mut kept = 0;
        for index in 0..self.pending.len() {
            let scheduled = self.pending[index];
            if scheduled.frame >= self.end {
                self.pending[kept] = scheduled;
                kept += 1;
            } else if !self.deliver(scheduled) && is_on(scheduled.event) {
                orphan(&mut self.orphans, scheduled.event);
            }
        }
        self.pending.truncate(kept);
    }

    fn schedule(&mut self, frame: u64, event: MidiEvent, pitch_only_release: bool) -> Scheduled {
        let order = self.order;
        self.order = order.wrapping_add(1);
        Scheduled {
            frame,
            order,
            event,
            pitch_only_release,
        }
    }

    /// Add a note to this block. There is always room to end every sounding note.
    fn deliver(&mut self, scheduled: Scheduled) -> bool {
        let sounding = &mut self.staged_sounding;
        let used = self.block_notes + sounding.len();
        if is_on(scheduled.event) {
            if sounding.len() == MAX_SOUNDING || used + 2 > self.note_limit {
                return false;
            }
            sounding.push(scheduled.event);
        } else {
            let ended = find(sounding, scheduled.event, scheduled.pitch_only_release);
            if used + usize::from(ended.is_none()) > self.note_limit {
                return false;
            }
            if let Some(index) = ended {
                sounding.remove(index);
            }
        }
        self.block.push(scheduled);
        self.block_notes += 1;
        true
    }

    /// False means that the note was dropped, so that its release is not kept either.
    fn queue_note(&mut self, frame: u64, event: MidiEvent, pitch_only_release: bool) -> bool {
        let on = is_on(event);
        let key = usize::from(pitch(event).unwrap_or(0) & 127);
        if !on && self.sent[key] == 0 {
            return false;
        }
        let scheduled = self.schedule(frame, event, pitch_only_release);
        if frame < self.end {
            if !self.deliver(scheduled) {
                return false;
            }
        } else if self.pending.len() == MAX_QUEUED {
            if !on {
                self.release_instead(scheduled);
            }
            return false;
        } else {
            self.pending.push(scheduled);
        }
        self.sent[key] = if on {
            self.sent[key].saturating_add(1)
        } else {
            self.sent[key] - 1
        };
        true
    }

    /// A full queue has no room for a later note-off. Its note never starts if it still waits
    /// there. Otherwise it ends in this block.
    fn release_instead(&mut self, mut off: Scheduled) {
        let key = usize::from(pitch(off.event).unwrap_or(0) & 127);
        let waiting = self
            .pending
            .iter()
            .rposition(|on| is_on(on.event) && same_note(on.event, off.event));
        let ended = if let Some(index) = waiting {
            self.pending.remove(index);
            true
        } else {
            off.frame = self.end.saturating_sub(1);
            self.deliver(off)
        };
        if ended {
            self.sent[key] -= 1;
        }
    }

    fn queue_record(
        &mut self,
        start: u64,
        input: Option<MidiEvent>,
        automatic: bool,
        record: [f64; 6],
        pitch_only_release: bool,
    ) {
        if [record[1], record[2], record[4]]
            .iter()
            .any(|value| !value.is_finite())
        {
            return;
        }
        let pitch = record[1].round();
        if !(0.0..=127.0).contains(&pitch) {
            return;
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
        match input {
            Some(input) if automatic && on => self.start_with_input(start, frame, input, event),
            _ => {
                self.queue_note(frame, event, input.is_none() || pitch_only_release);
            }
        }
    }

    /// Play a note that its input note releases. One that cannot be remembered for that is
    /// not played, so it cannot hang.
    fn start_with_input(&mut self, start: u64, frame: u64, input: MidiEvent, output: MidiEvent) {
        let press = self.press;
        let started = self
            .auto_release
            .iter()
            .rev()
            .take_while(|release| release.press == press)
            .count();
        if started >= MAX_PER_INPUT
            || self.auto_release.len() == MAX_RELEASES
            || !self.queue_note(frame, output, false)
        {
            return;
        }
        let anchor = start.saturating_add(u64::from(input.frame_offset));
        let delay = if frame >= anchor {
            (frame - anchor) as i64
        } else {
            -((anchor - frame) as i64)
        };
        self.auto_release.push(Release {
            press,
            input,
            output,
            delay,
        });
    }

    fn all_notes_off(&mut self, frame: u64, event: MidiEvent, track_panic: bool) {
        let ends = |other: &MidiEvent| track_panic || other.channel == event.channel;
        self.pending.retain(|queued| !ends(&queued.event));
        let notes = &mut self.block_notes;
        self.block.retain(|queued| {
            let keep = queued.frame < frame || !ends(&queued.event);
            *notes -= usize::from(!keep && note_id(queued.event).is_some());
            keep
        });
        self.auto_release.retain(|release| !ends(&release.output));
        self.staged_sounding.retain(|note| !ends(note));
        self.sent = count_sent(&self.staged_sounding, &self.pending);
        let panic = self.schedule(frame, event, false);
        self.block.push(panic);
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
                self.all_notes_off(frame, event, runner.track_panic);
                return Ok(());
            }
            _ => {
                let frame = runner.start.saturating_add(u64::from(frame_offset));
                let scheduled = self.schedule(frame, event, false);
                self.block.push(scheduled);
                return Ok(());
            }
        };
        if pitch > 127 {
            return Err(Error::Format("MIDI pitch"));
        }
        let automatic = runner.image.entry(Role::OnNoteOff).is_none();
        let role = if on { Role::OnNote } else { Role::OnNoteOff };
        if on {
            self.press = self.press.wrapping_add(1);
        }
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
                self.start_with_input(runner.start, frame, event, event);
            } else {
                self.queue_note(frame, event, false);
            }
        } else {
            let frame = runner.start.saturating_add(u64::from(frame_offset));
            let mut index = 0;
            while index < self.auto_release.len() {
                if same_note(self.auto_release[index].input, event) {
                    let release = self.auto_release.remove(index);
                    let when = frame.saturating_add_signed(release.delay).max(runner.start);
                    let velocity = ndms_midi::velocity_byte(velocity);
                    self.queue_note(
                        when,
                        note_off(release.output, frame_offset, velocity),
                        false,
                    );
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
            vm::run_midi(
                runner.machine,
                runner.image,
                entry,
                &mut runner.signal,
                &mut runner.budget,
                |record, pitch_only_release| {
                    self.queue_record(runner.start, input, automatic, record, pitch_only_release);
                },
            )?;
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
            note_limit,
            track_panic,
        } = timing;
        let frames = globals[4] as u64;
        self.begin_block(start, frames, false, &mut emit);
        self.note_limit = note_limit.min(MAX_MIDI_NOTES_PER_BLOCK);
        self.block.clear();
        self.staged_sounding.clear();
        self.staged_sounding.extend_from_slice(&self.sounding);
        self.take_due();
        machine.snap_smoothing();
        let beat = globals[2];
        let mut runner = Run {
            machine,
            image,
            start,
            step,
            beat,
            track_panic,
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
        self.block
            .sort_unstable_by_key(|scheduled| (scheduled.frame, scheduled.order));
        for scheduled in &self.block {
            let mut event = scheduled.event;
            event.frame_offset = scheduled.frame.saturating_sub(start) as u32;
            track_output(
                (&mut self.sounding, &mut self.orphans),
                event,
                scheduled.pitch_only_release,
                track_panic,
                &mut emit,
            );
        }
        self.block.clear();
        self.sent = count_sent(&self.sounding, &self.pending);
        Ok(())
    }
}

/// The notes that pass an effect without a running program. The program ends them when it
/// starts (CustomMidiEffectDsp.cpp:32-41, 325-330).
pub struct PassedNotes(Vec<MidiEvent>);

impl Default for PassedNotes {
    fn default() -> Self {
        Self(Vec::with_capacity(MAX_SOUNDING))
    }
}

impl PassedNotes {
    pub fn pass(&mut self, event: MidiEvent, track_panic: bool) {
        if is_on(event) {
            if self.0.len() < MAX_SOUNDING {
                self.0.push(event);
            }
            return;
        }
        match event.kind {
            MidiEventKind::AllNotesOff => self
                .0
                .retain(|note| !track_panic && note.channel != event.channel),
            MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. } => {
                if let Some(index) = find(&self.0, event, false) {
                    self.0.remove(index);
                }
            }
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn notes(&mut self) -> &mut Vec<MidiEvent> {
        &mut self.0
    }
}

pub(crate) struct Timing {
    pub(crate) globals: [f64; 5],
    pub(crate) step: f64,
    pub(crate) start: u64,
    pub(crate) note_limit: usize,
    pub(crate) track_panic: bool,
}

struct Run<'a> {
    machine: &'a mut Machine,
    image: &'a Image,
    start: u64,
    beat: f64,
    step: f64,
    track_panic: bool,
    budget: usize,
    signal: Signal<'a>,
}

fn is_on(event: MidiEvent) -> bool {
    matches!(event.kind, MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0)
}

/// A note-off ends its own note, or any note of its pitch when the script named no note.
fn find(sounding: &[MidiEvent], off: MidiEvent, pitch_only_release: bool) -> Option<usize> {
    let own = sounding.iter().position(|note| same_note(*note, off));
    own.or_else(|| {
        let same_pitch = |note: &MidiEvent| pitch(*note) == pitch(off);
        pitch_only_release
            .then(|| sounding.iter().position(same_pitch))
            .flatten()
    })
}

fn orphan(orphans: &mut Vec<MidiEvent>, event: MidiEvent) {
    if orphans.len() == MAX_SOUNDING {
        orphans.remove(0);
    }
    orphans.push(event);
}

fn count_sent(sounding: &[MidiEvent], pending: &[Scheduled]) -> [u16; 128] {
    let mut count = [0_i32; 128];
    let waiting = pending.iter().map(|scheduled| scheduled.event);
    for event in sounding.iter().copied().chain(waiting) {
        if let Some(pitch) = pitch(event) {
            count[usize::from(pitch & 127)] += if is_on(event) { 1 } else { -1 };
        }
    }
    count.map(|count| count.max(0) as u16)
}

fn track_output(
    (sounding, orphans): (&mut Vec<MidiEvent>, &mut Vec<MidiEvent>),
    event: MidiEvent,
    pitch_only_release: bool,
    track_panic: bool,
    mut emit: impl FnMut(MidiEvent),
) {
    match event.kind {
        MidiEventKind::NoteOn {
            pitch, velocity, ..
        } if velocity > 0.0 => {
            if pitch > 127 || !velocity.is_finite() {
                return;
            }
            if sounding.len() == MAX_SOUNDING {
                orphan(orphans, event);
                return;
            }
            sounding.push(event);
        }
        MidiEventKind::NoteOff { .. } | MidiEventKind::NoteOn { velocity: 0.0, .. } => {
            let own = find(sounding, event, false);
            if own.is_none()
                && let Some(dropped) = orphans.iter().position(|note| same_note(*note, event))
            {
                orphans.remove(dropped);
                return;
            }
            if let Some(index) = own.or_else(|| find(sounding, event, pitch_only_release)) {
                let velocity = match event.kind {
                    MidiEventKind::NoteOff { velocity, .. } => velocity,
                    _ => 0,
                };
                emit(note_off(
                    sounding.remove(index),
                    event.frame_offset,
                    velocity,
                ));
            }
            return;
        }
        MidiEventKind::AllNotesOff => {
            let keep = |note: &MidiEvent| !track_panic && note.channel != event.channel;
            sounding.retain(keep);
            orphans.retain(keep);
        }
        _ => {}
    }
    emit(event);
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
    // The index of the track can change while a note is held.
    (a.role, a.channel, note_id(a), pitch(a)) == (b.role, b.channel, note_id(b), pitch(b))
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
