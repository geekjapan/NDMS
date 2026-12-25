// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{HashMap, TryReserveError, hash_map::Entry};
use std::sync::{Arc, Mutex};

use ndms_media::Audio;
use ndms_mixer::{EffectId, Frame, NodeId};
use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, PluginControl, PluginEffect, PluginError, PluginHost, PluginId,
};
use ndms_project::ProjectDocument;
use thiserror::Error;

use crate::{RenderError, Renderer, custom::CustomPrograms};

const MAX_HOSTED_LATENCY: usize = 1_048_576;

pub type HostedNode = NodeId;

#[derive(Debug, Error)]
pub enum HostedInsertError {
    #[error("the hosted effect has not completed loading")]
    NotReady,
    #[error("the hosted effect and control belong to different workers")]
    WrongControl,
    #[error("the hosted effect control is busy or unavailable")]
    ControlUnavailable,
    #[error("invalid hosted insert binding at {0:?}")]
    InvalidBinding(EffectId),
    #[error("more than one prepared instance was supplied for {0:?}")]
    Duplicate(EffectId),
    #[error("the approved plugin at {0:?} does not match the project plugin")]
    PluginMismatch(EffectId),
    #[error("the approved plugin at {insert:?} uses {actual} Hz, expected {expected} Hz")]
    SampleRate {
        insert: EffectId,
        actual: u32,
        expected: u32,
    },
    #[error("hosted insert {0:?} has an unsupported sidechain or automation lane")]
    UnsupportedRouting(EffectId),
    #[error("hosted insert latency exceeds the supported range")]
    Latency,
    #[error("cannot allocate the latency-aligned hosted insert buffers")]
    Allocation(#[source] TryReserveError),
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HostedTelemetry {
    pub inserts: u64,
    pub unavailable: u64,
    pub underruns: u64,
    pub late_blocks: u64,
    pub minimum_pipeline_frames: u64,
}

impl HostedTelemetry {
    pub(crate) fn merge(&mut self, other: Self) {
        self.inserts = self.inserts.saturating_add(other.inserts);
        self.unavailable = self.unavailable.saturating_add(other.unavailable);
        self.underruns = self.underruns.saturating_add(other.underruns);
        self.late_blocks = self.late_blocks.saturating_add(other.late_blocks);
        self.minimum_pipeline_frames =
            match (self.minimum_pipeline_frames, other.minimum_pipeline_frames) {
                (0, frames) | (frames, 0) => frames,
                (left, right) => left.min(right),
            };
    }
}

struct Binding {
    insert: EffectId,
    plugin: PluginId,
    rate: u32,
    latency: usize,
}

/// A single explicitly opened playback instance bound to one document insert.
pub struct PreparedHostedInsert {
    binding: Binding,
    endpoint: PluginEffect,
    control: Arc<Mutex<PluginControl>>,
}

impl PreparedHostedInsert {
    /// Call on the control thread after the worker reports Ready.
    pub fn new(
        node: HostedNode,
        slot: usize,
        endpoint: PluginEffect,
        control: Arc<Mutex<PluginControl>>,
    ) -> Result<Self, HostedInsertError> {
        if !endpoint.is_ready() {
            return Err(HostedInsertError::NotReady);
        }
        let guard = control
            .try_lock()
            .map_err(|_| HostedInsertError::ControlUnavailable)?;
        if !endpoint.belongs_to(&guard) {
            return Err(HostedInsertError::WrongControl);
        }
        drop(guard);
        let binding = Binding {
            insert: EffectId {
                node,
                slot: Some(slot),
            },
            plugin: endpoint.plugin_id(),
            rate: endpoint.sample_rate(),
            latency: endpoint.latency_frames() as usize,
        };
        Ok(Self {
            binding,
            endpoint,
            control,
        })
    }
}

/// A separate, explicitly opened host for blocking offline use.
pub struct PreparedOfflineHostedInsert {
    binding: Binding,
    host: PluginHost,
}

impl PreparedOfflineHostedInsert {
    pub fn new(node: HostedNode, slot: usize, host: PluginHost) -> Result<Self, HostedInsertError> {
        let info = host.info();
        let binding = Binding {
            insert: EffectId {
                node,
                slot: Some(slot),
            },
            plugin: info.descriptor.id,
            rate: info.sample_rate,
            latency: (info.latency_frames as usize)
                .checked_add(BLOCK_FRAMES)
                .ok_or(HostedInsertError::Latency)?,
        };
        Ok(Self { binding, host })
    }
}

/// Keeps the blocking host inaccessible to the realtime renderer and output endpoint.
pub struct HostedOfflineRenderer {
    renderer: Renderer,
    failed: bool,
}

impl HostedOfflineRenderer {
    pub fn prepare(
        document: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedOfflineHostedInsert>,
    ) -> Result<Self, RenderError> {
        Self::prepare_with_custom(document, rate, inserts, &CustomPrograms::default())
    }

    /// Assemble an offline graph from independent synchronous hosts and approved programs.
    pub fn prepare_with_custom(
        document: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedOfflineHostedInsert>,
        custom: &CustomPrograms,
    ) -> Result<Self, RenderError> {
        let hosted = HostedInserts::bind_offline(document, rate, inserts)?;
        Ok(Self {
            renderer: Renderer::prepare_hosted(document, rate, hosted, &custom.for_offline())?,
            failed: false,
        })
    }

    pub fn duration_frames(&self) -> u64 {
        self.renderer.duration_frames()
    }

    pub fn position(&self) -> u64 {
        self.renderer.position()
    }

    pub fn sample_rate(&self) -> u32 {
        self.renderer.sample_rate()
    }

    pub fn seek(&mut self, frame: u64) -> Result<(), RenderError> {
        self.check_host()?;
        self.renderer.seek(frame);
        self.check_host()
    }

    pub fn process(&mut self, output: &mut [Frame]) -> Result<(), RenderError> {
        self.check_host()?;
        self.renderer.process(output);
        self.check_host()?;
        self.renderer.check_fault()
    }

    pub fn process_track_tap(
        &mut self,
        output: &mut [Frame],
        track: usize,
        tap: &mut [Frame],
    ) -> Result<(), RenderError> {
        self.check_host()?;
        let result = self.renderer.process_track_tap(output, track, tap);
        self.check_host()?;
        result
    }

    pub fn render(&mut self, frames: usize, block_size: usize) -> Result<Audio, RenderError> {
        self.check_host()?;
        if block_size == 0 {
            return Err(RenderError::InvalidBlockSize);
        }
        let mut output = Vec::new();
        output
            .try_reserve_exact(frames)
            .map_err(RenderError::OutputAllocation)?;
        output.resize(frames, [0.0; 2]);
        for block in output.chunks_mut(block_size) {
            self.process(block)?;
        }
        Ok(Audio {
            sample_rate: self.sample_rate(),
            frames: output,
        })
    }

    fn check_host(&mut self) -> Result<(), RenderError> {
        if let Some(error) = self.renderer.take_hosted_error() {
            self.failed = true;
            return Err(HostedInsertError::Plugin(error).into());
        }
        if self.failed {
            return Err(HostedInsertError::Plugin(PluginError::Protocol(
                "offline renderer stopped after a plugin error",
            ))
            .into());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct HostedInserts(HashMap<EffectId, HostedProcessor>);

impl HostedInserts {
    pub(crate) fn bind(
        document: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedHostedInsert>,
    ) -> Result<Self, HostedInsertError> {
        let mut bindings = Self::default();
        for PreparedHostedInsert {
            binding,
            endpoint,
            control,
        } in inserts
        {
            if !endpoint.is_ready() {
                return Err(HostedInsertError::NotReady);
            }
            bindings.insert(
                document,
                rate,
                binding,
                Host::Realtime(Box::new(RealtimeHost {
                    endpoint,
                    _control: control,
                })),
            )?;
        }
        Ok(bindings)
    }

    fn bind_offline(
        document: &ProjectDocument,
        rate: u32,
        inserts: Vec<PreparedOfflineHostedInsert>,
    ) -> Result<Self, HostedInsertError> {
        let mut bindings = Self::default();
        for PreparedOfflineHostedInsert { binding, host } in inserts {
            bindings.insert(
                document,
                rate,
                binding,
                Host::Offline(Box::new(OfflineHost {
                    host,
                    output: None,
                    error: None,
                    failed: false,
                })),
            )?;
        }
        Ok(bindings)
    }

    fn insert(
        &mut self,
        document: &ProjectDocument,
        rate: u32,
        binding: Binding,
        mut host: Host,
    ) -> Result<(), HostedInsertError> {
        let insert = binding.insert;
        if binding.rate != rate {
            return Err(HostedInsertError::SampleRate {
                insert,
                actual: binding.rate,
                expected: rate,
            });
        }
        let manifest = document.manifest();
        let owner = match insert.node {
            NodeId::Track(track) => &manifest["tracks"][track],
            NodeId::Master => &manifest["master"],
        };
        let index = insert.slot.expect("prepared device slot");
        let device = &owner["devices"][index];
        if !device.is_object()
            || device["bypassed"].as_bool() == Some(true)
            || device["builtinKind"].as_i64().is_none_or(|kind| kind >= 0)
        {
            return Err(HostedInsertError::InvalidBinding(insert));
        }
        if device["pluginId"].as_str().and_then(|id| id.parse().ok()) != Some(binding.plugin) {
            return Err(HostedInsertError::PluginMismatch(insert));
        }
        let automated = owner["automation"].as_array().is_some_and(|lanes| {
            lanes.iter().any(|lane| {
                matches!(lane["target"].as_i64(), Some(2 | 3))
                    && lane["deviceIndex"].as_u64() == Some(index as u64)
                    && lane["points"]
                        .as_array()
                        .is_some_and(|points| !points.is_empty())
            })
        });
        if automated
            || device["sidechainSource"]
                .as_i64()
                .is_some_and(|track| track >= 0)
        {
            return Err(HostedInsertError::UnsupportedRouting(insert));
        }
        let Entry::Vacant(entry) = self.0.entry(insert) else {
            return Err(HostedInsertError::Duplicate(insert));
        };
        if let Host::Offline(offline) = &mut host {
            match offline.host.set_offline(true) {
                Ok(()) => {}
                // Some AUs omit the optional hint while their synchronous process path remains available.
                Err(PluginError::Rejected(message))
                    if message == "Audio Unit does not expose an offline-mode switch" => {}
                Err(error) => return Err(error.into()),
            }
        }
        entry.insert(HostedProcessor::new(host, binding.latency)?);
        Ok(())
    }

    pub(crate) fn take(&mut self, insert: EffectId) -> Option<HostedProcessor> {
        self.0.remove(&insert)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

struct RealtimeHost {
    endpoint: PluginEffect,
    // The graph returns this handle with the endpoint to the control thread.
    _control: Arc<Mutex<PluginControl>>,
}

struct OfflineHost {
    host: PluginHost,
    output: Option<AudioBlock>,
    error: Option<PluginError>,
    failed: bool,
}

impl OfflineHost {
    fn fail(&mut self, error: PluginError) {
        self.failed = true;
        self.error = Some(error);
    }
}

enum Host {
    Realtime(Box<RealtimeHost>),
    Offline(Box<OfflineHost>),
}

pub(crate) struct HostedProcessor {
    host: Host,
    input: AudioBlock,
    wet: Option<AudioBlock>,
    tile_offset: usize,
    dry: DryDelay,
}

impl HostedProcessor {
    fn new(host: Host, latency: usize) -> Result<Self, HostedInsertError> {
        Ok(Self {
            host,
            input: [[0.0; 2]; BLOCK_FRAMES],
            wet: None,
            tile_offset: 0,
            dry: DryDelay::new(latency)?,
        })
    }

    pub(crate) fn latency_frames(&self) -> usize {
        self.dry.samples.len()
    }

    pub(crate) fn is_realtime(&self) -> bool {
        matches!(self.host, Host::Realtime(_))
    }

    pub(crate) fn reset(&mut self) {
        self.wet = None;
        self.tile_offset = 0;
        self.dry.reset();
        match &mut self.host {
            Host::Realtime(host) => host.endpoint.reset_audio(),
            Host::Offline(host) => {
                host.output = None;
                if !host.failed
                    && let Err(error) = host.host.reset()
                {
                    host.fail(error);
                }
            }
        }
    }

    pub(crate) fn process(&mut self, frames: &mut [Frame]) {
        for frame in frames {
            if self.tile_offset == 0 {
                self.wet = match &mut self.host {
                    Host::Realtime(host) => host.endpoint.take_previous_wet(),
                    Host::Offline(host) => host.output.take(),
                };
            }

            let input = frame.map(|value| if value.is_finite() { value } else { 0.0 });
            let offset = self.tile_offset;
            self.input[offset] = input;
            let dry = self.dry.tick(input);
            *frame = self.wet.as_ref().map_or(dry, |wet| wet[offset]);
            self.tile_offset += 1;

            if self.tile_offset == BLOCK_FRAMES {
                self.tile_offset = 0;
                match &mut self.host {
                    Host::Realtime(host) => host.endpoint.submit_block(&self.input),
                    Host::Offline(host) if !host.failed => {
                        match host.host.process(&self.input, &[]) {
                            Ok(wet) => host.output = Some(wet),
                            Err(error) => host.fail(error),
                        }
                    }
                    Host::Offline(_) => {}
                }
            }
        }
    }

    pub(crate) fn telemetry(&self) -> HostedTelemetry {
        match &self.host {
            Host::Realtime(host) => HostedTelemetry {
                inserts: 1,
                unavailable: u64::from(!host.endpoint.is_ready()),
                underruns: host.endpoint.underruns(),
                late_blocks: host.endpoint.late_blocks(),
                minimum_pipeline_frames: u64::from(host.endpoint.pipeline_latency_frames()),
            },
            Host::Offline(_) => HostedTelemetry::default(),
        }
    }

    pub(crate) fn take_error(&mut self) -> Option<PluginError> {
        match &mut self.host {
            Host::Offline(host) => host.error.take(),
            Host::Realtime(_) => None,
        }
    }
}

struct DryDelay {
    samples: Vec<Frame>,
    position: usize,
    filled: usize,
}

impl DryDelay {
    fn new(frames: usize) -> Result<Self, HostedInsertError> {
        if !(BLOCK_FRAMES..=MAX_HOSTED_LATENCY).contains(&frames) {
            return Err(HostedInsertError::Latency);
        }
        let mut samples = Vec::new();
        samples
            .try_reserve_exact(frames)
            .map_err(HostedInsertError::Allocation)?;
        samples.resize(frames, [0.0; 2]);
        Ok(Self {
            samples,
            position: 0,
            filled: 0,
        })
    }

    fn reset(&mut self) {
        self.position = 0;
        self.filled = 0;
    }

    fn tick(&mut self, input: Frame) -> Frame {
        let old = std::mem::replace(&mut self.samples[self.position], input);
        self.position += 1;
        if self.position == self.samples.len() {
            self.position = 0;
        }
        if self.filled == self.samples.len() {
            return old;
        }
        self.filled += 1;
        [0.0; 2]
    }
}
