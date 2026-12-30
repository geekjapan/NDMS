// SPDX-License-Identifier: AGPL-3.0-only
// MIDI routing adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::{MAX_BLOCK_NOTES, MidiCall, MidiChain, MidiEffectKind, MidiTail};
use ndms_transport::TempoMap;
use serde_json::json;

use crate::{
    Chain, MacroMapping, RackControl, RackError, RackKind, RackReadback, RackState,
    preview::{Level, Write},
};

const MAX_CHAINS: usize = 16;
const MAX_PITCH: usize = 128;
const POOL_EVENTS: usize = 4096;

impl RackState {
    /// The value a CV cable starts from. A MIDI rack always exposes its eight macros.
    pub fn midi_cv_macro(&self, parameter: usize) -> Option<f32> {
        (self.kind == RackKind::Midi)
            .then(|| self.macro_values.get(parameter).copied())
            .flatten()
    }
}

pub(crate) fn prepare_chain(
    chain: &Chain,
    sample_rate: f64,
    tempo: &TempoMap,
) -> Result<MidiChain, RackError> {
    let mut devices = Vec::with_capacity(chain.midi.len());
    for child in &chain.midi {
        let kind = usize::try_from(child.kind)
            .ok()
            .and_then(|kind| MidiEffectKind::ALL.get(kind).copied())
            .ok_or(RackError::Unsupported("MIDI rack leaf device kind"))?;
        // Bytes here are left alone. No MIDI effect in a rack reads any (MidiDevice.h:72-73).
        if !child.plugin_id.is_empty() || child.payload.rack().is_some() {
            return Err(RackError::Unsupported("MIDI rack leaf plug-in or rack"));
        }
        if child.params.len() > kind.param_count()
            || child.params.iter().any(|value| !value.is_finite())
        {
            return Err(RackError::Invalid("MIDI rack leaf parameters"));
        }
        // The rack loader calls setParam for the saved prefix and keeps constructor defaults.
        let params = (0..kind.param_count())
            .map(|index| {
                child.params.get(index).copied().unwrap_or_else(|| {
                    kind.param(index)
                        .expect("registered MIDI parameter")
                        .default
                })
            })
            .collect::<Vec<_>>();
        devices.push(json!({"kind": child.kind, "params": params, "bypassed": child.bypassed}));
    }
    MidiChain::prepare(&json!({"midiEffects": devices}), sample_rate, tempo)
        .map_err(RackError::Midi)
}

/// List the parameters of a chain's MIDI devices with their live ranges.
pub(crate) fn visit_devices(
    effects: &MidiChain,
    chain: usize,
    visit: &mut impl FnMut(RackControl, u32, std::ops::RangeInclusive<f32>),
) {
    let mut slot = 0;
    while let Some(kind) = effects.kind(slot) {
        for (index, info) in (0..kind.param_count()).filter_map(|i| Some((i, kind.param(i)?))) {
            visit(
                RackControl::Midi { chain, slot },
                index as u32,
                info.min..=info.max,
            );
        }
        slot += 1;
    }
}

struct Branch {
    effects: MidiChain,
    key: [i32; 2],
    velocity: [i32; 2],
    select: [i32; 2],
    muted: bool,
    solo: bool,
    transpose: Level,
    velocity_scale: Level,
    output: [Option<MidiEvent>; MAX_PITCH],
}

impl Branch {
    fn accepts(&self, note: u8, velocity: u8, selected: Option<i32>, any_solo: bool) -> bool {
        let contains = |[low, high]: [i32; 2], value: i32| (low..=high).contains(&value);
        !self.muted
            && (!any_solo || self.solo)
            && contains(self.key, i32::from(note))
            && contains(self.velocity, i32::from(velocity))
            && selected.is_none_or(|value| contains(self.select, value))
    }

    fn reset(&mut self) {
        self.effects.reset();
        self.output.fill(None);
    }
}

