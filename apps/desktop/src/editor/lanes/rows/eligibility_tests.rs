// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::AutomationPoint;
use serde_json::json;

use super::*;
use crate::song::{Assets, Song};

const PATTERN_TARGET: LaneKey = Address(2, 0, 16);
const PATTERN_RETRIG: LaneKey = Address(2, 0, 24);
const PATTERN_COMPLEXITY: LaneKey = Address(2, 0, 26);
const PATTERN_OUT: LaneKey = Address(2, 0, 27);

fn session(track: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([track]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn shutter(retrig: bool, automation: Value) -> ProjectSession {
    let mut params = DeviceKind::Audio.builtin_parameter_defaults(19).unwrap();
    params[24] = if retrig { 1. } else { 0. };
    session(json!({
        "type":0, "devices":[{"builtinKind":19,"params":params}], "automation":automation,
    }))
}

fn song(session: &ProjectSession) -> Song {
    Song::read(session, &Assets::empty(false))
}

fn add_point(session: &mut ProjectSession, target: AutomationTarget, value: f64) {
    session
        .apply(
            session.stamp(),
            &[Command::SetAutomationPoint {
                target,
                beat: 1.,
                point: Some(AutomationPoint { value, curve: 0. }),
            }],
        )
        .unwrap();
}

#[test]
fn effect_pickers_offer_the_controls_that_nota_lists() {
    let mut session = shutter(false, json!([]));
    let song = song(&session);
    let owner = Owner::new(&session, song.tracks.first());
    let controls: Vec<_> = owner.controls(DeviceKind::Audio, 0).collect();
    let (_, target) = controls
        .iter()
        .find(|(key, _)| *key == PATTERN_TARGET)
        .unwrap();
    assert_eq!(target.name, "Pattern Target");
    // ArrangementView.Automation.cs:638-641 hides the two that make no sound.
    for hidden in [PATTERN_COMPLEXITY, PATTERN_OUT] {
        assert!(!controls.iter().any(|(key, _)| *key == hidden));
    }
    let retrig = controls
        .iter()
        .find(|(key, _)| *key == PATTERN_RETRIG)
        .unwrap()
        .1
        .lane
        .target;

    let target = target.lane.target;
    add_point(&mut session, target, 0.5);
    add_point(&mut session, retrig, 1.);
    Renderer::prepare(session.document(), 48_000).unwrap();

    // It lists the solo controls, and hides the editor's view and the latency modes.
    for (kind, offered, hidden) in [(0, "Solo Band", "Phase Mode"), (21, "Solo", "View")] {
        let session = self::session(json!({"type":0, "devices":[{"builtinKind":kind}]}));
        let song = self::song(&session);
        let names: Vec<_> = Owner::new(&session, song.tracks.first())
            .controls(DeviceKind::Audio, 0)
            .map(|(_, control)| control.name)
            .collect();
        assert!(
            names.iter().any(|name| name == offered),
            "{kind}: {names:?}"
        );
        assert!(
            !names.iter().any(|name| name == hidden),
            "{kind}: {names:?}"
        );
    }
}

#[test]
fn shutter_saved_lane_stays_editable_after_retrig_is_enabled() {
    let mut session = shutter(
        false,
        json!([{
            "target":2, "deviceIndex":0, "paramIndex":16,
            "points":[{"beat":1.,"value":0.5,"curve":0.}],
        }]),
    );
    let song = song(&session);
    let track = song.tracks.first();
    let device = session
        .device_id(track.unwrap().id, DeviceKind::Audio, 0)
        .unwrap();
    let mut lanes = ArrangementLanes::default();
    lanes.begin(&session);
    let owner = Owner::new(&session, track);
    let row = lanes.rows.entry(owner.id()).or_default();
    assert_eq!(row.parameter(&owner), Some(PATTERN_TARGET));
    assert!(row.resolve(&owner, PATTERN_TARGET).is_some());

    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 24,
                value: 1.,
            }],
        )
        .unwrap();
    Renderer::prepare(session.document(), 48_000).unwrap();
    lanes.begin(&session);
    let owner = Owner::new(&session, track);
    let row = lanes.rows.get_mut(&owner.id()).unwrap();
    assert!(row.resolve(&owner, PATTERN_TARGET).is_some());
    assert!(
        owner
            .controls(DeviceKind::Audio, 0)
            .any(|(key, _)| key == PATTERN_TARGET)
    );
    assert_eq!(owner.points(PATTERN_TARGET).unwrap().len(), 1);

    session.undo(session.stamp()).unwrap();
    lanes.begin(&session);
    let owner = Owner::new(&session, track);
    assert!(
        lanes
            .rows
            .get_mut(&owner.id())
            .unwrap()
            .resolve(&owner, PATTERN_TARGET)
            .is_some()
    );
    Renderer::prepare(session.document(), 48_000).unwrap();

    session.replace(shutter(true, json!([])).document().clone());
    lanes.begin(&session);
    let replaced = self::song(&session);
    let owner = Owner::new(&session, replaced.tracks.first());
    assert!(
        lanes
            .rows
            .entry(owner.id())
            .or_default()
            .resolve(&owner, PATTERN_TARGET)
            .is_some()
    );
}

