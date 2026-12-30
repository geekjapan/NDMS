// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};

use eframe::egui::{self, Context, Ui};
use ndms_session::{EditPreview, PreparedSampleAssignment, PreparedSampleTarget, Stamp};

use super::{Completed, Desktop, decode_sample, load_sample};
use crate::browser::{AUDIO_EXTENSIONS, BrowserAudio, ClipSample};
use crate::theme;

const REQUEST: &str = "rack-browser-sample";

#[derive(Clone)]
pub(super) struct RackSample {
    stamp: Stamp,
    target: PreparedSampleTarget,
    files: Vec<PathBuf>,
}

/// Takes a sample dragged from the Browser, or up to `pads` files from the system: the first
/// for this pad and one for each pad after it.
pub(crate) fn drop_on(
    ui: &Ui,
    rect: egui::Rect,
    stamp: Stamp,
    target: PreparedSampleTarget,
    pads: usize,
) {
    if !ui.is_enabled() {
        return;
    }
    let files = if let Some(mut files) = external_files(ui, rect) {
        files.truncate(pads);
        files
    } else if !ui.rect_contains_pointer(rect) {
        return;
    } else if let Some(file) = egui::DragAndDrop::payload::<BrowserAudio>(ui.ctx()) {
        ui.painter().rect_stroke(
            rect,
            2.0,
            egui::Stroke::new(1.5, theme::color(theme::AMBER)),
            egui::StrokeKind::Inside,
        );
        if !ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary)) {
            return;
        }
        egui::DragAndDrop::clear_payload(ui.ctx());
        vec![file.0.clone()]
    } else {
        ClipSample::drop_on(ui, rect, target);
        return;
    };
    let request = RackSample {
        stamp,
        target,
        files,
    };
    ui.data_mut(|data| data.insert_temp(REQUEST.into(), Some(request)));
    ui.ctx().request_repaint();
}

fn external_files(ui: &Ui, rect: egui::Rect) -> Option<Vec<PathBuf>> {
    let audio = |file: &egui::DroppedFile| file.path.as_deref().is_some_and(is_audio);
    if !ui.input(|input| input.raw.dropped_files.iter().any(audio)) {
        return None;
    }
    let point = crate::midi_drop::external_drop_position(ui)?;
    if !ui.clip_rect().intersect(rect).contains(point)
        || ui.ctx().layer_id_at(point) != Some(ui.layer_id())
    {
        return None;
    }
    Some(ui.input_mut(|input| {
        let files = &mut input.raw.dropped_files;
        files
            .extract_if(.., |file| audio(file))
            .filter_map(|file| file.path)
            .collect()
    }))
}

fn is_audio(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        AUDIO_EXTENSIONS
            .iter()
            .any(|kind| extension.eq_ignore_ascii_case(kind))
    })
}

impl RackSample {
    pub(super) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| data.remove_temp::<Option<Self>>(REQUEST.into()).flatten())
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
        let assignment = session
            .prepare_sample_assignment(drop.stamp, drop.target, 60, "Sample 1")
            .map_err(|error| error.to_string())?;
        self.start_card_job(ctx, false, move || {
            let (label, edit) = match drop.files.as_slice() {
                [file] => ("rack sample", load_sample(assignment, file)?),
                files => load_pads(assignment, files)?,
            };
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

/// A file that cannot be read leaves its pad as it was.
fn load_pads(
    assignment: PreparedSampleAssignment,
    files: &[PathBuf],
) -> Result<(&'static str, EditPreview), String> {
    let mut assets = Vec::with_capacity(files.len());
    let mut failure = None;
    for (above, file) in (0..).zip(files) {
        match decode_sample(file) {
            Ok(asset) => assets.push((above, asset)),
            Err(error) => failure = Some(error),
        }
    }
    let label = match failure {
        Some(error) if assets.is_empty() => return Err(error),
        Some(_) => "pads; some files could not be read",
        None => "pads",
    };
    assignment
        .prepare_pads(assets)
        .map(|(edit, _)| (label, edit))
        .map_err(|error| error.to_string())
}
