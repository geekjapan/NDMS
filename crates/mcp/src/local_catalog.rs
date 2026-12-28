// SPDX-License-Identifier: AGPL-3.0-only
// Sample and model wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeMap, io, sync::Arc};

use ndms_analysis::{
    Cancellation, Candidate, Job, Model, ONNX_ENABLED, RuntimePin, rank_similar, runtime_pin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod for_scripts;
pub use for_scripts::SamplePublication;

pub use ndms_analysis::{AssetStatus, SampleKind, Timbre};

const SAMPLE_PREFIX: &str = "ndms-sample:";
const MAX_SAMPLES: usize = 8192;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum TempoSource {
    Unknown,
    Name,
    Duration,
    Audio,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedSample {
    pub id: String,
    pub name: String,
    #[serde(with = "for_scripts::Kind")]
    pub kind: SampleKind,
    pub bpm: f64,
    pub key: Option<String>,
    pub duration_sec: f64,
    pub bpm_source: TempoSource,
    #[serde(with = "for_scripts::timbre")]
    pub timbre: Option<Timbre>,
}

#[derive(Debug)]
pub struct ApprovedSampleCatalog {
    samples: BTreeMap<String, ApprovedSample>,
    still_analysing: usize,
}

impl ApprovedSampleCatalog {
    /// Accepts only owner-provided indexed data. Sample contents and paths stay with the owner.
    pub fn new(samples: Vec<ApprovedSample>, still_analysing: usize) -> io::Result<Self> {
        if samples.len() > MAX_SAMPLES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Too many published samples",
            ));
        }
        let mut indexed = BTreeMap::new();
        for sample in samples {
            let valid_id = !sample.id.is_empty()
                && sample.id.len() <= 64
                && sample
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                && !matches!(sample.id.as_str(), "." | "..");
            let valid_name = !sample.name.trim().is_empty()
                && sample.name.len() <= 256
                && !sample.name.contains(['/', '\\', '\0']);
            let valid_numbers = (0.0..=1000.0).contains(&sample.bpm)
                && sample.duration_sec.is_finite()
                && sample.duration_sec > 0.0;
            let valid_key = sample
                .key
                .as_deref()
                .is_none_or(|key| Key::parse(key).is_some());
            if !valid_id
                || !valid_name
                || !valid_numbers
                || !valid_key
                || indexed.insert(sample.id.clone(), sample).is_some()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid or duplicate published sample",
                ));
            }
        }
        Ok(Self {
            samples: indexed,
            still_analysing,
        })
    }

    pub(crate) fn lookup(&self, reference: &Value) -> Result<&ApprovedSample, String> {
        reference
            .as_str()
            .and_then(|reference| reference.strip_prefix(SAMPLE_PREFIX))
            .and_then(|id| self.samples.get(id))
            .ok_or_else(|| "Unknown approved sample reference".into())
    }

    /// Query this in-memory catalog without starting an MCP server or resolving a file path.
    pub fn query_metadata(&self, name: &str, mut args: Value) -> Result<Value, String> {
        if !matches!(name, "search_samples" | "get_sample_info") {
            return Err("Unknown sample metadata operation".into());
        }
        crate::tools::catalog(&crate::Toolsets::default())
            .find(|tool| tool.name == name)
            .ok_or("Unknown sample metadata operation")?
            .bind(&mut args)?;
        self.metadata(name, &args)
    }

    fn metadata(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "search_samples" => self.search(args),
            "get_sample_info" => self.lookup(&args["path"]).map(sample_value),
            _ => Err("Unknown sample metadata operation".into()),
        }
    }

    fn search(&self, args: &Value) -> Result<Value, String> {
        let kind = match args["kind"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" => None,
            "loop" | "loops" => Some(SampleKind::Loop),
            "one-shot" | "oneshot" | "one-shots" | "hit" => Some(SampleKind::OneShot),
            _ => return Err("kind must be loop or one-shot".into()),
        };
        let min = bound(args, "bpmMin")?;
        let max = bound(args, "bpmMax")?;
        if max > 0.0 && min > max {
            return Err("bpmMin must not exceed bpmMax".into());
        }
        let key = args["key"]
            .as_str()
            .filter(|key| !key.trim().is_empty())
            .map(|key| Key::parse(key).ok_or("Unknown musical key"))
            .transpose()?;
        let text = args["text"].as_str().unwrap_or_default();
        if text.len() > 512 {
            return Err("Sample search text must be at most 512 bytes".into());
        }
        let words = text.to_lowercase();
        let limit = limit(args, "limit", 50, 500)?;
        let samples = self
            .samples
            .values()
            .filter(|sample| {
                kind.is_none_or(|kind| sample.kind == kind)
                    && (min == 0.0 || sample.bpm >= min)
                    && (max == 0.0 || (sample.bpm > 0.0 && sample.bpm <= max))
                    && key.is_none_or(|key| {
                        sample
                            .key
                            .as_deref()
                            .and_then(Key::parse)
                            .is_some_and(|candidate| candidate.matches(key, sample.kind))
                    })
                    && (words.is_empty() || {
                        let text = sample.name.to_lowercase();
                        words.split_whitespace().all(|word| text.contains(word))
                    })
            })
            .take(limit)
            .map(sample_value)
            .collect::<Vec<_>>();
        Ok(json!({"samples":samples,"stillAnalysing":self.still_analysing}))
    }

    fn similar(&self, args: &Value) -> Result<Value, String> {
        let sample = self.lookup(&args["path"])?;
        let anchor = as_candidate(sample).ok_or("This approved sample has no timbre profile")?;
        let candidates = self
            .samples
            .values()
            .filter_map(as_candidate)
            .collect::<Vec<_>>();
        let limit = limit(args, "count", 20, 200)?;
        let cancellation = Cancellation::default();
        let mut job = Job {
            cancellation: &cancellation,
            progress: &mut |_| {},
        };
        let hits = rank_similar(anchor, &candidates, limit, &mut job)
            .map_err(|_| "Sample similarity could not be calculated")?;
        Ok(json!(
            hits.iter()
                .filter_map(|hit| self.samples.get(hit.id))
                .map(sample_value)
                .collect::<Vec<_>>()
        ))
    }
}

