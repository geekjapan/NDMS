// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit;
use serde_json::json;

use super::*;
use crate::midi_monitor::tool_learn as learn;

#[test]
fn f2327_midi_run_context_menu_learns_midi_edges_and_keeps_tool_id_on_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("synthetic.nota");
    std::fs::create_dir(&root).unwrap();
    let id = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";
    let manifest = |name: &str| {
        json!({
            "formatVersion": 39,
            "scripting": {"items":[{"id": id, "file":"scripting/synthetic.js", "name": name}]}
        })
    };
    let open = |name| {
        std::fs::write(root.join("project.json"), manifest(name).to_string()).unwrap();
        ProjectSession::new(ndms_project::ProjectDocument::open(&root).unwrap())
    };
    let session = open("Before rename");
    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    controller.test = Some(TestPort::default());
    controller.sync_project(Some(&session));

    let ctx = Context::default();
    ctx.enable_accesskit();
    learn::prepare(
        &ctx,
        Some(learn::Pick {
            stamp: session.stamp(),
            id: id.to_owned(),
        }),
    );
    let draw = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let run = ui.button("Run script");
                    learn::menu(&run, session.stamp());
                });
            },
        )
    };
    let widget = |output: &egui::FullOutput, name| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .map(|(id, node)| (*id, node.bounds().unwrap()))
            .unwrap()
    };
    let initial = draw(vec![]);
    let (_, bounds) = widget(&initial, "Run script");
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    let pointer = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(vec![egui::Event::PointerMoved(pos), pointer(true)]);
    draw(vec![pointer(false)]);
    let menu = draw(vec![]);
    let (target, _) = widget(&menu, "MIDI Learn Run");
    draw(vec![egui::Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        },
    )]);

    let poll = |controller: &mut Controller, session: &ProjectSession, input: &[[u8; 3]]| {
        controller.test.as_mut().unwrap().queued.extend(input);
        let (commands, hosted, launches, tools) = controller.poll_with_hosted(
            &ctx,
            (Some(session), None),
            (true, false),
            (None, None),
            &mut |_, _, _, _| {},
            Some((&[], &mut { PACKET_LIMIT })),
        );
        assert!(commands.is_empty() && hosted.is_empty() && launches.is_empty());
        tools
    };
    poll(&mut controller, &session, &[]);
    assert!(poll(&mut controller, &session, &[[0x90, 60, 127]]).is_empty());
    assert!(
        poll(
            &mut controller,
            &session,
            &[[0x90, 60, 127], [0x80, 60, 40]]
        )
        .is_empty()
    );
    let press = poll(&mut controller, &session, &[[0x90, 60, 40]]);
    assert_eq!(press.len(), 1);
    assert_eq!(press[0].id, id);
    assert_eq!(press[0].value, None);

    let mut storage = Storage::default();
    controller.save(&mut storage);
    let session = open("After rename");
    let mut reopened = Controller::load(Some(&storage));
    reopened.test = Some(TestPort::default());
    poll(&mut reopened, &session, &[]);
    assert_eq!(
        reopened.preferences.bindings[0].label(Some(&session)),
        "Run After rename"
    );
    let press = poll(&mut reopened, &session, &[[0x90, 60, 20]]);
    assert_eq!(press.len(), 1);
    assert_eq!(press[0].id, id);

    let pick = learn::Pick {
        stamp: session.stamp(),
        id: id.to_owned(),
    };
    learn::prepare(&ctx, Some(pick.clone()));
    reopened.learn_target(LearnTarget::Tool(pick));
    assert!(poll(&mut reopened, &session, &[[0xB1, 74, 15]]).is_empty());
    let turn = poll(&mut reopened, &session, &[[0xB1, 74, 87]]);
    assert_eq!(turn.len(), 1);
    assert_eq!(turn[0].id, id);
    assert_eq!(turn[0].value, Some(87.0 / 127.0));

    let library_id = format!("library/{id}");
    let pick = learn::Pick {
        stamp: session.stamp(),
        id: library_id.clone(),
    };
    learn::prepare(&ctx, Some(pick.clone()));
    reopened.learn_target(LearnTarget::Tool(pick));
    assert!(poll(&mut reopened, &session, &[[0x90, 65, 120]]).is_empty());
    reopened.save(&mut storage);
    let mut restored = Controller::load(Some(&storage));
    restored.test = Some(TestPort::default());
    poll(&mut restored, &session, &[]);
    // Learning CC 74 replaced the project tool's original note for this port.
    assert!(poll(&mut restored, &session, &[[0x90, 60, 120]]).is_empty());
    let triggers = poll(&mut restored, &session, &[[0xB1, 74, 87], [0x90, 65, 120]]);
    assert_eq!(triggers.len(), 2);
    assert_eq!(triggers[0].id, id);
    assert_eq!(triggers[0].value, Some(87.0 / 127.0));
    assert_eq!(triggers[1].id, library_id);
    assert_eq!(triggers[1].value, None);
}

