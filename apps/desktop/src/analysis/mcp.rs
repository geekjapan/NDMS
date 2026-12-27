// SPDX-License-Identifier: AGPL-3.0-only
// Melody selection and clip timing adapted from Nota Transcription at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, path::Path, sync::Arc, time::Duration};

use eframe::egui::{self, Context};
use ndms_analysis::{AnalysisError, Job, Model, Note, Stem, fit_stem};
use ndms_mcp::{AnalysisAction, AnalysisKind, HostAction, HostRequest, HostRequestError};
use ndms_media::{Audio, WavReader};
use ndms_project::PreparedAudio;
use ndms_session::{
    AudioAnalysisEdit, AudioClipAnalysis, ProjectSession, SessionNote, warped_audio_length,
};
use ndms_transport::TempoMap;

use super::{
    AnalysisPanel, Completed, Task,
    jobs::{self, MAX_SECONDS, Output},
};

#[derive(Default)]
pub(super) struct Review {
    pending: Option<HostRequest>,
    running: Option<HostRequest>,
    pub(super) completed: Option<Result<AudioAnalysisEdit, HostRequestError>>,
}

fn model_for(kind: AnalysisKind) -> Model {
    match kind {
        AnalysisKind::Melody | AnalysisKind::Harmony => Model::BasicPitch,
        AnalysisKind::Stems => Model::HtDemucs,
    }
}

impl AnalysisPanel {
    pub(crate) fn submit_mcp_analysis(&mut self, request: HostRequest, session: &ProjectSession) {
        let HostAction::Analysis(action) = *request.action() else {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
            return;
        };
        let stamp = session.stamp();
        if self.mcp.pending.is_some()
            || self.worker.is_some()
            || self.dialog.is_some()
            || !self.mcp_analysis_allowed(model_for(action.kind))
            || session
                .prepare_audio_clip_analysis(stamp, action.track, action.clip_index)
                .is_err()
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.mcp.pending = Some(request);
        }
    }

    pub(crate) fn review_mcp_analysis(
        &mut self,
        ctx: &Context,
        project_name: &str,
        session: &ProjectSession,
        busy: bool,
    ) -> bool {
        let Some(request) = self.mcp.pending.take() else {
            return false;
        };
        let stamp = session.stamp();
        let HostAction::Analysis(AnalysisAction {
            track,
            clip_index,
            kind,
        }) = *request.action()
        else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return true;
        };
        if busy
            || request.is_cancelled()
            || request.expected_stamp() != stamp
            || !self.mcp_analysis_allowed(model_for(kind))
        {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return true;
        }
        let Ok(source) = session.prepare_audio_clip_analysis(stamp, track, clip_index) else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return true;
        };
        let track_index = session.track_index(track).expect("validated track");
        let track_name = session.document().manifest()["tracks"][track_index]["name"]
            .as_str()
            .unwrap_or("Audio");
        let label = match kind {
            AnalysisKind::Harmony => "Transcribe harmony",
            AnalysisKind::Melody => "Transcribe melody",
            AnalysisKind::Stems => "Separate stems",
        };
        let modal = egui::Modal::new("mcp-analysis-approval".into()).show(ctx, |ui| {
            ui.set_width(390.0);
            ui.heading(label);
            ui.label(project_name);
            ui.label(format!("{track_name} · Audio clip {}", clip_index + 1));
            if let Some(clip_name) = source.clip()["name"].as_str() {
                ui.label(clip_name);
            }
            ui.label(match kind {
                AnalysisKind::Stems => "Add four stem tracks and switch off the original clip.",
                _ => "Add a Volt track with the detected notes.",
            });
            ui.small("Only the result IDs and count are sent to the local MCP client.");
            ui.horizontal(|ui| {
                if ui.button("Decline").clicked() {
                    Some(false)
                } else {
                    ui.button(label).clicked().then_some(true)
                }
            })
            .inner
        });
        match modal.inner {
            Some(true) => self.start_mcp_analysis(ctx, request, source, kind),
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if modal.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.mcp.pending = Some(request),
        }
        true
    }

    fn start_mcp_analysis(
        &mut self,
        ctx: &Context,
        request: HostRequest,
        source: AudioClipAnalysis,
        kind: AnalysisKind,
    ) {
        let stamp = request.expected_stamp();
        if self.worker.is_some() || self.dialog.is_some() || request.is_cancelled() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let Some(assets) = &self.assets else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        let folder = assets.folder.clone();
        self.start(ctx, Task::Convert, move |job| {
            let outcome = analyze_clip(source, kind, &folder, job);
            match outcome {
                Err(ClipError::Analysis(error @ AnalysisError::Asset(_))) => {
                    Ok(Completed::InvalidModelAssets(error))
                }
                result => Ok(Completed::McpAnalysis(
                    result.map(Box::new).map_err(ClipError::receipt),
                )),
            }
        });
        if self.worker.is_some() {
            self.mcp.running = Some(request);
        } else {
            request.finish(Err(HostRequestError::Failed), stamp);
        }
    }

    pub(crate) fn tick_mcp_analysis(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        busy: bool,
    ) -> bool {
        let Some(request) = self.mcp.running.take() else {
            return false;
        };
        let stamp = session.stamp();
        let HostAction::Analysis(action) = request.action() else {
            unreachable!("only reviewed analysis runs on this worker");
        };
        if busy
            || request.is_cancelled()
            || request.expected_stamp() != stamp
            || !self.mcp_analysis_allowed(model_for(action.kind))
        {
            self.mcp.completed = None;
            if let Some(worker) = &self.worker {
                worker.cancellation.cancel();
            }
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if let Some(result) = self.mcp.completed.take() {
            return match result {
                Ok(edit) => request.commit_audio_analysis(session, edit).is_ok(),
                Err(error) => {
                    request.finish(Err(error), stamp);
                    false
                }
            };
        }
        ctx.request_repaint_after(Duration::from_millis(80));
        self.mcp.running = Some(request);
        false
    }

    pub(super) fn cancel_mcp_analysis(&self) {
        if self.mcp.running.is_some()
            && let Some(worker) = &self.worker
        {
            worker.cancellation.cancel();
        }
    }

    pub(super) fn mcp_analysis_running(&self) -> bool {
        self.mcp.running.is_some()
    }

    pub(crate) fn clear_analysis_requests(&mut self) {
        self.cancel_mcp_analysis();
        self.mcp = Review::default();
    }
}

