// SPDX-License-Identifier: AGPL-3.0-only
// Nota project field semantics adapted from ProjectModel and AudioClipState.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

use crate::effects::Effects;
use ndms_clip::{Clip, ClipError, ClipTempo};
use ndms_media::Audio;
use ndms_midi::MidiTimeline;
use ndms_mixer::{Automation, Mixer, Point, SourceLatency, SourceTiming};
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, TempoMap};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    HostedInserts, LiveSources, MIX_FRAMES, RenderError, Renderer, TrackSource, WarpCacheProvider,
    WarpClipId, WarpStore,
    custom::{CustomDevice, CustomPrograms},
    freeze_blob::Frozen,
    instrument::{ClipVolume, MAX_MIDI_SOURCES, MidiRender, PlayedInstrument, SessionClip},
    metronome::Metronome,
    modulation::{Modulation, without_cv_links},
    rack::{TrackInstrument, TrackMidi},
    streaming::{AudioLoader, AudioStorage, StreamConfig},
    warp_store::{WarpBuild, WarpClip, Warps},
};

pub(crate) enum FrozenAudio {
    File(Arc<Audio>),
    Rendered(Arc<Audio<f64>>),
}

impl From<Arc<Audio>> for FrozenAudio {
    fn from(audio: Arc<Audio>) -> Self {
        Self::File(audio)
    }
}

impl From<Arc<Audio<f64>>> for FrozenAudio {
    fn from(audio: Arc<Audio<f64>>) -> Self {
        Self::Rendered(audio)
    }
}

impl FrozenAudio {
    pub(crate) fn frames(&self) -> &[[f32; 2]] {
        match self {
            Self::File(audio) => &audio.frames,
            Self::Rendered(audio) => &audio.frames,
        }
    }
}

/// Track index, rendered PCM and the cumulative latency from the optional FRT1 footer.
pub type FrozenPlaybackSource = (usize, Arc<Audio<f64>>, Option<usize>);

/// Render-rate PCM with a known delay, or saved captures whose FRT1 footer may be absent.
#[derive(Default)]
pub struct FrozenPlaybackSources(pub(crate) Vec<FrozenPlaybackSource>);

impl<I: IntoIterator<Item = (usize, Arc<Audio<f64>>, usize)>> From<I> for FrozenPlaybackSources {
    fn from(prints: I) -> Self {
        Self(
            prints
                .into_iter()
                .map(|(index, audio, delay)| (index, audio, Some(delay)))
                .collect(),
        )
    }
}

