// SPDX-License-Identifier: AGPL-3.0-only
// Nota project field semantics adapted from ProjectModel and AudioClipState.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};

use crate::effects::Effects;
use ndms_clip::{Clip, ClipError, ClipTempo};
use ndms_media::Audio;
use ndms_midi::MidiTimeline;
use ndms_mixer::Mixer;
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, TempoMap};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    HostedInserts, MIX_FRAMES, RenderError, Renderer, TrackSource,
    custom::{CustomDevice, CustomPrograms},
    instrument::{MidiRender, PlayedInstrument, SessionClip},
    metronome::Metronome,
    modulation::{Modulation, without_cv_links},
    rack::{TrackInstrument, TrackMidi},
};

pub(crate) fn renderer(
    doc: &ProjectDocument,
    sample_rate: u32,
    mut frozen: BTreeMap<usize, (Arc<Audio>, usize)>,
    hosted: HostedInserts,
    custom: &CustomPrograms,
) -> Result<Renderer, RenderError> {
    if sample_rate == 0 {
        return Err(RenderError::InvalidSampleRate);
    }
    let manifest = doc.manifest();
    let transport = &manifest["transport"];
    let metronome = setting(transport, "metronomeOn", false)?
        .then(|| MeterMap::from_manifest(manifest).map(|meter| Metronome::new(meter, sample_rate)))
        .transpose()?;
    let tempo = TempoMap::from_manifest(manifest)?;
    let loop_window = loop_window(transport, &tempo, sample_rate)?;
    let tracks = list(manifest, "tracks")?;
    let mixer_doc = (!frozen.is_empty())
        .then(|| without_frozen_inserts(doc, &frozen))
        .transpose()?;

    let mut audio_by_path = HashMap::new();
    let mut clip_tempo = None;
    let mut prepared = Vec::with_capacity(tracks.len());
    let mut duration = 0;
    let mut has_instruments = false;
    let mut has_midi_effects = false;
    let mut staged_midi = false;

    for (index, track) in tracks.iter().enumerate() {
        let location = match track["name"].as_str() {
            Some(name) if !name.is_empty() => format!("Track {} ({name})", index + 1),
            _ => format!("Track {}", index + 1),
        };
        let track_type = setting::<i32>(track, "type", 0)?;
        if let Some((audio, latency)) = frozen.remove(&index) {
            let audio = frozen_audio(audio, sample_rate)?;
            duration = duration.max(audio.frames.len().saturating_sub(latency) as u64);
            prepared.push(TrackSource::Frozen { audio, latency });
            continue;
        }
        reject(
            &location,
            [
                (setting(track, "monitor", false)?, "live input monitoring"),
                (
                    track["frozenState"]
                        .as_str()
                        .is_some_and(|state| !state.is_empty()),
                    "frozen audio",
                ),
                (
                    setting(track, "midiFrom", -1)? >= 0
                        || !list(track, "midiFromTracks")?.is_empty(),
                    "internal MIDI routing",
                ),
                (
                    !list(track, "nestedCcRoutes")?.is_empty(),
                    "nested MIDI CC routing",
                ),
            ],
        )?;
        if track_type == 1 {
            if !list(track, "audioClips")?.is_empty() {
                return Err(unsupported(
                    &location,
                    "arrangement audio on an instrument track",
                ));
            }
            if list(track, "midiEffects")?.iter().any(|effect| {
                effect["bypassed"].as_bool() != Some(true)
                    && effect["ccDestDevice"]
                        .as_i64()
                        .is_some_and(|device| device >= 0)
                    && effect["ccDestParam"]
                        .as_i64()
                        .is_some_and(|param| param >= 0)
            }) {
                return Err(unsupported(
                    &location,
                    "MIDI effect audio parameter routing",
                ));
            }
            let instrument =
                TrackInstrument::prepare(doc, track, sample_rate, &tempo, &location, custom)?;
            let chain = TrackMidi::prepare(doc, track, sample_rate, &tempo, &location, custom)?;
            has_instruments = true;
            has_midi_effects |= !chain.is_empty();
            staged_midi |= chain.uses_intermediate();
            let dynamic_clock = tempo.has_tempo_lane()
                && (track["instrument"]["kind"].as_i64() == Some(1) || instrument.follows_tempo());
            prepared.push(TrackSource::Instrument(Box::new(PlayedInstrument {
                instrument,
                chain,
                dynamic_clock,
            })));
            continue;
        }
        reject(
            &location,
            [
                (
                    !list(track, "midiClips")?.is_empty(),
                    "MIDI clips on a non-instrument track",
                ),
                (
                    list(track, "midiEffects")?
                        .iter()
                        .any(|effect| effect["bypassed"].as_bool() != Some(true)),
                    "MIDI effects on a non-instrument track",
                ),
            ],
        )?;
        let mut clips = Vec::new();
        let authored_clips = list(track, "audioClips")?;
        let groups = take_groups(track)?;
        if !authored_clips.is_empty() && clip_tempo.is_none() {
            clip_tempo =
                Some(ClipTempo::prepare(&tempo).map_err(|error| clip_error("Transport", error))?);
        }
        for (clip_index, clip) in authored_clips.iter().enumerate() {
            let location = format!("{location}, audio clip {}", clip_index + 1);
            let active = setting(clip, "active", true)?;
            let mut prepared = prepare_clip(
                doc,
                clip,
                sample_rate,
                clip_tempo.as_ref().expect("audio clip clock was prepared"),
                &location,
                active,
                &mut audio_by_path,
            )?;
            duration = duration.max(prepared.end_frame());
            if active {
                let joined = setting::<u8>(clip, "joinedEdges", 0)?;
                prepared.set_joined_edges(0);
                let group = clip["takeId"]
                    .as_i64()
                    .and_then(|id| groups.get(&id).copied());
                clips.push(JoinedClip {
                    clip: prepared,
                    group,
                    joined,
                    effective: 0,
                });
            }
        }
        if track_type == 0 {
            prepared.push(TrackSource::Clips(settle_joins(clips)));
        } else if clips.is_empty() {
            prepared.push(TrackSource::Silent);
        } else {
            return Err(unsupported(&location, "audio clips on a group or return"));
        }
    }
    if loop_window.is_some() && has_midi_effects {
        return Err(unsupported(
            "Transport",
            "arrangement looping with MIDI effects",
        ));
    }
    let routed_doc = mixer_doc.as_ref().unwrap_or(doc);
    let effects = Effects::prepare(routed_doc, &tempo, sample_rate, hosted, custom)?;
    let modulation = Modulation::prepare(routed_doc, &effects, &prepared)?;
    let mixer_input = modulation
        .as_ref()
        .is_some_and(Modulation::has_links)
        .then(|| without_cv_links(routed_doc))
        .transpose()?;
    let has_audio_slots = list(routed_doc.manifest(), "tracks")?.iter().any(|track| {
        track["sessionSlots"]
            .as_array()
            .is_some_and(|slots| slots.iter().any(|slot| !slot["audio"].is_null()))
    });
    let allow_audio_session = has_audio_slots && !tempo.has_tempo_lane() && loop_window.is_none();
    let scene_tempo = !tempo.has_tempo_lane()
        && list(&manifest["session"], "scenes")?
            .iter()
            .any(|scene| scene["tempo"].as_f64().is_some_and(|tempo| tempo > 0.0));
    let audio_clock = prepared.iter().any(|source| match source {
        TrackSource::Clips(clips) => !clips.is_empty(),
        TrackSource::Frozen { .. } => true,
        _ => false,
    });
    let mix_clock = tracks
        .iter()
        .chain(std::iter::once(&manifest["master"]))
        .any(|owner| {
            owner["automation"].as_array().is_some_and(|lanes| {
                lanes.iter().any(|lane| {
                    matches!(lane["target"].as_i64(), None | Some(0..=5))
                        && lane["points"]
                            .as_array()
                            .is_some_and(|points| !points.is_empty())
                })
            })
        })
        || !list(manifest, "masterVolumeAutomation")?.is_empty();
    let scene_meter = list(&manifest["session"], "scenes")?.iter().any(|scene| {
        scene["sigNum"].as_i64().is_some_and(|value| value > 0)
            && scene["sigDen"].as_i64().is_some_and(|value| value > 0)
    });
    let session_clock_conflict = scene_meter
        || scene_tempo
            && (audio_clock
                || mix_clock
                || has_midi_effects
                || has_audio_slots
                || modulation.is_some()
                || !effects.is_empty());
    let mut session_audio = None;
    let midi = if has_instruments || allow_audio_session {
        let timeline = MidiTimeline::prepare(routed_doc, &tempo, sample_rate)?;
        if allow_audio_session {
            let clock = ClipTempo::prepare(&tempo).map_err(|error| clip_error("Session", error))?;
            let mut by_track: Vec<Vec<SessionClip>> =
                (0..tracks.len()).map(|_| Vec::new()).collect();
            for slot in timeline.audio_slots() {
                let parent = &routed_doc.manifest()["tracks"][slot.track]["sessionSlots"]
                    [slot.manifest_slot_index];
                let mut manifest = parent["audio"].clone();
                let object = manifest.as_object_mut().ok_or_else(|| {
                    RenderError::InvalidSetting("invalid Session audio clip".into())
                })?;
                object.insert("startBeat".into(), Value::from(0.0));
                let location = format!("Track {}, Session slot {}", slot.track + 1, slot.scene + 1);
                let active = setting(&manifest, "active", true)?;
                let clip = prepare_clip(
                    doc,
                    &manifest,
                    sample_rate,
                    &clock,
                    &location,
                    active,
                    &mut audio_by_path,
                )?;
                by_track[slot.track].push(SessionClip {
                    scene: slot.scene,
                    clip,
                });
            }
            for slots in &mut by_track {
                slots.sort_unstable_by_key(|slot| slot.scene);
            }
            session_audio = Some(by_track);
        }
        let timeline_end = timeline.duration_frames();
        let max_note_beats = tempo.frame_to_beat(timeline_end, sample_rate);
        let mut tail = 0;
        for track in &prepared {
            if let TrackSource::Instrument(source) = track {
                let midi_tail = source
                    .chain
                    .tail_frames(max_note_beats)
                    .ok_or_else(|| unsupported("Instrument", "unbounded MIDI effect tail"))?;
                tail = tail.max(
                    midi_tail
                        .checked_add(source.instrument.tail_frames(max_note_beats).ok_or_else(
                            || unsupported("Instrument", "unbounded rack MIDI effect tail"),
                        )?)
                        .ok_or_else(|| {
                            RenderError::InvalidSetting(
                                "instrument tail exceeds the timeline".into(),
                            )
                        })?,
                );
            }
        }
        if timeline_end > 0 {
            duration = duration.max(timeline_end.checked_add(tail).ok_or_else(|| {
                RenderError::InvalidSetting("instrument duration exceeds the timeline".into())
            })?);
        }
        Some(MidiRender::new(
            timeline,
            has_midi_effects,
            staged_midi,
            allow_audio_session,
            tracks.len(),
        )?)
    } else {
        None
    };
    let mixer = Mixer::prepare_inserts_with_source_latency(
        mixer_input.as_ref().unwrap_or(routed_doc),
        &tempo,
        sample_rate,
        MIX_FRAMES,
        |index| match &prepared[index] {
            TrackSource::Instrument(source) => source.instrument.latency_frames(),
            TrackSource::Frozen { latency, .. } => *latency,
            _ => 0,
        },
        |id| effects.latency(id),
    )?;
    if duration > 0 {
        duration = duration
            .checked_add(mixer.main_latency() as u64)
            .and_then(|frames| frames.checked_add(effects.tail_frames()))
            .ok_or_else(|| {
                RenderError::InvalidSetting("insert tail exceeds the timeline".into())
            })?;
    }
    Ok(Renderer {
        sample_rate,
        position: 0,
        duration,
        tracks: prepared,
        mixer,
        effects,
        modulation,
        metronome,
        tempo,
        midi,
        faulted: false,
        custom_fault: false,
        loop_armed: loop_window.is_some(),
        loop_window,
        arrangement_running: true,
        session_audio,
        blocked_audio_session: has_audio_slots && !allow_audio_session,
        session_clock_conflict,
    })
}