#[derive(Clone, Copy, Default)]
struct Held {
    count: u8,
    first: Option<MidiEvent>,
}

#[derive(Clone, Copy)]
struct Tagged {
    event: MidiEvent,
    priority: u8,
    sequence: usize,
    releases_replayed_voice: bool,
}

struct MacroBinding {
    mapping: MacroMapping,
    target: MacroTarget,
}

enum MacroTarget {
    Selector,
    Device {
        chain: usize,
        slot: usize,
        parameter: usize,
        min: f32,
        max: f32,
    },
}

pub struct MidiRack {
    branches: Vec<Branch>,
    macros: Vec<MacroBinding>,
    mode: i32,
    selector: Level,
    readback: Option<RackReadback>,
    thru: bool,
    merge: bool,
    bypassed: bool,
    rendered_bypass: bool,
    routing: [u16; MAX_PITCH],
    dry: [Option<MidiEvent>; MAX_PITCH],
    held: [Held; MAX_PITCH],
    sounding: Vec<MidiEvent>,
    routed: Vec<(MidiEvent, u16)>,
    branch_input: Vec<MidiEvent>,
    pool: Vec<Tagged>,
}

impl MidiRack {
    /// Initialise the original note routes before the first block of a newly grouped chain.
    pub fn continue_grouped_notes(
        &mut self,
        input: [Option<MidiEvent>; MAX_PITCH],
        output: [Option<MidiEvent>; MAX_PITCH],
    ) {
        if let [branch] = self.branches.as_mut_slice() {
            self.routing = input.map(|note| u16::from(note.is_some()));
            self.held = output.map(|note| Held {
                count: u8::from(note.is_some()),
                first: note,
            });
            self.sounding.clear();
            self.sounding.extend(output.into_iter().flatten());
            branch.output = output;
        }
    }

    /// Keep sounding branches without replacing their prepared rack and MIDI observers.
    pub fn continue_midi_routing_from(&mut self, previous: &mut Self) {
        self.selector = Level::new(previous.selector.playing());
        self.rendered_bypass = previous.rendered_bypass;
        self.routing = previous.routing;
        self.dry = previous.dry;
        self.held = previous.held;
        std::mem::swap(&mut self.sounding, &mut previous.sounding);
        for (next, old) in self.branches.iter_mut().zip(&mut previous.branches) {
            next.output = old.output;
            next.effects.continue_midi_routing_from(&mut old.effects);
        }
    }

    pub fn grouped_midi_chain_mut(&mut self) -> Option<&mut MidiChain> {
        let [branch] = self.branches.as_mut_slice() else {
            return None;
        };
        Some(&mut branch.effects)
    }

    pub fn child_step_cc(&self, chain: usize, slot: usize) -> Option<&ndms_midi_effects::StepCc> {
        self.branches.get(chain)?.effects.step_cc(slot)
    }

    pub fn child_cc_value(&self, chain: usize, slot: usize) -> Option<f32> {
        self.branches.get(chain)?.effects.cc_value(slot)
    }

    pub fn readback(&self) -> Option<&RackReadback> {
        self.readback.as_ref()
    }

    /// Enables meter/activity observation on the control thread.
    pub fn observe(&mut self) -> RackReadback {
        self.readback
            .get_or_insert_with(|| {
                let midi = self
                    .branches
                    .iter_mut()
                    .map(|branch| crate::observation::observe_midi(&mut branch.effects))
                    .collect();
                RackReadback::new(self.branches.len(), std::iter::empty(), midi, Vec::new())
            })
            .clone()
    }

