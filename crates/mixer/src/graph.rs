// SPDX-License-Identifier: AGPL-3.0-only
// Routing and pan stages adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{cmp::Reverse, collections::BinaryHeap, mem};

use serde_json::Value;

use crate::{
    EffectId, Frame, InstrumentKey, MixTarget, MixerError, NodeId, Sidechain,
    automation::{Control, ParameterLane},
    manifest::{KeySpec, Kind, Manifest, SENDS, Strip},
    pan::{Pan, PanFade, PanLaw},
    zeroed,
};

#[derive(Debug)]
pub(crate) struct Graph {
    pub stages: Vec<Stage>,
    pub automated: bool,
    pub law: PanLaw,
    pub main: usize,
    pub main_input: usize,
    pub cue: usize,
    tracks: Vec<usize>,
    feedback_keys: Vec<(usize, usize)>,
}

#[derive(Debug)]
pub(crate) struct Stage {
    pub operation: Operation,
    pub inputs: Vec<Input>,
    pub buffer: Vec<Frame>,
    pub key: Option<Key>,
    pub own_delay: Delay,
    pub arrival: usize,
}

#[derive(Debug)]
pub(crate) enum Operation {
    Source(Option<usize>, NodeId),
    Effect {
        id: EffectId,
        lanes: Vec<ParameterLane>,
    },
    Fader(Fader),
}

#[derive(Debug)]
pub(crate) struct Fader {
    pub id: Option<NodeId>,
    kind: Kind,
    pub meter_audible: bool,
    volume: Control,
    pan: Control,
}

impl Fader {
    pub fn controls_at(&self, beat: f64) -> [f32; 2] {
        [self.pan.at(beat).clamp(-1.0, 1.0), self.volume.at(beat)]
    }

    pub fn apply(
        &self,
        beats: &[f64],
        frames: &mut [Frame],
        law: PanLaw,
        fades: (Option<PanFade>, Option<PanFade>),
    ) {
        let fade = match self.kind {
            Kind::Master if !self.pan.is_automated() => fades.1,
            Kind::Audio | Kind::Instrument | Kind::Return => fades.0,
            _ => None,
        };
        if let Some(fade) = fade {
            self.apply_fade(beats, frames, fade, law);
            return;
        }
        if !self.volume.is_automated() && !self.pan.is_automated() {
            let pan = self.pan.at(0.0);
            let volume = self.volume.at(0.0);
            if self.kind == Kind::Master {
                if pan == 0.0 && volume == 1.0 {
                    for sample in frames.as_flattened_mut() {
                        *sample = limit(*sample);
                    }
                } else {
                    self.coefficients(pan, volume, false, law)
                        .apply_block(frames, |frame| frame.map(|sample| limit(sample * volume)));
                }
            } else {
                self.coefficients(pan, volume, false, law)
                    .apply_block(frames, |frame| frame);
            }
            return;
        }

        for (frame, &beat) in frames.iter_mut().zip(beats) {
            let volume = self.volume.at(beat);
            let panning = self.coefficients(self.pan.at(beat), volume, true, law);
            *frame = match self.kind {
                Kind::Master => panning.apply(*frame).map(|sample| limit(sample * volume)),
                Kind::Group => panning.apply(*frame),
                Kind::Audio | Kind::Instrument | Kind::Return => {
                    panning.apply(*frame).map(|sample| sample * volume)
                }
            };
        }
    }

