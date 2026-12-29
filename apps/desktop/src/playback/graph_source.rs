// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{GraphIdentity, GraphMap, StripIds};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession, TrackId};

use super::track_order;

/// The project that a graph was prepared from. The next graph takes over from the last
/// published one, so an edit that was never published needs no care of its own.
pub(super) struct GraphSource {
    pub(super) document: ProjectDocument,
    generation: u64,
    tracks: Vec<StripIds>,
    master: Vec<u64>,
}

impl GraphSource {
    /// `document` is what the graph renders. Its tracks and devices are those of the session.
    pub(super) fn new(session: &ProjectSession, document: ProjectDocument) -> Self {
        let devices = |track, kind| -> Vec<u64> {
            (0..)
                .map_while(|index| session.device_id(track, kind, index))
                .map(u64::from)
                .collect()
        };
        let tracks = (track_order(session).into_iter())
            .map(|track| StripIds {
                id: track.into(),
                // Only a MIDI track has an instrument. No device has the ID of a track.
                instrument: (session.device_id(track, DeviceKind::Instrument, 0))
                    .map_or(track.into(), u64::from),
                midi: devices(track, DeviceKind::Midi),
                effects: devices(track, DeviceKind::Audio),
            })
            .collect();
        Self {
            document,
            generation: session.stamp().generation,
            tracks,
            master: devices(TrackId::MASTER, DeviceKind::Audio),
        }
    }

    fn identity(&self) -> GraphIdentity<'_> {
        GraphIdentity {
            document: &self.document,
            tracks: &self.tracks,
            master: &self.master,
        }
    }

    /// Where the state of the previous graph goes, or `None` for another project.
    pub(super) fn after(&self, previous: &Self) -> Option<GraphMap> {
        (self.generation == previous.generation)
            .then(|| GraphMap::new(previous.identity(), self.identity()))
    }

    /// Whether the session still has the tracks and devices of this graph, in the same places.
    pub(super) fn same_layout(&self, session: &ProjectSession) -> bool {
        self.generation == session.stamp().generation && {
            let now = Self::new(session, session.document().clone());
            now.tracks == self.tracks && now.master == self.master
        }
    }
}
