// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement analysis flow adapted from Nota MainWindow.Convert.cs and MainWindow.Stems.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Context;
use ndms_analysis::{AnalysisError, Model, runtime_pin};
use ndms_session::{
    AudioAnalysisReceipt, ClipId, ClipKind, ProjectSession, SessionError, Stamp, TrackId,
};

use crate::Desktop;

use super::{
    AnalysisPanel, Completed, Task,
    clip_drums::{DrumMidiMode, convert_drums_or_slices},
    clip_midi::{MidiMode, transcribe_clip},
    clip_stems::separate_clip,
    jobs::Operation,
    mcp::ClipError,
};

#[derive(Clone, Copy)]
pub(crate) enum ClipAnalysis {
    BasicPitch(MidiMode),
    LocalMidi(MidiMode),
    DrumMidi(DrumMidiMode),
    Stems,
}

/// An analysis that needs a model which is not installed yet.
pub(super) struct Waiting {
    generation: u64,
    clip: ClipId,
    kind: ClipAnalysis,
    model: Model,
}

impl ClipAnalysis {
    fn error_title(self) -> &'static str {
        match self {
            Self::BasicPitch(_) | Self::LocalMidi(_) | Self::DrumMidi(_) => {
                "Could not convert audio to MIDI"
            }
            Self::Stems => "Could not separate stems",
        }
    }

    fn stale_message(self) -> &'static str {
        match self {
            Self::BasicPitch(_) | Self::LocalMidi(_) => {
                "The project changed while transcribing the audio clip."
            }
            Self::DrumMidi(_) => "The project changed while converting the audio clip.",
            Self::Stems => "The project changed while separating the audio clip.",
        }
    }
}

impl Desktop {
    pub(crate) fn begin_clip_analysis(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        track: TrackId,
        index: usize,
        kind: ClipAnalysis,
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
        let session = &workspace.session;
        let source = match session.prepare_audio_clip_analysis(stamp, track, index) {
            Ok(source) => source,
            Err(error) => {
                self.error(kind.error_title(), error);
                return;
            }
        };
        let folder = match kind {
            ClipAnalysis::BasicPitch(_) => {
                let Some(folder) = self.analysis.local_model_folder(Model::BasicPitch) else {
                    if self.analysis.show_model_setup(Model::BasicPitch) {
                        self.wait_for_model(track, index, kind, Model::BasicPitch);
                    }
                    self.analysis_visible = true;
                    ctx.request_repaint();
                    return;
                };
                Some(folder)
            }
            ClipAnalysis::LocalMidi(_) | ClipAnalysis::DrumMidi(_) => None,
            ClipAnalysis::Stems => self.analysis.local_model_folder(Model::HtDemucs),
        }
        .map(std::path::Path::to_owned);
        if matches!(kind, ClipAnalysis::Stems) && folder.is_none() {
            if self.analysis.show_model_setup(Model::HtDemucs) {
                self.wait_for_model(track, index, kind, Model::HtDemucs);
                self.analysis_visible = true;
                ctx.request_repaint();
                return;
            }
            self.analysis.models.close();
            if self.analysis.operation != Operation::Separation {
                self.analysis.operation = Operation::Separation;
                self.analysis.output = None;
                self.analysis.saved = None;
            }
            self.analysis_visible = true;
            self.status("Select a folder with the pinned HTDemucs model and runtime, then retry from the clip menu.");
            return;
        }
        let tempo = match kind {
            ClipAnalysis::BasicPitch(_)
            | ClipAnalysis::LocalMidi(_)
            | ClipAnalysis::DrumMidi(_) => match session.playback_tempo() {
                Ok(tempo) => Some(tempo),
                Err(error) => {
                    self.error(kind.error_title(), error);
                    return;
                }
            },
            ClipAnalysis::Stems => None,
        };
        self.analysis.start(ctx, Task::Clip(kind), move |job| {
            let result = match (kind, tempo, folder) {
                (ClipAnalysis::BasicPitch(mode), Some(tempo), Some(folder)) => {
                    transcribe_clip(source, tempo, mode, Some(&folder), job)
                }
                (ClipAnalysis::LocalMidi(mode), Some(tempo), None) => {
                    transcribe_clip(source, tempo, mode, None, job)
                }
                (ClipAnalysis::DrumMidi(mode), Some(tempo), None) => {
                    convert_drums_or_slices(source, tempo, mode, job)
                }
                (ClipAnalysis::Stems, None, Some(folder)) => {
                    separate_clip(source, &folder, job).map_err(ClipError::analysis)
                }
                _ => unreachable!("clip analysis has its required inputs"),
            };
            match result {
                Ok(edit) => Ok(Completed::Clip(Box::new(edit))),
                Err(error @ AnalysisError::Asset(_)) => Ok(Completed::InvalidModelAssets(error)),
                Err(error) => Err(error.to_string()),
            }
        });
        if self.analysis.worker.is_none()
            && let Some(error) = self.analysis.error.take()
        {
            self.error(kind.error_title(), error);
        }
        ctx.request_repaint();
    }

