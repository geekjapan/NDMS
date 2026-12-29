// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement clip conversion entry adapted from Nota MainWindow.Convert.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use ndms_analysis::{AnalysisError, Job, Model, Note, detect_harmony, detect_melody};
use ndms_media::Audio;
use ndms_session::{
    AudioAnalysisEdit, AudioClipAnalysis, SessionMedia, WarpMarker, warped_audio_length,
};
use ndms_transport::TempoMap;

use crate::editor::warp;

use super::{
    jobs::{MAX_SECONDS, Output, run_model},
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
    let input = MidiInput::read(&source, tempo, job)?;
    let notes = if let Some(folder) = folder {
        // A selected model must still pass verification at load time.
        let Output::Midi(notes) = run_model(Model::BasicPitch, &input.audio, folder, job)? else {
            unreachable!("Basic Pitch returns MIDI notes");
        };
        notes
    } else {
        match mode {
            MidiMode::Melody => detect_melody(&input.audio, job)?,
            MidiMode::Harmony => {
                let duration = input.audio.frames.len() as f64 / f64::from(input.audio.sample_rate);
                detect_harmony(&input.audio, 0.5 * duration / input.beats, job)?
            }
        }
    };
    input.prepare_edit(source, mode, notes, job)
}

pub(super) struct MidiInput {
    pub(super) audio: Audio,
    pub(super) beats: f64,
    frame_zero: f64,
    range: Range<f64>,
    reverse: bool,
    clock: ClipClock,
}

enum ClipClock {
    Tempo {
        map: TempoMap,
        start: f64,
        seconds: f64,
        frames_per_second: f64,
    },
    Warp {
        markers: Vec<WarpMarker>,
        window: Range<f64>,
    },
}

impl MidiInput {
    pub(super) fn read(
        source: &AudioClipAnalysis,
        tempo: TempoMap,
        job: &mut Job<'_>,
    ) -> Result<Self, AnalysisError> {
        let clip = source.clip();
        if !clip["loop"].is_null() || !clip["retainedTiming"].is_null() {
            return Err(AnalysisError::Audio(
                "conversion requires an unlooped clip with its own timing",
            ));
        }
        let mut reader = open_clip_audio(source, job).map_err(ClipError::analysis)?;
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
        let clock = if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
            warped_audio_length(clip, Some(reader.len() as u64)).map_err(|_| invalid_timing())?;
            let mapping = warp::read_mapping(clip, range, 0.0, true).ok_or_else(invalid_timing)?;
            let [low, high] = warp::play_window(clip, mapping.beats);
            range = warp::source_at(&mapping.markers, low)..warp::source_at(&mapping.markers, high);
            ClipClock::Warp {
                markers: mapping.markers,
                window: low..high,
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
        let read = range.start.floor() as usize..range.end.ceil() as usize;
        if read.len() > MAX_SECONDS as usize * rate as usize {
            return Err(AnalysisError::Audio(
                "choose an audio clip up to 30 seconds long",
            ));
        }
        let reverse = clip["reversed"].as_bool().unwrap_or(false);
        let frame_zero = if reverse { read.end } else { read.start } as f64;
        let mut audio = read_clip_frames(&mut reader, read, job).map_err(ClipError::analysis)?;
        if reverse {
            audio.frames.reverse();
        }
        Ok(Self {
            audio,
            beats: extent.end - extent.start,
            frame_zero,
            range,
            reverse,
            clock,
        })
    }

    pub(super) fn beat_at(&self, seconds: f64) -> f64 {
        let distance = seconds * f64::from(self.audio.sample_rate);
        let frame = if self.reverse {
            self.frame_zero - distance
        } else {
            self.frame_zero + distance
        }
        .clamp(self.range.start, self.range.end);

        match &self.clock {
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
            ClipClock::Warp { markers, window } => {
                let beat = warp_beat(markers, frame).clamp(window.start, window.end);
                if self.reverse {
                    window.end - beat
                } else {
                    beat - window.start
                }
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