fn as_candidate(sample: &ApprovedSample) -> Option<Candidate<'_>> {
    Some(Candidate {
        id: &sample.id,
        kind: sample.kind,
        timbre: sample.timbre?,
    })
}

fn sample_value(sample: &ApprovedSample) -> Value {
    let kind = match sample.kind {
        SampleKind::Unknown => "unknown",
        SampleKind::Loop => "loop",
        SampleKind::OneShot => "one-shot",
    };
    let bpm_source = match sample.bpm_source {
        TempoSource::Unknown => "unknown",
        TempoSource::Name => "name",
        TempoSource::Duration => "duration",
        TempoSource::Audio => "audio",
    };
    let milliseconds = sample.duration_sec * 1000.0;
    let duration = if milliseconds.is_finite() {
        milliseconds.round_ties_even() / 1000.0
    } else {
        sample.duration_sec
    };
    json!({"path":format!("{SAMPLE_PREFIX}{}", sample.id),"name":sample.name,"kind":kind,"bpm":sample.bpm,
        "key":sample.key,"durationSec":duration,"bpmSource":bpm_source})
}

fn bound(args: &Value, key: &str) -> Result<f64, String> {
    let value = args[key].as_f64().unwrap_or(0.0);
    (0.0..=1000.0)
        .contains(&value)
        .then_some(value)
        .ok_or_else(|| format!("Invalid {key}"))
}

