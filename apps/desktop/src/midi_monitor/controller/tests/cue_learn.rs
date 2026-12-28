// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::accesskit;

use super::*;

fn midi(
    controller: &mut Controller,
    ctx: &Context,
    session: &ProjectSession,
    packets: &[[u8; 3]],
) -> Vec<Command> {
    controller.sync_project(Some(session));
    controller.test.as_mut().unwrap().queued.extend(packets);
    controller.poll(ctx, Some(session), None, true, &mut |_, _, _, _| {})
}

fn mixer_frame(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let song = crate::song::Song::read(session, &crate::song::Assets::empty(false));
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(940.0, 620.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let input = crate::mixer::show_with_stereo(
                    ui,
                    &song,
                    session,
                    None,
                    (&[], None),
                    false,
                    None,
                    None,
                    crate::mixer::CueOutput::Unavailable(ndms_io::ChannelPair {
                        left: 2,
                        right: 3,
                    }),
                );
                assert!(input.commands.is_empty());
            });
        },
    )
}

fn widget<'a>(
    frame: &'a egui::FullOutput,
    label: &str,
) -> (accesskit::NodeId, &'a accesskit::Node) {
    let (id, node) = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(label)
                && (label != "Cue gain" || node.role() == accesskit::Role::Slider)
        })
        .unwrap_or_else(|| panic!("Missing {label}"));
    (*id, node)
}

fn pick(ctx: &Context, session: &ProjectSession, control: &str, label: &str) {
    crate::midi_monitor::cue_learn::prepare(ctx, Some(session.stamp()));
    let frame = mixer_frame(ctx, session, vec![]);
    let bounds = widget(&frame, control).1.bounds().unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    let event = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    mixer_frame(
        ctx,
        session,
        vec![egui::Event::PointerMoved(pos), event(true)],
    );
    mixer_frame(ctx, session, vec![event(false)]);
    let menu = mixer_frame(ctx, session, vec![]);
    let target = widget(&menu, label).0;
    mixer_frame(
        ctx,
        session,
        vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )],
    );
}

#[test]
fn f0418_cue_learn_updates_project_without_changing_main_and_reopens() {
    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("Cue.nota"), "Guide");
    let track = project.track_id(0).unwrap();
    let initial_master = project.document().manifest()["transport"]["masterVolume"].clone();
    let initial_cue_level = project.document().manifest()["mixer"]["cueVolume"].clone();
    let ctx = Context::default();
    install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let port = source();
    let mut controller = Controller {
        test: Some(TestPort::default()),
        ..Default::default()
    };
    controller.preferences.source = Some(port.clone());
    controller.sync_project(Some(&project));

    pick(&ctx, &project, "Cue Guide", "MIDI Learn Cue");
    assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
    assert!(midi(&mut controller, &ctx, &project, &[[0x90, 60, 80]]).is_empty());
    let notes = [[0x80, 60, 0], [0x90, 60, 40], [0x90, 60, 80], [0x80, 60, 0]];
    let commands = midi(&mut controller, &ctx, &project, &notes);
    assert_eq!(commands, [Command::SetCue { track, value: true }]);
    project.apply_manual(project.stamp(), &commands).unwrap();

    pick(&ctx, &project, "Cue gain", "MIDI Learn Cue level");
    assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
    assert!(midi(&mut controller, &ctx, &project, &[[0xB0, 21, 0]]).is_empty());
    assert!(midi(&mut controller, &ctx, &project, &[[0xB0, 121, 127]]).is_empty());
    let commands = midi(
        &mut controller,
        &ctx,
        &project,
        &[[0xB0, 21, 90], [0xB0, 21, 127]],
    );
    assert_eq!(commands, [Command::SetCueVolume { value: 1.5 }]);
    project.apply_manual(project.stamp(), &commands).unwrap();
    let check_values = |project: &ProjectSession| {
        let manifest = project.document().manifest();
        assert_eq!(manifest["tracks"][0]["cue"], true);
        assert_eq!(manifest["mixer"]["cueVolume"], 1.5);
        assert_eq!(manifest["transport"]["masterVolume"], initial_master);
    };
    check_values(&project);
    project.undo(project.stamp()).unwrap();
    assert_eq!(
        project.document().manifest()["mixer"]["cueVolume"],
        initial_cue_level
    );
    assert_eq!(project.document().manifest()["tracks"][0]["cue"], true);
    project.redo(project.stamp()).unwrap();
    check_values(&project);

    let bundle = temp.path().join("Saved Cue.nota");
    let saved = ndms_storage::save_as(project.document(), &bundle).unwrap();
    project.mark_saved_as(saved).unwrap();
    controller.project_saved(&project);
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());

    let mut reopened = ProjectSession::new(ndms_project::ProjectDocument::open(&bundle).unwrap());
    check_values(&reopened);
    let reopened_track = reopened.track_id(0).unwrap();
    assert_ne!(reopened_track, track);
    let other = session(&temp.path().join("Other.nota"), "Guide");
    let packets = [[0x90, 60, 90], [0x80, 60, 0], [0xB0, 21, 0]];
    assert!(midi(&mut loaded, &ctx, &other, &packets).is_empty());
    assert_eq!(
        midi(&mut loaded, &ctx, &reopened, &packets),
        [
            Command::SetCue {
                track: reopened_track,
                value: false,
            },
            Command::SetCueVolume { value: 0.0 },
        ]
    );

    reopened
        .apply_manual(
            reopened.stamp(),
            &[Command::DeleteTrack {
                track: reopened_track,
            }],
        )
        .unwrap();
    assert_eq!(
        midi(&mut loaded, &ctx, &reopened, &packets),
        [Command::SetCueVolume { value: 0.0 }]
    );
}