    fn apply_fade(&self, beats: &[f64], frames: &mut [Frame], fade: PanFade, law: PanLaw) {
        let varying = self.volume.is_automated() || self.pan.is_automated();
        let static_values = if varying {
            None
        } else {
            let volume = self.volume.at(0.0);
            let pan = self.pan.at(0.0);
            Some((
                self.coefficients(pan, volume, false, fade.from),
                self.coefficients(pan, volume, false, law),
                volume,
            ))
        };
        for (index, (frame, &beat)) in frames.iter_mut().zip(beats).enumerate() {
            let (from, to, volume) = static_values.unwrap_or_else(|| {
                let pan = self.pan.at(beat);
                let volume = self.volume.at(beat);
                (
                    self.coefficients(pan, volume, true, fade.from),
                    self.coefficients(pan, volume, true, law),
                    volume,
                )
            });
            let wet = from.blend(to, fade.ratio(index)).apply(*frame);
            *frame = if self.kind == Kind::Master {
                wet.map(|sample| limit(sample * volume))
            } else if varying {
                wet.map(|sample| sample * volume)
            } else {
                wet
            };
        }
    }

    fn coefficients(&self, pan: f32, volume: f32, varying: bool, law: PanLaw) -> Pan {
        let pan = pan.clamp(-1.0, 1.0);
        match self.kind {
            Kind::Master => Pan::master(pan, law),
            Kind::Group => {
                Pan::diagonal((1.0 - pan.max(0.0)) * volume, (1.0 + pan.min(0.0)) * volume)
            }
            Kind::Audio | Kind::Instrument | Kind::Return => {
                Pan::track(pan, if varying { 1.0 } else { volume }, law)
            }
        }
    }
}

fn limit(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Debug)]
pub(crate) struct Input {
    pub from: usize,
    pub delay: Delay,
    gain: f32,
    enabled: bool,
}

impl Input {
    fn new(from: usize) -> Self {
        Self {
            from,
            delay: Delay::default(),
            gain: 1.0,
            enabled: true,
        }
    }

