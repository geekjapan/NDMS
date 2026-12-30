// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::Arc;

#[cfg(unix)]
use crate::mcp_host::mosaic_packs::generated::{self, Destination, GeneratedWrite};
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
    egui::ComboBox::from_label(loc("Sample assignment · next run only"))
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
        ui.small(loc("The next run can request a preview on the active output after confirmation, place this sample in a vacant Session audio slot or load it into Sampler, Grain, a rack Sampler, a Rhythm voice or Chamber. The script receives no audio bytes or file paths."));
    }
}

type MultisampleAccess = Box<dyn Fn() -> bool + Send + Sync>;

pub(super) struct MultisampleSelection {
    stamp: ndms_session::Stamp,
    sources: Vec<ndms_mcp::MultisampleSource>,
    access: MultisampleAccess,
    #[cfg(unix)]
    destination: Option<std::sync::Weak<Destination>>,
}

pub(super) struct MultisampleReview {
    pub(super) preset_paths: Option<[String; 2]>,
}

impl MultisampleSelection {
    pub(super) fn review(&self) -> MultisampleReview {
        #[cfg(unix)]
        let preset_paths = self
            .destination
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .map(|destination| {
                [
                    destination.samples_path().display().to_string(),
                    destination.presets_path().display().to_string(),
                ]
            });
        #[cfg(not(unix))]
        let preset_paths = None;
        MultisampleReview { preset_paths }
    }

    pub(super) fn attach(
        self,
        stamp: ndms_session::Stamp,
        run: ScriptRun,
    ) -> Result<ScriptRun, ScriptError> {
        if self.stamp != stamp {
            return Err(ScriptError::Input(
                "the project changed after selecting the samples",
            ));
        }
        let Self {
            stamp,
            sources,
            access,
            #[cfg(unix)]
            destination,
        } = self;
        #[cfg(unix)]
        let (preset_collection, work_destination) = (
            destination.as_ref().map(|_| generated::collection_name()),
            destination.clone(),
        );
        #[cfg(not(unix))]
        let preset_collection = None;
        let current = move || {
            #[cfg(unix)]
            if destination
                .as_ref()
                .is_some_and(|destination| destination.strong_count() == 0)
            {
                return false;
            }
            access()
        };
        run.with_multisample_collection(stamp, current, move |cancelled| {
            let catalog = ndms_mcp::ScriptMultisampleCatalog::capture(
                &sources,
                preset_collection.clone(),
                cancelled,
            )
            .map_err(ScriptError::Input)?;
            let snapshot = serde_json::to_string(&catalog)?;
            Ok((
                snapshot,
                Box::new(move |args, cancelled| {
                    let (preset, report, generated) = catalog
                        .prepare(args, &sources, cancelled)
                        .map_err(ScriptError::Rejected)?;
                    #[cfg(unix)]
                    let publish = if generated.is_empty() {
                        None
                    } else {
                        let destination = work_destination
                            .as_ref()
                            .and_then(std::sync::Weak::upgrade)
                            .ok_or(ScriptError::Input(
                                "reviewed multisample preset folders changed",
                            ))?;
                        let collection = preset_collection.as_deref().ok_or(ScriptError::Input(
                            "review the selected preset folders first",
                        ))?;
                        let files = GeneratedWrite::stage_named(
                            (*destination).clone(),
                            &generated,
                            collection,
                            cancelled,
                        )
                        .map_err(|_| {
                            ScriptError::Input("could not stage the multisample presets")
                        })?;
                        let expected = report["presets"].clone();
                        let publish = move || {
                            let (receipts, keep) = files.publish().map_err(|_| {
                                ScriptError::Input("could not publish the multisample presets")
                            })?;
                            if serde_json::json!(receipts) != expected {
                                return Err(ScriptError::Input(
                                    "multisample preset receipts changed",
                                ));
                            }
                            Ok(Box::new(keep) as Box<dyn FnOnce()>)
                        };
                        Some(Box::new(publish) as _)
                    };
                    #[cfg(not(unix))]
                    let publish = {
                        debug_assert!(generated.is_empty());
                        None
                    };
                    Ok((preset, report, publish))
                }),
            ))
        })
    }

