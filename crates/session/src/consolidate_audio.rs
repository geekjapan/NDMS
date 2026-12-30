// SPDX-License-Identifier: AGPL-3.0-only
// Range bounce and placement adapted from Nota ClipRangeOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use ndms_clip::{Clip, ClipError, ClipTempo, WarpCache, WarpRequest};
use ndms_instruments::{SamplerPlayback, SamplerProgram};
use ndms_media::{Audio, DiskAudio, WavReader};
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::clip_edit::{AudioGeometry, source_region};
use crate::edit::{Candidate, validate_span};
use crate::identity::{ClipIdentity, ClipPosition};
use crate::section_edit::{AudioPlacement, audio_placement};
use crate::{
    ClipId, ClipKind, DeviceKind, PreparedSampleTarget, ProjectSession, SampleInstrumentKind,
    SessionError, Stamp,
};

const EDGE: f64 = 1e-6;
const MAX_BOUNCE_FRAMES: usize = 16_000_000;
const MAX_SOURCE_FRAMES: usize = 32_000_000;
const MAX_MIX_FRAMES: usize = 64_000_000;
const MAX_SOURCE_CLIPS: usize = 4_096;
// Bound JSON growth across tracks, including a full adaptive clip clock.
const MAX_WARP_MARKERS: usize = 262_144 + 2;
const MAX_SAMPLER_WARP_MARKERS: usize = 64;

pub(crate) struct AudioConsolidation {
    tempo: TempoMap,
    clock: ClipTempo,
    start: f64,
    end: f64,
    rate: u32,
    budget: Budget,
}

struct Budget {
    bounce: usize,
    decode: usize,
    mix: usize,
    markers: usize,
}

impl Budget {
    fn spend(remaining: &mut usize, frames: usize) -> Result<(), SessionError> {
        *remaining = remaining
            .checked_sub(frames)
            .ok_or(SessionError::InvalidEdit(
                "audio consolidation exceeds its render budget",
            ))?;
        Ok(())
    }
}

struct Source<'a> {
    row: &'a Value,
    input: Input,
    placement: AudioPlacement,
}

impl AudioConsolidation {
    pub(crate) fn new(
        tempo: TempoMap,
        start: f64,
        end: f64,
        rate: u32,
    ) -> Result<Self, SessionError> {
        validate_span(start, end - start)?;
        if end - start <= 1e-9 || end > 100_000_000. || rate == 0 {
            return Err(SessionError::InvalidEdit(
                "invalid audio consolidation range or rate",
            ));
        }
        let clock = ClipTempo::prepare(&tempo).map_err(playback_error)?;
        Ok(Self {
            tempo,
            clock,
            start,
            end,
            rate,
            budget: Budget {
                bounce: MAX_BOUNCE_FRAMES,
                decode: MAX_SOURCE_FRAMES,
                mix: MAX_MIX_FRAMES,
                markers: MAX_WARP_MARKERS,
            },
        })
    }