#[test]
fn chord_picker_offers_strum_and_voice_lanes_with_renderable_tails() {
    let mut session = session(json!({
        "type":1, "instrument":{"kind":0}, "midiEffects":[{"kind":1}],
    }));
    let song = song(&session);
    let track = song.tracks.first();
    let owner = Owner::new(&session, track);
    let device = session
        .device_id(track.unwrap().id, DeviceKind::Midi, 0)
        .unwrap();
    let controls: Vec<_> = owner.controls(DeviceKind::Midi, 0).collect();
    let (_, strum) = controls
        .iter()
        .find(|(_, control)| control.name == "Strum")
        .unwrap();
    assert_eq!(
        strum.lane.target,
        AutomationTarget::Device { device, param: 6 }
    );
    add_point(&mut session, strum.lane.target, 75.);
    let (_, voice) = controls
        .iter()
        .find(|(_, control)| control.name == "Voice 1")
        .unwrap();
    assert_eq!(
        voice.lane.target,
        AutomationTarget::Device { device, param: 0 }
    );
    let target = voice.lane.target;
    add_point(&mut session, target, 0.5);
    Renderer::prepare(session.document(), 48_000).unwrap();
}

#[test]
fn f1016_twin_picker_writes_renderable_named_lanes_and_excludes_the_view() {
    let mut project = session(json!({"type":1, "instrument":{"kind":18}}));
    Renderer::prepare(project.document(), 48_000).unwrap();
    let song = song(&project);
    let track = song.tracks.first().unwrap();
    let owner = Owner::new(&project, Some(track));
    let pad_x = ndms_instruments::twin_authoring::twin_parameter_index("padx").unwrap();
    let view = ndms_instruments::twin_authoring::twin_parameter_index("view").unwrap();
    let controls: Vec<_> = owner.controls(DeviceKind::Instrument, 0).collect();
    assert!(
        controls
            .iter()
            .all(|(key, _)| *key != Address(2, -1, view as i64))
    );
    let (_, control) = controls
        .iter()
        .find(|(key, _)| *key == Address(2, -1, pad_x as i64))
        .unwrap();
    let target = control.lane.target;
    add_point(&mut project, target, 0.8);
    let lane = &project.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["target"], 3);
    assert_eq!(lane["pluginParamId"], "padx");
    Renderer::prepare(project.document(), 48_000).unwrap();

    let AutomationTarget::Device { device, .. } = target else {
        panic!("expected a Twin parameter")
    };
    project
        .apply_manual(
            project.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: pad_x,
                value: 0.4,
            }],
        )
        .unwrap();
    assert_eq!(
        project
            .overridden_automation(Some(track.id))
            .collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(
        project.playback_document().unwrap().manifest()["tracks"][0]["automation"][0]["points"],
        json!([])
    );
    assert_eq!(
        project
            .reenable_automation(project.stamp(), Some(track.id), Some(0))
            .unwrap(),
        1
    );
    assert_eq!(
        project.playback_document().unwrap().manifest()["tracks"][0]["automation"][0]["points"][0]
            ["value"],
        0.8
    );

    let numeric = session(json!({
        "type":1, "instrument":{"kind":18},
        "automation":[{"target":2,"deviceIndex":-1,"paramIndex":pad_x,
            "points":[{"beat":1.0,"value":0.8}]}],
    }));
    // Nota gives a numbered lane without a device nothing to move (EngineAutomation.cpp:122).
    let silent = Renderer::prepare(numeric.document(), 48_000).unwrap();
    assert_eq!(silent.skipped_controls(), [""; 0]);
}

