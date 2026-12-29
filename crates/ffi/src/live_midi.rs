// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The normalized controller contract follows Nota ea4778c2.

use std::collections::{BTreeMap, BTreeSet};

use ndms_engine::{LiveMidiError, LiveMidiEvent};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

pub(crate) type NoteAddress = (i32, u8, u8, i32);

#[derive(Clone, Default)]
pub(crate) struct Key {
    velocity: f32,
    crossed_bypass: bool,
    expression: [Option<f32>; 3],
    input: Option<InputOwner>,
}

#[derive(Clone)]
struct InputOwner {
    port: i32,
    uid: Option<String>,
    voice: NoteAddress,
}

pub(crate) type ActiveKeys = BTreeMap<NoteAddress, Key>;

const EXPRESSION_DIMENSIONS: [ExpressionDimension; 3] = [
    ExpressionDimension::Pitch,
    ExpressionDimension::Pressure,
    ExpressionDimension::Timbre,
];

#[derive(Default)]
pub(crate) struct LiveMidi {
    audition: Option<i32>,
    held: [u64; 2],
    pub(crate) active_notes: ActiveKeys,
    pub(crate) held_pedals: HeldPedals,
    disarmed: BTreeSet<i32>,
    route_replays: std::collections::BTreeMap<i32, u64>,
    excluded_rack_replays: BTreeMap<NoteAddress, BTreeSet<u64>>,
}

#[derive(Clone, Default)]
pub(crate) struct HeldPedals(BTreeMap<(i32, u8, i32, u8), Option<String>>);

impl HeldPedals {
    pub(crate) fn includes(kind: MidiEventKind) -> bool {
        matches!(
            kind.with_normalized_controller(),
            MidiEventKind::Controller {
                controller: 64 | 66 | 67,
                ..
            }
        )
    }

    pub(crate) fn apply(
        &mut self,
        track: i32,
        source: i32,
        uid: Option<&str>,
        channel: u8,
        kind: MidiEventKind,
    ) -> bool {
        let MidiEventKind::Controller {
            controller: controller @ (64 | 66 | 67),
            value,
            ..
        } = kind.with_normalized_controller()
        else {
            return true;
        };
        let address = (track, controller, source, channel);
        let was_held = self.held(track, controller);
        if value >= 0.5 {
            self.0
                .entry(address)
                .or_insert_with(|| uid.map(str::to_owned));
        } else {
            self.0.remove(&address);
        }
        let held = self.held(track, controller);
        was_held != held || !held
    }

    fn held(&self, track: i32, controller: u8) -> bool {
        self.0
            .range((track, controller, i32::MIN, 0)..=(track, controller, i32::MAX, 15))
            .next()
            .is_some()
    }

    pub(crate) fn for_track(&self, track: i32) -> impl Iterator<Item = u8> + '_ {
        [64, 66, 67]
            .into_iter()
            .filter(move |controller| self.held(track, *controller))
    }

    fn release_track(&mut self, track: i32) {
        self.0.retain(|&(id, _, _, _), _| id != track);
    }
}