    pub(crate) fn apply(
        &mut self,
        edit: &mut Candidate<'_>,
        track: usize,
    ) -> Result<(), SessionError> {
        edit.clip_track(track, ClipKind::Audio)?;
        let node = &edit.manifest["tracks"][track];
        let authored = match &node["audioClips"] {
            Value::Null => return Ok(()),
            Value::Array(clips) => clips,
            _ => return Err(SessionError::MalformedField("audioClips")),
        };
        if authored.len() > MAX_SOURCE_CLIPS {
            return Err(SessionError::InvalidEdit(
                "audio consolidation exceeds its clip limit",
            ));
        }
        let mut sources = Vec::new();
        let mut inputs = HashMap::<&str, Input>::new();
        let mut clips = Vec::with_capacity(authored.len() + 2);
        let mut identities = Vec::with_capacity(authored.len() + 2);
        let ids = edit.ids.0[track].clips(ClipKind::Audio);
        for (row, id) in authored.iter().zip(ids) {
            let start = number(row, "startBeat", 0.)?;
            let placement = if row["retainedTiming"].is_null() && start >= self.end - EDGE {
                None
            } else {
                let sample = reference(row)?;
                let input = match inputs.get(sample) {
                    Some(input) => input.clone(),
                    None => Input::open(&edit.document, sample)?,
                };
                let placement = audio_placement(row, &input.geometry(), &self.tempo, start, true)?;
                (placement.end() > self.start + EDGE && placement.start() < self.end - EDGE).then(
                    || {
                        inputs.entry(sample).or_insert_with(|| input.clone());
                        (input, placement)
                    },
                )
            };
            let Some((input, placement)) = placement else {
                clips.push(row.clone());
                identities.push(id.clone());
                continue;
            };
            validate_source(row)?;
            let left = if placement.start() < self.start - EDGE {
                placement.remainder(row, &self.tempo, placement.start(), self.start)?
            } else {
                None
            };
            let has_left = left.is_some();
            if let Some(left) = left {
                clips.push(left);
                identities.push(id.clone());
            }
            if placement.end() > self.end + EDGE
                && let Some(right) =
                    placement.remainder(row, &self.tempo, self.end, placement.end())?
            {
                identities.push(if has_left {
                    ClipIdentity::from_clip(&right)
                } else {
                    id.clone()
                });
                clips.push(right);
            }
            sources.push(Source {
                row,
                input,
                placement,
            });
        }
        if sources.is_empty() {
            return Ok(());
        }
        if node["frozenState"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
            || authored.iter().any(|clip| {
                clip["joinedEdges"].as_u64().unwrap_or(0) != 0
                    || clip["takeId"].as_i64().unwrap_or(0) != 0
            })
        {
            return Err(SessionError::InvalidEdit(
                "consolidation cannot modify frozen audio or take joins",
            ));
        }
        sources.sort_by(|left, right| left.placement.start().total_cmp(&right.placement.start()));
        let (asset, merged) = self.bounce(&sources)?;
        let document = edit.document.with_prepared_audio_asset(asset.clone())?;
        identities.push(ClipIdentity::from_clip(&merged));
        clips.push(merged);

        edit.prepared_samples.push(asset);
        edit.document = Cow::Owned(document);
        edit.manifest["tracks"][track]["audioClips"] = Value::Array(clips);
        *edit.ids.0[track].clips_mut(ClipKind::Audio) = identities;
        Ok(())
    }

    fn bounce(&mut self, sources: &[Source<'_>]) -> Result<(PreparedAudio, Value), SessionError> {
        let asset = self.render(sources, 2)?;
        let rate = f64::from(self.rate);
        let origin = self.clock.seconds_at(self.start) * rate;
        let frame_count = asset.audio().frames.len();
        let warp_mode = sources.iter().find_map(|source| {
            let row = source.row;
            (row["active"].as_bool() != Some(false)
                && row["warpEnabled"].as_i64().unwrap_or(0) != 0)
                .then(|| row["warpMode"].as_i64().unwrap_or(0))
        });
        let name = sources
            .iter()
            .find_map(|source| source.row["name"].as_str().filter(|name| !name.is_empty()));
        let mut merged = json!({
            "sample": asset.path(),
            "startBeat": self.start,
            "lengthFrames": frame_count,
            "active": true
        });
        if let Some(name) = name {
            merged["name"] = json!(name);
        }
        if let Some(mode) = warp_mode {
            Budget::spend(&mut self.budget.markers, 2)?;
            let mut markers = vec![json!({"src": 0., "beat": 0.})];
            for (beat, seconds) in self.clock.warp_anchors(self.start, self.end) {
                let frame = seconds * rate - origin;
                if frame > 0. && frame < frame_count as f64 {
                    Budget::spend(&mut self.budget.markers, 1)?;
                    markers.push(json!({"src": frame, "beat": beat - self.start}));
                }
            }
            markers.push(json!({"src": frame_count, "beat": self.end - self.start}));
            merged["warpEnabled"] = json!(1);
            merged["warpMode"] = json!(mode);
            merged["warpBeats"] = json!(self.end - self.start);
            merged["warpMarkers"] = json!(markers);
        }
        Ok((asset, merged))
    }

    fn render(
        &mut self,
        sources: &[Source<'_>],
        channels: u16,
    ) -> Result<PreparedAudio, SessionError> {
        let rate = f64::from(self.rate);
        let origin = self.clock.seconds_at(self.start) * rate;
        let duration = self.clock.seconds_at(self.end) * rate - origin;
        let frame_count = duration.round().max(1.) as usize;
        Budget::spend(&mut self.budget.bounce, frame_count)?;
        if !origin.is_finite() || !duration.is_finite() || origin + duration > (1_u64 << 53) as f64
        {
            return Err(SessionError::InvalidEdit(
                "invalid audio consolidation frame range",
            ));
        }
        let origin_frame = origin.round() as u64;
        let range = origin_frame..origin_frame + frame_count as u64;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(frame_count)
            .map_err(|_| ndms_media::MediaError::TooLarge)?;
        frames.resize(frame_count, [0.; 2]);
        for source in sources {
            if source.row["active"].as_bool() != Some(false) {
                self.mix(source, &mut frames, range.clone(), origin)?;
            }
        }
        Ok(PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: self.rate,
                frames,
            }),
            channels,
        )?)
    }

