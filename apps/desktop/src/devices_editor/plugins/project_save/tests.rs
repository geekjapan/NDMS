// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Modal, Transition};

struct Fixture {
    root: tempfile::TempDir,
    source: std::path::PathBuf,
    ctx: Context,
    app: Desktop,
    requests: Receiver<HostCommand>,
    events: SyncSender<HostEvent>,
    device: DeviceId,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let source = root.path().join("Source.nota");
        let mut session = ProjectSession::new(crate::project_template::new());
        let track = session.track_id(1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id: APPROVED,
                }],
            )
            .unwrap();
        let document = ndms_storage::save_as(session.document(), &source).unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(document, &ctx);
        app.update_save_location(false);
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(1).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (request, requests) = mpsc::sync_channel(1);
        let (event, events) = mpsc::sync_channel(16);
        app.device_editor.plugins.editor = Some(ActiveEditor {
            target: Target {
                track,
                device,
                generation: session.stamp().generation,
                reference: None,
                plugin: APPROVED,
                binary: None,
            },
            request,
            events,
            phase: Phase::EditorOpen,
            preparation: None,
            capture: None,
            snapshot: None,
            mcp: None,
            parameters: ParameterCard::default(),
            claims: Vec::new(),
            claim_version: 0,
            keys: Vec::new(),
        });
        Self {
            root,
            source,
            ctx,
            app,
            requests,
            events: event,
            device,
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn reply_channel(&mut self) -> (Option<Snapshot>, SyncSender<SnapshotReply>) {
        self.app.tick_project_save(&self.ctx);
        let HostCommand::Snapshot(previous, reply) = self.requests.try_recv().unwrap() else {
            panic!("project save should request a snapshot");
        };
        (previous, reply)
    }

    fn finish_native_capture(&mut self, reply: SyncSender<SnapshotReply>, result: SnapshotResult) {
        self.events.send(HostEvent::Window { open: false }).unwrap();
        reply
            .send(SnapshotReply {
                closed_native: true,
                result,
            })
            .unwrap();
        self.app.tick_project_save(&self.ctx);
    }

    fn assert_reopens(&mut self) {
        assert!(matches!(self.requests.try_recv(), Ok(HostCommand::Reopen)));
        self.events.send(HostEvent::Window { open: true }).unwrap();
        self.app
            .device_editor
            .poll_plugin(&self.ctx, self.app.workspace.as_ref().map(|w| &w.session));
        self.assert_retained_editor();
    }

    fn assert_retained_editor(&mut self) {
        self.app
            .device_editor
            .poll_plugin(&self.ctx, self.app.workspace.as_ref().map(|w| &w.session));
        assert!(self.app.device_editor.has_plugin_editor());
        assert!(matches!(self.requests.try_recv(), Err(TryRecvError::Empty)));
    }
}

fn snapshot(marker: u8) -> Snapshot {
    let mut bytes = b"bplist00".to_vec();
    bytes.resize(40, marker);
    Snapshot {
        state: PluginState::from_bytes(APPROVED, bytes).unwrap(),
        values: Vec::new(),
    }
}