// F2327-4: learned MIDI user tools and script MIDI listeners keep working while Settings is open,
// even while regular controller/mixer mappings stay paused.
#[test]
fn f2327_midi_tools_and_listeners_still_trigger_while_settings_is_open() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("synthetic.nota");
    std::fs::create_dir(&root).unwrap();
    let id = "2ccb2eb5-0561-4051-a9ec-45b007cdb9d9";
    std::fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Synth"}],
            "scripting": {"items":[{"id": id, "file":"scripting/synthetic.js", "name": "Tool"}]}
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ndms_project::ProjectDocument::open(&root).unwrap());
    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    controller.test = Some(TestPort::default());
    controller.sync_project(Some(&session));
    let ctx = Context::default();

    // Learn Note 60 to the user tool and CC 7 to Master volume.
    let pick = learn::Pick {
        stamp: session.stamp(),
        id: id.to_owned(),
    };
    learn::prepare(&ctx, Some(pick.clone()));
    controller.learn_target(LearnTarget::Tool(pick));
    controller
        .test
        .as_mut()
        .unwrap()
        .queued
        .push_back([0x90, 60, 100]);
    let _ = controller.poll_with_hosted(
        &ctx,
        (Some(&session), None),
        (true, false),
        (None, None),
        &mut |_, _, _, _| {},
        Some((&[], &mut { PACKET_LIMIT })),
    );
    controller.learn_target(LearnTarget::Master);
    controller
        .test
        .as_mut()
        .unwrap()
        .queued
        .push_back([0xB0, 7, 64]);
    let _ = controller.poll_with_hosted(
        &ctx,
        (Some(&session), None),
        (true, false),
        (None, None),
        &mut |_, _, _, _| {},
        Some((&[], &mut { PACKET_LIMIT })),
    );
    // Release Note 60 so the next press is a rising edge.
    controller
        .test
        .as_mut()
        .unwrap()
        .queued
        .push_back([0x80, 60, 0]);
    let _ = controller.poll_with_hosted(
        &ctx,
        (Some(&session), None),
        (true, false),
        (None, None),
        &mut |_, _, _, _| {},
        Some((&[], &mut { PACKET_LIMIT })),
    );

    // Simulate Settings open: editing=false, tools_enabled=true.
    controller.tools_enabled = true;
    controller
        .test
        .as_mut()
        .unwrap()
        .queued
        .extend([[0x90, 60, 100], [0xB0, 7, 90]]);
    let mut incoming = Vec::new();
    let (commands, hosted, launches, tools) = controller.poll_with_hosted(
        &ctx,
        (Some(&session), None),
        (false, false),
        (None, None),
        &mut |note, ch, num, val| incoming.push((note, ch, num, val)),
        Some((&[], &mut { PACKET_LIMIT })),
    );
    assert!(commands.is_empty(), "regular mixer mappings stay paused");
    assert!(hosted.is_empty() && launches.is_empty());
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].id, id);
    assert!(incoming.iter().any(|&(note, _, num, _)| note && num == 60));

    // When recording or modal blocks tools_enabled too, tools stay silent.
    controller.tools_enabled = false;
    controller
        .test
        .as_mut()
        .unwrap()
        .queued
        .extend([[0x80, 60, 0], [0x90, 60, 100]]);
    let (_, _, _, tools) = controller.poll_with_hosted(
        &ctx,
        (Some(&session), None),
        (false, false),
        (None, None),
        &mut |_, _, _, _| {},
        Some((&[], &mut { PACKET_LIMIT })),
    );
    assert!(tools.is_empty());
}
