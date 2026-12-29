// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::ControllerAction;
use ndms_scripts::MidiControllerAction;

use crate::{mcp_host::controllers::Grants, midi_monitor::Monitor};

use super::*;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_midi_controller_scripts_confirm_the_exact_owner_snapshot() {
    let (_directory, _, mut session) = fixture(
        br#"tool({can:"destroy", params:{operation:{type:"text"}, uid:{type:"text"}}, run({operation, uid}) {
            switch (operation) {
                case "reload": return nota.reload_controller_profiles();
                case "profile": return nota.set_controller({portUid:uid, profileId:"midi-mixer", pickup:false});
                case "clear": return nota.clear_midi_activity();
                case "learn": return nota.set_midi_learn({armed:true});
                case "disarm": return nota.set_midi_learn({armed:false});
                case "pause": return nota.set_midi_device_enabled({uid, enabled:false});
                case "resume": return nota.set_midi_device_enabled({uid, enabled:true});
                case "range": return nota.set_midi_mapping_range({index:0, rangeMin:0.2, rangeMax:0.7, invert:true});
                case "one": return nota.remove_midi_mapping({index:0});
                case "remove": return nota.clear_midi_mappings();
            }
        }});"#,
    );
    let stamp = session.stamp();
    let ctx = Context::default();
    let mut panel = ScriptPanel::default();
    panel.sync_project(&session);
    panel
        .handle(
            Intent::Review(0),
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    panel
        .handle(
            Intent::Approve,
            &mut session,
            &ctx,
            ScriptTransport::default(),
        )
        .unwrap();
    wait_for_approval(&mut panel, &mut session, &ctx);

    let mut monitor = Monitor::default();
    monitor.select_script_controller_fixture(&session, 1);
    monitor.seed_script_controller_fixture(&session);
    let uid = monitor.mcp_input(&session).unwrap();
    let mut server = McpServer::start(0).unwrap();
    server.set_controller_grants(ndms_mcp::ControllerGrants {
        share: true,
        ..Default::default()
    });
    server.share_controllers_with_scripts(Some(stamp.generation));
    let server = std::cell::RefCell::new(server);
    let mut grants = Grants::default();
    let run = |panel: &mut ScriptPanel,
               session: &mut ProjectSession,
               monitor: &mut Monitor,
               grants: &Grants,
               operation: &str| {
        panel.review.as_mut().unwrap().arguments =
            json!({"operation":operation, "uid":uid}).to_string();
        panel.dispatch_local(
            ScriptAction {
                stamp,
                intent: Intent::Run,
            },
            session,
            &ctx,
            ScriptTransport::default(),
            None,
            |session| {
                let views = grants.script_snapshot(monitor, session, || json!(null));
                let live = server.borrow().script_live_with_controllers(session, views);
                (None, live, grants.controller_run(monitor, session), None)
            },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while panel.pending.is_some() {
            assert!(Instant::now() < deadline);
            assert!(!panel.poll(session, &ctx));
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let confirm = |panel: &mut ScriptPanel,
                   session: &mut ProjectSession,
                   monitor: &mut Monitor,
                   grants: &Grants,
                   expected: MidiControllerAction,
                   confirm: bool| {
        let preview = panel
            .confirmation
            .as_ref()
            .expect("pending controller review");
        assert_eq!(preview.staged.midi_controller_action(), Some(&expected));
        if let Some(index) = expected.mapping_index() {
            let label = preview
                .run
                .controller
                .as_ref()
                .unwrap()
                .mapping_label(index)
                .unwrap();
            assert!(
                label.starts_with("CC 12 · Ch 1 → ") && label.contains("Pan"),
                "{label}"
            );
        }
        let action = ScriptAction {
            stamp,
            intent: Intent::ResolveEdits {
                id: preview.id,
                confirm,
            },
        };
        if confirm {
            assert!(panel.confirming_midi_controller(&action));
            panel.resolve_midi_controller(
                &action,
                session,
                &ctx,
                true,
                |session, scope, action| {
                    grants
                        .confirm_script_controller(monitor, session, scope, action)
                        .map(|_| Value::Null)
                },
            );
        } else {
            panel.dispatch(action, session, &ctx, ScriptTransport::default());
        }
        assert!(panel.confirmation.is_none());
    };
    let read = |monitor: &mut Monitor, session: &ProjectSession, action| {
        monitor.mcp(&action, session, Some(&uid)).unwrap()
    };
    let outcome = |panel: &ScriptPanel| {
        assert!(
            panel
                .feedback
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .outcome
                .result
                .is_null()
        );
    };

    run(&mut panel, &mut session, &mut monitor, &grants, "clear");
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(panel.confirmation.is_none());

    grants.set_script_controls_fixture(&monitor, &session, false, true, false);
    assert!(
        grants
            .script_snapshot(&mut monitor, &session, || json!(null))
            .is_none()
    );
    run(&mut panel, &mut session, &mut monitor, &grants, "remove");
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(panel.confirmation.is_none());
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings)
            .as_array()
            .unwrap()
            .len(),
        1
    );

    run(&mut panel, &mut session, &mut monitor, &grants, "clear");
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Activity)[0]["lastValue"],
        42
    );
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ClearActivity,
        false,
    );
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Activity)[0]["lastValue"],
        42
    );

    run(&mut panel, &mut session, &mut monitor, &grants, "clear");
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ClearActivity,
        true,
    );
    outcome(&panel);
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Activity),
        json!([])
    );

    for answer in [false, true] {
        run(&mut panel, &mut session, &mut monitor, &grants, "profile");
        let before = read(&mut monitor, &session, ControllerAction::Controllers);
        confirm(
            &mut panel,
            &mut session,
            &mut monitor,
            &grants,
            MidiControllerAction::SetController {
                port_uid: uid.clone(),
                profile_id: Some("midi-mixer".into()),
                enabled: None,
                pickup: Some(false),
            },
            answer,
        );
        if !answer {
            assert_eq!(
                read(&mut monitor, &session, ControllerAction::Controllers),
                before
            );
        } else {
            outcome(&panel);
            let row = &read(&mut monitor, &session, ControllerAction::Controllers)[0];
            assert_eq!(row["profileId"], "midi-mixer");
            assert_eq!(row["pickup"], false);
            assert_eq!(row["enabled"], before[0]["enabled"]);
        }
    }
    run(&mut panel, &mut session, &mut monitor, &grants, "learn");
    assert!(!monitor.script_controller_learn_armed());
    monitor.seed_script_controller_fixture(&session);
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::SetLearn(true),
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(!monitor.script_controller_learn_armed());

    for (operation, armed) in [("learn", true), ("disarm", false)] {
        run(&mut panel, &mut session, &mut monitor, &grants, operation);
        confirm(
            &mut panel,
            &mut session,
            &mut monitor,
            &grants,
            MidiControllerAction::SetLearn(armed),
            true,
        );
        outcome(&panel);
        assert_eq!(monitor.script_controller_learn_armed(), armed);
    }

    run(&mut panel, &mut session, &mut monitor, &grants, "learn");
    monitor.select_script_controller_fixture(&session, 1);
    assert_eq!(monitor.mcp_input(&session).as_deref(), Some(uid.as_str()));
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::SetLearn(true),
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(!monitor.script_controller_learn_armed());
    assert!(grants.controller_run(&monitor, &session).is_none());

    grants.set_script_controls_fixture(&monitor, &session, false, true, true);
    for (operation, enabled) in [("pause", false), ("resume", true)] {
        run(&mut panel, &mut session, &mut monitor, &grants, operation);
        assert_eq!(
            read(&mut monitor, &session, ControllerAction::Devices)[0]["enabled"],
            !enabled
        );
        confirm(
            &mut panel,
            &mut session,
            &mut monitor,
            &grants,
            MidiControllerAction::SetDeviceEnabled {
                uid: uid.clone(),
                enabled,
            },
            true,
        );
        outcome(&panel);
        assert_eq!(
            read(&mut monitor, &session, ControllerAction::Devices)[0]["enabled"],
            enabled
        );
    }

    run(&mut panel, &mut session, &mut monitor, &grants, "remove");
    grants.set_script_controls_fixture(&monitor, &session, false, true, false);
    grants.set_script_controls_fixture(&monitor, &session, false, true, true);
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ClearMappings,
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings)
            .as_array()
            .unwrap()
            .len(),
        1
    );

    run(&mut panel, &mut session, &mut monitor, &grants, "range");
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(panel.confirmation.is_none());

    grants.set_script_controls_fixture(&monitor, &session, true, true, false);
    run(&mut panel, &mut session, &mut monitor, &grants, "one");
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(panel.confirmation.is_none());
    run(&mut panel, &mut session, &mut monitor, &grants, "range");
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::SetMappingRange {
            index: 0,
            min: 0.2,
            max: 0.7,
            invert: true,
        },
        true,
    );
    assert_eq!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        json!(true)
    );
    let rows = read(&mut monitor, &session, ControllerAction::Mappings);
    assert_eq!(rows[0]["rangeMin"], 0.2);
    assert_eq!(rows[0]["rangeMax"], 0.7);
    assert_eq!(rows[0]["invert"], true);

    grants.set_script_controls_fixture(&monitor, &session, true, true, true);
    run(&mut panel, &mut session, &mut monitor, &grants, "one");
    server.borrow_mut().share_controllers_with_scripts(None);
    server
        .borrow_mut()
        .share_controllers_with_scripts(Some(stamp.generation));
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::RemoveMapping(0),
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings),
        rows
    );

    run(&mut panel, &mut session, &mut monitor, &grants, "one");
    assert_eq!(
        read(
            &mut monitor,
            &session,
            ControllerAction::SetRange {
                index: 0,
                min: 0.0,
                max: 1.0,
                invert: false
            }
        ),
        true
    );
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::RemoveMapping(0),
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings)[0]["rangeMin"],
        0.0
    );

    run(&mut panel, &mut session, &mut monitor, &grants, "one");
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::RemoveMapping(0),
        true,
    );
    assert_eq!(
        panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        json!(true)
    );
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings),
        json!([])
    );
    monitor.select_script_controller_fixture(&session, 2);
    assert_eq!(
        monitor
            .mcp(
                &ControllerAction::Mappings,
                &session,
                monitor.mcp_input(&session).as_deref()
            )
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    monitor.select_script_controller_fixture(&session, 1);
    monitor.seed_script_controller_fixture(&session);
    grants.set_script_controls_fixture(&monitor, &session, true, true, true);

    run(&mut panel, &mut session, &mut monitor, &grants, "remove");
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ClearMappings,
        true,
    );
    outcome(&panel);
    assert_eq!(
        read(&mut monitor, &session, ControllerAction::Mappings),
        json!([])
    );
    monitor.select_script_controller_fixture(&session, 2);
    let other = monitor.mcp_input(&session).unwrap();
    assert_eq!(
        monitor
            .mcp(&ControllerAction::Mappings, &session, Some(&other))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let file = _directory.path().join("profiles.json");
    let write_profile = |name| {
        std::fs::write(
            &file,
            json!({
                "format":1,"id":"local.test","name":name,"protocol":"generic",
                "match":{"portNames":["^synthetic$"]},
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":22}]
            })
            .to_string(),
        )
        .unwrap();
    };
    let loaded = |monitor: &mut Monitor, session: &ProjectSession, name: &str| {
        read(monitor, session, ControllerAction::Profiles)["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "local.test" && row["name"] == name)
    };
    monitor.select_script_controller_fixture(&session, 1);
    write_profile("Before");
    monitor.select_profile_files(vec![file.clone()]);
    assert!(loaded(&mut monitor, &session, "Before"));
    write_profile("After");
    grants.set_script_controls_fixture(&monitor, &session, false, true, false);
    run(&mut panel, &mut session, &mut monitor, &grants, "reload");
    assert!(panel.confirmation.is_none());
    grants.allow_script_reload_for_test();
    run(&mut panel, &mut session, &mut monitor, &grants, "reload");
    assert!(loaded(&mut monitor, &session, "Before"));
    grants.set_script_controls_fixture(&monitor, &session, false, true, false);
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ReloadProfiles,
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(loaded(&mut monitor, &session, "Before"));
    grants.allow_script_reload_for_test();
    run(&mut panel, &mut session, &mut monitor, &grants, "reload");
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ReloadProfiles,
        true,
    );
    outcome(&panel);
    assert!(loaded(&mut monitor, &session, "After"));
    run(&mut panel, &mut session, &mut monitor, &grants, "reload");
    monitor.select_profile_files(vec![]);
    confirm(
        &mut panel,
        &mut session,
        &mut monitor,
        &grants,
        MidiControllerAction::ReloadProfiles,
        true,
    );
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2315_desktop_controller_dispatch_rechecks_busy_state_and_active_profile() {
    let (_directory, _, original) = fixture(
        br#"tool({can:"change", params:{armed:yesNo(false),step:yesNo(false),profile:yesNo(false),reload:yesNo(false)}, run({armed,step,profile,reload}) {
            if(profile) {
                const port = nota.list_controllers()[0];
                const surface = nota.list_controller_profiles().profiles.find(p=>p.id==="generic.mackie-control");
                return nota.set_controller({portUid:port.portUid,profileId:surface.id,pickup:false});
            }
            if(reload) return nota.reload_controller_profiles();
            if (step) return nota.step_controller_device({direction:1});
            return nota.set_midi_learn({armed});
        }});"#,
    );
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.show_welcome = false;
    app.scripts_visible = true;
    let mut manifest = original.document().manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3},"devices":[{"builtinKind":4}]}]);
    let mut workspace = crate::Workspace::new(
        original.document().clone().with_manifest(manifest).unwrap(),
        &ctx,
        false,
    );
    let track = workspace.session.track_id(0).unwrap();
    let selection = crate::arrangement::Selection { track, clip: None };
    workspace.arrangement.selection = Some(selection);
    app.workspace = Some(workspace);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    app.midi_monitor
        .select_script_controller_fixture(session, 1);
    app.mcp.host.controllers.set_script_controls_fixture(
        &app.midi_monitor,
        session,
        false,
        true,
        false,
    );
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

    let stage = |app: &mut crate::Desktop, arguments: Value| {
        app.scripts.review.as_mut().unwrap().arguments = arguments.to_string();
        dispatch(app, Intent::Run);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.scripts.pending.is_some() {
            assert!(Instant::now() < deadline);
            app.scripts
                .poll(&mut app.workspace.as_mut().unwrap().session, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        app.scripts
            .confirmation
            .as_ref()
            .unwrap_or_else(|| {
                panic!(
                    "controller confirmation: {:?}",
                    app.scripts.feedback.as_ref().and_then(|r| r.as_ref().err())
                )
            })
            .id
    };
    let request = |app: &mut crate::Desktop, armed| {
        let id = stage(app, json!({"armed":armed}));
        let staged = app.scripts.confirmation.as_ref().unwrap();
        assert_eq!(
            staged.staged.midi_controller_action(),
            Some(&MidiControllerAction::SetLearn(armed))
        );
        id
    };
    let confirm =
        |app: &mut crate::Desktop, id| dispatch(app, Intent::ResolveEdits { id, confirm: true });

    let id = request(&mut app, true);
    #[cfg(target_os = "macos")]
    app.analysis.stage_conversion_for_test();
    #[cfg(target_os = "linux")]
    {
        app.modal = Some(crate::Modal::Recovery);
    }
    assert!(!app.script_controller_idle());
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!app.midi_monitor.script_controller_learn_armed());
    app.analysis.discard_conversion();
    app.modal = None;

    let id = request(&mut app, true);
    let session = &app.workspace.as_ref().unwrap().session;
    let uid = app.midi_monitor.mcp_input(session).unwrap();
    let changed = app
        .midi_monitor
        .mcp(
            &ControllerAction::SetController {
                uid: uid.clone(),
                profile: Some("midi-mixer".into()),
                enabled: None,
                pickup: None,
            },
            session,
            Some(&uid),
        )
        .unwrap();
    assert_eq!(changed["profileId"], "midi-mixer");
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert!(!app.midi_monitor.script_controller_learn_armed());

    let id = request(&mut app, true);
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_ok());
    assert!(app.midi_monitor.script_controller_learn_armed());
    let id = request(&mut app, false);
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_ok());
    assert!(!app.midi_monitor.script_controller_learn_armed());
    let focused = |app: &mut crate::Desktop| {
        app.device_editor.controller_focus(
            &app.workspace.as_ref().unwrap().session,
            Some(track),
            None,
        )["section"]
            .clone()
    };
    let id = stage(&mut app, json!({"step":true}));
    assert_eq!(focused(&mut app), "instrument");
    app.workspace.as_mut().unwrap().arrangement.selection = None;
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_err());
    assert_eq!(focused(&mut app), "instrument");
    app.workspace.as_mut().unwrap().arrangement.selection = Some(selection);
    let id = stage(&mut app, json!({"step":true}));
    assert_eq!(focused(&mut app), "instrument");
    confirm(&mut app, id);
    assert!(app.scripts.feedback.as_ref().unwrap().is_ok());
    assert_eq!(focused(&mut app), "audio");
    let receipt = |app: &crate::Desktop| {
        app.scripts
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result
            .clone()
    };
    assert_eq!(receipt(&app), Value::Null);

    let file = _directory.path().join("private-profile.json");
    let write_profile = |name| {
        std::fs::write(
            &file,
            json!({
                "format":1,"id":"local.result","name":name,"protocol":"generic",
                "match":{"portNames":["^synthetic$"]},
                "controls":[{"role":"fader","index":1,"message":"cc","channel":1,"number":22}]
            })
            .to_string(),
        )
        .unwrap();
    };
    write_profile("Before");
    app.midi_monitor.select_profile_files(vec![file.clone()]);
    app.mcp.server = Some(McpServer::start(0).unwrap());
    app.tick_mcp(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.mcp.host.controllers.set_script_controls_fixture(
        &app.midi_monitor,
        session,
        true,
        true,
        false,
    );
    app.mcp.host.controllers.allow_script_reload_for_test();
    app.tick_mcp(&ctx);
    let controller = |app: &mut crate::Desktop| {
        app.midi_monitor
            .mcp(
                &ControllerAction::Controllers,
                &app.workspace.as_ref().unwrap().session,
                Some(&uid),
            )
            .unwrap()[0]
            .clone()
    };
    let before = controller(&mut app);
    assert_eq!(before["profileId"], "midi-mixer");
    let id = stage(&mut app, json!({"profile":true}));
    assert_eq!(controller(&mut app), before);
    dispatch(&mut app, Intent::ResolveEdits { id, confirm: false });
    assert_eq!(controller(&mut app), before);
    let id = stage(&mut app, json!({"profile":true}));
    confirm(&mut app, id);
    let selected = receipt(&app);
    assert_eq!(selected, controller(&mut app));
    assert_eq!(selected["portUid"], uid);
    assert_eq!(selected["profileId"], "generic.mackie-control");
    assert_eq!(selected["protocol"], "mcu");
    assert_eq!(selected["pickup"], false);
    let id = stage(&mut app, json!({"step":true}));
    confirm(&mut app, id);
    assert_eq!(receipt(&app)["section"], focused(&mut app));
    assert_eq!(focused(&mut app), "audio");
    write_profile("After");
    let id = stage(&mut app, json!({"reload":true}));
    confirm(&mut app, id);
    let profiles = receipt(&app);
    assert_eq!(profiles["warnings"], json!([]));
    let rows = profiles["profiles"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["id"] == "local.result" && row["name"] == "After")
    );
    assert!(rows.iter().all(|row| row["source"] == ""));
    assert!(!profiles.to_string().contains("private-profile"));
    assert_eq!(controller(&mut app)["profileId"], "generic.mackie-control");
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
