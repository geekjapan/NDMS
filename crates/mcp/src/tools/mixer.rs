// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) mod for_scripts;

use std::collections::BTreeMap;
use std::io;

use ndms_session::{ProjectSession, Stamp, TrackId};
use serde::Serialize;
use serde_json::{Value, json};

use crate::local_catalog::LocalCatalogs;

use super::{arrangement::hardware_pick, launcher::scene_count, track_at};

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterLevels {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
}

impl MeterLevels {
    fn valid(self) -> bool {
        [self.peak_l, self.peak_r, self.rms_l, self.rms_r]
            .into_iter()
            .all(|level| level.is_finite() && level >= 0.)
    }
}

#[derive(Clone, Debug)]
pub struct MeterView {
    pub stamp: Stamp,
    pub master: MeterLevels,
    pub tracks: BTreeMap<TrackId, MeterLevels>,
}

impl MeterView {
    /// The levels of a project that is not playing through an output.
    pub fn silent(stamp: Stamp) -> Self {
        Self {
            stamp,
            master: MeterLevels::default(),
            tracks: BTreeMap::new(),
        }
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        validate(
            self.tracks.len() <= 4096
                && self.master.valid()
                && self.tracks.values().all(|meter| meter.valid()),
        )
    }
}

#[derive(Clone, Debug)]
pub struct AudioInputView {
    pub stamp: Stamp,
    /// Physical channel order. Unavailable channels have no entry in the listing.
    pub channels: Vec<Option<String>>,
}

impl AudioInputView {
    fn available(&self, first: u16, width: u8) -> bool {
        matches!(width, 1 | 2)
            && first.checked_sub(1).is_some_and(|first| {
                let start = usize::from(first);
                self.channels
                    .get(start..start + usize::from(width))
                    .is_some_and(|channels| channels.iter().all(Option::is_some))
            })
    }

    fn listing(&self) -> Value {
        Value::Array(
            self.channels
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    name.as_ref()
                        .map(|name| json!({"index": index + 1, "name": name}))
                })
                .collect(),
        )
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        validate(
            self.channels.len() <= 64
                && self
                    .channels
                    .iter()
                    .flatten()
                    .all(|name| name.len() <= 256 && !name.contains(char::is_control)),
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuLoad {
    pub dsp_load: f64,
    pub process_cpu: Option<f64>,
    pub logical_cpus: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct EngineDiagnosticsView {
    pub stamp: Stamp,
    pub sample_rate: u32,
    pub xruns: u64,
    pub cpu_load: Option<CpuLoad>,
}

impl EngineDiagnosticsView {
    fn info(self, scenes: usize) -> Value {
        json!({"sampleRate":self.sample_rate,"xruns":self.xruns,"sceneCount":scenes})
    }

    pub(crate) fn validate(self) -> io::Result<()> {
        validate(self.cpu_load.is_none_or(|load| {
            (0.0..=1.0).contains(&load.dsp_load)
                && load.logical_cpus != 0
                && load
                    .process_cpu
                    .is_none_or(|cpu| cpu.is_finite() && cpu >= 0.)
        }))
    }
}

fn validate(valid: bool) -> io::Result<()> {
    if valid {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid live mixer snapshot",
        ))
    }
}

// Check the publication again on the owner thread. An input can disappear after tools/list.
// Only listening to a device input needs that input. Another track's output is in the project.
pub(crate) fn can_monitor(
    session: &ProjectSession,
    args: &Value,
    catalogs: &LocalCatalogs,
) -> bool {
    let Ok((id, track)) = track_at(session, args) else {
        return true;
    };
    let audio = track["type"].is_null() || track["type"] == 0;
    if audio && (args["on"] == false || monitors_track(session, id, track)) {
        return true;
    }
    hears_shared_input(session, track, hardware_pick(track), catalogs)
}

/// A track or return whose output this track records. The master would feed back into itself,
/// so neither app plays it.
fn monitors_track(session: &ProjectSession, id: TrackId, track: &Value) -> bool {
    track["recordInput"]
        .as_u64()
        .and_then(|source| usize::try_from(source.checked_sub(2)?).ok())
        .and_then(|index| session.track_id(index))
        .is_some_and(|source| source != id)
}

/// Whether this edit moves a monitoring track from the project's own audio to a device input
/// that MCP may not listen to. Nobody approved that input when the monitor went on.
pub(crate) fn opens_private_input(
    name: &str,
    session: &ProjectSession,
    args: &Value,
    catalogs: &LocalCatalogs,
) -> bool {
    if name != "set_record_input" || args["source"] != 0 {
        return false;
    }
    let Ok((_, track)) = track_at(session, args) else {
        return false;
    };
    let mut hardware = track.clone();
    hardware["recordInput"] = json!(0);
    track["monitor"] == true
        && track["recordInput"].as_i64().unwrap_or(0) != 0
        && !(catalogs.monitor_control
            && hears_shared_input(session, &hardware, hardware_pick(track), catalogs))
}