    fn mix(
        &mut self,
        source: &Source<'_>,
        output: &mut [[f32; 2]],
        range: Range<u64>,
        origin: f64,
    ) -> Result<(), SessionError> {
        Budget::spend(
            &mut self.budget.decode,
            source.input.geometry().frames as usize,
        )?;
        let (audio, channels) = source.input.read()?;
        let clip = Clip::prepare_with_warp(
            source.row,
            audio,
            channels,
            self.rate,
            &self.clock,
            true,
            &mut |request| {
                Budget::spend(&mut self.budget.decode, request.frames() as usize)
                    .map_err(|error| ClipError::Invalid(error.to_string()))?;
                Ok(None)
            },
        )
        .map_err(playback_error)?;
        let start = clip.start_frame().max(range.start);
        let end = clip.end_frame().min(range.end).max(start);
        Budget::spend(&mut self.budget.mix, (end - start) as usize)?;
        clip.mix_bounce(output, origin).map_err(playback_error)
    }
}

impl ProjectSession {
    /// Capture an exact arrangement clip and destination for an atomic sample assignment.
    pub fn prepare_clip_sample(
        &self,
        stamp: Stamp,
        clip: ClipId,
        target: PreparedSampleTarget,
    ) -> Result<impl FnOnce() -> Result<crate::EditPreview, SessionError> + use<>, SessionError>
    {
        self.check_stamp(stamp)?;
        let project_only = matches!(target, PreparedSampleTarget::RackSamplerPopup { .. });
        let position = self.audio_clip_position(clip, project_only)?;
        let document = Arc::clone(&self.current.document);
        let tempo = self.playback_tempo()?;
        let sampler = match &target {
            PreparedSampleTarget::Instrument {
                track,
                kind: SampleInstrumentKind::Sampler,
            } => self
                .device_id(*track, DeviceKind::Instrument, 0)
                .zip(self.track_index(*track)),
            _ => None,
        };
        // The sample is called after its clip, or its track (ArrangementView.LaneControl.cs:937-951).
        let track = &document.manifest()["tracks"][position.track];
        let row = if position.session {
            &track["sessionSlots"][position.index]["audio"]
        } else {
            &track["audioClips"][position.index]
        };
        let name = [&row["name"], &track["name"]]
            .into_iter()
            .filter_map(|name| name.as_str())
            .map(str::trim)
            .find(|name| !name.is_empty())
            .unwrap_or("Clip");
        let label = target.sample_label();
        let mut assignment = self
            .prepare_sample_assignment(stamp, target, 60, &label)?
            .with_pad_name(crate::PadName::Known(name.to_owned()));
        Ok(move || {
            let ClipMaterial {
                row,
                input,
                geometry,
                placement,
                warp,
                reversed,
            } = ClipMaterial::read(&document, position, &tempo, project_only)?;
            let manifest = document.manifest();
            let Some((device, index)) = sampler else {
                let region = sampler_source_region(
                    &row,
                    geometry,
                    warp.as_ref().map(WarpRequest::total_beats),
                )?;
                let asset = input.clip_sample(&[SampleRegion::Pcm(region)], reversed)?;
                return assignment.prepare(asset).map(|(preview, _)| preview);
            };
            let root = if warp.is_some() && !reversed && row["warpMode"] != 5 {
                sampler_clip_root(&document, index, &row)?
            } else {
                Some(60)
            };
            if let Some(root) = root
                && let Some(material) = sampler_material(&row, geometry, warp.as_ref())?
            {
                assignment.root = root;
                let asset = input.clip_sample(&material.regions, reversed)?;
                let program = material.program.map(|program| (device, program));
                return assignment
                    .prepare_with_sampler_program(asset, program)
                    .map(|(preview, _)| preview);
            }
            let mut bounce = AudioConsolidation::new(
                tempo,
                placement.start(),
                placement.end(),
                geometry.sample_rate,
            )?;
            let channels = match &input {
                Input::Resident(_, channels) => *channels,
                Input::Disk(audio) => audio.channels,
            };
            // A bounced warp already contains its final timing. Do not stretch it a second time.
            let instrument = &manifest["tracks"][index]["instrument"];
            let state = crate::device::read_native_state_with_limit(&document, instrument, 4096)?;
            let mut program =
                ndms_instruments::sampler_editor_program(&instrument["sampler"], state.as_deref())?;
            program.playback = SamplerPlayback::Repitch;
            program.set_cuts(Vec::new());
            program.set_warp_markers(Vec::new());
            program.source_bpm = 0.;
            let asset = bounce.render(
                &[Source {
                    row: &row,
                    input,
                    placement,
                }],
                channels,
            )?;
            assignment
                .prepare_with_sampler_program(asset, Some((device, program)))
                .map(|(preview, _)| preview)
        })
    }

