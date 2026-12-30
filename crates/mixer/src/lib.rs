// SPDX-License-Identifier: AGPL-3.0-only
// Mixer routing and automation adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod automation;
mod graph;
mod manifest;
pub use manifest::rack_path;
pub mod modulation;

mod pan;

pub use automation::{Automation, AutomationError, Point};
pub use graph::compensation_delay_selftest;
use graph::{Graph, Stage};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use pan::PanFade;
pub use pan::PanLaw;
use thiserror::Error;

pub type Frame = [f32; 2];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NodeId {
    Track(usize),
    Master,
}

/// Latency already present in the source PCM, in frames at the mixer rate.
#[derive(Clone, Copy, Debug)]
pub enum SourceLatency {
    Live(usize),
    /// Older prints have no routing footer. A recorded zero is significant.
    Frozen(Option<usize>),
}

/// A legacy print can retain an insert delay without having a recorded FRT1 latency.
/// Both count toward the maximum, but only a recorded value can request Main alignment.
#[derive(Clone, Copy, Debug)]
pub struct SourceTiming {
    source: SourceLatency,
    legacy_latency: usize,
}

impl SourceTiming {
    pub fn legacy_print(frames: usize) -> Self {
        Self {
            source: SourceLatency::Frozen(None),
            legacy_latency: frames,
        }
    }

    pub fn frames(self) -> usize {
        match self.source {
            SourceLatency::Live(frames) => frames,
            SourceLatency::Frozen(frames) => frames.unwrap_or(self.legacy_latency),
        }
    }

    fn frozen(self) -> bool {
        matches!(self.source, SourceLatency::Frozen(_))
    }
}

impl<S: Into<SourceLatency>> From<S> for SourceTiming {
    fn from(source: S) -> Self {
        Self {
            source: source.into(),
            legacy_latency: 0,
        }
    }
}