#[test]
fn saved_eq_labels_keep_eligible_automation_lanes() {
    for kind in [0, 13] {
        let mut session = session(json!({"type":0,"devices":[{"builtinKind":kind}]}));
        let view = song(&session);
        let track = view.tracks.first().unwrap();
        let device = session.device_id(track.id, DeviceKind::Audio, 0).unwrap();
        let expected = Address(2, 0, 2);
        let before = Owner::new(&session, Some(track))
            .controls(DeviceKind::Audio, 0)
            .map(|(key, control)| (key, control.name))
            .collect::<Vec<_>>();
        session
            .apply(
                session.stamp(),
                &[Command::SetEqBandLabel {
                    device,
                    band: 0,
                    expected: String::new(),
                    label: "Rumble".into(),
                }],
            )
            .unwrap();
        let owner = Owner::new(&session, Some(track));
        let frequency = owner
            .controls(DeviceKind::Audio, 0)
            .find(|(key, _)| *key == expected)
            .unwrap()
            .1;
        assert_eq!(
            frequency.lane.target,
            AutomationTarget::Device { device, param: 2 }
        );
        let after = owner
            .controls(DeviceKind::Audio, 0)
            .map(|(key, control)| (key, control.name))
            .collect::<Vec<_>>();
        assert_eq!(before, after);
        add_point(&mut session, frequency.lane.target, 250.0);
        Renderer::prepare(session.document(), 48_000).unwrap();
    }
}

#[test]
fn unrecognized_effect_state_keeps_automation_editing_unavailable() {
    let controls = |kind: i32, bytes: Option<&[u8]>| {
        let mut document = ProjectDocument::new();
        let mut device = json!({"builtinKind":kind});
        if let Some(bytes) = bytes {
            let (with_state, state) = document.with_plugin_state(bytes).unwrap();
            document = with_state;
            device["state"] = json!(state);
        }
        let session = ProjectSession::new(
            document
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[{"type":0,"devices":[device]}],
                }))
                .unwrap(),
        );
        let view = song(&session);
        Owner::new(&session, view.tracks.first())
            .controls(DeviceKind::Audio, 0)
            .map(|(key, control)| (key, control.name))
            .collect::<Vec<_>>()
    };
    let mut bytes = b"NEQ1".to_vec();
    bytes.extend([0; 32]);
    // Strata and Chamber take their recordings from the state.
    for kind in [15, 20] {
        assert!(controls(kind, Some(b"Unknown state")).is_empty(), "{kind}");
    }
    // Nota stops reading EQ text at the damage (SlotAnnotationState.h:89-111), and drops every
    // state of a compressor (Device.h:92-93). Both play on, so their controls stay available.
    for (kind, bytes) in [(13, b"Unknown state".as_slice()), (1, bytes.as_slice())] {
        let plain = controls(kind, None);
        assert!(!plain.is_empty());
        assert_eq!(controls(kind, Some(bytes)), plain, "{kind}");
    }
}

#[test]
fn automation_picker_moves_marked_parameters_first_and_keeps_target_identity() {
    use egui::{Context, Event, RawInput, accesskit};

    let mut session = session(json!({
        "type":0, "devices":[{"builtinKind":19},{"builtinKind":19}],
        "automation":[
            {"target":2,"deviceIndex":0,"paramIndex":16,"points":[{"beat":1,"value":0.5}]},
            {"target":0,"points":[{"beat":1,"value":0.4}]},
            {"target":1,"points":[]}
        ],
    }));
    let song = song(&session);
    let track = song.tracks.first();
    let owner = Owner::new(&session, track);
    let mut lanes = ArrangementLanes::default();
    lanes.begin(&session);
    lanes
        .rows
        .entry(owner.id())
        .or_default()
        .select(&owner, VOLUME);
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut frame = |events| {
        ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500., 360.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    lanes.picker(ui, &session, track, 96., LaneKind::Parameter);
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };
    let click = |target| {
        Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        })
    };
    let first = frame(vec![]);
    let button = first
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::ComboBox)
        .unwrap()
        .0;
    let pop = frame(vec![click(button)]);
    let option = |label| {
        pop.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
    };
    let (automated, row) = option("Audio FX 1 · Pattern Target, automated");
    let volume_items: Vec<_> = pop
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Volume, automated"))
        .collect();
    assert_eq!(volume_items.len(), 2);
    assert_ne!(volume_items[0].0, volume_items[1].0);
    let (_, pan) = option("Pan");
    assert!(row.bounds().unwrap().y0 < pan.bounds().unwrap().y0);

    let _ = frame(vec![click(*automated)]);
    let row = lanes.rows.get_mut(&owner.id()).unwrap();
    let selected = row.parameter(&owner).unwrap();
    let resolved = row.resolve(&owner, selected).unwrap();
    let track_id = owner.id().unwrap();
    let device = session.device_id(track_id, DeviceKind::Audio, 0).unwrap();
    assert_eq!(
        resolved.lane.target,
        AutomationTarget::Device { device, param: 16 }
    );
    session
        .apply(session.stamp(), &[Command::MoveDevice { device, index: 1 }])
        .unwrap();
    lanes.begin(&session);
    let owner = Owner::new(&session, track);
    let row = lanes.rows.get_mut(&owner.id()).unwrap();
    let selected = row.parameter(&owner).unwrap();
    assert_eq!(selected, Address(2, 1, 16));
    assert_eq!(
        row.resolve(&owner, selected).unwrap().lane.target,
        AutomationTarget::Device { device, param: 16 }
    );
}