    /// The raw audio of a clip in the song, for anything that takes a dropped sample file
    /// (ClipAudioExport.cs:27).
    pub fn prepare_clip_audio(
        &self,
        stamp: Stamp,
        clip: ClipId,
    ) -> Result<impl FnOnce() -> Result<PreparedAudio, SessionError> + use<>, SessionError> {
        self.check_stamp(stamp)?;
        let position = self.audio_clip_position(clip, false)?;
        let document = Arc::clone(&self.current.document);
        let tempo = self.playback_tempo()?;
        Ok(move || {
            let clip = ClipMaterial::read(&document, position, &tempo, false)?;
            let beats = clip.warp.as_ref().map(WarpRequest::total_beats);
            let region = sampler_source_region(&clip.row, clip.geometry, beats)?;
            (clip.input).clip_sample(&[SampleRegion::Pcm(region)], clip.reversed)
        })
    }

    fn audio_clip_position(
        &self,
        clip: ClipId,
        or_slot: bool,
    ) -> Result<ClipPosition, SessionError> {
        self.current
            .ids
            .clip_position(clip)
            .or_else(|| {
                if !or_slot {
                    return None;
                }
                let manifest = self.document().manifest();
                self.current
                    .ids
                    .0
                    .iter()
                    .enumerate()
                    .find_map(|(track, ids)| {
                        let index = ids.slots.iter().position(|row| row.id == clip)?;
                        let row = &manifest["tracks"][track]["sessionSlots"][index];
                        let scene = usize::try_from(row["scene"].as_u64().unwrap_or(0)).ok()?;
                        let (position, identity) =
                            self.current.ids.session_clip(manifest, ids.id, scene)?;
                        (identity.id == clip).then_some(position)
                    })
            })
            .filter(|position| position.kind == ClipKind::Audio)
            .ok_or(SessionError::UnknownClip(clip))
    }
}

/// One audio clip without its mix shaping, read for use as a sample.
struct ClipMaterial {
    row: Value,
    input: Input,
    geometry: AudioGeometry,
    placement: AudioPlacement,
    warp: Option<WarpRequest>,
    reversed: bool,
}

impl ClipMaterial {
    fn read(
        document: &ProjectDocument,
        position: ClipPosition,
        tempo: &TempoMap,
        project_only: bool,
    ) -> Result<Self, SessionError> {
        let track = &document.manifest()["tracks"][position.track];
        let mut row = if position.session {
            track["sessionSlots"][position.index]["audio"].clone()
        } else {
            track["audioClips"][position.index].clone()
        };
        validate_source(&row)?;
        // ClipAudioExport takes the source material without clip-level mix shaping.
        if let Some(fields) = row.as_object_mut() {
            for field in [
                "gain",
                "adsr",
                "volumeEnvelope",
                "panEnvelope",
                "joinedEdges",
            ] {
                fields.remove(field);
            }
        }
        row["active"] = json!(true);
        let sample = reference(&row)?;
        let input = if project_only {
            if let Some(asset) = document.prepared_audio(Path::new(sample)) {
                Input::Resident(Arc::clone(asset.audio()), asset.channels())
            } else {
                let file = File::open(document.resolve_bundle_file(sample)?)?;
                Input::Disk(Arc::new(DiskAudio::new(WavReader::open(file)?)))
            }
        } else {
            Input::open(document, sample)?
        };
        let geometry = input.geometry();
        let start = number(&row, "startBeat", 0.)?;
        let placement = audio_placement(&row, &geometry, tempo, start, true)?;
        let clock = ClipTempo::prepare(tempo).map_err(playback_error)?;
        let warp = input.validate_sample_timing(&row, &clock)?;
        let reversed = row["reversed"] == true;
        Ok(Self {
            row,
            input,
            geometry,
            placement,
            warp,
            reversed,
        })
    }
}