pub(super) enum ClipError {
    Analysis(AnalysisError),
    Request(HostRequestError),
}

impl From<AnalysisError> for ClipError {
    fn from(error: AnalysisError) -> Self {
        Self::Analysis(error)
    }
}

impl ClipError {
    fn receipt(self) -> HostRequestError {
        match self {
            Self::Analysis(AnalysisError::Cancelled) => HostRequestError::Disconnected,
            Self::Analysis(_) => HostRequestError::Failed,
            Self::Request(error) => error,
        }
    }
}

fn analyze_clip(
    source: AudioClipAnalysis,
    kind: AnalysisKind,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<AudioAnalysisEdit, ClipError> {
    let fail = |_| ClipError::Request(HostRequestError::Failed);
    let (audio, offset, beats) = read_clip(&source, kind, job)?;
    match jobs::run_model(model_for(kind), &audio, folder, job)? {
        Output::Midi(notes) => {
            let seconds = audio.frames.len() as f64 / f64::from(audio.sample_rate);
            let notes = clip_notes(notes, kind, seconds, beats, job)?;
            if notes.is_empty() {
                return Err(ClipError::Request(HostRequestError::NoAnalysisNotes));
            }
            source.prepare_midi(beats, notes).map_err(fail)
        }
        Output::Stems(stems) => {
            drop(audio);
            let mut assets = Vec::with_capacity(Stem::ALL.len());
            for stem in Stem::ALL {
                let audio = fit_stem(&stems, stem, job.cancellation)
                    .map_err(|_| ClipError::Request(HostRequestError::Failed))?;
                assets.push(
                    PreparedAudio::stage(Arc::new(audio), 2)
                        .map_err(|_| ClipError::Request(HostRequestError::Failed))?,
                );
            }
            job.cancellation.check()?;
            source
                .prepare_stems(assets.try_into().expect("four separated stems"), offset)
                .map_err(fail)
        }
        Output::Matches { .. } => unreachable!("only pinned model inference is available"),
    }
}

fn read_clip(
    source: &AudioClipAnalysis,
    kind: AnalysisKind,
    job: &mut Job<'_>,
) -> Result<(Audio, f64, f64), ClipError> {
    let unavailable = || ClipError::Request(HostRequestError::Unavailable);
    let mut reader = open_clip_audio(source, job)?;
    let rate = reader.sample_rate();
    let clip = source.clip();
    let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
    if !(0.0..reader.len() as f64).contains(&offset) {
        return Err(unavailable());
    }
    let start = offset.floor() as usize;
    let length = clip["lengthFrames"].as_u64().unwrap_or(0);
    let end = if length == 0 {
        reader.len()
    } else {
        reader
            .len()
            .min(start.saturating_add(usize::try_from(length).unwrap_or(usize::MAX)))
    };
    let warped = clip["warpEnabled"].as_i64().unwrap_or(0) != 0;
    let (from, to) = match (kind, warped) {
        (AnalysisKind::Stems, true) => (0, reader.len()),
        (AnalysisKind::Stems, false) => {
            let margin = rate as usize;
            (
                start.saturating_sub(margin),
                end.saturating_add(margin).min(reader.len()),
            )
        }
        _ => (start, end),
    };
    if end == start
        || end - start > MAX_SECONDS as usize * rate as usize
        || to - from > (MAX_SECONDS as usize + 2) * rate as usize
        || kind == AnalysisKind::Stems && to - from < rate as usize / 10
    {
        return Err(unavailable());
    }
    let audio = read_clip_frames(&mut reader, from..to, job)?;
    let beats = if warped {
        warped_audio_length(clip, Some(reader.len() as u64)).map_err(|_| unavailable())?
    } else {
        let tempo =
            TempoMap::from_manifest(source.document().manifest()).map_err(|_| unavailable())?;
        let beat = clip["startBeat"].as_f64().unwrap_or(0.0);
        let pitch = clip["pitchSemitones"].as_f64().unwrap_or(0.0);
        let seconds = (end - start) as f64 / (f64::from(rate) * (pitch / 12.0).exp2());
        tempo.beat_at_seconds(tempo.seconds_at(beat) + seconds) - beat
    };
    Ok((audio, offset - from as f64, beats))
}

pub(super) fn open_clip_audio(
    source: &AudioClipAnalysis,
    job: &mut Job<'_>,
) -> Result<WavReader, ClipError> {
    let unavailable = || ClipError::Request(HostRequestError::Unavailable);
    let clip = source.clip();
    let reference = clip["sample"].as_str().ok_or_else(unavailable)?;
    job.cancellation.check()?;
    let path = source
        .document()
        .resolve_sample(reference)
        .map_err(|_| unavailable())?;
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        rustix::fs::open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(|_| unavailable())?
    };
    #[cfg(not(unix))]
    let file = File::open(path).map_err(|_| unavailable())?;
    if !file.metadata().map_err(|_| unavailable())?.is_file() {
        return Err(unavailable());
    }
    let reader = WavReader::open(file).map_err(|_| unavailable())?;
    let rate = reader.sample_rate();
    if !(8000..=192_000).contains(&rate) {
        return Err(unavailable());
    }
    Ok(reader)
}