#[test]
fn f2372_custom_picker_follows_named_instrument_and_numeric_effects_without_running_code() {
    let mut session = session(
        json!({"type":1,"instrument":{"kind":20},"midiEffects":[{"kind":7}],"devices":[{"builtinKind":28}]}),
    );
    let track = session.track_id(0).unwrap();
    for (stage, source, key) in [
        (
            DeviceKind::Instrument,
            "export default device({kind:'instrument', params:{amount:percent(25)},voice:{process(){return [amount,0];}}});",
            Address(2, -1, 0),
        ),
        (
            DeviceKind::Midi,
            "export default device({kind:'midi',params:{amount:percent(25)},onNote(n){send(n);}});",
            Address(4, 0, 0),
        ),
        (
            DeviceKind::Audio,
            "export default device({params:{amount:percent(25)},process(l,r){return [amount*l,r];}});",
            Address(2, 0, 0),
        ),
    ] {
        let device = session.device_id(track, stage, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device,
                    source: source.into(),
                }],
            )
            .unwrap();
        let target = AutomationTarget::Device { device, param: 0 };
        add_point(&mut session, target, 0.75);
        let song = song(&session);
        let owner = Owner::new(&session, song.tracks.first());
        let mut lanes = ArrangementLanes::default();
        assert!(
            lanes.follow(&session, song.tracks.first(), target),
            "{stage:?}"
        );
        let mut row = Row::default();
        let control = row.resolve(&owner, key).unwrap();
        assert_eq!(control.name, "amount");
        assert_eq!(control.lane.range, [0., 1.]);
        assert_eq!(control.lane.current, 0.25);
        assert_eq!(owner.points(key).unwrap()[0]["value"], 0.75);
    }
}

#[test]
fn rack_midi_picker_binds_the_second_arp_and_reopens_its_saved_lane() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    for kind in [DeviceKind::Midi, DeviceKind::Instrument] {
        let mut rack = RackState::empty(if kind == DeviceKind::Midi {
            RackKind::Midi
        } else {
            RackKind::Instrument
        });
        rack.chains.push(Chain {
            instrument: Child {
                kind: if kind == DeviceKind::Midi { -1 } else { 0 },
                ..Child::default()
            },
            midi: vec![
                Child {
                    kind: 0,
                    params: vec![6.],
                    ..Child::default()
                };
                2
            ],
            ..Chain::default()
        });
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut track = json!({"type":1,"instrument":{"kind":0}});
        if kind == DeviceKind::Midi {
            track["midiEffects"] = json!([{"kind":6,"state":state}]);
        } else {
            track["instrument"] = json!({"kind":3,"state":state});
        }
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({"formatVersion":39,"tracks":[track]}))
                .unwrap(),
        );
        let song_data = song(&session);
        let owner = Owner::new(&session, song_data.tracks.first());
        let rack = session
            .device_id(session.track_id(0).unwrap(), kind, 0)
            .unwrap();
        let target = AutomationTarget::RackMidi {
            rack,
            chain: 0,
            slot: 1,
            param: 0,
        };
        let mut row = Row::default();
        let (_, control) = row
            .controls(&owner, kind, 0)
            .iter()
            .find(|(_, c)| c.lane.target == target)
            .expect("second nested Arp Rate");
        assert_eq!(control.lane.current, 6.);
        assert_eq!(control.lane.range, [0., 7.]);
        assert_eq!(control.lane.levels, 8);
        assert!(control.name.contains("Rate"));
        add_point(&mut session, target, 7.);
        let updated = song(&session);
        let owner = Owner::new(&session, updated.tracks.first());
        let mut row = Row::default();
        let selected = row.parameter(&owner).unwrap();
        assert_eq!(row.resolve(&owner, selected).unwrap().lane.target, target);
        assert_eq!(owner.points(selected).unwrap()[0]["value"], 7.);
        Renderer::prepare(session.document(), 48_000).unwrap();
    }
}

