// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement clip conversion entry adapted from Nota MainWindow.Convert.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use eframe::egui::Context;
use ndms_analysis::{AnalysisError, Job, Model, Note, runtime_pin};
use ndms_media::Audio;
use ndms_session::{
    AudioAnalysisEdit, AudioAnalysisReceipt, AudioClipAnalysis, ClipKind, ProjectSession,
    SessionError, SessionMedia, Stamp, TrackId, WarpMarker, warped_audio_length,
};
use ndms_transport::TempoMap;

use crate::{Desktop, editor::warp};

use super::{
    AnalysisPanel, Completed, Task,
    jobs::{MAX_SECONDS, Operation, Output, run_model},
    mcp::{ClipError, midi_notes, open_clip_audio, read_clip_frames},
};

#[derive(Clone, Copy)]
pub(crate) enum MidiMode {
    Melody,
    Harmony,
}

impl Desktop {
    pub(crate) fn begin_clip_midi(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        track: TrackId,
        index: usize,
        mode: MidiMode,
    ) {
        if self.modal.is_some() || self.operation_modal_active() || self.recording.busy() {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        if self.analysis.worker.is_some() || self.analysis.dialog.is_some() {
            self.status("Finish the current audio analysis first.");
            return;
        }
        let Some(folder) = self.analysis.clip_midi_model() else {
            if self.analysis.operation != Operation::Transcription {
                self.analysis.operation = Operation::Transcription;
                self.analysis.output = None;
                self.analysis.saved = None;
            }
            self.analysis_visible = true;
            self.status("Select a folder with the pinned Basic Pitch model and runtime.");
            return;
        };
        let session = &workspace.session;
        let source = match session.prepare_audio_clip_analysis(stamp, track, index) {
            Ok(source) => source,
            Err(error) => {
                self.error("Could not convert audio to MIDI", error);
                return;
            }
        };
        let tempo = match session.playback_tempo() {
            Ok(tempo) => tempo,
            Err(error) => {
                self.error("Could not convert audio to MIDI", error);
                return;
            }
        };
        self.analysis.start(ctx, Task::ClipMidi, move |job| {
            let result = (|| {
                let input = MidiInput::read(&source, tempo, job)?;
                let Output::Midi(notes) = run_model(Model::BasicPitch, &input.audio, &folder, job)?
                else {
                    unreachable!("Basic Pitch returns MIDI notes");
                };
                input.prepare_edit(source, mode, notes, job)
            })();
            match result {
                Ok(edit) => Ok(Completed::ClipMidi(Box::new(edit))),
                Err(error @ AnalysisError::Asset(_)) => Ok(Completed::InvalidModelAssets(error)),
                Err(error) => Err(error.to_string()),
            }
        });
        if self.analysis.worker.is_none()
            && let Some(error) = self.analysis.error.take()
        {
            self.error("Could not convert audio to MIDI", error);
        }
        ctx.request_repaint();
    }

    pub(crate) fn tick_clip_midi(&mut self, ctx: &Context) {
        if self.modal.is_some()
            || self.pending_project_save.is_some()
            || self.recording.busy()
            || self.exit_approved
        {
            return;
        }
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let Some(result) = self.analysis.finish_clip_midi(&mut workspace.session) else {
            return;
        };
        match result {
            Ok(AudioAnalysisReceipt::Midi { track, notes }) => {
                self.revision_changed(ctx);
                if let Some(workspace) = &mut self.workspace
                    && let Some(id) = workspace.session.clip_id(track, ClipKind::Midi, 0)
                {
                    workspace
                        .arrangement
                        .select_placed(std::iter::once((track, 0, id)), true);
                }
                self.status(format!("Converted {notes} notes to a new MIDI track."));
            }
            Ok(AudioAnalysisReceipt::Stems { .. }) => {
                unreachable!("Basic Pitch returns MIDI notes")
            }
            Err(error) => self.error("Could not convert audio to MIDI", error),
        }
    }
}

impl AnalysisPanel {
    fn clip_midi_model(&self) -> Option<std::path::PathBuf> {
        self.assets
            .as_ref()
            .filter(|assets| {
                ndms_analysis::ONNX_ENABLED
                    && runtime_pin().is_some()
                    && assets.ready(Model::BasicPitch)
            })
            .map(|assets| assets.folder.clone())
    }

    fn finish_clip_midi(
        &mut self,
        session: &mut ProjectSession,
    ) -> Option<Result<AudioAnalysisReceipt, String>> {
        self.poll_worker();
        self.clip_midi.take().map(|result| {
            let edit = result?;
            let receipt = edit.receipt();
            edit.commit(session).map_err(|error| match error {
                SessionError::Stale { .. } => {
                    "The project changed while transcribing the audio clip.".into()
                }
                _ => error.to_string(),
            })?;
            Ok(receipt)
        })
    }
}

struct MidiInput {
    audio: Audio,
    beats: f64,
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
    fn read(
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
        let mut reader = open_clip_audio(source, job).map_err(clip_read_error)?;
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
        let mut audio = read_clip_frames(&mut reader, read, job).map_err(clip_read_error)?;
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

    fn beat_at(&self, seconds: f64) -> f64 {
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

fn clip_read_error(error: ClipError) -> AnalysisError {
    match error {
        ClipError::Analysis(error) => error,
        ClipError::Request(_) => AnalysisError::Audio("could not read the project audio clip"),
    }
}

#[cfg(test)]
mod tests;