    pub(super) fn choose(
        ui: &mut egui::Ui,
        scope: Option<&SamplePublication>,
        analysis: &crate::analysis::AnalysisPanel,
        stamp: ndms_session::Stamp,
        selection: &mut Option<Self>,
        #[cfg(unix)] destination: Option<&Arc<Destination>>,
    ) {
        if selection.as_ref().is_some_and(|selection| {
            selection.stamp != stamp
                || !(selection.access)()
                || selection
                    .sources
                    .iter()
                    .any(|source| analysis.mcp_sample_candidate(&source.reference).is_none())
        }) {
            *selection = None;
        }
        ui.collapsing(loc("Multisample collection · next run only"), |ui| {
            ui.small(concat!(
                "Call nota.create_multisample with folder 'published-samples'. ",
                "Return the dry-run result to inspect the proposal here."
            ));
            let Some((scope, (revision, references))) = scope.and_then(|scope| {
                scope
                    .multisample_references(stamp)
                    .map(|found| (scope, found))
            }) else {
                ui.label(concat!(
                    "Enable Library and Instruments for local MCP. In Audio analysis, enable ",
                    "Keep candidate audio for reviewed MCP loading before comparing samples. ",
                    "Choose Share candidates, then enable Review approved sample loading requests."
                ));
                return;
            };
            if references.len() > ndms_mcp::MAX_SCRIPT_MULTISAMPLE_SOURCES {
                ui.label(format!(
                    "Compare and share {} samples or fewer.",
                    ndms_mcp::MAX_SCRIPT_MULTISAMPLE_SOURCES
                ));
                return;
            }
            let Some(candidates) = references
                .iter()
                .map(|reference| analysis.mcp_sample_candidate(reference))
                .collect::<Option<Vec<_>>>()
            else {
                ui.label(concat!(
                    "The collection is unavailable. ",
                    "Enable sample loading requests and share the candidates again."
                ));
                return;
            };
            ui.label(format!("{} published samples", candidates.len()));
            egui::ScrollArea::vertical()
                .max_height(130.)
                .show(ui, |ui| {
                    for candidate in &candidates {
                        ui.label(&candidate.name);
                    }
                });
            let mut share = selection.is_some();
            if ui
                .checkbox(&mut share, "Use this collection for the next script run")
                .changed()
            {
                let scope = scope.clone();
                *selection = share.then(|| Self {
                    stamp,
                    sources: references
                        .iter()
                        .zip(candidates)
                        .map(|(reference, candidate)| ndms_mcp::MultisampleSource {
                            reference: reference.clone(),
                            name: candidate.name.clone(),
                            audio: candidate.audio.clone(),
                            channels: candidate.channels,
                        })
                        .collect(),
                    access: Box::new(move || {
                        scope.multisample_references(stamp).is_some_and(
                            |(current_revision, current_refs)| {
                                current_revision == revision && current_refs == references
                            },
                        )
                    }),
                    #[cfg(unix)]
                    destination: None,
                });
            }
            #[cfg(unix)]
            if let Some(selected) = selection.as_mut() {
                let Some(destination) = destination else {
                    if selected.destination.is_some() {
                        ui.small(loc(
                            "Preset folders changed. Select the collection again to continue.",
                        ));
                    }
                    return;
                };
                let mut save = selected.destination.is_some();
                if ui
                    .checkbox(
                        &mut save,
                        "Allow this run to stage generated Mosaic presets",
                    )
                    .on_hover_text(loc(
                        "Review and confirm the preset destinations before the run applies.",
                    ))
                    .changed()
                {
                    selected.destination = save.then(|| Arc::downgrade(destination));
                }
            }
        });
    }
}

