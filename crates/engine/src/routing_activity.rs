// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
};

use ndms_racks::BlockPeak;

use crate::{Frame, NodeId, Renderer, TrackSource};

/// The block number of whatever the look-ahead worker measures.
const AHEAD: u32 = u32::MAX;

/// Serials follow an authored endpoint across immutable renderer publications.
#[derive(Default)]
pub struct RoutingEndpointSerials {
    key: AtomicU64,
    output: AtomicU64,
    post_midi: AtomicU64,
}

impl RoutingEndpointSerials {
    pub fn activity_serial(&self, key: bool) -> u64 {
        if key { &self.key } else { &self.output }.load(Ordering::Relaxed)
    }

    pub fn midi_output_serial(&self) -> u64 {
        self.post_midi.load(Ordering::Relaxed)
    }
}

pub type ActivityEndpoint = Option<(u64, Arc<RoutingEndpointSerials>)>;

#[derive(Default)]
pub struct ActivityStripPlan {
    pub boundary: ActivityEndpoint,
    pub instrument: ActivityEndpoint,
    pub audio: Vec<ActivityEndpoint>,
    pub midi: Vec<ActivityEndpoint>,
}

#[derive(Default)]
pub struct RoutingActivityRequest {
    pending: AtomicBool,
    remaining: AtomicUsize,
}

impl RoutingActivityRequest {
    pub fn request(&self) {
        self.pending.store(true, Ordering::Relaxed);
    }

    pub(crate) fn begin(&self, nframes: usize, sample_rate: f64) -> bool {
        let previous = self.remaining.load(Ordering::Relaxed);
        let remaining = if self.pending.load(Ordering::Relaxed)
            && self.pending.swap(false, Ordering::Relaxed)
        {
            sample_rate.clamp(8_000.0, 384_000.0) as usize / 4
        } else {
            previous
        };
        if remaining == 0 {
            return false;
        }
        self.remaining
            .store(remaining.saturating_sub(nframes), Ordering::Relaxed);
        true
    }
}

/// Collect post-fader peaks only while the control thread polls this graph.
pub struct MixerPeaks {
    request: RoutingActivityRequest,
    tracks: Box<[[AtomicU32; 2]]>,
}

impl Renderer {
    pub fn observe_track_peaks(&mut self) -> Arc<MixerPeaks> {
        let peaks = Arc::new(MixerPeaks {
            request: RoutingActivityRequest::default(),
            tracks: self.tracks.iter().map(|_| Default::default()).collect(),
        });
        self.track_peaks = Some(Arc::clone(&peaks));
        peaks
    }
}

impl MixerPeaks {
    pub fn take(&self) -> Vec<[f32; 2]> {
        self.request.request();
        self.tracks
            .iter()
            .map(|pair| {
                pair.each_ref()
                    .map(|peak| f32::from_bits(peak.swap(0, Ordering::Relaxed)))
            })
            .collect()
    }

    /// Whether a track has been louder than this since the last `take`. Leaves the peaks in place.
    pub fn is_above(&self, level: f32) -> bool {
        self.request.request();
        self.tracks
            .iter()
            .flatten()
            .any(|peak| f32::from_bits(peak.load(Ordering::Relaxed)) > level)
    }

    pub(crate) fn begin(&self, frames: usize, rate: f64) -> bool {
        self.request.begin(frames, rate)
    }