fn hears_shared_input(
    session: &ProjectSession,
    track: &Value,
    (first, width): (u16, u8),
    catalogs: &LocalCatalogs,
) -> bool {
    let Some(view) = catalogs
        .audio_inputs
        .as_ref()
        .filter(|v| v.stamp == session.stamp())
    else {
        return false;
    };
    (track["type"].is_null() || track["type"] == 0)
        && (track["recordInput"].is_null() || track["recordInput"] == 0)
        && (track["inputFirst"].is_null() || track["inputFirst"] == first)
        && (track["inputWidth"].is_null() || track["inputWidth"] == width)
        && view.available(first, width)
}

pub(crate) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    catalogs: &LocalCatalogs,
) -> Result<Value, String> {
    let stamp = session.stamp();
    match name {
        "get_track_meter" | "get_master_meter" => {
            // An edit leaves the levels running. Another project's levels are not this one's.
            let view = catalogs
                .meters
                .as_ref()
                .filter(|view| view.stamp.generation == stamp.generation)
                .ok_or("No current approved mixer meters")?;
            if name == "get_master_meter" {
                return Ok(json!(view.master));
            }
            let track = super::track_id(args)?;
            let meter = view.tracks.get(&track).copied();
            Ok(json!(meter.unwrap_or_default()))
        }
        "list_audio_inputs" | "get_track_input" => {
            let view = catalogs
                .audio_inputs
                .as_ref()
                .filter(|view| view.stamp == stamp)
                .ok_or("No current approved audio input information")?;
            if name == "list_audio_inputs" {
                return Ok(view.listing());
            }
            let index = session.track_index(super::track_id(args)?);
            let node = index.map_or(&Value::Null, |index| {
                &session.document().manifest()["tracks"][index]
            });
            if index.is_none() || node["type"].as_u64().unwrap_or(0) != 0 {
                return Ok(json!({"first":1,"width":2,"available":false}));
            }
            let (first, width) = hardware_pick(node);
            let available = view.available(first, width);
            Ok(json!({"first":first,"width":width,"available":available}))
        }
        "get_engine_info" | "get_cpu_load" => {
            let view = catalogs
                .diagnostics
                .filter(|view| view.stamp == stamp)
                .ok_or("No current approved engine diagnostics")?;
            if name == "get_cpu_load" {
                let load = view.cpu_load.ok_or("Current CPU metrics are unavailable")?;
                return Ok(json!(load));
            }
            let manifest = session.document().manifest();
            let scene_count = scene_count(manifest)?;
            Ok(view.info(scene_count))
        }
        _ => Err("Unknown live mixer query".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn f2248_monitor_requires_a_complete_current_physical_route() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0,"inputFirst":1,"inputWidth":1},
                    {"type":0,"inputFirst":1,"inputWidth":2},
                    {"type":0,"inputFirst":3,"inputWidth":2},
                    {"type":0,"inputFirst":4,"inputWidth":2},
                    {"type":0,"inputFirst":1,"inputWidth":1,"recordInput":-1},
                    {"type":0,"inputFirst":1,"inputWidth":1,"recordInput":1},
                    {"type":1,"inputFirst":1,"inputWidth":1}
                ]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let args = |i| json!({"trackId":session.track_id(i).unwrap(), "on": true});
        let mut catalogs = LocalCatalogs::default();
        assert!(!can_monitor(&session, &args(0), &catalogs));
        let mut view = AudioInputView {
            stamp: session.stamp(),
            channels: vec![
                Some(String::new()),
                None,
                Some(String::new()),
                Some(String::new()),
            ],
        };
        view.stamp.revision += 1;
        catalogs.audio_inputs = Some(view.clone().into());
        assert!(!can_monitor(&session, &args(0), &catalogs));
        view.stamp = session.stamp();
        catalogs.audio_inputs = Some(view.into());
        for row in 0..7 {
            assert_eq!(
                can_monitor(&session, &args(row), &catalogs),
                matches!(row, 0 | 2),
                "row {row}"
            );
        }
    }

    #[test]
    fn f2068_audio_input_queries_keep_sparse_physical_channels_and_require_current_grant() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "inputFirst": 1, "inputWidth": 2},
                    {"type": 0, "inputFirst": 3, "inputWidth": 1}
                ]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let mut catalogs = LocalCatalogs::default();
        assert!(query("list_audio_inputs", &json!({}), &session, &catalogs).is_err());
        catalogs.audio_inputs = Some(
            AudioInputView {
                stamp: session.stamp(),
                channels: vec![Some("First".into()), None, Some("Vocal".into())],
            }
            .into(),
        );
        assert_eq!(
            query("list_audio_inputs", &json!({}), &session, &catalogs).unwrap(),
            json!([{"index": 1, "name": "First"}, {"index": 3, "name": "Vocal"}])
        );
        for (row, first, width, available) in [(0, 1, 2, false), (1, 3, 1, true)] {
            assert_eq!(
                query(
                    "get_track_input",
                    &json!({"trackId": session.track_id(row).unwrap()}),
                    &session,
                    &catalogs,
                )
                .unwrap(),
                json!({"first": first, "width": width, "available": available})
            );
        }
        let other = ProjectSession::new(ProjectDocument::new());
        assert!(query("list_audio_inputs", &json!({}), &other, &catalogs).is_err());
    }
}
