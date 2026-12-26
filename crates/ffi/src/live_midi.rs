// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The normalized controller contract follows Nota ea4778c2.

use std::collections::BTreeSet;

use ndms_engine::{LiveMidiError, LiveMidiEvent};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

#[derive(Default)]
pub(crate) struct LiveMidi {
    audition: Option<i32>,
    held: [u64; 2],
    active_notes: std::collections::BTreeMap<(i32, u8, u8), u8>,
    held_pedals: BTreeSet<(i32, u8)>,
    disarmed: BTreeSet<i32>,
    route_replays: std::collections::BTreeMap<i32, u64>,
    excluded_rack_replays:
        std::collections::BTreeMap<(i32, u8, u8), std::collections::BTreeSet<u64>>,
}

impl LiveMidi {
    pub(crate) fn project_reset(&self) -> Self {
        Self {
            audition: None,
            held: self.held,
            ..Self::default()
        }
    }
    pub(crate) fn has_active_notes(&self) -> bool {
        !self.active_notes.is_empty()
    }

    pub(crate) fn exclude_rack_replay(&mut self, track: i32, chain: u64) {
        for &address in self.active_notes.keys().filter(|(id, _, _)| *id == track) {
            self.excluded_rack_replays
                .entry(address)
                .or_default()
                .insert(chain);
        }
    }

    pub(crate) fn mark_route_replay(&mut self, track: i32, instrument: u64) {
        if self.active_notes.keys().any(|(id, _, _)| *id == track) {
            self.route_replays.insert(track, instrument);
        }
    }

    pub(crate) fn clear_route_replays(&mut self) {
        self.route_replays.clear();
    }

    pub(crate) fn release_track(&mut self, track: i32) {
        self.active_notes.retain(|(id, _, _), _| *id != track);
        self.excluded_rack_replays
            .retain(|(id, _, _), _| *id != track);
        self.route_replays.remove(&track);
    }

    pub(crate) fn stop_playback_notes(&mut self) {
        self.active_notes.clear();
        self.held_pedals.clear();
        self.disarmed.clear();
        self.excluded_rack_replays.clear();
        self.clear_route_replays();
    }

    pub(crate) fn restore_notes(
        &self,
        engine: &Engine,
        renderer: &mut ndms_engine::Renderer,
        retained_tracks: &[usize],
        route_only: bool,
    ) {
        if route_only && self.route_replays.is_empty() {
            return;
        }
        for (&(id, channel, pitch), &velocity) in &self.active_notes {
            if route_only
                && !self.route_replays.get(&id).is_some_and(|identity| {
                    engine.routing_identities.query(id, -1, -1, 0, -1) == Some(*identity)
                })
            {
                continue;
            }
            if let Some(track) = engine
                .track_index(id)
                .filter(|track| !retained_tracks.contains(track))
            {
                let kind = MidiEventKind::NoteOn {
                    note_id: live_note_id(id, pitch),
                    pitch,
                    velocity,
                };
                let mut excluded = 0;
                if let Some(chains) = self.excluded_rack_replays.get(&(id, channel, pitch)) {
                    for chain in 0..128 {
                        if engine
                            .routing_identities
                            .query(id, -1, chain, 3, -1)
                            .is_some_and(|identity| chains.contains(&identity))
                        {
                            excluded |= 1u128 << chain;
                        }
                    }
                }
                renderer.resume_live_note_excluding(
                    LiveMidiEvent::new(MidiEvent {
                        frame_offset: 0,
                        track,
                        role: 0,
                        channel,
                        kind,
                    }),
                    excluded,
                );
            }
        }
    }
}

pub(crate) fn disarmed(engine: &mut Engine, track: i32) -> Result<(), NotaResult> {
    engine.live_midi.disarmed.insert(track);
    if engine.runtime.has_output() {
        flush_disarms(engine)?;
    }
    Ok(())
}

