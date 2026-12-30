// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod cv_edit;
mod modulators;
pub(crate) use cv_edit::apply_cv_edit;
pub use cv_edit::{CvEdit, CvInput, CvRouteRef, CvRouteSource};
pub use modulators::ModulatorField;

use crate::{
    DeviceId, DeviceKind, ProjectSession, SessionError, TrackId,
    edit::Candidate,
    identity::{Identities, items},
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
    /// Resolve a live DSP-compatible top-level link using the current document
    /// and stable track and device identifiers.
    pub fn cv_link(
        &self,
        owner: CvOwner,
        index: usize,
    ) -> Option<(CvLinkIdentity, CvParameterInfo)> {
        let track = owner.track_index(&self.current.ids).ok()?;
        let (link, info) = read_link(self.document().manifest(), &self.current.ids, track, index)?;
        Some((link, self.cv_target_info(link.target, info)))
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
    let (identity, _) = read_link(&edit.manifest, &edit.ids, track, index).ok_or(
        SessionError::InvalidEdit("CV link is missing or unsupported"),
    )?;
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

fn read_link(
    manifest: &Value,
    ids: &Identities,
    owner: Option<usize>,
    index: usize,
) -> Option<(CvLinkIdentity, CvParameterInfo)> {
    let node = channel(manifest, owner)?;
    let row = items(&node["cvLinks"]).get(index)?;
    if !row.is_object()
        || ["sourceChain", "sourceSlot", "targetChain", "targetSlot"]
            .into_iter()
            .any(|key| integer(row, key, -1) != Some(-1))
        || !number_in_range(row, "depth", -1.0, 1.0)
    {
        return None;
    }
    let mode = integer(row, "mode", 0)?;
    let source = match integer(row, "sourceKind", 0)? {
        0 => {
            let id = integer(row, "source", 0)?;
            let modulator = items(&node["modulators"])
                .iter()
                .find(|modulator| modulator["id"].as_i64() == Some(id))?;
            if id < 0 || !(0..=6).contains(&integer(modulator, "kind", 0)?) {
                return None;
            }
            CvSource::Modulator { id }
        }
        1 => CvSource::Parameter(parameter(manifest, ids, owner, row, Port::Source)?.0),
        _ => return None,
    };
    let destination = match integer(row, "targetTrack", -1)? {
        -1 => owner,
        -2 => None,
        index => Some(usize::try_from(index).ok()?),
    };
    if !(0..=2).contains(&mode) {
        return None;
    }
    let (target, info) = parameter(manifest, ids, destination, row, Port::Target)?;
    if source == CvSource::Parameter(target) {
        return None;
    }
    Some((
        CvLinkIdentity {
            source,
            target,
            mode: mode as u8,
        },
        info,
    ))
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

fn parameter(
    manifest: &Value,
    ids: &Identities,
    track: Option<usize>,
    row: &Value,
    port: Port,
) -> Option<(CvParameter, CvParameterInfo)> {
    let (kind, device_key, parameter_key) = match port {
        Port::Source => (0, "sourceDevice", "sourceParam"),
        Port::Target => (integer(row, "targetKind", 0)?, "device", "param"),
    };
    let slot = integer(row, device_key, -1)?;
    let (kind, index) = match kind {
        0 => (DeviceKind::Audio, usize::try_from(slot).ok()?),
        1 if slot == -1 => (DeviceKind::Instrument, 0),
        2 => (DeviceKind::Midi, usize::try_from(slot).ok()?),
        _ => return None,
    };
    let parameter = usize::try_from(integer(row, parameter_key, -1)?).ok()?;
    let device = match track {
        Some(track) => CvDevice::Track {
            id: *ids.0.get(track)?.devices(kind).get(index)?,
        },
        None if kind == DeviceKind::Audio => CvDevice::Master {
            index,
            kind_id: i32::try_from(
                channel(manifest, None)?["devices"].get(index)?["builtinKind"].as_i64()?,
            )
            .ok()?,
        },
        None => return None,
    };
    let info = cv_edit::locate_device(manifest, ids, device)?.parameter(parameter, port, false)?;
    Some((CvParameter { device, parameter }, info))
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
