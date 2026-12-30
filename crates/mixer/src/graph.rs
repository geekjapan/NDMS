// SPDX-License-Identifier: AGPL-3.0-only
// Routing and pan stages adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    cmp::Reverse, collections::BinaryHeap, marker::PhantomData, mem, ops::Range, ptr::NonNull,
};

use serde_json::Value;

mod monitor;
pub(crate) use monitor::TrackMonitor;

use crate::{
    EffectId, Frame, InstrumentKey, MixTarget, MixerError, NodeId, Sidechain, SourceTiming,
    automation::{Control, ParameterLane},
    manifest::{KeySpec, Kind, Manifest, SENDS, Strip},
    pan::{Pan, PanFade, PanLaw},
    zeroed,
};

#[derive(Debug, Clone)]
pub(crate) enum Step {
    Stage(usize),
    /// Strands that neither read nor write each other's stages.
    Wave(Range<usize>),
}

struct OpenStrand {
    // The strip, and whether it may leave the calling thread.
    owner: (NodeId, bool),
    level: usize,
    stages: Vec<usize>,
}

/// Consecutive stages of one strip: its source, inserts and output delay.
#[derive(Debug, Clone)]
pub(crate) struct Strand {
    pub node: NodeId,
    pub stages: Range<usize>,
}

#[derive(Debug, Default)]
pub(crate) struct Waves {
    pub steps: Vec<Step>,
    pub strands: Vec<Strand>,
    // Stage indices in processing order, addressed by Strand::stages.
    pub members: Vec<usize>,
}

/// The stages of one graph while a block renders. Strands of a wave run on
/// several threads, each holding its own stages and reading finished ones.
#[derive(Clone, Copy)]
pub(crate) struct Stages<'a> {
    first: NonNull<Stage>,
    len: usize,
    graph: PhantomData<&'a mut [Stage]>,
}

impl<'a> Stages<'a> {
    pub fn new(stages: &'a mut [Stage]) -> Self {
        Self {
            len: stages.len(),
            first: NonNull::new(stages.as_mut_ptr()).expect("slices are never null"),
            graph: PhantomData,
        }
    }

    /// # Safety
    /// Nothing else may refer to this stage while the result is in use.
    pub unsafe fn stage(self, index: usize) -> &'a mut Stage {
        assert!(index < self.len);
        // SAFETY: the index is in bounds and the caller holds the stage alone.
        unsafe { &mut *self.first.as_ptr().add(index) }
    }

    /// # Safety
    /// The stage must have rendered this block. Nothing may write it while
    /// the result is in use.
    pub unsafe fn output(self, index: usize, frames: usize) -> &'a [Frame] {
        assert!(index < self.len);
        // SAFETY: the index is in bounds and the finished buffer has no writer.
        unsafe { &(&(*self.first.as_ptr().add(index)).buffer)[..frames] }
    }
}

/// Where a stage sits in its strip. It outlives the stage order, which any routing edit changes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Tap {
    Dry,
    Insert(usize),
    Aligned,
    Post,
    Cue,
}

/// A track index, or `MASTER`, and the tap.
type Place = (usize, Tap);

const MASTER: usize = usize::MAX;

fn strip_of(node: NodeId) -> usize {
    match node {
        NodeId::Track(track) => track,
        NodeId::Master => MASTER,
    }
}

fn node_of(strip: usize) -> NodeId {
    if strip == MASTER {
        NodeId::Master
    } else {
        NodeId::Track(strip)
    }
}

#[derive(Debug)]
pub(crate) struct Graph {
    pub stages: Vec<Stage>,
    // Sorted, so the audio thread can find the stages of the graph it replaces.
    places: Vec<(Place, usize)>,
    // Scratch for `continue_from`: the previous graph's stage for each stage.
    before: Vec<Option<usize>>,
    pub waves: Waves,
    pub monitors: Option<Box<monitor::TrackMonitor>>,
    pub automated: bool,
    pub law: PanLaw,
    pub main: usize,
    pub main_input: usize,
    pub flat_main_latency: Option<usize>,
    pub cue: usize,
    tracks: Vec<usize>,
    pub group_descendants: Vec<Vec<usize>>,
    feedback_keys: Vec<FeedbackKey>,
    /// The offset, length and end flag of the last block handed to feedback taps.
    fed: (usize, usize, bool),
    capture: Option<CaptureRoutes>,
}

pub(crate) const FEEDBACK_FRAMES: usize = 16_384;

#[derive(Debug)]
struct FeedbackKey {
    consumer: usize,
    source: usize,
    child: Option<usize>,
}

#[derive(Debug)]
struct PreviousTap {
    frames: Vec<Frame>,
    last_len: usize,
}

