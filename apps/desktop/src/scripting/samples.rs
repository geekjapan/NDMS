// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui;
use ndms_mcp::SamplePublication;
use ndms_scripts::{ScriptError, ScriptRun};

pub(super) fn attach(
    run: ScriptRun,
    scope: Option<&Arc<SamplePublication>>,
) -> Result<ScriptRun, ScriptError> {
    let Some(scope) = scope else {
        return Ok(run);
    };
    let catalog = scope
        .catalog()
        .ok_or(ScriptError::Input("sample catalog is no longer shared"))?;
    let scope = Arc::downgrade(scope);
    run.with_shared_samples(catalog.encode_script_snapshot()?, move || {
        scope.upgrade().is_some_and(|scope| scope.is_current())
    })
}

pub(super) struct Selection {
    reference: String,
    label: String,
    sample: Arc<crate::analysis::SampleCandidate>,
}

impl Selection {
    pub(super) fn attach(self, run: ScriptRun) -> Result<ScriptRun, ScriptError> {
        run.with_sample_import(self.reference, self.sample.detected_root, move || {
            ndms_project::PreparedAudio::stage(self.sample.audio.clone(), self.sample.channels)
                .map_err(|_| ScriptError::Input("could not stage the approved sample"))
        })
    }
}

pub(super) fn choose(
    ui: &mut egui::Ui,
    scope: &SamplePublication,
    analysis: &crate::analysis::AnalysisPanel,
    selection: &mut Option<Selection>,
) {
    let Some(catalog) = scope.catalog() else {
        *selection = None;
        return;
    };
    egui::ComboBox::from_label("Sample assignment · next run only")
        .selected_text(
            selection
                .as_ref()
                .map_or("Metadata only".to_owned(), |item| {
                    format!("{} · {}", item.label, item.sample.name)
                }),
        )
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(selection.is_none(), "Metadata only")
                .clicked()
            {
                *selection = None;
            }
            for reference in analysis.mcp_audition_references() {
                let Some(sample) = analysis.mcp_audition_candidate(&reference) else {
                    continue;
                };
                let Ok(info) = catalog
                    .query_metadata("get_sample_info", serde_json::json!({"path": reference}))
                else {
                    continue;
                };
                let Some(label) = info["name"].as_str() else {
                    continue;
                };
                if ui
                    .selectable_label(
                        selection.as_ref().is_some_and(|s| s.reference == reference),
                        format!("{label} · {}", sample.name),
                    )
                    .clicked()
                {
                    *selection = Some(Selection {
                        reference,
                        label: label.to_owned(),
                        sample,
                    });
                }
            }
        });
    if selection.is_some() {
        ui.small("The next run can place this sample in a vacant Session audio slot or load it into Sampler, Grain, a rack Sampler, a Rhythm voice or Chamber. The script receives no audio bytes or file paths.");
    }
}
