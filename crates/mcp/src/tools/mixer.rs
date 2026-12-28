// SPDX-License-Identifier: AGPL-3.0-only

pub(crate) mod for_scripts;

use std::collections::BTreeMap;
use std::io;

use ndms_session::{ProjectSession, Stamp, TrackId};
use serde::Serialize;
use serde_json::{Value, json};

use crate::local_catalog::LocalCatalogs;

use super::{arrangement::hardware_pick, launcher::scene_count, track_at};

#[derive(Clone, Copy, Debug, Serialize)]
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

pub(crate) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    catalogs: &LocalCatalogs,
) -> Result<Value, String> {
    let stamp = session.stamp();
    match name {
        "get_track_meter" | "get_master_meter" => {
            let view = catalogs
                .meters
                .as_ref()
                .filter(|view| view.stamp == stamp)
                .ok_or("No current approved mixer meters")?;
            if name == "get_master_meter" {
                return Ok(json!(view.master));
            }
            let (track, _) = track_at(session, args)?;
            let meter = view
                .tracks
                .get(&track)
                .ok_or("No live meter for this track")?;
            Ok(json!(meter))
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
            let (_, node) = track_at(session, args)?;
            if node["type"].as_u64().unwrap_or(0) != 0 {
                return Ok(json!({"first":1,"width":2,"available":false}));
            }
            let (first, width) = hardware_pick(node);
            let available = matches!(width, 1 | 2)
                && first.checked_sub(1).is_some_and(|first| {
                    let start = usize::from(first);
                    let end = start + usize::from(width);
                    view.channels
                        .get(start..end)
                        .is_some_and(|channels| channels.iter().all(Option::is_some))
                });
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