impl PreviousTap {
    fn new() -> Result<Self, MixerError> {
        Ok(Self {
            frames: zeroed(FEEDBACK_FRAMES)?,
            last_len: 0,
        })
    }

    /// Keep one block. A source shorter than the block ends in silence.
    fn publish(&mut self, (offset, len, finish): (usize, usize, bool), source: &[Frame]) {
        let end = offset + len;
        let ready = len.min(source.len());
        self.frames[offset..offset + ready].copy_from_slice(&source[..ready]);
        self.frames[offset + ready..end].fill([0.0; 2]);
        if finish {
            if end < self.last_len {
                self.frames[end..self.last_len].fill([0.0; 2]);
            }
            self.last_len = end;
        }
    }

    fn reset(&mut self) {
        self.frames.fill([0.0; 2]);
        self.last_len = 0;
    }
}

#[derive(Debug)]
struct CaptureRoutes {
    track: usize,
    active: bool,
    inputs: Vec<(usize, usize, Delay)>,
    sources: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct Stage {
    pub operation: Operation,
    pub inputs: Vec<Input>,
    pub buffer: Vec<Frame>,
    pub key: Option<Key>,
    pub rack_keys: Vec<(crate::RackKeyPath, Key)>,
    pub own_delay: Delay,
    pub arrival: usize,
    place: Place,
    capture_source: Option<usize>,
}

impl Stage {
    fn keys(&self) -> impl Iterator<Item = &Key> {
        self.key
            .iter()
            .chain(self.rack_keys.iter().map(|(_, key)| key))
    }

    fn keys_mut(&mut self) -> impl Iterator<Item = (Option<usize>, &mut Key)> {
        self.key.iter_mut().map(|key| (None, key)).chain(
            self.rack_keys
                .iter_mut()
                .enumerate()
                .map(|(index, (_, key))| (Some(index), key)),
        )
    }