pub(crate) fn flush_disarms(engine: &mut Engine) -> Result<(), NotaResult> {
    while let Some(&track) = engine.live_midi.disarmed.first() {
        if let Some(index) = engine.track_index(track)
            && engine.track_info(index).is_some_and(|info| info.armed == 0)
            && engine.live_midi.audition != Some(track)
        {
            let wire = |channel, kind| {
                LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track: index,
                    role: 0,
                    channel,
                    kind,
                })
            };
            let pedals = engine
                .live_midi
                .held_pedals
                .range((track, 0)..=(track, 127));
            let notes = engine
                .live_midi
                .active_notes
                .range((track, 0, 0)..=(track, 15, 127));
            let release: Vec<_> = pedals
                .map(|&(_, controller)| {
                    wire(
                        0,
                        MidiEventKind::ControlChange {
                            controller,
                            value: 0,
                        },
                    )
                })
                .chain(notes.map(|(&(id, channel, pitch), _)| {
                    wire(
                        channel,
                        MidiEventKind::NoteOff {
                            note_id: live_note_id(id, pitch),
                            pitch,
                            velocity: 0,
                        },
                    )
                }))
                .collect();
            if !release.is_empty() {
                if let Some(result) = engine.runtime.route_live_midi(&release) {
                    result?;
                } else {
                    match engine.session_renderer()?.queue_live_midi(&release) {
                        Ok(()) | Err(LiveMidiError::Destination) => {}
                        Err(LiveMidiError::Full) => break,
                    }
                }
                engine
                    .live_midi
                    .active_notes
                    .retain(|&(id, _, _), _| id != track);
                engine.live_midi.held_pedals.retain(|&(id, _)| id != track);
                engine
                    .live_midi
                    .excluded_rack_replays
                    .retain(|&(id, _, _), _| id != track);
                engine.live_midi.route_replays.remove(&track);
            }
        }
        engine.live_midi.disarmed.remove(&track);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Target {
    Broadcast,
    Track(i32),
}

#[derive(Clone, Copy)]
enum Event {
    Note {
        pitch: u8,
        velocity: f32,
        down: bool,
    },
    Expression {
        pitch: u8,
        dimension: ExpressionDimension,
        value: f32,
    },
    Control(MidiEventKind),
    AddressedControl(MidiEventKind),
}

fn takes_keyboard_input(track: &serde_json::Value) -> bool {
    !track["midiInputs"].is_array()
        && track["midiInputUid"].as_str().is_none_or(str::is_empty)
        && track["midiInputAllChannels"].as_u64() != Some(0)
}

fn submit(
    engine: &mut Engine,
    target: Target,
    event: Event,
    channel: u8,
) -> Result<(), NotaResult> {
    flush_disarms(engine)?;
    let mut events = Vec::new();
    let mut selected = Vec::new();
    for index in 0..engine.track_count() as usize {
        let Some(info) = engine.track_info(index) else {
            continue;
        };
        if info.r#type != 1 {
            continue;
        }
        let track = &engine.document().manifest()["tracks"][index];
        let instrument = &track["instrument"];
        if instrument.get("kind").and_then(serde_json::Value::as_i64) == Some(-2)
            || instrument
                .get("bypassed")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            continue;
        }
        let route = match target {
            Target::Broadcast => {
                ((info.armed != 0 || crate::recording::receives_session_midi(engine, info.id))
                    && takes_keyboard_input(track))
                    || engine.live_midi.audition == Some(info.id)
            }
            Target::Track(id) => info.id == id,
        };
        if !route {
            continue;
        }
        let note_id = |pitch| live_note_id(info.id, pitch);
        let kind = match event {
            Event::Note {
                pitch,
                velocity,
                down: true,
            } => MidiEventKind::NoteOn {
                note_id: note_id(pitch),
                pitch,
                velocity: midi_velocity(velocity),
            },
            Event::Note {
                pitch,
                velocity,
                down: false,
            } => MidiEventKind::NoteOff {
                note_id: note_id(pitch),
                pitch,
                velocity: midi_velocity(velocity),
            },
            Event::Expression {
                pitch,
                dimension,
                value,
            } => MidiEventKind::Expression {
                note_id: note_id(pitch),
                pitch,
                dimension,
                value,
            },
            Event::Control(event) | Event::AddressedControl(event) => event,
        };
        selected.push(info.id);
        let wire = MidiEvent {
            frame_offset: 0,
            track: index,
            role: 0,
            channel,
            kind,
        };
        events.push(if matches!(event, Event::AddressedControl(_)) {
            LiveMidiEvent::addressed_controller(wire)
        } else {
            LiveMidiEvent::new(wire)
        });
    }
    if !events.is_empty() {
        engine.route_live_midi(&events)?;
        if let Event::Control(kind) | Event::AddressedControl(kind) = event {
            for &id in &selected {
                if let (
                    Target::Broadcast,
                    MidiEventKind::ControlChange {
                        controller: controller @ (64 | 66 | 67),
                        value,
                    },
                ) = (target, kind)
                {
                    let pedal = (id, controller);
                    if value >= 64 {
                        engine.live_midi.held_pedals.insert(pedal);
                    } else {
                        engine.live_midi.held_pedals.remove(&pedal);
                    }
                }
                crate::recording::record_control(engine, id, channel, kind)?;
            }
        }
        if let Event::Expression {
            pitch,
            dimension,
            value,
        } = event
        {
            for &id in &selected {
                crate::recording::record_expression(engine, id, -1, pitch, dimension, value)?;
            }
        }
    }
    if let Event::Note {
        pitch,
        velocity,
        down,
    } = event
    {
        let word = &mut engine.live_midi.held[usize::from(pitch / 64)];
        let mask = 1u64 << u32::from(pitch % 64);
        let down = down && velocity > 0.0;
        if down {
            *word |= mask;
        } else {
            *word &= !mask;
        }
        for id in selected {
            let address = (id, channel, pitch);
            engine.live_midi.excluded_rack_replays.remove(&address);
            if down {
                engine
                    .live_midi
                    .active_notes
                    .insert(address, midi_velocity(velocity));
            } else {
                engine.live_midi.active_notes.remove(&address);
            }
            crate::recording::record_midi(engine, id, pitch, velocity, down, -1);
        }
    }
    Ok(())
}