impl FrozenPlaybackSources {
    /// Preserve the difference between legacy PCM and an explicit zero-frame delay.
    pub fn from_states<'a>(
        states: impl IntoIterator<Item = (usize, &'a Frozen)>,
        tempo: &TempoMap,
        rate: f64,
    ) -> Result<Self, RenderError> {
        states
            .into_iter()
            .map(|(index, state)| state.playback_source(index, tempo, rate))
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl Frozen {
    pub fn playback_source(
        &self,
        index: usize,
        tempo: &TempoMap,
        rate: f64,
    ) -> Result<FrozenPlaybackSource, RenderError> {
        let audio = self.for_playback(tempo, rate)?;
        let latency = self.routing.as_ref().map(|_| self.routing_latency(rate));
        Ok((index, audio, latency))
    }
}

pub(crate) type FrozenTracks = BTreeMap<usize, (FrozenAudio, Option<usize>)>;

pub(crate) fn frozen_tracks(
    sources: impl IntoIterator<Item = (usize, impl Into<FrozenAudio>, impl Into<Option<usize>>)>,
) -> Result<FrozenTracks, RenderError> {
    let mut frozen = BTreeMap::new();
    for (track, audio, latency) in sources {
        if frozen
            .insert(track, (audio.into(), latency.into()))
            .is_some()
        {
            return Err(RenderError::InvalidSetting(format!(
                "duplicate frozen track index {track}"
            )));
        }
    }
    Ok(frozen)
}

pub(super) enum RenderMode<'a> {
    Song(Option<&'a mut dyn WarpCacheProvider>),
    Live(LiveSources<'a>),
    BoundedAudition,
}

pub(super) fn renderer(
    doc: &ProjectDocument,
    sample_rate: impl Into<f64>,
    mut frozen: FrozenTracks,
    hosted: HostedInserts,
    custom: &CustomPrograms,
    streaming: StreamConfig<'_>,
    mode: RenderMode<'_>,
) -> Result<Renderer, RenderError> {
    // An export must not leave a clip out, so only a live graph goes on without one.
    let store = |live, store: Option<&WarpStore>| {
        Warps::Store(WarpBuild::new(store.cloned().unwrap_or_default(), live))
    };
    let (mut warps, bounded_audition, mosaic) = match mode {
        RenderMode::Song(Some(provider)) => (Warps::Host(provider), false, None),
        RenderMode::Song(None) => (store(false, None), false, None),
        RenderMode::Live(sources) => (store(true, sources.warps), false, sources.mosaic),
        RenderMode::BoundedAudition => (store(false, None), true, None),
    };
    let sample_rate = sample_rate.into();
    if !(0.5..=f64::from(u32::MAX)).contains(&sample_rate) {
        return Err(RenderError::InvalidSampleRate);
    }
    let manifest = doc.manifest();
    let transport = &manifest["transport"];
    let metronome = setting(transport, "metronomeOn", false)?
        .then(|| {
            MeterMap::from_manifest(manifest)
                .map(|meter| Box::new(Metronome::new(meter, sample_rate)))
        })
        .transpose()?;
    let tempo = TempoMap::from_manifest(manifest)?;
    let loop_window = loop_window(transport, &tempo, sample_rate)?;
    let tracks = list(manifest, "tracks")?;
    let chases_external_routes = tracks.iter().any(|track| track["instrument"]["kind"] == 19);
    for (index, track) in tracks.iter().enumerate() {
        if !track["frozenState"].is_null() && !frozen.contains_key(&index) {
            let state = Frozen::read_track(doc, index, sample_rate)?;
            let (_, audio, latency) = state.playback_source(index, &tempo, sample_rate)?;
            frozen.insert(index, (audio.into(), latency));
        }
    }
    let mixer_doc = (!frozen.is_empty())
        .then(|| without_frozen_inserts(doc, &frozen))
        .transpose()?;

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let mut hosted = hosted;
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let hosted_clock = hosted.clock.take();
    #[cfg(unix)]
    let audio_units = std::mem::take(&mut hosted.audio_units);
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let prints_tracks = hosted.synchronous;
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let hosted_mixer_doc = hosted.mixer_document(mixer_doc.as_ref().unwrap_or(doc))?;
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let processing_doc = hosted_mixer_doc
        .as_ref()
        .or(mixer_doc.as_ref())
        .unwrap_or(doc);
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    let processing_doc = mixer_doc.as_ref().unwrap_or(doc);

    let mut audio_by_path = AudioLoader::new(streaming);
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
            let latency = match latency {
                Some(_) => SourceLatency::Frozen(latency).into(),
                None => legacy_print_timing(track, sample_rate),
            };
            prepared.push(TrackSource::Frozen { audio, latency });
            continue;
        }
        reject(
            &location,
            [
                (
                    setting(track, "monitor", false)?
                        && (track_type != 0 || track["recordInput"].as_u64().unwrap_or(0) < 2),
                    "live input monitoring",
                ),
                (
                    !list(track, "nestedCcRoutes")?.is_empty() && track_type != 1,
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
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            let (plugin, rack_hosts) = {
                let address = ndms_mixer::EffectId {
                    node: ndms_mixer::NodeId::Track(index),
                    slot: None,
                };
                (hosted.take(address), hosted.take_rack(address))
            };
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            let rack_hosts = ndms_racks::RackHosts::default();
            let prepare_instrument = || {
                let mut rack_hosts = rack_hosts;
                rack_hosts.mosaic = mosaic.cloned();
                TrackInstrument::prepare(
                    doc,
                    track,
                    sample_rate,
                    &tempo,
                    &location,
                    custom,
                    (index, rack_hosts),
                )
            };
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            let instrument = match plugin {
                Some(hosted) => TrackInstrument::Hosted(Box::new(hosted)),
                None => prepare_instrument()?,
            };
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            let instrument = prepare_instrument()?;
            let automation = crate::instrument_automation::InstrumentAutomation::prepare(
                doc,
                &processing_doc.manifest()["tracks"][index],
                &instrument,
                sample_rate,
                &location,
            )?;
            let chain = TrackMidi::prepare(doc, track, sample_rate, &tempo, &location, custom)?;
            has_instruments = true;
            has_midi_effects |= !chain.is_empty();
            if loop_window.is_some() && !chain.supports_midi_loop() {
                return Err(unsupported(
                    "Transport",
                    "arrangement looping with custom MIDI effects",
                ));
            }
            staged_midi |= chain.uses_intermediate();
            // Nota has no custom instruments. Theirs keep the exact tempo of each frame.
            let dynamic_clock =
                tempo.has_tempo_lane() && matches!(instrument, TrackInstrument::Custom(_));
            let mut instrument = PlayedInstrument::new(
                instrument,
                chain,
                dynamic_clock,
                track["instrument"]["bypassed"].as_bool() == Some(true),
                automation,
                prepare_midi_clip_volume(track, &tempo, sample_rate)?,
            );
            if instrument.bypassed
                && track["instrument"]["kind"].as_i64() == Some(-1)
                && track["instrument"]["pluginId"].is_string()
            {
                instrument.loading_midi =
                    Some(ndms_racks::LoadingMidi::new().map_err(RenderError::MidiAllocation)?);
            }
            if chases_external_routes {
                instrument.wire = Some(crate::instrument::SourceWire::new(matches!(
                    instrument.instrument,
                    TrackInstrument::ExternalMidi(_)
                ))?);
            }
            prepared.push(TrackSource::Instrument(Box::new(instrument)));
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
                (
                    active,
                    WarpClipId::Arrangement {
                        track: index,
                        clip: clip_index,
                    },
                ),
                (&mut audio_by_path, &mut warps),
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
    let mut enable_part = |source: i64, part: i64| -> Result<(), RenderError> {
        if let (Ok(source), Ok(part)) = (usize::try_from(source), usize::try_from(part)) {
            // A key may outlive its part, or its instrument may be bypassed. Without a
            // tap it reads silence (Nota RenderSessionAndMonitor.cpp:452-470).
            if let Some(TrackSource::Instrument(instrument)) = prepared.get_mut(source) {
                match instrument.enable_part_tap(part) {
                    Err(
                        RenderError::Unsupported { .. }
                        | RenderError::Instrument {
                            source:
                                ndms_instruments::InstrumentError::Invalid(_)
                                | ndms_instruments::InstrumentError::Unsupported(_),
                            ..
                        },
                    ) => {}
                    tapped => tapped?,
                }
            }
        }
        Ok(())
    };
    let routed_doc = mixer_doc.as_ref().unwrap_or(doc);
    for track in list(processing_doc.manifest(), "tracks")?
        .iter()
        .chain(std::iter::once(&processing_doc.manifest()["master"]))
    {
        let instrument = &track["instrument"];
        let listening = instrument["kind"].as_i64() == Some(11);
        for device in list(track, "devices")?
            .iter()
            .chain(listening.then_some(instrument))
        {
            if device["bypassed"].as_bool() != Some(true) {
                enable_part(
                    setting(device, "sidechainSource", -1)?,
                    setting(device, "sidechainPart", -1)?,
                )?;
            }
        }
        for route in list(track, "nestedSidechains")? {
            enable_part(setting(route, "source", -1)?, setting(route, "part", -1)?)?;
        }
    }
    let mut effects = Effects::prepare(
        processing_doc,
        &tempo,
        sample_rate,
        hosted,
        custom,
        &prepared,
    )?;
    effects.midi_keys.prepare_scales(&mut prepared);
    let mut skipped = std::mem::take(&mut effects.skipped.notices);
    for track in &prepared {
        if let TrackSource::Instrument(source) = track {
            skipped.extend_from_slice(&source.automation.skipped);
            skipped.extend(source.chain.skipped().cloned());
        }
    }
    let midi_cc = crate::midi_effects::prepare_cc(routed_doc, &effects, &prepared, &mut skipped)?;
    let modulation = Modulation::prepare(
        routed_doc,
        &mut effects,
        &mut prepared,
        sample_rate,
        &mut skipped,
    )?;
    let instrument_mixer_doc =
        crate::instrument_automation::mixer_document(processing_doc, &prepared, &effects.skipped)?;
    let mixer_doc = instrument_mixer_doc.as_ref().unwrap_or(processing_doc);
    let key_mixer_doc = effects.midi_keys.mixer_document(mixer_doc)?;
    let mixer_doc = key_mixer_doc.as_ref().unwrap_or(mixer_doc);
    // Saved cables to disabled Custom processors also belong to the CV layer.
    let mixer_input = without_cv_links(mixer_doc)?;
    let has_audio_slots = list(routed_doc.manifest(), "tracks")?.iter().any(|track| {
        track["sessionSlots"]
            .as_array()
            .is_some_and(|slots| slots.iter().any(|slot| !slot["audio"].is_null()))
    });
    // Empty audio slots accept physical inputs. Arming an Arrangement bus alone
    // must not defer control recording until the first Session snapshot.
    let armed_input = tracks.iter().any(|track| {
        track["armed"] == true
            && track["type"].as_u64().unwrap_or(0) == 0
            && track["recordInput"].as_i64().unwrap_or(0) == 0
    });
    let allow_audio_session = has_audio_slots || armed_input;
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
    let session_clock_conflict = scene_tempo
        && (audio_clock
            || mix_clock
            || has_midi_effects
            || has_audio_slots
            || modulation.is_some()
            || !effects.is_empty()
            // The loop's frames follow the song tempo.
            || loop_window.is_some());
    let midi_sources = midi_sources(tracks, &prepared)?;
    let mut session_audio = None;
    let midi = if has_instruments || allow_audio_session || scene_meter {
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
                    (
                        active,
                        WarpClipId::Session {
                            track: slot.track,
                            scene: slot.scene,
                        },
                    ),
                    (&mut audio_by_path, &mut warps),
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
        let max_note_beats = tempo.beat_at_sample(timeline_end as f64, sample_rate);
        let input_tail = ndms_midi_effects::MidiTail::new(max_note_beats);
        let note_tails = prepared
            .iter()
            .map(|track| match track {
                TrackSource::Instrument(source) => source
                    .chain
                    .tail(max_note_beats)
                    .or_else(|| bounded_audition.then_some(input_tail)),
                _ => Some(input_tail),
            })
            .collect::<Vec<_>>();
        let end = |track: usize, source: &PlayedInstrument| {
            let midi =
                midi_sources[track]
                    .iter()
                    .try_fold(note_tails[track]?, |tail, &source| {
                        let routed = note_tails[source]?;
                        Some(ndms_midi_effects::MidiTail {
                            frames: tail.frames.max(routed.frames),
                            note_beats: tail.note_beats.max(routed.note_beats),
                        })
                    })?;
            let last_note = timeline_end.checked_add(midi.frames)?;
            last_note.checked_add(source.automation.tail_frames(
                &source.instrument,
                midi.note_beats,
                last_note,
                &tempo,
                sample_rate,
            )?)
        };
        if timeline_end > 0 {
            for (track, source) in prepared.iter().enumerate() {
                if let TrackSource::Instrument(source) = source {
                    // A held arpeggio never ends. Nota plays it until the transport stops.
                    duration = duration.max(end(track, source).unwrap_or(u64::MAX));
                }
            }
            duration = duration.max(timeline_end);
        }
        let loop_releases = loop_window.as_ref().map(|window| {
            timeline.arrangement_loop_releases_at_sample(
                window.end_frame(window.start_phase) as f64 + window.start_phase,
            )
        });
        Some(MidiRender::new(
            timeline,
            has_midi_effects,
            staged_midi,
            allow_audio_session,
            &prepared,
            (midi_sources, loop_releases),
            effects.midi_keys.processing_sources(),
        )?)
    } else {
        None
    };
    let mixer_input = mixer_input.as_ref().unwrap_or(mixer_doc);
    let mixer = Mixer::prepare_inserts_with_source_latency(
        mixer_input,
        &tempo,
        sample_rate,
        MIX_FRAMES,
        |index| match &prepared[index] {
            TrackSource::Instrument(source) => {
                SourceLatency::Live(source.instrument.latency_frames()).into()
            }
            TrackSource::Frozen { latency, .. } => *latency,
            _ => SourceLatency::Live(0).into(),
        },
        |id| effects.latency(id),
    )?;
    // Printed audio keeps the latency that plug-ins report, not the block that their workers hold.
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let tap_pipeline = if prints_tracks {
        let reported = Mixer::prepare_inserts_with_source_latency(
            mixer_input,
            &tempo,
            sample_rate,
            MIX_FRAMES,
            |index| match &prepared[index] {
                TrackSource::Instrument(source) => {
                    SourceLatency::Live(source.instrument.reported_latency()).into()
                }
                TrackSource::Frozen { latency, .. } => *latency,
                _ => SourceLatency::Live(0).into(),
            },
            |id| effects.reported_latency(id),
        )?;
        let latency = |mixer: &Mixer, track| mixer.track_latency(track).unwrap_or(0);
        (0..prepared.len())
            .map(|track| latency(&mixer, track) - latency(&reported, track))
            .collect()
    } else {
        Vec::new()
    };
    // A legacy capture can be shorter than its retained chain delay. Subtract
    // the baked delay from the route, never from the available PCM.
    let timeline_overflow =
        || RenderError::InvalidSetting("insert tail exceeds the timeline".into());
    let output_latency = mixer.output_latency();
    if duration > 0 && duration != u64::MAX {
        duration = duration
            .checked_add(output_latency as u64)
            .ok_or_else(timeline_overflow)?;
    }
    for source in &prepared {
        if let TrackSource::Frozen { audio, latency } = source
            && !audio.frames().is_empty()
        {
            let remaining = output_latency.saturating_sub(latency.frames());
            let end = (audio.frames().len() as u64)
                .checked_add(remaining as u64)
                .ok_or_else(timeline_overflow)?;
            duration = duration.max(end);
        }
    }
    let tail = effects.tail_frames();
    if duration > 0 {
        duration = if tail == u64::MAX || duration == u64::MAX {
            // Frozen effects and held arpeggios remain renderable in bounded blocks. Default-range export
            // still rejects an unbounded timeline.
            u64::MAX
        } else {
            duration.checked_add(tail).ok_or_else(timeline_overflow)?
        };
    }
    let (streams, streaming_observer) = audio_by_path.start()?;
    if custom.expects_replacement() {
        let sources = prepared.iter().map(|track| match track {
            TrackSource::Instrument(source) => {
                let instrument = matches!(&source.instrument,
                    TrackInstrument::Custom(device) if device.replacing());
                usize::from(instrument) + source.chain.replacing_custom()
            }
            _ => 0,
        });
        if sources.sum::<usize>() + effects.replacement_count() != 1 {
            return Err(RenderError::Custom {
                location: "live edit".into(),
                source: crate::custom::CustomError::Invalid("missing or duplicate replacement"),
            });
        }
    }
    let damaged = crate::damaged::notices(doc, &prepared, &effects);
    let renderer = Renderer {
        external_midi_clock: None,
        sample_rate,
        position: 0,
        preview_frame: None,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        hosted_clock,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        tap_pipeline,
        #[cfg(unix)]
        audio_units,
        bypass_fade_track: None,
        duration,
        insert_tail: tail.saturating_add(output_latency as u64),
        tracks: prepared,
        silent_monitor_inputs: Vec::new(),
        hardware_monitor_routes: Vec::new(),
        hybrid: None,
        ahead: None,
        waves: None,
        render_threads: None,
        callback_left: 0,
        mixer,
        effects,
        midi_cc,
        modulation,
        metronome,
        click_sounds: Default::default(),
        stopped_click: crate::metronome::StoppedClick::with_room(),
        tempo,
        tempo_lead: super::TempoLead::Project,
        midi,
        midi_preview: false,
        faulted: false,
        custom_fault: false,
        loop_armed: loop_window.is_some(),
        loop_fade: crate::loop_fade::LoopFade::new(sample_rate),
        loop_window,
        arrangement_running: true,
        offline_pool: None,
        session_audio,
        session_clock_conflict,
        streams,
        streaming_observer,
        silent_clips: warps.into_silent(),
        stereo: None,
        track_peaks: None,
        mixer_meter: None,
        routing_activity: None,
        damaged,
        skipped,
    };
    renderer.prime_streaming()?;
    Ok(renderer)
}

pub(super) struct LoopWindow {
    pub beats: [f64; 2],
    pub frames: Range<u64>,
    pub start_phase: f64,
    pub end_sample: f64,
}

impl LoopWindow {
    pub(super) fn end_frame(&self, phase: f64) -> u64 {
        ((self.end_sample - phase).round() as u64).max(self.frames.start + 1)
    }

    /// Whether playback from `position` starts at the loop start. A render segment that would
    /// start half a frame short of the end wraps too, one frame before `end_frame`
    /// (RenderBlockLoop.cpp 541-542).
    pub(super) fn wraps(&self, position: u64, phase: f64, segment_ended: bool) -> bool {
        position == self.end_frame(phase)
            || (segment_ended && position as f64 + phase >= self.end_sample - 0.5)
    }
}

pub(super) fn loop_window(
    transport: &Value,
    tempo: &TempoMap,
    rate: f64,
) -> Result<Option<LoopWindow>, RenderError> {
    if !setting(transport, "loopOn", false)? {
        return Ok(None);
    }
    let start = setting::<f64>(transport, "loopStart", f64::NAN)?;
    let end = setting::<f64>(transport, "loopEnd", f64::NAN)?;
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
        return Err(RenderError::Tempo(ndms_transport::TimeError::Loop));
    }
    let beats = [start, end];
    let start_sample = tempo.sample_at(start, rate);
    let end_sample = tempo.sample_at(end, rate);
    let start = start_sample.round() as u64;
    let end = end_sample.round() as u64;
    if end <= start || end >= 1_u64 << 53 {
        return Err(RenderError::Tempo(ndms_transport::TimeError::Loop));
    }
    Ok(Some(LoopWindow {
        beats,
        frames: start..end,
        start_phase: start_sample - start as f64,
        end_sample,
    }))
}

// DeviceOps::trackLatency falls back to the retained chain for pre-FRT1 prints.
// Consult only self-contained built-ins. A print must remain playable without
// opening any of its old plug-ins, custom programs or external state files.
fn legacy_print_timing(track: &Value, sample_rate: f64) -> SourceTiming {
    let frames = track["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|device| {
            device["state"].is_null()
                || device["builtinKind"].as_u64().is_some_and(|kind| {
                    u32::try_from(kind).is_ok_and(|kind| !ndms_effects::builtin_reads_state(kind))
                })
        })
        .filter_map(|device| ndms_effects::Effect::prepare(device, sample_rate, MIX_FRAMES).ok())
        .map(|effect| effect.latency_frames())
        .fold(0, usize::saturating_add);
    SourceTiming::legacy_print(frames)
}

fn without_frozen_inserts(
    doc: &ProjectDocument,
    frozen: &FrozenTracks,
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
    for (index, track) in tracks.iter_mut().enumerate() {
        without_frozen_cv_targets(track, Some(index), frozen);
    }
    if let Some(master) = manifest.get_mut("master") {
        without_frozen_cv_targets(master, None, frozen);
    }
    doc.with_manifest(manifest)
        .map_err(|error| RenderError::InvalidSetting(error.to_string()))
}

fn without_frozen_cv_targets(owner: &mut Value, index: Option<usize>, frozen: &FrozenTracks) {
    if let Some(links) = owner.get_mut("cvLinks").and_then(Value::as_array_mut) {
        links.retain(|link| {
            let target = match link.get("targetTrack") {
                None => index,
                Some(value) if value.as_i64() == Some(-1) => index,
                Some(value) => value
                    .as_u64()
                    .and_then(|target| usize::try_from(target).ok()),
            };
            !target.is_some_and(|target| frozen.contains_key(&target))
        });
    }
}

fn frozen_audio(audio: FrozenAudio, rate: f64) -> Result<FrozenAudio, RenderError> {
    match &audio {
        FrozenAudio::Rendered(printed) if printed.sample_rate != rate => {
            return Err(RenderError::InvalidSampleRate);
        }
        FrozenAudio::File(source) if f64::from(source.sample_rate) != rate => {
            if rate.fract() != 0.0 {
                return Err(RenderError::InvalidSampleRate);
            }
            return source
                .resample(rate as u32)
                .map(|pcm| FrozenAudio::File(Arc::new(pcm)))
                .map_err(RenderError::FrozenAudio);
        }
        _ => {}
    }
    for (frame, samples) in audio.frames().iter().enumerate() {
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
    sample_rate: f64,
    tempo: &ClipTempo,
    location: &str,
    (active, id): (bool, WarpClipId),
    (loader, warps): (&mut AudioLoader<'_>, &mut Warps<'_>),
) -> Result<Clip, RenderError> {
    let reference = clip["sample"]
        .as_str()
        .filter(|sample| !sample.is_empty())
        .ok_or_else(|| {
            RenderError::InvalidSetting(format!("{location} has no sample reference"))
        })?;
    let key = std::path::Path::new(reference);
    let prepared = doc.resident_sample(key);
    let streamed = doc.streamed_sample(key);
    let path = if prepared.is_some() || streamed.is_some() {
        key.to_path_buf()
    } else {
        doc.resolve_sample(reference)
            .map_err(|source| RenderError::SampleReference {
                reference: reference.into(),
                source,
            })?
    };
    let warped = active && setting(clip, "warpEnabled", 0_i32)? != 0;
    let (audio, source) = loader.load(path.clone(), reference, prepared, streamed, !warped)?;
    let asking = WarpClip {
        id,
        location,
        path: &path,
        source: &source,
        has_streams: loader.has_streams(),
    };
    let mut cache = |request| warps.cache(&asking, request);
    let clip = match audio {
        AudioStorage::Memory(audio, channels) => Clip::prepare_with_warp(
            clip,
            audio,
            channels,
            sample_rate,
            tempo,
            active,
            &mut cache,
        ),
        AudioStorage::Disk(source, pages) => {
            let channels = source.channels;
            Clip::prepare_streamed(
                clip,
                (source, pages),
                channels,
                sample_rate,
                tempo,
                active,
                Some(&mut cache),
            )
        }
    }
    .map_err(|error| clip_error(location, error))?;
    if let Some((audio, pages)) = clip.warp_stream() {
        loader.stream_warp(audio, pages);
    }
    Ok(clip)
}

fn clip_error(location: &str, error: ClipError) -> RenderError {
    match error {
        ClipError::Invalid(message) => {
            RenderError::InvalidSetting(format!("{location}: {message}"))
        }
        ClipError::Storage(reason) => RenderError::WarpStorage {
            location: location.into(),
            reason,
        },
        ClipError::Unsupported(feature) => unsupported(location, feature),
    }
}

fn midi_sources(
    tracks: &[Value],
    prepared: &[TrackSource],
) -> Result<Vec<Vec<usize>>, RenderError> {
    tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            if !matches!(prepared[index], TrackSource::Instrument(_)) {
                return Ok(Vec::new());
            }
            let indices = if track["midiFromTracks"].is_null() {
                vec![setting(track, "midiFrom", -1_i32)?]
            } else {
                setting::<Vec<i32>>(track, "midiFromTracks", Vec::new())?
            };
            let mut sources: Vec<_> = indices
                .into_iter()
                .filter_map(|index| usize::try_from(index).ok())
                .filter(|index| *index < tracks.len())
                .collect();
            sources.sort_unstable();
            sources.dedup();

            // Nota's loader omits missing sources, but the native setter rejects the
            // whole list if it contains a self-link, a non-instrument or too many sends.
            if sources.len() > MAX_MIDI_SOURCES
                || sources
                    .iter()
                    .any(|&source| source == index || tracks[source]["type"].as_i64() != Some(1))
            {
                sources.clear();
            }
            sources.retain(|&source| matches!(prepared[source], TrackSource::Instrument(_)));
            Ok(sources)
        })
        .collect()
}

pub(crate) fn prepare_midi_clip_volume(
    track: &Value,
    tempo: &TempoMap,
    rate: f64,
) -> Result<Vec<ClipVolume>, RenderError> {
    let mut regions = Vec::new();
    for clip in list(track, "midiClips")? {
        if !setting(clip, "active", true)? {
            continue;
        }
        let points = list(clip, "volumeEnvelope")?;
        let length = setting(clip, "lengthBeats", 0.0)?;
        if length <= 0.0 || points.is_empty() {
            continue;
        }
        let points = points
            .iter()
            .map(|point| {
                Ok(Point {
                    beat: setting(point, "beat", 0.0)?,
                    value: setting(point, "value", 1.0)?,
                    curve: setting(point, "curve", 0.0)?,
                })
            })
            .collect::<Result<Vec<_>, RenderError>>()?;
        let curve = Automation::new(points)
            .map_err(|error| RenderError::InvalidSetting(format!("MIDI clip volume: {error}")))?;
        regions.push(ClipVolume::new(
            setting(clip, "startBeat", 0.0)?,
            length,
            tempo,
            rate,
            curve,
        ));
    }
    Ok(regions)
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
    sample_rate: f64,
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
