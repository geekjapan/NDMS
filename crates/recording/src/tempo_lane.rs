// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2: a running Arrangement take records automation too, so a tempo set by hand goes to
// the Tempo lane (recording/EngineRecordingMidi.cpp 402-407, automation/EngineAutomationWrite.cpp
// 189-240 and 322-349).

use std::sync::Arc;

use ndms_transport::TempoMap;
use serde::{Deserialize, Serialize};

/// The Tempo lane that a hand wrote during a take. It leads from the edit on.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TempoLane {
    #[serde(with = "points")]
    pub map: Arc<TempoMap>,
    pub before: LaneLead,
}

/// What led the tempo until a hand wrote the lane.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum LaneLead {
    /// A fixed tempo, which the new lane starts from.
    Fixed(f64),
    /// A tempo held over this lane. The playhead keeps its beat when the new lane takes over.
    Held(#[serde(with = "points")] Arc<TempoMap>),
    /// The lane as it was.
    Lane(#[serde(with = "points")] Arc<TempoMap>),
}

impl LaneLead {
    pub(crate) fn lane(&self) -> Option<&Arc<TempoMap>> {
        match self {
            Self::Fixed(_) => None,
            Self::Held(lane) | Self::Lane(lane) => Some(lane),
        }
    }
}

mod points {
    use std::sync::Arc;

    use ndms_transport::{TempoMap, TempoPoint};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(
        map: &Arc<TempoMap>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let points = map.points().into_iter();
        points
            .map(|TempoPoint { beat, bpm, curve }| (beat, bpm, curve))
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<TempoMap>, D::Error> {
        let points = Vec::<(f64, f64, f64)>::deserialize(deserializer)?
            .into_iter()
            .map(|(beat, bpm, curve)| TempoPoint { beat, bpm, curve })
            .collect::<Vec<_>>();
        TempoMap::from_points(&points)
            .map(Arc::new)
            .map_err(D::Error::custom)
    }
}