fn loop_window(
    transport: &Value,
    tempo: &TempoMap,
    rate: u32,
) -> Result<Option<Range<u64>>, RenderError> {
    if !setting(transport, "loopOn", false)? {
        return Ok(None);
    }
    let start = setting::<f64>(transport, "loopStart", f64::NAN)?;
    let end = setting::<f64>(transport, "loopEnd", f64::NAN)?;
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err(RenderError::Tempo(ndms_transport::TimeError::Loop));
    }
    let start = tempo.beat_to_frame(start, rate);
    let end = tempo.beat_to_frame(end, rate);
    if end <= start || end >= 1_u64 << 53 {
        return Err(RenderError::Tempo(ndms_transport::TimeError::Loop));
    }
    Ok(Some(start..end))
}

fn without_frozen_inserts(
    doc: &ProjectDocument,
    frozen: &BTreeMap<usize, (Arc<Audio>, usize)>,
) -> Result<ProjectDocument, RenderError> {
    let mut manifest = doc.manifest().clone();
    let tracks = manifest
        .get_mut("tracks")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| RenderError::InvalidSetting("missing frozen tracks".into()))?;
    for &index in frozen.keys() {
        let track = tracks
            .get_mut(index)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                RenderError::InvalidSetting(format!("invalid frozen track index {index}"))
            })?;
        if !matches!(
            track.get("type").and_then(Value::as_i64).unwrap_or(0),
            0 | 1
        ) {
            return Err(unsupported("Frozen track", "group or return"));
        }
        if let Some(Value::Array(devices)) = track.get_mut("devices") {
            for device in devices {
                let device = device
                    .as_object_mut()
                    .ok_or_else(|| RenderError::InvalidSetting("invalid frozen device".into()))?;
                device.insert("bypassed".into(), Value::Bool(true));
            }
        }
        track.remove("instrument");
        track.remove("midiClips");
        track.remove("midiEffects");
        track.remove("sessionSlots");
        track.remove("nestedSidechains");
        track.remove("nestedCcRoutes");
        if let Some(Value::Array(lanes)) = track.get_mut("automation") {
            lanes.retain(|lane| !matches!(lane["target"].as_i64(), Some(2 | 3 | 4 | 7)));
        }
    }
    for track in tracks {
        if track["mainOutput"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .is_some_and(|index| frozen.contains_key(&index))
        {
            // The print already contains this input at its compensated arrival.
            track["mainOutput"] = Value::from(-1);
        }
    }
    doc.with_manifest(manifest)
        .map_err(|error| RenderError::InvalidSetting(error.to_string()))
}

