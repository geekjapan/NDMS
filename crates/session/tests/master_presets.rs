// SPDX-License-Identifier: AGPL-3.0-only
// Nota's Master is a track for presets: TrackCollection.FindById (TrackCollection.cs:54-58),
// PresetService Capture, Apply and ApplyInPlace (PresetService.cs:26-110, 448-462, 829-845).

use std::sync::Arc;

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use ndms_session::{
    Command, DeviceKind, PluginId, ProjectSession, SessionError, TrackId,
    preset::{self, PresetPatch, PresetTarget, factory_catalog},
};
use serde_json::{Value, json};

const AUDIO: DeviceKind = DeviceKind::Audio;
const MASTER: TrackId = TrackId::MASTER;

fn project(devices: Value, master: Value) -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": devices}],
                "master": master
            }))
            .unwrap(),
    )
}

fn master(session: &ProjectSession) -> &Value {
    &session.document().manifest()["master"]
}

fn apply(session: &mut ProjectSession, command: Command) -> Result<(), SessionError> {
    session.apply(session.stamp(), &[command]).map(|_| ())
}

fn place(target: PresetTarget, patch: &PresetPatch, tag: Option<(&str, &str)>) -> Command {
    Command::ApplyDevicePreset {
        target,
        patch: patch.clone(),
        tag: tag.map(|(id, name)| (id.into(), name.into())),
    }
}

/// A Clean Gain preset with one named value.
fn gain(value: f64) -> PresetPatch {
    let mut values: Vec<_> = ndms_effects::builtin_parameters(4)
        .unwrap()
        .iter()
        .map(|parameter| f64::from(parameter.default))
        .collect();
    values[0] = value;
    PresetPatch::from_values(AUDIO, 4, &values).unwrap()
}

#[test]
fn f1659_every_built_in_master_effect_captures_like_the_same_track_effect() {
    let mut effects = 0;
    for kind in 0..64 {
        if kind == 5 || kind == 28 || !ndms_effects::builtin_is_supported(kind) {
            continue;
        }
        let device = json!({"builtinKind": kind});
        let session = project(json!([device]), json!({"devices": [device]}));
        let track = session.track_id(0).unwrap();
        let expected = preset::capture(&session, track, AUDIO, 0);
        let Ok(expected) = expected else {
            assert!(preset::capture(&session, MASTER, AUDIO, 0).is_err());
            continue;
        };
        effects += 1;
        assert_eq!(
            preset::capture(&session, MASTER, AUDIO, 0).unwrap(),
            expected
        );
        assert_eq!(
            preset::capture_target(&session, MASTER, AUDIO, 0).unwrap(),
            preset::capture_target(&session, track, AUDIO, 0).unwrap()
        );
        for (kind, index) in [
            (AUDIO, 1),
            (DeviceKind::Midi, 0),
            (DeviceKind::Instrument, 0),
        ] {
            assert!(preset::capture(&session, MASTER, kind, index).is_err());
        }
    }
    assert!(effects > 20, "{effects}");
}

#[test]
fn f2254_append_to_master_lands_last_without_a_tag_in_one_undo_step() {
    let mut session = project(
        json!([{"builtinKind": 2}]),
        json!({"devices": [{"builtinKind": 2, "extension": "keep"}]}),
    );
    let first = session.master_audio_device_id(0).unwrap();
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        place(PresetTarget::Append(MASTER), &gain(6.0), None),
    )
    .unwrap();
    let added = session.master_audio_device_id(1).unwrap();
    assert_eq!(session.master_audio_device_id(0), Some(first));
    let devices = master(&session)["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0], before["master"]["devices"][0]);
    assert_eq!(devices[1]["builtinKind"], 4);
    assert_eq!(devices[1]["params"][0], 6.0);
    // PresetTools.cs:49-50 adds the device without marking it.
    assert!(devices[1]["preset"].is_null());
    assert_eq!(preset::state(&session, MASTER, AUDIO, 1).id, "");
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.master_audio_device_id(1), Some(added));
}

#[test]
fn f2254_a_project_without_a_master_node_takes_a_preset() {
    for manifest in [
        json!({"formatVersion": 39, "tracks": []}),
        json!({"formatVersion": 39, "tracks": [], "master": {}}),
    ] {
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut session = ProjectSession::new(document);
        apply(
            &mut session,
            place(PresetTarget::Append(MASTER), &gain(-3.0), None),
        )
        .unwrap();
        assert_eq!(master(&session)["devices"][0]["params"][0], -3.0);
    }
}

