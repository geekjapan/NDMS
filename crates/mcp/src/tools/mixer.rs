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
    /// Already active or explicitly approved channels in one-based device order.
    pub channels: Vec<String>,
}

impl AudioInputView {
    fn listing(&self) -> Value {
        Value::Array(
            self.channels
                .iter()
                .enumerate()
                .map(|(index, name)| json!({"index": index + 1, "name": name}))
                .collect(),
        )
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        validate(
            self.channels.len() <= 64
                && self
                    .channels
                    .iter()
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
            let boundary = usize::from(first) + usize::from(width);
            let available =
                first != 0 && matches!(width, 1 | 2) && boundary <= view.channels.len() + 1;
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