fn sampler_clip_root(
    document: &ProjectDocument,
    index: usize,
    row: &Value,
) -> Result<Option<u8>, SessionError> {
    let pitch = number(row, "pitchSemitones", 0.)?;
    if pitch == 0. {
        return Ok(Some(60));
    }
    if pitch.fract() != 0. || !(-48.0..=48.0).contains(&pitch) {
        return Ok(None);
    }
    let instrument = &document.manifest()["tracks"][index]["instrument"];
    let state = crate::device::read_native_state_with_limit(document, instrument, 4096)?;
    let controls = ndms_instruments::sampler_controls(&instrument["sampler"], state.as_deref())?;
    let pitch_track = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 1)
        .and_then(|registration| {
            registration
                .parameters
                .iter()
                .position(|param| param.id == "pitchtrack")
        })
        .expect("Sampler registers pitch tracking");
    // Root assignment shifts a C4 trigger without replacing the device's pitch controls.
    Ok((controls[pitch_track] == 1.).then_some((60. - pitch) as u8))
}

// ClipAudioExport applies a proportional crop only when warp is active.
fn sampler_source_region(
    row: &Value,
    geometry: AudioGeometry,
    beats: Option<f64>,
) -> Result<Range<usize>, SessionError> {
    let (offset, frames) = source_region(row, geometry.frames)?;
    let (mut start, mut end) = (0., 1.);
    if let Some(beats) = beats {
        start = (number(row, "warpPlayStart", 0.)? / beats).clamp(0., 1.);
        let stop = number(row, "warpPlayEnd", 0.)?;
        if stop > 0. {
            end = (stop / beats).clamp(start, 1.);
        }
    }
    let frame =
        |fraction: f64| offset as usize + (frames as f64 * fraction).round_ties_even() as usize;
    let region = frame(start)..frame(end);
    if region.is_empty() {
        return Err(SessionError::InvalidEdit("invalid sampler source length"));
    }
    Ok(region)
}

enum SampleRegion {
    Pcm(Range<usize>),
    Silence(usize),
}

struct SamplerMaterial {
    regions: Vec<SampleRegion>,
    program: Option<SamplerProgram>,
}

// ClipAudioExport.cs and SamplerSliceProgram.FromClipWarp at Nota ea4778c2.
fn sampler_material(
    row: &Value,
    geometry: AudioGeometry,
    warp: Option<&WarpRequest>,
) -> Result<Option<SamplerMaterial>, SessionError> {
    let sync = warp.is_some() && row["reversed"] != true && row["warpMode"] != 5;
    let mode = match row["warpMode"].as_i64() {
        Some(0) => 2, // Beats
        Some(1) => 3, // Tones
        Some(2) => 4, // Texture
        Some(3) => 0, // Complex
        Some(4) => 1, // Complex Pro
        _ => 2,
    };
    if sync && (!row["loop"].is_null() || !row["warpSourceWindow"].is_null()) {
        return sampler_window_material(row, geometry, mode);
    }
    let region = sampler_source_region(row, geometry, warp.map(WarpRequest::total_beats))?;
    let program = if let Some(warp) = warp.filter(|_| row["reversed"] != true) {
        let mut program = SamplerProgram::default();
        if sync {
            program.playback = SamplerPlayback::Sync;
            program.warp_mode = mode;
            if row["warpMarkers"].as_array().is_some_and(|m| m.len() >= 2) {
                program
                    .set_warp_markers(bounded_sampler_warp(warp.sampler_markers(region.clone())));
            }
        }
        let span = number(row, "warpPlayEnd", 0.)? - number(row, "warpPlayStart", 0.)?;
        let beats = program.warp_markers().last().map_or_else(
            || if span > 0. { span } else { warp.total_beats() },
            |last| last[1],
        );
        let duration = region.len() as f64 / f64::from(geometry.sample_rate);
        program.source_bpm = (beats * 60. / duration).clamp(20., 400.);
        Some(program)
    } else {
        None
    };
    Ok(Some(SamplerMaterial {
        regions: vec![SampleRegion::Pcm(region)],
        program,
    }))
}