pub(crate) fn release_filtered_input(
    engine: &mut Engine,
    track: i32,
    unplugged: Option<i32>,
) -> Result<(), NotaResult> {
    let Some(index) = engine.track_index(track) else {
        return Ok(());
    };
    let row = &engine.document().manifest()["tracks"][index];
    let before = &engine.live_midi.held_pedals;
    let mut after = before.clone();
    after.0.retain(|&(id, _, source, channel), uid| {
        id != track
            || match unplugged {
                Some(port) => source != port,
                None => {
                    source == -2
                        || if source == -1 {
                            takes_keyboard_input(row)
                        } else {
                            crate::audio::input_midi::matches(
                                row,
                                1 << channel,
                                source,
                                uid.as_deref(),
                                channel,
                            )
                        }
                }
            }
    });
    let changes: Vec<_> = before
        .for_track(track)
        .filter(|controller| !after.held(track, *controller))
        .map(|controller| MidiEvent {
            frame_offset: 0,
            track: index,
            role: 0,
            channel: 0,
            kind: MidiEventKind::ControlChange {
                controller,
                value: 0,
            },
        })
        .collect();
    let mut keys = engine.live_midi.active_notes.clone();
    let mut removed = Vec::new();
    for (&address, key) in &engine.live_midi.active_notes {
        let (id, channel, _, _) = address;
        if id != track {
            continue;
        }
        let rejected = match &key.input {
            Some(input) => match unplugged {
                Some(port) => input.port == port,
                None => !crate::audio::input_midi::matches(
                    row,
                    1 << channel,
                    input.port,
                    input.uid.as_deref(),
                    channel,
                ),
            },
            None => false,
        };
        if rejected {
            removed.push((address, release_owner(&mut keys, address)));
        }
    }
    let mut events: Vec<_> = changes.iter().copied().map(LiveMidiEvent::new).collect();
    for &(_, released) in &removed {
        if let Some(voice) = released {
            events.push(LiveMidiEvent::new(MidiEvent {
                frame_offset: 0,
                track: index,
                role: 0,
                channel: voice.1,
                kind: MidiEventKind::NoteOff {
                    note_id: note_id(voice),
                    pitch: voice.2,
                    velocity: 0,
                },
            }));
        }
    }
    if !events.is_empty() {
        engine.route_live_midi(&events)?;
    }
    engine.live_midi.held_pedals = after;
    engine.live_midi.active_notes = keys;
    for (address, released) in removed {
        engine.live_midi.excluded_rack_replays.remove(&address);
        if let Some((_, _, pitch, source)) = released {
            crate::recording::record_midi(engine, track, pitch, 0.0, false, source);
        }
    }
    for event in changes {
        crate::recording::record_control(engine, track, event.channel, event.kind)?;
    }
    Ok(())
}

fn release_owner(keys: &mut ActiveKeys, address: NoteAddress) -> Option<NoteAddress> {
    let removed = keys.remove(&address)?;
    let Some(input) = removed.input else {
        return Some(address);
    };
    (!keys.values().any(|key| {
        key.input
            .as_ref()
            .is_some_and(|owner| owner.voice == input.voice)
    }))
    .then_some(input.voice)
}

pub(crate) fn route_input_note(
    keys: &mut ActiveKeys,
    address: NoteAddress,
    port: i32,
    uid: Option<&str>,
    kind: MidiEventKind,
) -> Option<(NoteAddress, MidiEventKind)> {
    let (track, _, pitch, _) = address;
    match kind {
        MidiEventKind::NoteOn { velocity, .. } => {
            let other = keys
                .range((track, 0, 0, i32::MIN)..=(track, 15, 127, i32::MAX))
                .filter(|(owner, _)| owner.2 == pitch && **owner != address)
                .find_map(|(_, key)| key.input.as_ref().map(|input| input.voice));
            let voice = other
                .or_else(|| keys.get(&address)?.input.as_ref().map(|input| input.voice))
                .unwrap_or(address);
            keys.insert(
                address,
                Key {
                    velocity,
                    input: Some(InputOwner {
                        port,
                        uid: uid.map(str::to_owned),
                        voice,
                    }),
                    ..Default::default()
                },
            );
            // The sole owner can retrigger. Other channels join the original
            // voice and only the last release reaches playback and the take.
            other.is_none().then_some((
                voice,
                MidiEventKind::NoteOn {
                    note_id: note_id(voice),
                    pitch,
                    velocity,
                },
            ))
        }
        MidiEventKind::NoteOff { velocity, .. } => {
            let voice = release_owner(keys, address)?;
            Some((
                voice,
                MidiEventKind::NoteOff {
                    note_id: note_id(voice),
                    pitch,
                    velocity,
                },
            ))
        }
        MidiEventKind::Expression {
            dimension, value, ..
        } => {
            let key = keys.get_mut(&address)?;
            key.expression[dimension as usize] = Some(value);
            let voice = key.input.as_ref()?.voice;
            Some((
                voice,
                MidiEventKind::Expression {
                    note_id: note_id(voice),
                    pitch,
                    dimension,
                    value,
                },
            ))
        }
        _ => unreachable!("not a note event"),
    }
}

