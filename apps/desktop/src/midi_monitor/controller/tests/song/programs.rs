// SPDX-License-Identifier: AGPL-3.0-only
// Plug-ins and Custom devices that MidiLearnService.cs:446-540 saves with a song.

use std::collections::HashMap;

use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{DeviceId, DeviceKind, RackCustomParameter, RackEdit, RackHostedAddress};

use super::*;
use crate::custom_devices::{
    Action as CustomAction, Device, RackOwner, Review, Target as CustomTarget,
};

const PLUGIN: PluginId = PluginId::Vst3([42; 16]);
const CUTOFF: u32 = 0xf000_0013;
const KNOB: [u8; 3] = [0xb1, 36, 127];

fn song_with(rack: &RackState, stage: DeviceKind) -> ProjectSession {
    let (document, state) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type": 1, "name": "Keys"});
    match stage {
        DeviceKind::Instrument => track["instrument"] = json!({"kind": 3, "state": state}),
        _ => track["devices"] = json!([{"builtinKind": 5, "state": state}]),
    }
    let manifest = json!({"formatVersion": 39, "tracks": [track]});
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn reopen(session: &ProjectSession) -> (tempfile::TempDir, ndms_project::ProjectDocument) {
    let folder = tempfile::tempdir().unwrap();
    let document =
        ndms_storage::save_as(session.document(), &folder.path().join("Learn.nota")).unwrap();
    (folder, document)
}

fn rack(session: &ProjectSession, stage: DeviceKind) -> DeviceId {
    let track = session.track_id(0).unwrap();
    session.device_id(track, stage, 0).unwrap()
}

/// The first controller of a computer, with learning set to the song.
fn learner(session: &ProjectSession) -> Controller {
    let mut controller = controller();
    let label = Some("Save MIDI Learn in song");
    frame(&mut controller, session, &context(), label);
    controller
}

fn info(names: &[(u32, &str)]) -> PluginInfo {
    PluginInfo {
        descriptor: PluginDescriptor {
            sidechain: None,
            id: PLUGIN,
            name: "Synthetic".into(),
            vendor: None,
            category: None,
            version: 1,
            instrument: true,
        },
        sample_rate: 48_000.0,
        latency_frames: 0,
        parameter_timing: ParameterTiming::BlockStart,
        supports_offline_info: false,
        instrument: true,
        parameters: names
            .iter()
            .map(|&(id, name)| ParameterInfo {
                id,
                name: name.into(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
            })
            .collect(),
    }
}

/// Activates a plug-in of the rack, as its Allow button does, and returns its address.
fn activate(session: &mut ProjectSession, slot: Option<usize>) -> hosted::Device {
    let rack = rack(session, DeviceKind::Instrument);
    let edit = RackEdit::ActivateHostedChild {
        chain: 0,
        slot,
        plugin_id: PLUGIN,
    };
    let command = Command::EditRack { rack, edit };
    session.apply(session.stamp(), &[command]).unwrap();
    let address = RackHostedAddress {
        drum: None,
        chain: 0,
        slot,
    };
    hosted::Device {
        generation: session.stamp().generation,
        track: session.track_id(0).unwrap(),
        id: session.rack_hosted_id(rack, address).unwrap(),
        plugin: PLUGIN,
    }
}

fn hosted_poll(
    controller: &mut Controller,
    session: &ProjectSession,
    surface: Option<&hosted::Surface<'_>>,
    intent: Option<hosted::Intent>,
    packets: &[[u8; 3]],
) -> (Vec<Command>, Vec<hosted::Edit>) {
    controller.sync_project(Some(session));
    let now = midi_host_time();
    controller.queue_timed_for_test(session, packets.iter().map(|&p| (now, p)), true);
    let surfaces = surface
        .copied()
        .and_then(|surface| hosted::Surfaces::new([surface]));
    let (commands, edits, _, _) = controller.poll_with_hosted(
        &Context::default(),
        (Some(session), session.track_id(0)),
        (true, false),
        (surfaces.as_ref(), intent),
        &mut |_, _, _, _| {},
        None,
    );
    (commands, edits)
}

#[test]
fn a_plug_in_control_inside_a_rack_is_learned_into_the_song() {
    let hosted = || Child {
        plugin_id: PLUGIN.to_string(),
        kind: -1,
        ..Default::default()
    };
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: hosted(),
        effects: vec![hosted()],
        ..Default::default()
    });
    let readings = HashMap::new();
    let list = info(&[(77, "Level"), (CUTOFF, "Cutoff")]);
    for (slot, kind, sub) in [(None, 24, 0), (Some(0), 23, 0)] {
        let mut session = song_with(&state, DeviceKind::Instrument);
        let mut c = learner(&session);
        let device = activate(&mut session, slot);
        let surface = hosted::Surface {
            device,
            info: &list,
            readings: &readings,
        };
        let address = hosted::Address {
            device,
            parameter: CUTOFF,
        };
        let intent = Some(hosted::Intent::Learn(address, "Cutoff".into()));
        let (commands, _) = hosted_poll(&mut c, &session, Some(&surface), intent, &[]);
        assert!(commands.is_empty());
        let packets = [[0xb1, 36, 1]];
        let (commands, _) = hosted_poll(&mut c, &session, Some(&surface), None, &packets);
        assert!(
            matches!(commands.as_slice(), [Command::SetSongMidiMapping { name, .. }] if name == "Cutoff"),
            "{commands:?} {:?}",
            c.learn_error
        );
        session.apply_manual(session.stamp(), &commands).unwrap();
        let row = &session.document().midi_map_rows()[0];
        assert_eq!(
            [
                &row["Kind"],
                &row["DeviceIndex"],
                &row["ParamIndex"],
                &row["Sub"]
            ],
            [&json!(kind), &json!(-1), &json!(1), &json!(sub)]
        );

        // Another computer has no approval, and later its version lists the controls differently.
        let (_saved, saved_doc) = reopen(&session);
        let mut opened = ProjectSession::new(saved_doc);
        let mut other = controller();
        let (commands, edits) = hosted_poll(&mut other, &opened, None, None, &[KNOB]);
        assert!(commands.is_empty() && edits.is_empty());
        let device = activate(&mut opened, slot);
        let moved = info(&[(CUTOFF, "Cutoff frequency"), (77, "Level")]);
        let surface = hosted::Surface {
            device,
            info: &moved,
            readings: &readings,
        };
        let (commands, edits) = hosted_poll(&mut other, &opened, Some(&surface), None, &[KNOB]);
        assert!(commands.is_empty());
        let found: Vec<_> = edits.iter().map(|e| (e.address, e.normalized)).collect();
        let address = hosted::Address {
            device,
            parameter: CUTOFF,
        };
        assert_eq!(found, [(address, 1.0)]);

        // A row that Nota wrote has only the position.
        let mut document = opened.document().clone();
        let row = &mut document.edit_midi_map().unwrap()[0];
        row.as_object_mut().unwrap().remove("NdmsPlugin");
        let mut nota = ProjectSession::new(document);
        let device = activate(&mut nota, slot);
        let surface = hosted::Surface {
            device,
            info: &list,
            readings: &readings,
        };
        let (_, edits) = hosted_poll(&mut controller(), &nota, Some(&surface), None, &[KNOB]);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].address.parameter, CUTOFF);
    }
}

