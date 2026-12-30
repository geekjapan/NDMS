// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement clip conversion entry adapted from Nota MainWindow.Convert.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use ndms_analysis::{
    AnalysisError, Job, Model, Note, detect_harmony, detect_melody, transcribe_wav,
};
use ndms_media::{Audio, WavReader};
use ndms_session::{
    AudioAnalysisEdit, AudioClipAnalysis, SessionMedia, WarpMarker, warped_audio_length,
};
use ndms_transport::TempoMap;

use crate::editor::{audio_tools::RetainedTime, warp};

use super::{
    jobs::{MAX_SECONDS, open_model},
    mcp::{ClipError, midi_notes, open_clip_audio, read_clip_frames},
};

#[derive(Clone, Copy)]
pub(crate) enum MidiMode {
    Melody,
    Harmony,
}

pub(super) fn transcribe_clip(
    source: AudioClipAnalysis,
    tempo: TempoMap,
    mode: MidiMode,
    folder: Option<&std::path::Path>,
    job: &mut Job<'_>,
) -> Result<AudioAnalysisEdit, AnalysisError> {
    let timing = if folder.is_some() {
        Timing::Source
    } else {
        Timing::Playback
    };
    let mut input = MidiInput::open(&source, tempo, timing, job)?;
    let notes = if let Some(folder) = folder {
        let mut model = open_model(Model::BasicPitch, folder, job)?;
        transcribe_wav(&mut input.reader, input.frames.clone(), &mut model, job)?
    } else {
        let audio = input.audio(job)?;
        match mode {
            MidiMode::Melody => detect_melody(&audio, job)?,
            MidiMode::Harmony => {
                let duration = audio.frames.len() as f64 / f64::from(audio.sample_rate);
                detect_harmony(&audio, 0.5 * duration / input.beats, job)?
            }
        }
    };
    input.prepare_edit(source, mode, notes, job)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Timing {
    Source,
    Playback,
}

pub(super) struct MidiInput {
    reader: WavReader,
    frames: Range<usize>,
    pub(super) beats: f64,
    range: Range<f64>,
    reverse: bool,
    clock: ClipClock,
}

enum ClipClock {
    Source,
    Tempo {
        map: TempoMap,
        start: f64,
        seconds: f64,
        frames_per_second: f64,
    },
    Warp {
        markers: Vec<WarpMarker>,
        window: Range<f64>,
        /// The beats of a clip that kept its clock after a tempo edit, on the song's own beats.
        kept: Option<Box<(RetainedTime, TempoMap, f64)>>,
    },
}

impl MidiInput {
    pub(super) fn open(
        source: &AudioClipAnalysis,
        tempo: TempoMap,
        timing: Timing,
        job: &mut Job<'_>,
    ) -> Result<Self, AnalysisError> {
        let clip = source.clip();
        // OnConvertClip spreads the source over the displayed length. A repeated clip has no
        // single playback time for a source frame, so it always takes that.
        let timing = if clip["loop"].is_null() {
            timing
        } else {
            Timing::Source
        };
        let reader = open_clip_audio(source, job).map_err(ClipError::analysis)?;
        let rate = reader.sample_rate();
        let frames = reader.len() as f64;
        let extent =
            SessionMedia::arrangement_audio_extent(clip, &tempo, Some((reader.len() as u64, rate)))
                .map_err(|_| invalid_timing())?
                .ok_or_else(invalid_timing)?;
        let from = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0).floor();
        let length = clip["lengthFrames"].as_u64().unwrap_or(0);
        let to = if length == 0 {
            frames
        } else {
            from + length as f64
        };
        let mut range = from..to;
        let warped = clip["warpEnabled"].as_i64().unwrap_or(0) != 0;
        if warped {
            warped_audio_length(clip, Some(reader.len() as u64)).map_err(|_| invalid_timing())?;
        }
        let clock = if timing == Timing::Source {
            // DeviceOps::clipAudioMono reads forward. Only the displayed length follows warp.
            ClipClock::Source
        } else if warped {
            let mapping = warp::read_mapping(clip, range, 0.0, true).ok_or_else(invalid_timing)?;
            let [low, high] = warp::play_window(clip, mapping.beats);
            range = warp::source_at(&mapping.markers, low)..warp::source_at(&mapping.markers, high);
            let kept = match RetainedTime::read(clip) {
                Some(time) => Some(Box::new((time, tempo, extent.start))),
                None if clip["retainedTiming"].is_null() => None,
                None => return Err(invalid_timing()),
            };
            ClipClock::Warp {
                markers: mapping.markers,
                window: low..high,
                kept,
            }
        } else {
            let pitch = clip["pitchSemitones"].as_f64().unwrap_or(0.0);
            ClipClock::Tempo {
                seconds: tempo.seconds_at(extent.start),
                start: extent.start,
                map: tempo,
                frames_per_second: f64::from(rate) * (pitch / 12.0).exp2(),
            }
        };
        if range.start < 0.0 || range.end > frames || range.is_empty() {
            return Err(invalid_timing());
        }
        let mut read = range.start.floor() as usize..range.end.ceil() as usize;
        if timing == Timing::Source {
            // The native limit bounds the source read, never the displayed duration.
            read.end = read.end.min(read.start.saturating_add(30_000_000));
        } else if read.len() > MAX_SECONDS as usize * rate as usize {
            return Err(AnalysisError::Audio(
                "choose an audio clip up to 30 seconds long for local estimation",
            ));
        }
        Ok(Self {
            reader,
            frames: read,
            beats: extent.end - extent.start,
            range,
            reverse: timing == Timing::Playback && clip["reversed"].as_bool().unwrap_or(false),
            clock,
        })
    }

    fn audio(&mut self, job: &mut Job<'_>) -> Result<Audio, AnalysisError> {
        let mut audio = read_clip_frames(&mut self.reader, self.frames.clone(), job)
            .map_err(ClipError::analysis)?;
        if self.reverse {
            audio.frames.reverse();
        }
        Ok(audio)
    }

    pub(super) fn mono(&mut self, job: &mut Job<'_>) -> Result<(Vec<f32>, usize), AnalysisError> {
        let mut mono = Vec::new();
        mono.try_reserve_exact(self.frames.len())
            .map_err(|_| AnalysisError::TooLarge)?;
        for start in self.frames.clone().step_by(32_768) {
            let end = (start + 32_768).min(self.frames.end);
            let audio =
                read_clip_frames(&mut self.reader, start..end, job).map_err(ClipError::analysis)?;
            mono.extend(
                audio
                    .frames
                    .into_iter()
                    .map(|[left, right]| left * 0.5 + right * 0.5),
            );
        }
        if self.reverse {
            mono.reverse();
        }
        Ok((mono, self.reader.sample_rate() as usize))
    }

    pub(super) fn beat_at(&self, seconds: f64) -> f64 {
        let distance = seconds * f64::from(self.reader.sample_rate());
        let frame = if self.reverse {
            self.frames.end as f64 - distance
        } else {
            self.frames.start as f64 + distance
        }
        .clamp(self.range.start, self.range.end);

        match &self.clock {
            ClipClock::Source => distance * (self.beats / self.frames.len() as f64),
            ClipClock::Tempo {
                map,
                start,
                seconds,
                frames_per_second,
            } => {
                let frames = if self.reverse {
                    self.range.end - frame
                } else {
                    frame - self.range.start
                };
                map.beat_at_seconds(seconds + frames / frames_per_second) - start
            }
            ClipClock::Warp {
                markers,
                window,
                kept,
            } => {
                let beat = warp_beat(markers, frame).clamp(window.start, window.end);
                let local = if self.reverse {
                    window.end - beat
                } else {
                    beat - window.start
                };
                kept.as_deref().map_or(local, |(time, project, start)| {
                    time.song(project, local) - start
                })
            }
        }
    }

    fn prepare_edit(
        &self,
        source: AudioClipAnalysis,
        mode: MidiMode,
        notes: Vec<Note>,
        job: &mut Job<'_>,
    ) -> Result<AudioAnalysisEdit, AnalysisError> {
        let notes = midi_notes(
            notes,
            matches!(mode, MidiMode::Melody),
            self.beats,
            |seconds| self.beat_at(seconds),
            job,
        )?;
        job.cancellation.check()?;
        if notes.is_empty() {
            return Err(AnalysisError::Audio("no notes found in the audio clip"));
        }
        source
            .prepare_midi(self.beats, notes)
            .map_err(|_| AnalysisError::Audio("could not prepare the new MIDI track"))
    }
}

fn warp_beat(markers: &[WarpMarker], frame: f64) -> f64 {
    let next = markers.partition_point(|marker| marker.source_frame <= frame);
    if next == 0 {
        return markers[0].beat;
    }
    let first = &markers[next - 1];
    let Some(second) = markers.get(next) else {
        return first.beat;
    };
    let fraction = (frame - first.source_frame) / (second.source_frame - first.source_frame);
    first.beat + fraction * (second.beat - first.beat)
}

fn invalid_timing() -> AnalysisError {
    AnalysisError::Audio("the audio clip has invalid source or timing data")
}

#[cfg(test)]
mod tests;
