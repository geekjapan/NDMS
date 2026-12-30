// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod cv_edit;
mod endpoints;
mod modulators;
pub(crate) use cv_edit::apply_cv_edit;
pub use cv_edit::{CvEdit, CvInput, CvRouteRef, CvRouteSource};
pub use endpoints::CvEndpoints;
pub use modulators::ModulatorField;

use crate::{
    DeviceId, DeviceKind, ProjectSession, SessionError, TrackId, edit::Candidate,
    identity::Identities,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CvOwner {
    Track { track: TrackId },
    Master,
}

impl From<TrackId> for CvOwner {
    fn from(track: TrackId) -> Self {
        if track == TrackId::MASTER {
            Self::Master
        } else {
            Self::Track { track }
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CvLinkIdentity {
    source: CvSource,
    target: CvParameter,
    mode: u8,
}

impl CvLinkIdentity {
    pub fn target(self) -> CvParameter {
        self.target
    }

    /// The parameter a cable starts from. A modulator has none.
    pub fn source(self) -> Option<CvParameter> {
        match self.source {
            CvSource::Modulator { .. } => None,
            CvSource::Parameter(parameter) => Some(parameter),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CvSource {
    Modulator { id: i64 },
    Parameter(CvParameter),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CvParameter {
    pub device: CvDevice,
    pub parameter: usize,
}

/// A CV port as the picker and the cable list show it.
#[derive(Clone, Debug, PartialEq)]
pub struct CvParameterInfo {
    pub name: Cow<'static, str>,
    pub minimum: f32,
    pub maximum: f32,
    pub default: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CvDevice {
    Track {
        id: DeviceId,
    },
    /// `kind_id` is -1 for a plug-in.
    Master {
        index: usize,
        kind_id: i32,
    },
    /// A device in a rack chain. `outer` is the pad that holds a nested Drum Rack.
    Rack {
        rack: DeviceId,
        outer: Option<usize>,
        chain: usize,
        stage: DeviceKind,
        slot: usize,
        kind_id: i32,
    },
}

impl CvOwner {
    fn track_index(self, ids: &Identities) -> Result<Option<usize>, SessionError> {
        match self {
            Self::Track { track } => ids
                .track_index(track)
                .map(Some)
                .ok_or(SessionError::UnknownTrack(track)),
            Self::Master => Ok(None),
        }
    }
}

impl ProjectSession {
    /// Resolve a live DSP-compatible link using the current document
    /// and stable track and device identifiers.
    pub fn cv_link(
        &self,
        owner: CvOwner,
        index: usize,
    ) -> Option<(CvLinkIdentity, CvParameterInfo)> {
        self.cv_endpoints().link(owner, index)
    }
}

pub(crate) fn set_cv_depth(
    edit: &mut Candidate<'_>,
    owner: CvOwner,
    index: usize,
    expected: CvLinkIdentity,
    depth: f64,
) -> Result<(), SessionError> {
    if !(-1.0..=1.0).contains(&depth) {
        return Err(SessionError::InvalidEdit(
            "CV depth must be between -1 and 1",
        ));
    }
    let track = owner.track_index(&edit.ids)?;
    let (identity, _) = CvEndpoints::new(&edit.document, &edit.manifest, &edit.ids)
        .read_link(track, index)
        .ok_or(SessionError::InvalidEdit(
            "CV link is missing or unsupported",
        ))?;
    if identity != expected {
        return Err(SessionError::InvalidEdit("CV link endpoints changed"));
    }
    let node = match track {
        Some(index) => &mut edit.manifest["tracks"][index],
        None => &mut edit.manifest["master"],
    };
    let row = &mut node["cvLinks"][index];
    if row["depth"].as_f64().unwrap_or(1.0) != depth {
        row["depth"] = json!(depth);
    }
    Ok(())
}

fn channel(manifest: &Value, index: Option<usize>) -> Option<&Value> {
    match index {
        Some(index) => manifest["tracks"].get(index),
        None => manifest.get("master"),
    }
}

#[derive(Clone, Copy)]
enum Port {
    Source,
    Target,
}

fn integer(value: &Value, key: &str, default: i64) -> Option<i64> {
    if value[key].is_null() {
        Some(default)
    } else {
        value[key].as_i64()
    }
}

fn number_in_range(value: &Value, key: &str, minimum: f64, maximum: f64) -> bool {
    value[key].is_null()
        || value[key]
            .as_f64()
            .is_some_and(|value| (minimum..=maximum).contains(&value))
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;

    use super::*;
    use crate::Command;

    #[test]
    fn depth_is_undoable_and_rejects_replaced_endpoints() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([
            {"type":0,"modulators":[{"id":1,"kind":0}], "cvLinks":[{"source":1,"targetTrack":1,"device":0,"param":0,"depth":0.25}]},
            {"type":0,"devices":[{"builtinKind":4}]}
        ]);
        let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
        let owner = CvOwner::Track {
            track: session.track_id(0).unwrap(),
        };
        let (expected, meta) = session.cv_link(owner, 0).unwrap();
        assert_eq!((meta.minimum, meta.maximum), (-24.0, 24.0));
        let edit = |depth| Command::SetCvDepth {
            owner,
            index: 0,
            expected,
            depth,
        };
        let original = session.stamp();
        session.apply(original, &[edit(-0.75)]).unwrap();
        let current = session.stamp();
        assert!(session.apply(original, &[edit(0.8)]).is_err());
        assert!(session.apply(current, &[edit(f64::NAN)]).is_err());
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0]["depth"],
            -0.75
        );
        session.undo(current).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0]["depth"],
            0.25
        );

        let target = session.track_id(1).unwrap();
        session
            .apply(session.stamp(), &[Command::DeleteTrack { track: target }])
            .unwrap();
        assert!(session.apply(session.stamp(), &[edit(0.8)]).is_err());
        session.undo(session.stamp()).unwrap();
        session.apply(session.stamp(), &[edit(0.8)]).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"][0]["depth"],
            0.8
        );
    }
}
