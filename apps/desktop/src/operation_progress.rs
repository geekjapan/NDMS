// SPDX-License-Identifier: AGPL-3.0-only
// Modal and status-bar progress adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::time::Duration;

use eframe::egui::{self, Context, Ui};
use ndms_export::ExportProgress;

use crate::{Action, Desktop, files::ExportMode, theme};

pub(crate) fn fraction(completed: u64, total: u64) -> Option<f32> {
    (total != 0).then(|| (completed.min(total) as f64 / total as f64) as f32)
}

pub(crate) fn indicator(ui: &mut Ui, label: &str, progress: Option<f32>) {
    if let Some(progress) = progress {
        ui.label(label);
        ui.add(egui::ProgressBar::new(progress).show_percentage());
    } else {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(label);
        });
    }
}

pub(crate) fn show(
    ctx: &Context,
    id: &'static str,
    title: &str,
    (label, progress): (&str, Option<f32>),
    cancelling: Option<&str>,
    cancel_label: &str,
) -> bool {
    ctx.request_repaint_after(Duration::from_millis(80));
    egui::Modal::new(id.into())
        .show(ctx, |ui| {
            ui.set_width(390.0);
            ui.label(theme::strong(title, 21.0));
            if let Some(label) = cancelling {
                indicator(ui, label, None);
            } else {
                indicator(ui, label, progress);
            }
            ui.add_enabled(cancelling.is_none(), theme::quiet_button(cancel_label))
                .clicked()
        })
        .inner
}

impl Desktop {
    pub(super) fn operation_modal_active(&self) -> bool {
        self.export.is_some() || self.freeze.is_some() || self.analysis.converting()
    }

    pub(super) fn show_export_progress(&self, ctx: &Context, actions: &mut Vec<Action>) {
        let Some(export) = &self.export else { return };
        let language = self.settings.preview().ui_language();
        let tr = |label: &'static str| language.text(label);
        let (label, progress) = match export.progress() {
            ExportProgress::Preparing => (tr("Preparing export…").into(), None),
            ExportProgress::Rendering { completed, total } => {
                (tr("Rendering audio…").into(), fraction(completed, total))
            }
            ExportProgress::MeasuringPeak { completed, total } => (
                tr("Measuring audio peaks…").into(),
                fraction(completed, total),
            ),
            ExportProgress::Encoding { completed, total } => {
                (tr("Encoding audio…").into(), fraction(completed, total))
            }
            ExportProgress::Stem {
                number,
                count,
                completed,
                total,
            } => (
                format!("{} {number}/{count}", tr("Rendering stem")),
                fraction(completed, total),
            ),
            ExportProgress::Publishing => (tr("Finishing export…").into(), None),
        };
        let title = tr(match export.mode {
            ExportMode::Mix => "Exporting audio…",
            ExportMode::Stems => "Exporting stems…",
        });
        if show(
            ctx,
            "audio-export-progress",
            title,
            (&label, progress),
            export.cancelling().then(|| tr("Cancelling…")),
            tr("Cancel export"),
        ) {
            actions.push(Action::CancelExport);
        }
    }

    pub(super) fn show_audio_import_progress(&mut self, ui: &mut Ui, width: f32) -> bool {
        let decoding = self.browser.importing_audio();
        let label = if decoding {
            "Importing audio…"
        } else if self.workspace.as_ref().is_some_and(|workspace| {
            self.browser
                .processing_audio_import(&workspace.session)
                .is_some()
        }) {
            "Processing…"
        } else {
            return false;
        };
        let language = self.settings.preview().ui_language();
        ui.allocate_ui_with_layout(
            egui::vec2(width, 20.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                if decoding && ui.small_button(language.text("Cancel")).clicked() {
                    self.browser.cancel_audio_import(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                if ui.available_width() >= 95.0 {
                    ui.label(egui::RichText::new(language.text(label)).size(11.0));
                }
                let width = ui.available_width().min(90.0);
                if width > 0.0 {
                    if let Some(progress) = self.browser.audio_import_progress() {
                        ui.add(
                            egui::ProgressBar::new(progress)
                                .desired_width(width)
                                .show_percentage(),
                        );
                    } else {
                        ui.spinner();
                    }
                }
                ui.ctx().request_repaint_after(Duration::from_millis(32));
            },
        );
        true
    }
}

#[cfg(test)]
mod tests;