impl LiveMidi {
    pub(crate) fn project_reset(&self) -> Self {
        Self {
            audition: None,
            held: self.held,
            ..Self::default()
        }
    }
    pub(crate) fn holds_key(&self, address: NoteAddress) -> bool {
        self.active_notes.contains_key(&address)
    }

    pub(crate) fn remember_key(&mut self, address: NoteAddress, down: bool, velocity: f32) {
        self.excluded_rack_replays.remove(&address);
        if down {
            self.active_notes.insert(
                address,
                Key {
                    velocity,
                    ..Key::default()
                },
            );
        } else {
            self.active_notes.remove(&address);
        }
    }

    pub(crate) fn remember_expression(
        &mut self,
        address: NoteAddress,
        dimension: ExpressionDimension,
        value: f32,
    ) {
        if let Some(key) = self.active_notes.get_mut(&address) {
            key.expression[dimension as usize] = Some(value);
        }
    }

    pub(crate) fn has_active_notes(&self) -> bool {
        !self.active_notes.is_empty()
    }

    pub(crate) fn crossed_bypass(&mut self, track: i32) {
        // A held press still owns its release, but must not restart after a graph rebuild.
        for (&(id, ..), key) in &mut self.active_notes {
            if id == track {
                key.crossed_bypass = true;
            }
        }
    }

    pub(crate) fn exclude_rack_replay(&mut self, track: i32, chain: u64) {
        for &address in self
            .active_notes
            .keys()
            .filter(|(id, _, _, _)| *id == track)
        {
            self.excluded_rack_replays
                .entry(address)
                .or_default()
                .insert(chain);
        }
    }

    pub(crate) fn mark_route_replay(&mut self, track: i32, instrument: u64) {
        if self.active_notes.keys().any(|(id, _, _, _)| *id == track) {
            self.route_replays.insert(track, instrument);
        }
    }

    pub(crate) fn clear_route_replays(&mut self) {
        self.route_replays.clear();
    }

    pub(crate) fn stop_playback_notes(&mut self) {
        self.active_notes.clear();
        // Keyboard ports keep their physical pedal state for the next take.
        // Broadcast and track-local controls use negative, transport-owned sources.
        self.held_pedals
            .0
            .retain(|&(_, _, source, _), _| source >= 0);
        self.disarmed.clear();
        self.excluded_rack_replays.clear();
        self.clear_route_replays();
    }

    pub(crate) fn restore_pedals(
        &self,
        engine: &Engine,
        renderer: &mut ndms_engine::Renderer,
        retained_tracks: &[usize],
    ) {
        for track in 0..engine.track_count() as usize {
            let Some(info) = engine.track_info(track) else {
                continue;
            };
            if retained_tracks.contains(&track) {
                continue;
            }
            for controller in self.held_pedals.for_track(info.id) {
                renderer.resume_live_note(LiveMidiEvent::new(MidiEvent {
                    frame_offset: 0,
                    track,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::ControlChange {
                        controller,
                        value: 127,
                    },
                }));
            }
        }
    }

