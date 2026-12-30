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
        Self::from_template(crate::project_template::new())
    }

    fn from_template(template: ProjectDocument) -> Self {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let source = root.path().join("Source.nota");
        let mut session = ProjectSession::new(template);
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
                saved: SavedState::Insert(None),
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
            follow: Default::default(),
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

    fn reply_channel(&mut self) -> (Option<Snapshot>, SyncSender<SnapshotResult>) {
        self.app.tick_project_save(&self.ctx);
        let HostCommand::Snapshot(previous, reply) = self.requests.try_recv().unwrap() else {
            panic!("project save should request a snapshot");
        };
        (previous, reply)
    }

    fn finish_native_capture(&mut self, reply: SyncSender<SnapshotResult>, result: SnapshotResult) {
        reply.send(result).unwrap();
        self.app.tick_project_save(&self.ctx);
    }

    /// The hand moves parameter 17 in the window.
    #[cfg(target_os = "macos")]
    fn window_moves(&mut self) {
        self.events
            .send(HostEvent::Moved(
                0,
                ndms_plugins::EditorMoves {
                    values: vec![(17, 0.75)],
                    gestures: vec![(17, true), (17, false)],
                    state_changed: false,
                },
            ))
            .unwrap();
        self.app.poll_plugin_editor(&self.ctx, &mut Vec::new());
    }

    /// Answer as the plug-in process until the editor is gone.
    #[cfg(target_os = "macos")]
    fn unload(&mut self, last: Snapshot) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.app.device_editor.has_plugin_editor() {
            self.app.poll_plugin_editor(&self.ctx, &mut Vec::new());
            self.app.tick_live_plugin_moves(&self.ctx);
            match self.requests.try_recv() {
                Ok(HostCommand::CloseWindow) => {
                    self.events.send(HostEvent::Window { open: false }).unwrap();
                }
                Ok(HostCommand::Capture(_, reply)) => {
                    let _ = reply.send(Ok(follow::Captured {
                        snapshot: last.clone(),
                        changed: true,
                    }));
                }
                Ok(HostCommand::Close) => self.events.send(HostEvent::Closed).unwrap(),
                _ => {}
            }
            assert!(Instant::now() < deadline, "the editor stays loaded");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn assert_window_stays(&mut self) {
        self.assert_retained_editor();
        assert_eq!(
            self.app
                .device_editor
                .plugins
                .editor
                .as_ref()
                .unwrap()
                .phase,
            Phase::EditorOpen
        );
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
        picture: None,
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
fn version_copy_never_discards_a_native_editor_with_uncaptured_settings() {
    let fixture = Fixture::new();
    assert!(!fixture.session().is_dirty());
    assert!(
        fixture
            .app
            .check_version_copy()
            .unwrap_err()
            .contains("plug-in settings")
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn project_save_waits_and_persists_the_open_editor_without_redundant_edits() {
    let mut fixture = Fixture::new();
    let editor = fixture.app.device_editor.plugins.editor.as_ref().unwrap();
    editor
        .request
        .try_send(HostCommand::ReadParameters(vec![0]))
        .unwrap();
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::ReadParameters(_))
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
    fixture.assert_window_stays();

    let saved_stamp = fixture.session().stamp();
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    let (applied, reply) = fixture.reply_channel();
    let applied = applied.unwrap();
    fixture.finish_native_capture(
        reply,
        Ok(snapshot(1).changed_since(Some(&applied), &applied.values)),
    );
    assert_eq!(fixture.session().stamp(), saved_stamp);
    fixture.assert_window_stays();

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
    fixture.assert_window_stays();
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
                .send(Err("fixture could not read state".into()))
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
                    .send(Ok(snapshot(4).changed_since(None, &[])))
                    .unwrap();
            }
            "replacement" => {
                let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
                editor.capture = None;
                editor.phase = Phase::Opening;
                assert!(
                    reply
                        .send(Ok(snapshot(4).changed_since(None, &[])))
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
    fixture.assert_window_stays();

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
    fixture.assert_window_stays();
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
                let _ = reply.send(Ok(snapshot(9).changed_since(None, &[])));
                fixture.app.tick_project_save(&fixture.ctx);
                assert_eq!(fixture.session().stamp(), replacement);
                assert!(!fixture.app.exit_approved);
                assert!(fixture.app.modal.is_none());
                assert_eq!(saved_state(&fixture.source), None);
            }
        }
    }
}

fn synthetic_editor_info() -> PluginInfo {
    PluginInfo {
        descriptor: PluginDescriptor {
            sidechain: None,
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
    }
}

#[test]
fn project_save_keeps_the_window_and_a_missing_view_falls_back_to_parameters() {
    let mut fixture = Fixture::new();
    fixture.ctx.enable_accesskit();
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.parameters.info = Some(synthetic_editor_info());
    let copy = fixture.root.path().join("Fallback.nota");
    crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(copy.clone()));
    fixture
        .app
        .dispatch(Action::SaveAs { version: false }, &fixture.ctx);
    let (_, reply) = fixture.reply_channel();
    fixture.finish_native_capture(reply, Ok(snapshot(3).changed_since(None, &[])));
    fixture.assert_window_stays();
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.phase = Phase::Opening;
    fixture
        .events
        .send(HostEvent::Window { open: false })
        .unwrap();
    fixture.events.send(HostEvent::EditorUnavailable).unwrap();

    // The worker queued its close before the window opened again. Neither response needs a visible
    // card.
    let mut frame = || {
        fixture.ctx.run(Default::default(), |ctx| {
            fixture.app.poll_plugin_editor(ctx, &mut vec![]);
        })
    };
    let _ = frame();
    let fallback = frame();
    assert!(
        fallback.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Focus)
    );
    let _ = frame();
    assert!(
        matches!(fixture.requests.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [98])
    );
    fixture
        .events
        .send(HostEvent::Parameters(vec![(
            98,
            Some(ParameterReading {
                value: -20.,
                text: Some("Restored gain".into()),
            }),
        )]))
        .unwrap();
    let _ = frame();
    let tree = frame().platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some("Restored gain")),
        "visible text {:?}",
        tree.nodes
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        saved_state(&copy).as_deref(),
        Some(snapshot(3).state.as_bytes())
    );
    assert!(!fixture.session().is_dirty());
}