fn frozen_audio(audio: Arc<Audio>, rate: u32) -> Result<Arc<Audio>, RenderError> {
    if audio.sample_rate != rate {
        return audio
            .resample(rate)
            .map(Arc::new)
            .map_err(RenderError::FrozenAudio);
    }
    for (frame, samples) in audio.frames.iter().enumerate() {
        for (channel, sample) in samples.iter().enumerate() {
            if !sample.is_finite() {
                return Err(RenderError::FrozenAudio(
                    ndms_media::MediaError::NonFiniteSample { frame, channel },
                ));
            }
        }
    }
    Ok(audio)
}

struct JoinedClip {
    clip: Clip,
    group: Option<i64>,
    joined: u8,
    effective: u8,
}

fn take_groups(track: &Value) -> Result<HashMap<i64, i64>, RenderError> {
    Ok(list(track, "takes")?
        .iter()
        .filter_map(|take| {
            let group = take["group"].as_i64().filter(|group| *group >= 0)?;
            Some((take["id"].as_i64()?, group))
        })
        .collect())
}

fn settle_joins(mut clips: Vec<JoinedClip>) -> Vec<Clip> {
    const EPSILON_BEATS: f64 = 1e-6;
    if clips
        .iter()
        .any(|clip| clip.joined != 0 || clip.group.is_some())
    {
        let mut heads: Vec<_> = clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                clip.clip
                    .unwarped_beat_extent()
                    .map(|extent| (extent.start, index))
            })
            .collect();
        heads.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
        for tail in 0..clips.len() {
            let Some(extent) = clips[tail].clip.unwarped_beat_extent() else {
                continue;
            };
            let first = heads.partition_point(|&(start, _)| start < extent.end - EPSILON_BEATS);
            for &(start, head) in &heads[first..] {
                if start > extent.end + EPSILON_BEATS {
                    break;
                }
                if head != tail {
                    let same_take =
                        clips[tail].group.is_some() && clips[tail].group == clips[head].group;
                    let kept = clips[tail].joined & 2 != 0 && clips[head].joined & 1 != 0;
                    if same_take || kept {
                        clips[tail].effective |= 2;
                        clips[head].effective |= 1;
                    }
                }
            }
        }
    }
    clips
        .into_iter()
        .map(|mut clip| {
            clip.clip.set_joined_edges(clip.effective);
            clip.clip
        })
        .collect()
}

