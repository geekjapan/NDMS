// SPDX-License-Identifier: AGPL-3.0-only
// Frozen audio wire layout and tempo placement adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, io::Read, sync::Arc};

use crate::RenderError;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::Value;

const FTM1: u32 = u32::from_ne_bytes(*b"FTM1");
const FTM2: u32 = u32::from_ne_bytes(*b"FTM2");
const FTM3: u32 = u32::from_ne_bytes(*b"FTM3");
const FRT1: u32 = u32::from_ne_bytes(*b"FRT1");
const POINT_BYTES: usize = size_of::<[f64; 4]>();
const TEMPO_MIN_GAP: f64 = 1e-6;
const HEADER_BYTES: usize = 16;
const FRAME_BYTES: usize = size_of::<[f32; 2]>();
pub const MAX_FRAMES: usize = (i32::MAX as usize - HEADER_BYTES) / FRAME_BYTES;

/// A validated pre-fader capture for one original project track.
#[derive(Clone, PartialEq)]
pub struct FrozenState(Arc<Vec<u8>>);

impl std::fmt::Debug for FrozenState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrozenState")
            .field("bytes", &self.0.len())
            .finish()
    }
}

impl FrozenState {
    pub fn capture(manifest: &Value, audio: Audio, latency: usize) -> Result<Self, RenderError> {
        let invalid = || RenderError::InvalidSetting("invalid frozen track capture".into());
        let rate = valid_rate(f64::from(audio.sample_rate)).ok_or_else(invalid)?;
        if audio.frames.is_empty()
            || audio.frames.len() > MAX_FRAMES
            || audio.frames.iter().flatten().any(|s| !s.is_finite())
            || latency > i32::MAX as usize
        {
            return Err(invalid());
        }
        let bpm = TempoMap::from_manifest(manifest)?.bpm_at(0.0);
        let frozen = Frozen {
            audio: Arc::new(Audio {
                sample_rate: rate,
                frames: audio.frames,
            }),
            samples_per_beat: rate * 60.0 / bpm,
            mapping: capture_profile(manifest, rate, 0.0)
                .ok_or_else(invalid)?
                .map(Arc::new),
            routing: Some(Routing::new(latency, rate)),
        };
        if frozen
            .size()
            .is_none_or(|bytes| bytes as usize > ndms_project::MAX_STATE_BYTES)
        {
            return Err(RenderError::InvalidSetting(
                "frozen audio exceeds the project state limit".into(),
            ));
        }
        Ok(Self(Arc::new(frozen.encoded().ok_or_else(invalid)?)))
    }