    pub fn prepare(
        state: &RackState,
        sample_rate: impl Into<f64>,
        tempo: &TempoMap,
    ) -> Result<Self, RackError> {
        let sample_rate = sample_rate.into();
        if state.kind != RackKind::Midi
            || !matches!(state.mode, 0 | 2)
            || state.chains.len() > MAX_CHAINS
            || !crate::valid_processing_rate(sample_rate)
            || !state.selector.is_finite()
        {
            return Err(RackError::Invalid("MIDI rack configuration"));
        }
        let mut state = state.clone();
        state.apply_initial_macros()?;
        let mut branches = Vec::with_capacity(state.chains.len());
        for chain in &state.chains {
            if chain.instrument.kind != -1
                || !chain.instrument.plugin_id.is_empty()
                || chain
                    .instrument
                    .payload
                    .bytes()
                    .is_none_or(|bytes| !bytes.is_empty())
                || chain.sampler.is_some()
                || !chain.effects.is_empty()
            {
                return Err(RackError::Invalid("non-MIDI device in MIDI rack chain"));
            }
            if [chain.key, chain.velocity, chain.select]
                .into_iter()
                .any(|[low, high]| !(0..=high).contains(&low) || high >= MAX_PITCH as i32)
                || !chain.velocity_scale.is_finite()
            {
                return Err(RackError::Invalid("MIDI rack zone or velocity scale"));
            }
            branches.push(Branch {
                effects: prepare_chain(chain, sample_rate, tempo)?,
                key: chain.key,
                velocity: chain.velocity,
                select: chain.select,
                muted: chain.mute,
                solo: chain.solo,
                transpose: Level::new(chain.transpose.clamp(-48, 48) as f32),
                velocity_scale: Level::new(chain.velocity_scale.clamp(0.0, 2.0)),
                output: [None; MAX_PITCH],
            });
        }
        let macros = state
            .mappings
            .into_iter()
            .filter_map(|mapping| {
                let parameter = usize::try_from(mapping.parameter).ok()?;
                let target = if mapping.device == -3 && parameter == 0 {
                    MacroTarget::Selector
                } else {
                    let chain = usize::try_from(mapping.chain).ok()?;
                    let slot = usize::try_from(-1000i64 - i64::from(mapping.device)).ok()?;
                    let spec = branches.get(chain)?.effects.kind(slot)?.param(parameter)?;
                    MacroTarget::Device {
                        chain,
                        slot,
                        parameter,
                        min: spec.min,
                        max: spec.max,
                    }
                };
                Some(MacroBinding { mapping, target })
            })
            .collect();
        Ok(Self {
            branches,
            macros,
            mode: state.mode,
            readback: None,
            selector: Level::new(state.selector.clamp(0.0, 1.0)),
            thru: state.thru,
            merge: state.merge,
            bypassed: false,
            rendered_bypass: false,
            routing: [0; MAX_PITCH],
            dry: [None; MAX_PITCH],
            held: [Held::default(); MAX_PITCH],
            sounding: Vec::with_capacity((MAX_CHAINS + 1) * MAX_PITCH),
            routed: Vec::with_capacity(MAX_BLOCK_NOTES),
            branch_input: Vec::with_capacity(MAX_BLOCK_NOTES),
            pool: Vec::with_capacity(POOL_EVENTS),
        })
    }

    pub fn reset(&mut self) {
        if let Some(readback) = &self.readback {
            readback.clear();
        }
        self.clear_routes();
        self.sounding.clear();
        self.rendered_bypass = self.bypassed;
    }

    fn clear_routes(&mut self) {
        self.routing.fill(0);
        self.dry.fill(None);
        self.held.fill(Held::default());
        for branch in &mut self.branches {
            branch.reset();
        }
    }

    /// The host's call around the next frames, for every effect in the rack.
    pub fn set_call(&mut self, call: Option<MidiCall>) {
        for branch in &mut self.branches {
            branch.effects.set_call(call);
        }
    }

    /// The part of the call between two splits of one effect's own automation.
    pub fn set_child_call(&mut self, chain: usize, slot: usize, call: MidiCall) {
        if let Some(branch) = self.branches.get_mut(chain) {
            branch.effects.set_device_call(slot, call);
        }
    }

    pub fn forget_roll(&mut self) {
        for branch in &mut self.branches {
            branch.effects.forget_roll();
        }
    }