/// RackCore.h:396 names a rack's parameters "Macro 1" to "Macro 8". The lane stores the ID of an
/// instrument or effect rack's macro and counts a MIDI rack's (IRackAccess.cs:142,391).
#[test]
fn macros_of_every_rack_are_offered_and_reopen_their_saved_lanes() {
    use ndms_racks::{RackKind, RackState};

    for (stage, kind, code, master) in [
        (DeviceKind::Instrument, RackKind::Instrument, 3, false),
        (DeviceKind::Instrument, RackKind::Drum, 4, false),
        (DeviceKind::Audio, RackKind::Audio, 5, false),
        (DeviceKind::Audio, RackKind::Audio, 5, true),
        (DeviceKind::Midi, RackKind::Midi, 6, false),
    ] {
        let name = format!("{kind:?}, Master {master}");
        let rack = RackState {
            macro_values: std::array::from_fn(|i| i as f32 / 8.),
            ..RackState::empty(kind)
        };
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut track = json!({"type":1,"instrument":{"kind":0}});
        let mut master_node = json!({});
        match stage {
            DeviceKind::Instrument => track["instrument"] = json!({"kind":code,"state":state}),
            DeviceKind::Midi => track["midiEffects"] = json!([{"kind":code,"state":state}]),
            // The first device moves the rack to slot 1.
            DeviceKind::Audio if master => {
                master_node["devices"] =
                    json!([{"builtinKind":4},{"builtinKind":code,"state":state}]);
            }
            DeviceKind::Audio => {
                track["devices"] = json!([{"builtinKind":4},{"builtinKind":code,"state":state}]);
            }
        }
        let slot = usize::from(stage == DeviceKind::Audio);
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({"formatVersion":39,"master":master_node,"tracks":[track]}))
                .unwrap(),
        );
        let before = song(&session);
        let owner = Owner::new(&session, before.tracks.first().filter(|_| !master));
        let macros: Vec<_> = Row::default()
            .controls(&owner, stage, slot)
            .iter()
            .map(|(_, control)| control.clone())
            .collect();
        assert_eq!(macros.len(), 8, "{name}");
        for (index, control) in macros.iter().enumerate() {
            assert_eq!(control.name, format!("Macro {}", index + 1), "{name}");
            assert_eq!(control.lane.current, index as f64 / 8., "{name}");
            assert_eq!(control.lane.range, [0., 1.], "{name}");
        }

        let target = macros[2].lane.target;
        let key = owner.address(target).unwrap();
        assert!(!owner.automated(key));
        add_point(&mut session, target, 0.75);
        let after = song(&session);
        let owner = Owner::new(&session, after.tracks.first().filter(|_| !master));
        let lane = &owner.node["automation"][0];
        if stage == DeviceKind::Midi {
            assert_eq!(
                (&lane["target"], &lane["paramIndex"]),
                (&json!(4), &json!(2))
            );
        } else {
            assert_eq!(lane["pluginParamId"], "macro3", "{name}");
        }
        let mut row = Row::default();
        assert_eq!(row.parameter(&owner), Some(key), "{name}");
        assert_eq!(row.resolve(&owner, key).unwrap().lane.target, target);
        assert_eq!(owner.points(key).unwrap()[0]["value"], 0.75, "{name}");
        Renderer::prepare(session.document(), 48_000).unwrap();

        session.undo(session.stamp()).unwrap();
        let undone = song(&session);
        let owner = Owner::new(&session, undone.tracks.first().filter(|_| !master));
        assert!(!owner.automated(key), "{name}");
    }
}

