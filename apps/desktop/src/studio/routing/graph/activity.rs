// SPDX-License-Identifier: AGPL-3.0-only
// Global cable levels follow Nota ModularView.Global.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{cell::Cell, collections::BTreeMap, sync::Arc};

use ndms_engine::{
    ActivityStripPlan, MixerPeaks, RackAddress, Renderer, RoutingActivityPlan,
    RoutingActivityReadback, RoutingActivityRequest, RoutingEndpointSerials,
};
use ndms_session::{DeviceKind, ProjectSession, TrackId};

use super::{
    Graph, Jack, NodeId,
    model::{RackHost, RackPart, Wire},
};
use crate::song::array;

#[derive(Default)]
struct Pulse {
    last: Cell<Option<u64>>,
    until: Cell<f64>,
}

impl Pulse {
    fn level(&self, serial: u64, now: f64) -> f32 {
        if self
            .last
            .replace(Some(serial))
            .is_some_and(|last| last != serial)
            && serial != 0
        {
            self.until.set(now + 1. / 6.);
        }
        f32::from(serial != 0 && now < self.until.get())
    }
}

struct Endpoint {
    id: u64,
    serials: Arc<RoutingEndpointSerials>,
    output: Pulse,
    post: Pulse,
}

pub(crate) struct RoutingMeters {
    pub(crate) peaks: Arc<MixerPeaks>,
    request: Arc<RoutingActivityRequest>,
    levels: Arc<RoutingActivityReadback>,
    endpoints: BTreeMap<NodeId, Endpoint>,
    racks: BTreeMap<(RackHost, Option<usize>), ndms_racks::RackReadback>,
}

#[derive(Clone, Copy)]
pub(crate) struct Activity<'a> {
    pub(crate) meters: &'a RoutingMeters,
    pub(crate) peaks: &'a [[f32; 2]],
}

impl RoutingMeters {
    pub(crate) fn observe(renderer: &mut Renderer, session: &ProjectSession) -> Self {
        let manifest = session.document().manifest();
        let request = Arc::new(RoutingActivityRequest::default());
        let mut endpoints = BTreeMap::new();
        let mut bind = |node| {
            let id = endpoints.len() as u64 + 1;
            let serials = Arc::new(RoutingEndpointSerials::default());
            endpoints.insert(
                node,
                Endpoint {
                    id,
                    serials: serials.clone(),
                    output: Pulse::default(),
                    post: Pulse::default(),
                },
            );
            Some((id, serials))
        };
        let master = ActivityStripPlan {
            boundary: bind(NodeId::Master),
            audio: (0..array(&manifest["master"]["devices"]).len())
                .map(|i| bind(NodeId::MasterDevice(i)))
                .collect(),
            ..Default::default()
        };
        let tracks = array(&manifest["tracks"])
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let Some(track) = session.track_id(index) else {
                    return ActivityStripPlan::default();
                };
                let boundary = bind(NodeId::Input(track));
                let mut slot = |stage, i| {
                    bind(NodeId::Device(
                        session.device_id_at_track_index(index, stage, i)?,
                    ))
                };
                ActivityStripPlan {
                    boundary,
                    instrument: slot(DeviceKind::Instrument, 0),
                    audio: (0..array(&row["devices"]).len())
                        .map(|i| slot(DeviceKind::Audio, i))
                        .collect(),
                    midi: (0..array(&row["midiEffects"]).len())
                        .map(|i| slot(DeviceKind::Midi, i))
                        .collect(),
                }
            })
            .collect();
        let levels = renderer.observe_routing_activity(RoutingActivityPlan {
            requested: request.clone(),
            master,
            tracks,
        });
        let racks = renderer
            .observe_racks()
            .into_iter()
            .filter_map(|rack| {
                let (kind, slot, drum) = match rack.address {
                    RackAddress::Instrument => (DeviceKind::Instrument, 0, None),
                    RackAddress::Drum(c) => (DeviceKind::Instrument, 0, Some(c)),
                    RackAddress::Audio(slot) => (DeviceKind::Audio, slot, None),
                    RackAddress::Midi(slot) => (DeviceKind::Midi, slot, None),
                };
                let host = match rack.node {
                    ndms_engine::NodeId::Track(index) => {
                        RackHost::Device(session.device_id_at_track_index(index, kind, slot)?)
                    }
                    ndms_engine::NodeId::Master => RackHost::Master(slot),
                };
                Some(((host, drum), rack.readback))
            })
            .collect();
        Self {
            peaks: renderer.observe_track_peaks(),
            request,
            levels,
            endpoints,
            racks,
        }
    }
}

impl Activity<'_> {
    pub(super) fn request(self) {
        self.meters.request.request();
    }

    fn level(
        self,
        session: &ProjectSession,
        wire: &Wire,
        owner: Option<TrackId>,
        now: f64,
    ) -> Option<f32> {
        let (from, signal) = wire.from;
        let meters = self.meters;
        if let NodeId::Output(track) = from
            && matches!(signal, Jack::Main | Jack::Send)
        {
            let index = session.track_index(track)?;
            let [left, right] = *self.peaks.get(index)?;
            let gain = if let (Jack::Send, NodeId::Input(target)) = (signal, wire.to.0) {
                let tracks = &session.document().manifest()["tracks"];
                let bus =
                    super::super::index(&tracks[session.track_index(target)?]["returnIndex"])?;
                tracks[index]["sends"][bus].as_f64()? as f32
            } else {
                1.
            };
            return Some(left.max(right) * gain.max(0.));
        }
        if signal == Jack::Sidechain {
            let target = meters.endpoints.get(&wire.to.0)?;
            return Some(meters.levels.peak(target.id, true));
        }
        if signal == Jack::Midi && wire.editable {
            let source = meters.endpoints.get(&NodeId::Input(owner?))?;
            return Some(source.post.level(source.serials.midi_output_serial(), now));
        }
        let node = match from {
            NodeId::Rack(id, drum, RackPart::End(chain)) => {
                return meters.racks.get(&(id, drum))?.chain_level(chain);
            }
            NodeId::Rack(host, None, RackPart::Output) => host.node(),
            _ => from,
        };
        let endpoint = meters.endpoints.get(&node)?;
        if matches!(signal, Jack::Midi | Jack::BypassMidi) {
            Some(
                endpoint
                    .output
                    .level(endpoint.serials.activity_serial(false), now),
            )
        } else {
            Some(meters.levels.peak(endpoint.id, false))
        }
    }
}

pub(super) fn opacity(
    activity: Option<Activity<'_>>,
    session: &ProjectSession,
    graph: &Graph,
    wire: &Wire,
    owner: Option<TrackId>,
    now: f64,
) -> f32 {
    if !wire.editable
        && !matches!(wire.from.1, Jack::BypassMidi | Jack::BypassAudio)
        && (matches!(wire.from.0, NodeId::Device(_) | NodeId::MasterDevice(_))
            && graph.rack_details.contains_key(&wire.from.0)
            || matches!(wire.from.0, NodeId::Rack(_, _, RackPart::Input(_))))
    {
        return 1.;
    }
    let bypassed = matches!(wire.to, (NodeId::Device(id), Jack::Sidechain | Jack::MidiKey) if graph.devices[&id].bypassed);
    let value = activity
        .filter(|_| !bypassed)
        .and_then(|a| a.level(session, wire, owner, now))
        .filter(|v| v.is_finite())
        .unwrap_or(0.);
    0.35 + 0.65 * ((20. * value.max(1e-5).log10() + 60.) / 60.).clamp(0., 1.)
}