pub(super) fn show_multisample_proposal(ui: &mut egui::Ui, result: &serde_json::Value) {
    let Some((verdict, instruments)) = result["octaveVerdict"]
        .as_str()
        .zip(result["instruments"].as_array())
        .filter(|_| result["trackId"] == -1)
    else {
        return;
    };
    let limit = ndms_mcp::MAX_SCRIPT_MULTISAMPLE_SOURCES;
    let mut count = 0;
    if verdict.len() > 255
        || instruments.len() > limit
        || instruments.iter().any(|instrument| {
            let Some((name, rows)) = instrument["name"]
                .as_str()
                .zip(instrument["rows"].as_array())
            else {
                return true;
            };
            count += rows.len();
            name.is_empty()
                || count > limit
                || instrument["gaps"].as_array().is_none_or(|gaps| {
                    gaps.len() > 128
                        || gaps
                            .iter()
                            .any(|gap| gap.as_str().is_none_or(|note| note.len() > 8))
                })
                || rows.iter().any(|row| {
                    row["file"].as_str().is_none_or(|name| name.len() > 255)
                        || row["note"].as_str().is_none_or(|note| note.len() > 8)
                        || row["layer"].as_str().is_none_or(|layer| layer.len() > 255)
                        || row["rr"].as_u64().is_none()
                        || !row["release"].is_boolean()
                })
        })
    {
        return;
    }

    egui::CollapsingHeader::new(format!("Multisample proposal · {count} files"))
        .default_open(true)
        .show(ui, |ui| {
            ui.label(super::display_source(verdict));
            egui::ScrollArea::vertical()
                .id_salt("script-multisample-proposal")
                .max_height(180.)
                .show(ui, |ui| {
                    for instrument in instruments {
                        let name = instrument["name"].as_str().unwrap();
                        let end = name.floor_char_boundary(name.len().min(255));
                        ui.strong(super::display_source(&name[..end]));
                        let gaps = instrument["gaps"].as_array().unwrap();
                        if !gaps.is_empty() {
                            let missing = gaps
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.label(format!("Gaps · {}", super::display_source(&missing)));
                        }
                        for row in instrument["rows"].as_array().unwrap() {
                            let note = row["note"].as_str().unwrap();
                            let file = row["file"].as_str().unwrap();
                            let layer = row["layer"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("default");
                            let kind = if row["release"] == true {
                                "release"
                            } else {
                                "attack"
                            };
                            let label = format!(
                                "{} · {kind} · layer {} · RR {} · {}",
                                super::display_source(note),
                                super::display_source(layer),
                                row["rr"],
                                super::display_source(file)
                            );
                            ui.add(egui::Label::new(label).wrap());
                        }
                    }
                });
            if ui.button(loc("Copy full proposal")).clicked() {
                ui.ctx().copy_text(result.to_string());
            }
        });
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

    #[test]
    #[ignore = "requires sibling ndms-script-host and its native sandbox"]
    fn f2315_reviewed_multisample_preview_and_apply_are_local_and_atomic() {
        use ndms_mcp::MultisampleSource;
        use ndms_scripts::ScriptTransport;
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

        let (_root, _, mut session) = fixture(br#"
            tool({can:'change', run({mode}) {
                const available = nota.list().find(row => row.name === 'create_multisample');
                if (!available) return { available: false };
                if (available.safety !== 'change') throw Error('incorrect safety');
                if (!nota.describe('create_multisample').properties.edgeStretch) throw Error('missing schema');
                const folder = mode === 'path' ? '/synthetic-private' : 'published-samples';
                const preview = nota.create_multisample({folder, octave:'C3'});
                if (mode.endsWith('preview')) return preview;
                const mapped = nota.create_multisample({
                    folder,
                    dryRun:false,
                    instrument:preview.instruments[0].name,
                    octave:'C4',
                    edgeStretch:3,
                    trackId:mode === 'wrong track' ? nota.get_overview().tracks[0].id : -1,
                    savePresets:mode.startsWith('save')
                });
                const afterApply = nota.create_multisample({folder, octave:'C3'});
                if (mode === 'twice') {
                    nota.create_multisample({folder, dryRun:false});
                }
                const summary = nota.set_mosaic_zone({trackId:mapped.trackId,zone:0,root:'65'});
                nota.set_tempo({bpm:113});
                if (mode === 'error') throw Error('abort whole run');
                return {mapped, afterApply, summary};
            }});"#);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type":0,"name":"Audio"}]);
        session.replace(session.document().with_manifest(manifest).unwrap());
        use egui::accesskit::{Action, ActionRequest, NodeId};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut panel = super::super::ScriptPanel::default();
        let analysis = crate::analysis::AnalysisPanel::default();
        let frame = |panel: &mut super::super::ScriptPanel,
                     session: &ndms_session::ProjectSession,
                     click: Option<NodeId>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640., 1100.),
                    )),
                    events: click
                        .map(|target| {
                            egui::Event::AccessKitActionRequest(ActionRequest {
                                action: Action::Click,
                                target,
                                data: None,
                            })
                        })
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        panel.show(ui, session, false, None, &analysis, None);
                    });
                },
            )
        };
        panel.sync_project(&session);
        let transport = ScriptTransport::default();
        for intent in [Intent::Review(0), Intent::Approve] {
            panel.handle(intent, &mut session, &ctx, transport).unwrap();
        }
        wait_for_approval(&mut panel, &mut session, &ctx);
        let first = frame(&mut panel, &session, None);
        let header = first
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some("Multisample collection · next run only"))
            .expect("unavailable collection remains discoverable")
            .0;
        let opened = frame(&mut panel, &session, Some(header));
        let labels = opened.platform_output.accesskit_update.unwrap().nodes;
        for text in [
            "published-samples",
            "Keep candidate audio for reviewed MCP loading",
            "Share candidates",
            "Review approved sample loading requests",
        ] {
            assert!(
                labels.iter().any(|(_, node)| {
                    node.label()
                        .or(node.value())
                        .is_some_and(|label| label.contains(text))
                }),
                "{text}"
            );
        }
        let before = session.document().manifest().clone();
        let audio = Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25]; 256],
        });

        #[cfg(unix)]
        let shelf_root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let shelf = Destination::synthetic(shelf_root.path());
        for mode in [
            "unshared",
            "preview",
            "large preview",
            "path",
            "twice",
            "wrong track",
            "save without folders",
            "error",
            "reject",
            "revoked",
            "apply",
            #[cfg(unix)]
            "save reject",
            #[cfg(unix)]
            "save stale",
            #[cfg(unix)]
            "save missing",
            #[cfg(unix)]
            "save",
        ] {
            let stamp = session.stamp();
            #[cfg(unix)]
            panel.sync_multisample_destination(
                matches!(mode, "save" | "save reject" | "save stale" | "save missing")
                    .then(|| shelf.clone()),
            );
            #[cfg(unix)]
            let destination = panel.multisample_destination.as_ref().map(Arc::downgrade);
            let current = Arc::new(AtomicBool::new(true));
            let review = panel.review.as_mut().unwrap();
            review.arguments = serde_json::json!({ "mode": mode }).to_string();
            if mode != "unshared" {
                let live = current.clone();
                let names: Vec<String> = if mode == "large preview" {
                    (0..32)
                        .map(|index| format!("Reed_{}_n{:03}.wav", "long".repeat(55), 48 + index))
                        .collect()
                } else {
                    [
                        "Fixture_C4_soft_rr1.wav".into(),
                        "Fixture_G4_soft_rr2.wav".into(),
                    ]
                    .into()
                };
                let sources = names
                    .into_iter()
                    .enumerate()
                    .map(|(index, name)| MultisampleSource {
                        reference: format!("ndms-sample:f{index}"),
                        name,
                        audio: audio.clone(),
                        channels: 2,
                    })
                    .collect();
                review.multisample = Some(MultisampleSelection {
                    stamp,
                    sources,
                    access: Box::new(move || live.load(Relaxed)),
                    #[cfg(unix)]
                    destination,
                });
            }
            panel
                .handle(Intent::Run, &mut session, &ctx, transport)
                .unwrap();
            assert!(panel.review.as_ref().unwrap().multisample.is_none());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
            while panel.pending.is_some() {
                assert!(std::time::Instant::now() < deadline);
                panel.poll(&mut session, &ctx);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert_eq!(session.stamp(), stamp, "{mode}");
            assert_eq!(session.document().manifest(), &before, "{mode}");
            assert!(!session.can_undo(), "{mode}");
            let outcome = panel.feedback.as_ref();
            match mode {
                "unshared" | "preview" => {
                    assert!(panel.confirmation.is_none());
                    let result = &outcome.unwrap().as_ref().unwrap().outcome.result;
                    if mode == "preview" {
                        assert_eq!(result["trackId"], -1);
                        assert_eq!(result["octaveShift"], 12);
                        assert_eq!(result["instruments"][0]["roots"], 2);
                        assert_eq!(result["instruments"][0]["roundRobin"], 2);
                        assert_eq!(result["instruments"][0]["rows"][0]["note"], "C5");
                    } else {
                        assert_eq!(result["available"], false);
                    }
                }
                "large preview" => {
                    assert!(panel.confirmation.is_none());
                    let result = outcome
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .outcome
                        .result
                        .to_string();
                    assert!(result.len() > super::super::OUTPUT_LIMIT);
                    let rendered = frame(&mut panel, &session, None);
                    let nodes = rendered.platform_output.accesskit_update.unwrap().nodes;
                    assert!(nodes.iter().any(|(_, node)| {
                        node.label().or(node.value()).is_some_and(|label| {
                            label.contains(" · layer ") && label.contains(" · RR ")
                        })
                    }));
                    assert!(nodes.iter().any(|(_, node)| node.label().or(node.value())
                        == Some("Output shortened to 8 KiB.")));
                    assert!(
                        nodes.iter().any(
                            |(_, node)| node.label() == Some("Multisample proposal · 32 files")
                        )
                    );
                    let button = nodes
                        .into_iter()
                        .find(|(_, node)| node.label() == Some("Copy full proposal"))
                        .expect("full proposal is available in Scripts")
                        .0;
                    let copied = frame(&mut panel, &session, Some(button));
                    assert!(copied.platform_output.commands.iter().any(|command| {
                        matches!(command, egui::OutputCommand::CopyText(text) if text == &result)
                    }));
                }
                "path" | "wrong track" | "save without folders" | "error" | "twice" => {
                    assert!(panel.confirmation.is_none(), "{mode}");
                    assert!(matches!(outcome, Some(Err(_))), "{mode}");
                    if mode == "twice" {
                        assert!(
                            outcome
                                .unwrap()
                                .as_ref()
                                .err()
                                .unwrap()
                                .contains("only one multisample apply is permitted")
                        );
                    }
                }
                _ => {
                    let pending = panel.confirmation.as_ref().unwrap_or_else(|| {
                        panic!(
                            "{mode} confirmation missing: {:?}",
                            outcome.and_then(|outcome| outcome.as_ref().err())
                        )
                    });
                    let (track, zones) = pending.staged.mosaic_destination().unwrap();
                    let id = pending.id;
                    assert_eq!(
                        pending.staged.saves_multisample_presets(),
                        mode.starts_with("save")
                    );
                    assert_eq!(zones, 2);
                    assert!(session.track_index(track).is_none());
                    if mode == "revoked" {
                        current.store(false, Relaxed);
                    }
                    #[cfg(unix)]
                    if mode == "save missing" {
                        let dir = std::fs::read_dir(shelf.samples_path())
                            .unwrap()
                            .next()
                            .unwrap()
                            .unwrap()
                            .path();
                        std::fs::remove_file(dir.join("01-01.wav")).unwrap();
                    }
                    #[cfg(unix)]
                    if mode == "save stale" {
                        panel.sync_multisample_destination(None);
                    }
                    let result = panel.handle(
                        Intent::ResolveEdits {
                            id,
                            confirm: !mode.ends_with("reject"),
                        },
                        &mut session,
                        &ctx,
                        transport,
                    );
                    assert!(panel.confirmation.is_none());
                    if matches!(mode, "apply" | "save") {
                        result.unwrap();
                        let result = &panel
                            .feedback
                            .as_ref()
                            .unwrap()
                            .as_ref()
                            .unwrap()
                            .outcome
                            .result;
                        assert_eq!(result["mapped"]["trackId"], u64::from(track));
                        assert_eq!(result["mapped"]["octaveShift"], 0);
                        assert_eq!(result["afterApply"]["trackId"], -1);
                        assert_eq!(result["afterApply"]["octaveShift"], 12);
                        assert_eq!(
                            result["afterApply"]["instruments"][0]["rows"][0]["note"],
                            "C5"
                        );
                        assert!(result["summary"].as_str().is_some());
                        assert!(!result.to_string().contains("ndms-sample:"));
                        let snapshot = session.script_mosaic_snapshot(track, 131072).unwrap();
                        assert!(
                            snapshot.lines().any(|zone| ["root=65", "klo=57", "khi=63"]
                                .iter()
                                .all(|field| zone
                                    .split_ascii_whitespace()
                                    .any(|token| token == *field))),
                            "{snapshot}"
                        );
                        #[cfg(unix)]
                        let receipt = (mode == "save").then(|| {
                            let receipts = result["mapped"]["presets"].as_array().unwrap();
                            assert_eq!(receipts.len(), 1);
                            let relative = receipts[0].as_str().unwrap();
                            assert!(ndms_mcp::valid_mosaic_sample_path(relative));
                            let file = shelf.presets_path().join(relative);
                            let document: ndms_mcp::MosaicPresetDocument =
                                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                            assert_eq!(document.display_name, "fixture");
                            file
                        });
                        let after = session.document().manifest().clone();
                        assert_eq!(after["transport"]["bpm"], 113.);
                        let undo = session.undo(session.stamp()).unwrap();
                        assert_eq!(session.document().manifest(), &before);
                        assert!(!session.can_undo());
                        #[cfg(unix)]
                        if let Some(file) = receipt {
                            assert!(file.is_file());
                            assert!(panel.take_generated_multisample());
                        }
                        let redo = session.redo(undo).unwrap();
                        assert_eq!(session.document().manifest(), &after);
                        session.undo(redo).unwrap();
                    } else {
                        assert!(result.is_err(), "{mode}");
                        assert_eq!(session.stamp(), stamp);
                        assert!(!session.can_undo());
                        #[cfg(unix)]
                        if mode.starts_with("save") {
                            assert_eq!(std::fs::read_dir(shelf.samples_path()).unwrap().count(), 0);
                            assert_eq!(std::fs::read_dir(shelf.presets_path()).unwrap().count(), 0);
                        }
                    }
                }
            }
        }
    }
    use std::time::{Duration, Instant};

    #[test]
    fn f2315_rhythm_preview_prepares_pcm_off_thread_and_discards_stale_requests() {
        use super::super::{Completion, CompletionEffect};
        use ndms_scripts::{Fingerprint, RunResult};
        use serde_json::json;

        let ctx = egui::Context::default();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":12}}]
            }))
            .unwrap();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.scripts_visible = true;
        app.show_welcome = false;
        app.workspace = Some(crate::Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let action = ndms_mcp::RhythmAudition {
            track: session.track_id(0).unwrap(),
            voice: 0,
            velocity: 0.8,
        };
        let audio = crate::playback::render_rhythm_preview(&ctx, session, action)
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(audio.sample_rate, 48_000);
        assert!(audio.frames.iter().any(|frame| frame[0].abs() > 0.001));
        assert!(
            crate::playback::render_rhythm_preview(
                &ctx,
                session,
                ndms_mcp::RhythmAudition { voice: 8, ..action }
            )
            .is_err()
        );
        let source = Fingerprint::of("tool({can:'change',run(){}});").unwrap();
        app.scripts.sync_project(session);
        let stage = |app: &mut crate::Desktop| {
            let (sender, pcm) = std::sync::mpsc::channel();
            app.scripts.feedback = Some(Ok(Completion {
                outcome: RunResult {
                    stamp,
                    fingerprint: source,
                    draft: None,
                    result: json!("played Kick"),
                    log: vec![],
                    warnings: vec![],
                },
                effect: CompletionEffect::PreparingVoice {
                    stamp,
                    epoch: app.playback.transport_epoch,
                    source,
                    pcm,
                },
            }));
            sender
        };
        let sender = stage(&mut app);
        app.scripts.suspend_interaction();
        assert!(
            !app.scripts.busy()
                && sender
                    .send(Ok(ndms_media::Audio {
                        sample_rate: 48000,
                        frames: vec![]
                    }))
                    .is_err()
        );
        let sender = stage(&mut app);
        app.dispatch(
            crate::Action::Script(ScriptAction {
                stamp,
                intent: Intent::Cancel,
            }),
            &ctx,
        );
        assert!(
            !app.scripts.busy()
                && sender
                    .send(Ok(ndms_media::Audio {
                        sample_rate: 48000,
                        frames: vec![]
                    }))
                    .is_err()
        );
        let _sender = stage(&mut app);
        app.scripts_visible = false;
        app.poll_script_voice(&ctx);
        assert!(!app.scripts.busy(), "a closed pane discards the voice");
        app.scripts_visible = true;
        // The pane stays beside an editor that fills the body. Nota keeps it in the side area,
        // outside the body (MainWindow.axaml 499-503, Shell/BodyLayout.cs 103-109).
        app.clip_maximized = true;
        let sender = stage(&mut app);
        app.poll_script_voice(&ctx);
        assert!(app.scripts.busy());
        app.clip_maximized = false;
        app.poll_script_voice(&ctx);
        assert!(app.scripts.busy());
        sender.send(Ok(audio)).unwrap();
        app.playback.transport_epoch += 1;
        app.poll_script_voice(&ctx);
        assert!(
            matches!(&app.scripts.feedback, Some(Err(error)) if error.contains("project or output changed"))
        );
        assert!(!app.scripts.busy());
    }

    #[test]
    #[ignore = "requires sibling ndms-script-host and its native sandbox"]
    fn f2315_rhythm_audition_requires_owner_confirmation_and_an_active_output() {
        use super::super::playback_prompt;
        use serde_json::json;
        let (_root, _, session) = fixture(
            br#"tool({can:'change',run(){
            const trackId=nota.get_overview().tracks[0].id;
            return nota.audition_rhythm_voice({trackId,voice:'bd',velocity:0.75});
        }});"#,
        );
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"] = json!([{"type":1,"instrument":{"kind":12}}]);
        let doc = session.document().with_manifest(manifest).unwrap();
        let ctx = egui::Context::default();
        let mut app = crate::Desktop::empty(None, Vec::new());
        app.scripts_visible = true;
        app.show_welcome = false;
        let mut ws = crate::Workspace::new(doc, &ctx, false);
        ws.assets.validation = Some(Ok(0));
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
        for confirm in [false, true] {
            dispatch(&mut app, Intent::Run);
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.scripts.pending.is_some() {
                assert!(Instant::now() < deadline);
                app.scripts
                    .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(Err(error)) = &app.scripts.feedback {
                panic!("{error}")
            }
            let pending = app.scripts.confirmation.as_ref().unwrap();
            let request = pending.staged.transport_action().unwrap();
            let prompt = playback_prompt(&app.workspace.as_ref().unwrap().session, request).0;
            assert!(
                prompt.contains("Kick") && prompt.contains("track 1") && prompt.contains("75%")
            );
            let id = pending.id;
            dispatch(&mut app, Intent::ResolveEdits { id, confirm });
            assert!(app.scripts.confirmation.is_none());
            assert!(app.scripts.review.as_ref().unwrap().audition.is_none());
            assert_eq!(
                matches!(&app.scripts.feedback, Some(Err(error)) if error.contains("Connect an audio output")),
                confirm
            );
        }
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }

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