    pub(crate) fn observe(&self, track: usize, frames: &[Frame]) {
        let mut peaks = [0.0_f32; 2];
        for frame in frames {
            for (peak, sample) in peaks.iter_mut().zip(frame) {
                if sample.is_finite() {
                    *peak = peak.max(sample.abs());
                }
            }
        }
        for (slot, peak) in self.tracks[track].iter().zip(peaks) {
            if peak > 0.0 {
                slot.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

pub struct RoutingActivityPlan {
    pub requested: Arc<RoutingActivityRequest>,
    pub master: ActivityStripPlan,
    pub tracks: Vec<ActivityStripPlan>,
}

struct Endpoint {
    ahead: Arc<AtomicBool>,
    key: BlockPeak,
    output: BlockPeak,
    serials: Arc<RoutingEndpointSerials>,
    output_pulse_block: AtomicU32,
    post_pulse_block: AtomicU32,
}

impl Endpoint {
    fn pulse_key(&self) {
        self.serials.key.fetch_add(1, Ordering::Relaxed);
    }

    fn pulse(&self, block: u32, post: bool) {
        let (stamp, counter) = if post {
            (&self.post_pulse_block, &self.serials.post_midi)
        } else {
            (&self.output_pulse_block, &self.serials.output)
        };
        if stamp.load(Ordering::Relaxed) != block {
            stamp.store(block, Ordering::Relaxed);
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Strip {
    /// The callback plays what the worker rendered and measured before.
    ahead: Arc<AtomicBool>,
    audio_boundary: bool,
    boundary: Option<Arc<Endpoint>>,
    instrument: Option<Arc<Endpoint>>,
    audio: Vec<Option<Arc<Endpoint>>>,
    midi: Vec<Option<Arc<Endpoint>>>,
}

/// Current graph values. The renderer is the sole publisher.
pub struct RoutingActivityReadback {
    completed: AtomicU32,
    endpoints: BTreeMap<u64, Arc<Endpoint>>,
    master: Strip,
    tracks: Vec<Strip>,
}

pub(crate) struct RoutingRenderActivity {
    requested: Arc<RoutingActivityRequest>,
    readback: Arc<RoutingActivityReadback>,
    sequence: u32,
    active: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ActivityBlock<'a> {
    readback: &'a RoutingActivityReadback,
    active: bool,
    sequence: u32,
}

impl RoutingActivityReadback {
    /// Stamp of the last measured callback, or zero while nothing asks for levels.
    pub fn block(&self) -> u32 {
        self.completed.load(Ordering::Acquire)
    }

    pub fn peak(&self, identity: u64, key: bool) -> f32 {
        self.endpoints.get(&identity).map_or(0.0, |endpoint| {
            let value = if key { &endpoint.key } else { &endpoint.output };
            let completed = self.block();
            if completed != 0 && endpoint.ahead.load(Ordering::Relaxed) {
                value.read(AHEAD)
            } else {
                value.read(completed)
            }
        })
    }

    /// Say whether the track plays what the worker measured.
    pub(crate) fn set_ahead(&self, track: usize, ahead: bool) {
        if let Some(strip) = self.tracks.get(track) {
            strip.ahead.store(ahead, Ordering::Relaxed);
        }
    }

    fn strip(&self, node: NodeId) -> Option<&Strip> {
        match node {
            NodeId::Master => Some(&self.master),
            NodeId::Track(track) => self.tracks.get(track),
        }
    }
}

impl Renderer {
    pub fn observe_routing_activity(
        &mut self,
        plan: RoutingActivityPlan,
    ) -> Arc<RoutingActivityReadback> {
        let mut endpoints = BTreeMap::new();
        let mut bind = |plan: ActivityStripPlan, audio_boundary| {
            let ahead = Arc::<AtomicBool>::default();
            let mut slot = |entry: ActivityEndpoint| {
                entry.map(|(id, serials)| {
                    let endpoint = Arc::new(Endpoint {
                        ahead: Arc::clone(&ahead),
                        key: BlockPeak::default(),
                        output: BlockPeak::default(),
                        serials,
                        output_pulse_block: AtomicU32::default(),
                        post_pulse_block: AtomicU32::default(),
                    });
                    endpoints.insert(id, Arc::clone(&endpoint));
                    endpoint
                })
            };
            Strip {
                audio_boundary,
                boundary: slot(plan.boundary),
                instrument: slot(plan.instrument),
                audio: plan.audio.into_iter().map(&mut slot).collect(),
                midi: plan.midi.into_iter().map(slot).collect(),
                ahead,
            }
        };
        let master = bind(plan.master, true);
        let tracks = plan
            .tracks
            .into_iter()
            .zip(&self.tracks)
            .map(|(plan, source)| {
                bind(
                    plan,
                    !matches!(
                        source,
                        TrackSource::Instrument(_) | TrackSource::Frozen { .. }
                    ),
                )
            })
            .collect();
        let readback = Arc::new(RoutingActivityReadback {
            completed: AtomicU32::new(0),
            endpoints,
            master,
            tracks,
        });
        self.routing_activity = Some(RoutingRenderActivity {
            requested: plan.requested,
            readback: Arc::clone(&readback),
            sequence: 0,
            active: false,
        });
        self.share_activity_ahead();
        readback
    }

    pub fn routing_activity(&self) -> Option<&RoutingActivityReadback> {
        self.routing_activity
            .as_ref()
            .map(|activity| activity.readback.as_ref())
    }
}

impl RoutingRenderActivity {
    /// Start a callback. Returns the stamp for the racks when it changed, or zero to stop them.
    pub(crate) fn begin(&mut self, nframes: usize, sample_rate: f64) -> Option<u32> {
        self.sequence = self.sequence % (AHEAD - 1) + 1;
        let measured =
            std::mem::replace(&mut self.active, self.requested.begin(nframes, sample_rate));
        if self.active {
            Some(self.sequence)
        } else {
            measured.then_some(0)
        }
    }

    pub(crate) fn readback(&self) -> &Arc<RoutingActivityReadback> {
        &self.readback
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn block(&self) -> ActivityBlock<'_> {
        ActivityBlock {
            readback: &self.readback,
            active: self.active,
            sequence: self.sequence,
        }
    }
}

impl<'a> ActivityBlock<'a> {
    /// One chunk of the look-ahead. It replaces what the chunk before it measured.
    pub(crate) fn ahead(readback: &'a RoutingActivityReadback, track: usize, active: bool) -> Self {
        if let Some(strip) = readback.tracks.get(track) {
            let inserts = strip.audio.iter().flatten();
            for endpoint in strip
                .boundary
                .iter()
                .chain(&strip.instrument)
                .chain(inserts)
            {
                endpoint.key.clear();
                endpoint.output.clear();
                endpoint.output_pulse_block.store(0, Ordering::Relaxed);
                endpoint.post_pulse_block.store(0, Ordering::Relaxed);
            }
        }
        Self {
            readback,
            active,
            sequence: AHEAD,
        }
    }

    pub(crate) fn finish(self, master: &[Frame]) {
        self.audio_boundary(NodeId::Master, master);
        if self.active {
            self.readback
                .completed
                .store(self.sequence, Ordering::Release);
        } else if self.readback.completed.load(Ordering::Relaxed) != 0 {
            self.readback.completed.store(0, Ordering::Release);
        }
    }

    pub(crate) fn audio_boundary(self, node: NodeId, frames: &[Frame]) {
        if self.active
            && let Some(endpoint) = self
                .readback
                .strip(node)
                .filter(|s| s.audio_boundary)
                .and_then(|s| s.boundary.as_ref())
        {
            endpoint.output.observe(self.sequence, frames);
        }
    }

    pub(crate) fn instrument(self, track: usize, frames: &[Frame], key: Option<&[Frame]>) {
        if self.active
            && let Some(endpoint) = self
                .readback
                .strip(NodeId::Track(track))
                .and_then(|s| s.instrument.as_ref())
        {
            endpoint.output.observe(self.sequence, frames);
            if let Some(key) = key {
                endpoint.key.observe(self.sequence, key);
            }
        }
    }

    pub(crate) fn audio_effect(
        self,
        node: NodeId,
        slot: usize,
        frames: &[Frame],
        key: Option<&[Frame]>,
    ) {
        if self.active
            && let Some(endpoint) = self
                .readback
                .strip(node)
                .and_then(|s| s.audio.get(slot))
                .and_then(Option::as_ref)
        {
            endpoint.output.observe(self.sequence, frames);
            if let Some(key) = key {
                endpoint.key.observe(self.sequence, key);
            }
        }
    }

    /// MIDI that reached a device's detector (RenderMidiAndSynth.cpp 818).
    pub(crate) fn midi_key(self, node: NodeId, slot: usize) {
        if self.active
            && let Some(endpoint) = self
                .readback
                .strip(node)
                .and_then(|s| s.audio.get(slot))
                .and_then(Option::as_ref)
        {
            endpoint.pulse_key();
        }
    }

    pub(crate) fn midi(self, track: usize, post: bool) {
        if (post || self.active)
            && let Some(endpoint) = self
                .readback
                .strip(NodeId::Track(track))
                .and_then(|s| s.boundary.as_ref())
        {
            endpoint.pulse(self.sequence, post);
        }
    }

    pub(crate) fn midi_effect(self, track: usize, slot: usize) {
        if self.active
            && let Some(endpoint) = self
                .readback
                .strip(NodeId::Track(track))
                .and_then(|s| s.midi.get(slot))
                .and_then(Option::as_ref)
        {
            endpoint.pulse(self.sequence, false);
        }
    }
}
