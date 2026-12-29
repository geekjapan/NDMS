// SPDX-License-Identifier: AGPL-3.0-only
// Sample and model wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

use ndms_analysis::{
    Cancellation, Candidate, Job, Model, ONNX_ENABLED, RuntimePin, rank_similar, runtime_pin,
};
use ndms_project::ProjectKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod folders;
pub use folders::SampleFolderIndex;
mod for_scripts;
pub use for_scripts::SamplePublication;

pub use ndms_analysis::{AssetStatus, SampleKind, Timbre};

const SAMPLE_PREFIX: &str = "ndms-sample:";
const MAX_SAMPLES: usize = 8192;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum TempoSource {
    Unknown,
    None,
    Folder,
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

impl ApprovedSample {
    fn valid(&self) -> bool {
        let valid_id = !self.id.is_empty()
            && self.id.len() <= 64
            && self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            && !matches!(self.id.as_str(), "." | "..");
        let valid_name = !self.name.trim().is_empty()
            && self.name.len() <= 256
            && !self.name.contains(['/', '\\', '\0']);
        let valid_numbers = (0.0..=1000.0).contains(&self.bpm)
            && self.duration_sec.is_finite()
            && self.duration_sec > 0.0;
        let valid_key = self
            .key
            .as_deref()
            .is_none_or(|key| ProjectKey::parse(key).is_some());
        valid_id && valid_name && valid_numbers && valid_key
    }
}

#[derive(Debug)]
pub struct ApprovedSampleCatalog {
    folders: Option<folders::View>,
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
            if !sample.valid() || indexed.insert(sample.id.clone(), sample).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid or duplicate published sample",
                ));
            }
        }
        Ok(Self {
            folders: None,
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

    pub(crate) fn has_folders(&self) -> bool {
        self.folders.is_some()
    }

    /// Resolve a client's reference, or the path of a file in a shared folder, to the reference
    /// and the name of a sample whose file did not change since it was indexed.
    pub(crate) fn folder_sample(&self, path: &str) -> Option<(String, String)> {
        self.folders.as_ref()?.sample(path, true)
    }

    /// The shared name of a sample that was loaded earlier.
    pub(crate) fn folder_sample_name(&self, reference: &str) -> Option<String> {
        Some(self.folders.as_ref()?.sample(reference, false)?.1)
    }

    pub(crate) fn folder_members(&self, path: &str) -> Result<Vec<String>, String> {
        self.folders
            .as_ref()
            .ok_or("No sample folder is shared")?
            .folder(path)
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
        if let Some(view) = &self.folders {
            return view.query(name, args);
        }
        match name {
            "search_samples" => self.search(args),
            "get_sample_info" => self.lookup(&args["path"]).map(sample_value),
            _ => Err("Unknown sample metadata operation".into()),
        }
    }

    fn search(&self, args: &Value) -> Result<Value, String> {
        let filter = Filter::parse(args)?;
        let limit = limit(args, "limit", 50, 500)?;
        let samples = self
            .samples
            .values()
            .filter(|sample| {
                filter.matches(sample, sample.kind == SampleKind::OneShot)
                    && (filter.words.is_empty() || filter.matches_text(&sample.name.to_lowercase()))
            })
            .take(limit)
            .map(sample_value)
            .collect::<Vec<_>>();
        Ok(json!({"samples":samples,"stillAnalysing":self.still_analysing}))
    }

    fn similar(&self, args: &Value) -> Result<Value, String> {
        if let Some(view) = &self.folders {
            return view.query("find_similar_samples", args);
        }
        let sample = self.lookup(&args["path"])?;
        let candidates = self
            .samples
            .values()
            .filter_map(as_candidate)
            .collect::<Vec<_>>();
        let limit = limit(args, "count", 20, 200)?;
        let hits = rank(sample, &candidates, limit)?;
        Ok(json!(
            hits.iter()
                .filter_map(|hit| self.samples.get(hit.id))
                .map(sample_value)
                .collect::<Vec<_>>()
        ))
    }
}

fn rank<'a>(
    sample: &ApprovedSample,
    candidates: &[Candidate<'a>],
    limit: usize,
) -> Result<Vec<ndms_analysis::Match<'a>>, String> {
    let anchor = as_candidate(sample).ok_or("This approved sample has no timbre profile")?;
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    rank_similar(anchor, candidates, limit, &mut job)
        .map_err(|_| "Sample similarity could not be calculated".into())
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
        TempoSource::None => "none",
        TempoSource::Folder => "folder",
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

struct Filter {
    kind: Option<SampleKind>,
    min: f64,
    max: f64,
    key: Option<ProjectKey>,
    words: String,
}

impl Filter {
    fn parse(args: &Value) -> Result<Self, String> {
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
        // A bound of 0 or less is no bound, and a reversed range matches nothing
        // (SampleFilter.cs:14-30).
        let bound = |key: &str| args[key].as_f64().unwrap_or(0.0).max(0.0);
        let (min, max) = (bound("bpmMin"), bound("bpmMax"));
        let key = args["key"]
            .as_str()
            .filter(|key| !key.trim().is_empty())
            .map(|key| ProjectKey::parse(key).ok_or("Unknown musical key"))
            .transpose()?;
        let text = args["text"].as_str().unwrap_or_default();
        if text.len() > 512 {
            return Err("Sample search text must be at most 512 bytes".into());
        }
        let words = text.to_lowercase();
        Ok(Self {
            kind,
            min,
            max,
            key,
            words,
        })
    }

    fn matches_text(&self, text: &str) -> bool {
        self.words
            .split_whitespace()
            .all(|word| text.contains(word))
    }

    fn matches(&self, sample: &ApprovedSample, pitch_only: bool) -> bool {
        if self.kind.is_some_and(|kind| sample.kind != kind) {
            return false;
        }
        if self.min > 0. || self.max > 0. {
            let shown = (sample.bpm * 10.).round_ties_even() / 10.;
            if sample.bpm <= 0.
                || shown < self.min - 0.05
                || self.max > 0. && shown > self.max + 0.05
            {
                return false;
            }
        }
        let Some(key) = self.key else { return true };
        let Some(candidate) = sample.key.as_deref().and_then(ProjectKey::parse) else {
            return false;
        };
        if pitch_only {
            return candidate.tonic() == key.tonic();
        }
        let major = |k: ProjectKey| (k.tonic() + if k.is_minor() { 3 } else { 0 }) % 12;
        major(candidate) == major(key)
    }
}

/// Inventory obtained by the app from explicit local asset verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApprovedModelInventory {
    pub runtime: AssetStatus,
    pub basic_pitch: AssetStatus,
    pub ht_demucs: AssetStatus,
    pub manual_search: AssetStatus,
}