    pub fn set_sample_phase(&mut self, phase: f64) {
        for branch in &mut self.branches {
            branch.effects.set_sample_phase(phase);
        }
    }

    pub fn time_jump(&mut self, delta_beats: f64) {
        for branch in &mut self.branches {
            branch.effects.time_jump(delta_beats);
        }
    }

    pub fn preserves_note_lengths(&self) -> bool {
        self.bypassed
            || self
                .branches
                .iter()
                .all(|branch| branch.effects.preserves_note_lengths())
    }

    pub fn tail_frames(&self, max_note_beats: f64) -> Option<u64> {
        self.tail_with_automation(MidiTail::new(max_note_beats), |_, _, _| None)
            .map(|tail| tail.frames)
    }

    pub fn tail_with_automation(
        &self,
        input: MidiTail,
        bounds: impl Fn(usize, usize, usize) -> Option<[f32; 2]>,
    ) -> Option<MidiTail> {
        if !input.note_beats.is_finite() || input.note_beats < 0.0 {
            return None;
        }
        if self.bypassed {
            return Some(input);
        }
        let mut output = input;
        if !self.thru {
            output.note_beats = 0.;
        }
        for (chain, branch) in self.branches.iter().enumerate() {
            let tail = branch
                .effects
                .tail_with_automation(input, |slot, param| bounds(chain, slot, param))?;
            output.frames = output.frames.max(tail.frames);
            output.note_beats = output.note_beats.max(tail.note_beats);
        }
        Some(output)
    }

    pub fn set_bypassed(&mut self, bypassed: bool) {
        self.bypassed = bypassed;
    }

    pub fn set_selector(&mut self, selector: f32) -> bool {
        if !selector.is_finite() {
            return false;
        }
        self.selector
            .write(Write::Playback(selector.clamp(0.0, 1.0)));
        true
    }

    pub fn set_chain_parameter(&mut self, chain: usize, slot: usize, parameter: usize, value: f32) {
        if let Some(branch) = self.branches.get_mut(chain) {
            branch.effects.set_parameter(slot, parameter, value);
        }
    }

    pub fn set_macro(&mut self, index: usize, value: f32) -> bool {
        index < 8 && value.is_finite() && self.write_macro(index, Write::Playback(value))
    }

    fn write_macro(&mut self, index: usize, write: Write) -> bool {
        let mut applied = true;
        for binding in &self.macros {
            if binding.mapping.macro_index != index as i32 {
                continue;
            }
            let write = write.map(|value| binding.mapping.value(value));
            match binding.target {
                MacroTarget::Selector => self.selector.write(write.map(|v| v.clamp(0.0, 1.0))),
                MacroTarget::Device {
                    chain,
                    slot,
                    parameter,
                    min,
                    max,
                } => write.map(|value| value.clamp(min, max)).send(
                    &mut self.branches[chain].effects,
                    |effects, value| applied &= effects.set_parameter(slot, parameter, value),
                    |effects, value| effects.preview_parameter(slot, parameter, value),
                ),
            }
        }
        applied
    }

    /// Enumerate the continuous controls an editor can hold on this rack.
    pub fn visit_controls(
        &self,
        mut visit: impl FnMut(RackControl, u32, std::ops::RangeInclusive<f32>),
    ) {
        for index in 0..8 {
            if self
                .macros
                .iter()
                .any(|binding| binding.mapping.macro_index == index)
            {
                visit(RackControl::Macro, index as u32, 0.0..=1.0);
            }
        }
        visit(RackControl::Selector, 0, 0.0..=1.0);
        for (chain, branch) in self.branches.iter().enumerate() {
            visit(RackControl::Transpose(chain), 0, -48.0..=48.0);
            visit(RackControl::VelocityScale(chain), 0, 0.0..=2.0);
            visit_devices(&branch.effects, chain, &mut visit);
        }
    }

