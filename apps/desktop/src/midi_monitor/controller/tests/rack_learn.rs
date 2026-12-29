// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, PointerButton, RawInput};
use ndms_session::{DeviceId, DeviceKind, RackEdit, TrackKind};

use super::*;
use crate::midi_monitor::rack_learn::{self, Target};

pub(super) fn rack(
    project: &mut ProjectSession,
    kind: DeviceKind,
    builtin_kind: i32,
) -> (TrackId, DeviceId) {
    project
        .apply_manual(
            project.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Rack".into(),
            }],
        )
        .unwrap();
    let track = project.track_id(1).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::InsertDevice {
                track,
                kind,
                builtin_kind,
                index: 0,
            }],
        )
        .unwrap();
    (track, project.device_id(track, kind, 0).unwrap())
}

fn change(project: &mut ProjectSession, rack: DeviceId, edit: RackEdit) {
    project
        .apply_manual(project.stamp(), &[Command::EditRack { rack, edit }])
        .unwrap();
}

fn midi(
    controller: &mut Controller,
    ctx: &Context,
    project: &ProjectSession,
    packets: &[[u8; 3]],
) -> Vec<Command> {
    controller.sync_project(Some(project));
    controller.test.as_mut().unwrap().queued.extend(packets);
    controller.poll(
        ctx,
        Some(project),
        project.track_id(0),
        true,
        &mut |_, _, _, _| {},
    )
}

fn controller(project: &ProjectSession) -> Controller {
    let mut controller = Controller {
        test: Some(TestPort::default()),
        ..Default::default()
    };
    controller.preferences.source = Some(source());
    controller.preferences.auto_mixer = true;
    controller.sync_project(Some(project));
    controller.learn_rack = true;
    controller
}

pub(super) fn pick(ctx: &Context, project: &ProjectSession, target: Target, label: &str) {
    rack_learn::prepare(ctx, Some(rack_learn::Mode::Shared));
    let frame = |events| {
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(rack_learn::select(ui, label, project.stamp(), target));
                });
            },
        )
    };
    ctx.enable_accesskit();
    let output = frame(vec![]);
    let update = output.platform_output.accesskit_update.unwrap();
    let bounds = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(format!("Learn {label}").as_str()))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    let event = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(vec![Event::PointerMoved(pos), event(true), event(false)]);
}

#[test]
fn rack_midi_learn_chain_follows_reorders_and_reopens() {
    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("source.nota"), "Unrelated track");
    let (track, rack) = rack(&mut project, DeviceKind::Audio, 5);
    for _ in 0..2 {
        change(
            &mut project,
            rack,
            RackEdit::AddChain {
                instrument_kind: None,
            },
        );
    }
    let ctx = Context::default();
    let mut controller = controller(&project);
    let target = Target {
        rack,
        chain: 0,
        solo: false,
    };
    pick(&ctx, &project, target, "Mute chain");
    assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
    let binding = midi(&mut controller, &ctx, &project, &[[0xb0, 7, 127]]);
    assert!(matches!(
        &binding[..],
        [Command::EditRack {
            edit: RackEdit::SetChainMidiMapping { .. },
            ..
        }]
    ));
    project.apply_manual(project.stamp(), &binding).unwrap();
    assert!(!project.rack_state(rack).unwrap().chains[0].mute);

    change(
        &mut project,
        rack,
        RackEdit::MoveChain { chain: 0, index: 1 },
    );
    change(
        &mut project,
        rack,
        RackEdit::DuplicateChain { chain: 0, index: 2 },
    );
    project
        .apply_manual(
            project.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index: 0,
            }],
        )
        .unwrap();
    let output = temp.path().join("saved.nota");
    ndms_storage::save_as(project.document(), &output).unwrap();
    let mut reopened = ProjectSession::new(ndms_project::ProjectDocument::open(&output).unwrap());
    let rack = reopened
        .device_id(reopened.track_id(1).unwrap(), DeviceKind::Audio, 1)
        .unwrap();
    let commands = midi(
        &mut controller,
        &ctx,
        &reopened,
        &[[0xb0, 7, 20], [0xb0, 7, 100], [0xb0, 7, 120], [0xb0, 7, 30]],
    );
    assert_eq!(
        commands,
        [Target {
            rack,
            chain: 1,
            solo: false
        }
        .mix(true)]
    );
    reopened.apply_manual(reopened.stamp(), &commands).unwrap();
    let state = reopened.rack_state(rack).unwrap();
    assert!(!state.chains[0].mute && state.chains[1].mute && !state.chains[2].mute);
    reopened.undo(reopened.stamp()).unwrap();
    assert!(!reopened.rack_state(rack).unwrap().chains[1].mute);
    let destination = reopened.track_id(0).unwrap();
    reopened
        .apply_manual(
            reopened.stamp(),
            &[Command::MoveDeviceToTrack {
                device: rack,
                track: destination,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    let (owner, migrated, chain, _, _) = reopened.rack_midi_mappings().next().unwrap();
    assert_eq!((owner, migrated, chain), (destination, rack, 1));
    assert_eq!(
        midi(&mut controller, &ctx, &reopened, &[[0xb0, 7, 100]]),
        [Target {
            rack,
            chain: 1,
            solo: false
        }
        .mix(true)],
    );
    change(&mut reopened, rack, RackEdit::RemoveChain { chain: 1 });
    assert_eq!(reopened.rack_midi_mappings().count(), 0);
}

#[test]
fn rack_midi_learn_drum_note_inversion_and_stale_pick() {
    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("source.nota"), "Unrelated track");
    let (_, rack) = rack(&mut project, DeviceKind::Instrument, 4);
    change(
        &mut project,
        rack,
        RackEdit::AddChain {
            instrument_kind: None,
        },
    );
    change(
        &mut project,
        rack,
        RackEdit::SetChainTrigger { chain: 0, note: 36 },
    );
    let ctx = Context::default();
    let mut controller = controller(&project);
    let target = Target {
        rack,
        chain: 0,
        solo: true,
    };
    pick(&ctx, &project, target, "Solo pad");
    assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
    change(
        &mut project,
        rack,
        RackEdit::SetChainTrigger { chain: 0, note: 37 },
    );
    assert!(midi(&mut controller, &ctx, &project, &[[0x90, 49, 80]]).is_empty());
    assert!(controller.learn_error.is_some());

    pick(&ctx, &project, target, "Solo pad");
    assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
    assert!(midi(&mut controller, &ctx, &project, &[[0x80, 49, 0]]).is_empty());
    let note = [0x90, 49, 12];
    let binding = midi(&mut controller, &ctx, &project, &[note]);
    project.apply_manual(project.stamp(), &binding).unwrap();
    let (_, _, _, _, mut mapping) = project.rack_midi_mappings().next().unwrap();
    mapping.invert = true;
    project
        .apply_manual(project.stamp(), &[target.mapping(Some(mapping))])
        .unwrap();
    assert!(midi(&mut controller, &ctx, &project, &[note, note]).is_empty());
    let commands = midi(
        &mut controller,
        &ctx,
        &project,
        &[[0x80, 49, 0], [0x80, 49, 0]],
    );
    assert_eq!(commands, [target.mix(true)]);
    project.apply_manual(project.stamp(), &commands).unwrap();
    let pad = &project.rack_state(rack).unwrap().chains[0];
    assert!(pad.solo && !pad.mute);
}

#[test]
fn rack_midi_learn_map_can_edit_buttons_while_listening_is_paused() {
    use eframe::egui::accesskit::{Action, ActionRequest};

    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("paused.nota"), "Unrelated track");
    let (track, rack) = rack(&mut project, DeviceKind::Audio, 5);
    change(
        &mut project,
        rack,
        RackEdit::AddChain {
            instrument_kind: None,
        },
    );
    let target = Target {
        rack,
        chain: 0,
        solo: false,
    };
    let mapping = LaunchMapping::new(ndms_session::LaunchSource::Cc {
        channel: 0,
        number: 7,
    });
    project
        .apply_manual(project.stamp(), &[target.mapping(Some(mapping))])
        .unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut controller = controller(&project);
    controller.listening_paused = true;

    for (label, expected) in [
        (
            "Invert",
            Some(LaunchMapping {
                invert: true,
                ..mapping
            }),
        ),
        ("Remove", None),
    ] {
        controller.sync_project(Some(&project));
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        controller.mapping_ui(ui, Some(&project), Some(track));
                    });
                },
            )
        };
        let output = frame(vec![]);
        let target_id = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
            .0;
        let _ = frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target: target_id,
            data: None,
        })]);
        let commands = midi(&mut controller, &ctx, &project, &[]);
        assert_eq!(commands, [target.mapping(expected)]);
        project.apply_manual(project.stamp(), &commands).unwrap();
        assert_eq!(
            project
                .rack_midi_mappings()
                .next()
                .map(|(_, _, _, _, mapping)| mapping),
            expected
        );
    }
}