fn prepare_clip(
    doc: &ProjectDocument,
    clip: &Value,
    sample_rate: u32,
    tempo: &ClipTempo,
    location: &str,
    active: bool,
    cache: &mut HashMap<PathBuf, (Arc<Audio>, u16)>,
) -> Result<Clip, RenderError> {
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
    let (audio, channels) = if let Some((audio, channels)) = cache.get(&path) {
        (Arc::clone(audio), *channels)
    } else {
        let (audio, channels) =
            Audio::read_with_channels(&path).map_err(|source| RenderError::SampleDecode {
                reference: reference.into(),
                source,
            })?;
        let audio = Arc::new(audio);
        cache.insert(path, (Arc::clone(&audio), channels));
        (audio, channels)
    };
    Clip::prepare_with_source(clip, audio, channels, sample_rate, tempo, active)
        .map_err(|error| clip_error(location, error))
}

fn clip_error(location: &str, error: ClipError) -> RenderError {
    match error {
        ClipError::Invalid(message) => {
            RenderError::InvalidSetting(format!("{location}: {message}"))
        }
        ClipError::Unsupported(feature) => unsupported(location, feature),
    }
}

fn setting<T: DeserializeOwned>(object: &Value, field: &str, default: T) -> Result<T, RenderError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => T::deserialize(value)
            .map_err(|error| RenderError::InvalidSetting(format!("{field}: {error}"))),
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

pub(crate) fn custom_device(
    custom: &CustomPrograms,
    doc: &ProjectDocument,
    row: &Value,
    kind: ndms_custom::Kind,
    sample_rate: u32,
    location: &str,
) -> Result<Box<CustomDevice>, RenderError> {
    custom
        .prepare(doc, row, kind, sample_rate, MIX_FRAMES)
        .map_err(|source| RenderError::Custom {
            location: location.into(),
            source,
        })?
        .map(Box::new)
        .ok_or_else(|| unsupported(location, "custom program without an approved binding"))
}