    /// Keep the first playback clock across subsequent tempo edits.
    pub fn retain_clock(
        doc: &ProjectDocument,
        index: usize,
        reference: &str,
        bpm: f64,
        source: Option<&Mapping>,
    ) -> Result<Option<Self>, RenderError> {
        Frozen::read_state(doc, index, reference, |bytes| {
            // Older prints without a rate stored only samples per beat.
            let rate = Blob(bytes).f64()?.abs() * bpm / 60.;
            let mut frozen = Frozen::decode_project(bytes, rate)?;
            if frozen
                .mapping
                .as_ref()
                .is_some_and(|m| m.playback.is_some())
            {
                return Some(None);
            }
            if !(1.0..=999.0).contains(&bpm) {
                return None;
            }
            frozen.mapping = Some(frozen.retained_mapping(bpm, source));
            Some(Some(Self(Arc::new(frozen.encoded()?))))
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

pub struct Frozen {
    pub audio: Arc<Audio<f64>>,
    pub samples_per_beat: f64,
    pub mapping: Option<Arc<Mapping>>,
    pub routing: Option<Routing>,
}

#[derive(Clone)]
pub struct Mapping {
    rate: f64,
    start: f64,
    capture: Vec<Point>,
    playback: Option<Playback>,
}

#[derive(Clone)]
struct Playback {
    bpm: f64,
    points: Vec<Point>,
}

pub struct Routing {
    latency: i32,
    rate: f64,
}

#[derive(Clone, Copy)]
struct Point {
    beat: f64,
    bpm: f64,
    incoming: f64,
    curve: f64,
}

impl Frozen {
    /// Read the checked, portable frozen state for an arrangement track.
    pub fn read_track(doc: &ProjectDocument, index: usize, rate: f64) -> Result<Self, RenderError> {
        let reference = doc.manifest()["tracks"][index]["frozenState"]
            .as_str()
            .unwrap_or_default();
        Self::read_state(doc, index, reference, |bytes| {
            Self::decode_project(bytes, rate)
        })
    }

    fn read_state<T>(
        doc: &ProjectDocument,
        index: usize,
        reference: &str,
        parse: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<T, RenderError> {
        let invalid = |detail: &str| {
            RenderError::InvalidSetting(format!("Track {}.frozenState: {detail}", index + 1))
        };
        if !reference.replace('\\', "/").starts_with("plugin-states/") {
            return Err(invalid("expected a plugin-states/ bundle reference"));
        }
        let decode = |bytes: &[u8]| {
            parse(bytes).ok_or_else(|| invalid("unsupported or corrupt frozen audio"))
        };
        if let Some(bytes) = doc.staged_plugin_bytes(reference) {
            return decode(bytes);
        }
        let path = doc
            .resolve_bundle_file(reference)
            .map_err(|error| invalid(&format!("{reference:?}: {error}")))?;
        let mut bytes = Vec::new();
        let file = File::open(path).map_err(|error| invalid(&format!("{reference:?}: {error}")))?;
        let max = i32::MAX as u64;
        let len = file
            .metadata()
            .map_err(|error| invalid(&format!("{reference:?}: {error}")))?
            .len();
        if len > max {
            return Err(invalid("frozen audio exceeds the wire size limit"));
        }
        file.take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| invalid(&format!("{reference:?}: {error}")))?;
        if bytes.len() as u64 > max {
            return Err(invalid("frozen audio exceeds the wire size limit"));
        }
        decode(&bytes)
    }

    /// Materialize the frozen track at its current playback tempo as a plain WAV source.
    pub fn flattened_audio(&self, tempo: &TempoMap, rate: u32) -> Result<Arc<Audio>, RenderError> {
        if self.routing_latency(f64::from(rate)) != 0 {
            return Err(RenderError::InvalidSetting(
                "flattening a capture with plug-in or routing latency is unavailable".into(),
            ));
        }
        let audio =
            self.for_playback_limited(tempo, f64::from(rate), PreparedAudio::MAX_VERIFIED_FRAMES)?;
        Ok(Arc::new(Audio {
            sample_rate: rate,
            frames: Arc::unwrap_or_clone(audio).frames,
        }))
    }
    pub fn routing_latency(&self, rate: f64) -> usize {
        self.routing
            .as_ref()
            .map_or(0, |routing| routing.at_rate(rate))
    }

    pub fn retained_mapping(&self, bpm: f64, source: Option<&Mapping>) -> Arc<Mapping> {
        if let Some(mapping) = &self.mapping
            && mapping.playback.is_some()
        {
            return Arc::clone(mapping);
        }
        let mut timing = self.mapping.as_deref().cloned().unwrap_or(Mapping {
            rate: self.audio.sample_rate,
            start: 0.0,
            capture: Vec::new(),
            playback: None,
        });
        timing.playback = Some(Playback {
            bpm,
            points: source.map_or_else(Vec::new, |source| source.capture.clone()),
        });
        Arc::new(timing)
    }

    pub fn size(&self) -> Option<i32> {
        let mut count = HEADER_BYTES + self.audio.frames.len() * FRAME_BYTES;
        if let Some(mapping) = &self.mapping {
            count += 24 + mapping.capture.len() * POINT_BYTES;
            if let Some(playback) = &mapping.playback {
                count += 12 + playback.points.len() * POINT_BYTES;
            }
        }
        if self.routing.is_some() {
            count += 16;
        }
        i32::try_from(count).ok()
    }

    pub fn encoded(&self) -> Option<Vec<u8>> {
        let size = self.size()? as usize;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).ok()?;
        let sign = if self.mapping.is_some() { -1.0 } else { 1.0 };
        bytes.extend_from_slice(&(self.samples_per_beat * sign).to_ne_bytes());
        bytes.extend_from_slice(&(self.audio.frames.len() as i64).to_ne_bytes());
        if let Some(mapping) = &self.mapping {
            let magic = if mapping.playback.is_some() {
                FTM3
            } else {
                FTM2
            };
            bytes.extend_from_slice(&magic.to_ne_bytes());
            bytes.extend_from_slice(&(mapping.capture.len() as u32).to_ne_bytes());
            bytes.extend_from_slice(&mapping.rate.to_ne_bytes());
            bytes.extend_from_slice(&mapping.start.to_ne_bytes());
            write_points(&mut bytes, &mapping.capture);
            if let Some(playback) = &mapping.playback {
                bytes.extend_from_slice(&(playback.points.len() as u32).to_ne_bytes());
                bytes.extend_from_slice(&playback.bpm.to_ne_bytes());
                write_points(&mut bytes, &playback.points);
            }
        }
        for sample in self.audio.frames.as_flattened() {
            bytes.extend_from_slice(&sample.to_ne_bytes());
        }
        if let Some(routing) = &self.routing {
            bytes.extend_from_slice(&FRT1.to_ne_bytes());
            bytes.extend_from_slice(&routing.latency.to_ne_bytes());
            bytes.extend_from_slice(&routing.rate.to_ne_bytes());
        }
        Some(bytes)
    }

    pub fn decode(bytes: &[u8], fallback_rate: f64) -> Option<Self> {
        Self::decode_with_footer(bytes, fallback_rate, false)
    }

    pub(crate) fn decode_project(bytes: &[u8], fallback_rate: f64) -> Option<Self> {
        Self::decode_with_footer(bytes, fallback_rate, true)
    }

    fn decode_with_footer(bytes: &[u8], fallback_rate: f64, exact: bool) -> Option<Self> {
        let mut read = Blob(bytes);
        let spb = read.f64()?;
        let frame_count = usize::try_from(i64::from_ne_bytes(read.bytes()?)).ok()?;
        if !spb.is_finite() || spb == 0.0 || !(1..=MAX_FRAMES).contains(&frame_count) {
            return None;
        }
        let mapping = if spb < 0.0 {
            Some(Arc::new(Mapping::decode(&mut read)?))
        } else {
            None
        };
        let (pcm, footer) = read.0.split_at_checked(frame_count * FRAME_BYTES)?;
        let routing = Routing::decode(footer)?;
        if exact && !footer.is_empty() && (routing.is_none() || footer.len() != 16) {
            return None;
        }
        let rate = mapping
            .as_ref()
            .map(|timing| timing.rate)
            .or_else(|| routing.as_ref().map(|routing| routing.rate))
            .unwrap_or(fallback_rate);
        let sample_rate = valid_rate(rate)?;
        let mut frames = Vec::new();
        frames.try_reserve_exact(frame_count).ok()?;
        for bytes in pcm.chunks_exact(FRAME_BYTES) {
            let l = f32::from_ne_bytes(bytes[..4].try_into().ok()?);
            let r = f32::from_ne_bytes(bytes[4..].try_into().ok()?);
            if !l.is_finite() || !r.is_finite() {
                return None;
            }
            frames.push([l, r]);
        }
        Some(Self {
            audio: Arc::new(Audio {
                sample_rate,
                frames,
            }),
            samples_per_beat: spb.abs(),
            mapping,
            routing,
        })
    }

    pub fn for_playback(
        &self,
        tempo: &TempoMap,
        rate: f64,
    ) -> Result<Arc<Audio<f64>>, RenderError> {
        self.for_playback_limited(tempo, rate, MAX_FRAMES)
    }

    fn for_playback_limited(
        &self,
        tempo: &TempoMap,
        rate: f64,
        max_frames: usize,
    ) -> Result<Arc<Audio<f64>>, RenderError> {
        if valid_rate(rate).is_none() {
            return Err(RenderError::InvalidSampleRate);
        }
        let timing = self.mapping.as_ref();
        let start = timing.map_or(0.0, |m| m.start);
        let capture_rate = timing.map_or(self.audio.sample_rate, |m| m.rate);
        let source_clock = compile(timing.map_or(&[], |m| m.capture.as_slice()))?;
        let retained_clock = timing
            .and_then(|timing| timing.playback.as_ref())
            .map(|playback| {
                compile(&playback.points)?.map_or_else(|| TempoMap::constant(playback.bpm), Ok)
            })
            .transpose()?;
        // Nota reads every clock from the playback table (Transport.h 90-91).
        let playback_clock = &retained_clock.unwrap_or_else(|| {
            let mut clock = tempo.clone();
            clock.prepare_playback();
            clock
        });
        if source_clock.is_none()
            && start == 0.0
            && self.audio.frames.len() <= max_frames
            && !playback_clock.has_tempo_lane()
            && self.audio.sample_rate == rate
            && (self.samples_per_beat * playback_clock.bpm_at(0.0) / 60.0 - rate).abs() < 1e-8
        {
            return Ok(Arc::clone(&self.audio));
        }
        let frames = self.audio.frames.len() as f64;
        let origin = source_clock
            .as_ref()
            .map_or(0.0, |clock| clock.playback_sample_at(start, 1.0));
        let end_beat = source_clock.as_ref().map_or_else(
            || start + frames / self.samples_per_beat,
            |clock| clock.playback_beat_at_sample(origin + frames / capture_rate, 1.0),
        );
        let length = (playback_clock.playback_sample_at(end_beat, 1.0) * rate).ceil();
        let output = map_frames(&self.audio.frames, length, max_frames, |frame| {
            let beat = playback_clock.playback_beat_at_sample(frame as f64, rate);
            source_clock.as_ref().map_or_else(
                || (beat - start) * self.samples_per_beat,
                |clock| (clock.playback_sample_at(beat, 1.0) - origin) * capture_rate,
            )
        })?;
        Ok(Arc::new(Audio {
            sample_rate: rate,
            frames: output,
        }))
    }
}

/// Replay an unsaved print on its original timeline, with PCM and delay at the new rate.
pub fn capture_at_rate(
    audio: &Arc<Audio>,
    latency: usize,
    rate: u32,
) -> Result<(Arc<Audio>, usize), RenderError> {
    if rate == 0 || audio.sample_rate == 0 {
        return Err(RenderError::InvalidSampleRate);
    }
    if rate == audio.sample_rate {
        return Ok((Arc::clone(audio), latency));
    }
    let source = f64::from(audio.sample_rate);
    let target = f64::from(rate);
    let length = (audio.frames.len() as f64 * target / source).ceil();
    let frames = map_frames(&audio.frames, length, MAX_FRAMES, |frame| {
        frame as f64 * source / target
    })?;
    Ok((
        Arc::new(Audio {
            sample_rate: rate,
            frames,
        }),
        Routing::new(latency, source).at_rate(target),
    ))
}

fn map_frames(
    frames: &[[f32; 2]],
    length: f64,
    max_frames: usize,
    position: impl Fn(u64) -> f64,
) -> Result<Vec<[f32; 2]>, RenderError> {
    if !(1.0..=max_frames as f64).contains(&length) {
        return Err(RenderError::InvalidSetting(
            "frozen audio length is out of range".into(),
        ));
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(length as usize)
        .map_err(RenderError::OutputAllocation)?;
    for frame in 0..length as u64 {
        output.push(interpolate(frames, position(frame)));
    }
    Ok(output)
}

pub fn valid_rate(rate: f64) -> Option<f64> {
    (rate > 0.0 && rate <= f64::from(u32::MAX)).then_some(rate)
}

impl Mapping {
    fn decode(read: &mut Blob<'_>) -> Option<Self> {
        let magic = read.u32()?;
        if !matches!(magic, FTM1 | FTM2 | FTM3) {
            return None;
        }
        let count = read.u32()?;
        let rate = read.f64()?;
        valid_rate(rate)?;
        let start = read.f64()?;
        if !start.is_finite() || start < 0.0 {
            return None;
        }
        let capture = read.points(count, magic == FTM1)?;
        let playback = if magic == FTM3 {
            let count = read.u32()?;
            let bpm = read.f64()?;
            if !(1.0..=999.0).contains(&bpm) {
                return None;
            }
            Some(Playback {
                bpm,
                points: read.points(count, false)?,
            })
        } else {
            None
        };
        Some(Self {
            rate,
            start,
            capture,
            playback,
        })
    }
}

impl Routing {
    fn at_rate(&self, rate: f64) -> usize {
        (f64::from(self.latency) * rate / self.rate)
            .round()
            .min(f64::from(i32::MAX)) as usize
    }

    pub fn new(latency: usize, rate: f64) -> Self {
        Self {
            latency: i32::try_from(latency).unwrap_or(i32::MAX),
            rate,
        }
    }

    fn decode(bytes: &[u8]) -> Option<Option<Self>> {
        let mut read = Blob(bytes);
        if read.u32() != Some(FRT1) {
            return Some(None);
        }
        let latency = i32::from_ne_bytes(read.bytes()?);
        let rate = read.f64()?;
        valid_rate(rate)?;
        (latency >= 0).then_some(Some(Self { latency, rate }))
    }
}

struct Blob<'a>(&'a [u8]);

impl Blob<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (field, remaining) = self.0.split_at_checked(N)?;
        self.0 = remaining;
        field.try_into().ok()
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_ne_bytes(self.bytes()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_ne_bytes(self.bytes()?))
    }

    fn points(&mut self, count: u32, v1: bool) -> Option<Vec<Point>> {
        if count as usize > TempoMap::MAX_POINTS {
            return None;
        }
        let mut points: Vec<Point> = Vec::with_capacity(count as usize);
        let mut previous_shape = 1;
        for i in 0..count {
            let beat = self.f64()?;
            let bpm = self.f64()?;
            let (bpm, incoming, curve) = if v1 {
                let shape = self.f64()?;
                if !(0.0..=2.0).contains(&shape) {
                    return None;
                }
                let _: [u8; 32] = self.bytes()?;
                let incoming = self.f64()?;
                let bpm = clamp(bpm);
                let incoming = match (i, previous_shape) {
                    (0, _) => bpm,
                    (_, 0) => points.last()?.bpm,
                    _ => clamp(if incoming > 0.0 { incoming } else { bpm }),
                };
                previous_shape = shape as i32;
                (bpm, incoming, 0.0)
            } else {
                (bpm, self.f64()?, f64::from(self.f64()? as f32))
            };
            if !beat.is_finite()
                || beat > 1e8
                || (i == 0 && beat != 0.0)
                || points
                    .last()
                    .is_some_and(|previous| beat - previous.beat < TEMPO_MIN_GAP)
                || !(20.0..=300.0).contains(&bpm)
                || !(20.0..=300.0).contains(&incoming)
                || !(-1.0..=1.0).contains(&curve)
            {
                return None;
            }
            points.push(Point {
                beat,
                bpm,
                incoming,
                curve,
            });
        }
        Some(points)
    }
}

fn clamp(bpm: f64) -> f64 {
    if bpm.is_finite() {
        bpm.clamp(20.0, 300.0)
    } else {
        20.0
    }
}

fn write_points(bytes: &mut Vec<u8>, points: &[Point]) {
    for point in points {
        for value in [point.beat, point.bpm, point.incoming, point.curve] {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
}

fn compile(points: &[Point]) -> Result<Option<TempoMap>, ndms_transport::TimeError> {
    if points.is_empty() {
        return Ok(None);
    }
    let mut source = Vec::with_capacity(points.len() * 2);
    for &point in points {
        if point.incoming != point.bpm {
            source.push(TempoPoint {
                beat: point.beat,
                bpm: point.incoming,
                curve: point.curve,
            });
        }
        source.push(TempoPoint {
            beat: point.beat,
            bpm: point.bpm,
            curve: point.curve,
        });
    }
    let mut tempo = TempoMap::from_points(&source)?;
    tempo.prepare_playback();
    Ok(Some(tempo))
}

pub fn capture_profile(manifest: &Value, rate: f64, start: f64) -> Option<Option<Mapping>> {
    let raw = manifest["master"]["automation"]
        .as_array()
        .and_then(|lanes| lanes.iter().find(|lane| lane["target"].as_i64() == Some(6)))
        .and_then(|lane| lane["points"].as_array());
    let mut ordered = Vec::new();
    if let Some(raw) = raw {
        for value in raw {
            let beat = value["beat"].as_f64()?.max(0.0);
            let bpm = clamp(f64::from(value["value"].as_f64()? as f32));
            let curve = f64::from(value["curve"].as_f64().unwrap_or(0.0) as f32).clamp(-1.0, 1.0);
            ordered.push(Point {
                beat,
                bpm,
                incoming: bpm,
                curve,
            });
        }
        ordered.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    }
    if ordered.is_empty() && start == 0.0 {
        return Some(None);
    }
    let mut capture: Vec<Point> = Vec::new();
    for point in ordered {
        if let Some(previous) = capture.last_mut() {
            if point.beat - previous.beat < TEMPO_MIN_GAP {
                previous.bpm = point.bpm;
                previous.curve = point.curve;
                continue;
            }
        } else if point.beat > 0.0 {
            capture.push(Point {
                beat: 0.0,
                curve: 0.0,
                ..point
            });
        }
        capture.push(point);
    }
    (capture.len() <= TempoMap::MAX_POINTS).then_some(Some(Mapping {
        rate,
        start,
        capture,
        playback: None,
    }))
}

fn interpolate(frames: &[[f32; 2]], index: f64) -> [f32; 2] {
    if !(0.0..frames.len() as f64).contains(&index) {
        return [0.0; 2];
    }
    let at = index as usize;
    let frac = (index - at as f64) as f32;
    let first = frames[at];
    let next = frames.get(at + 1).copied().unwrap_or(first);
    [
        first[0] + (next[0] - first[0]) * frac,
        first[1] + (next[1] - first[1]) * frac,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_point(bpm: f64) -> Point {
        Point {
            beat: 0.0,
            bpm,
            incoming: bpm,
            curve: 0.0,
        }
    }

    #[test]
    fn retained_frozen_clock_survives_binary_roundtrip() {
        let frozen = Frozen {
            audio: Arc::new(Audio {
                sample_rate: 8.0,
                frames: vec![[0.0; 2], [0.25; 2], [0.5; 2], [0.75; 2]],
            }),
            samples_per_beat: 4.0,
            mapping: Some(Arc::new(Mapping {
                rate: 8.0,
                start: 0.0,
                capture: vec![flat_point(120.0)],
                playback: Some(Playback {
                    bpm: 60.0,
                    points: Vec::new(),
                }),
            })),
            routing: Some(Routing {
                latency: 8,
                rate: 8.0,
            }),
        };
        let bytes = frozen.encoded().unwrap();
        assert_eq!(frozen.size(), Some(bytes.len() as i32));
        assert_eq!(&bytes[16..20], b"FTM3");
        let restored = Frozen::decode(&bytes, 48_000.0).unwrap();
        assert_eq!(restored.encoded().unwrap(), bytes);
        let timeline = TempoMap::constant(180.0).unwrap();
        let output = restored.for_playback(&timeline, 8.0).unwrap();
        assert_eq!(
            output.frames,
            [
                [0.0; 2], [0.125; 2], [0.25; 2], [0.375; 2], [0.5; 2], [0.625; 2], [0.75; 2],
                [0.75; 2],
            ]
        );
        assert!(Frozen::decode(&bytes[..bytes.len() - 1], 48_000.0).is_none());
    }

    #[test]
    fn large_freeze_routing_latency_scales_and_roundtrips_with_legacy_pcm() {
        let frozen = Frozen {
            audio: Arc::new(Audio {
                sample_rate: 48_000.0,
                frames: vec![[0.25, -0.5]],
            }),
            samples_per_beat: 24_000.0,
            mapping: None,
            routing: Some(Routing::new(69_120, 48_000.0)),
        };
        let bytes = frozen.encoded().unwrap();
        let footer = bytes.len() - 16;
        assert_eq!(&bytes[footer..footer + 4], b"FRT1");
        let restored = Frozen::decode(&bytes, 44_100.0).unwrap();
        assert_eq!(restored.routing_latency(48_000.0), 69_120);
        assert_eq!(restored.routing_latency(96_000.0), 138_240);
        assert_eq!(restored.routing_latency(44_100.0), 63_504);
        assert_eq!(restored.audio.sample_rate, 48_000.0);
        let mut invalid = bytes.clone();
        invalid[footer + 8..].copy_from_slice(&f64::NAN.to_ne_bytes());
        assert!(Frozen::decode(&invalid, 48_000.0).is_none());
        assert!(Frozen::decode(&bytes[..footer + 8], 48_000.0).is_none());
        let legacy = Frozen::decode(&bytes[..footer], 44_100.0).unwrap();
        assert_eq!(legacy.routing_latency(48_000.0), 0);
        assert_eq!(legacy.audio.sample_rate, 44_100.0);
        assert_eq!(legacy.encoded().unwrap(), bytes[..footer]);
    }

    #[test]
    fn fractional_routing_footer_survives_and_scales_at_playback() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&24_000.25_f64.to_ne_bytes());
        bytes.extend_from_slice(&2_i64.to_ne_bytes());
        for sample in [0.25_f32, -0.5, 0.75, 0.5] {
            bytes.extend_from_slice(&sample.to_ne_bytes());
        }
        bytes.extend_from_slice(b"FRT1");
        bytes.extend_from_slice(&48_000_i32.to_ne_bytes());
        bytes.extend_from_slice(&48_000.5_f64.to_ne_bytes());

        let restored = Frozen::decode(&bytes, 44_100.0).unwrap();
        assert_eq!(restored.audio.sample_rate, 48_000.5);
        assert_eq!(restored.encoded().unwrap(), bytes);
        let tempo = TempoMap::constant(120.0).unwrap();
        let audio = restored.for_playback(&tempo, 96_001.0).unwrap();
        assert_eq!(
            audio.frames,
            [[0.25, -0.5], [0.5, 0.0], [0.75, 0.5], [0.75, 0.5]]
        );
        assert_eq!(restored.routing_latency(96_001.0), 96_000);
    }

    #[test]
    fn mapped_freeze_at_half_a_hertz_replays_relative_to_the_capture_start() {
        let rate = 0.5;
        let manifest = serde_json::json!({"master":{"automation":[{
            "target":6,"points":[{"beat":0.0,"value":120.0}]
        }]}});
        let source = [[0.25, -0.5], [0.75, 0.5]];
        let frozen = Frozen {
            audio: Arc::new(Audio {
                sample_rate: rate,
                frames: source.to_vec(),
            }),
            samples_per_beat: 0.25,
            mapping: capture_profile(&manifest, rate, 4.0).unwrap().map(Arc::new),
            routing: Some(Routing::new(3, rate)),
        };
        let bytes = frozen.encoded().unwrap();
        assert_eq!(frozen.size(), Some(bytes.len() as i32));
        assert_eq!(&bytes[16..20], b"FTM2");
        assert_eq!(&bytes[24..32], &rate.to_ne_bytes());
        let restored = Frozen::decode(&bytes, 48_000.0).unwrap();
        assert_eq!(restored.encoded().unwrap(), bytes);
        let tempo = TempoMap::constant(120.0).unwrap();
        assert_eq!(
            restored.for_playback(&tempo, rate).unwrap().frames,
            [[0.0; 2], source[0], source[1]]
        );
        assert_eq!(
            restored.for_playback(&tempo, 1.0).unwrap().frames,
            [
                [0.0; 2],
                [0.0; 2],
                source[0],
                [0.5, 0.0],
                source[1],
                source[1]
            ]
        );
        assert_eq!(restored.routing_latency(1.0), 6);
        for invalid_rate in [
            0.0,
            -1.0,
            f64::INFINITY,
            f64::NAN,
            f64::from(u32::MAX) + 1.0,
        ] {
            let mut invalid = bytes.clone();
            invalid[24..32].copy_from_slice(&invalid_rate.to_ne_bytes());
            assert!(Frozen::decode(&invalid, 48_000.0).is_none());
            assert!(matches!(
                restored.for_playback(&tempo, invalid_rate),
                Err(RenderError::InvalidSampleRate)
            ));
        }
    }

    #[test]
    fn legacy_freeze_without_timing_tracks_project_beats() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&4.0_f64.to_ne_bytes());
        bytes.extend_from_slice(&2_i64.to_ne_bytes());
        for sample in [0.25_f32, -0.5, 0.75, 0.5] {
            bytes.extend_from_slice(&sample.to_ne_bytes());
        }
        let frozen = Frozen::decode(&bytes, 8.0).unwrap();
        assert_eq!(frozen.encoded().unwrap(), bytes);
        let tempo = TempoMap::constant(60.0).unwrap();
        let resampled = frozen.for_playback(&tempo, 8.0).unwrap();
        assert_eq!(
            resampled.frames,
            [[0.25, -0.5], [0.5, 0.0], [0.75, 0.5], [0.75, 0.5]]
        );
    }
}