    /// Hold a control over playback, or return it to the latest played value.
    pub fn preview_control(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        let write = Write::touch(value);
        let parameter = parameter as usize;
        match control {
            RackControl::Macro => {
                self.write_macro(parameter, write);
            }
            RackControl::Selector => self.selector.write(write),
            RackControl::Transpose(chain) => {
                if let Some(branch) = self.branches.get_mut(chain) {
                    branch.transpose.write(write);
                }
            }
            RackControl::VelocityScale(chain) => {
                if let Some(branch) = self.branches.get_mut(chain) {
                    branch.velocity_scale.write(write);
                }
            }
            RackControl::Midi { chain, slot } => {
                if let Some(branch) = self.branches.get_mut(chain) {
                    branch.effects.preview_parameter(slot, parameter, value);
                }
            }
            _ => {}
        }
    }

    /// Returns the latest normalized Arp CC lane value for a resolved rack source.
    pub fn cc_value(&self, chain: usize, device: usize) -> Option<f32> {
        if self.bypassed {
            return None;
        }
        self.branches.get(chain)?.effects.cc_value(device)
    }

    /// Input offsets are sorted and block relative, with note releases before presses at ties.
    pub fn process(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        emit: impl FnMut(MidiEvent),
    ) {
        self.process_with_note_lengths(start_frame, frames, input, |_| None, emit);
    }

    pub fn process_with_note_lengths(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_duration: impl Fn(u64) -> Option<f64>,
        emit: impl FnMut(MidiEvent),
    ) {
        self.process_limited(
            start_frame,
            frames,
            input,
            MAX_BLOCK_NOTES,
            note_duration,
            emit,
        );
    }

    pub fn process_limited(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        note_duration: impl Fn(u64) -> Option<f64>,
        emit: impl FnMut(MidiEvent),
    ) {
        self.process_limited_checked(start_frame, frames, input, note_limit, note_duration, emit);
    }

    pub fn process_limited_checked(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        note_duration: impl Fn(u64) -> Option<f64>,
        emit: impl FnMut(MidiEvent),
    ) -> bool {
        self.process_limited_with_replays(
            start_frame,
            frames,
            input,
            note_limit,
            (note_duration, |_| false),
            emit,
        )
    }

    pub fn process_limited_with_replays(
        &mut self,
        start_frame: u64,
        frames: u32,
        input: &[MidiEvent],
        note_limit: usize,
        (note_duration, is_replay): (impl Fn(u64) -> Option<f64>, impl Fn(MidiEvent) -> bool),
        mut emit: impl FnMut(MidiEvent),
    ) -> bool {
        if frames == 0 {
            return true;
        }
        let mut output = BoundedOutput {
            limit: note_limit.min(MAX_BLOCK_NOTES),
            overflow: false,
            emit: &mut emit,
        };

        if self.rendered_bypass != self.bypassed {
            for note in self.sounding.drain(..) {
                output.note(release(note, 0, 0));
            }
            self.clear_routes();
            self.rendered_bypass = self.bypassed;
        }

        let mut origin = 0;
        let mut begin = 0;
        for (index, event) in input.iter().enumerate() {
            if event.frame_offset >= frames || event.kind != MidiEventKind::AllNotesOff {
                continue;
            }
            if event.frame_offset > origin {
                self.window(
                    start_frame,
                    origin..event.frame_offset,
                    &input[begin..index],
                    (&note_duration, &is_replay),
                    &mut output,
                );
            }
            self.reset();
            (output.emit)(*event);
            origin = event.frame_offset;
            begin = index + 1;
        }
        self.window(
            start_frame,
            origin..frames,
            &input[begin..],
            (&note_duration, &is_replay),
            &mut output,
        );
        !output.overflow
    }