fn note(
    handle: *mut NotaEngine,
    target: Target,
    pitch: i32,
    velocity: f32,
    down: bool,
) -> NotaResult {
    if !(0..=127).contains(&pitch) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        if !velocity.is_finite() {
            return Ok(());
        }
        submit(
            engine,
            target,
            Event::Note {
                pitch: pitch as u8,
                velocity: velocity.clamp(0.0, 1.0),
                down: down && velocity > 0.0,
            },
            0,
        )
    })
}

fn live_note_id(track: i32, pitch: u8) -> u64 {
    (1 << 63) | (u64::from(track as u32) << 8) | u64::from(pitch)
}

fn midi_velocity(normalized: f32) -> u8 {
    (normalized.clamp(0.0, 1.0) * 127.0).round() as u8
}

fn valid_controller(controller: i32) -> bool {
    (0..130).contains(&controller) && !matches!(controller, 6 | 38 | 96..=101 | 120..=127)
}

fn controller_event(controller: i32, value: f32) -> MidiEventKind {
    match controller {
        128 => MidiEventKind::PitchBend {
            value: (8192.0 + 8192.0 * value.clamp(-1.0, 1.0))
                .round()
                .min(16383.0) as u16,
        },
        129 => MidiEventKind::ChannelPressure {
            value: midi_velocity(value),
        },
        _ => MidiEventKind::ControlChange {
            controller: controller as u8,
            value: midi_velocity(value),
        },
    }
}

fn send_controller(
    handle: *mut NotaEngine,
    target: Target,
    controller: i32,
    value: f32,
) -> NotaResult {
    if !valid_controller(controller) || !value.is_finite() {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        submit(
            engine,
            target,
            Event::Control(controller_event(controller, value)),
            0,
        )
    })
}