pub(super) fn read_clip_frames(
    reader: &mut WavReader,
    range: std::ops::Range<usize>,
    job: &mut Job<'_>,
) -> Result<Audio, ClipError> {
    let (from, to) = (range.start, range.end);
    let unavailable = || ClipError::Request(HostRequestError::Unavailable);
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(to - from)
        .map_err(|_| AnalysisError::TooLarge)?;
    frames.resize(to - from, [0.0; 2]);
    let mut position = from;
    for block in frames.chunks_mut(8192) {
        job.cancellation.check()?;
        if reader.read_frames(position, block).ok() != Some(block.len()) {
            return Err(unavailable());
        }
        position += block.len();
    }
    Ok(Audio {
        sample_rate: reader.sample_rate(),
        frames,
    })
}

fn clip_notes(
    notes: Vec<Note>,
    kind: AnalysisKind,
    seconds: f64,
    beats: f64,
    job: &mut Job<'_>,
) -> Result<Vec<SessionNote>, AnalysisError> {
    let scale = beats / seconds;
    midi_notes(
        notes,
        kind == AnalysisKind::Melody,
        beats,
        |seconds| seconds * scale,
        job,
    )
}

pub(super) fn midi_notes(
    mut notes: Vec<Note>,
    melody: bool,
    beats: f64,
    beat_at: impl Fn(f64) -> f64,
    job: &mut Job<'_>,
) -> Result<Vec<SessionNote>, AnalysisError> {
    if melody {
        let weight =
            |note: &Note| f64::from(note.amplitude) * (note.end_seconds - note.start_seconds);
        notes.sort_by(|a, b| weight(b).total_cmp(&weight(a)));
        let mut kept: Vec<Note> = Vec::new();
        for note in notes {
            job.cancellation.check()?;
            if !kept
                .iter()
                .any(|k| k.start_seconds < note.end_seconds && note.start_seconds < k.end_seconds)
            {
                kept.push(note);
            }
        }
        kept.sort_by(|a, b| a.start_seconds.total_cmp(&b.start_seconds));
        notes = kept;
    }
    let mut result: Vec<SessionNote> = Vec::new();
    for note in notes {
        job.cancellation.check()?;
        let start = beat_at(note.start_seconds.max(0.0));
        let end = beat_at(note.end_seconds).min(beats);
        if start < beats && (!melody || start < end) {
            if melody
                && let Some(previous) = result.last_mut()
                && previous.start + previous.length > start
            {
                previous.length = start - previous.start;
                if previous.start + previous.length > start {
                    previous.length = previous.length.next_down();
                }
            }
            let length = (end - start).max(0.05).min(beats - start);
            let velocity = f64::from(note.amplitude * 127.0)
                .round_ties_even()
                .clamp(1.0, 127.0)
                / 127.0;
            result.push(SessionNote {
                pitch: note.midi,
                start,
                length,
                velocity,
                articulation: 0,
            });
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
