// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use ndms_engine::{CvParameterObserver, ModulatorObservers, NodeId, Renderer};
use ndms_realtime::{GraphStamp, Snapshot};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};

use super::stamp;

pub(crate) struct CvMonitors {
    pub(super) graph: GraphStamp,
    stream: Arc<()>,
    nodes: BTreeMap<(Option<TrackId>, i32), ModulatorObservers>,
    parameters: HashMap<(DeviceId, usize), CvParameterObserver>,
}

#[derive(Clone, Copy)]
pub(crate) struct CvReadback<'a> {
    monitors: &'a CvMonitors,
    pub(crate) bpm: f64,
    pub(crate) running: bool,
}

impl CvMonitors {
    pub(crate) fn observe(renderer: &Renderer, session: &ProjectSession) -> Option<Self> {
        let nodes = renderer
            .modulator_observers()
            .into_iter()
            .filter_map(|observer| {
                let track = match observer.node {
                    NodeId::Master => None,
                    NodeId::Track(index) => Some(session.track_id(index)?),
                };
                Some(((track, observer.id), observer))
            })
            .collect::<BTreeMap<_, _>>();
        let parameters = renderer
            .cv_parameter_observers()
            .filter_map(|observer| {
                let (kind, slot) = match observer.slot {
                    Some(slot) => (DeviceKind::Audio, slot),
                    None => (DeviceKind::Instrument, 0),
                };
                let device = session.device_id_at_track_index(observer.track, kind, slot)?;
                Some(((device, observer.parameter as usize), observer.clone()))
            })
            .collect::<HashMap<_, _>>();
        (!nodes.is_empty() || !parameters.is_empty()).then(|| Self {
            graph: stamp(session),
            stream: Arc::new(()),
            nodes,
            parameters,
        })
    }

    pub(crate) fn active(
        &self,
        session: &ProjectSession,
        snapshot: Snapshot,
        arrangement_bpm: f64,
    ) -> Option<CvReadback<'_>> {
        (self.graph == stamp(session)
            && self.graph == snapshot.stamp
            && !snapshot.closed
            && !snapshot.faulted
            && !snapshot.render_faulted)
            .then_some(CvReadback {
                monitors: self,
                bpm: if snapshot.session_slots_active && snapshot.session_bpm > 0.0 {
                    snapshot.session_bpm
                } else {
                    arrangement_bpm
                },
                running: snapshot.playing || snapshot.session_slots_active,
            })
    }
}

impl<'a> CvReadback<'a> {
    pub(crate) fn parameter(
        self,
        session: &ProjectSession,
        device: DeviceId,
        param: usize,
    ) -> Option<f32> {
        if !self.running || self.monitors.graph != stamp(session) {
            return None;
        }
        self.monitors.parameters.get(&(device, param))?.get()
    }

    pub(crate) fn stream(self) -> &'a Arc<()> {
        &self.monitors.stream
    }

    pub(crate) fn node(self, track: Option<TrackId>, id: i32) -> Option<&'a ModulatorObservers> {
        self.monitors.nodes.get(&(track, id))
    }
}