    fn feedback_key<'a>(
        key: &'a mut Option<Key>,
        rack_keys: &'a mut [(crate::RackKeyPath, Key)],
        child: Option<usize>,
    ) -> &'a mut Key {
        match child {
            Some(child) => &mut rack_keys[child].1,
            None => key.as_mut().expect("prepared feedback key"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Operation {
    Source(Option<usize>, NodeId),
    Effect {
        id: EffectId,
        lanes: Vec<ParameterLane>,
    },
    Compensation,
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
    send: bool,
    enabled: bool,
    capture_allowed: bool,
}

impl Input {
    fn new(from: usize) -> Self {
        Self {
            from,
            delay: Delay::default(),
            gain: 1.0,
            send: false,
            enabled: true,
            capture_allowed: false,
        }
    }

    pub fn initialize_unity(&self, source: &[Frame], destination: &mut [Frame]) -> bool {
        if !self.enabled || self.gain != 1.0 || !self.delay.is_empty() {
            return false;
        }
        // Add to positive zero exactly as the cleared destination would.
        for (&sample, output) in source
            .as_flattened()
            .iter()
            .zip(destination.as_flattened_mut())
        {
            *output = 0.0 + sample;
        }
        true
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
    from: Option<usize>,
    pub delay: Delay,
    spec: KeySpec,
    enabled: bool,
    buffer: Vec<Frame>,
    previous: Option<PreviousTap>,
}

impl Key {
    /// # Safety
    /// The keying stage must have rendered this block and have no writer.
    pub unsafe fn instrument_key(
        &mut self,
        ready: Stages<'_>,
        frames: usize,
        history_offset: usize,
    ) -> InstrumentKey<'_> {
        if let Some(part) = self.part() {
            return InstrumentKey::Part {
                track: part.track,
                part: part.part,
                audible: part.audible,
            };
        }
        // SAFETY: the caller guarantees the finished keying stage.
        unsafe { self.feed_frames(ready, frames, history_offset) };
        let output = &self.buffer[..frames];
        InstrumentKey::Track(output)
    }

    fn feed(output: &mut [Frame], source: &[Frame], delay: &mut Delay, enabled: bool) {
        for (output, &sample) in output.iter_mut().zip(source) {
            *output = delay.push(if enabled { sample } else { [0.0; 2] });
        }
    }

    fn continue_from(&mut self, previous: &mut Self) {
        if self.enabled && previous.enabled {
            self.delay.continue_from(&mut previous.delay);
            if self.previous.is_some() && previous.previous.is_some() {
                mem::swap(&mut self.previous, &mut previous.previous);
            }
        }
    }

    pub fn reset(&mut self) {
        self.delay.reset();
        if let Some(previous) = &mut self.previous {
            previous.reset();
        }
    }

    /// # Safety
    /// The keying stage must have rendered this block and have no writer.
    unsafe fn feed_frames(&mut self, ready: Stages<'_>, frames: usize, history_offset: usize) {
        let Some(from) = self.from else {
            return;
        };
        let source = match &self.previous {
            Some(tap) => &tap.frames[history_offset..history_offset + frames],
            // SAFETY: the caller guarantees the finished keying stage.
            None => unsafe { ready.output(from, frames) },
        };
        Self::feed(
            &mut self.buffer[..frames],
            source,
            &mut self.delay,
            self.enabled,
        );
    }

    /// # Safety
    /// The keying stage must have rendered this block and have no writer.
    pub unsafe fn render(&mut self, ready: Stages<'_>, frames: usize, history_offset: usize) {
        // SAFETY: the caller guarantees the finished keying stage.
        unsafe { self.feed_frames(ready, frames, history_offset) };
    }

    /// The instrument part to read in this block. A key that closes a loop
    /// carries the part's previous block in its own frames instead.
    pub fn part(&self) -> Option<crate::RackKeyPart> {
        self.source_part().filter(|_| self.previous.is_none())
    }

    fn source_part(&self) -> Option<crate::RackKeyPart> {
        Some(crate::RackKeyPart {
            track: self.spec.source?,
            part: self.spec.part?,
            audible: self.enabled,
            pre: self.spec.pre,
        })
    }

    pub fn sidechain(&self, frames: usize) -> Sidechain<'_> {
        Sidechain {
            frames: &self.buffer[..frames],
            part: self.part(),
            connected: true,
            gain_db: self.spec.gain_db,
            mix: self.spec.mix,
        }
    }
}

/// Frames kept by a strip's compensation, so that another strip's latency can change its
/// length without a gap (dsp/src/primitives/CompensationDelay.cpp 16).
const COMPENSATION_FRAMES: usize = 1 << 16;

#[derive(Debug, Default)]
pub(crate) struct Delay {
    ring: Vec<Frame>,
    cursor: usize,
    delay: usize,
    // Frames written since the last reset. Older ring contents are stale and read as silence.
    valid: usize,
}

impl Delay {
    fn new(frames: usize) -> Result<Self, MixerError> {
        Self::with_history(frames, frames)
    }

    fn with_history(delay: usize, capacity: usize) -> Result<Self, MixerError> {
        Ok(Self {
            ring: zeroed(capacity.max(delay))?,
            cursor: 0,
            delay,
            valid: 0,
        })
    }

    /// Take over the audio in flight. A ring with room for another length keeps its history
    /// and only moves the read position. An exact ring needs an equal length.
    fn continue_from(&mut self, previous: &mut Self) {
        if self.ring.len() == previous.ring.len() {
            mem::swap(self, previous);
            mem::swap(&mut self.delay, &mut previous.delay);
        }
    }

    pub fn reset(&mut self) {
        self.cursor = 0;
        self.valid = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.delay == 0
    }

    pub fn push(&mut self, frame: Frame) -> Frame {
        if self.delay == 0 {
            return frame;
        }
        let from = if self.cursor >= self.delay {
            self.cursor - self.delay
        } else {
            self.cursor + self.ring.len() - self.delay
        };
        let delayed = if self.valid < self.delay {
            [0.0; 2]
        } else {
            self.ring[from]
        };
        self.ring[self.cursor] = frame;
        self.valid = self.ring.len().min(self.valid + 1);
        self.cursor += 1;
        if self.cursor == self.ring.len() {
            self.cursor = 0;
        }
        delayed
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
    targets: Vec<Vec<usize>>,
    solo: Vec<bool>,
    own_solo: Vec<bool>,
    returns: [Option<usize>; SENDS],
}

impl Connections {
    fn new(strips: &[Strip], main_routing: bool) -> Result<Self, MixerError> {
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
                let destination = &strips[target];
                if destination.kind != Kind::Instrument {
                    targets[index].push(target);
                } else if !destination.source_latency.frozen() {
                    return Err(MixerError::InvalidSetting(format!(
                        "instrument track {target} cannot receive Main audio"
                    )));
                }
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

        if main_routing && any_solo {
            for &source in order.iter().rev() {
                own_solo[source] |= targets[source]
                    .iter()
                    .any(|&target| target != master && own_solo[target]);
            }
        }
        let mut solo = own_solo.clone();
        for &source in &order {
            if solo[source] {
                for &target in &targets[source] {
                    solo[target] = true;
                }
            }
            // Bus effects can still ring out. This exemption must not propagate solo.
            solo[source] |= matches!(strips[source].kind, Kind::Group | Kind::Return);
        }
        Ok(Self {
            ancestors,
            targets,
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

    fn routes_without_solo(&self, strips: &[Strip], source: usize, target: usize) -> bool {
        !muted(&strips[source])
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
    /// Keep the audio in every delay line whose path is in both graphs. Nota keys these lines
    /// by track ID, target ID and send (routing/EngineRouting.cpp 663-712).
    pub(crate) fn continue_from(&mut self, previous: &mut Self, before: &impl crate::PlacesBefore) {
        let strip_before = |strip| before.node(node_of(strip)).map(strip_of);
        for (stage, old_index) in self.stages.iter().zip(&mut self.before) {
            let (strip, tap) = stage.place;
            let place = match tap {
                Tap::Insert(slot) => (before.insert(EffectId {
                    node: node_of(strip),
                    slot: Some(slot),
                }))
                .and_then(|id| Some((strip_of(id.node), Tap::Insert(id.slot?)))),
                tap => strip_before(strip).map(|strip| (strip, tap)),
            };
            *old_index = place.and_then(|place| {
                let index = previous
                    .places
                    .binary_search_by_key(&place, |&(place, _)| place)
                    .ok()?;
                Some(previous.places[index].1)
            });
        }
        for index in 0..self.stages.len() {
            let Some(old_index) = self.before[index] else {
                continue;
            };
            let (ready, pending) = self.stages.split_at_mut(index);
            let stage = &mut pending[0];
            let (old_ready, old_pending) = previous.stages.split_at_mut(old_index);
            let old = &mut old_pending[0];
            stage.own_delay.continue_from(&mut old.own_delay);
            for input in stage.inputs.iter_mut().filter(|input| input.enabled) {
                let Some(from) = strip_before(ready[input.from].place.0) else {
                    continue;
                };
                if let Some(old) = old.inputs.iter_mut().find(|old| {
                    old.enabled
                        && old.send == input.send
                        && old_ready[old.from].place.0 == from
                        && old.delay.ring.len() == input.delay.ring.len()
                }) {
                    input.delay.continue_from(&mut old.delay);
                }
            }
            // A part has its own frames before and after its fader.
            let same_source = |key: &Key, old: &Key| {
                let part = (key.spec.source.zip(key.spec.part))
                    .map(|(track, part)| before.part(track, part));
                key.from.and_then(|from| self.before[from]) == old.from
                    && part == old.spec.part.map(Some)
                    && (part.is_none() || key.spec.pre == old.spec.pre)
            };
            if let (Some(key), Some(old)) = (&mut stage.key, &mut old.key)
                && same_source(key, old)
            {
                key.continue_from(old);
            }
            // An instrument has its keys on the first stage of its track.
            let rack = EffectId {
                node: node_of(stage.place.0),
                slot: match stage.place.1 {
                    Tap::Insert(slot) => Some(slot),
                    _ => None,
                },
            };
            for (path, key) in &mut stage.rack_keys {
                let Some(path) = before.rack_key(rack, *path) else {
                    continue;
                };
                if let Some((_, old)) = (old.rack_keys.iter_mut())
                    .find(|(old_path, old)| *old_path == path && same_source(key, old))
                {
                    key.continue_from(old);
                }
            }
        }
        if let (Some(monitors), Some(old)) = (&mut self.monitors, &mut previous.monitors) {
            monitors.continue_from(old, |track| match before.node(NodeId::Track(track)) {
                Some(NodeId::Track(track)) => Some(track),
                _ => None,
            });
        }
    }

    pub fn build(
        doc: &Value,
        block: usize,
        per_insert: bool,
        source_latency: impl FnMut(usize) -> SourceTiming,
        latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        let Manifest {
            mut strips,
            flat_latency,
            law,
            cue_gain,
        } = Manifest::read(doc, per_insert, source_latency, latency)?;
        let mut connections = Connections::new(&strips, flat_latency.is_none())?;
        let master_index = strips.len() - 1;
        let mut builder = Builder {
            flat_main_latency: flat_latency
                .map(|frames| {
                    frames
                        .checked_add(strips[master_index].latency)
                        .ok_or(MixerError::LatencyOverflow)
                })
                .transpose()?,
            stages: Vec::with_capacity(
                1 + strips.len() * 2
                    + strips
                        .iter()
                        .map(|strip| strip.effects.len())
                        .sum::<usize>(),
            ),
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
            let source = matches!(strip.kind, Kind::Audio | Kind::Instrument).then_some(index);
            let dry_source = source
                .filter(|_| connections.own_solo[index] || strip.cue || !connections.solo[index]);
            let place = |tap| (strip_of(strip.id), tap);
            let dry = builder.stage(
                Operation::Source(dry_source, strip.id),
                strip.source_latency.frames(),
                place(Tap::Dry),
            );
            builder.stages[dry].capture_source = source.filter(|_| dry_source.is_none());
            if let Some(key) = strip.instrument_key.filter(|_| dry_source.is_some()) {
                keys.push((index, dry, None, key));
            }
            if dry_source.is_some() {
                keys.extend(
                    mem::take(&mut strip.instrument_rack_keys)
                        .into_iter()
                        .map(|(path, key)| (index, dry, Some(path), key)),
                );
            }
            let mut wet = dry;
            for insert in mem::take(&mut strip.effects) {
                automated |= !insert.lanes.is_empty();
                let effect = builder.stage(
                    Operation::Effect {
                        id: insert.id,
                        lanes: insert.lanes,
                    },
                    insert.latency,
                    place(insert.id.slot.map_or(Tap::Insert(0), Tap::Insert)),
                );
                builder.connect(effect, Input::new(wet));
                if let Some(key) = insert.key {
                    keys.push((index, effect, None, key));
                }
                keys.extend(
                    insert.rack_keys.into_iter().map(|((chain, slot), key)| {
                        (index, effect, Some((None, chain, slot)), key)
                    }),
                );
                wet = effect;
            }
            // Nota's ordinary path clocks one delay after inserts, shared by the
            // capture tap, Cue, pre-fader sends and the fader. Prints already contain it.
            if let Some(max_latency) = flat_latency
                && strip.kind != Kind::Master
                && !strip.source_latency.frozen()
                && strip.latency < max_latency
            {
                let frames = (max_latency - strip.latency).min(u16::MAX as usize);
                let compensated =
                    builder.stage(Operation::Compensation, frames, place(Tap::Aligned));
                let mut input = Input::new(wet);
                input.delay = Delay::with_history(frames, COMPENSATION_FRAMES)?;
                builder.connect(compensated, input);
                wet = compensated;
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
                place(Tap::Post),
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
            (MASTER, Tap::Cue),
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
            if let Some(target) = strip.main
                && !strips[target].source_latency.frozen()
            {
                let mut input = Input::new(tap.post);
                input.capture_allowed = connections.routes_without_solo(&strips, source, target);
                input.enabled = input.capture_allowed && connections.solo[source];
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
                    input.capture_allowed =
                        connections.routes_without_solo(&strips, source, target);
                    input.enabled = input.capture_allowed && connections.solo[source];
                    input.gain = gain;
                    input.send = true;
                    builder.connect(taps[target].dry, input);
                }
            }
            if strip.cue {
                builder.connect(cue, Input::new(tap.wet));
            }
        }
        // The native renderer prepares all of a strip's taps in one routing job.
        // Mark every key in a strip-level cycle, even when its dry tap is already available.
        let key_nodes = if keys.is_empty() { 0 } else { strips.len() };
        let mut key_routes = vec![Vec::new(); key_nodes];
        for &(consumer, _, _, spec) in &keys {
            if let Some(source) = spec.source {
                key_routes[source].push(consumer);
            }
        }
        let mut visited = vec![false; key_nodes];
        let mut pending = Vec::with_capacity(key_nodes);
        for (consumer, stage, path, spec) in keys {
            let previous = spec.source.is_some_and(|source| {
                reachable(&key_routes, consumer, source, &mut visited, &mut pending)
            });
            let enabled = spec.source.is_some_and(|source| {
                !connections.muted(&strips, source)
                    || (spec.pre && matches!(strips[source].kind, Kind::Audio | Kind::Instrument))
            });
            let key = Key {
                from: spec.source.map(|source| {
                    if spec.pre || spec.part.is_some() {
                        taps[source].dry
                    } else {
                        taps[source].post
                    }
                }),
                delay: Delay::default(),
                spec,
                enabled,
                buffer: zeroed(block)?,
                previous: previous.then(PreviousTap::new).transpose()?,
            };
            if let Some(path) = path {
                builder.stages[stage].rack_keys.push((path, key));
            } else {
                builder.stages[stage].key = Some(key);
            }
        }
        let main = taps[master_index].post;
        let main_input = taps[master_index].dry;
        let tracks = taps.iter().map(|tap| tap.post).collect();
        let mut graph = builder.finish((main, main_input), cue, tracks, automated, law)?;
        graph.monitors = monitor::TrackMonitor::prepare(doc, &strips, &mut connections)?;
        graph.group_descendants = vec![Vec::new(); master_index];
        for (track, ancestors) in connections.ancestors.into_iter().enumerate() {
            for group in ancestors {
                graph.group_descendants[group].push(track);
            }
        }
        Ok(graph)
    }

    /// Group each strip's source, inserts and delay into one strand, then order
    /// the strands by key level. Keyed strips split only when some strip needs a
    /// source before the keys of that source's own strip are ready. A feedback tap
    /// reads the previous block. Returns the widest wave.
    pub fn prepare_waves(
        &mut self,
        mut source: impl FnMut(usize) -> bool,
        mut effect: impl FnMut(EffectId) -> bool,
        narrowest: usize,
    ) -> usize {
        let owners: Vec<_> = self
            .stages
            .iter()
            .map(|stage| match stage.operation {
                Operation::Source(Some(track), node) => Some((node, source(track))),
                Operation::Effect { id, .. } => Some((id.node, effect(id))),
                _ => None,
            })
            .collect();
        let mut floors = vec![0; self.tracks.len()];
        // Each round settles the strips one key further down the chain.
        let (mut strands, mut serial) = (0..self.tracks.len())
            .find_map(|_| {
                let before = floors.clone();
                let levels = self.levels(&owners, &mut floors);
                (floors == before).then_some(levels)
            })
            .unwrap_or_else(|| {
                floors.fill(0);
                self.levels(&owners, &mut floors)
            });

        self.waves = Waves::default();
        strands.sort_by_key(|strand| (strand.level, strand.owner.1));
        serial.sort_unstable();
        let mut serial = serial.into_iter().peekable();
        let mut width = 0;
        let mut waves = Waves::default();
        for wave in strands.chunk_by(|a, b| a.level == b.level) {
            while let Some((_, index)) = serial.next_if(|&(level, _)| level <= wave[0].level) {
                waves.steps.push(Step::Stage(index));
            }
            // The calling thread renders its own strips first. A hosted processor
            // then works in its own process while the wave runs.
            let (held, wave) = wave.split_at(wave.partition_point(|strand| !strand.owner.1));
            let mut stages: Vec<_> = held.iter().flat_map(|strand| &strand.stages).collect();
            stages.sort_unstable();
            waves
                .steps
                .extend(stages.into_iter().copied().map(Step::Stage));
            if wave.is_empty() {
                continue;
            }
            let first = waves.strands.len();
            for strand in wave {
                let start = waves.members.len();
                waves.members.extend_from_slice(&strand.stages);
                waves.strands.push(Strand {
                    node: strand.owner.0,
                    stages: start..waves.members.len(),
                });
            }
            waves.steps.push(Step::Wave(first..waves.strands.len()));
            width = width.max(wave.len());
        }
        waves
            .steps
            .extend(serial.map(|(_, index)| Step::Stage(index)));
        if width >= narrowest {
            self.waves = waves;
        }
        width
    }

    pub fn is_independent_strip(&self, track: usize) -> bool {
        let node = NodeId::Track(track);
        let mut own = vec![false; self.stages.len()];
        for (index, stage) in self.stages.iter().enumerate() {
            let (mine, plain) = match &stage.operation {
                Operation::Source(_, owner) => (*owner == node, stage.inputs.is_empty()),
                Operation::Effect { id, lanes } => (id.node == node, lanes.is_empty()),
                Operation::Compensation => (stage.inputs.iter().any(|input| own[input.from]), true),
                Operation::Fader(fader) => (fader.id == Some(node), true),
            };
            own[index] = mine;
            // A key without a source still reaches the insert, as silence.
            let keyed = stage.keys().next().is_some();
            if mine && (!plain || !stage.own_delay.is_empty() || keyed) {
                return false;
            }
        }
        !self
            .stages
            .iter()
            .flat_map(Stage::keys)
            .any(|key| key.spec.source == Some(track) || key.from.is_some_and(|from| own[from]))
    }

    /// Order the stages by dependency level. The stages of one owner form a strand.
    /// A strip that waits for a key raises its floor for the next round.
    fn levels(
        &self,
        owners: &[Option<(NodeId, bool)>],
        floors: &mut [usize],
    ) -> (Vec<OpenStrand>, Vec<(usize, usize)>) {
        let mut depth = vec![0; self.stages.len()];
        // The strand whose last stage is the given stage.
        let mut tails = vec![None; self.stages.len()];
        let mut strands: Vec<OpenStrand> = Vec::new();
        let mut serial = Vec::with_capacity(self.stages.len());
        for (index, stage) in self.stages.iter().enumerate() {
            let input = match stage.inputs.as_slice() {
                [input] => tails[input.from],
                _ => None,
            };
            let keys = stage
                .keys()
                .filter(|key| key.previous.is_none())
                .filter_map(|key| key.from)
                .map(|from| depth[from])
                .max()
                .unwrap_or(0);
            let inputs = stage.inputs.iter().map(|input| depth[input.from]);
            let mut level = inputs.max().unwrap_or(0).max(keys);
            let owner = match stage.operation {
                Operation::Compensation => input.map(|at: usize| strands[at].owner),
                _ => owners[index],
            };
            if let Some(owner) = owner {
                let same = input.filter(|&at| {
                    !matches!(stage.operation, Operation::Source(..)) && strands[at].owner == owner
                });
                if let NodeId::Track(track) = owner.0 {
                    if same.is_some_and(|at| strands[at].level < keys) {
                        floors[track] = floors[track].max(keys);
                    }
                    level = level.max(floors[track]);
                }
                let at = same
                    .filter(|&at| strands[at].level >= keys)
                    .unwrap_or_else(|| {
                        strands.push(OpenStrand {
                            owner,
                            level,
                            stages: Vec::new(),
                        });
                        strands.len() - 1
                    });
                strands[at].stages.push(index);
                depth[index] = strands[at].level + 1;
                tails[index] = Some(at);
            } else {
                depth[index] = level;
                serial.push((level, index));
            }
        }
        (strands, serial)
    }

    pub(crate) fn prepare_capture(&mut self, track: usize) -> Result<(), MixerError> {
        let Some(&target) = self
            .tracks
            .get(track)
            .filter(|&&target| target != self.main)
        else {
            return Err(MixerError::InvalidSetting("invalid capture track".into()));
        };
        self.set_capture_active(false);
        let mut visited = vec![false; target + 1];
        visited[target] = true;
        let mut capture = CaptureRoutes {
            track,
            active: false,
            inputs: Vec::new(),
            sources: Vec::new(),
        };
        // Stages are topologically ordered, so only inputs leading to the
        // capture tap are visited. The remaining mixer outputs keep their gates.
        for to in (0..=target).rev() {
            if !visited[to] {
                continue;
            }
            let stage = &self.stages[to];
            if stage.capture_source.is_some() {
                capture.sources.push(to);
            }
            for (slot, input) in stage.inputs.iter().enumerate() {
                if input.enabled || input.capture_allowed {
                    visited[input.from] = true;
                }
                if !input.enabled && input.capture_allowed {
                    let delay = if self.flat_main_latency.is_some() {
                        0
                    } else {
                        stage.arrival - self.stages[input.from].arrival
                    };
                    capture.inputs.push((to, slot, Delay::new(delay)?));
                }
            }
        }
        self.capture = Some(capture);
        Ok(())
    }

    pub(crate) fn activate_capture(&mut self, track: usize) -> Result<(), MixerError> {
        if self
            .capture
            .as_ref()
            .is_none_or(|capture| capture.track != track)
        {
            self.prepare_capture(track)?;
        }
        self.set_capture_active(true);
        Ok(())
    }

    pub(crate) fn set_capture_active(&mut self, active: bool) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        if capture.active == active {
            return;
        }
        capture.active = active;
        for (to, slot, delay) in &mut capture.inputs {
            let input = &mut self.stages[*to].inputs[*slot];
            input.enabled = active;
            mem::swap(&mut input.delay, delay);
        }
        for &at in &capture.sources {
            let stage = &mut self.stages[at];
            if let Operation::Source(source, _) = &mut stage.operation {
                *source = if active { stage.capture_source } else { None };
            }
        }
    }

    pub(crate) fn reset_capture(&mut self) {
        if let Some(capture) = &mut self.capture {
            for (_, _, delay) in &mut capture.inputs {
                delay.reset();
            }
        }
    }

    pub fn has_feedback(&self) -> bool {
        !self.feedback_keys.is_empty()
    }

    pub(crate) fn refresh_feedback(&mut self, offset: usize, frames: usize, finish: bool) {
        self.fed = (offset, frames, finish);
        for &FeedbackKey {
            consumer,
            source,
            child,
        } in &self.feedback_keys
        {
            let (key, rack_keys, samples) = match source.cmp(&consumer) {
                std::cmp::Ordering::Less => {
                    let (early, late) = self.stages.split_at_mut(consumer);
                    let stage = &mut late[0];
                    (&mut stage.key, &mut stage.rack_keys, &early[source].buffer)
                }
                std::cmp::Ordering::Greater => {
                    let (early, late) = self.stages.split_at_mut(source);
                    let stage = &mut early[consumer];
                    (&mut stage.key, &mut stage.rack_keys, &late[0].buffer)
                }
                std::cmp::Ordering::Equal => {
                    let stage = &mut self.stages[consumer];
                    (&mut stage.key, &mut stage.rack_keys, &stage.buffer)
                }
            };
            let key = Stage::feedback_key(key, rack_keys, child);
            if key.spec.part.is_none()
                && let Some(tap) = &mut key.previous
            {
                tap.publish(self.fed, samples);
            }
        }
    }

    pub(crate) fn loops_part_keys(&self) -> bool {
        self.has_feedback()
            && self
                .stages
                .iter()
                .flat_map(Stage::keys)
                .any(|key| key.previous.is_some() && key.spec.part.is_some())
    }

    /// Keep the block just rendered by the instrument parts whose keys close a loop.
    pub(crate) fn publish_parts<'a>(
        &mut self,
        read: impl Fn(crate::RackKeyPart) -> Option<&'a [Frame]>,
    ) {
        for &FeedbackKey {
            consumer, child, ..
        } in &self.feedback_keys
        {
            let Stage { key, rack_keys, .. } = &mut self.stages[consumer];
            let key = Stage::feedback_key(key, rack_keys, child);
            if let Some(part) = key.source_part()
                && let Some(tap) = &mut key.previous
            {
                tap.publish(self.fed, read(part).unwrap_or_default());
            }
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
    flat_main_latency: Option<usize>,
}

impl Builder {
    fn stage(&mut self, operation: Operation, latency: usize, place: Place) -> usize {
        let index = self.stages.len();
        self.stages.push(Stage {
            operation,
            inputs: Vec::new(),
            buffer: Vec::new(),
            key: None,
            rack_keys: Vec::new(),
            own_delay: Delay::default(),
            arrival: latency,
            place,
            capture_source: None,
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
        let mut audio = vec![Vec::new(); self.stages.len()];
        for (to, stage) in self.stages.iter().enumerate() {
            for input in &stage.inputs {
                audio[input.from].push(to);
            }
        }
        let mut candidates = Vec::new();
        for (to, stage) in self.stages.iter().enumerate() {
            for from in stage
                .keys()
                .filter(|key| key.previous.is_none())
                .filter_map(|key| key.from)
            {
                if candidates.is_empty() {
                    candidates = audio.clone();
                }
                candidates[from].push(to);
            }
        }
        let mut feedback_keys = Vec::new();
        let mut visited = vec![false; candidates.len()];
        let mut pending = Vec::with_capacity(candidates.len());
        for (to, stage) in self.stages.iter_mut().enumerate() {
            for (child, key) in stage.keys_mut() {
                let Some(from) = key.from else {
                    continue;
                };
                // A detector may also form a cycle through main or send audio.
                let cycle = key.previous.is_none()
                    && reachable(&candidates, to, from, &mut visited, &mut pending);
                if cycle {
                    key.previous = Some(PreviousTap::new()?);
                }
                if key.previous.is_some() {
                    feedback_keys.push(FeedbackKey {
                        consumer: to,
                        source: from,
                        child,
                    });
                } else {
                    audio[from].push(to);
                }
            }
        }
        let mut order = topological(&audio)?;
        let mut positions = vec![0; order.len()];
        for (position, &stage) in order.iter().enumerate() {
            positions[stage] = position;
        }
        let mut graph = Graph {
            before: vec![None; self.stages.len()],
            places: Vec::with_capacity(self.stages.len()),
            stages: self.stages,
            waves: Waves::default(),
            main: positions[main],
            main_input: positions[main_input],
            flat_main_latency: self.flat_main_latency,
            cue: positions[cue],
            tracks: tracks.iter().map(|&i| positions[i]).collect(),
            group_descendants: Vec::new(),
            feedback_keys: feedback_keys
                .into_iter()
                .map(|key| FeedbackKey {
                    consumer: positions[key.consumer],
                    source: positions[key.source],
                    child: key.child,
                })
                .collect(),
            fed: (0, 0, false),
            automated,
            law,
            capture: None,
            monitors: None,
        };
        // Follow each permutation cycle once and mark its positions as settled.
        for index in 0..order.len() {
            let mut position = index;
            while order[position] != index {
                let next = order[position];
                graph.stages.swap(position, next);
                order[position] = position;
                position = next;
            }
            order[position] = position;
        }
        for index in 0..graph.stages.len() {
            let (ready, pending) = graph.stages.split_at_mut(index);
            let stage = &mut pending[0];
            let own_source = matches!(stage.operation, Operation::Source(Some(_), _))
                || stage.capture_source.is_some();
            let mut arrival = if own_source { stage.arrival } else { 0 };
            for input in &mut stage.inputs {
                input.from = positions[input.from];
                // Mute and solo gate audio without changing the latency of an authored route.
                arrival = arrival.max(ready[input.from].arrival);
            }
            for (_, key) in stage.keys_mut() {
                key.from = key.from.map(|from| positions[from]);
                if self.flat_main_latency.is_none()
                    && let Some(from) = key.from.filter(|_| key.enabled && key.previous.is_none())
                {
                    arrival = arrival.max(ready[from].arrival);
                }
            }
            // Only Main aligns incoming paths. Ordinary groups and returns
            // accumulate their own delays, so arrival bounds the last output.
            if self.flat_main_latency.is_none() {
                for (_, key) in stage.keys_mut() {
                    if let Some(from) = key.from.filter(|_| key.enabled && key.previous.is_none()) {
                        key.delay = Delay::new(arrival - ready[from].arrival)?;
                    }
                }
                for input in &mut stage.inputs {
                    if input.enabled {
                        input.delay = Delay::new(arrival - ready[input.from].arrival)?;
                    }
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
        }
        let places = graph.stages.iter().enumerate();
        graph
            .places
            .extend(places.map(|(index, stage)| (stage.place, index)));
        graph.places.sort_unstable();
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