#[test]
fn f2372_rack_picker_preserves_the_owner_chain_and_slot_of_each_custom_curve() {
    use ndms_session::RackEdit;
    let mut session = session(json!({"type":0, "devices":[{"builtinKind":5}]}));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    let add = edit(RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind: 28,
    });
    session
        .apply(
            session.stamp(),
            &[
                edit(RackEdit::AddChain {
                    instrument_kind: None,
                }),
                add.clone(),
                add,
            ],
        )
        .unwrap();
    let before = song(&session);
    let owner = Owner::new(&session, before.tracks.first());
    let choices = owner
        .controls(DeviceKind::Audio, 0)
        .filter(|(_, control)| matches!(control.lane.target, AutomationTarget::RackCustom { .. }))
        .collect::<Vec<_>>();
    assert_eq!(choices.len(), 2);
    assert_ne!(choices[0].0, choices[1].0);
    let (address, control) = &choices[1];
    assert!(control.name.contains("Custom Audio Effect 2"));
    let target = control.lane.target;
    assert_eq!(owner.address(target), Some(*address));
    add_point(&mut session, target, 0.25);
    let after = song(&session);
    let owner = Owner::new(&session, after.tracks.first());
    assert!(!owner.automated(choices[0].0));
    let mut row = Row::default();
    assert_eq!(row.parameter(&owner), Some(*address));
    assert_eq!(row.resolve(&owner, *address).unwrap().lane.target, target);
    assert_eq!(owner.points(*address).unwrap()[0]["value"], 0.25);
}

#[test]
fn built_in_rack_effects_take_editable_lanes_on_tracks_and_the_master() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let utility = |gain| Child {
        kind: 4,
        params: vec![gain],
        ..Child::default()
    };
    let rack = |kind: RackKind| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            instrument: Child {
                kind: if kind == RackKind::Audio { -1 } else { 0 },
                ..Child::default()
            },
            effects: vec![utility(0.), utility(-3.)],
            ..Chain::default()
        });
        rack
    };
    let mut nested = RackState::empty(RackKind::Instrument);
    nested.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(rack(RackKind::Drum))),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut document = ProjectDocument::new();
    let mut store = |rack: RackState| {
        let (next, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        reference
    };
    let [instrument, drum, audio, nested] = [
        rack(RackKind::Instrument),
        rack(RackKind::Drum),
        rack(RackKind::Audio),
        nested,
    ]
    .map(&mut store);
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":instrument}},
        {"type":1,"instrument":{"kind":4,"state":drum}},
        {"type":0,"devices":[{"builtinKind":4},{"builtinKind":5,"state":audio}]},
        {"type":1,"instrument":{"kind":3,"state":nested},"automation":[
            {"target":2,"deviceIndex":-100_000,"chain":0,"slot":1,"paramIndex":0,
             "points":[{"beat":0.0,"value":-6.0}]}
        ]}
    ]);
    manifest["master"]["devices"] = json!([{"builtinKind":5,"state":audio}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    for (track, stage, slot) in [
        (Some(0), DeviceKind::Instrument, 0),
        (Some(1), DeviceKind::Instrument, 0),
        (Some(2), DeviceKind::Audio, 1),
        (None, DeviceKind::Audio, 0),
    ] {
        let id = track.map_or(TrackId::MASTER, |index| session.track_id(index).unwrap());
        let rack = session.device_id(id, stage, slot).unwrap();
        let target = AutomationTarget::RackAudio {
            rack,
            chain: 0,
            slot: 1,
            param: 0,
        };
        let data = song(&session);
        let owner = Owner::new(&session, track.map(|index| &data.tracks[index]));
        let mut row = Row::default();
        let (key, control) = row
            .controls(&owner, stage, slot)
            .iter()
            .find(|(_, control)| control.lane.target == target)
            .expect("second Utility Gain");
        assert_eq!(owner.address(target), Some(*key));
        assert_eq!(control.label(), "Chain 1 · Utility 2 · Gain");
        assert_eq!(control.lane.current, -3.);
        assert_eq!(control.lane.range, [-24., 24.]);
        let (key, sibling) = (*key, row.controls(&owner, stage, slot)[0].0);
        assert_ne!(key, sibling);

        add_point(&mut session, target, -12.);
        let data = song(&session);
        let owner = Owner::new(&session, track.map(|index| &data.tracks[index]));
        let mut lanes = ArrangementLanes::default();
        assert!(lanes.follow(&session, track.map(|index| &data.tracks[index]), target));
        let mut row = Row::default();
        assert_eq!(row.parameter(&owner), Some(key));
        assert_eq!(row.resolve(&owner, key).unwrap().lane.target, target);
        assert!(row.read_only(&owner).is_none());
        assert_eq!(owner.points(key).unwrap()[0]["value"], -12.);
        assert!(!owner.automated(sibling));
        Renderer::prepare(session.document(), 48_000).unwrap();
    }
    // A Drum Rack held by a chain plays its lanes, but the original has no edit path to it.
    let data = song(&session);
    let owner = Owner::new(&session, data.tracks.get(3));
    let mut row = Row::default();
    assert_eq!(row.parameter(&owner), None);
    assert!(row.read_only(&owner).is_some());
}