/// Each hardware move begins an automation write in Nota, and the arrangement shows its lane
/// (ControlApplier.cs:231-254, ArrangementView.Automation.cs:158 at ea4778c2).
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f1016_a_hardware_move_shows_the_lane_of_its_plugin_control() {
    let mut fixture = Fixture::new();
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.parameters.info = Some(synthetic_editor_info());
    let device = editor.target.midi_device();
    let edit = |parameter, normalized| hosted::Edit {
        address: hosted::Address { device, parameter },
        normalized,
    };
    for (edits, shown) in [
        (
            vec![edit(98, 0.0), edit(98, 0.25), edit(99, 1.0)],
            Some(0.25),
        ),
        (vec![edit(99, 1.0)], None),
        (vec![], None),
    ] {
        let session = &fixture.app.workspace.as_ref().unwrap().session;
        let editor = &mut fixture.app.device_editor;
        editor.stage_hosted_midi(&fixture.ctx, session, edits);
        let focus = editor.take_hosted_focus();
        assert_eq!(focus.as_ref().map(|focus| focus.normalized), shown);
        if let Some(focus) = focus {
            assert_eq!((focus.device, focus.parameter), (device.id, 98));
            assert_eq!(focus.name, "Synthetic parameter");
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn hosted_midi_held_values_reach_the_editor_before_a_project_snapshot() {
    let mut fixture = Fixture::new();
    let editor = fixture.app.device_editor.plugins.editor.as_mut().unwrap();
    editor.parameters.info = Some(synthetic_editor_info());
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
    fixture.app.tick_live_plugin_moves(&fixture.ctx);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(
        matches!(fixture.requests.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [98])
    );
    fixture.app.tick_live_plugin_moves(&fixture.ctx);
    fixture.app.tick_project_save(&fixture.ctx);
    assert!(matches!(
        fixture.requests.try_recv(),
        Ok(HostCommand::SetMidiParameters(values)) if values == BTreeMap::from([(98, -40.0)])
    ));
    assert_eq!(saved_state(&fixture.source), None);
    // The movement becomes one edit first. The save then finds nothing new in the editor.
    fixture.app.tick_live_plugin_moves(&fixture.ctx);
    let Ok(HostCommand::Capture(None, reply)) = fixture.requests.try_recv() else {
        panic!("the moved settings are not read");
    };
    reply
        .send(Ok(follow::Captured {
            snapshot: snapshot(40),
            changed: true,
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while fixture.app.device_editor.has_live_moves() {
        fixture.app.tick_live_plugin_moves(&fixture.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    fixture.app.tick_project_save(&fixture.ctx);
    let (applied, reply) = fixture.reply_channel();
    let applied = applied.unwrap();
    fixture.finish_native_capture(reply, Ok(snapshot(40).changed_since(Some(&applied), &[])));
    assert_eq!(
        saved_state(&fixture.source).as_deref(),
        Some(snapshot(40).state.as_bytes())
    );
}

#[cfg(target_os = "macos")]
#[test]
fn f1647_rack_project_save_overrides_only_the_edited_automation() {
    rack_editor_case(RackEditorCase::ProjectSave);
}

#[cfg(target_os = "macos")]
#[test]
fn f1647_rack_editor_save_overrides_only_the_edited_automation() {
    rack_editor_case(RackEditorCase::EditorSave);
}

#[cfg(target_os = "macos")]
#[test]
fn f1647_rack_revocation_prevents_a_same_frame_project_snapshot() {
    rack_editor_case(RackEditorCase::Revoke);
}

#[cfg(target_os = "macos")]
#[test]
fn f1647_pending_rack_revocation_precedes_a_held_editor_save_response() {
    rack_editor_case(RackEditorCase::RevokeBeforeSaved);
}

#[cfg(target_os = "macos")]
enum RackEditorCase {
    ProjectSave,
    EditorSave,
    Revoke,
    RevokeBeforeSaved,
}

#[cfg(target_os = "macos")]
fn rack_editor_case(case: RackEditorCase) {
    use crate::devices_editor::RackHostedRequest;
    use serde_json::json;

    fn paint(
        fixture: &mut Fixture,
        mut request: RackHostedRequest,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let session = &fixture.app.workspace.as_ref().unwrap().session;
        request.stamp = session.stamp();
        fixture.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(240.0, 400.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    fixture
                        .app
                        .device_editor
                        .plugins
                        .show_rack_effect(ui, session, request, false);
                });
            },
        )
    }

    fn click(fixture: &mut Fixture, request: RackHostedRequest, label: &str) {
        let output = paint(fixture, request, vec![]);
        let button = crate::devices_editor::tests::text_position(&output.shapes, label);
        let _ = paint(
            fixture,
            request,
            [
                egui::Event::PointerMoved(button),
                egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
            .to_vec(),
        );
    }

    let mut fixture = Fixture::new();
    let mut editor = fixture.app.device_editor.plugins.editor.take().unwrap();
    let session = &mut fixture.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 5,
                index: 1,
            }],
        )
        .unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    session
        .apply(
            session.stamp(),
            &[
                edit(RackEdit::AddChain {
                    instrument_kind: None,
                }),
                edit(RackEdit::AddHostedEffect {
                    chain: 0,
                    plugin_id: APPROVED,
                }),
                edit(RackEdit::AddHostedEffect {
                    chain: 0,
                    plugin_id: APPROVED,
                }),
            ],
        )
        .unwrap();
    let points = json!([{"beat": 0.0, "value": 0.1, "curve": 0.0}]);
    let lane = |slot, id: u32| {
        json!({
            "target": 3, "deviceIndex": 1, "chain": 0, "slot": slot,
            "pluginParamId": APPROVED.automation_parameter_id(id), "points": points,
        })
    };
    let mut manifest = session.document().manifest().clone();
    let mut suppressed = lane(0, 17);
    suppressed["suppressRead"] = json!(true);
    manifest["tracks"][1]["automation"] = json!([
        lane(0, 17),
        lane(0, 18),
        lane(1, 17),
        lane(1, 20),
        suppressed
    ]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    let mut request = RackHostedRequest {
        stamp: session.stamp(),
        track,
        rack,
        rack_slot: Some(1),
        address: ndms_session::RackHostedAddress {
            drum: None,
            chain: 0,
            slot: Some(0),
        },
        plugin: APPROVED,
        enabled: true,
    };
    fixture.ctx.enable_accesskit();
    let unapproved = paint(&mut fixture, request, vec![]);
    assert!(
        !unapproved
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Open editor") && !node.is_disabled())
    );
    fixture
        .app
        .dispatch(Action::RackHosted(request, None), &fixture.ctx);
    let session = &fixture.app.workspace.as_ref().unwrap().session;
    let device = session.rack_effect_id(rack, 0, 0).unwrap();
    fixture.app.device_editor.sync_hosted_loading(
        &fixture.ctx,
        Some(session),
        &mut fixture.app.playback,
    );
    click(&mut fixture, request, "Open editor");
    let (target, native) = fixture
        .app
        .device_editor
        .plugins
        .pending_open
        .take()
        .unwrap();
    assert!(native);
    assert_eq!(target.device, device);
    assert!(
        target
            .initial_state(fixture.session().document())
            .unwrap()
            .is_none()
    );
    editor.target = target.clone();
    fixture.app.device_editor.plugins.editor = Some(editor);

    let ids = automation_parameters(fixture.session(), &target);
    assert_eq!(ids, [17, 18]);
    let session = &mut fixture.app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[edit(RackEdit::MoveChild {
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 0,
                index: 1,
            })],
        )
        .unwrap();
    request.address.slot = Some(1);
    request.stamp = session.stamp();
    let saved_points = fixture.session().document().manifest()["tracks"][1]["automation"].clone();
    assert_eq!(saved_points[0]["slot"], 1);
    assert_eq!(saved_points[2]["slot"], 0);
    assert_eq!(automation_parameters(fixture.session(), &target), ids);

    if matches!(
        case,
        RackEditorCase::Revoke | RackEditorCase::RevokeBeforeSaved
    ) {
        let reply = matches!(case, RackEditorCase::RevokeBeforeSaved).then(|| {
            fixture.window_moves();
            fixture.app.device_editor.undo_live_moves();
            fixture.app.tick_live_plugin_moves(&fixture.ctx);
            let Ok(HostCommand::Capture(None, reply)) = fixture.requests.try_recv() else {
                panic!("the moved settings are not read");
            };
            reply
        });
        click(&mut fixture, request, "Revoke processing approval");
        if let Some(reply) = reply {
            let _ = reply.send(Ok(follow::Captured {
                snapshot: snapshot(7),
                changed: true,
            }));
            fixture.app.tick_live_plugin_moves(&fixture.ctx);
            assert_eq!(fixture.session().stamp(), request.stamp);
        }
        fixture
            .app
            .dispatch_frame_actions(&fixture.ctx, vec![Action::Save]);
        assert!(
            !fixture
                .app
                .playback
                .rack_hosted_approvals(fixture.session())
                .contains_key(&device)
        );
        assert!(!fixture.session().has_automation_overrides());
        assert!(fixture.app.pending_project_save.is_none());
        assert!(!fixture.app.device_editor.has_plugin_editor());
        assert!(matches!(
            fixture.requests.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        assert!(
            fixture
                .events
                .send(HostEvent::Window { open: false })
                .is_err()
        );
        let loaded = ProjectSession::new(ProjectDocument::open(&fixture.source).unwrap());
        let rack = loaded
            .device_id(loaded.track_id(1).unwrap(), DeviceKind::Audio, 1)
            .unwrap();
        assert_eq!(
            loaded.rack_state(rack).unwrap().chains[0].effects[1]
                .payload
                .bytes(),
            Some(&[][..])
        );
        return;
    }

    let before = ids.iter().map(|&id| (id, 0.25)).collect::<Vec<_>>();
    let mut capture = snapshot(7);
    capture.values = vec![(17, 0.75), (18, 0.25)];
    let delta = capture.changed_since(None, &before);
    match case {
        RackEditorCase::ProjectSave => {
            fixture.app.dispatch(Action::Save, &fixture.ctx);
            let (prior, reply) = fixture.reply_channel();
            assert!(prior.is_none());
            fixture.finish_native_capture(reply, Ok(delta));
            fixture.assert_window_stays();
        }
        RackEditorCase::EditorSave => {
            fixture.window_moves();
            click(&mut fixture, request, "Unload plug-in parameters");
            fixture.unload(snapshot(7));
            assert!(!fixture.app.device_editor.has_plugin_editor());
            fixture.app.dispatch(Action::Save, &fixture.ctx);
        }
        RackEditorCase::Revoke | RackEditorCase::RevokeBeforeSaved => unreachable!(),
    }
    assert!(!fixture.session().is_dirty());
    let assert_override = |session: &ProjectSession, slot: usize| {
        let live = crate::playback::Playback::live_recording_document(session).unwrap();
        let lanes = &live.manifest()["tracks"][1]["automation"];
        assert_eq!(lanes[0]["slot"], slot);
        assert_eq!(lanes[0]["points"], json!([]));
        for lane in 1..5 {
            assert_eq!(lanes[lane]["points"], points);
        }
    };
    assert_override(fixture.session(), 1);
    assert_eq!(
        fixture.session().document().manifest()["tracks"][1]["automation"],
        saved_points
    );

    let loaded = ProjectSession::new(ProjectDocument::open(&fixture.source).unwrap());
    assert_eq!(
        loaded.document().manifest()["tracks"][1]["automation"],
        saved_points
    );
    assert!(!loaded.has_automation_overrides());
    let loaded_track = loaded.track_id(1).unwrap();
    let loaded_rack = loaded
        .device_id(loaded_track, DeviceKind::Audio, 1)
        .unwrap();
    let loaded = loaded.rack_state(loaded_rack).unwrap();
    let children = &loaded.chains[0].effects;
    assert_eq!(children[0].payload.bytes(), Some(&[][..]));
    assert_eq!(
        children[1].payload.bytes(),
        Some(snapshot(7).state.as_bytes())
    );
    let stale = target.state_edit(snapshot(8).state.as_bytes().to_vec(), Vec::new(), None);
    if let Some(editor) = &fixture.app.device_editor.plugins.editor {
        assert_eq!(
            editor
                .target
                .initial_state(fixture.session().document())
                .unwrap()
                .unwrap()
                .as_bytes(),
            snapshot(7).state.as_bytes()
        );
    }
    let session = &mut fixture.app.workspace.as_mut().unwrap().session;
    let saved = session.stamp();
    assert!(stale.apply(session).is_err());
    assert_eq!(session.stamp(), saved);
    session
        .apply(
            saved,
            &[edit(RackEdit::MoveChild {
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
                index: 0,
            })],
        )
        .unwrap();
    assert_override(session, 0);
    session.undo(session.stamp()).unwrap();
    assert_override(session, 1);
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .hosted_rack_effect(track, rack, device, APPROVED)
            .unwrap()
            .state
            .is_empty()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        &*session
            .hosted_rack_effect(track, rack, device, APPROVED)
            .unwrap()
            .state,
        snapshot(7).state.as_bytes()
    );
    assert_override(session, 1);
    assert_eq!(
        session
            .reenable_automation(session.stamp(), Some(track), Some(0))
            .unwrap(),
        1
    );
    assert_eq!(
        session.playback_document().unwrap().manifest()["tracks"][1]["automation"],
        saved_points
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f1706_project_save_persists_state_and_picture_in_one_step_and_refreshes_just_the_picture() {
    let template = crate::project_template::new();
    let mut manifest = template.manifest().clone();
    manifest["sceneCount"] = serde_json::json!(1);
    manifest["session"] = serde_json::json!({"launchQuant":0.0});
    manifest["tracks"][0]["sessionSlots"] =
        serde_json::json!([{"scene":0,"lengthBeats":4.0,"launchMode":0,"notes":[]}]);
    let mut fixture = Fixture::from_template(template.with_manifest(manifest).unwrap());
    let picture = |r| {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&[r, 0, 0, 0, 0, 250], 2, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert!(picture::valid_capture(&bytes));
        bytes
    };
    let read = |document: &ProjectDocument| {
        let key = document.manifest()["tracks"][1]["devices"][0]["preview"].as_str()?;
        ndms_session::read_hosted_plugin_preview(document, key)
    };
    fixture
        .app
        .device_editor
        .plugins
        .editor
        .as_ref()
        .unwrap()
        .parameters
        .picture_consent
        .store(1, Ordering::Release);
    let first = picture(100);
    let second = picture(200);
    let save = |fixture: &mut Fixture, image: &[u8]| {
        fixture.app.dispatch(Action::Save, &fixture.ctx);
        let (previous, reply) = fixture.reply_channel();
        let mut current = snapshot(2);
        current.picture = Some(image.to_vec());
        fixture.finish_native_capture(reply, Ok(current.changed_since(previous.as_ref(), &[])));
        fixture.assert_window_stays();
        assert!(!fixture.session().is_dirty());
        assert!(
            !fixture
                .app
                .notice
                .as_ref()
                .is_some_and(|notice| notice.error),
            "save failed: {:?}",
            fixture.app.notice.as_ref().map(|notice| &notice.message)
        );
        assert_eq!(
            read(&ProjectDocument::open(&fixture.source).unwrap()).as_deref(),
            Some(image)
        );
        assert_eq!(
            saved_state(&fixture.source).as_deref(),
            Some(snapshot(2).state.as_bytes())
        );
    };
    save(&mut fixture, &first);
    let stamp = fixture.session().stamp();
    save(&mut fixture, &first);
    assert_eq!(fixture.session().stamp(), stamp);
    let track = fixture.session().track_id(0).unwrap();
    let wait = |fixture: &mut Fixture, active: bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ws = fixture.app.workspace.as_mut().unwrap();
            let playback = &mut fixture.app.playback;
            playback.tick(
                &fixture.ctx,
                &mut ws.session,
                &ws.song.tempo,
                64.0,
                Default::default(),
                |_| {},
            );
            if playback.playing
                && playback.studio_ready(&ws.session)
                && (!active
                    || playback
                        .studio_runtime(&ws.session, false)
                        .launch
                        .ok()
                        .and_then(|launch| launch.slots)
                        .is_some_and(|slots| slots.active == [(track, 0)]))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Session did not keep its active clip"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    fixture
        .app
        .playback
        .prepare_test_output(
            &fixture.ctx,
            &fixture.app.workspace.as_ref().unwrap().session,
            Some(0.0),
        )
        .unwrap();
    wait(&mut fixture, false);
    fixture
        .app
        .playback
        .studio_action(
            &fixture.app.workspace.as_ref().unwrap().session,
            crate::studio::StudioPlayback::LaunchSlot { track, scene: 0 },
        )
        .unwrap();
    wait(&mut fixture, true);
    let before = crate::playback::RoutingEdit::before(fixture.session());
    save(&mut fixture, &second);
    assert!(before.presentation_only(fixture.session()));
    wait(&mut fixture, true);
    fixture.app.dispatch(Action::Save, &fixture.ctx);
    let (previous, reply) = fixture.reply_channel();
    fixture.app.pending_project_save.as_mut().unwrap().cancelled = true;
    let mut retry = snapshot(2);
    retry.picture = Some(first.clone());
    fixture.finish_native_capture(reply, Ok(retry.changed_since(previous.as_ref(), &[])));
    fixture.assert_window_stays();
    assert!(fixture.session().is_dirty());
    assert_eq!(
        read(&ProjectDocument::open(&fixture.source).unwrap()),
        Some(second.clone())
    );
    save(&mut fixture, &first);
    wait(&mut fixture, true);
    fixture.app.dispatch(Action::Undo, &fixture.ctx);
    assert_eq!(read(fixture.session().document()), Some(second.clone()));
    fixture.app.dispatch(Action::Undo, &fixture.ctx);
    assert_eq!(read(fixture.session().document()), Some(first));
    fixture.app.dispatch(Action::Undo, &fixture.ctx);
    assert!(read(fixture.session().document()).is_none());
    assert!(fixture.session().document().manifest()["tracks"][1]["devices"][0]["state"].is_null());
    for _ in 0..2 {
        fixture.app.dispatch(Action::Redo, &fixture.ctx);
    }
    assert_eq!(read(fixture.session().document()), Some(second));
}

#[test]
fn f1706_manual_save_keeps_valid_settings_when_the_picture_cannot_be_staged() {
    let mut fixture = Fixture::new();
    let jpeg = [0xff, 0xd8, 0xff, 0xc0, 0xff, 0xd9];
    let (_, key) = fixture
        .session()
        .document()
        .with_plugin_preview(&jpeg)
        .unwrap();
    let path = fixture.source.join(key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"unrelated").unwrap();
    let bytes = snapshot(4).state.as_bytes().to_vec();
    let edit = fixture
        .app
        .device_editor
        .plugins
        .editor
        .take()
        .unwrap()
        .target
        .state_edit(bytes.clone(), Vec::new(), Some(jpeg.to_vec()));
    fixture
        .app
        .dispatch(Action::DeviceEditorEdit(edit), &fixture.ctx);
    let notice = fixture.app.notice.as_ref().unwrap();
    assert!(notice.error && notice.message.contains("without the card picture"));
    let document = fixture.session().document();
    let row = &document.manifest()["tracks"][1]["devices"][0];
    let state = document
        .resolve_bundle_file(row["state"].as_str().unwrap())
        .unwrap();
    assert_eq!(std::fs::read(state).unwrap(), bytes);
    assert!(row["preview"].is_null());
    assert_eq!(std::fs::read(path).unwrap(), b"unrelated");
    fixture.app.dispatch(Action::Undo, &fixture.ctx);
    assert!(fixture.session().document().manifest()["tracks"][1]["devices"][0]["state"].is_null());
}

#[test]
fn f1706_picture_does_not_hide_a_changed_automation_override() {
    let mut fixture = Fixture::new();
    let session = &mut fixture.app.workspace.as_mut().unwrap().session;
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][1]["automation"] = serde_json::json!([{
        "target":3,"deviceIndex":0,"pluginParamId":APPROVED.automation_parameter_id(17),
        "points":[{"beat":0.0,"value":0.5,"curve":0.0}]}]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let device = session
        .device_id(session.track_id(1).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let state = |expected_state| Command::SetHostedPluginState {
        device,
        expected_state,
        bytes: snapshot(8).state.as_bytes().to_vec(),
    };
    session.apply(session.stamp(), &[state(None)]).unwrap();
    let key = session.document().manifest()["tracks"][1]["devices"][0]["state"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = crate::playback::RoutingEdit::before(session);
    let commands = [
        state(Some(key)),
        Command::SetHostedPluginPreview {
            device,
            plugin: APPROVED,
            bytes: vec![0xff, 0xd8, 0xff, 0xc0, 0xff, 0xd9],
        },
    ];
    session
        .apply_manual_hosted_snapshot(session.stamp(), &commands, APPROVED, &[17])
        .unwrap();
    assert_eq!(session.automation_override_count(), 1);
    assert!(!before.presentation_only(session));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f0100_note_stays_with_the_pending_editor_save_and_cannot_leak_after_cancellation() {
    let mut fixture = Fixture::new();
    for cancel in [true, false] {
        let note = if cancel { "discard" } else { "capture" };
        fixture
            .app
            .save_project(&fixture.ctx, None, Some(note.into()));
        let (_, reply) = fixture.reply_channel();
        assert!(
            ndms_history::read_history(&fixture.source)
                .unwrap()
                .versions
                .is_empty()
        );
        if cancel {
            fixture.app.pending_project_save.as_mut().unwrap().cancelled = true;
        }
        let state = snapshot(if cancel { 1 } else { 2 });
        fixture.finish_native_capture(reply, Ok(state.changed_since(None, &[])));
        fixture.assert_window_stays();
    }
    let index = ndms_history::read_history(&fixture.source).unwrap();
    assert_eq!(index.versions.len(), 1);
    assert_eq!(index.versions[0].note.as_deref(), Some("capture"));
    assert_eq!(
        saved_state(&fixture.source).as_deref(),
        Some(snapshot(2).state.as_bytes())
    );
}