fn send_expression(
    handle: *mut NotaEngine,
    target: Target,
    pitch: i32,
    dim: i32,
    value: f32,
) -> NotaResult {
    if !(-1..=127).contains(&pitch) || !(0..=3).contains(&dim) || (dim == 3 && pitch >= 0) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        // The original accepts these C arguments but drops the nonfinite event.
        if !value.is_finite() {
            return Ok(());
        }
        let event = if pitch == -1 {
            let controller = [128, 129, 74, 64][dim as usize];
            Event::Control(controller_event(controller, value))
        } else {
            let dimension = [
                ExpressionDimension::Pitch,
                ExpressionDimension::Pressure,
                ExpressionDimension::Timbre,
            ][dim as usize];
            Event::Expression {
                pitch: pitch as u8,
                dimension,
                value,
            }
        };
        submit(engine, target, event, 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_note_on(
    handle: *mut NotaEngine,
    pitch: i32,
    velocity: f32,
) -> NotaResult {
    note(handle, Target::Broadcast, pitch, velocity, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_note_off(handle: *mut NotaEngine, pitch: i32) -> NotaResult {
    note(handle, Target::Broadcast, pitch, 0.0, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_note_off_velocity(
    handle: *mut NotaEngine,
    pitch: i32,
    release_velocity: f32,
) -> NotaResult {
    note(handle, Target::Broadcast, pitch, release_velocity, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_note_on(
    handle: *mut NotaEngine,
    track: i32,
    pitch: i32,
    velocity: f32,
) -> NotaResult {
    note(handle, Target::Track(track), pitch, velocity, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_note_off(
    handle: *mut NotaEngine,
    track: i32,
    pitch: i32,
) -> NotaResult {
    note(handle, Target::Track(track), pitch, 0.0, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_note_off_velocity(
    handle: *mut NotaEngine,
    track: i32,
    pitch: i32,
    release_velocity: f32,
) -> NotaResult {
    note(handle, Target::Track(track), pitch, release_velocity, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_note_expression(
    handle: *mut NotaEngine,
    pitch: i32,
    dim: i32,
    value: f32,
) -> NotaResult {
    send_expression(handle, Target::Broadcast, pitch, dim, value)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_note_expression(
    handle: *mut NotaEngine,
    track: i32,
    pitch: i32,
    dim: i32,
    value: f32,
) -> NotaResult {
    send_expression(handle, Target::Track(track), pitch, dim, value)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_controller(
    handle: *mut NotaEngine,
    controller: i32,
    value: f32,
) -> NotaResult {
    send_controller(handle, Target::Broadcast, controller, value)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_controller(
    handle: *mut NotaEngine,
    track: i32,
    controller: i32,
    value: f32,
) -> NotaResult {
    send_controller(handle, Target::Track(track), controller, value)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_cc(
    handle: *mut NotaEngine,
    track: i32,
    cc: i32,
    value: i32,
    channel: i32,
) -> NotaResult {
    if track < 0
        || !(0..=127).contains(&cc)
        || !valid_controller(cc)
        || !(0..=127).contains(&value)
        || !(1..=16).contains(&channel)
    {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        submit(
            engine,
            Target::Track(track),
            Event::AddressedControl(MidiEventKind::ControlChange {
                controller: cc as u8,
                value: value as u8,
            }),
            channel as u8 - 1,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_delivered_controller(
    handle: *const NotaEngine,
    track: i32,
    controller: i32,
) -> f32 {
    if !(0..130).contains(&controller) {
        return f32::NAN;
    }
    access(handle, f32::NAN, f32::NAN, |engine| {
        engine
            .track_index(track)
            .and_then(|index| engine.delivered_live_midi(index, controller as u8))
            .unwrap_or(f32::NAN)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_audition_track(handle: *mut NotaEngine, track: i32) {
    access(handle, (), (), |engine| {
        engine.live_midi.audition = (track >= 0).then_some(track);
    });
}

/// # Safety
/// If output is non-null and capacity is positive, it has that many writable pitches.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_live_held_notes(
    handle: *const NotaEngine,
    output: *mut i32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let mut written = 0;
        for (offset, mut mask) in engine.live_midi.held.into_iter().enumerate() {
            while mask != 0 && written < capacity {
                let pitch = offset as i32 * 64 + mask.trailing_zeros() as i32;
                // SAFETY: The output is aligned and written is strictly below capacity.
                unsafe { output.add(written as usize).write(pitch) };
                written += 1;
                mask &= mask - 1;
            }
        }
        written
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        nota_engine_create, nota_engine_destroy, track_clip::nota_track_set_armed,
        track_instrument::nota_engine_add_instrument_track,
    };

    #[test]
    fn disarm_releases_the_pedal_on_that_track_only() {
        let engine = nota_engine_create();
        let left = nota_engine_add_instrument_track(engine);
        let right = nota_engine_add_instrument_track(engine);
        assert_eq!(nota_track_set_armed(engine, left, 1), NotaResult::Ok);
        assert_eq!(nota_track_set_armed(engine, right, 1), NotaResult::Ok);
        let render = || {
            access(engine, (), (), |engine| {
                engine
                    .render(&mut [[0.0; 2]; 128], None, Some(48_000))
                    .unwrap();
            })
        };
        assert_eq!(nota_engine_controller(engine, 64, 1.0), NotaResult::Ok);
        render();
        assert_eq!(nota_track_delivered_controller(engine, left, 64), 1.0);
        assert_eq!(nota_track_delivered_controller(engine, right, 64), 1.0);

        assert_eq!(nota_track_set_armed(engine, left, 0), NotaResult::Ok);
        render();
        assert_eq!(nota_track_delivered_controller(engine, left, 64), 0.0);
        assert_eq!(nota_track_delivered_controller(engine, right, 64), 1.0);
        nota_engine_destroy(engine);
    }
}