// A split remembers its source window. Loop occurrences also need explicit PCM boundaries.
fn sampler_window_material(
    row: &Value,
    geometry: AudioGeometry,
    mode: usize,
) -> Result<Option<SamplerMaterial>, SessionError> {
    let (offset, frames) = source_region(row, geometry.frames)?;
    let anchors = ndms_clip::warp_window_markers(
        row,
        offset..offset + frames as f64,
        geometry.frames as usize,
    )
    .map_err(playback_error)?;
    let start = anchors[0][1];
    let end = anchors[anchors.len() - 1][1];
    let Some(windows) = sampler_warp_windows(&row["loop"], start..end)? else {
        return Ok(None);
    };
    let looped = !row["loop"].is_null();
    let mut regions = Vec::with_capacity(windows.len());
    let mut markers = vec![[0., 0.]];
    let mut frames = 0;
    for SamplerWindow { window, beat_start } in windows {
        let beat_end = beat_start + (window.end - window.start);
        if window.start >= end {
            // A gap has no source rate. Give it the Sampler's default 120 BPM
            // and anchor both sides so Sync follows the destination tempo.
            let silence = ((window.end - window.start) * f64::from(geometry.sample_rate) / 2.)
                .round_ties_even() as usize;
            if silence == 0
                || silence > MAX_BOUNCE_FRAMES - frames
                || markers.len() >= MAX_SAMPLER_WARP_MARKERS
                || markers[markers.len() - 1][1] >= beat_end
            {
                return Ok(None);
            }
            frames += silence;
            markers.push([frames as f64, beat_end]);
            regions.push(SampleRegion::Silence(silence));
            continue;
        }
        let first = sampler_warp_frame(&anchors, window.start).round_ties_even();
        let last = sampler_warp_frame(&anchors, window.end).round_ties_even();
        let region = first as usize..last as usize;
        if region.is_empty() || region.len() > MAX_BOUNCE_FRAMES - frames {
            return Ok(None);
        }
        let end_frame = (frames + region.len()) as f64;
        let from = anchors.partition_point(|anchor| anchor[1] <= window.start);
        let to = anchors.partition_point(|anchor| anchor[1] < window.end);
        for &[frame, beat] in &anchors[from..to] {
            let frame = frames as f64 + (frame.round_ties_even() - first);
            let beat = beat_start + (beat - window.start);
            let [previous_frame, previous_beat] = markers[markers.len() - 1];
            if previous_frame < frame && frame < end_frame && previous_beat < beat {
                markers.push([frame, beat]);
                if looped && markers.len() == MAX_SAMPLER_WARP_MARKERS {
                    return Ok(None);
                }
            }
        }
        if markers[markers.len() - 1][1] >= beat_end
            || looped && markers.len() == MAX_SAMPLER_WARP_MARKERS
        {
            return Ok(None);
        }
        markers.push([end_frame, beat_end]);
        frames += region.len();
        regions.push(SampleRegion::Pcm(region));
    }

    let beats = markers[markers.len() - 1][1];
    let mut program = SamplerProgram::default();
    program.playback = SamplerPlayback::Sync;
    program.warp_mode = mode;
    program.source_bpm =
        (beats * 60. * f64::from(geometry.sample_rate) / frames as f64).clamp(20., 400.);
    program.set_warp_markers(bounded_sampler_warp(markers));
    Ok(Some(SamplerMaterial {
        regions,
        program: Some(program),
    }))
}

fn sampler_warp_frame(anchors: &[[f64; 2]], beat: f64) -> f64 {
    let next = anchors.partition_point(|anchor| anchor[1] < beat);
    let [high_frame, high_beat] = anchors[next];
    if next == 0 || beat == high_beat {
        return high_frame;
    }
    let [low_frame, low_beat] = anchors[next - 1];
    low_frame + (high_frame - low_frame) * ((beat - low_beat) / (high_beat - low_beat))
}

struct SamplerWindow {
    window: Range<f64>,
    beat_start: f64,
}