    pub fn add(&mut self, source: &[Frame], destination: &mut [Frame]) {
        if !self.enabled {
            return;
        }
        if self.delay.is_empty() {
            if self.gain == 1.0 {
                for (&[left, right], output) in source.iter().zip(destination) {
                    output[0] += left;
                    output[1] += right;
                }
            } else {
                for (&[left, right], output) in source.iter().zip(destination) {
                    output[0] += left * self.gain;
                    output[1] += right * self.gain;
                }
            }
        } else {
            for (&[left, right], output) in source.iter().zip(destination) {
                let [left, right] = self.delay.push([left * self.gain, right * self.gain]);
                output[0] += left;
                output[1] += right;
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Key {
    pub from: usize,
    pub delay: Delay,
    spec: KeySpec,
    enabled: bool,
    buffer: Vec<Frame>,
    previous: Option<Vec<Frame>>,
}

impl Key {
    pub fn instrument_key<'a>(
        &'a mut self,
        ready: &'a [Stage],
        frames: usize,
    ) -> InstrumentKey<'a> {
        if let Some(part) = self.spec.part {
            return InstrumentKey::Part {
                track: self.spec.source,
                part,
                audible: self.enabled,
            };
        }
        let source = self
            .previous
            .as_deref()
            .unwrap_or_else(|| &ready[self.from].buffer);
        let output = &mut self.buffer[..frames];
        Self::feed(output, &source[..frames], &mut self.delay, self.enabled);
        InstrumentKey::Track(output)
    }

    fn feed(output: &mut [Frame], source: &[Frame], delay: &mut Delay, enabled: bool) {
        for (output, &sample) in output.iter_mut().zip(source) {
            *output = delay.push(if enabled { sample } else { [0.0; 2] });
        }
    }

    pub fn reset(&mut self) {
        self.delay.reset();
        if let Some(previous) = &mut self.previous {
            previous.fill([0.0; 2]);
        }
    }

    pub fn render(&mut self, source: &[Frame]) -> Sidechain<'_> {
        let frames = &mut self.buffer[..source.len()];
        Self::feed(frames, source, &mut self.delay, self.enabled);
        Sidechain {
            frames,
            connected: true,
            gain_db: self.spec.gain_db,
            mix: self.spec.mix,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Delay {
    frames: Vec<Frame>,
    cursor: usize,
}

impl Delay {
    fn new(frames: usize) -> Result<Self, MixerError> {
        Ok(Self {
            frames: zeroed(frames)?,
            cursor: 0,
        })
    }

    pub fn reset(&mut self) {
        self.frames.fill([0.0; 2]);
        self.cursor = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn push(&mut self, frame: Frame) -> Frame {
        if self.frames.is_empty() {
            return frame;
        }
        let previous = mem::replace(&mut self.frames[self.cursor], frame);
        self.cursor += 1;
        if self.cursor == self.frames.len() {
            self.cursor = 0;
        }
        previous
    }
}

/// Checks an impulse through the same delay line used for graph compensation.
pub fn compensation_delay_selftest() -> bool {
    const DISTANCE: usize = 100;
    let Ok(mut delay) = Delay::new(DISTANCE) else {
        return false;
    };
    (0..(2 * DISTANCE)).all(|index| {
        let input = if index == 0 { [1.0; 2] } else { [0.0; 2] };
        let expected = if index == DISTANCE {
            [1.0; 2]
        } else {
            [0.0; 2]
        };
        delay.push(input) == expected
    })
}

#[derive(Clone, Copy)]
struct Taps {
    dry: usize,
    wet: usize,
    post: usize,
}

struct Connections {
    ancestors: Vec<Vec<usize>>,
    solo: Vec<bool>,
    own_solo: Vec<bool>,
    returns: [Option<usize>; SENDS],
}

impl Connections {
    fn new(strips: &[Strip]) -> Result<Self, MixerError> {
        let count = strips.len();
        let master = count - 1;
        let mut returns = [None; SENDS];
        let mut ancestors = vec![Vec::new(); count];
        for (index, strip) in strips.iter().enumerate().take(master) {
            if let Some(bus) = strip.return_bus
                && returns[bus].replace(index).is_some()
            {
                return Err(MixerError::InvalidSetting(format!(
                    "duplicate return bus {bus}"
                )));
            }
            let mut parent = strip.parent;
            while let Some(group) = parent {
                if group == index || ancestors[index].contains(&group) {
                    return Err(MixerError::Cycle);
                }
                if strips[group].kind != Kind::Group {
                    return Err(MixerError::InvalidSetting(format!(
                        "track {group} is not a group"
                    )));
                }
                ancestors[index].push(group);
                parent = strips[group].parent;
            }
        }

        let mut targets = vec![Vec::new(); count];
        for (index, strip) in strips.iter().enumerate().take(master) {
            if let Some(target) = strip.main {
                if strips[target].kind == Kind::Instrument {
                    return Err(MixerError::InvalidSetting(format!(
                        "instrument track {target} cannot receive Main audio"
                    )));
                }
                targets[index].push(target);
            }
            for (bus, &gain) in strip.sends.iter().enumerate() {
                if gain != 0.0 {
                    targets[index].extend(returns[bus]);
                }
            }
        }
        let order = topological(&targets)?;
        let any_solo = strips[..master].iter().any(|strip| strip.solo);
        let mut own_solo: Vec<_> = strips
            .iter()
            .enumerate()
            .map(|(i, strip)| {
                !any_solo || strip.solo || ancestors[i].iter().any(|&group| strips[group].solo)
            })
            .collect();

        for &source in order.iter().rev() {
            own_solo[source] |= targets[source]
                .iter()
                .any(|&target| target != master && own_solo[target]);
        }
        let mut solo = own_solo.clone();
        for &source in &order {
            if solo[source] {
                for &target in &targets[source] {
                    solo[target] = true;
                }
            }
        }
        Ok(Self {
            ancestors,
            solo,
            own_solo,
            returns,
        })
    }

    fn muted(&self, strips: &[Strip], source: usize) -> bool {
        muted(&strips[source])
            || self.ancestors[source]
                .iter()
                .any(|&ancestor| muted(&strips[ancestor]))
    }

    fn routes(&self, strips: &[Strip], source: usize, target: usize) -> bool {
        !muted(&strips[source])
            && self.solo[source]
            && self.ancestors[source].iter().all(|&group| {
                !muted(&strips[group])
                    || (strips[group].cue
                        && (group == target || self.ancestors[target].contains(&group)))
            })
    }
}

fn muted(strip: &Strip) -> bool {
    strip.mute && !strip.solo
}

impl Graph {
    pub fn build(
        doc: &Value,
        block: usize,
        per_insert: bool,
        mut source_latency: impl FnMut(usize) -> usize,
        mut latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        let Manifest {
            mut strips,
            law,
            cue_gain,
        } = Manifest::read(doc, per_insert)?;
        let connections = Connections::new(&strips)?;
        let master_index = strips.len() - 1;
        let mut builder = Builder {
            stages: Vec::new(),
            block,
        };
        let mut taps = Vec::with_capacity(strips.len());
        let mut keys = Vec::new();
        let mut automated = false;
        let meters: Vec<_> = strips
            .iter()
            .enumerate()
            .map(|(index, strip)| {
                strip.kind == Kind::Master
                    || (connections.solo[index] && !connections.muted(&strips, index))
            })
            .collect();
        for (index, strip) in strips.iter_mut().enumerate() {
            let dry_source = (matches!(strip.kind, Kind::Audio | Kind::Instrument)
                && (connections.own_solo[index] || strip.cue || !connections.solo[index]))
                .then_some(index);
            let dry = builder.stage(
                Operation::Source(dry_source, strip.id),
                dry_source.map_or(0, &mut source_latency),
            );
            if let Some(key) = strip.instrument_key.filter(|_| dry_source.is_some()) {
                keys.push((dry, key));
            }
            let mut wet = dry;
            for insert in mem::take(&mut strip.effects) {
                let id = EffectId {
                    node: strip.id,
                    slot: insert.slot,
                };
                automated |= !insert.lanes.is_empty();
                let effect = builder.stage(
                    Operation::Effect {
                        id,
                        lanes: insert.lanes,
                    },
                    latency(id),
                );
                builder.connect(effect, Input::new(wet));
                if let Some(key) = insert.key {
                    keys.push((effect, key));
                }
                wet = effect;
            }
            automated |= strip.volume.is_automated() || strip.pan.is_automated();
            let post = builder.stage(
                Operation::Fader(Fader {
                    id: Some(strip.id),
                    kind: strip.kind,
                    meter_audible: meters[index],
                    volume: strip.volume.clone(),
                    pan: strip.pan.clone(),
                }),
                0,
            );
            builder.connect(post, Input::new(wet));
            taps.push(Taps { dry, wet, post });
        }

        let cue = builder.stage(
            Operation::Fader(Fader {
                id: None,
                kind: Kind::Master,
                meter_audible: true,
                volume: Control::new(cue_gain),
                pan: Control::new(0.0),
            }),
            0,
        );
        let mut routing_order: Vec<_> = (0..master_index).collect();
        routing_order.sort_by_key(|&index| match strips[index].kind {
            Kind::Audio | Kind::Instrument => (0, Reverse(0)),
            Kind::Group => (1, Reverse(connections.ancestors[index].len())),
            Kind::Return => (2, Reverse(0)),
            Kind::Master => unreachable!(),
        });
        for source in routing_order {
            let strip = &strips[source];
            let tap = taps[source];
            if let Some(target) = strip.main {
                let mut input = Input::new(tap.post);
                input.enabled = connections.routes(&strips, source, target);
                builder.connect(taps[target].dry, input);
            }
            for (bus, &gain) in strip.sends.iter().enumerate() {
                if let Some(target) = connections.returns[bus].filter(|_| gain != 0.0) {
                    let from = if strip.send_pre[bus] {
                        tap.wet
                    } else {
                        tap.post
                    };
                    let mut input = Input::new(from);
                    input.enabled = connections.routes(&strips, source, target);
                    input.gain = gain;
                    builder.connect(taps[target].dry, input);
                }
            }
            if strip.cue {
                builder.connect(cue, Input::new(tap.wet));
            }
        }
        for (stage, spec) in keys {
            let source = &strips[spec.source];
            let enabled = !connections.muted(&strips, spec.source)
                || (spec.pre && matches!(source.kind, Kind::Audio | Kind::Instrument));
            builder.stages[stage].key = Some(Key {
                from: if spec.pre || spec.part.is_some() {
                    taps[spec.source].dry
                } else {
                    taps[spec.source].post
                },
                delay: Delay::default(),
                spec,
                enabled,
                buffer: zeroed(block)?,
                previous: None,
            });
        }
        let main = taps[master_index].post;
        let main_input = taps[master_index].dry;
        let tracks = taps.iter().map(|tap| tap.post).collect();
        builder.finish((main, main_input), cue, tracks, automated, law)
    }

    pub(crate) fn refresh_feedback(&mut self, frames: usize) {
        for &(consumer, source) in &self.feedback_keys {
            let (early, late) = self.stages.split_at_mut(source.max(consumer));
            let (key, written) = if source < consumer {
                (&mut late[0].key, &early[source].buffer)
            } else {
                (&mut early[consumer].key, &late[0].buffer)
            };
            let Some(previous) = key.as_mut().and_then(|key| key.previous.as_mut()) else {
                continue;
            };
            previous[..frames].copy_from_slice(&written[..frames]);
            previous[frames..].fill([0.0; 2]);
        }
    }

    pub fn track_audible(&self, track: usize) -> bool {
        track < self.tracks.len() - 1
            && matches!(&self.stages[self.tracks[track]].operation,
                Operation::Fader(fader) if fader.meter_audible)
    }

    pub fn track_latency(&self, track: usize) -> Option<usize> {
        (track < self.tracks.len() - 1).then(|| self.stages[self.tracks[track]].arrival)
    }

    pub fn control(&mut self, target: MixTarget) -> Option<&mut Control> {
        let (id, volume) = match target {
            MixTarget::Volume(id) => (id, true),
            MixTarget::Pan(id) => (id, false),
        };
        let index = match id {
            NodeId::Track(track) if track < self.tracks.len() - 1 => self.tracks[track],
            NodeId::Master => self.main,
            _ => return None,
        };
        match &mut self.stages[index].operation {
            Operation::Fader(fader) => Some(if volume {
                &mut fader.volume
            } else {
                &mut fader.pan
            }),
            _ => unreachable!(),
        }
    }
}

struct Builder {
    stages: Vec<Stage>,
    block: usize,
}

impl Builder {
    fn stage(&mut self, operation: Operation, latency: usize) -> usize {
        let index = self.stages.len();
        self.stages.push(Stage {
            operation,
            inputs: Vec::new(),
            buffer: Vec::new(),
            key: None,
            own_delay: Delay::default(),
            arrival: latency,
        });
        index
    }

    fn connect(&mut self, to: usize, input: Input) {
        self.stages[to].inputs.push(input);
    }

    fn finish(
        mut self,
        (main, main_input): (usize, usize),
        cue: usize,
        tracks: Vec<usize>,
        automated: bool,
        law: PanLaw,
    ) -> Result<Graph, MixerError> {
        let mut successors = vec![Vec::new(); self.stages.len()];
        for (to, stage) in self.stages.iter().enumerate() {
            for input in &stage.inputs {
                successors[input.from].push(to);
            }
            if !matches!(stage.operation, Operation::Source(..))
                && let Some(key) = &stage.key
            {
                successors[key.from].push(to);
            }
        }
        let mut feedback_keys = Vec::new();
        let mut visited = vec![false; self.stages.len()];
        let mut pending = Vec::with_capacity(self.stages.len());
        for (to, stage) in self.stages.iter_mut().enumerate() {
            if matches!(stage.operation, Operation::Source(..))
                && let Some(key) = &mut stage.key
            {
                if reachable(&successors, to, key.from, &mut visited, &mut pending) {
                    if key.spec.part.is_some() {
                        return Err(MixerError::SidechainFeedback);
                    }
                    key.previous = Some(zeroed(self.block)?);
                    feedback_keys.push((to, key.from));
                } else {
                    successors[key.from].push(to);
                }
            }
        }
        let order = topological(&successors).map_err(|_| MixerError::SidechainFeedback)?;
        let mut positions = vec![0; order.len()];
        for (position, &stage) in order.iter().enumerate() {
            positions[stage] = position;
        }
        let mut graph = Graph {
            stages: Vec::<Stage>::with_capacity(order.len()),
            main: positions[main],
            main_input: positions[main_input],
            cue: positions[cue],
            tracks: tracks.iter().map(|&i| positions[i]).collect(),
            feedback_keys: feedback_keys
                .into_iter()
                .map(|(to, from)| (positions[to], positions[from]))
                .collect(),
            automated,
            law,
        };
        let mut stages: Vec<_> = self.stages.into_iter().map(Some).collect();
        for stage_index in order {
            let mut stage = stages[stage_index].take().unwrap();
            let own_source = matches!(stage.operation, Operation::Source(Some(_), _));
            let mut arrival = if own_source { stage.arrival } else { 0 };
            for input in &mut stage.inputs {
                input.from = positions[input.from];
                // Mute and solo gate audio without changing the latency of an authored route.
                arrival = arrival.max(graph.stages[input.from].arrival);
            }
            if let Some(key) = &mut stage.key {
                key.from = positions[key.from];
                if key.enabled && key.previous.is_none() {
                    arrival = arrival.max(graph.stages[key.from].arrival);
                    key.delay = Delay::new(arrival - graph.stages[key.from].arrival)?;
                }
            }
            for input in &mut stage.inputs {
                if input.enabled {
                    input.delay = Delay::new(arrival - graph.stages[input.from].arrival)?;
                }
            }
            if own_source {
                stage.own_delay = Delay::new(arrival - stage.arrival)?;
                stage.arrival = arrival;
            } else {
                stage.arrival = arrival
                    .checked_add(stage.arrival)
                    .ok_or(MixerError::LatencyOverflow)?;
            }
            stage.buffer = zeroed(self.block)?;
            graph.stages.push(stage);
        }
        Ok(graph)
    }
}

fn reachable(
    successors: &[Vec<usize>],
    start: usize,
    goal: usize,
    visited: &mut [bool],
    pending: &mut Vec<usize>,
) -> bool {
    visited.fill(false);
    pending.clear();
    pending.push(start);
    visited[start] = true;
    while let Some(node) = pending.pop() {
        if node == goal {
            return true;
        }
        for &next in &successors[node] {
            if !visited[next] {
                visited[next] = true;
                pending.push(next);
            }
        }
    }
    false
}

fn topological(successors: &[Vec<usize>]) -> Result<Vec<usize>, MixerError> {
    let mut remaining = vec![0; successors.len()];
    let mut ready = BinaryHeap::new();
    let mut order = Vec::with_capacity(successors.len());
    for next in successors.iter().flatten() {
        remaining[*next] += 1;
    }
    for (index, &count) in remaining.iter().enumerate() {
        if count == 0 {
            ready.push(Reverse(index));
        }
    }
    while let Some(Reverse(index)) = ready.pop() {
        order.push(index);
        for &next in &successors[index] {
            remaining[next] -= 1;
            if remaining[next] == 0 {
                ready.push(Reverse(next));
            }
        }
    }
    if order.len() == successors.len() {
        Ok(order)
    } else {
        Err(MixerError::Cycle)
    }
}