#[test]
fn f2254_in_place_on_master_sets_sound_tag_and_link_base_together() {
    let cable = |track: i32| json!([{"sourceKind": 0, "targetTrack": track, "device": 0, "param": 0, "base": 1.0}]);
    let mut session = project(
        json!([{"builtinKind": 2}]),
        json!({"devices": [{"builtinKind": 4, "params": [1.0], "extension": "keep"}],
               "cvLinks": cable(-1)}),
    );
    let device = session.master_audio_device_id(0).unwrap();
    let before = session.document().manifest().clone();
    let target = PresetTarget::InPlace {
        track: MASTER,
        index: 0,
    };
    apply(
        &mut session,
        place(target, &gain(6.0), Some(("factory:x", "Loud"))),
    )
    .unwrap();
    let state = preset::state(&session, MASTER, AUDIO, 0);
    assert_eq!(
        (state.id.as_str(), state.name.as_str(), state.modified),
        ("factory:x", "Loud", false)
    );
    assert_eq!(master(&session)["devices"][0]["extension"], "keep");
    assert_eq!(master(&session)["cvLinks"][0]["base"], 6.0);
    assert_eq!(session.master_audio_device_id(0), Some(device));
    apply(
        &mut session,
        Command::SetDeviceParameter {
            device,
            index: 0,
            value: 3.0,
        },
    )
    .unwrap();
    assert!(preset::state(&session, MASTER, AUDIO, 0).modified);
    // Without a tag the old one stays.
    apply(&mut session, place(target, &gain(6.0), None)).unwrap();
    let state = preset::state(&session, MASTER, AUDIO, 0);
    assert_eq!((state.id.as_str(), state.modified), ("factory:x", false));
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f2254_master_refuses_other_families_and_missing_devices_without_an_edit() {
    let mut session = project(
        json!([]),
        json!({"devices": [{"builtinKind": 2}, {"builtinKind": 28}]}),
    );
    let midi = factory_catalog()
        .iter()
        .find(|preset| preset.kind == DeviceKind::Midi)
        .unwrap()
        .patch(true)
        .unwrap();
    let at = |index| PresetTarget::InPlace {
        track: MASTER,
        index,
    };
    let stamp = session.stamp();
    // Nota adds a MIDI effect here and drops it on save (MasterDto has no field for it).
    for (target, patch) in [
        (PresetTarget::Append(MASTER), &midi),
        (at(0), &midi),
        (at(0), &gain(1.0)),
        (at(2), &gain(1.0)),
    ] {
        assert!(matches!(
            apply(&mut session, place(target, patch, None)),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    let rack = preset::RackPreset {
        state: RackState::empty(RackKind::Midi).encode().unwrap(),
        samples: vec![],
        grain_samples: vec![],
        custom_sources: Default::default(),
        bypassed: false,
    };
    let command = rack_command(PresetTarget::Append(MASTER), DeviceKind::Midi, 6, rack);
    assert!(apply(&mut session, command).is_err());
    assert_eq!(session.stamp(), stamp);
}

fn rack_command(
    target: PresetTarget,
    kind: DeviceKind,
    builtin_kind: i32,
    preset: preset::RackPreset,
) -> Command {
    Command::ApplyRackPreset {
        target,
        kind,
        builtin_kind,
        preset: Arc::new(preset),
    }
}

fn rack_state(name: &str, hosted: bool) -> RackState {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.macro_values[0] = 0.625;
    let mut effects = vec![Child {
        kind: 4,
        params: vec![3.0],
        ..Child::default()
    }];
    if hosted {
        effects.push(Child {
            kind: -1,
            plugin_id: PluginId::Vst2(0x4e44_4732).to_string(),
            ..Child::default()
        });
    }
    rack.chains = ["A", "B"]
        .map(|suffix| Chain {
            name: format!("{name} {suffix}"),
            effects: effects.clone(),
            ..Chain::default()
        })
        .to_vec();
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    });
    rack
}

/// Track 0 and Master both start with the same rack. Master also has a Gain.
fn rack_project(state: &RackState) -> ProjectSession {
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let rack = json!({"builtinKind": 5, "state": reference, "bypassed": true});
    let nested = |chain: i32| json!({"host": 0, "chain": chain, "slot": 0, "source": 0});
    ProjectSession::new(
        document
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": [rack]}],
                "master": {
                    "devices": [rack, {"builtinKind": 4, "params": [1.0]}],
                    "nestedSidechains": [nested(1)],
                    "automation": [
                        {"target": 2, "deviceIndex": 1, "paramIndex": 0, "points": [{"beat": 0, "value": 1}]}
                    ]
                }
            }))
            .unwrap(),
    )
}

