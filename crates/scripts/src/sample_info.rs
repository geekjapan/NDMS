// SPDX-License-Identifier: AGPL-3.0-only
// Sample info tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{ProjectSession, SampleInstrumentKind, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) mod import;
#[cfg(feature = "worker")]
pub(crate) mod library;
pub(crate) mod publication;

pub(crate) const MAX_SAMPLE_INFO_TRACKS: usize = 128;

#[derive(Deserialize, Serialize)]
pub(crate) enum SampleSnapshot {
    Unavailable,
    ImportTarget {
        occupied: bool,
        loop_enabled: bool,
        loop_from_params: bool,
    },
    Loaded {
        info: SampleInfo,
        loop_from_params: bool,
    },
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SampleInfo {
    has_sample: bool,
    sample_id: u64,
    root_note: u8,
    #[serde(rename = "loop")]
    loop_enabled: bool,
    channels: u16,
    frames: usize,
    sample_rate: u32,
    name: String,
}

impl SampleSnapshot {
    pub(crate) fn capture(
        session: &ProjectSession,
        id: TrackId,
        track: &Value,
        budget: &mut usize,
        allowed: bool,
        local_run: bool,
    ) -> Option<Self> {
        let instrument = &track["instrument"];
        if track["type"] != 1 || !instrument["pluginId"].is_null() {
            return None;
        }
        let kind = match instrument["kind"].as_i64()? {
            1 => SampleInstrumentKind::Sampler,
            10 => SampleInstrumentKind::Grain,
            _ => return None,
        };
        let sampler = &instrument["sampler"];
        let reference = &sampler["sample"];
        if (sampler.is_null() || sampler.is_object())
            && (reference.is_null() || reference.as_str() == Some(""))
        {
            return None;
        }
        let receipt = &sampler["ndmsPreparedSample"];
        if !allowed || *budget == 0 || !bounded_receipt(receipt) {
            return Some(Self::Unavailable);
        }
        *budget -= 1;
        let Ok(Some(sample)) = session.sample_instrument_info(id, kind) else {
            return Some(Self::Unavailable);
        };
        let is_sampler = kind == SampleInstrumentKind::Sampler;
        Some(Self::Loaded {
            info: SampleInfo {
                has_sample: true,
                sample_id: sample.sample_id,
                root_note: sample.root,
                loop_enabled: sample.loop_enabled,
                channels: sample.channels,
                frames: sample.frames,
                sample_rate: sample.sample_rate,
                name: if is_sampler || local_run {
                    sample.name
                } else {
                    String::new()
                },
            },
            loop_from_params: is_sampler && receipt["programLoop"].is_null(),
        })
    }

    #[cfg(feature = "worker")]
    pub(crate) fn stage_root(&mut self, root: u8) {
        if let Self::Loaded { info, .. } = self {
            info.root_note = root;
        }
    }

    #[cfg(feature = "worker")]
    pub(crate) fn stage_loop(&mut self, value: f64) {
        if let Self::ImportTarget {
            loop_enabled,
            loop_from_params: true,
            ..
        } = self
        {
            *loop_enabled = value as f32 >= 0.25;
        } else if let Self::Loaded {
            info,
            loop_from_params: true,
        } = self
        {
            info.loop_enabled = value as f32 >= 0.25;
        }
    }
}

// The session parser clones the receipt. Check its size before that clone.
fn bounded_receipt(receipt: &Value) -> bool {
    receipt.as_object().is_some_and(|fields| {
        fields.len() <= 7
            && fields.iter().all(|(key, value)| match key.as_str() {
                "digest" => value.as_array().is_some_and(|bytes| {
                    bytes.len() == 32
                        && bytes
                            .iter()
                            .all(|byte| byte.as_u64().is_some_and(|byte| byte <= 255))
                }),
                "name" => value.as_str().is_some_and(|name| name.len() <= 17),
                "frames" => value
                    .as_u64()
                    .is_some_and(|frames| (1..=16_000_000).contains(&frames)),
                "sampleId" | "channels" | "sampleRate" => value.as_u64().is_some(),
                "programLoop" => value.is_boolean() || value.is_null(),
                _ => false,
            })
    })
}

#[cfg(feature = "worker")]
pub(crate) fn query(
    project: &crate::project_view::ProjectView,
    name: &str,
    args: &str,
) -> Result<Value, &'static str> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Query {
        track_id: u32,
    }
    let Query { track_id } = serde_json::from_str(args).map_err(|_| "expected integer trackId")?;
    let kind = match name {
        "get_sampler_info" => 1,
        "get_grain_info" => 10,
        _ => return Err("unknown sample info operation"),
    };
    if project.native_instrument_kind(track_id) == Some(kind) {
        match project.sample_infos.get(&track_id) {
            Some(
                SampleSnapshot::Unavailable | SampleSnapshot::ImportTarget { occupied: true, .. },
            ) => return Err("sample metadata is unavailable"),
            Some(SampleSnapshot::ImportTarget {
                occupied: false, ..
            }) => {}
            Some(SampleSnapshot::Loaded { info, .. }) => {
                let mut result =
                    serde_json::to_value(info).map_err(|_| "sample metadata is unavailable")?;
                if kind == 10 {
                    result["name"] = Value::String(String::new());
                }
                return Ok(result);
            }
            None => {}
        }
    }
    serde_json::to_value(SampleInfo::default()).map_err(|_| "sample metadata is unavailable")
}