#[derive(Clone, Default)]
pub(crate) struct LocalCatalogs {
    pub host: crate::host_request::HostPublications,
    pub loop_record_replace: bool,
    pub automation_recording: bool,
    pub samples: Option<Arc<ApprovedSampleCatalog>>,
    pub skills: Option<Arc<crate::SkillSource>>,
    pub session: Option<Arc<crate::SessionRuntimeView>>,
    pub dsp_sources: Arc<[crate::ApprovedDeviceSource]>,
    pub script_source: Option<Arc<crate::ApprovedUserToolSource>>,
    pub script_drafts: Arc<[crate::PendingUserTool]>,
    pub meters: Option<Arc<crate::MeterView>>,
    pub audio_inputs: Option<Arc<crate::AudioInputView>>,
    pub midi_routes: Option<Arc<crate::MidiRouteView>>,
    /// Events that the shared outputs lost, by External MIDI track.
    pub midi_dropped: Arc<BTreeMap<ndms_session::TrackId, u64>>,
    pub diagnostics: Option<crate::EngineDiagnosticsView>,
    pub monitor_control: bool,
}

impl LocalCatalogs {
    pub(crate) async fn wait_for_sample(&self, name: &str, args: &Value) {
        if matches!(name, "get_sample_info" | "find_similar_samples")
            && let Some(view) = self
                .samples
                .as_ref()
                .and_then(|catalog| catalog.folders.as_ref())
            && let Some(path) = args["path"].as_str()
        {
            view.wait_for(path).await;
        }
    }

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
                    Model::HtDemucs.pin().bytes,
                    "htdemucs",
                    "HTDemucs",
                    "Separate stems",
                    inventory.ht_demucs,
                    inventory.runtime,
                    runtime
                ),
                model_row(
                    Model::BasicPitch.pin().bytes,
                    "basic-pitch",
                    "Basic Pitch",
                    "Convert audio to MIDI",
                    inventory.basic_pitch,
                    inventory.runtime,
                    runtime
                ),
                model_row(
                    MANUAL_SEARCH_BYTES,
                    "multilingual-e5-small",
                    "multilingual-e5-small",
                    "Manual search",
                    inventory.manual_search,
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

/// The model and its tokenizer (ModelCatalog.cs:68-79).
const MANUAL_SEARCH_BYTES: u64 = 118_308_185 + 17_082_730;

fn model_row(
    bytes: u64,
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
        bytes
    }) + (if runtime_status == AssetStatus::Verified {
        0
    } else {
        runtime.library.bytes
    });
    json!({"id":id,"name":name,"feature":feature,"installed":status==AssetStatus::Verified && runtime_status==AssetStatus::Verified,
        "downloadMb":(missing as f64 * 10.0 / 1_048_576.0).round_ties_even()/10.0})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f2267_matches_displayed_tempo_and_spelled_keys_in_combined_searches() {
        let sample = |id: &str, bpm, key: &str| ApprovedSample {
            id: id.into(),
            name: format!("Warm {id} Loop"),
            kind: SampleKind::Loop,
            key: Some(key.into()),
            bpm,
            duration_sec: 1.875,
            bpm_source: TempoSource::Duration,
            timbre: None,
        };
        let catalog = ApprovedSampleCatalog::new(
            vec![
                sample("low", 127.96, "F#m"),
                sample("high", 128.04, "A"),
                sample("outside", 128.06, "A"),
                sample("unknown", 0., "A"),
                sample("wrong", 128., "Am"),
            ],
            0,
        )
        .unwrap();
        for key in ["A", "AM", "F sharp minor", "F ♯ min"] {
            let results = catalog
                .query_metadata(
                    "search_samples",
                    json!({
                        "kind":" Loops ", "bpmMin":128, "bpmMax":128, "key":key, "text":"LOOP  warm"
                    }),
                )
                .unwrap();
            let names: Vec<_> = results["samples"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, ["Warm high Loop", "Warm low Loop"], "{key}");
        }
        for (args, count) in [
            (json!({"bpmMax":127.95,"text":"low"}), 1),
            (json!({"bpmMin":-5,"bpmMax":0}), 5),
            (json!({"bpmMin":-5,"bpmMax":5000}), 4),
            (json!({"bpmMin":130,"bpmMax":120}), 0),
        ] {
            let results = catalog
                .query_metadata("search_samples", args.clone())
                .unwrap();
            assert_eq!(
                results["samples"].as_array().unwrap().len(),
                count,
                "{args}"
            );
        }
    }
}