#[test]
fn f1055_rack_learn_claims_whole_cc14_and_nrpn_before_the_project_edit_lands() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.json");
    std::fs::write(
        &path,
        serde_json::json!({
            "format":1,"id":"synthetic","name":"Synthetic","pickup":false,
            "match":{"portNames":[source().name]},
            "controls":[
                {"role":"fader","index":1,"message":"cc14","number":7,"channel":1},
                {"role":"fader","index":1,"message":"nrpn","number":300,"channel":1}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut files = ProfileFiles::default();
    files.select(vec![path]);
    let catalog = Catalog::load(&files);
    let ctx = Context::default();
    let mut project = session(&temp.path().join("source.nota"), "Mixer");
    let (_, rack) = rack(&mut project, DeviceKind::Audio, 5);
    change(
        &mut project,
        rack,
        RackEdit::AddChain {
            instrument_kind: None,
        },
    );
    let mut controller = controller(&project);
    controller.rematch_profile(&catalog);
    let cc14 = [[0xb0, 39, 21], [0xb0, 7, 2]];
    let nrpn = [[0xb0, 96, 1], [0xb0, 99, 2], [0xb0, 98, 44], [0xb0, 6, 10]];
    for (solo, packets) in [(false, cc14.as_slice()), (true, nrpn.as_slice())] {
        let target = Target {
            rack,
            chain: 0,
            solo,
        };
        assert!(matches!(
            midi(&mut controller, &ctx, &project, packets).as_slice(),
            [Command::SetVolume { .. }]
        ));
        pick(
            &ctx,
            &project,
            target,
            if solo { "Solo chain" } else { "Mute chain" },
        );
        assert!(midi(&mut controller, &ctx, &project, &[]).is_empty());
        let edit = midi(&mut controller, &ctx, &project, packets);
        assert!(
            matches!(
                edit.as_slice(),
                [Command::EditRack {
                    edit: RackEdit::SetChainMidiMapping { .. },
                    ..
                }]
            ),
            "{edit:?}"
        );
        project.apply_manual(project.stamp(), &edit).unwrap();
        assert!(midi(&mut controller, &ctx, &project, &packets[1..]).is_empty());
        project.undo(project.stamp()).unwrap();
        assert!(matches!(
            midi(&mut controller, &ctx, &project, packets).as_slice(),
            [Command::SetVolume { .. }]
        ));
        project.redo(project.stamp()).unwrap();
        assert!(midi(&mut controller, &ctx, &project, &packets[1..]).is_empty());
    }
}