impl From<usize> for SourceLatency {
    fn from(frames: usize) -> Self {
        Self::Live(frames)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct EffectId {
    pub node: NodeId,
    /// Document slot of an active insert, or None for a whole-node processor.
    pub slot: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct Sidechain<'a> {
    pub frames: &'a [Frame],
    pub part: Option<RackKeyPart>,
    pub connected: bool,
    pub gain_db: f32,
    pub mix: f32,
}

impl<'a> Sidechain<'a> {
    /// What an insert without a key receives.
    pub fn unconnected(silent: &'a [Frame]) -> Self {
        Self {
            frames: silent,
            part: None,
            connected: false,
            gain_db: 0.0,
            mix: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AuxInput<'a> {
    pub main: Option<&'a [Frame]>,
    pub cue: Option<&'a [Frame]>,
    /// Gains for each frame of the Main mix, `main` included, ahead of its devices and fader.
    /// They multiply the mix one after the other.
    pub main_gains: [Option<&'a [f32]>; 2],
}

#[derive(Debug, Error)]
pub enum MixerError {
    #[error("sample rate and maximum block length must be positive")]
    InvalidSpec,
    #[error("invalid mixer setting: {0}")]
    InvalidSetting(String),
    #[error("unsupported mixer processing: {0}")]
    Unsupported(String),
    #[error("mixer routing contains a cycle")]
    Cycle,
    #[error("could not allocate mixer buffers: {0}")]
    Allocation(#[from] std::collections::TryReserveError),
    #[error("mixer latency exceeds the supported frame range")]
    LatencyOverflow,
}

#[derive(Debug)]
pub struct Mixer {
    graph: Graph,
    inserts: bool,
    tempo: TempoMap,
    sample_rate: f64,
    beats: Vec<f64>,
    silent: Vec<Frame>,
    fade: Option<PanFade>,
    master_law: PanLaw,
    master_pan_callback: Option<(usize, usize)>,
    callback: Option<(usize, usize)>,
    held_beat: Option<f64>,
    last_beat: f64,
    has_processed: bool,
}

/// Post-fader track audio or the address of a prepared instrument part tap.
pub enum InstrumentKey<'a> {
    Track(&'a [Frame]),
    Part {
        track: usize,
        part: usize,
        audible: bool,
    },
}

/// The sources and inserts around a prepared mixer graph.
pub trait Processors {
    /// Render one track into a cleared buffer.
    fn source(
        &mut self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        key: Option<InstrumentKey<'_>>,
        rack_keys: RackKeyBlock<'_>,
    );

    fn effect(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        params: ParameterBlock<'_>,
    );

    /// A strip's summed input, before its inserts.
    fn boundary(&mut self, _node: NodeId, _frames: &[Frame]) {}

    /// Render strands that do not depend on each other, each exactly once.
    fn wave(&mut self, start: u64, mut wave: Wave<'_>)
    where
        Self: Sized,
    {
        for index in 0..wave.len() {
            wave.run(index, start, false, self);
        }
    }
}

/// Independent strands, each one strip's consecutive source and inserts, whose
/// inputs and detectors are complete. The next step waits for all of them.
pub struct Wave<'a> {
    stages: graph::Stages<'a>,
    strands: &'a [graph::Strand],
    members: &'a [usize],
    block: Block<'a>,
}

// SAFETY: run_shared is the only way to reach a stage through a shared Wave,
// and its contract keeps every stage on one thread at a time.
unsafe impl Sync for Wave<'_> {}

impl Wave<'_> {
    pub fn len(&self) -> usize {
        self.strands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strands.is_empty()
    }

    pub fn frames(&self) -> usize {
        self.block.beats.len()
    }

    pub fn node(&self, index: usize) -> NodeId {
        self.strands[index].node
    }

    /// The track whose source this strand asks for. None for a strand that
    /// starts after its source or takes its input from another track.
    pub fn source(&mut self, index: usize) -> Option<usize> {
        // SAFETY: the exclusive borrow of the wave covers all of its stages.
        let stage = unsafe { self.stages.stage(self.first(index)) };
        match stage.operation {
            graph::Operation::Source(Some(track), _)
                if !self.block.monitors.is_some_and(|m| m.replaces(track)) =>
            {
                Some(track)
            }
            _ => None,
        }
    }

    /// Offer a cleared source buffer. When fill returns true, run the strand
    /// with `filled` to keep its samples in place of the track's own.
    pub fn fill_source(&mut self, index: usize, fill: impl FnOnce(&mut [Frame]) -> bool) -> bool {
        // SAFETY: the exclusive borrow of the wave covers all of its stages.
        let stage = unsafe { self.stages.stage(self.first(index)) };
        let buffer = &mut stage.buffer[..self.block.beats.len()];
        buffer.fill([0.0; 2]);
        fill(buffer)
    }

    /// Render one strand here. With `filled`, keep the samples of fill_source.
    pub fn run(
        &mut self,
        index: usize,
        start: u64,
        filled: bool,
        processors: &mut impl Processors,
    ) {
        // SAFETY: the exclusive borrow of the wave covers all of its stages.
        unsafe { self.run_shared(index, start, filled, processors) };
    }

    /// Render one strand on any thread.
    ///
    /// # Safety
    /// No other call may render the same index of this wave, before or after
    /// this one.
    pub unsafe fn run_shared(
        &self,
        index: usize,
        start: u64,
        filled: bool,
        processors: &mut impl Processors,
    ) {
        for &stage in &self.members[self.strands[index].stages.clone()] {
            // SAFETY: strands of a wave are disjoint and only read stages that
            // finished in an earlier step or earlier in this strand.
            unsafe {
                self.block.render(
                    self.stages,
                    stage,
                    start,
                    filled,
                    (None, [None; 2]),
                    processors,
                );
            }
        }
    }

    fn first(&self, index: usize) -> usize {
        self.members[self.strands[index].stages.start]
    }
}

/// What every stage of one contiguous block shares.
#[derive(Clone, Copy)]
struct Block<'a> {
    beats: &'a [f64],
    silent: &'a [Frame],
    history_offset: usize,
    monitors: Option<&'a graph::TrackMonitor>,
}

impl Block<'_> {
    /// Sum a stage's inputs and run its source or insert. The caller applies faders.
    ///
    /// # Safety
    /// The caller must hold this stage alone. The stages it reads must have
    /// rendered this block, with no writer until this call returns.
    unsafe fn render(
        &self,
        stages: graph::Stages<'_>,
        index: usize,
        start: u64,
        filled: bool,
        (aux, gains): (Option<&[Frame]>, [Option<&[f32]>; 2]),
        processors: &mut impl Processors,
    ) {
        let frames = self.beats.len();
        // SAFETY: the caller holds this stage alone.
        let Stage {
            operation,
            inputs,
            buffer,
            key,
            rack_keys,
            own_delay,
            ..
        } = unsafe { stages.stage(index) };
        let buffer = &mut buffer[..frames];
        let mut consumed = 0;
        if let graph::Operation::Source(Some(track), _) = operation {
            if !filled {
                buffer.fill([0.0; 2]);
            }
            // SAFETY: the caller guarantees finished keying stages.
            let input = key
                .as_mut()
                .map(|key| unsafe { key.instrument_key(stages, frames, self.history_offset) });
            for (_, key) in rack_keys.iter_mut() {
                if key.part().is_none() {
                    // SAFETY: as above.
                    unsafe { key.render(stages, frames, self.history_offset) };
                }
            }
            if !filled && !self.monitors.is_some_and(|m| m.read(*track, buffer)) {
                let keys = RackKeyBlock {
                    keys: rack_keys,
                    frames,
                };
                processors.source(*track, start, buffer, input, keys);
            }
            if !own_delay.is_empty() {
                for frame in buffer.iter_mut() {
                    *frame = own_delay.push(*frame);
                }
            }
        } else if let Some(first) = inputs.first()
            // SAFETY: the caller guarantees finished input stages.
            && first.initialize_unity(unsafe { stages.output(first.from, frames) }, buffer)
        {
            consumed = 1;
        } else {
            buffer.fill([0.0; 2]);
        }
        for input in &mut inputs[consumed..] {
            // SAFETY: as above.
            input.add(unsafe { stages.output(input.from, frames) }, buffer);
        }
        if let Some(aux) = aux {
            for (frame, value) in buffer.iter_mut().zip(aux) {
                frame[0] += value[0];
                frame[1] += value[1];
            }
        }
        for gain in gains.into_iter().flatten() {
            for (frame, gain) in buffer.iter_mut().zip(gain) {
                *frame = frame.map(|sample| sample * gain);
            }
        }
        match operation {
            graph::Operation::Source(_, node) => processors.boundary(*node, buffer),
            graph::Operation::Effect { id, lanes } => {
                if let Some(key) = key {
                    // SAFETY: the caller guarantees finished keying stages.
                    unsafe { key.render(stages, frames, self.history_offset) };
                }
                for (_, key) in rack_keys.iter_mut() {
                    // SAFETY: as above.
                    unsafe { key.render(stages, frames, self.history_offset) };
                }
                let key = key
                    .as_ref()
                    .map_or(Sidechain::unconnected(self.silent), |key| {
                        key.sidechain(frames)
                    });
                let params = ParameterBlock {
                    lanes,
                    beats: self.beats,
                    rack_keys,
                };
                processors.effect(*id, start, buffer, key, params);
            }
            // The input delay produced a compensation buffer.
            graph::Operation::Compensation | graph::Operation::Fader(_) => {}
        }
    }
}

struct Closures<'a, S: ?Sized, F, G, H> {
    sources: &'a mut S,
    source: F,
    effects: G,
    boundary: H,
}

impl<S, F, G, H> Processors for Closures<'_, S, F, G, H>
where
    S: ?Sized,
    F: FnMut(&mut S, usize, u64, &mut [Frame], Option<InstrumentKey<'_>>, RackKeyBlock<'_>),
    G: FnMut(&S, EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
    H: FnMut(NodeId, &[Frame]),
{
    fn source(
        &mut self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        key: Option<InstrumentKey<'_>>,
        rack_keys: RackKeyBlock<'_>,
    ) {
        (self.source)(self.sources, track, start, frames, key, rack_keys);
    }

    fn effect(
        &mut self,
        id: EffectId,
        start: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        params: ParameterBlock<'_>,
    ) {
        (self.effects)(self.sources, id, start, frames, key, params);
    }

    fn boundary(&mut self, node: NodeId, frames: &[Frame]) {
        (self.boundary)(node, frames);
    }
}

impl Mixer {
    /// Return the group's nested tracks in document order, independent of audio output routing.
    pub fn group_descendants(&self, group: usize) -> &[usize] {
        self.graph
            .group_descendants
            .get(group)
            .map_or(&[], Vec::as_slice)
    }

    /// Prepare routing around a single processor per track and Master.
    /// Keyed multi-insert chains must use prepare_inserts and process_inserts.
    pub fn prepare(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: impl Into<f64>,
        max_block: usize,
        mut effect_latency: impl FnMut(NodeId) -> usize,
    ) -> Result<Self, MixerError> {
        Self::build(
            doc,
            tempo,
            sample_rate,
            max_block,
            false,
            |_| SourceLatency::Live(0).into(),
            |id| effect_latency(id.node),
        )
    }

    /// Prepare one processor per enabled manifest insert. The callback reports
    /// intrinsic latency, which the processor itself must implement.
    pub fn prepare_inserts(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: impl Into<f64>,
        max_block: usize,
        effect_latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        Self::prepare_inserts_with_source_latency(
            doc,
            tempo,
            sample_rate,
            max_block,
            |_| 0,
            effect_latency,
        )
    }

    /// A frame count describes a live producer. Pass `SourceLatency::Frozen`
    /// when the source already includes its routed inputs.
    pub fn prepare_inserts_with_source_latency<S: Into<SourceTiming>>(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: impl Into<f64>,
        max_block: usize,
        mut source_latency: impl FnMut(usize) -> S,
        effect_latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        Self::build(
            doc,
            tempo,
            sample_rate,
            max_block,
            true,
            |index| source_latency(index).into(),
            effect_latency,
        )
    }

    fn build(
        doc: &ProjectDocument,
        tempo: &TempoMap,
        sample_rate: impl Into<f64>,
        max_block: usize,
        inserts: bool,
        source_latency: impl FnMut(usize) -> SourceTiming,
        effect_latency: impl FnMut(EffectId) -> usize,
    ) -> Result<Self, MixerError> {
        let sample_rate = sample_rate.into();
        if !(0.5..=f64::from(u32::MAX)).contains(&sample_rate) || max_block == 0 {
            return Err(MixerError::InvalidSpec);
        }
        let graph = Graph::build(
            doc.manifest(),
            max_block,
            inserts,
            source_latency,
            effect_latency,
        )?;
        Ok(Self {
            master_law: graph.law,
            master_pan_callback: None,
            callback: None,

            held_beat: None,
            last_beat: 0.0,
            has_processed: false,
            graph,
            fade: None,
            inserts,
            tempo: tempo.clone(),
            sample_rate,
            beats: zeroed(max_block)?,
            silent: zeroed(max_block)?,
        })
    }

    /// Overwrite Main and the optional Cue output. The caller's processors must
    /// be realtime-safe and independent of the buffer partition size.
    pub fn process(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        cue: Option<&mut [Frame]>,
        source: impl FnMut(usize, u64, &mut [Frame]),
        mut effects: impl FnMut(NodeId, u64, &mut [Frame], &[Frame]),
    ) {
        assert!(!self.inserts, "insert mixers require process_inserts");
        self.process_inserts(
            start_frame,
            main,
            cue,
            source,
            |id, start, frames, key, _| {
                effects(id.node, start, frames, key.frames);
            },
        );
    }

    /// Overwrite outputs and deliver detector audio and automation
    /// to each insert. The caller applies detector gain and dry/wet as defined
    /// by its DSP. Cue is the same length as Main when supplied.
    pub fn process_inserts(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        cue: Option<&mut [Frame]>,
        source: impl FnMut(usize, u64, &mut [Frame]),
        effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
    ) {
        self.process_inserts_tapped(start_frame, main, cue, source, effects, |_, _, _| {});
    }

    /// Tap each node once per internal block, after its inserts and before its
    /// mixer controls, including Master and nodes without inserts.
    pub fn process_inserts_tapped(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        cue: Option<&mut [Frame]>,
        source: impl FnMut(usize, u64, &mut [Frame]),
        effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        tap: impl FnMut(NodeId, u64, &[Frame]),
    ) {
        self.process_inserts_observed(start_frame, main, cue, source, effects, (tap, |_, _, _| {}));
    }

    /// Observe each node before and after its fader. Muted or excluded nodes
    /// report silence to the post-fader observer even when their Cue is audible.
    pub fn process_inserts_observed(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        cue: Option<&mut [Frame]>,
        source: impl FnMut(usize, u64, &mut [Frame]),
        effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        observers: (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
    ) {
        self.process_inserts_with_aux(start_frame, main, (cue, None), source, effects, observers);
    }

    /// Keep pan-law transitions and feedback taps aligned to a render span.
    pub fn begin_callback(&mut self, frames: usize) {
        if self.master_pan_callback.is_none() {
            self.begin_master_pan_callback(frames);
        }
        self.callback = (frames != 0
            && (self.graph.has_feedback() || self.graph.monitors.is_some()))
        .then_some((0, frames));
    }

    /// Use the complete device callback even when its samples are emitted in shorter spans.
    pub fn begin_master_pan_callback(&mut self, frames: usize) {
        self.master_pan_callback =
            (frames != 0 && self.master_law != self.graph.law).then_some((0, frames));
    }

    pub fn process_inserts_with_aux(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        outputs: (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        mut source: impl FnMut(usize, u64, &mut [Frame]),
        effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        observers: (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
    ) {
        self.process_keyed_sources(
            start_frame,
            main,
            outputs,
            |track, start, frames, _| source(track, start, frames),
            effects,
            observers,
        );
    }

    pub fn process_keyed_sources(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        cue_aux: (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        source: impl FnMut(usize, u64, &mut [Frame], Option<InstrumentKey<'_>>),
        effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        (before, after): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
    ) {
        self.process_observed_keyed_sources(
            start_frame,
            main,
            cue_aux,
            source,
            effects,
            (before, after, |_, _| {}),
        );
    }

    /// Sources with no incoming instrument keys. Insert keys are resolved later.
    pub fn independent_sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.graph
            .stages
            .iter()
            .filter_map(|stage| match stage.operation {
                graph::Operation::Source(Some(track), _)
                    if stage.key.is_none() && stage.rack_keys.is_empty() =>
                {
                    Some(track)
                }
                _ => None,
            })
    }

    /// Whether only the track's own source and inserts shape its signal up to the
    /// fader. Incoming audio, a key in either direction, latency compensation and
    /// insert automation all tie the strip to the current block.
    pub fn is_independent_strip(&self, track: usize) -> bool {
        self.graph.is_independent_strip(track)
    }

    /// Whether the prepared graph has a track or return routed to Cue.
    pub fn has_cue_input(&self) -> bool {
        !self.graph.stages[self.graph.cue].inputs.is_empty()
    }

    pub fn process_observed_keyed_sources(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        (cue, aux): (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        mut source: impl FnMut(usize, u64, &mut [Frame], Option<InstrumentKey<'_>>),
        mut effects: impl FnMut(EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        (before, after, boundary): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, &[Frame]),
        ),
    ) {
        self.process_observed_rack_keyed_sources(
            start_frame,
            main,
            (cue, aux),
            (&mut (), |_, track, start, frames, key, _| {
                source(track, start, frames, key)
            }),
            |_, id, start, frames, key, params| effects(id, start, frames, key, params),
            (before, after, boundary),
        );
    }

    pub fn process_observed_rack_keyed_sources<S: ?Sized>(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        (cue, aux): (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        (sources, source): (
            &mut S,
            impl FnMut(&mut S, usize, u64, &mut [Frame], Option<InstrumentKey<'_>>, RackKeyBlock<'_>),
        ),
        effects: impl FnMut(&S, EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        (before, after, boundary): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, &[Frame]),
        ),
    ) {
        let mut processors = Closures {
            sources,
            source,
            effects,
            boundary,
        };
        self.process_waves(
            start_frame,
            main,
            (cue, aux),
            &mut processors,
            (before, after),
        );
    }

    /// Build the dependency schedule on the control thread from the sources and
    /// inserts that may leave the calling thread. Returns the widest wave.
    /// Below `narrowest`, the graph keeps its plain order. Two spreads tracks. One also
    /// hands out a track that renders alone.
    pub fn prepare_waves(
        &mut self,
        source: impl FnMut(usize) -> bool,
        effect: impl FnMut(EffectId) -> bool,
        narrowest: usize,
    ) -> usize {
        self.graph.prepare_waves(source, effect, narrowest)
    }

    /// Overwrite Main and the optional Cue output, handing independent strands
    /// to `Processors::wave` once prepare_waves has scheduled them.
    pub fn process_waves(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        (mut cue, aux): (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        processors: &mut impl Processors,
        (mut before, mut after): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
        ),
    ) {
        if let Some(output) = cue.as_ref() {
            assert_eq!(output.len(), main.len());
        }
        if let Some(aux) = aux {
            for input in [aux.main, aux.cue].into_iter().flatten() {
                assert_eq!(input.len(), main.len());
            }
            for gain in aux.main_gains.into_iter().flatten() {
                assert_eq!(gain.len(), main.len());
            }
        }
        let max_block = if self.graph.monitors.is_some() {
            self.beats.len().min(graph::FEEDBACK_FRAMES)
        } else {
            self.beats.len()
        };
        let law = self.graph.law;
        let cue_active = self.has_cue_input() || aux.is_some_and(|aux| aux.cue.is_some());
        let main_len = main.len();
        let (elapsed, callback_len) = self.callback.unwrap_or((0, main_len));
        let (pan_elapsed, pan_len) = self.master_pan_callback.unwrap_or((0, main_len));
        if elapsed == 0
            && let Some(monitors) = &mut self.graph.monitors
        {
            monitors.begin(callback_len, self.sample_rate);
        }
        let feedback = self.graph.has_feedback();
        let mut offset = 0;
        let mut last_block_size = 0;
        while offset < main_len {
            let history_offset = if feedback {
                (elapsed + offset) % graph::FEEDBACK_FRAMES
            } else {
                0
            };
            let limit = if feedback {
                max_block.min(graph::FEEDBACK_FRAMES - history_offset)
            } else {
                max_block
            };
            let end = offset + limit.min(main_len - offset);
            let block = &mut main[offset..end];
            let start = start_frame.saturating_add(offset as u64);
            let beats = &mut self.beats[..block.len()];
            if let Some(beat) = self.held_beat {
                beats.fill(beat);
            } else if self.graph.automated {
                for (offset, beat) in beats.iter_mut().enumerate() {
                    *beat = self.tempo.beat_at_sample(
                        start.saturating_add(offset as u64) as f64,
                        self.sample_rate,
                    );
                }
            }
            let silent = &self.silent[..block.len()];
            let master_fade = (self.master_law != law).then_some(PanFade {
                from: self.master_law,
                elapsed: (pan_elapsed + offset) as f64 + 1.0,
                duration: pan_len as f64,
            });
            let graph::Waves {
                steps,
                strands,
                members,
            } = &self.graph.waves;
            let plain = if steps.is_empty() {
                self.graph.stages.len()
            } else {
                0
            };
            let stages = graph::Stages::new(&mut self.graph.stages);
            for step in (0..plain)
                .map(graph::Step::Stage)
                .chain(steps.iter().cloned())
            {
                let mixed = Block {
                    beats,
                    silent,
                    history_offset,
                    monitors: self.graph.monitors.as_deref(),
                };
                let i = match step {
                    graph::Step::Stage(i) => i,
                    graph::Step::Wave(range) => {
                        let wave = Wave {
                            stages,
                            strands: &strands[range],
                            members,
                            block: mixed,
                        };
                        processors.wave(start, wave);
                        continue;
                    }
                };
                if i == self.graph.cue && !cue_active {
                    continue;
                }
                let (add, gains) = match aux {
                    Some(aux) if i == self.graph.main_input => (aux.main, aux.main_gains),
                    Some(aux) if i == self.graph.cue => (aux.cue, [None; 2]),
                    _ => (None, [None; 2]),
                };
                let aux = (
                    add.map(|add| &add[offset..end]),
                    gains.map(|gain| gain.map(|gain| &gain[offset..end])),
                );
                // SAFETY: steps run one at a time on this thread, after the
                // stages they read.
                unsafe { mixed.render(stages, i, start, false, aux, processors) };
                // SAFETY: render has returned its borrow of this stage.
                let stage = unsafe { stages.stage(i) };
                if let graph::Operation::Fader(fader) = &stage.operation {
                    let buffer = &mut stage.buffer[..beats.len()];
                    if let Some(id) = fader.id {
                        before(id, start, buffer);
                    }
                    fader.apply(beats, buffer, law, (self.fade, master_fade));
                    if let Some(id) = fader.id {
                        if let NodeId::Track(track) = id
                            && let Some(monitors) = &mut self.graph.monitors
                        {
                            monitors.write(track, buffer);
                        }
                        after(id, start, if fader.meter_audible { buffer } else { silent });
                    }
                }
            }
            if feedback {
                let finish = elapsed + end == callback_len
                    || history_offset + block.len() == graph::FEEDBACK_FRAMES;
                self.graph
                    .refresh_feedback(history_offset, block.len(), finish);
            }
            block.copy_from_slice(&self.graph.stages[self.graph.main].buffer[..block.len()]);
            if let Some(output) = cue.as_deref_mut() {
                let output = &mut output[offset..offset + block.len()];
                if cue_active {
                    output
                        .copy_from_slice(&self.graph.stages[self.graph.cue].buffer[..block.len()]);
                } else {
                    output.fill([0.0; 2]);
                }
            }
            if let Some(fade) = &mut self.fade {
                fade.elapsed += block.len() as f64;
                if fade.elapsed >= fade.duration {
                    self.fade = None;
                }
            }
            if let Some(monitors) = &mut self.graph.monitors {
                monitors.advance(block.len());
            }
            last_block_size = block.len();
            offset = end;
        }
        if main_len != 0 {
            self.callback =
                (elapsed + main_len < callback_len).then_some((elapsed + main_len, callback_len));
            if pan_elapsed + main_len >= pan_len {
                self.master_law = law;
                self.master_pan_callback = None;
            } else {
                self.master_pan_callback = Some((pan_elapsed + main_len, pan_len));
            }
            self.last_beat = self.beats[last_block_size - 1];
            self.has_processed = true;
        }
    }

    /// Whether a key closes a loop through an instrument part.
    pub fn loops_part_keys(&self) -> bool {
        self.graph.loops_part_keys()
    }

    /// Hand over the parts of the block just processed, for keys that close a loop.
    /// While `loops_part_keys` holds, call it after every internal block.
    pub fn publish_part_keys<'a>(&mut self, read: impl Fn(RackKeyPart) -> Option<&'a [Frame]>) {
        self.graph.publish_parts(read);
    }

    /// Listening gain for clicks rendered outside the normal Cue mix.
    pub fn cue_gain(&self) -> f32 {
        match &self.graph.stages[self.graph.cue].operation {
            graph::Operation::Fader(fader) => fader.controls_at(self.last_beat)[1],
            _ => unreachable!("prepared Cue fader"),
        }
    }

    pub fn master_controls(&self) -> [f32; 2] {
        match &self.graph.stages[self.graph.main].operation {
            graph::Operation::Fader(fader) => fader.controls_at(self.last_beat),
            _ => unreachable!("prepared master fader"),
        }
    }

    /// Hold the automation clock at the parked transport position during live preview.
    pub fn set_sample_phase(&mut self, phase: f64) {
        self.tempo.set_sample_phase(phase);
    }

    pub fn hold_automation_at(&mut self, frame: Option<u64>) {
        self.held_beat =
            frame.map(|frame| self.tempo.beat_at_sample(frame as f64, self.sample_rate));
        if let Some(beat) = self.held_beat {
            self.last_beat = beat;
            self.has_processed = true;
        }
    }

    pub fn has_automation(&self) -> bool {
        self.graph.automated
    }

    pub fn track_controls(&self, track: usize) -> Option<[f32; 2]> {
        if !self.has_processed || !self.graph.automated {
            return None;
        }
        self.graph
            .stages
            .iter()
            .find_map(|stage| match &stage.operation {
                graph::Operation::Fader(fader) if fader.id == Some(NodeId::Track(track)) => {
                    Some(fader.controls_at(self.last_beat))
                }
                _ => None,
            })
    }

    pub fn automated_effect_parameter(&self, effect: EffectId, param: usize) -> Option<f32> {
        if !self.has_processed || !self.graph.automated {
            return None;
        }
        self.graph
            .stages
            .iter()
            .rev()
            .find_map(|stage| match &stage.operation {
                graph::Operation::Effect { id, lanes } if *id == effect => lanes
                    .iter()
                    .rev()
                    .find(|lane| lane.parameter() == Parameter::Builtin(param))
                    .map(|lane| lane.curve.value_at(self.last_beat)),
                _ => None,
            })
    }

    /// Whether an active automation lane drives a parameter of `effect` (or its `child` in a rack).
    pub fn automates_effect(
        &self,
        effect: EffectId,
        child: Option<(usize, usize)>,
        matches: impl Fn(Parameter<'_>) -> bool,
    ) -> bool {
        if !self.graph.automated {
            return false;
        }
        self.graph
            .stages
            .iter()
            .any(|stage| match &stage.operation {
                graph::Operation::Effect { id, lanes } if *id == effect => lanes
                    .iter()
                    .any(|lane| lane.child == child && matches(lane.parameter())),
                _ => false,
            })
    }

    pub fn pan_law(&self) -> PanLaw {
        self.graph.law
    }

    pub fn set_pan_law(&mut self, law: PanLaw, checkpoint: bool) {
        if !checkpoint {
            self.graph.law = law;
            self.master_law = law;
            self.master_pan_callback = None;
            self.fade = None;
        } else if law != self.graph.law {
            let duration = self.sample_rate * 0.010;
            let elapsed = self.fade.map_or(0.0, |fade| fade.duration - fade.elapsed);
            self.fade = Some(PanFade {
                from: self.graph.law,
                elapsed,
                duration,
            });
            self.graph.law = law;
        }
    }

    /// Start or continue a pan-law transition at a graph handoff.
    pub fn continue_pan_law_from(&mut self, previous: &Self) {
        let law = self.graph.law;
        self.graph.law = previous.graph.law;
        self.fade = previous.fade;
        self.master_law = previous.master_law;
        self.set_pan_law(law, true);
    }

    /// Prepare the additional upstream paths used by a track freeze.
    pub fn prepare_track_capture(&mut self, track: usize) -> Result<(), MixerError> {
        self.graph.prepare_capture(track)
    }

    /// Open only the paths into the captured track that were gated by Solo.
    pub fn activate_track_capture(&mut self, track: usize) -> Result<(), MixerError> {
        self.graph.activate_capture(track)
    }

    pub fn deactivate_track_capture(&mut self) {
        self.graph.set_capture_active(false);
    }

    /// Take over the audio in flight from the graph this one replaces.
    pub fn continue_from(&mut self, previous: &mut Self, before: &impl PlacesBefore) {
        self.graph.continue_from(&mut previous.graph, before);
        self.last_beat = previous.last_beat;
        self.has_processed = previous.has_processed;
    }

    /// Move the playhead. The automated controls snap, and the delays ring on.
    pub fn jump(&mut self) {
        self.master_law = self.graph.law;
        self.master_pan_callback = None;
        self.callback = None;
    }

    /// Clear routing delay history after a discontinuity. Reset the external
    /// effect processors separately.
    pub fn reset(&mut self) {
        self.jump();
        self.graph.reset_capture();
        if let Some(monitors) = &mut self.graph.monitors {
            monitors.reset();
        }
        for stage in &mut self.graph.stages {
            stage.own_delay.reset();
            for input in &mut stage.inputs {
                input.delay.reset();
            }
            if let Some(key) = &mut stage.key {
                key.reset();
            }
            for (_, key) in &mut stage.rack_keys {
                key.reset();
            }
        }
    }

    /// Whether the graph's mute and solo gates allow this track to sound.
    pub fn track_audible(&self, track: usize) -> bool {
        self.graph.track_audible(track)
    }

    /// Cumulative latency present at the track's post-insert tap.
    pub fn track_latency(&self, track: usize) -> Option<usize> {
        self.graph.track_latency(track)
    }

    /// Direct-path compensation plus master inserts, excluding extra ordinary bus delays.
    pub fn main_latency(&self) -> usize {
        self.graph
            .flat_main_latency
            .unwrap_or_else(|| self.output_latency())
    }

    /// The latest path can trail the direct signal through ordinary groups and returns.
    pub fn output_latency(&self) -> usize {
        self.graph.stages[self.graph.main].arrival
    }

    /// How long the routing can still sound after its sources and inserts are silent.
    pub fn tail_frames(&self) -> u64 {
        let stages = self.graph.stages.iter();
        let latency = stages.map(|stage| stage.arrival).max().unwrap_or(0) as u64;
        let monitors = self.graph.monitors.as_ref();
        let (taps, lag) = monitors.map_or((0, 0), |monitors| monitors.taps());
        latency + taps as u64 * (latency + lag as u64)
    }

    pub fn cue_latency(&self) -> usize {
        self.graph.stages[self.graph.cue].arrival
    }

    /// Override a mixer lane until resumed. Call on the thread owning the mixer.
    pub fn set_override(&mut self, target: MixTarget, value: f32) -> Result<(), AutomationError> {
        if !value.is_finite() {
            return Err(AutomationError::NonFinite);
        }
        self.control(target)?.manual = Some(value);
        self.graph.automated = true;
        Ok(())
    }

    pub fn resume_automation(&mut self, target: MixTarget) -> Result<(), AutomationError> {
        self.control(target)?.manual = None;
        Ok(())
    }

    /// A transient touch takes precedence over both a manual override and the saved lane.
    pub fn preview_mix(
        &mut self,
        target: MixTarget,
        value: Option<f32>,
    ) -> Result<(), AutomationError> {
        if value.is_some_and(|v| !v.is_finite()) {
            return Err(AutomationError::NonFinite);
        }
        self.control(target)?.preview = value;
        Ok(())
    }

    /// Record a breakpoint on the control thread. Copy the lane back into the
    /// editing session to persist it with the project.
    pub fn record_point(&mut self, target: MixTarget, point: Point) -> Result<(), AutomationError> {
        self.control(target)?.curve.record(point)?;
        self.graph.automated = true;
        Ok(())
    }

    /// Read the rendered Volume or Pan lane from a staged document.
    pub fn prepare_track_automation(
        manifest: &serde_json::Value,
        target: MixTarget,
    ) -> Result<Automation, MixerError> {
        manifest::track_automation(manifest, target)
    }

    /// Swap a prepared lane without allocating or changing remote touches or manual overrides.
    pub fn swap_automation(
        &mut self,
        target: MixTarget,
        curve: &mut Automation,
        automated: &mut bool,
    ) -> Result<(), AutomationError> {
        std::mem::swap(&mut self.control(target)?.curve, curve);
        std::mem::swap(&mut self.graph.automated, automated);
        Ok(())
    }

    pub fn automation(&mut self, target: MixTarget) -> Result<&Automation, AutomationError> {
        Ok(&self.control(target)?.curve)
    }

    fn control(&mut self, target: MixTarget) -> Result<&mut automation::Control, AutomationError> {
        self.graph
            .control(target)
            .ok_or(AutomationError::UnknownTarget)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MixTarget {
    Volume(NodeId),
    Pan(NodeId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Parameter<'a> {
    Builtin(usize),
    Plugin(&'a str),
}

/// Chain insert address, including an optional nested Drum Rack chain.
pub type RackKeyPath = (Option<usize>, usize, usize);

/// Finds the places of a graph in the graph that it replaces.
pub trait PlacesBefore {
    fn node(&self, node: NodeId) -> Option<NodeId>;
    fn insert(&self, id: EffectId) -> Option<EffectId>;
    /// An effect in a rack. The instrument of a track has no slot.
    fn rack_key(&self, rack: EffectId, path: RackKeyPath) -> Option<RackKeyPath>;
    /// A chain of the instrument rack on a track.
    fn part(&self, track: usize, chain: usize) -> Option<usize>;
}

/// A graph with the same tracks and devices.
pub struct SamePlaces;

impl PlacesBefore for SamePlaces {
    fn node(&self, node: NodeId) -> Option<NodeId> {
        Some(node)
    }
    fn insert(&self, id: EffectId) -> Option<EffectId> {
        Some(id)
    }
    fn rack_key(&self, _: EffectId, path: RackKeyPath) -> Option<RackKeyPath> {
        Some(path)
    }
    fn part(&self, _: usize, chain: usize) -> Option<usize> {
        Some(chain)
    }
}

#[derive(Clone, Copy, Default)]
pub struct RackKeyBlock<'a> {
    keys: &'a [(RackKeyPath, graph::Key)],
    frames: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct RackKeyPart {
    pub track: usize,
    pub part: usize,
    pub audible: bool,
    pub pre: bool,
}

impl<'a> RackKeyBlock<'a> {
    pub fn is_empty(self) -> bool {
        self.keys.is_empty()
    }

    pub fn get(self, path: RackKeyPath) -> Option<(Sidechain<'a>, Option<RackKeyPart>)> {
        let (_, key) = self.keys.iter().find(|(address, _)| *address == path)?;
        Some((key.sidechain(self.frames), key.part()))
    }
}

#[derive(Clone, Copy, Default)]
pub struct ParameterBlock<'a> {
    lanes: &'a [automation::ParameterLane],
    beats: &'a [f64],
    rack_keys: &'a [(RackKeyPath, graph::Key)],
}

impl ParameterBlock<'_> {
    /// Return each already validated lane for processors that use piece-rate automation.
    pub fn lanes(&self) -> impl Iterator<Item = (Parameter<'_>, &Automation)> + '_ {
        self.lanes
            .iter()
            .filter(|lane| lane.child.is_none())
            .map(|lane| (lane.parameter(), &lane.curve))
    }

    pub fn addressed_lanes(
        &self,
    ) -> impl Iterator<Item = (Option<(usize, usize)>, Parameter<'_>, &Automation)> + '_ {
        self.lanes
            .iter()
            .map(|lane| (lane.child, lane.parameter(), &lane.curve))
    }

    pub fn rack_sidechain(&self, path: (usize, usize)) -> Option<Sidechain<'_>> {
        self.rack_keys
            .iter()
            .find(|(address, _)| *address == (None, path.0, path.1))
            .map(|(_, key)| key.sidechain(self.beats.len()))
    }

    pub fn values(&self, offset: usize) -> impl Iterator<Item = (Parameter<'_>, f32)> {
        self.lanes
            .iter()
            .filter(|lane| lane.child.is_none())
            .map(move |lane| (lane.parameter(), lane.curve.value_at(self.beats[offset])))
    }
}

fn zeroed<T: Copy + Default>(size: usize) -> Result<Vec<T>, MixerError> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size)?;
    buffer.resize(size, T::default());
    Ok(buffer)
}