// Loop coordinates are local to the warped play window. Each occurrence
// contributes its own piece of PCM so the Sync clock can stay monotonic.
fn sampler_warp_windows(
    loop_: &Value,
    play: Range<f64>,
) -> Result<Option<Vec<SamplerWindow>>, SessionError> {
    if loop_.is_null() {
        return Ok(Some(vec![SamplerWindow {
            window: play,
            beat_start: 0.,
        }]));
    }
    if !loop_.is_object() {
        return Ok(None);
    }
    let begin = number(loop_, "begin", 0.)?;
    let end = number(loop_, "end", 0.)?;
    let duration = number(loop_, "duration", 0.)?;
    if begin < 0. || end <= begin || duration <= 0. {
        return Ok(None);
    }
    let period = end - begin;
    let offset = number(loop_, "offset", 0.)?.rem_euclid(period);
    let mut phase = if offset < period {
        begin + offset
    } else {
        begin
    };
    let mut windows = Vec::new();
    let mut elapsed = 0.;
    let span = play.end - play.start;
    while elapsed < duration {
        let boundary = if phase < span { end.min(span) } else { end };
        let length = (boundary - phase).min(duration - elapsed);
        let start = if phase == span {
            play.end
        } else {
            play.start + phase
        };
        let window = if phase < span {
            start..(start + length).min(play.end)
        } else {
            start..start + length
        };
        if window.is_empty() || windows.len() == MAX_SAMPLER_WARP_MARKERS - 1 {
            return Ok(None);
        }
        windows.push(SamplerWindow {
            window,
            beat_start: elapsed,
        });
        elapsed += length;
        phase = if boundary < end { boundary } else { begin };
    }
    Ok(Some(windows))
}

fn bounded_sampler_warp(markers: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    if markers.len() <= MAX_SAMPLER_WARP_MARKERS {
        return markers;
    }
    let mut selected = vec![0, markers.len() - 1];
    while selected.len() < MAX_SAMPLER_WARP_MARKERS {
        let (segment, index, error) = selected
            .array_windows()
            .enumerate()
            .flat_map(|(segment, &[left, right])| {
                let [from, start] = markers[left];
                let [to, end] = markers[right];
                markers[left + 1..right]
                    .iter()
                    .enumerate()
                    .map(move |(offset, &[frame, beat])| {
                        let interpolated = from + (to - from) * ((beat - start) / (end - start));
                        (segment, left + 1 + offset, (frame - interpolated).abs())
                    })
            })
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .unwrap();
        // Half a frame cannot be represented by the Sampler's integer markers.
        if error <= 0.5 {
            break;
        }
        selected.insert(segment + 1, index);
    }
    selected.into_iter().map(|index| markers[index]).collect()
}

fn reference(row: &Value) -> Result<&str, SessionError> {
    row["sample"]
        .as_str()
        .filter(|sample| !sample.is_empty())
        .ok_or(SessionError::MalformedField("sample"))
}

#[derive(Clone)]
enum Input {
    Resident(Arc<Audio>, u16),
    Disk(Arc<DiskAudio>),
}

impl Input {
    fn open(document: &ProjectDocument, sample: &str) -> Result<Self, SessionError> {
        let path = Path::new(sample);
        if let Some((audio, channels)) = document.resident_sample(path) {
            return Ok(Self::Resident(Arc::clone(audio), channels));
        }
        if let Some(audio) = document.streamed_sample(path) {
            return Ok(Self::Disk(Arc::clone(audio)));
        }
        let reader = WavReader::open(File::open(document.resolve_sample(sample)?)?)?;
        Ok(Self::Disk(Arc::new(DiskAudio::new(reader))))
    }

    fn geometry(&self) -> AudioGeometry {
        match self {
            Self::Resident(audio, _) => AudioGeometry {
                frames: audio.frames.len() as u64,
                sample_rate: audio.sample_rate,
            },
            Self::Disk(audio) => AudioGeometry {
                frames: audio.frames as u64,
                sample_rate: audio.sample_rate,
            },
        }
    }

    fn validate_sample_timing(
        &self,
        row: &Value,
        clock: &ClipTempo,
    ) -> Result<Option<WarpRequest>, SessionError> {
        let warped = row["warpEnabled"]
            .as_i64()
            .is_some_and(|enabled| enabled != 0);
        if warped
            && row["warpMarkers"]
                .as_array()
                .is_some_and(|m| m.len() > MAX_WARP_MARKERS)
        {
            return Err(SessionError::InvalidEdit(
                "sampler import exceeds its warp marker limit",
            ));
        }
        if !warped && let Self::Disk(audio) = self {
            Clip::validate_streamed_loop(row, Arc::clone(audio), audio.sample_rate, clock, true)
                .map_err(playback_error)?;
            return Ok(None);
        }
        let mut warp = None;
        let mut defer = |request: WarpRequest| {
            request.validate_stretch_pitch()?;
            warp = Some(request);
            Ok(Some(WarpCache::new(None, None)))
        };
        let rate = self.geometry().sample_rate;
        match self {
            Self::Resident(audio, channels) => Clip::prepare_with_warp(
                row,
                Arc::clone(audio),
                *channels,
                rate,
                clock,
                true,
                &mut defer,
            ),
            Self::Disk(audio) => Clip::prepare_streamed(
                row,
                (Arc::clone(audio), None),
                audio.channels,
                rate,
                clock,
                true,
                Some(&mut defer),
            ),
        }
        .map_err(playback_error)?;
        if warped && warp.is_none() {
            return Err(SessionError::InvalidEdit(
                "sample export requires an active warp",
            ));
        }
        Ok(warp)
    }

