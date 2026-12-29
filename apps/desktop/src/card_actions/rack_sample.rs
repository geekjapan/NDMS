// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use eframe::egui::{self, Context, Ui};
use ndms_session::{PreparedSampleTarget, Stamp};

use super::{Completed, Desktop, load_sample};
use crate::browser::{BrowserAudio, ClipSample};
use crate::theme;

const REQUEST: &str = "rack-browser-sample";

#[derive(Clone)]
pub(super) struct RackSample {
    stamp: Stamp,
    target: PreparedSampleTarget,
    path: PathBuf,
}

pub(crate) fn drop_on(ui: &Ui, rect: egui::Rect, stamp: Stamp, target: PreparedSampleTarget) {
    if !ui.is_enabled() || !ui.rect_contains_pointer(rect) {
        return;
    }
    let Some(file) = egui::DragAndDrop::payload::<BrowserAudio>(ui.ctx()) else {
        ClipSample::drop_on(ui, rect, target);
        return;
    };
    ui.painter().rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.5, theme::color(theme::AMBER)),
        egui::StrokeKind::Inside,
    );
    if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary)) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        let request = RackSample {
            stamp,
            target,
            path: file.0.clone(),
        };
        ui.data_mut(|data| data.insert_temp(REQUEST.into(), Some(request)));
        ui.ctx().request_repaint();
    }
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
            load_sample(assignment, &drop.path).map(|edit| Completed::Edit {
                expected: drop.stamp,
                applied_to: None,
                label: "rack sample",
                edit: Box::new(edit),
            })
        })?;
        self.status("Preparing the rack sample…");
        Ok(())
    }
}
