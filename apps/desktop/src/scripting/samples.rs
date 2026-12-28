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
    pub(super) fn label(&self) -> String {
        format!("{} · {}", self.label, self.sample.name)
    }

    pub(super) fn audition(
        &self,
        playback: &mut crate::playback::Playback,
    ) -> Result<ndms_io::SamplePreview, ScriptError> {
        playback
            .start_sample_preview(
                self.sample.clone(),
                self.sample.audio.sample_rate,
                0,
                false,
                1.0,
            )
            .map_err(ScriptError::Rejected)
    }

    pub(super) fn attach(&self, run: ScriptRun) -> Result<ScriptRun, ScriptError> {
        let sample = self.sample.clone();
        run.with_sample_import(self.reference.clone(), sample.detected_root, move || {
            sample
                .prepare()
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
                .map_or("Metadata only".to_owned(), Selection::label),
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
        ui.small("The next run can request a preview on the active output after confirmation, place this sample in a vacant Session audio slot or load it into Sampler, Grain, a rack Sampler, a Rhythm voice or Chamber. The script receives no audio bytes or file paths.");
    }
}

#[cfg(all(
    test,
    any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    )
))]
mod tests {
    use super::super::{
        Intent, ScriptAction,
        tests::{fixture, wait_for_approval},
    };
    use super::*;
    use ndms_mcp::{ApprovedSampleCatalog, McpServer, Toolsets};
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires sibling ndms-script-host and its native sandbox"]
    fn f2315_reviewed_sample_preview_needs_confirmation_a_live_share_and_an_active_output() {
        let (_root, _, session) = fixture(
            br#"tool({can:'change',run(){
            return nota.preview_file({path:nota.search_samples({}).samples[0].path});
        }});"#,
        );
        let ctx = egui::Context::default();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        app.scripts_visible = true;
        let mut ws = crate::Workspace::new(session.document().clone(), &ctx, false);
        ws.assets.validation = Some(Ok(480_000));
        let stamp = ws.session.stamp();
        app.workspace = Some(ws);
        let dispatch = |app: &mut crate::Desktop, intent| {
            app.dispatch(crate::Action::Script(ScriptAction { stamp, intent }), &ctx);
        };
        dispatch(&mut app, Intent::Review(0));
        dispatch(&mut app, Intent::Approve);
        wait_for_approval(
            &mut app.scripts,
            &mut app.workspace.as_mut().unwrap().session,
            &ctx,
        );
        let catalog = ApprovedSampleCatalog::decode_script_snapshot(
            r#"[[{"id":"a1","name":"Sample 1","kind":"Unknown","bpm":0.0,"key":null,"duration_sec":0.1,"bpm_source":"Unknown","timbre":null}],0]"#,
        ).unwrap();
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
        server.set_sample_catalog(Some(catalog)).unwrap();
        let select = |app: &mut crate::Desktop| {
            let review = app.scripts.review.as_mut().unwrap();
            review.share_samples = Some(Arc::new(server.script_sample_publication().unwrap()));
            review.sample_import = Some(Selection {
                reference: "ndms-sample:a1".into(),
                label: "Sample 1".into(),
                sample: Arc::new(crate::analysis::SampleCandidate {
                    audio: Arc::new(ndms_media::Audio {
                        sample_rate: 48_000,
                        frames: vec![[0.25, -0.25]; 4800],
                    }),
                    right_input: None,
                    channels: 2,
                    name: "fixture.wav".into(),
                    detected_root: None,
                }),
            });
            dispatch(app, Intent::Run);
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.scripts.pending.is_some() {
                assert!(Instant::now() < deadline);
                app.scripts
                    .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(Err(error)) = &app.scripts.feedback {
                panic!("{error}");
            }
            let pending = app.scripts.confirmation.as_ref().unwrap();
            assert_eq!(
                pending.run.sample.as_ref().unwrap().label(),
                "Sample 1 · fixture.wav"
            );
            assert!(app.scripts.review.as_ref().unwrap().sample_import.is_none());
            pending.id
        };
        let id = select(&mut app);
        dispatch(&mut app, Intent::ResolveEdits { id, confirm: false });
        assert!(app.scripts.confirmation.is_none());
        let id = select(&mut app);
        dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
        assert!(
            matches!(app.scripts.feedback.as_ref(), Some(Err(error)) if error.contains("Connect an audio output"))
        );
        let id = select(&mut app);
        server.set_sample_catalog(None).unwrap();
        dispatch(&mut app, Intent::ResolveEdits { id, confirm: true });
        assert!(app.scripts.confirmation.is_none());
        assert!(app.scripts.review.as_ref().unwrap().audition.is_none());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().sample_files().count(), 0);
        assert!(!session.can_undo());
    }
}
