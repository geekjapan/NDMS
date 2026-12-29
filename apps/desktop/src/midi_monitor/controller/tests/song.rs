// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action, ActionRequest};
use ndms_session::{ControllerOverride as Change, ControllerTarget as Target};
use serde_json::json;

fn song() -> ProjectSession {
    let tracks = (0..12)
        .map(|i| json!({"name":format!("Track {i}"),"type":0,"volume":0.5}))
        .collect::<Vec<_>>();
    ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":tracks
            }))
            .unwrap(),
    )
}

fn controller() -> Controller {
    let mut controller = Controller::default();
    controller.preferences.source = Some(Port {
        id: 1,
        name: "KL Essential 61 mk3 MIDI".into(),
    });
    controller.rematch_profile(&Catalog::default());
    controller.profile.pickup_choice = Some(false);
    controller.profile_actions_enabled = true;
    controller.connect_input(Subscription::synthetic_for_test());
    controller
}

fn pin(target: Target, number: u8) -> Command {
    Command::SetControllerOverride {
        target,
        change: Change::Pin {
            profile: "arturia.keylab-essential-61-mk3-daw".into(),
            control: format!("cc:1:{number}"),
            label: "Fader".into(),
        },
    }
}

fn poll(
    controller: &mut Controller,
    session: &ProjectSession,
    packets: &[[u8; 3]],
) -> Vec<Command> {
    controller.sync_project(Some(session));
    let now = midi_host_time();
    controller.queue_timed_for_test(session, packets.iter().map(|&p| (now, p)), true);
    controller.poll(
        &Context::default(),
        Some(session),
        session.track_id(0),
        true,
        &mut |_, _, _, _| {},
    )
}

fn frame(
    controller: &mut Controller,
    session: &ProjectSession,
    ctx: &Context,
    click: Option<&str>,
) -> Vec<Command> {
    let mut events = vec![];
    for pass in 0..=usize::from(click.is_some()) {
        let output = ctx.run(
            egui::RawInput {
                events: std::mem::take(&mut events),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controller.sync_project(Some(session));
                    controller.mapping_ui(ui, Some(session), session.track_id(0));
                });
            },
        );
        if pass == 0
            && let Some(label) = click
        {
            let tree = output.platform_output.accesskit_update.unwrap();
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(Action::Click)
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{label} missing: {:?}",
                        tree.nodes
                            .iter()
                            .filter_map(|(_, n)| n.label())
                            .collect::<Vec<_>>()
                    )
                })
                .0;
            events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            }));
        }
    }
    poll(controller, session, &[])
}

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.);
    ctx
}

#[test]
fn unbind_reset_and_pin_from_monitor_survive_bank_changes_and_reopen() {
    let mut session = song();
    let first = session.track_id(0).unwrap();
    let mut c = controller();
    let ctx = context();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,105,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    frame(&mut c, &session, &ctx, Some("Song controller assignments"));
    let edits = frame(&mut c, &session, &ctx, Some("Unbind"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert!(poll(&mut c, &session, &[[0xb0, 105, 127]]).is_empty());
    let edits = frame(&mut c, &session, &ctx, Some("Back to default"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert_eq!(poll(&mut c, &session, &[[0xb0, 105, 127]]).len(), 1);
    frame(&mut c, &session, &ctx, Some("Pin to control"));
    let edits = frame(&mut c, &session, &ctx, Some("CC 106 · Ch 1"));
    session.apply_manual(session.stamp(), &edits).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let copy = ndms_storage::save_as(session.document(), &dir.path().join("copy.nota")).unwrap();
    session.mark_saved_as(copy.clone()).unwrap();
    c.profile.follow_track(11);
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track!=first)
    );
    session.redo(session.stamp()).unwrap();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if *track==first)
    );
    let reopened = ProjectSession::new(copy);
    let mut fresh = controller();
    assert!(
        matches!(&*poll(&mut fresh,&reopened,&[[0xb0,106,127]]),[Command::SetVolume{track,..}] if Some(*track)==reopened.track_id(0))
    );
    assert!(fresh.feedback.is_none() && fresh.preferences.bindings.is_empty());
}

#[test]
fn song_pins_never_grant_transport_or_output_and_buttons_latch() {
    let mut session = song();
    let track = session.track_id(4).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[
                pin(Target::Mute(track), 105),
                pin(Target::Record, 106),
                Command::SetControllerOverride {
                    target: Target::Play,
                    change: Change::Unbind,
                },
                Command::SetControllerOverride {
                    target: Target::Master,
                    change: Change::Unbind,
                },
            ],
        )
        .unwrap();
    let mut c = controller();
    assert!(
        matches!(&*poll(&mut c,&session,&[[0xb0,105,127],[0xb0,105,127]]),[Command::SetMute{track:t,value:true}] if *t==track)
    );
    assert!(
        poll(
            &mut c,
            &session,
            &[
                [0xb0, 105, 127],
                [0xb0, 106, 127],
                [0xb0, 21, 127],
                [0xb0, 113, 0]
            ]
        )
        .is_empty()
    );
    assert!(c.profile_action.is_none() && c.feedback.is_none());
    let ctx = context();
    frame(&mut c, &session, &ctx, Some("Song controller assignments"));
    frame(
        &mut c,
        &session,
        &ctx,
        Some("Allow pinned transport buttons this session"),
    );
    poll(&mut c, &session, &[[0xb0, 106, 0], [0xb0, 106, 127]]);
    assert!(matches!(
        c.profile_action.take(),
        Some((ProfileAction::Record, _))
    ));
    let mut other = song();
    other
        .apply_manual(other.stamp(), &[pin(Target::Record, 106)])
        .unwrap();
    poll(&mut c, &other, &[[0xb0, 106, 127]]);
    assert!(c.profile_action.is_none() && c.feedback.is_none());
}