    fn window(
        &mut self,
        start_frame: u64,
        window: std::ops::Range<u32>,
        input: &[MidiEvent],
        (note_duration, is_replay): (&impl Fn(u64) -> Option<f64>, &impl Fn(MidiEvent) -> bool),
        output: &mut BoundedOutput<'_, impl FnMut(MidiEvent)>,
    ) {
        let input = input
            .iter()
            .copied()
            .filter(|event| window.contains(&event.frame_offset));
        if self.bypassed || output.overflow {
            for event in input {
                if note_parts(event).is_some() {
                    if !output.overflow && self.track_sounding(event) {
                        output.note(event);
                    } else if !output.overflow {
                        output.fail(event);
                    }
                } else {
                    (output.emit)(event);
                }
            }
            if output.overflow {
                self.reset();
            }
            return;
        }

        self.pool.clear();
        self.routed.clear();
        let any_solo = self.branches.iter().any(|branch| branch.solo);
        let select = (self.mode == 2).then(|| (self.selector.get() * 127.0).round() as i32);
        let notes = input
            .clone()
            .filter_map(|event| note_parts(event).map(|parts| (event, parts)));
        let mut overflow = None;
        for (number, (event, (on, _, note, velocity))) in notes.enumerate() {
            if number == MAX_BLOCK_NOTES {
                overflow = Some(event);
                break;
            }
            let pitch = usize::from(note);
            let mask = if on {
                let mut mask = 0;
                for (index, branch) in self.branches.iter().enumerate() {
                    if branch.accepts(note, ndms_midi::velocity_byte(velocity), select, any_solo) {
                        mask |= 1 << index;
                    }
                }
                self.routing[pitch] |= mask;
                if mask == 0 && self.thru {
                    self.dry[pitch] = Some(event);
                    push(&mut self.pool, event, &mut overflow);
                }
                mask
            } else {
                if let Some(held) = self.dry[pitch].take() {
                    push(
                        &mut self.pool,
                        release(held, event.frame_offset, ndms_midi::velocity_byte(velocity)),
                        &mut overflow,
                    );
                }
                std::mem::take(&mut self.routing[pitch])
            };
            if mask != 0 {
                self.routed.push((event, mask));
            }
        }

        for (index, branch) in self.branches.iter_mut().enumerate() {
            self.branch_input.clear();
            self.branch_input.extend(
                self.routed
                    .iter()
                    .filter(|(_, mask)| mask & (1 << index) != 0)
                    .map(|&(event, _)| MidiEvent {
                        frame_offset: event.frame_offset - window.start,
                        ..event
                    }),
            );
            let pool = &mut self.pool;
            let last = &mut branch.output;
            let transpose = branch.transpose.get() as i32;
            let velocity_scale = branch.velocity_scale.get();
            let mut active = false;
            let fits = branch.effects.process_limited_observed(
                start_frame.saturating_add(u64::from(window.start)),
                window.end - window.start,
                &self.branch_input,
                MAX_BLOCK_NOTES,
                (note_duration, is_replay),
                |mut event, releases_replayed_voice| {
                    event.frame_offset += window.start;
                    let Some((on, note_id, note, velocity)) = note_parts(event) else {
                        return;
                    };
                    let pitch = usize::from(note);
                    if on && velocity_scale > 0.0 {
                        active = true;
                        let pitch_out = (i32::from(note) + transpose).clamp(0, 127) as u8;
                        if let Some(previous) = last[pitch] {
                            push(
                                pool,
                                release(
                                    previous,
                                    event.frame_offset,
                                    ndms_midi::velocity_byte(velocity),
                                ),
                                &mut overflow,
                            );
                        }
                        let velocity = (velocity * velocity_scale).clamp(1.0 / 127.0, 1.0);
                        event.kind = MidiEventKind::NoteOn {
                            note_id,
                            pitch: pitch_out,
                            velocity,
                        };
                        last[pitch] = Some(event);
                        push(pool, event, &mut overflow);
                    } else if releases_replayed_voice {
                        if velocity_scale > 0.0 {
                            event.kind = MidiEventKind::NoteOff {
                                note_id,
                                pitch: (i32::from(note) + transpose).clamp(0, 127) as u8,
                                velocity: ndms_midi::velocity_byte(velocity),
                            };
                            push_event(pool, event, true, &mut overflow);
                        }
                    } else if !on && let Some(previous) = last[pitch].take() {
                        push(
                            pool,
                            release(
                                previous,
                                event.frame_offset,
                                ndms_midi::velocity_byte(velocity),
                            ),
                            &mut overflow,
                        );
                    }
                },
                |slot| {
                    if let Some(readback) = &self.readback {
                        readback.midi_output(index, slot);
                    }
                },
            );
            if let Some(readback) = &self.readback {
                let activity = if active {
                    1.0
                } else {
                    readback.chain_level(index).unwrap_or(0.0) * 0.85
                };
                readback.set(index, activity);
            }
            if !fits {
                let source = self
                    .branch_input
                    .first()
                    .copied()
                    .or_else(|| branch.output.iter().flatten().next().copied())
                    .unwrap_or(MidiEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: MidiEventKind::AllNotesOff,
                    });
                overflow.get_or_insert(source);
            }
        }