fn saved_state(path: &std::path::Path) -> Option<Vec<u8>> {
    let doc = ProjectDocument::open(path).unwrap();
    let reference = doc.manifest()["tracks"][1]["devices"][0]["state"].as_str()?;
    Some(std::fs::read(doc.resolve_bundle_file(reference).unwrap()).unwrap())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn project_save_waits_and_persists_the_open_editor_without_redundant_edits() {
    let mut fixture = Fixture::new();
    let editor = fixture.app.device_editor.plugins.editor.as_ref().unwrap();
    editor
        .request
        .try_send(HostCommand::SetParameter { id: 0, value: 1.0 })
        .unwrap();
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::SetParameter { .. })
    ));
    let (applied, reply) = fixture.reply_channel();
    assert!(applied.is_none());
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.capture.as_mut().unwrap().started -= WORKER_TIMEOUT + Duration::from_secs(1);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(fixture.app.pending_project_save.is_some());
    assert_eq!(saved_state(&fixture.source), None);
    fixture.finish_native_capture(reply, Ok(snapshot(1).changed_since(None, &[])));
    assert_eq!(
        saved_state(&fixture.source).as_deref(),
        Some(snapshot(1).state.as_bytes())
    );
    assert!(!fixture.session().is_dirty());
    fixture.assert_reopens();

    let saved_stamp = fixture.session().stamp();
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    let (applied, reply) = fixture.reply_channel();
    let applied = applied.unwrap();
    fixture.finish_native_capture(
        reply,
        Ok(snapshot(1).changed_since(Some(&applied), &applied.values)),
    );
    assert_eq!(fixture.session().stamp(), saved_stamp);
    fixture.assert_reopens();

    fixture.app.dispatch(Action::Undo, &fixture.ctx);
    assert!(fixture.session().is_dirty());
    assert_eq!(
        fixture.session().document().manifest()["tracks"][1]["devices"][0]["state"],
        serde_json::Value::Null
    );
}

#[test]
fn project_save_as_keeps_the_editor_attached_to_the_copy() {
    let mut fixture = Fixture::new();
    let destination = fixture.root.path().join("Copy.nota");
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(destination.clone()));
    fixture
        .app
        .dispatch(Action::SaveAs { version: false }, &fixture.ctx);
    let (_, reply) = fixture.reply_channel();
    assert!(!destination.exists());
    fixture.finish_native_capture(reply, Ok(snapshot(2).changed_since(None, &[])));
    assert_eq!(fixture.app.path(), Some(destination.as_path()));
    assert_eq!(
        saved_state(&destination).as_deref(),
        Some(snapshot(2).state.as_bytes())
    );
    assert_eq!(saved_state(&fixture.source), None);
    fixture.assert_reopens();
}

#[test]
fn project_save_as_cancellation_has_no_effect_and_leaving_waits_for_the_copy() {
    let mut fixture = Fixture::new();
    let destination = fixture.root.path().join("Copy.nota");
    let stamp = fixture.session().stamp();
    fixture
        .app
        .request_transition(Transition::New, &fixture.ctx);
    let Some(Modal::Changes(transition)) = fixture.app.modal.take() else {
        panic!("leaving should account for settings in the open plug-in editor");
    };
    assert!(
        !fixture
            .app
            .save_as_destination(&fixture.ctx, None, false, Some(transition))
    );
    assert!(matches!(
        fixture.app.modal,
        Some(Modal::Changes(Transition::New))
    ));
    assert_eq!(fixture.session().stamp(), stamp);
    fixture.assert_retained_editor();

    let Some(Modal::Changes(transition)) = fixture.app.modal.take() else {
        unreachable!();
    };
    fixture.app.save_as_destination(
        &fixture.ctx,
        Some(destination.clone()),
        false,
        Some(transition),
    );
    let (_, reply) = fixture.reply_channel();
    assert!(!destination.exists());
    assert_eq!(fixture.app.path(), Some(fixture.source.as_path()));
    fixture.finish_native_capture(reply, Ok(snapshot(2).changed_since(None, &[])));
    assert_eq!(
        saved_state(&destination).as_deref(),
        Some(snapshot(2).state.as_bytes())
    );
    assert_eq!(saved_state(&fixture.source), None);
    assert_ne!(fixture.session().stamp().generation, stamp.generation);
    assert!(fixture.app.path().is_none());
    assert!(!matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::Reopen)
    ));
}