    fn wait_for_model(&mut self, track: TrackId, index: usize, kind: ClipAnalysis, model: Model) {
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        self.analysis.waiting = session.and_then(|session| {
            Some(Waiting {
                generation: session.stamp().generation,
                clip: session.clip_id(track, ClipKind::Audio, index)?,
                kind,
                model,
            })
        });
    }

    /// Goes on with an analysis once the user has downloaded its model
    /// (MainWindow.Stems.cs:23, 87-97). Any other answer ends it.
    fn resume_clip_analysis(&mut self, ctx: &Context) {
        if self.analysis.worker.is_some() || self.analysis.dialog.is_some() {
            return;
        }
        let Some(waiting) = self.analysis.waiting.take() else {
            return;
        };
        if self.analysis.local_model_folder(waiting.model).is_none() {
            if self.analysis_visible && self.analysis.models.asks_for(waiting.model) {
                self.analysis.waiting = Some(waiting);
            }
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        let place = workspace.song.tracks.iter().find_map(|track| {
            let clips = (0..)
                .map_while(|index| workspace.session.clip_id(track.id, ClipKind::Audio, index));
            let index = clips.into_iter().position(|clip| clip == waiting.clip)?;
            Some((track.id, index))
        });
        if stamp.generation == waiting.generation
            && let Some((track, index)) = place
        {
            self.analysis.models.close();
            self.analysis_visible = false;
            self.begin_clip_analysis(ctx, stamp, track, index, waiting.kind);
        }
    }

    pub(crate) fn tick_clip_analysis(&mut self, ctx: &Context) {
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
        let Some((kind, result)) = self.analysis.finish_clip_analysis(&mut workspace.session)
        else {
            self.resume_clip_analysis(ctx);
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
                    self.show_devices_detail();
                }
                self.status(match kind {
                    ClipAnalysis::DrumMidi(DrumMidiMode::Drums | DrumMidiMode::PlaybackDrums) => {
                        format!("Converted {notes} hits to a new Drum Rack track.")
                    }
                    ClipAnalysis::DrumMidi(DrumMidiMode::Slice | DrumMidiMode::PlaybackSlice) => {
                        format!("Created a Drum Rack track with {notes} slices.")
                    }
                    _ => format!("Converted {notes} notes to a new MIDI track."),
                });
            }
            Ok(AudioAnalysisReceipt::Stems { group, .. }) => {
                self.revision_changed(ctx);
                if let Some(workspace) = &mut self.workspace {
                    workspace.arrangement.select_added_track(group);
                }
                self.status("Separated the audio clip into four stems.");
            }
            Err(error) => self.error(kind.error_title(), error),
        }
    }
}

impl AnalysisPanel {
    pub(crate) fn can_transcribe(&self) -> bool {
        self.local_model_folder(Model::BasicPitch).is_some()
    }

    fn local_model_folder(&self, model: Model) -> Option<&std::path::Path> {
        self.assets
            .as_ref()
            .filter(|assets| {
                ndms_analysis::ONNX_ENABLED && runtime_pin().is_some() && assets.ready(model)
            })
            .map(|assets| assets.folder.as_path())
    }

    pub(super) fn finish_clip_analysis(
        &mut self,
        session: &mut ProjectSession,
    ) -> Option<(ClipAnalysis, Result<AudioAnalysisReceipt, String>)> {
        self.poll_worker();
        self.clip_edit.take().map(|(kind, result)| {
            let committed = result.and_then(|edit| {
                let receipt = edit.receipt();
                edit.commit(session).map_err(|error| match error {
                    SessionError::Stale { .. } => kind.stale_message().into(),
                    _ => error.to_string(),
                })?;
                Ok(receipt)
            });
            (kind, committed)
        })
    }
}