    pub(crate) fn restore_notes(
        &self,
        engine: &Engine,
        renderer: &mut ndms_engine::Renderer,
        retained_tracks: &[usize],
        route_only: bool,
    ) {
        let mut restored_input = BTreeSet::new();
        for (address @ &(id, _, pitch, source), key) in &self.active_notes {
            let voice = key.input.as_ref().map_or(*address, |input| input.voice);
            let channel = voice.1;
            if key.crossed_bypass {
                continue;
            }
            if route_only
                && source == -1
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
                if key.input.is_some() && !restored_input.insert(voice) {
                    continue;
                }
                let kind = MidiEventKind::NoteOn {
                    note_id: note_id(voice),
                    pitch,
                    velocity: key.velocity,
                };
                let mut excluded = 0;
                if let Some(chains) = self.excluded_rack_replays.get(address) {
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
                let event = MidiEvent {
                    frame_offset: 0,
                    track,
                    role: 0,
                    channel,
                    kind,
                };
                renderer.resume_live_note_excluding(LiveMidiEvent::new(event), excluded);
                for (dimension, value) in EXPRESSION_DIMENSIONS.into_iter().zip(key.expression) {
                    if let Some(value) = value {
                        renderer.resume_live_note_excluding(
                            LiveMidiEvent::new(MidiEvent {
                                kind: MidiEventKind::Expression {
                                    note_id: note_id(voice),
                                    pitch,
                                    dimension,
                                    value,
                                },
                                ..event
                            }),
                            excluded,
                        );
                    }
                }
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
            let pedals = engine.live_midi.held_pedals.for_track(track);
            let notes = engine
                .live_midi
                .active_notes
                .range((track, 0, 0, i32::MIN)..=(track, 15, 127, i32::MAX));
            let mut voices = BTreeSet::new();
            let release: Vec<_> = pedals
                .map(|controller| {
                    wire(
                        0,
                        MidiEventKind::ControlChange {
                            controller,
                            value: 0,
                        },
                    )
                })
                .chain(notes.filter_map(|(&address, key)| {
                    let voice = key.input.as_ref().map_or(address, |input| input.voice);
                    voices.insert(voice).then(|| {
                        wire(
                            voice.1,
                            MidiEventKind::NoteOff {
                                note_id: note_id(voice),
                                pitch: voice.2,
                                velocity: 0,
                            },
                        )
                    })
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
                    .retain(|&(id, _, _, _), _| id != track);
                engine.live_midi.held_pedals.release_track(track);
                engine
                    .live_midi
                    .excluded_rack_replays
                    .retain(|&(id, _, _, _), _| id != track);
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
    let mut pedals = matches!(event, Event::Control(kind) if HeldPedals::includes(kind))
        .then(|| engine.live_midi.held_pedals.clone());
    for index in 0..engine.track_count() as usize {
        let Some(info) = engine.track_info(index) else {
            continue;
        };
        if info.r#type != 1 {
            continue;
        }
        let track = &engine.document().manifest()["tracks"][index];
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
        let note_id = |pitch| note_id((info.id, channel, pitch, -1));
        let kind = match event {
            Event::Note {
                pitch,
                velocity,
                down: true,
            } => MidiEventKind::NoteOn {
                note_id: note_id(pitch),
                pitch,
                velocity,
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
        if let Some(pedals) = &mut pedals {
            let source = match target {
                Target::Broadcast => -1,
                Target::Track(_) => -2,
            };
            if !pedals.apply(info.id, source, None, channel, kind) {
                continue;
            }
        }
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
    }
    if let Some(pedals) = pedals {
        engine.live_midi.held_pedals = pedals;
    }
    if !events.is_empty() {
        if let Event::Control(kind) | Event::AddressedControl(kind) = event {
            for &id in &selected {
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
                engine
                    .live_midi
                    .remember_expression((id, channel, pitch, -1), dimension, value);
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
            engine
                .live_midi
                .remember_key((id, channel, pitch, -1), down, velocity);
            crate::track_instrument::twin::record_note(
                engine,
                id,
                pitch,
                midi_velocity(velocity),
                down,
            );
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

pub(crate) fn note_id((track, channel, pitch, source): NoteAddress) -> u64 {
    (1 << 63)
        | (u64::from((-source - 1) as u32) << 44)
        | (u64::from(channel) << 8)
        | (u64::from(track as u32) << 12)
        | u64::from(pitch)
}

fn midi_velocity(normalized: f32) -> u8 {
    (normalized.clamp(0.0, 1.0) * 127.0).round() as u8
}

fn valid_controller(controller: i32) -> bool {
    (0..130).contains(&controller) && !matches!(controller, 6 | 38 | 96..=101 | 120..=127)
}

fn controller_event(controller: i32, value: f32) -> MidiEventKind {
    let min = if controller == 128 { -1.0 } else { 0.0 };
    MidiEventKind::controller(controller as u8, value.clamp(min, 1.0))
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
    fn track_note_on_preserves_velocity_between_midi_steps_after_pitch_shift() {
        fn render(velocity: f32) -> [f32; 4096] {
            let engine = nota_engine_create();
            let track = nota_engine_add_instrument_track(engine);
            let scale = crate::devices::midi::nota_track_add_midi_effect(engine, track, 2);
            assert_eq!(scale, 0);
            assert_eq!(
                crate::devices::midi::nota_midi_effect_set_param(engine, track, scale, 2, 12.0),
                NotaResult::Ok,
            );
            assert_eq!(
                nota_track_note_on(engine, track, 48, velocity),
                NotaResult::Ok
            );
            let mut samples = [0.0; 4096];
            assert_eq!(
                unsafe {
                    crate::nota_engine_render_offline_at(
                        engine,
                        samples.as_mut_ptr(),
                        2048,
                        48_000.0,
                    )
                },
                NotaResult::Ok,
            );
            let bits = access(engine, None, None, |state| {
                let index = state.track_index(track)?;
                state.instrument_readback()?.sounding_notes(index)
            });
            assert_eq!(bits, Some([1 << 60, 0]));
            nota_engine_destroy(engine);
            samples
        }

        assert_eq!(midi_velocity(0.7175), midi_velocity(0.72));
        let quiet = render(0.7175);
        let loud = render(0.72);
        assert!(quiet.iter().zip(loud).any(|(a, b)| (a - b).abs() > 1e-6));
    }

    #[test]
    fn live_wheel_and_pressure_reach_the_synth_between_midi_steps() {
        let render = |controller, value: f32| {
            let engine = nota_engine_create();
            let track = nota_engine_add_instrument_track(engine);
            assert_eq!(
                nota_track_controller(engine, track, controller, value),
                NotaResult::Ok
            );
            assert_eq!(nota_track_note_on(engine, track, 60, 0.8), NotaResult::Ok);
            let mut samples = [0.0; 8192];
            assert_eq!(
                unsafe {
                    crate::nota_engine_render_offline_at(
                        engine,
                        samples.as_mut_ptr(),
                        4096,
                        48_000.0,
                    )
                },
                NotaResult::Ok
            );
            assert_eq!(
                nota_track_delivered_controller(engine, track, controller),
                value
            );
            nota_engine_destroy(engine);
            samples
        };
        for (controller, low, high) in [(128, 0.5, 0.50002), (129, 0.749, 0.751)] {
            assert!(render(controller, low) != render(controller, high));
        }
    }

    #[test]
    fn stop_preserves_hardware_pedals_until_the_last_keyboard_releases() {
        let mut midi = LiveMidi::default();
        let pedal = |value| MidiEventKind::ControlChange {
            controller: 64,
            value,
        };
        for source in [0, 1, -1, -2] {
            midi.held_pedals.apply(3, source, None, 0, pedal(127));
        }
        midi.held_pedals.apply(4, -1, None, 0, pedal(127));
        midi.stop_playback_notes();
        assert!(midi.held_pedals.held(3, 64));
        assert!(!midi.held_pedals.held(4, 64));
        assert!(!midi.held_pedals.apply(3, 0, None, 0, pedal(0)));
        assert!(midi.held_pedals.apply(3, 1, None, 0, pedal(0)));
        assert!(!midi.held_pedals.held(3, 64));
    }

    #[test]
    fn pedal_and_note_queued_after_stop_survive_the_rewind() {
        let engine = nota_engine_create();
        let sample_dir = tempfile::tempdir().unwrap();
        let path = sample_dir.path().join("hold.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.4, 0.0]; 4096],
        }
        .write_wav(&path)
        .unwrap();
        let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let track = unsafe {
            crate::track_instrument::nota_engine_add_sampler_track(engine, path.as_ptr(), 60, 1)
        };
        let render = || {
            let mut block = [[0.0f32; 2]; 4096];
            access(engine, (), (), |engine| {
                engine.render(&mut block, None, Some(48_000.0)).unwrap();
            });
            block
                .into_iter()
                .map(|frame| frame[0].abs())
                .fold(0.0f32, f32::max)
        };
        assert_eq!(
            crate::plugin_host::device::nota_plugin_param_set(engine, track, -1, 13, 0.01),
            NotaResult::Ok
        );
        assert_eq!(
            crate::plugin_host::device::nota_plugin_param_get(engine, track, -1, 7),
            0.5
        );

        access(engine, (), (), |engine| engine.set_playing(true));
        assert_eq!(
            nota_track_controller(engine, track, 64, 1.0),
            NotaResult::Ok
        );
        assert_eq!(nota_track_note_on(engine, track, 60, 1.0), NotaResult::Ok);
        assert!(render() > 0.1);
        access(engine, (), (), |engine| engine.stop_transport());

        assert_eq!(
            nota_track_controller(engine, track, 64, 1.0),
            NotaResult::Ok
        );
        assert_eq!(nota_track_note_on(engine, track, 60, 1.0), NotaResult::Ok);
        assert!(render() > 0.1);
        assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
        assert!(render() > 0.1);
        assert!(render() > 0.1);
        assert_eq!(
            nota_track_controller(engine, track, 64, 0.0),
            NotaResult::Ok
        );
        render();
        assert!(render() < 0.005);
        let source = nota_engine_add_instrument_track(engine);
        let route = |connected: bool| {
            access(engine, (), (), |engine| {
                let target = engine.track_index(track).unwrap();
                let source = engine.track_index(source).unwrap();
                engine
                    .edit_manifest(|manifest| {
                        manifest["tracks"][target]["midiFromTracks"] = if connected {
                            serde_json::json!([source])
                        } else {
                            serde_json::json!([])
                        };
                        Ok(())
                    })
                    .unwrap();
            })
        };
        assert_eq!(
            nota_track_controller(engine, source, 64, 1.0),
            NotaResult::Ok
        );
        render();
        assert_eq!(nota_track_note_on(engine, track, 60, 1.0), NotaResult::Ok);
        assert!(render() > 0.1);
        route(true);
        assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
        render();
        assert!(render() > 0.1);
        assert_eq!(
            nota_track_controller(engine, source, 64, 0.0),
            NotaResult::Ok
        );
        render();
        assert!(render() < 0.005);

        assert_eq!(
            nota_track_controller(engine, source, 64, 1.0),
            NotaResult::Ok
        );
        render();
        route(false);
        assert_eq!(nota_track_note_on(engine, track, 60, 1.0), NotaResult::Ok);
        assert!(render() > 0.1);
        assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
        render();
        assert!(render() < 0.005);
        nota_engine_destroy(engine);
    }

    #[test]
    fn bypass_retains_release_ownership_without_replaying_the_press() {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        let render = || {
            let mut frames = [[0.0; 2]; 512];
            let rendered = access(engine, false, false, |engine| {
                engine.render(&mut frames, None, None).is_ok()
            });
            assert!(rendered);
            frames.iter().flatten().any(|sample| *sample != 0.0)
        };
        let bypass = |on| crate::devices::nota_track_set_device_bypassed(engine, track, -1, on);
        assert_eq!(nota_track_note_on(engine, track, 60, 0.8), NotaResult::Ok);
        assert!(render());
        assert_eq!(bypass(1), NotaResult::Ok);
        render();
        assert!(!render());
        assert_eq!(nota_track_note_on(engine, track, 61, 0.8), NotaResult::Ok);
        assert!(!render());
        assert_eq!(bypass(0), NotaResult::Ok);
        assert!(!render());
        for pitch in [60, 61] {
            assert!(access(engine, false, false, |e| e
                .live_midi
                .holds_key((track, 0, pitch, -1))));
            assert_eq!(
                nota_track_note_off(engine, track, pitch.into()),
                NotaResult::Ok
            );
        }
        assert_eq!(nota_track_note_on(engine, track, 60, 0.8), NotaResult::Ok);
        assert!(render());
        nota_engine_destroy(engine);
    }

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
                    .render(&mut [[0.0; 2]; 128], None, Some(48_000.0))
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
