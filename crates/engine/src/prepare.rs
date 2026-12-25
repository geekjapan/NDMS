// SPDX-License-Identifier: AGPL-3.0-only
// Nota project field semantics adapted from ProjectModel and AudioClipState.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{Clip, Pan, PanLaw, RenderError, Renderer, Track};

pub(crate) fn renderer(doc: &ProjectDocument, sample_rate: u32) -> Result<Renderer, RenderError> {
    if sample_rate == 0 {
        return Err(RenderError::InvalidSampleRate);
    }
    let manifest = doc.manifest();
    let transport = &manifest["transport"];
    let master = &manifest["master"];
    reject(
        "Transport",
        [
            (setting(transport, "loopOn", false)?, "arrangement looping"),
            (setting(transport, "metronomeOn", false)?, "metronome"),
        ],
    )?;
    reject_devices(master, "Master")?;
    reject(
        "Master",
        [
            (
                !list(manifest, "masterVolumeAutomation")?.is_empty(),
                "master volume automation",
            ),
            (!list(master, "cvLinks")?.is_empty(), "CV modulation"),
            (has_automation(master, true)?, "automation"),
        ],
    )?;
    let law = match manifest["mixer"]["panLaw"].as_str() {
        Some("balance") => PanLaw::Balance,
        Some("stereo") => PanLaw::Stereo,
        None if manifest["mixer"]["panLaw"].is_null() => PanLaw::Balance,
        _ => {
            return Err(unsupported(
                "Mixer",
                format!("pan law {}", manifest["mixer"]["panLaw"]),
            ));
        }
    };
    let tempo = TempoMap::from_manifest(manifest)?;
    let master_pan = Pan::master(number(master, "pan", 0.0)?, law);
    let master_gain = number(transport, "masterVolume", 1.0)?;

    let tracks = list(manifest, "tracks")?;
    let any_solo = tracks
        .iter()
        .any(|track| track["solo"].as_bool() == Some(true));
    let mut audio_by_path = HashMap::new();
    let mut prepared = Vec::new();
    let mut duration = 0;

    for (index, track) in tracks.iter().enumerate() {
        let location = match track["name"].as_str() {
            Some(name) if !name.is_empty() => format!("Track {} ({name})", index + 1),
            _ => format!("Track {}", index + 1),
        };
        let track_type = setting(track, "type", 0)?;
        if track_type != 0 {
            let name = match track_type {
                1 => "instrument track",
                2 => "return track",
                3 => "group track",
                _ => "unknown track type",
            };
            return Err(unsupported(&location, format!("{name} ({track_type})")));
        }
        reject_devices(track, &location)?;
        reject(
            &location,
            [
                (setting(track, "groupId", -1)? != -1, "group routing"),
                (
                    !matches!(
                        setting::<Option<i32>>(track, "mainOutput", None)?,
                        None | Some(-2)
                    ),
                    "custom main routing",
                ),
                (
                    setting::<Vec<f32>>(track, "sends", Vec::new())?
                        .iter()
                        .any(|&send| send != 0.0),
                    "send routing",
                ),
                (setting(track, "monitor", false)?, "live input monitoring"),
                (
                    track["frozenState"]
                        .as_str()
                        .is_some_and(|state| !state.is_empty()),
                    "frozen audio",
                ),
                (!list(track, "cvLinks")?.is_empty(), "CV modulation"),
                (has_automation(track, false)?, "automation"),
                (
                    list(track, "midiEffects")?
                        .iter()
                        .any(|effect| effect["bypassed"].as_bool() != Some(true)),
                    "MIDI effects",
                ),
                (
                    list(track, "midiClips")?
                        .iter()
                        .any(|clip| clip["active"].as_bool() != Some(false)),
                    "MIDI clips",
                ),
            ],
        )?;
        let volume = number(track, "volume", 1.0)?;
        let pan = Pan::track(number(track, "pan", 0.0)?, volume, law);
        let solo = setting(track, "solo", false)?;
        let mute = setting(track, "mute", false)?;
        let audible = (solo || (!any_solo && !mute)) && volume != 0.0;
        let mut clips = Vec::new();
        for (clip_index, clip) in list(track, "audioClips")?.iter().enumerate() {
            let location = format!("{location}, audio clip {}", clip_index + 1);
            let active = setting(clip, "active", true)?;
            let prepared = prepare_clip(
                doc,
                clip,
                sample_rate,
                &tempo,
                &location,
                active,
                &mut audio_by_path,
            )?;
            duration = duration.max(prepared.range.end);
            if active && audible && !prepared.range.is_empty() {
                clips.push(prepared);
            }
        }
        if !clips.is_empty() {
            prepared.push(Track { clips, pan });
        }
    }
    Ok(Renderer {
        sample_rate,
        position: 0,
        duration,
        tracks: prepared,
        master_pan,
        master_gain,
    })
}

