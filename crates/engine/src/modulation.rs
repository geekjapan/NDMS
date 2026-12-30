// SPDX-License-Identifier: AGPL-3.0-only
// Control-rate routing adapted from Nota's EngineModulationApply and RenderBlockLoop.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use ndms_effects::{CvOutput, builtin_parameter_mappable_with, builtin_parameters};
use ndms_midi::{MAX_SEGMENT_FRAMES, MidiEvent, MidiEventKind};
use ndms_midi_effects::MidiEffectKind;
use ndms_mixer::{
    Automation, EffectId, NodeId,
    modulation::{
        CONTROL_FRAMES, Kind, Link, Mode, Modulator, Parameter, Program, ScopeObserver,
        ScopeSample, Signals, Source, Timing,
    },
};
use ndms_project::ProjectDocument;
use ndms_racks::{MacroMapping, RackKind, RackState};
use ndms_transport::TempoMap;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    Frame, ModulatorObservers, RenderError, TrackSource, effects::Effects, host_call::HostCall,
    instrument_automation::Cable, rack,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Endpoint {
    Audio {
        insert: EffectId,
        child: Option<(usize, usize)>,
    },
    InstrumentAudio {
        track: usize,
        outer: Option<usize>,
        chain: usize,
        slot: usize,
    },
    Midi {
        track: usize,
        device: usize,
        child: Option<(usize, usize)>,
    },
    InstrumentMidi {
        track: usize,
        chain: usize,
        slot: usize,
    },
    InstrumentParameter {
        track: usize,
        outer: Option<usize>,
    },
    ChainInstrument {
        track: usize,
        outer: Option<usize>,
        chain: usize,
    },
}