        if let Some(event) = overflow {
            output.fail(MidiEvent {
                frame_offset: window.start,
                ..event
            });
        }
        self.pool
            .sort_unstable_by_key(|tag| (tag.event.frame_offset, tag.priority, tag.sequence));
        let mut other = input
            .filter(|event| note_parts(*event).is_none())
            .peekable();
        for index in 0..self.pool.len() {
            let tagged = self.pool[index];
            let event = tagged.event;
            while other
                .peek()
                .is_some_and(|value| event_key(*value) <= event_key(event))
            {
                self.forward_control(other.next().unwrap(), output);
            }
            if tagged.releases_replayed_voice {
                let (_, _, pitch, _) = note_parts(event).expect("replayed voice release");
                if !self.merge || self.held[usize::from(pitch)].count == 0 {
                    output.note(event);
                }
            } else if !output.overflow
                && let Some(note) = self.merge_note(event)
            {
                if self.track_sounding(note) {
                    output.note(note);
                } else {
                    output.fail(note);
                }
            }
        }
        for event in other {
            self.forward_control(event, output);
        }
        if output.overflow {
            self.reset();
        }
    }

    fn merge_note(&mut self, event: MidiEvent) -> Option<MidiEvent> {
        let (on, _, pitch, velocity) = note_parts(event)?;
        let held = &mut self.held[usize::from(pitch)];
        if on {
            held.count = held.count.saturating_add(1);
            if self.merge && held.count > 1 {
                return None;
            }
            held.first = Some(event);
        } else {
            if held.count == 0 {
                return None;
            }
            held.count -= 1;
            if self.merge {
                if held.count > 0 {
                    return None;
                }
                return held.first.take().map(|first| {
                    release(
                        first,
                        event.frame_offset,
                        ndms_midi::velocity_byte(velocity),
                    )
                });
            }
        }
        Some(event)
    }

    fn track_sounding(&mut self, event: MidiEvent) -> bool {
        let Some((on, _, _, _)) = note_parts(event) else {
            return true;
        };
        if on {
            if self.sounding.len() == self.sounding.capacity() {
                return false;
            }
            self.sounding.push(event);
        } else if let Some(index) = self
            .sounding
            .iter()
            .position(|&held| same_note(held, event))
        {
            self.sounding.swap_remove(index);
        }
        true
    }

    fn forward_control(
        &self,
        event: MidiEvent,
        output: &mut BoundedOutput<'_, impl FnMut(MidiEvent)>,
    ) {
        let MidiEventKind::Expression {
            note_id,
            dimension,
            value,
            ..
        } = event.kind
        else {
            (output.emit)(event);
            return;
        };
        let mut pitches = 0_u128;
        for &note in &self.sounding {
            let Some((_, id, pitch, _)) = note_parts(note) else {
                continue;
            };
            let bit = 1 << pitch;
            if id == note_id
                && note.track == event.track
                && note.role == event.role
                && note.channel == event.channel
                && pitches & bit == 0
            {
                let mapped = MidiEvent {
                    kind: MidiEventKind::Expression {
                        note_id,
                        pitch,
                        dimension,
                        value,
                    },
                    ..event
                };
                if pitches == 0 {
                    (output.emit)(mapped);
                } else {
                    output.note(mapped);
                }
                pitches |= bit;
            }
        }
        if pitches == 0 {
            (output.emit)(event);
        }
    }
}

