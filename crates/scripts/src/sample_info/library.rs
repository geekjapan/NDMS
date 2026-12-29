// SPDX-License-Identifier: AGPL-3.0-only
// Sample library tool contracts adapted from Nota DAW Team and contributors (2026).

#[cfg(feature = "worker")]
use ndms_mcp::{ApprovedSample, ApprovedSampleCatalog, SampleKind, TempoSource};
#[cfg(feature = "worker")]
use serde_json::Value;

#[cfg(feature = "worker")]
use super::{MAX_SAMPLE_INFO_TRACKS, SampleSnapshot};
#[cfg(feature = "worker")]
use crate::project_view::ProjectView;

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    (
        "search_samples",
        &["kind", "bpmMin", "bpmMax", "key", "text", "limit"],
    ),
    ("get_sample_info", &["path"]),
];

pub(crate) const SIMILAR: (&str, &[&str]) = ("find_similar_samples", &["path", "count"]);

#[cfg(feature = "worker")]
pub(crate) fn description(name: &str) -> Option<&'static str> {
    match name {
        "search_samples" => Some(
            "Search up to 128 approved Sampler and Grain receipts captured at the start of this local run. Musical key, tempo and sample kind are unknown.",
        ),
        "get_sample_info" => Some(
            "Read metadata from an opaque project sample reference returned by search_samples.",
        ),
        _ => None,
    }
}

#[cfg(feature = "worker")]
pub(crate) fn capture(project: &ProjectView) -> std::io::Result<ApprovedSampleCatalog> {
    let samples = project
        .sample_infos
        .iter()
        .filter_map(|(track, snapshot)| {
            let SampleSnapshot::Loaded { info, .. } = snapshot else {
                return None;
            };
            Some(ApprovedSample {
                id: format!("project-{track}-{:x}", info.sample_id),
                name: info.name.clone(),
                kind: SampleKind::Unknown,
                bpm: 0.0,
                key: None,
                duration_sec: info.frames as f64 / f64::from(info.sample_rate),
                bpm_source: TempoSource::Unknown,
                timbre: None,
            })
        })
        .take(MAX_SAMPLE_INFO_TRACKS)
        .collect();
    ApprovedSampleCatalog::new(samples, 0)
}

#[cfg(feature = "worker")]
pub(crate) fn query(
    catalog: &ApprovedSampleCatalog,
    name: &str,
    encoded: &str,
) -> Result<Value, String> {
    if encoded.len() > 4096 {
        return Err("Sample metadata arguments exceed their size limit".into());
    }
    let args = serde_json::from_str(encoded).map_err(|_| "Expected sample metadata arguments")?;
    catalog.query_script_snapshot(name, args)
}