fn prepare_clip(
    doc: &ProjectDocument,
    clip: &Value,
    sample_rate: u32,
    tempo: &TempoMap,
    location: &str,
    active: bool,
    cache: &mut HashMap<PathBuf, Arc<Audio>>,
) -> Result<Clip, RenderError> {
    if active {
        reject(
            location,
            [
                (setting(clip, "warpEnabled", 0)? != 0, "warp"),
                (number(clip, "pitchSemitones", 0.0)? != 0.0, "pitch shift"),
                (setting(clip, "reversed", false)?, "reverse playback"),
                (
                    !clip["loop"].is_null() || !clip["loopTiming"].is_null(),
                    "clip looping",
                ),
                (!clip["retainedTiming"].is_null(), "retained clip timing"),
                (!clip["adsr"].is_null(), "clip ADSR"),
                (
                    !list(clip, "volumeEnvelope")?.is_empty(),
                    "clip volume envelope",
                ),
                (!list(clip, "panEnvelope")?.is_empty(), "clip pan envelope"),
                (
                    setting(clip, "joinedEdges", 0)? != 0 || !clip["takeId"].is_null(),
                    "take joins",
                ),
            ],
        )?;
    }
    let reference = clip["sample"]
        .as_str()
        .filter(|sample| !sample.is_empty())
        .ok_or_else(|| {
            RenderError::InvalidSetting(format!("{location} has no sample reference"))
        })?;
    let path = doc
        .resolve_sample(reference)
        .map_err(|source| RenderError::SampleReference {
            reference: reference.into(),
            source,
        })?;
    let audio = if let Some(audio) = cache.get(&path) {
        Arc::clone(audio)
    } else {
        let audio = Arc::new(
            Audio::read(&path).map_err(|source| RenderError::SampleDecode {
                reference: reference.into(),
                source,
            })?,
        );
        cache.insert(path, Arc::clone(&audio));
        audio
    };
    let start = tempo.seconds_at(setting(clip, "startBeat", 0.0)?) * f64::from(sample_rate);
    let source_offset = setting::<f64>(clip, "sourceOffsetFrames", 0.0)?;
    if !source_offset.is_finite() || source_offset < 0.0 {
        return Err(RenderError::InvalidSetting(format!(
            "{location} has an invalid source offset"
        )));
    }
    let available = audio.frames.len().saturating_sub(source_offset as usize);
    let length_frames = setting::<i64>(clip, "lengthFrames", 0)?;
    let source_length = if length_frames > 0 {
        available.min(usize::try_from(length_frames).unwrap_or(usize::MAX))
    } else {
        available
    };
    let rate_ratio = f64::from(audio.sample_rate) / f64::from(sample_rate);
    let length = source_length as f64 / rate_ratio;
    let end = start + length;
    const MAX_EXACT_FRAME: f64 = (1_u64 << 53) as f64;
    if !start.is_finite()
        || start.abs() >= MAX_EXACT_FRAME
        || !end.is_finite()
        || end >= MAX_EXACT_FRAME
    {
        return Err(RenderError::InvalidSetting(format!(
            "{location} exceeds the timeline frame range"
        )));
    }
    Ok(Clip {
        audio,
        range: start.ceil() as u64..end.ceil() as u64,
        start,
        length,
        edge: (3.0 * f64::from(sample_rate) / 1000.0).min(length * 0.5),
        source_offset,
        rate_ratio,
        gain: number(clip, "gain", 1.0)?,
    })
}

fn setting<T: DeserializeOwned>(object: &Value, field: &str, default: T) -> Result<T, RenderError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => T::deserialize(value)
            .map_err(|error| RenderError::InvalidSetting(format!("{field}: {error}"))),
    }
}

fn number(object: &Value, field: &str, default: f32) -> Result<f32, RenderError> {
    let value = setting(object, field, default)?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(RenderError::InvalidSetting(format!(
            "{field} must be finite"
        )))
    }
}

fn list<'a>(object: &'a Value, field: &str) -> Result<&'a [Value], RenderError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        _ => Err(RenderError::InvalidSetting(format!(
            "{field} must be an array"
        ))),
    }
}

fn has_automation(owner: &Value, allow_tempo: bool) -> Result<bool, RenderError> {
    for lane in list(owner, "automation")? {
        let has_points = !list(lane, "points")?.is_empty();
        let supported = allow_tempo && lane["target"].as_i64() == Some(6);
        if has_points && !supported {
            return Ok(true);
        }
    }
    Ok(false)
}

fn reject_devices(owner: &Value, location: &str) -> Result<(), RenderError> {
    const BUILTINS: [&str; 31] = [
        "EQ",
        "Compressor",
        "Reverb",
        "Delay",
        "Utility",
        "Effect Rack",
        "Amp",
        "Auto Filter",
        "Vintage",
        "Auto Pan",
        "Auto Shift",
        "Beat Repeat",
        "Crush",
        "Dynamic EQ",
        "Ceiling",
        "Strata",
        "EQ Three",
        "Forge",
        "Auto Gain",
        "Shutter",
        "Chamber",
        "Prism",
        "Lens",
        "Flanger",
        "Phaser",
        "Chorus",
        "Vocoder",
        "Color",
        "Custom Device",
        "Fusion",
        "Shifter",
    ];
    for device in list(owner, "devices")? {
        if setting(device, "bypassed", false)? {
            continue;
        }
        let kind = setting::<i64>(device, "builtinKind", 0)?;
        let name = device["pluginId"]
            .as_str()
            .or_else(|| device["name"].as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| BUILTINS.get(kind as usize).copied());
        let feature = match name {
            Some(name) => format!("device {name}"),
            None => format!("device kind {kind}"),
        };
        return Err(unsupported(location, feature));
    }
    Ok(())
}

fn reject<const N: usize>(
    location: &str,
    features: [(bool, &'static str); N],
) -> Result<(), RenderError> {
    if let Some((_, feature)) = features.into_iter().find(|&(enabled, _)| enabled) {
        Err(unsupported(location, feature))
    } else {
        Ok(())
    }
}

fn unsupported(location: &str, feature: impl Into<String>) -> RenderError {
    RenderError::Unsupported {
        location: location.into(),
        feature: feature.into(),
    }
}
