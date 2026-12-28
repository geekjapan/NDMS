// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement analysis flow adapted from Nota MainWindow.Convert.cs and MainWindow.Stems.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Context;
use ndms_analysis::{AnalysisError, Model, runtime_pin};
use ndms_session::{AudioAnalysisReceipt, ClipKind, ProjectSession, SessionError, Stamp, TrackId};

use crate::Desktop;

use super::{
    AnalysisPanel, Completed, Task,
    clip_midi::{MidiMode, transcribe_clip},
    clip_stems::separate_clip,
    jobs::Operation,
    mcp::ClipError,
};

#[derive(Clone, Copy)]
pub(crate) enum ClipAnalysis {
    Midi(MidiMode),
    Stems,
}

impl ClipAnalysis {
    fn operation(self) -> Operation {
        match self {
            Self::Midi(_) => Operation::Transcription,
            Self::Stems => Operation::Separation,
        }
    }

    fn error_title(self) -> &'static str {
        match self {
            Self::Midi(_) => "Could not convert audio to MIDI",
            Self::Stems => "Could not separate stems",
        }
    }

    fn stale_message(self) -> &'static str {
        match self {
            Self::Midi(_) => "The project changed while transcribing the audio clip.",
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
        let operation = kind.operation();
        let model = operation.model().expect("clip analysis requires a model");
        let Some(folder) = self.analysis.local_model_folder(model) else {
            if self.analysis.operation != operation {
                self.analysis.operation = operation;
                self.analysis.output = None;
                self.analysis.saved = None;
            }
            self.analysis_visible = true;
            self.status(match kind {
                ClipAnalysis::Midi(_) => "Select a folder with the pinned Basic Pitch model and runtime.",
                ClipAnalysis::Stems => "Select a folder with the pinned HTDemucs model and runtime, then retry from the clip menu.",
            });
            return;
        };
        let tempo = match kind {
            ClipAnalysis::Midi(mode) => match session.playback_tempo() {
                Ok(tempo) => Some((mode, tempo)),
                Err(error) => {
                    self.error(kind.error_title(), error);
                    return;
                }
            },
            ClipAnalysis::Stems => None,
        };
        self.analysis.start(ctx, Task::Clip(kind), move |job| {
            let result = match tempo {
                Some((mode, tempo)) => transcribe_clip(source, tempo, mode, &folder, job),
                None => separate_clip(source, &folder, job).map_err(ClipError::analysis),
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
    fn local_model_folder(&self, model: Model) -> Option<std::path::PathBuf> {
        self.assets
            .as_ref()
            .filter(|assets| {
                ndms_analysis::ONNX_ENABLED && runtime_pin().is_some() && assets.ready(model)
            })
            .map(|assets| assets.folder.clone())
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