    fn read(&self) -> Result<(Arc<Audio>, u16), SessionError> {
        let disk = match self {
            Self::Resident(audio, channels) => return Ok((Arc::clone(audio), *channels)),
            Self::Disk(disk) => disk,
        };
        let (audio, channels) = self.read_regions(&[SampleRegion::Pcm(0..disk.frames)])?;
        Ok((Arc::new(audio), channels))
    }

    fn clip_sample(
        &self,
        regions: &[SampleRegion],
        reversed: bool,
    ) -> Result<PreparedAudio, SessionError> {
        let (mut audio, channels) = self.read_regions(regions)?;
        if reversed {
            audio.frames.reverse();
        }
        Ok(PreparedAudio::stage(Arc::new(audio), channels)?)
    }

    fn read_regions(&self, regions: &[SampleRegion]) -> Result<(Audio, u16), SessionError> {
        let length = regions
            .iter()
            .map(|part| match part {
                SampleRegion::Pcm(range) => range.len(),
                SampleRegion::Silence(len) => *len,
            })
            .sum();
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(length)
            .map_err(|_| ndms_media::MediaError::TooLarge)?;
        for part in regions {
            match (part, self) {
                (SampleRegion::Silence(length), _) => frames.resize(frames.len() + length, [0.; 2]),
                (SampleRegion::Pcm(region), Self::Resident(audio, _)) => {
                    frames.extend_from_slice(&audio.frames[region.clone()]);
                }
                (SampleRegion::Pcm(region), Self::Disk(disk)) => {
                    let base = frames.len();
                    frames.resize(base + region.len(), [0.; 2]);
                    if disk.read_frames(region.start, &mut frames[base..])? != region.len() {
                        return Err(ndms_media::MediaError::FrameCountMismatch.into());
                    }
                }
            }
        }
        let channels = match self {
            Self::Resident(_, channels) => *channels,
            Self::Disk(disk) => disk.channels,
        };
        let sample_rate = self.geometry().sample_rate;
        Ok((
            Audio {
                sample_rate,
                frames,
            },
            channels,
        ))
    }
}

fn validate_source(row: &Value) -> Result<(), SessionError> {
    let fields = row
        .as_object()
        .ok_or(SessionError::MalformedField("audio clip"))?;
    if fields.iter().any(|(key, value)| {
        !value.is_null()
            && !matches!(
                key.as_str(),
                "active"
                    | "sample"
                    | "source"
                    | "name"
                    | "startBeat"
                    | "lengthFrames"
                    | "sourceOffsetFrames"
                    | "gain"
                    | "pitchSemitones"
                    | "reversed"
                    | "loop"
                    | "loopTiming"
                    | "retainedTiming"
                    | "warpEnabled"
                    | "warpMode"
                    | "warpBeats"
                    | "warpPlayStart"
                    | "warpPlayEnd"
                    | "warpSourceWindow"
                    | "warpMarkers"
                    | "warpMarkedRegion"
                    | "takeId"
                    | "joinedEdges"
                    | "volumeEnvelope"
                    | "panEnvelope"
                    | "adsr"
            )
    }) {
        return Err(SessionError::InvalidEdit(
            "audio consolidation would lose unsupported clip metadata",
        ));
    }
    if !row["active"].is_null() && !row["active"].is_boolean() {
        return Err(SessionError::MalformedField("active"));
    }
    if !row["name"].is_null() && !row["name"].is_string() {
        return Err(SessionError::MalformedField("name"));
    }
    Ok(())
}

fn number(row: &Value, field: &'static str, default: f64) -> Result<f64, SessionError> {
    if row[field].is_null() {
        return Ok(default);
    }
    row[field]
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or(SessionError::MalformedField(field))
}

fn playback_error(error: ClipError) -> SessionError {
    match error {
        ClipError::Unsupported(_) => {
            SessionError::InvalidEdit("audio clip playback is unsupported")
        }
        ClipError::Storage(_) => {
            SessionError::InvalidEdit("not enough memory for the warped audio clip")
        }
        ClipError::Invalid(_) => SessionError::InvalidEdit("invalid audio clip playback settings"),
    }
}
