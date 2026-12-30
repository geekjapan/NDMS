// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};

use eframe::egui::{self, Context, Ui};
use ndms_project::PreparedAudio;
use ndms_session::{PadName, PadSample, PreparedSampleTarget, Stamp};

use super::{Completed, Desktop, decode_sample_within};
use crate::browser::{self, AudioDrop, BrowserAudio, ClipSample, kit_samples};
use crate::theme;

const REQUEST: &str = "rack-browser-sample";
/// All the files of one drop share this many frames.
const MAX_FRAMES: usize = 2 * PreparedAudio::MAX_VERIFIED_FRAMES;

#[derive(Clone)]
pub(super) struct RackSample {
    stamp: Stamp,
    target: PreparedSampleTarget,
    files: Vec<(u8, PathBuf)>,
}

/// Take a sample released on the pad. Several files fill this pad and the ones after it, up to
/// the last of its bank (RackCardView.Drum.cs:301-313). Returns the last pad to be filled.
pub(crate) fn drop_on(
    ui: &Ui,
    rect: egui::Rect,
    stamp: Stamp,
    target: PreparedSampleTarget,
    note: u8,
) -> Option<u8> {
    let paths = match browser::take_arrangement_audio_drop(ui, rect, rect) {
        Some((AudioDrop::Library(path) | AudioDrop::File(path), _)) => vec![path],
        Some((AudioDrop::Files(paths), _)) => paths,
        Some((AudioDrop::Factory(source), _)) => {
            kit_samples::Drop { source, target }.enqueue(ui.ctx());
            return Some(note);
        }
        Some((AudioDrop::Clip(_), _)) | None => {
            ClipSample::drop_on(ui, rect, target);
            let hovered = egui::DragAndDrop::has_payload_of_type::<BrowserAudio>(ui.ctx())
                || ui.input(|input| {
                    let mut files = input.raw.hovered_files.iter();
                    files.any(|file| file.path.as_deref().is_some_and(browser::supported))
                });
            if ui.is_enabled() && ui.rect_contains_pointer(rect) && hovered {
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    egui::Stroke::new(1.5, theme::color(theme::AMBER)),
                    egui::StrokeKind::Inside,
                );
            }
            return None;
        }
    };
    let bank_end = note + 15 - (note - 36) % 16;
    let files: Vec<_> = (note..=bank_end).zip(paths).collect();
    let last = files.last()?.0;
    let request = RackSample {
        stamp,
        target,
        files,
    };
    ui.data_mut(|data| data.insert_temp(REQUEST.into(), Some(request)));
    ui.ctx().request_repaint();
    Some(last)
}

impl RackSample {
    pub(super) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(REQUEST.into()).flatten())
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim().to_owned())
        .unwrap_or_default()
}

/// Decode what can be read. A file that cannot leaves its pad as it was.
fn decode(files: &[(u8, PathBuf)]) -> Result<Vec<PadSample>, String> {
    let mut remaining = MAX_FRAMES;
    let mut samples = Vec::with_capacity(files.len());
    let mut failure = None;
    for (note, path) in files {
        match decode_sample_within(path, remaining.min(PreparedAudio::MAX_VERIFIED_FRAMES)) {
            Ok(audio) => {
                remaining = remaining.saturating_sub(audio.audio().frames.len());
                samples.push(PadSample {
                    note: *note,
                    name: PadName::LocalFile(stem(path)),
                    audio,
                });
            }
            Err(error) => failure = failure.or(Some(error)),
        }
    }
    match failure {
        Some(error) if samples.is_empty() => Err(error),
        _ => Ok(samples),
    }
}

impl Desktop {
    pub(super) fn begin_rack_sample(
        &mut self,
        ctx: &Context,
        drop: RackSample,
    ) -> Result<(), String> {
        self.check_card_file_edit()?;
        if self.card_job.is_some()
            || self.strata_capture.is_some()
            || self.browser.importing_audio()
        {
            return Err("Another audio file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let label = drop.target.sample_label();
        let assignment = session
            .prepare_sample_assignment(drop.stamp, drop.target, 60, &label)
            .map_err(|error| error.to_string())?;
        self.start_card_job(ctx, false, move || {
            let samples = decode(&drop.files)?;
            let label = if samples.len() < drop.files.len() {
                "pads; some files could not be read"
            } else if drop.files.len() > 1 {
                "pads"
            } else {
                "rack sample"
            };
            let edit = assignment
                .prepare_named_pads(samples)
                .map_err(|error| error.to_string())?;
            Ok(Completed::Edit {
                expected: drop.stamp,
                applied_to: None,
                label,
                edit: Box::new(edit),
            })
        })?;
        self.status("Preparing the rack sample…");
        Ok(())
    }
}