#[test]
fn a_custom_effect_inside_a_rack_is_learned_into_the_song_and_still_needs_approval() {
    let ctx = context();
    let state = RackState::empty(RackKind::Audio);
    let mut session = song_with(&state, DeviceKind::Audio);
    let bus = rack(&session, DeviceKind::Audio);
    let edit = |edit| Command::EditRack { rack: bus, edit };
    let add = || {
        edit(RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 28,
        })
    };
    let chain = edit(RackEdit::AddChain {
        instrument_kind: None,
    });
    let commands = [chain, add(), add()];
    session.apply(session.stamp(), &commands).unwrap();
    let mut c = learner(&session);
    let choices = device::choices(&session, session.track_id(0).unwrap());
    let label = "1 Rack · Chain 1 · 2 Custom Audio Effect · gain";
    let (target, _) = choices
        .iter()
        .find(|(_, name)| name == label)
        .unwrap_or_else(|| panic!("{:?}", choices.iter().map(|c| &c.1).collect::<Vec<_>>()));
    c.learn_target(LearnTarget::Device(*target));
    let commands = poll(&mut c, &session, &[[0xb1, 36, 1]]);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let row = &session.document().midi_map_rows()[0];
    assert_eq!(
        [
            &row["Kind"],
            &row["DeviceIndex"],
            &row["ParamIndex"],
            &row["Sub"]
        ],
        [&json!(23), &json!(0), &json!(0), &json!(1)]
    );

    let (_saved, mut document) = reopen(&session);
    for nota in [false, true] {
        if nota {
            // A row that Nota wrote names only the slot.
            let row = &mut document.edit_midi_map().unwrap()[0];
            row.as_object_mut().unwrap().remove("NdmsCustom");
        }
        let mut app = crate::Desktop::empty(None, vec![]);
        app.replace(document.clone(), &ctx);
        let mut c = controller();
        let turn = |app: &mut crate::Desktop, c: &mut Controller| {
            let session = &app.workspace.as_ref().unwrap().session;
            let before = session.stamp();
            let commands = poll(c, session, &[KNOB, [0xb1, 36, 0]]);
            app.dispatch(crate::Action::ControllerCommands(commands.clone()), &ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            (commands, session.stamp() != before)
        };
        let (commands, edited) = turn(&mut app, &mut c);
        let session = &app.workspace.as_ref().unwrap().session;
        let id = rack(session, DeviceKind::Audio);
        let control = RackCustomParameter {
            outer_chain: None,
            chain: 0,
            slot: 1,
            parameter: 0,
        };
        assert_eq!(
            commands.last().and_then(Command::custom_rack_parameter),
            Some((id, control, 0.0))
        );
        assert!(!edited, "an effect without approval must not change");

        let owner = RackOwner::Track(Device {
            track: session.track_id(0).unwrap(),
            stage: DeviceKind::Audio,
            id,
        });
        // Approval of the neighbor is no approval of this effect.
        for (slot, allowed) in [(0, false), (1, true)] {
            let session = &app.workspace.as_ref().unwrap().session;
            let place = CustomTarget::Rack {
                owner,
                outer_chain: None,
                chain: 0,
                slot,
            };
            let review = Review::read(session, place).unwrap();
            let stamp = session.stamp();
            app.apply_custom_device_action(CustomAction::Approve { stamp, review }, &ctx)
                .unwrap();
            assert_eq!(turn(&mut app, &mut c).1, allowed, "{slot}");
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let controls = Review::controller_parameters(
            session,
            CustomTarget::Rack {
                owner,
                outer_chain: None,
                chain: 0,
                slot: 1,
            },
        );
        assert_eq!(controls.unwrap().parameters[0].current, 0.0);
    }
}