#[test]
fn project_save_as_refuses_failed_disconnected_or_stale_editor_state() {
    for failure in ["failed", "disconnected", "stale", "replacement"] {
        let mut fixture = Fixture::new();
        let destination = fixture.root.path().join("Copy.nota");
        fixture.app.save_as_destination(
            &fixture.ctx,
            Some(destination.clone()),
            false,
            Some(Transition::New),
        );
        let (_, reply) = fixture.reply_channel();
        match failure {
            "failed" => reply
                .send(SnapshotReply {
                    closed_native: true,
                    result: Err("fixture could not read state".into()),
                })
                .unwrap(),
            "disconnected" => drop(reply),
            "stale" => {
                let device = fixture.device;
                let session = &mut fixture.app.workspace.as_mut().unwrap().session;
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetHostedPluginState {
                            device,
                            expected_state: None,
                            bytes: snapshot(3).state.as_bytes().to_vec(),
                        }],
                    )
                    .unwrap();
                reply
                    .send(SnapshotReply {
                        closed_native: true,
                        result: Ok(snapshot(4).changed_since(None, &[])),
                    })
                    .unwrap();
            }
            "replacement" => {
                let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
                editor.capture = None;
                editor.phase = Phase::Opening;
                assert!(
                    reply
                        .send(SnapshotReply {
                            closed_native: true,
                            result: Ok(snapshot(4).changed_since(None, &[]))
                        })
                        .is_err()
                );
            }
            _ => unreachable!(),
        }
        let stamp = fixture.session().stamp();
        fixture.app.tick_project_save(&fixture.ctx);
        assert!(fixture.app.notice.as_ref().unwrap().error);
        assert!(fixture.app.pending_project_save.is_none());
        assert_eq!(fixture.session().stamp(), stamp);
        assert!(!destination.exists());
        assert_eq!(fixture.app.path(), Some(fixture.source.as_path()));
        assert!(matches!(
            fixture.app.modal,
            Some(Modal::Changes(Transition::New))
        ));
        assert_eq!(saved_state(&fixture.source), None);
        if matches!(failure, "failed" | "disconnected") {
            assert!(matches!(
                fixture.requests.try_recv(),
                Err(TryRecvError::Empty)
            ));
            let Some(Modal::Changes(transition)) = fixture.app.modal.take() else {
                unreachable!();
            };
            fixture.app.save_as_destination(
                &fixture.ctx,
                Some(destination.clone()),
                false,
                Some(transition),
            );
            assert!(fixture.app.pending_project_save.is_none());
            assert!(matches!(
                fixture.app.modal,
                Some(Modal::Changes(Transition::New))
            ));
            assert_eq!(fixture.app.path(), Some(fixture.source.as_path()));
            assert!(!destination.exists());
        }
    }
}

#[test]
fn project_save_cancelled_while_waiting_retains_unsaved_settings_and_allows_retry() {
    let mut fixture = Fixture::new();
    let destination = fixture.root.path().join("Copy.nota");
    fixture.app.save_as_destination(
        &fixture.ctx,
        Some(destination.clone()),
        false,
        Some(Transition::Quit),
    );
    let (_, reply) = fixture.reply_channel();
    fixture
        .app
        .dispatch(Action::Transition(Transition::New), &fixture.ctx);
    assert_eq!(fixture.app.path(), Some(fixture.source.as_path()));
    assert!(!fixture.app.exit_approved);
    fixture.app.pending_project_save.as_mut().unwrap().cancelled = true;

    fixture.finish_native_capture(reply, Ok(snapshot(5).changed_since(None, &[])));
    assert!(matches!(
        fixture.app.modal,
        Some(Modal::Changes(Transition::Quit))
    ));
    assert!(!fixture.app.exit_approved);
    assert!(!destination.exists());
    assert!(fixture.session().is_dirty());
    assert_eq!(saved_state(&fixture.source), None);
    fixture.assert_reopens();

    let Some(Modal::Changes(transition)) = fixture.app.modal.take() else {
        unreachable!()
    };
    fixture.app.save_as_destination(
        &fixture.ctx,
        Some(destination.clone()),
        false,
        Some(transition),
    );
    let (previous, reply) = fixture.reply_channel();
    let previous = previous.unwrap();
    fixture.finish_native_capture(reply, Ok(snapshot(5).changed_since(Some(&previous), &[])));
    assert_eq!(
        saved_state(&destination).as_deref(),
        Some(snapshot(5).state.as_bytes())
    );
    assert!(fixture.app.exit_approved);
    assert!(!matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::Reopen)
    ));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn project_save_cannot_retarget_a_working_copy_after_capture_starts() {
    let mut fixture = Fixture::new();
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    let (_, reply) = fixture.reply_channel();
    let other = fixture.root.path().join("Other.nota");
    let document = ndms_storage::save_as(fixture.session().document(), &other).unwrap();
    let stamp = fixture.session().stamp();
    assert!(fixture.app.adopt_saved_copy(&fixture.ctx, document, None));
    assert_eq!(fixture.session().stamp().generation, stamp.generation);
    fixture.finish_native_capture(reply, Ok(snapshot(6).changed_since(None, &[])));
    assert_eq!(fixture.app.path(), Some(other.as_path()));
    assert!(fixture.app.notice.as_ref().unwrap().error);
    assert_eq!(saved_state(&fixture.source), None);
    assert_eq!(saved_state(&other), None);
}