fn limit(args: &Value, key: &str, default: usize, max: usize) -> Result<usize, String> {
    if args[key].is_null() {
        return Ok(default);
    }
    args[key]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| (1..=max).contains(value))
        .ok_or_else(|| format!("{key} must be between 1 and {max}"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    pitch: i8,
    minor: bool,
}

impl Key {
    fn parse(input: &str) -> Option<Self> {
        let input = input
            .trim()
            .to_lowercase()
            .replace('♯', "#")
            .replace('♭', "b");
        let mut chars = input.chars();
        let pitch = match chars.next()? {
            'c' => 0,
            'd' => 2,
            'e' => 4,
            'f' => 5,
            'g' => 7,
            'a' => 9,
            'b' => 11,
            _ => return None,
        };
        let suffix = chars.as_str();
        let (pitch, suffix) = if let Some(suffix) = suffix.strip_prefix('#') {
            (pitch + 1, suffix)
        } else if let Some(suffix) = suffix.strip_prefix('b') {
            (pitch - 1, suffix)
        } else {
            (pitch, suffix)
        };
        let minor = match suffix.trim() {
            "" | "maj" | "major" => false,
            "m" | "min" | "minor" => true,
            _ => return None,
        };
        Some(Self {
            pitch: (pitch as i8).rem_euclid(12),
            minor,
        })
    }

    fn matches(self, other: Self, kind: SampleKind) -> bool {
        if self == other || kind == SampleKind::OneShot {
            return self.pitch == other.pitch;
        }
        self.minor != other.minor
            && (self.pitch + if self.minor { 3 } else { 9 }) % 12 == other.pitch
    }
}

/// Inventory obtained by the app from explicit local asset verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApprovedModelInventory {
    pub runtime: AssetStatus,
    pub basic_pitch: AssetStatus,
    pub ht_demucs: AssetStatus,
}

#[derive(Clone, Default)]
pub(crate) struct LocalCatalogs {
    pub host: crate::host_request::HostPublications,
    pub loop_record_replace: bool,
    pub automation_recording: bool,
    pub samples: Option<Arc<ApprovedSampleCatalog>>,
    pub session: Option<Arc<crate::SessionRuntimeView>>,
    pub dsp_sources: Arc<[crate::ApprovedDeviceSource]>,
    pub script_source: Option<Arc<crate::ApprovedUserToolSource>>,
    pub meters: Option<Arc<crate::MeterView>>,
    pub audio_inputs: Option<Arc<crate::AudioInputView>>,
    pub midi_routes: Option<Arc<crate::MidiRouteView>>,
    pub diagnostics: Option<crate::EngineDiagnosticsView>,
    pub monitor_control: bool,
}

impl LocalCatalogs {
    pub fn models_visible(&self) -> bool {
        ONNX_ENABLED && self.host.models.is_some() && runtime_pin().is_some()
    }

    pub fn query(&self, name: &str, args: &Value) -> Result<Value, String> {
        if name == "list_ai_models" {
            let inventory = self
                .host
                .models
                .filter(|_| self.models_visible())
                .ok_or("No approved local model inventory")?;
            let runtime = runtime_pin().ok_or("No local model runtime on this platform")?;
            return Ok(json!([
                model_row(
                    Model::HtDemucs,
                    "htdemucs",
                    "HTDemucs",
                    "Separate stems",
                    inventory.ht_demucs,
                    inventory.runtime,
                    runtime
                ),
                model_row(
                    Model::BasicPitch,
                    "basic-pitch",
                    "Basic Pitch",
                    "Convert audio to MIDI",
                    inventory.basic_pitch,
                    inventory.runtime,
                    runtime
                )
            ]));
        }
        let catalog = self
            .samples
            .as_deref()
            .ok_or("No approved sample catalog")?;
        match name {
            "search_samples" | "get_sample_info" => catalog.metadata(name, args),
            "find_similar_samples" => catalog.similar(args),
            _ => Err("Unknown local catalog operation".into()),
        }
    }
}

fn model_row(
    model: Model,
    id: &str,
    name: &str,
    feature: &str,
    status: AssetStatus,
    runtime_status: AssetStatus,
    runtime: RuntimePin,
) -> Value {
    let missing = (if status == AssetStatus::Verified {
        0
    } else {
        model.pin().bytes
    }) + (if runtime_status == AssetStatus::Verified {
        0
    } else {
        runtime.library.bytes
    });
    json!({"id":id,"name":name,"feature":feature,"installed":status==AssetStatus::Verified && runtime_status==AssetStatus::Verified,
        "downloadMb":(missing as f64 * 10.0 / 1_048_576.0).round_ties_even()/10.0})
}