fn stored(session: &ProjectSession, node: &Value) -> RackState {
    let path = session
        .document()
        .resolve_bundle_file(node["state"].as_str().unwrap())
        .unwrap();
    RackState::decode(RackKind::Audio, &std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn f1659_a_master_rack_captures_and_appends_like_a_track_rack() {
    let state = rack_state("Saved", false);
    let mut session = rack_project(&state);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let captured = preset::capture_rack(&session, MASTER, AUDIO, 0).unwrap();
    assert_eq!(
        captured,
        preset::capture_rack(&session, track, AUDIO, 0).unwrap()
    );
    assert!(captured.bypassed);
    for (track, index) in [(MASTER, 1), (MASTER, 2), (track, 1)] {
        assert!(matches!(
            preset::capture_rack(&session, track, AUDIO, index),
            Err(SessionError::InvalidEdit(_))
        ));
    }
    assert_eq!(session.stamp(), stamp);

    let before = session.document().manifest().clone();
    let command = rack_command(PresetTarget::Append(MASTER), AUDIO, 5, captured);
    apply(&mut session, command).unwrap();
    let devices = master(&session)["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 3);
    assert_eq!(
        devices[..2],
        before["master"]["devices"].as_array().unwrap()[..]
    );
    assert_eq!(devices[2]["bypassed"], true);
    assert_eq!(stored(&session, &devices[2]), state);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f1659_replacing_a_master_rack_retires_its_routes_and_keeps_its_neighbours() {
    let next = rack_state("Next", false);
    let captured = preset::capture_rack(&rack_project(&next), MASTER, AUDIO, 0).unwrap();
    let in_place = PresetTarget::InPlace {
        track: MASTER,
        index: 0,
    };
    for hosted in [false, true] {
        let mut session = rack_project(&rack_state("Old", hosted));
        let rack = session.master_audio_device_id(0).unwrap();
        let gain = session.master_audio_device_id(1).unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let direct = apply(
            &mut session,
            rack_command(in_place, AUDIO, 5, captured.clone()),
        );
        let reviewed = session.preview_rack_replacement(session.stamp(), rack, AUDIO, 5, &captured);
        if hosted {
            // A rack with a hosted device needs the owner's confirmation, as on a track.
            assert!(direct.is_err());
            assert_eq!(session.stamp(), stamp);
            session.commit_preview(reviewed.unwrap()).unwrap();
        } else {
            direct.unwrap();
            assert!(reviewed.is_err());
        }
        let after = master(&session);
        assert_eq!(stored(&session, &after["devices"][0]), next);
        assert_eq!(after["devices"][1], before["master"]["devices"][1]);
        assert_eq!(after["automation"], before["master"]["automation"]);
        assert!(
            after["nestedSidechains"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
        assert_eq!(session.master_audio_device_id(0), Some(rack));
        assert_eq!(session.master_audio_device_id(1), Some(gain));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f2254_hosted_presets_land_on_master_bypassed_and_reload_the_exact_card() {
    let plugin_id = PluginId::Vst2(0x4e44_4732);
    let mut session = project(json!([]), json!({"devices": [{"builtinKind": 4}]}));
    let before = session.document().manifest().clone();
    let load = |index, existing, plugin_id, bytes: &[u8]| Command::ApplyHostedPreset {
        track: MASTER,
        index: Some(index),
        existing,
        plugin_id,
        plugin_name: "Fixture".into(),
        preset_name: "Synthetic".into(),
        bytes: bytes.to_vec(),
    };
    let stamp = session.stamp();
    for wrong in [
        load(2, None, plugin_id, &[1]),
        load(1, None, plugin_id, &[]),
    ] {
        assert!(apply(&mut session, wrong).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    apply(&mut session, load(1, None, plugin_id, &[1, 2])).unwrap();
    let device = session.master_audio_device_id(1).unwrap();
    let bytes = |session: &ProjectSession| {
        let (slot, node) = session.hosted_device(MASTER, device, plugin_id).unwrap();
        assert_eq!(slot, Some(1));
        assert_eq!(node["bypassed"], true);
        assert_eq!(node["preset"]["name"], "Synthetic");
        let reference = node["state"].as_str().unwrap();
        ndms_session::read_hosted_plugin_state(session.document(), plugin_id, reference)
            .unwrap()
            .as_bytes()
            .to_vec()
    };
    assert_eq!(bytes(&session), [1, 2]);
    let wrong = load(1, Some(device), PluginId::Vst2(7), &[3]);
    assert!(apply(&mut session, wrong).is_err());
    apply(&mut session, load(1, Some(device), plugin_id, &[3])).unwrap();
    assert_eq!(bytes(&session), [3]);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