#[test]
fn project_save_write_failure_preserves_the_captured_settings_and_cancels_leave() {
    let mut fixture = Fixture::new();
    std::fs::create_dir(fixture.root.path().join("Occupied.nota")).unwrap();
    let destination = fixture.root.path().join("Occupied.nota");
    fixture.app.save_as_destination(
        &fixture.ctx,
        Some(destination),
        false,
        Some(Transition::New),
    );
    let (_, reply) = fixture.reply_channel();
    fixture.finish_native_capture(reply, Ok(snapshot(7).changed_since(None, &[])));
    assert!(fixture.app.notice.as_ref().unwrap().error);
    assert_eq!(fixture.app.path(), Some(fixture.source.as_path()));
    assert!(matches!(
        fixture.app.modal,
        Some(Modal::Changes(Transition::New))
    ));
    assert!(fixture.session().is_dirty());
    assert_eq!(saved_state(&fixture.source), None);
    fixture.assert_reopens();
}

#[test]
fn project_save_respects_deferred_quit_and_holds_shortcuts_while_waiting() {
    let mut fixture = Fixture::new();
    let destination = fixture.root.path().join("Copy.nota");
    let app = &mut fixture.app;
    app.after_export = Some(Transition::Quit);
    app.save_as_destination(&fixture.ctx, Some(destination.clone()), false, None);
    assert!(app.pending_project_save.is_none());
    assert!(matches!(app.after_export.take(), Some(Transition::Quit)));
    app.save_as_destination(&fixture.ctx, Some(destination), false, None);
    assert!(app.pending_project_save.is_some());
    let zoom = |app: &Desktop| app.workspace.as_ref().unwrap().arrangement.pixels_per_beat;
    let initial = zoom(app);
    let mut actions = Vec::new();
    let input = egui::RawInput {
        events: [egui::Key::Equals, egui::Key::Space]
            .map(|key| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .into(),
        ..Default::default()
    };
    let _ = fixture
        .ctx
        .run(input, |ctx| app.shortcuts(ctx, &mut actions));
    assert_eq!(zoom(app), initial);
    assert!(actions.is_empty());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn quit_dialog_waits_for_plugin_state_and_ignores_a_replaced_session() {
    fn frame(fixture: &mut Fixture, key: Option<egui::Key>) -> egui::FullOutput {
        fixture.ctx.run(
            egui::RawInput {
                events: key
                    .map(|key| egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| fixture.app.dialog(ctx, &mut Vec::new()),
        )
    }

    for result in ["saved", "failed", "replaced"] {
        let mut fixture = Fixture::new();
        fixture.ctx.enable_accesskit();
        crate::theme::install(&fixture.ctx);
        fixture
            .app
            .request_transition(Transition::Quit, &fixture.ctx);
        frame(&mut fixture, None);
        frame(&mut fixture, Some(egui::Key::Enter));
        let (_, reply) = fixture.reply_channel();

        let output = frame(&mut fixture, Some(egui::Key::Escape));
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.is_disabled() && node.label() == Some("Saving…"))
        );
        assert!(!fixture.app.exit_approved);
        assert_eq!(saved_state(&fixture.source), None);

        match result {
            "saved" => {
                fixture.finish_native_capture(reply, Ok(snapshot(9).changed_since(None, &[])));
                assert_eq!(
                    saved_state(&fixture.source).as_deref(),
                    Some(snapshot(9).state.as_bytes())
                );
                assert!(fixture.app.exit_approved);
                assert!(!fixture.session().is_dirty());
            }
            "failed" => {
                fixture.finish_native_capture(reply, Err("fixture could not read state".into()));
                assert!(!fixture.app.exit_approved);
                assert_eq!(saved_state(&fixture.source), None);
                assert!(fixture.app.notice.as_ref().unwrap().error);
                assert!(matches!(
                    fixture.app.modal,
                    Some(Modal::Changes(Transition::Quit))
                ));
            }
            _ => {
                fixture
                    .app
                    .replace(crate::project_template::new(), &fixture.ctx);
                let replacement = fixture.session().stamp();
                let _ = reply.send(SnapshotReply {
                    closed_native: true,
                    result: Ok(snapshot(9).changed_since(None, &[])),
                });
                fixture.app.tick_project_save(&fixture.ctx);
                assert_eq!(fixture.session().stamp(), replacement);
                assert!(!fixture.app.exit_approved);
                assert!(fixture.app.modal.is_none());
                assert_eq!(saved_state(&fixture.source), None);
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn hosted_midi_held_values_reach_the_editor_before_a_project_snapshot() {
    let mut fixture = Fixture::new();
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.parameters.info = Some(PluginInfo {
        descriptor: PluginDescriptor {
            id: APPROVED,
            name: "Synthetic editor".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        },
        sample_rate: 48_000.0,
        latency_frames: 0,
        parameter_timing: ndms_plugins::ParameterTiming::BlockStart,
        supports_offline_info: false,
        instrument: false,
        parameters: vec![ndms_plugins::ParameterInfo {
            id: 98,
            name: "Synthetic parameter".into(),
            min: -60.0,
            max: 20.0,
            default: -20.0,
        }],
    });
    let device = editor.target.midi_device();
    let address = hosted::Address {
        device,
        parameter: 98,
    };
    editor
        .request
        .try_send(HostCommand::ReadParameters(vec![98]))
        .unwrap();

    let session = &fixture.app.workspace.as_ref().unwrap().session;
    fixture.app.device_editor.stage_hosted_midi(
        &fixture.ctx,
        session,
        vec![
            hosted::Edit {
                address,
                normalized: 0.0,
            },
            hosted::Edit {
                address,
                normalized: 0.25,
            },
            hosted::Edit {
                address: hosted::Address {
                    device: hosted::Device {
                        generation: device.generation + 1,
                        ..device
                    },
                    parameter: 98,
                },
                normalized: 1.0,
            },
            hosted::Edit {
                address: hosted::Address {
                    device,
                    parameter: 99,
                },
                normalized: 1.0,
            },
        ],
    );
    assert!(
        fixture
            .app
            .device_editor
            .hosted_midi_surface(session)
            .is_some()
    );
    assert_eq!(saved_state(&fixture.source), None);

    fixture.app.dispatch(Action::Save, &fixture.ctx);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(
        matches!(fixture.requests.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [98])
    );
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::SetMidiParameters(values)) if values == BTreeMap::from([(98, -40.0)])
    ));
    assert_eq!(saved_state(&fixture.source), None);
    let (_, reply) = fixture.reply_channel();
    fixture.finish_native_capture(reply, Ok(snapshot(40).changed_since(None, &[])));
    assert_eq!(
        saved_state(&fixture.source).as_deref(),
        Some(snapshot(40).state.as_bytes())
    );
}