impl Endpoint {
    fn track(self) -> Option<usize> {
        match self {
            Self::Audio { insert, .. } => match insert.node {
                NodeId::Track(track) => Some(track),
                NodeId::Master => None,
            },
            Self::InstrumentAudio { track, .. }
            | Self::Midi { track, .. }
            | Self::InstrumentMidi { track, .. }
            | Self::InstrumentParameter { track, .. }
            | Self::ChainInstrument { track, .. } => Some(track),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Address {
    endpoint: Endpoint,
    parameter: u32,
}

impl TrackSource {
    pub(super) fn rack_cv_output(
        &self,
        outer: Option<usize>,
        chain: usize,
        slot: usize,
        parameter: u32,
    ) -> Option<f32> {
        let Self::Instrument(source) = self else {
            return None;
        };
        source
            .instrument
            .rack(outer)?
            .chain_cv_output(chain, slot, parameter)
    }
}

impl Address {
    fn output(self, effects: &Effects, tracks: &[TrackSource]) -> Option<f32> {
        match self.endpoint {
            Endpoint::Audio { insert, child } => effects.cv_output(insert, child, self.parameter),
            Endpoint::InstrumentAudio {
                track,
                outer,
                chain,
                slot,
            } => tracks
                .get(track)?
                .rack_cv_output(outer, chain, slot, self.parameter),
            _ => None,
        }
    }

    fn is_hosted_effect(self, effects: &Effects, tracks: &[TrackSource]) -> bool {
        match self.endpoint {
            Endpoint::Audio { insert, child } => effects.is_hosted(insert, child),
            Endpoint::InstrumentAudio {
                track,
                outer,
                chain,
                slot,
            } => matches!(
                tracks.get(track),
                Some(TrackSource::Instrument(source))
                    if source
                        .instrument
                        .rack(outer)
                        .is_some_and(|rack| rack.is_hosted_chain_effect(chain, slot))
            ),
            _ => false,
        }
    }
}

enum Feed {
    Parameter(Option<Automation>),
    Output(CvOutput),
}

struct Port {
    address: Address,
    range: Parameter,
    initial: f32,
    feed: Feed,
    mapped: Vec<(Address, MacroMapping)>,
    affected: Vec<(usize, MacroMapping)>,
}

impl Port {
    fn output(address: Address, output: CvOutput) -> Self {
        Self {
            address,
            range: Parameter { min: 0.0, max: 1.0 },
            initial: 1.0,
            feed: Feed::Output(output),
            mapped: Vec::new(),
            affected: Vec::new(),
        }
    }

    /// A plug-in or Custom control, which a cable drives from 0 to 1.
    fn normalized(address: Address, initial: f32) -> Self {
        Self {
            address,
            range: Parameter { min: 0.0, max: 1.0 },
            initial,
            feed: Feed::Parameter(None),
            mapped: Vec::new(),
            affected: Vec::new(),
        }
    }
}

/// Last rendered value of a top-level CV target. A missing slot denotes the instrument.
#[derive(Clone)]
pub struct CvParameterObserver {
    pub track: usize,
    pub slot: Option<usize>,
    pub parameter: u32,
    value: Arc<AtomicU32>,
}

impl CvParameterObserver {
    pub fn get(&self) -> Option<f32> {
        let value = f32::from_bits(self.value.load(Ordering::Relaxed));
        value.is_finite().then_some(value)
    }
}

#[derive(Default)]
pub(crate) struct MidiSignals {
    held: u32,
    velocity: f32,
    note: f32,
}

impl MidiSignals {
    pub(crate) fn update(&mut self, events: &[MidiEvent]) {
        for event in events {
            match event.kind {
                MidiEventKind::NoteOn {
                    pitch, velocity, ..
                } if velocity > 0.0 => {
                    self.held = self.held.saturating_add(1);
                    self.velocity = velocity;
                    self.note = f32::from(pitch) / 127.0;
                }
                MidiEventKind::NoteOff { .. } | MidiEventKind::NoteOn { .. } => {
                    self.held = self.held.saturating_sub(1);
                }
                MidiEventKind::AllNotesOff => self.held = 0,
                _ => {}
            }
        }
    }
}

/// A stretch Nota renders with one set of applied CV values.
#[derive(Clone, Copy)]
struct CvSegment {
    end: u64,
    beat: f64,
    seconds: f64,
}

pub(crate) struct Modulation {
    program: Program,
    indices: HashMap<(usize, i32), usize>,
    ports: Vec<Port>,
    values: Vec<f32>,
    pub(crate) targets: Vec<(usize, CvParameterObserver)>,
    timing: Timing,
    /// Frames left in the control interval, before and after the current span.
    interval: Option<(usize, usize)>,
    segment: Option<CvSegment>,
    beat: f64,
    seconds: f64,
    pub(crate) level: Vec<Option<f32>>,
    pub(crate) midi: Vec<Option<MidiSignals>>,
}

impl Modulation {
    pub(crate) fn prepare(
        doc: &ProjectDocument,
        effects: &mut Effects,
        prepared: &mut [TrackSource],
        sample_rate: f64,
        skipped: &mut Vec<String>,
    ) -> Result<Option<Self>, RenderError> {
        let root = doc.manifest();
        let tracks = rows(root, "tracks")?;
        let strips = tracks.iter().chain(std::iter::once(&root["master"]));

        let mut configured = Vec::new();
        let mut indices = HashMap::new();
        for (strip, row) in strips.clone().enumerate() {
            for entry in rows(row, "modulators")? {
                let row: AuthoredModulator = decode(entry, "modulator")?;
                if row.id < 0 || indices.insert((strip, row.id), configured.len()).is_some() {
                    return Err(invalid("duplicate or invalid modulator ID"));
                }
                configured.push((strip, row));
            }
        }
        let mut level = vec![None; tracks.len() + 1];
        let mut midi: Vec<Option<MidiSignals>> = (0..tracks.len()).map(|_| None).collect();
        let modulators = configured
            .into_iter()
            .map(|(strip, row)| {
                let kind = match row.kind {
                    0 => Kind::Lfo,
                    1 => Kind::Envelope,
                    2 => Kind::MidiToCv,
                    3 => Kind::Adsr,
                    4 => Kind::Macro,
                    5 => Kind::Math,
                    6 => Kind::Scope,
                    _ => return Err(invalid("invalid modulator kind")),
                };
                if kind == Kind::Envelope {
                    level[strip] = Some(0.0);
                }
                if matches!(kind, Kind::MidiToCv | Kind::Adsr)
                    && let Some(state) = midi.get_mut(strip)
                {
                    *state = Some(MidiSignals::default());
                }
                // setRoutingModInput refuses a modulator as its own input.
                let input = |id| {
                    (id != row.id)
                        .then(|| indices.get(&(strip, id)).copied())
                        .flatten()
                };
                Ok(Modulator {
                    kind,
                    strip,
                    waveform: row.waveform,
                    tempo_sync: row.tempo_sync,
                    rate_hz: row.rate_hz,
                    rate_beats: row.rate_sync_beats,
                    depth: row.depth,
                    phase: row.phase,
                    attack_ms: row.attack,
                    decay_ms: row.decay,
                    release_ms: row.release,
                    sustain: row.sustain,
                    offset: row.math_offset,
                    input_a: input(row.input_a),
                    input_b: input(row.input_b),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut links = Vec::new();
        let mut ports: Vec<Port> = Vec::new();
        let mut port_indices = HashMap::new();
        let mut resolver = PortResolver {
            doc,
            effects,
            prepared,
            rack_states: HashMap::new(),
        };
        for (strip, row) in strips.enumerate() {
            let mut port = |address: Address| {
                if let Some(&index) = port_indices.get(&address) {
                    return Ok(index);
                }
                let index = ports.len();
                let port = resolver
                    .read(address)
                    .map_err(|_| resolver.notice(address))?;
                ports.push(port);
                port_indices.insert(address, index);
                Ok::<usize, Option<String>>(index)
            };
            let missing =
                || crate::skipped::missing(&strip_name(node_id(strip, tracks.len())), CABLE);
            for entry in rows(row, "cvLinks")? {
                let row: AuthoredLink = decode(entry, "CV link")?;
                let from = node_id(strip, tracks.len());
                let to = match row.target_track {
                    -2 => NodeId::Master,
                    index if index >= 0 => NodeId::Track(index as usize),
                    _ => from,
                };
                // Its control was never chosen.
                if row.param < 0 {
                    continue;
                }
                // RenderRoutingPlan.cpp 112-207 leaves an unresolved end inert, so the
                // other links and the song keep playing. The saved row is not touched.
                let Ok(target) = address(
                    to,
                    row.target_kind,
                    row.device,
                    row.target_chain,
                    row.target_slot,
                    row.param,
                ) else {
                    skipped.push(missing());
                    continue;
                };
                let input = if row.source_kind == 1 {
                    let Ok(input) = address(
                        from,
                        0,
                        row.source_device,
                        row.source_chain,
                        row.source_slot,
                        row.source_param,
                    ) else {
                        skipped.push(missing());
                        continue;
                    };
                    Some(input)
                } else {
                    None
                };
                // Revocation and bypass leave the cable saved but remove the processor.
                if !row.base.is_finite()
                    || !row.depth.is_finite()
                    || inactive_custom(root, target)
                    || input.is_some_and(|address| inactive_custom(root, address))
                {
                    continue;
                }
                let source = match input {
                    None => indices
                        .get(&(strip, row.source))
                        .copied()
                        .map(Source::Modulator)
                        .ok_or(None),
                    Some(address) => port(address).map(Source::Parameter),
                };
                let (source, target) = match (source, port(target)) {
                    (Ok(source), Ok(target)) => (source, target),
                    (Err(notice), _) | (_, Err(notice)) => {
                        skipped.push(notice.unwrap_or_else(missing));
                        continue;
                    }
                };
                links.push(Link {
                    source,
                    target,
                    base: row.base,
                    depth: row.depth.clamp(-1.0, 1.0),
                    mode: match row.mode {
                        1 => Mode::Multiply,
                        2 => Mode::Override,
                        _ => Mode::Add,
                    },
                });
            }
        }

        links.retain(|link| match link.source {
            Source::Parameter(index) => {
                let Port { address, feed, .. } = &ports[index];
                match feed {
                    Feed::Output(_) => address.output(effects, prepared).is_some(),
                    // Nothing here reads a plug-in's control back, so such a cable stays silent.
                    Feed::Parameter(_) => !address.is_hosted_effect(effects, prepared),
                }
            }
            Source::Modulator(_) => true,
        });
        for link in &links {
            let Address {
                endpoint,
                parameter,
            } = ports[link.target].address;
            if let Endpoint::ChainInstrument {
                track,
                outer,
                chain,
            } = endpoint
                && let TrackSource::Instrument(source) = &mut prepared[track]
                && let Some(host) = source
                    .instrument
                    .rack_mut(outer)
                    .and_then(|rack| rack.chain_hosted_instrument(chain))
            {
                host.bind_cv(parameter, link.base);
            }
            match endpoint {
                Endpoint::Audio { insert, child } => {
                    effects.bind_cv(insert, child, parameter, link.base);
                }
                Endpoint::InstrumentAudio {
                    track,
                    outer,
                    chain,
                    slot,
                } => {
                    if let TrackSource::Instrument(source) = &mut prepared[track]
                        && let Some(rack) = source.instrument.rack_mut(outer)
                    {
                        rack.bind_chain_effect_cv(chain, slot, parameter, link.base);
                    }
                }
                Endpoint::InstrumentParameter { track, outer: None } => {
                    if let TrackSource::Instrument(source) = &mut prepared[track] {
                        source.instrument.bind_hosted_cv(parameter, link.base);
                        if matches!(
                            source.instrument,
                            crate::rack::TrackInstrument::Leaf(_)
                                | crate::rack::TrackInstrument::Custom(_)
                        ) {
                            source.automation.driven_by_cv(parameter as usize);
                        }
                    }
                }
                Endpoint::InstrumentMidi { track, chain, slot } => {
                    if let TrackSource::Instrument(source) = &mut prepared[track] {
                        source
                            .automation
                            .chain_driven_by_cv(chain, Some(slot), parameter as usize);
                    }
                }
                Endpoint::ChainInstrument {
                    track,
                    outer: None,
                    chain,
                }
                | Endpoint::InstrumentParameter {
                    track,
                    outer: Some(chain),
                } => {
                    if let TrackSource::Instrument(source) = &mut prepared[track] {
                        source
                            .automation
                            .chain_driven_by_cv(chain, None, parameter as usize);
                    }
                }
                _ => {}
            }
        }

        if modulators.is_empty() && links.is_empty() {
            return Ok(None);
        }
        let mut cables: HashMap<usize, Vec<Cable>> = HashMap::new();
        for link in &links {
            let Address {
                endpoint,
                parameter,
            } = ports[link.target].address;
            let parameter = parameter as usize;
            let range = link.reach(&modulators, ports[link.target].range);
            let (track, outer, chain, midi) = match endpoint {
                Endpoint::InstrumentParameter { track, outer } => (track, outer, None, None),
                Endpoint::ChainInstrument {
                    track,
                    outer,
                    chain,
                } => (track, outer, Some(chain), None),
                Endpoint::InstrumentMidi { track, chain, slot } => {
                    (track, None, Some(chain), Some(slot))
                }
                Endpoint::Midi {
                    track,
                    device,
                    child,
                } => {
                    let row = &tracks[track]["midiEffects"][device];
                    let rack = (row["kind"] == 6)
                        .then(|| rack::load(doc, row, RackKind::Midi, "CV MIDI rack"))
                        .transpose()?;
                    if let TrackSource::Instrument(source) = &mut prepared[track] {
                        let chain = &mut source.chain;
                        chain.reserve_cv(device, child, parameter, range, rack.as_ref());
                    }
                    continue;
                }
                Endpoint::Audio { .. } | Endpoint::InstrumentAudio { .. } => continue,
            };
            cables.entry(track).or_default().push(Cable {
                outer,
                chain,
                midi,
                parameter,
                range,
            });
        }
        for (track, cables) in cables {
            if let TrackSource::Instrument(source) = &mut prepared[track] {
                source.automation.reserve_cables(
                    doc,
                    &tracks[track],
                    &source.instrument,
                    &cables,
                    sample_rate,
                )?;
            }
        }
        for port in &mut ports {
            port.affected = std::mem::take(&mut port.mapped)
                .into_iter()
                .filter_map(|(address, mapping)| Some((*port_indices.get(&address)?, mapping)))
                .collect();
        }
        effects.reserve_cv_writes(
            links
                .iter()
                .filter(|link| {
                    matches!(ports[link.target].address.endpoint, Endpoint::Audio { .. })
                })
                .count(),
        );
        let mut indices_to_watch: Vec<_> = links.iter().map(|link| link.target).collect();
        indices_to_watch.sort_unstable();
        indices_to_watch.dedup();
        let targets = indices_to_watch
            .into_iter()
            .filter_map(|index| {
                let address = ports[index].address;
                let (track, slot) = match address.endpoint {
                    Endpoint::Audio {
                        insert:
                            EffectId {
                                node: NodeId::Track(track),
                                slot: Some(slot),
                            },
                        child: None,
                    } => (track, Some(slot)),
                    Endpoint::InstrumentParameter { track, outer: None } => (track, None),
                    _ => return None,
                };
                Some((
                    index,
                    CvParameterObserver {
                        track,
                        slot,
                        parameter: address.parameter,
                        value: Arc::new(AtomicU32::new(f32::NAN.to_bits())),
                    },
                ))
            })
            .collect();
        let values = ports.iter().map(|port| port.initial).collect();
        let program = Program::new(
            modulators,
            links,
            ports.iter().map(|port| port.range).collect(),
        )
        .map_err(|error| invalid(error.to_string()))?;
        Ok(Some(Self {
            program,
            indices,
            ports,
            values,
            targets,
            timing: Timing::default(),
            interval: None,
            segment: None,
            level,
            midi,
            beat: 0.0,
            seconds: 0.0,
        }))
    }

    pub(crate) fn drives_audio(
        &self,
        insert: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> bool {
        let target = Address {
            endpoint: Endpoint::Audio { insert, child },
            parameter,
        };
        self.ports
            .iter()
            .any(|port| port.address == target || port.mapped.iter().any(|&(a, _)| a == target))
    }

    pub(crate) fn drives_instrument_macro(&self, track: usize, parameter: usize) -> bool {
        let target = Address {
            endpoint: Endpoint::InstrumentParameter { track, outer: None },
            parameter: parameter as u32,
        };
        self.ports
            .iter()
            .any(|port| port.address == target || port.mapped.iter().any(|&(a, _)| a == target))
    }

    pub(crate) fn drives_instrument_audio(
        &self,
        track: usize,
        address: ndms_racks::HostedEffectAddress,
        parameter: u32,
    ) -> bool {
        let target = Address {
            endpoint: Endpoint::InstrumentAudio {
                track,
                outer: address.drum,
                chain: address.chain,
                slot: address.slot,
            },
            parameter,
        };
        self.ports
            .iter()
            .any(|port| port.address == target || port.mapped.iter().any(|&(a, _)| a == target))
    }

    /// Keep envelopes and held notes by strip and modulator ID. The closure finds a strip of
    /// this graph in the previous one, counting Master as the last.
    /// Nota copies the same values (automation/Modulation.cpp 31-60).
    pub(crate) fn continue_from(
        &mut self,
        previous: &mut Self,
        strip_before: impl Fn(usize) -> Option<usize>,
    ) {
        self.timing = std::mem::take(&mut previous.timing);
        self.interval = previous.interval;
        self.beat = previous.beat;
        self.seconds = previous.seconds;
        for (&(strip, id), &index) in &self.indices {
            if let Some(from) = strip_before(strip)
                && let Some(&from) = previous.indices.get(&(from, id))
            {
                (self.program).continue_modulator(index, &previous.program, from);
            }
        }
        for (strip, level) in self.level.iter_mut().enumerate() {
            if let Some(level) = level
                && let Some(from) = strip_before(strip)
                && let Some(old) = previous.level[from]
            {
                *level = old;
            }
        }
        for (track, signals) in self.midi.iter_mut().enumerate() {
            if let Some(signals) = signals
                && let Some(from) = strip_before(track)
                && let Some(old) = &mut previous.midi[from]
            {
                *signals = std::mem::take(old);
            }
        }
    }

    /// Frames left in the current CV control interval, when the graph has links.
    /// Whether a modulator of the track, or a link from or to one of its devices,
    /// needs the current block.
    pub(crate) fn reaches(&self, track: usize) -> bool {
        self.level[track].is_some()
            || self.midi[track].is_some()
            || self.indices.keys().any(|&(strip, _)| strip == track)
            || self.ports.iter().any(|port| {
                std::iter::once(&port.address)
                    .chain(port.mapped.iter().map(|(address, _)| address))
                    .any(|address| address.endpoint.track() == Some(track))
            })
    }

    /// Frames before the next control interval starts.
    pub(crate) fn interval_after(&self) -> Option<usize> {
        self.interval.map(|(_, after)| after)
    }

    pub(crate) fn interval_left(&self) -> Option<usize> {
        self.interval.map(|(left, _)| left)
    }

    /// The host calls again: the next frame begins a render segment. Control intervals carry over.
    pub(crate) fn restart_segments(&mut self) {
        self.segment = None;
    }

    pub(crate) fn chase(&mut self) {
        self.timing = Timing::default();
        self.restart_segments();
        for (_, target) in &self.targets {
            target.value.store(f32::NAN.to_bits(), Ordering::Relaxed);
        }
        for signal in self.midi.iter_mut().flatten() {
            *signal = MidiSignals::default();
        }
    }

    pub(crate) fn reset(&mut self, clear_scope_history: bool) {
        self.chase();
        self.program.reset_state(clear_scope_history);
        self.level
            .iter_mut()
            .flatten()
            .for_each(|level| *level = 0.0);
        for (out, port) in self.values.iter_mut().zip(&self.ports) {
            *out = port.initial;
        }
    }

    /// Update and apply the modulators for up to `limit` frames, of the `left` frames before the
    /// host call or loop pass ends. Returns how many frames these values hold for.
    pub(crate) fn begin(
        &mut self,
        frame: u64,
        (left, limit): (usize, usize),
        (tempo, rolling): (&TempoMap, bool),
        rate: f64,
        effects: &mut Effects,
        tracks: &mut [TrackSource],
    ) -> usize {
        // Nota applies CV once per render segment, which a tempo change ends as well.
        let held = self.segment.filter(|segment| frame < segment.end);
        let segment = held.unwrap_or_else(|| {
            let call = HostCall {
                start: frame,
                end: frame.saturating_add((left as u64).min(MAX_SEGMENT_FRAMES)),
            };
            CvSegment {
                end: (call.around(rolling.then_some((tempo, rate)), frame, 1)).end,
                beat: tempo.beat_at_sample(frame as f64, rate),
                seconds: frame as f64 / rate,
            }
        });
        let begins = held.is_none();
        let CvSegment { end, beat, seconds } = segment;
        self.segment = Some(segment);
        let span = (end - frame) as usize;
        let limit = limit.min(span);
        let (frames, tick, control_beat, control_sec, update_frames) = if self.program.has_links() {
            let span = self.timing.segment(limit, false, beat, seconds);
            let left = match self.interval {
                Some((_, left)) if !span.tick => left,
                _ => CONTROL_FRAMES,
            };
            self.segment = Some(CvSegment {
                end: end.min(frame.saturating_add(left as u64)),
                ..segment
            });
            self.interval = Some((left, left - span.frames));
            (
                span.frames,
                span.tick,
                span.beat,
                span.seconds,
                CONTROL_FRAMES,
            )
        } else {
            (limit, begins, beat, seconds, span)
        };
        if tick {
            let (level, midi) = (&self.level, &self.midi);
            self.program.update(
                control_beat,
                control_sec,
                update_frames as f64 / rate,
                |index| {
                    let state = midi.get(index).and_then(Option::as_ref);
                    Signals {
                        level: level[index].unwrap_or(0.0),
                        midi_gate: state.is_some_and(|state| state.held > 0),
                        midi_velocity: state.map_or(0.0, |state| state.velocity),
                        midi_note: state.map_or(0.0, |state| state.note),
                    }
                },
            );
        }
        self.beat = control_beat;
        self.seconds = control_sec;
        for (value, port) in self.values.iter_mut().zip(&self.ports) {
            match &port.feed {
                Feed::Parameter(Some(lane)) => {
                    *value = lane.value_at(beat).clamp(port.range.min, port.range.max);
                }
                Feed::Output(_) if begins => {
                    *value = port.address.output(effects, tracks).unwrap_or(port.initial);
                }
                _ => {}
            }
        }
        effects.clear_cv_writes();
        self.program
            .apply_with(
                &mut self.values,
                control_beat,
                control_sec,
                |target, value, values| {
                    let port = &self.ports[target];
                    let parameter = port.address.parameter;
                    match port.address.endpoint {
                        Endpoint::Audio { insert, child } => {
                            effects.set_cv(insert, child, parameter, value)
                        }
                        Endpoint::InstrumentAudio {
                            track,
                            outer,
                            chain,
                            slot,
                        } => {
                            if let TrackSource::Instrument(source) = &mut tracks[track]
                                && let Some(rack) = source.instrument.rack_mut(outer)
                            {
                                rack.set_chain_effect_cv(chain, slot, parameter, value);
                            }
                        }
                        Endpoint::Midi {
                            track,
                            device,
                            child,
                        } => {
                            if let TrackSource::Instrument(source) = &mut tracks[track] {
                                source
                                    .chain
                                    .set_cv(device, child, parameter as usize, value);
                            }
                        }
                        Endpoint::InstrumentMidi { track, chain, slot } => {
                            if let TrackSource::Instrument(source) = &mut tracks[track]
                                && let Some(rack) = source.instrument.rack_mut(None)
                            {
                                rack.set_chain_midi_parameter(
                                    chain,
                                    slot,
                                    parameter as usize,
                                    value,
                                );
                            }
                        }
                        Endpoint::ChainInstrument {
                            track,
                            outer,
                            chain,
                        } => {
                            if let TrackSource::Instrument(source) = &mut tracks[track]
                                && let Some(rack) = source.instrument.rack_mut(outer)
                            {
                                rack.set_chain_instrument_parameter(
                                    chain,
                                    parameter as usize,
                                    value,
                                );
                            }
                        }
                        Endpoint::InstrumentParameter { track, outer } => {
                            if let TrackSource::Instrument(source) = &mut tracks[track] {
                                source.instrument.set_cv_parameter(outer, parameter, value);
                            }
                        }
                    }
                    for &(index, mapping) in &port.affected {
                        let range = self.ports[index].range;
                        values[index] = mapping.value(value).clamp(range.min, range.max);
                    }
                },
            )
            .expect("one prepared value per CV parameter");
        for (index, target) in &self.targets {
            target
                .value
                .store(self.values[*index].to_bits(), Ordering::Relaxed);
        }
        frames
    }

    pub(crate) fn observers(&self, tracks: usize) -> Vec<ModulatorObservers> {
        let mut readers: Vec<_> = self
            .indices
            .iter()
            .map(|(&(strip, id), &index)| {
                (
                    index,
                    ModulatorObservers {
                        node: node_id(strip, tracks),
                        id,
                        value: self
                            .program
                            .value_observer(index)
                            .expect("prepared modulator"),
                        scope: self.program.scope_observer(index),
                    },
                )
            })
            .collect();
        readers.sort_unstable_by_key(|(index, _)| *index);
        readers.into_iter().map(|(_, reader)| reader).collect()
    }

    pub(crate) fn audio_parameter(
        &self,
        insert: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<f32> {
        let audio = Endpoint::Audio { insert, child };
        let nested = match (insert.node, child) {
            (NodeId::Track(track), Some((chain, slot))) => Some(Endpoint::InstrumentAudio {
                track,
                outer: insert.slot,
                chain,
                slot,
            }),
            _ => None,
        };
        self.ports
            .iter()
            .position(|port| {
                port.address.parameter == parameter
                    && (port.address.endpoint == audio || Some(port.address.endpoint) == nested)
            })
            .map(|index| self.values[index])
    }

    pub(crate) fn instrument_audio_parameter(
        &self,
        track: usize,
        outer: usize,
        chain: usize,
        slot: usize,
        parameter: u32,
    ) -> Option<f32> {
        let endpoint = Endpoint::InstrumentAudio {
            track,
            outer: Some(outer),
            chain,
            slot,
        };
        self.ports
            .iter()
            .position(|port| {
                port.address
                    == Address {
                        endpoint,
                        parameter,
                    }
            })
            .map(|index| self.values[index])
    }

    pub(crate) fn value(&self, strip: usize, id: i32) -> Option<f32> {
        self.program
            .value(*self.indices.get(&(strip, id))?, self.beat, self.seconds)
    }

    pub(crate) fn bind_scope_history(
        &mut self,
        strip: usize,
        id: i32,
        history: ScopeObserver,
    ) -> bool {
        self.indices
            .get(&(strip, id))
            .is_some_and(|&index| self.program.bind_scope_history(index, history))
    }

    pub(crate) fn scope(&self, strip: usize, id: i32, out: &mut [ScopeSample]) -> usize {
        self.indices
            .get(&(strip, id))
            .map_or(0, |&index| self.program.read_scope(index, out))
    }
}

pub(crate) fn rms(frames: &[Frame]) -> f32 {
    if frames.is_empty() {
        return 0.0;
    }
    let [left, right] = frames.iter().fold([0.0_f64; 2], |[left, right], [l, r]| {
        [left + f64::from(*l).powi(2), right + f64::from(*r).powi(2)]
    });
    let count = frames.len() as f64;
    (0.5 * ((left / count).sqrt() + (right / count).sqrt())) as f32
}

pub(crate) fn without_cv_links(
    doc: &ProjectDocument,
) -> Result<Option<ProjectDocument>, RenderError> {
    let root = doc.manifest();
    if !rows(root, "tracks")?
        .iter()
        .chain(std::iter::once(&root["master"]))
        .any(|strip| {
            strip["cvLinks"]
                .as_array()
                .is_some_and(|links| !links.is_empty())
        })
    {
        return Ok(None);
    }
    let mut manifest = root.clone();
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks {
            if let Some(track) = track.as_object_mut() {
                track.remove("cvLinks");
            }
        }
    }
    if let Some(master) = manifest.get_mut("master").and_then(Value::as_object_mut) {
        master.remove("cvLinks");
    }
    doc.with_manifest(manifest)
        .map(Some)
        .map_err(|error| invalid(error.to_string()))
}

/// What a notice calls a saved CV link.
const CABLE: &str = "CV cable";

fn strip_name(node: NodeId) -> String {
    match node {
        NodeId::Track(index) => format!("Track {}", index + 1),
        NodeId::Master => "Master".into(),
    }
}

fn node_id(index: usize, tracks: usize) -> NodeId {
    if index == tracks {
        NodeId::Master
    } else {
        NodeId::Track(index)
    }
}

fn address(
    node: NodeId,
    kind: i32,
    device: i32,
    chain: Option<i32>,
    slot: Option<i32>,
    parameter: i32,
) -> Result<Address, RenderError> {
    let chain = chain
        .filter(|&index| index != -1)
        .map(usize::try_from)
        .transpose()
        .map_err(|_| invalid("invalid CV chain index"))?;
    let slot = match (kind, slot) {
        (_, None | Some(-1)) => None,
        (2, Some(index @ ..=-1000)) => Some((-1000 - index) as usize),
        (0, Some(index @ 0..)) => Some(index as usize),
        _ => return Err(invalid("invalid CV child index")),
    };
    let instrument = || match node {
        NodeId::Track(track) => Ok(track),
        NodeId::Master => Err(invalid("CV instrument target on Master")),
    };
    let outer = || match device {
        -1 => Ok(None),
        ..=-100000 => Ok(Some((-100000_i64 - i64::from(device)) as usize)),
        _ => Err(invalid("invalid CV instrument rack host")),
    };
    let endpoint = match (kind, chain, slot) {
        (0, chain, slot) if device >= 0 && chain.is_some() == slot.is_some() => Endpoint::Audio {
            insert: EffectId {
                node,
                slot: Some(device as usize),
            },
            child: chain.zip(slot),
        },
        (0, Some(chain), Some(slot)) => Endpoint::InstrumentAudio {
            track: instrument()?,
            outer: outer()?,
            chain,
            slot,
        },
        (1, None, None) if device == -1 => Endpoint::InstrumentParameter {
            track: instrument()?,
            outer: None,
        },
        (1, Some(chain), None) => Endpoint::ChainInstrument {
            track: instrument()?,
            outer: outer()?,
            chain,
        },
        (2, None, None) if device >= 0 => Endpoint::Midi {
            track: instrument()?,
            device: device as usize,
            child: None,
        },
        (2, Some(chain), Some(slot)) if device == -1 => Endpoint::InstrumentMidi {
            track: instrument()?,
            chain,
            slot,
        },
        (2, Some(chain), Some(slot)) if (-99_999..=-1000).contains(&device) => Endpoint::Midi {
            track: instrument()?,
            device: (-1000 - device) as usize,
            child: Some((chain, slot)),
        },
        _ => return Err(invalid("invalid CV parameter path")),
    };
    Ok(Address {
        endpoint,
        parameter: u32::try_from(parameter).map_err(|_| invalid("invalid CV parameter index"))?,
    })
}

fn inactive_custom(root: &Value, address: Address) -> bool {
    let (device, kind, code) = match address.endpoint {
        Endpoint::Audio {
            insert,
            child: None,
        } => {
            let strip = match insert.node {
                NodeId::Master => &root["master"],
                NodeId::Track(track) => &root["tracks"][track],
            };
            (
                &strip["devices"][insert.slot.expect("audio slot")],
                "builtinKind",
                28,
            )
        }
        Endpoint::InstrumentParameter { track, outer: None } => {
            (&root["tracks"][track]["instrument"], "kind", 20)
        }
        Endpoint::Midi {
            track,
            device,
            child: None,
        } => (&root["tracks"][track]["midiEffects"][device], "kind", 7),
        _ => return false,
    };
    device[kind].as_i64() == Some(code)
        && (device["ndmsCustomDisabled"].as_bool() == Some(true)
            || device["bypassed"].as_bool() == Some(true))
}

struct PortResolver<'a> {
    doc: &'a ProjectDocument,
    effects: &'a Effects,
    prepared: &'a [TrackSource],
    rack_states: HashMap<(NodeId, Option<usize>), RackState>,
}

impl PortResolver<'_> {
    fn node(&self, node: NodeId) -> Result<&Value, RenderError> {
        let manifest = self.doc.manifest();
        match node {
            NodeId::Master => Ok(&manifest["master"]),
            NodeId::Track(index) => rows(manifest, "tracks")?
                .get(index)
                .ok_or_else(|| invalid("missing CV track")),
        }
    }

    fn rack_state(
        &mut self,
        node: NodeId,
        insert: Option<usize>,
    ) -> Result<&RackState, RenderError> {
        let key = (node, insert);
        if !self.rack_states.contains_key(&key) {
            let node = self.node(node)?;
            let (row, kind) = if let Some(slot) = insert {
                let row = rows(node, "devices")?
                    .get(slot)
                    .ok_or_else(|| invalid("missing CV rack"))?;
                if row["builtinKind"].as_i64() != Some(5) {
                    return Err(invalid("CV audio host is not a rack"));
                }
                (row, RackKind::Audio)
            } else {
                let row = &node["instrument"];
                let kind = match row["kind"].as_i64() {
                    Some(3) => RackKind::Instrument,
                    Some(4) => RackKind::Drum,
                    _ => {
                        return Err(unsupported(
                            "instrument parameter without a prepared rack macro",
                        ));
                    }
                };
                (row, kind)
            };
            let mut state = rack::load(self.doc, row, kind, "CV rack")?;
            state
                .apply_initial_macros()
                .map_err(|source| rack::error("CV rack", source))?;
            self.rack_states.insert(key, state);
        }
        Ok(&self.rack_states[&key])
    }

    fn instrument_rack(
        &self,
        track: usize,
        outer: Option<usize>,
    ) -> Option<&ndms_racks::InstrumentRack> {
        match self.prepared.get(track)? {
            TrackSource::Instrument(source) => source.instrument.rack(outer),
            _ => None,
        }
    }

    /// Why a cable to a control that exists was skipped. None when its device is gone.
    fn notice(&self, address: Address) -> Option<String> {
        let parameter = address.parameter;
        let (location, control) = match address.endpoint {
            Endpoint::Audio { insert, child } => (
                format!("{}, insert {}", strip_name(insert.node), insert.slot? + 1),
                self.effects.control_name(insert, child, parameter)?,
            ),
            Endpoint::InstrumentAudio {
                track,
                outer,
                chain,
                slot,
            } => (
                format!("Track {}, chain {}", track + 1, chain + 1),
                self.instrument_rack(track, outer)?
                    .chain_control_name(chain, slot, parameter)?,
            ),
            _ => return None,
        };
        Some(crate::skipped::fixed(&location, &control, CABLE))
    }

    fn read(&mut self, address: Address) -> Result<Port, RenderError> {
        let parameter = address.parameter;
        let ((range, initial), lane, mapped) = match address.endpoint {
            Endpoint::Audio {
                insert,
                child: None,
            } => {
                let slot = insert.slot.expect("prepared audio insert");
                let node = self.node(insert.node)?;
                let device = rows(node, "devices")?
                    .get(slot)
                    .ok_or_else(|| invalid("missing CV device"))?;
                let normalized = self.effects.cv_default(insert, None, parameter);
                let kind = match device["builtinKind"].as_i64() {
                    // EngineCvTopology.cpp:77-85 offers every control of a plug-in effect.
                    Some(-1) if let Some(initial) = normalized => {
                        return Ok(Port::normalized(address, initial));
                    }
                    Some(kind) => u32::try_from(kind)
                        .map_err(|_| unsupported("hosted effect parameter endpoint"))?,
                    None if device["builtinKind"].is_null() => 0,
                    _ => return Err(invalid("invalid CV device kind")),
                };
                if let Some(output) = CvOutput::from_parameter(kind, parameter as usize) {
                    return Ok(Port::output(address, output));
                }
                if device["bypassed"].as_bool() != Some(true)
                    && !self.effects.supports_cv(insert, None, parameter)
                {
                    return Err(unsupported("non-modulatable audio insert parameter"));
                }
                let authored = device["params"]
                    .get(parameter as usize)
                    .and_then(Value::as_f64)
                    .map(|n| n as f32);
                (
                    if kind == 28 {
                        let initial = normalized
                            .ok_or_else(|| invalid("invalid Custom audio CV parameter index"))?;
                        (Parameter { min: 0.0, max: 1.0 }, initial)
                    } else {
                        audio_port(kind, parameter, authored)?
                    },
                    lane(node, 2, slot, parameter)?,
                    Vec::new(),
                )
            }
            Endpoint::Audio {
                insert,
                child: Some((chain, slot)),
            } => {
                let child = Some((chain, slot));
                if let Some(initial) = self.effects.cv_default(insert, child, parameter) {
                    return Ok(Port::normalized(address, initial));
                }
                let supported = self.effects.supports_cv(insert, child, parameter);
                let state = self.rack_state(insert.node, insert.slot)?;
                let device = child_audio(state, chain, slot)?;
                if let Some(output) =
                    CvOutput::from_parameter(device.kind as u32, parameter as usize)
                {
                    return Ok(Port::output(address, output));
                }
                if !supported {
                    return Err(unsupported("non-modulatable audio rack child parameter"));
                }
                (audio_child_port(device, parameter)?, None, Vec::new())
            }
            Endpoint::InstrumentAudio {
                track,
                outer,
                chain,
                slot,
            } => {
                let rack = self.instrument_rack(track, outer);
                if let Some(initial) =
                    rack.and_then(|rack| rack.chain_effect_cv_default(chain, slot, parameter))
                {
                    return Ok(Port::normalized(address, initial));
                }
                let supported =
                    rack.is_some_and(|rack| rack.supports_chain_parameter(chain, slot, parameter));
                let state = nested_state(self.rack_state(NodeId::Track(track), None)?, outer)?;
                let device = child_audio(state, chain, slot)?;
                if let Some(output) =
                    CvOutput::from_parameter(device.kind as u32, parameter as usize)
                {
                    return Ok(Port::output(address, output));
                }
                if !supported {
                    return Err(unsupported(
                        "non-modulatable instrument rack child parameter",
                    ));
                }
                (audio_child_port(device, parameter)?, None, Vec::new())
            }
            Endpoint::InstrumentMidi { track, chain, slot } => {
                if self.instrument_rack(track, None).is_none() {
                    return Err(invalid("missing CV instrument rack"));
                }
                let state = self.rack_state(NodeId::Track(track), None)?;
                (
                    midi_child_port(state, chain, slot, parameter as usize)?,
                    None,
                    Vec::new(),
                )
            }
            Endpoint::Midi {
                track,
                device,
                child,
            } => {
                let Some(TrackSource::Instrument(source)) = self.prepared.get(track) else {
                    return Err(invalid("missing CV MIDI track"));
                };
                let track = self.node(NodeId::Track(track))?;
                let row = rows(track, "midiEffects")?
                    .get(device)
                    .ok_or_else(|| invalid("missing CV MIDI device"))?;
                let kind = row["kind"]
                    .as_u64()
                    .ok_or_else(|| invalid("invalid CV MIDI kind"))?
                    as usize;
                let parameter = parameter as usize;
                let value = if let Some((chain, slot)) = child {
                    if kind != 6 {
                        return Err(invalid("CV MIDI host is not a rack"));
                    }
                    let state = rack::load(self.doc, row, RackKind::Midi, "CV MIDI rack")?;
                    midi_child_port(&state, chain, slot, parameter)?
                } else if kind == 7 {
                    let initial = source
                        .chain
                        .custom_cv_value(device, parameter as u32)
                        .ok_or_else(|| invalid("invalid Custom MIDI CV parameter index"))?;
                    (Parameter { min: 0.0, max: 1.0 }, initial)
                } else if kind == 6 {
                    let state = rack::load(self.doc, row, RackKind::Midi, "CV MIDI rack")?;
                    let initial = state
                        .midi_cv_macro(parameter)
                        .ok_or_else(|| unsupported("invalid or unavailable CV MIDI rack macro"))?;
                    (Parameter { min: 0.0, max: 1.0 }, initial)
                } else {
                    let values = ndms_midi_effects::parameter_values(row).map_err(|source| {
                        RenderError::MidiEffects {
                            location: "CV MIDI device".into(),
                            source,
                        }
                    })?;
                    midi_port(kind, parameter, &values)?
                };
                let lane = if child.is_none() {
                    lane(track, 4, device, parameter as u32)?
                } else {
                    None
                };
                (value, lane, Vec::new())
            }
            Endpoint::ChainInstrument {
                track,
                outer,
                chain,
            } => {
                if outer.is_none() && self.instrument_rack(track, Some(chain)).is_some() {
                    return self.read(Address {
                        endpoint: Endpoint::InstrumentParameter {
                            track,
                            outer: Some(chain),
                        },
                        parameter,
                    });
                }
                let rack = self
                    .instrument_rack(track, outer)
                    .ok_or_else(|| invalid("missing CV instrument rack"))?;
                let hosted = rack.chain_hosted_cv_default(chain, parameter);
                let state = nested_state(self.rack_state(NodeId::Track(track), None)?, outer)?;
                let child = &state
                    .chains
                    .get(chain)
                    .ok_or_else(|| invalid("missing CV instrument chain"))?
                    .instrument;
                let index = parameter as usize;
                let initial = if let Some(initial) = hosted {
                    initial
                } else {
                    if !child.plugin_id.is_empty()
                        || ndms_instruments::cv_parameter_id(child.kind, index).is_none()
                    {
                        return Err(unsupported("non-modulatable rack instrument parameter"));
                    }
                    let values = ndms_instruments::parameter_values(
                        child.kind,
                        child.payload.bytes().filter(|data| !data.is_empty()),
                    )
                    .map_err(|source| RenderError::Instrument {
                        location: "CV rack instrument".into(),
                        source,
                    })?;
                    *values
                        .get(index)
                        .ok_or_else(|| invalid("invalid CV rack instrument parameter"))?
                };
                (
                    (Parameter { min: 0.0, max: 1.0 }, initial.clamp(0.0, 1.0)),
                    None,
                    Vec::new(),
                )
            }
            Endpoint::InstrumentParameter { track, outer }
                if outer.is_none()
                    && let Some(TrackSource::Instrument(source)) = self.prepared.get(track)
                    && let Some(custom) = source.instrument.custom_device() =>
            {
                let initial = custom
                    .normalized_parameter(parameter)
                    .ok_or_else(|| invalid("invalid Custom instrument CV parameter index"))?;
                (
                    (Parameter { min: 0.0, max: 1.0 }, initial),
                    None,
                    Vec::new(),
                )
            }
            Endpoint::InstrumentParameter { track, outer: None }
                if let Some(TrackSource::Instrument(source)) = self.prepared.get(track)
                    && let Some(initial) = source.instrument.hosted_cv_default(parameter) =>
            {
                (
                    (Parameter { min: 0.0, max: 1.0 }, initial),
                    None,
                    Vec::new(),
                )
            }
            Endpoint::InstrumentParameter { track, outer: None }
                if matches!(
                    self.prepared.get(track),
                    Some(TrackSource::Instrument(source))
                        if matches!(source.instrument, crate::rack::TrackInstrument::Leaf(_))
                ) =>
            {
                let row = &self.node(NodeId::Track(track))?["instrument"];
                let kind = row["kind"]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok());
                let index = parameter as usize;
                if kind
                    .and_then(|kind| ndms_instruments::cv_parameter_id(kind, index))
                    .is_none()
                {
                    return Err(unsupported("non-modulatable built-in instrument parameter"));
                }
                let values =
                    ndms_instruments::read_parameter_values(self.doc, row).map_err(|source| {
                        RenderError::Instrument {
                            location: "CV instrument".into(),
                            source,
                        }
                    })?;
                let initial = *values
                    .get(index)
                    .ok_or_else(|| invalid("invalid built-in instrument CV parameter index"))?;
                (
                    (Parameter { min: 0.0, max: 1.0 }, initial.clamp(0.0, 1.0)),
                    None,
                    Vec::new(),
                )
            }
            Endpoint::InstrumentParameter { track, outer } => {
                let supported = self
                    .instrument_rack(track, outer)
                    .is_some_and(|rack| rack.supports_macro(parameter as usize));
                let state = nested_state(self.rack_state(NodeId::Track(track), None)?, outer)?;
                if !supported {
                    return Err(unsupported(
                        "instrument rack macro uses an unavailable parameter",
                    ));
                }
                let initial = *state
                    .macro_values
                    .get(parameter as usize)
                    .ok_or_else(|| invalid("invalid CV macro index"))?;
                let mapped = state
                    .mappings
                    .iter()
                    .filter_map(|mapping| {
                        if mapping.macro_index != parameter as i32 {
                            return None;
                        }
                        let chain = usize::try_from(mapping.chain).ok()?;
                        let slot = usize::try_from(mapping.device).ok()?;
                        let parameter = u32::try_from(mapping.parameter).ok()?;
                        Some((
                            Address {
                                endpoint: Endpoint::InstrumentAudio {
                                    track,
                                    outer,
                                    chain,
                                    slot,
                                },
                                parameter,
                            },
                            *mapping,
                        ))
                    })
                    .collect();
                ((Parameter { min: 0.0, max: 1.0 }, initial), None, mapped)
            }
        };
        Ok(Port {
            address,
            range,
            initial,
            feed: Feed::Parameter(lane),
            mapped,
            affected: Vec::new(),
        })
    }
}

fn nested_state(state: &RackState, outer: Option<usize>) -> Result<&RackState, RenderError> {
    match outer {
        None => Ok(state),
        Some(outer) => state
            .chains
            .get(outer)
            .and_then(|branch| branch.instrument.payload.rack())
            .ok_or_else(|| invalid("missing nested Drum rack")),
    }
}

fn child_audio(
    state: &RackState,
    chain: usize,
    slot: usize,
) -> Result<&ndms_racks::Child, RenderError> {
    state
        .chains
        .get(chain)
        .and_then(|chain| chain.effects.get(slot))
        .ok_or_else(|| invalid("missing CV rack child"))
}

fn audio_child_port(
    child: &ndms_racks::Child,
    parameter: u32,
) -> Result<(Parameter, f32), RenderError> {
    let kind = u32::try_from(child.kind)
        .map_err(|_| unsupported("hosted rack effect parameter endpoint"))?;
    audio_port(
        kind,
        parameter,
        child.params.get(parameter as usize).copied(),
    )
}

fn audio_port(
    kind: u32,
    parameter: u32,
    authored: Option<f32>,
) -> Result<(Parameter, f32), RenderError> {
    // Device.h:112 and RenderRoutingPlan.cpp:176, 204: only a latency setting refuses a cable.
    // The ports of the patch view hide the editor's own controls (EngineCvTopology.cpp:81).
    let info = builtin_parameters(kind)
        .and_then(|params| params.get(parameter as usize))
        .filter(|_| builtin_parameter_mappable_with(kind, parameter as usize))
        .ok_or_else(|| unsupported("non-modulatable audio insert parameter"))?;
    let initial = authored
        .unwrap_or(info.default)
        .clamp(info.minimum, info.maximum);
    Ok((
        Parameter {
            min: info.minimum,
            max: info.maximum,
        },
        initial,
    ))
}

fn midi_child_port(
    state: &RackState,
    chain: usize,
    slot: usize,
    parameter: usize,
) -> Result<(Parameter, f32), RenderError> {
    let child = state
        .chains
        .get(chain)
        .and_then(|chain| chain.midi.get(slot))
        .ok_or_else(|| invalid("missing CV MIDI child"))?;
    midi_port(child.kind as usize, parameter, &child.params)
}

fn midi_port(kind: usize, index: usize, values: &[f32]) -> Result<(Parameter, f32), RenderError> {
    let info = MidiEffectKind::ALL
        .get(kind)
        .ok_or_else(|| unsupported("MIDI effect parameter target"))?
        .cv_parameter(index)
        .ok_or_else(|| unsupported("MIDI effect parameter is display-only"))?;
    let initial = values.get(index).copied().unwrap_or(info.default);
    Ok((
        Parameter {
            min: info.min,
            max: info.max,
        },
        initial.clamp(info.min, info.max),
    ))
}

fn lane(
    node: &Value,
    target: i64,
    slot: usize,
    parameter: u32,
) -> Result<Option<Automation>, RenderError> {
    let suppressible = target == 4 || node["devices"][slot]["builtinKind"] == 28;
    rows(node, "automation")?
        .iter()
        .rev()
        .find(|lane| {
            lane["target"].as_i64() == Some(target)
                && (!suppressible || lane["suppressRead"].as_bool() != Some(true))
                && lane["deviceIndex"].as_u64() == Some(slot as u64)
                && lane["paramIndex"].as_u64() == Some(u64::from(parameter))
                && lane["points"]
                    .as_array()
                    .is_some_and(|points| !points.is_empty())
        })
        .map(|lane| {
            Automation::new(decode(&lane["points"], "CV source automation points")?)
                .map_err(|error| invalid(error.to_string()))
        })
        .transpose()
}

fn rows<'a>(owner: &'a Value, key: &str) -> Result<&'a [Value], RenderError> {
    match &owner[key] {
        Value::Null => Ok(&[]),
        Value::Array(rows) => Ok(rows),
        _ => Err(invalid(format!("invalid {key} array"))),
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: &Value, label: &str) -> Result<T, RenderError> {
    serde_json::from_value(value.clone()).map_err(|error| invalid(format!("{label}: {error}")))
}

fn invalid(reason: impl Into<String>) -> RenderError {
    RenderError::InvalidSetting(reason.into())
}

fn unsupported(reason: &str) -> RenderError {
    RenderError::Unsupported {
        location: "CV routing".into(),
        feature: reason.into(),
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AuthoredModulator {
    id: i32,
    kind: i32,
    waveform: i32,
    tempo_sync: bool,
    rate_hz: f32,
    rate_sync_beats: f32,
    depth: f32,
    phase: f32,
    attack: f32,
    decay: f32,
    release: f32,
    sustain: f32,
    math_offset: f32,
    input_a: i32,
    input_b: i32,
}

impl Default for AuthoredModulator {
    fn default() -> Self {
        let defaults = Modulator::default();
        Self {
            id: -1,
            kind: 0,
            waveform: 0,
            tempo_sync: defaults.tempo_sync,
            rate_hz: defaults.rate_hz,
            rate_sync_beats: defaults.rate_beats,
            depth: defaults.depth,
            phase: defaults.phase,
            attack: defaults.attack_ms,
            decay: defaults.decay_ms,
            release: defaults.release_ms,
            sustain: defaults.sustain,
            math_offset: 0.0,
            input_a: -1,
            input_b: -1,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AuthoredLink {
    source: i32,
    source_kind: i32,
    source_device: i32,
    source_param: i32,
    source_chain: Option<i32>,
    source_slot: Option<i32>,
    target_kind: i32,
    target_track: i32,
    device: i32,
    param: i32,
    target_chain: Option<i32>,
    target_slot: Option<i32>,
    depth: f32,
    mode: i32,
    base: f32,
}

impl Default for AuthoredLink {
    fn default() -> Self {
        Self {
            source: 0,
            source_kind: 0,
            source_device: -1,
            source_param: -1,
            source_chain: None,
            source_slot: None,
            target_kind: 0,
            target_track: -1,
            device: -1,
            param: -1,
            target_chain: None,
            target_slot: None,
            depth: 1.0,
            mode: 0,
            base: 0.0,
        }
    }
}
