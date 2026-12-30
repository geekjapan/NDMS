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

#[derive(Clone, Copy, Debug, Default)]
pub struct AuxInput<'a> {
    pub main: Option<&'a [Frame]>,
    pub cue: Option<&'a [Frame]>,
    /// Gain for each frame of the Main mix, `main` included, ahead of its devices and fader.
    pub main_gain: Option<&'a [f32]>,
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

/// Independent inserts whose compensated main and detector buffers are ready.
/// The next wave cannot read these outputs until the batch callback returns.
pub struct InsertBatch<'a> {
    stages: &'a mut [Stage],
    steps: &'a [graph::Step],
    beats: &'a [f64],
    silent: &'a [Frame],
}

impl InsertBatch<'_> {
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn get(
        &mut self,
        index: usize,
    ) -> (EffectId, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>) {
        let stage = &mut self.stages[self.steps[index].index];
        let graph::Operation::Effect { id, lanes } = &stage.operation else {
            unreachable!("prepared insert")
        };
        let key = stage.key.as_ref().map_or(
            Sidechain {
                frames: self.silent,
                part: None,
                connected: false,
                gain_db: 0.0,
                mix: 1.0,
            },
            |key| key.sidechain(self.beats.len()),
        );
        (
            *id,
            &mut stage.buffer[..self.beats.len()],
            key,
            ParameterBlock {
                lanes,
                beats: self.beats,
                rack_keys: &stage.rack_keys,
            },
        )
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
        mut effects: impl FnMut(&S, EffectId, u64, &mut [Frame], Sidechain<'_>, ParameterBlock<'_>),
        (before, after, boundary): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, &[Frame]),
        ),
    ) {
        self.process_insert_waves(
            start_frame,
            main,
            (cue, aux),
            (sources, source),
            |sources, start, mut batch| {
                for i in 0..batch.len() {
                    let (id, buffer, key, params) = batch.get(i);
                    effects(sources, id, start, buffer, key, params);
                }
            },
            (before, after, boundary),
        );
    }

    /// Build the dependency schedule on the control thread. Returns the widest batch.
    pub fn prepare_insert_waves(&mut self, eligible: impl FnMut(EffectId) -> bool) -> usize {
        self.graph.prepare_waves(eligible)
    }

    pub fn process_insert_waves<S: ?Sized>(
        &mut self,
        start_frame: u64,
        main: &mut [Frame],
        (mut cue, aux): (Option<&mut [Frame]>, Option<AuxInput<'_>>),
        (sources, mut source): (
            &mut S,
            impl FnMut(&mut S, usize, u64, &mut [Frame], Option<InstrumentKey<'_>>, RackKeyBlock<'_>),
        ),
        mut effects: impl FnMut(&S, u64, InsertBatch<'_>),
        (mut before, mut after, mut boundary): (
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, u64, &[Frame]),
            impl FnMut(NodeId, &[Frame]),
        ),
    ) {
        if let Some(output) = cue.as_ref() {
            assert_eq!(output.len(), main.len());
        }
        if let Some(aux) = aux {
            for input in [aux.main, aux.cue].into_iter().flatten() {
                assert_eq!(input.len(), main.len());
            }
            if let Some(gain) = aux.main_gain {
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
                    *beat = self
                        .tempo
                        .frame_to_beat(start.saturating_add(offset as u64), self.sample_rate);
                }
            }
            let silent = &self.silent[..block.len()];
            let master_fade = (self.master_law != law).then_some(PanFade {
                from: self.master_law,
                elapsed: (pan_elapsed + offset) as f64 + 1.0,
                duration: pan_len as f64,
            });
            let waves = &self.graph.waves;
            for position in 0..self.graph.stages.len() {
                let step = waves.get(position).copied().unwrap_or(graph::Step {
                    index: position,
                    count: 1,
                });
                let i = step.index;
                if i == self.graph.cue && !cue_active {
                    continue;
                }
                let (ready, rest) = self.graph.stages.split_at_mut(i);
                let Stage {
                    operation,
                    inputs,
                    buffer,
                    key,
                    rack_keys,
                    own_delay,
                    ..
                } = &mut rest[0];
                let buffer = &mut buffer[..block.len()];
                let mut consumed = 0;
                if let graph::Operation::Source(Some(track), _) = operation {
                    buffer.fill([0.0; 2]);
                    let input = key
                        .as_mut()
                        .map(|key| key.instrument_key(ready, block.len(), history_offset));
                    for (_, key) in rack_keys.iter_mut() {
                        if key.part().is_none() {
                            key.instrument_key(ready, block.len(), history_offset);
                        }
                    }
                    if !self
                        .graph
                        .monitors
                        .as_ref()
                        .is_some_and(|m| m.read(*track, buffer))
                    {
                        source(
                            sources,
                            *track,
                            start,
                            buffer,
                            input,
                            RackKeyBlock {
                                keys: rack_keys,
                                frames: block.len(),
                            },
                        );
                    }
                    if !own_delay.is_empty() {
                        for frame in buffer.iter_mut() {
                            *frame = own_delay.push(*frame);
                        }
                    }
                } else if let Some(first) = inputs.first()
                    && first.initialize_unity(&ready[first.from].buffer[..block.len()], buffer)
                {
                    consumed = 1;
                } else {
                    buffer.fill([0.0; 2]);
                }
                for input in &mut inputs[consumed..] {
                    input.add(&ready[input.from].buffer[..block.len()], buffer);
                }
                if let Some(aux) = aux {
                    let add = if i == self.graph.main_input {
                        aux.main
                    } else if i == self.graph.cue {
                        aux.cue
                    } else {
                        None
                    };
                    if let Some(add) = add {
                        for (frame, value) in
                            buffer.iter_mut().zip(&add[offset..offset + block.len()])
                        {
                            frame[0] += value[0];
                            frame[1] += value[1];
                        }
                    }
                    if i == self.graph.main_input
                        && let Some(gain) = aux.main_gain
                    {
                        for (frame, gain) in
                            buffer.iter_mut().zip(&gain[offset..offset + block.len()])
                        {
                            *frame = frame.map(|sample| sample * gain);
                        }
                    }
                }
                match operation {
                    graph::Operation::Source(_, node) => boundary(*node, buffer),
                    graph::Operation::Compensation => {} // The input delay produced this buffer.
                    graph::Operation::Effect { .. } => {
                        if let Some(key) = key {
                            key.render(ready, block.len(), history_offset);
                        }
                        for (_, key) in rack_keys.iter_mut() {
                            key.render(ready, block.len(), history_offset);
                        }
                        if step.count > 0 {
                            let steps = if step.count == 1 {
                                std::slice::from_ref(&step)
                            } else {
                                &waves[position + 1 - step.count..=position]
                            };
                            effects(
                                sources,
                                start,
                                InsertBatch {
                                    stages: &mut self.graph.stages,
                                    steps,
                                    beats,
                                    silent,
                                },
                            );
                        }
                    }
                    graph::Operation::Fader(fader) => {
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
        self.held_beat = frame.map(|frame| self.tempo.frame_to_beat(frame, self.sample_rate));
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

    /// Clear routing delay history after a discontinuity. Reset the external
    /// effect processors separately.
    pub fn reset(&mut self) {
        self.master_law = self.graph.law;
        self.master_pan_callback = None;
        self.callback = None;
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

#[derive(Clone, Copy)]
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