fn note_parts(event: MidiEvent) -> Option<(bool, u64, u8, f32)> {
    match event.kind {
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity,
        } => Some((true, note_id, pitch.min(127), velocity.clamp(0.0, 1.0))),
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity,
        } => Some((
            false,
            note_id,
            pitch.min(127),
            ndms_midi::normalized_velocity(velocity.min(127)),
        )),
        _ => None,
    }
}

fn release(note: MidiEvent, frame_offset: u32, velocity: u8) -> MidiEvent {
    let (_, note_id, pitch, _) = note_parts(note).expect("held MIDI note");
    MidiEvent {
        frame_offset,
        kind: MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity,
        },
        ..note
    }
}

fn same_note(a: MidiEvent, b: MidiEvent) -> bool {
    let Some((_, id_a, pitch_a, _)) = note_parts(a) else {
        return false;
    };
    let Some((_, id_b, pitch_b, _)) = note_parts(b) else {
        return false;
    };
    (id_a, pitch_a, a.track, a.role, a.channel) == (id_b, pitch_b, b.track, b.role, b.channel)
}

fn push(pool: &mut Vec<Tagged>, event: MidiEvent, overflow: &mut Option<MidiEvent>) {
    push_event(pool, event, false, overflow);
}

fn push_event(
    pool: &mut Vec<Tagged>,
    event: MidiEvent,
    releases_replayed_voice: bool,
    overflow: &mut Option<MidiEvent>,
) {
    if pool.len() < POOL_EVENTS {
        // Releases go first on a shared frame. A note that starts and ends there keeps both
        // edges in order, since nothing would stop it otherwise.
        let ends_own_onset = matches!(event.kind, MidiEventKind::NoteOff { .. })
            && pool
                .iter()
                .rev()
                .take_while(|tag| tag.event.frame_offset == event.frame_offset)
                .any(|tag| {
                    matches!(tag.event.kind, MidiEventKind::NoteOn { .. })
                        && same_note(tag.event, event)
                });
        let priority = if ends_own_onset {
            ONSET_PRIORITY
        } else {
            priority(event.kind)
        };
        pool.push(Tagged {
            event,
            priority,
            sequence: pool.len(),
            releases_replayed_voice,
        });
    } else {
        overflow.get_or_insert(event);
    }
}

/// `MidiEventKind::order_priority` of a clip note's onset.
const ONSET_PRIORITY: u8 = 6;

fn event_key(event: MidiEvent) -> (u32, u8) {
    (event.frame_offset, priority(event.kind))
}

fn priority(kind: MidiEventKind) -> u8 {
    match kind {
        MidiEventKind::NoteOff { note_id, .. } if note_id & (1 << 63) != 0 => 5,
        _ => kind.order_priority(),
    }
}

struct BoundedOutput<'a, F> {
    limit: usize,
    overflow: bool,
    emit: &'a mut F,
}

impl<F: FnMut(MidiEvent)> BoundedOutput<'_, F> {
    fn note(&mut self, note: MidiEvent) {
        if self.overflow {
            return;
        }
        if self.limit == 0 {
            self.fail(note);
        } else {
            self.limit -= 1;
            (self.emit)(note);
        }
    }

    fn fail(&mut self, source: MidiEvent) {
        if !self.overflow {
            (self.emit)(MidiEvent {
                kind: MidiEventKind::AllNotesOff,
                ..source
            });
            self.overflow = true;
        }
    }
}
