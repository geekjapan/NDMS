// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{HostRequestError, PresetSave, USER_PRESET_LIMIT};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::browser::BrowserState;

fn open(root: &Path) -> BrowserState {
    let mut browser = BrowserState::default();
    browser.configure(Some(root.to_owned()));
    browser
}

/// Track 0 holds an Operator and track 1 an empty Instrument Rack.
fn session() -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let create = [9, 3].map(|kind| Command::CreateInstrumentTrack { kind });
    session.apply(session.stamp(), &create).unwrap();
    session
}

fn request(session: &ProjectSession, track: usize, name: String) -> PresetSave {
    PresetSave {
        track: session.track_id(track).unwrap(),
        kind: DeviceKind::Instrument,
        index: 0,
        display_name: name,
    }
}

fn preset(session: &ProjectSession, track: usize, name: String) -> Preset {
    Preset::mcp_capture(session, &request(session, track, name), &[]).unwrap()
}

#[test]
fn f2254_data_presets_share_the_save_limit_and_leave_the_controls_catalog_alone() {
    let temp = tempfile::tempdir().unwrap();
    let session = session();
    let mut browser = open(temp.path());
    for index in 0..USER_PRESET_LIMIT - 2 {
        let saved = preset(&session, 0, format!("Controls {index}"));
        browser.preferences.presets.push(saved);
    }
    let trashed = preset(&session, 1, "Trashed rack".into());
    browser.preferences.preset_trash.push(trashed);

    let last = request(&session, 1, "Last rack".into());
    assert_eq!(browser.mcp_save_preset(&session, &last, &[]), Ok(true));
    let path = browser.settings_path().unwrap();
    let saved = std::fs::read(&path).unwrap();
    for track in [0, 1] {
        let extra = request(&session, track, format!("Over capacity {track}"));
        assert_eq!(
            browser.mcp_save_preset(&session, &extra, &[]),
            Err(HostRequestError::PresetLibraryFull)
        );
    }
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    let mut browser = open(temp.path());
    let controls = browser.mcp_user_presets();
    let complete = browser.mcp_complete_presets();
    assert_eq!(controls.len(), USER_PRESET_LIMIT - 2);
    assert_eq!(complete.len(), USER_PRESET_LIMIT - 1);
    assert_eq!(complete[..controls.len()], controls);

    // The Browser itself may keep more presets than MCP publishes.
    for index in 0..3 {
        let rack = preset(&session, 1, format!("Local rack {index}"));
        browser.preferences.presets.insert(index, rack);
    }
    let complete = browser.mcp_complete_presets();
    assert_eq!(complete.len(), USER_PRESET_LIMIT);
    assert_eq!(complete[..controls.len()], browser.mcp_user_presets());
    for index in 0..5 {
        let saved = preset(&session, 0, format!("Local controls {index}"));
        browser.preferences.presets.push(saved);
    }
    let controls = browser.mcp_user_presets();
    assert_eq!(controls.len(), USER_PRESET_LIMIT);
    assert_eq!(browser.mcp_complete_presets(), controls);
}

#[test]
fn f2254_contradictory_data_presets_stay_local() {
    let session = session();
    let rack = serde_json::to_value(preset(&session, 1, "Rack".into())).unwrap();
    let controls = serde_json::to_value(preset(&session, 0, "Controls".into())).unwrap();
    let listed = |value: Value| {
        let mut browser = BrowserState::default();
        browser
            .preferences
            .presets
            .push(serde_json::from_value(value).unwrap());
        browser.mcp_complete_presets().len()
    };
    assert_eq!((listed(rack.clone()), listed(controls.clone())), (1, 1));
    let mut cases = vec![];
    for (field, value) in [
        ("params", json!([0.5])),
        ("grain", json!("bits")),
        ("kind", json!(9)),
        ("name", json!("../outside")),
    ] {
        let mut case = rack.clone();
        case[field] = value;
        cases.push(case);
    }
    for (kind, params) in [(10, json!([])), (5, json!([2.0]))] {
        let mut case = controls.clone();
        case["kind"] = json!(kind);
        case["params"] = params;
        cases.push(case);
    }
    let mut case = controls;
    case["grain"] = json!("bits");
    cases.push(case);
    for case in cases {
        assert_eq!(listed(case.clone()), 0, "{case}");
    }
}

#[test]
fn f2254_every_built_in_device_the_browser_saves_is_offered_to_mcp() {
    let mut offered = [0; 3];
    let mut missed = vec![];
    for (slot, kind) in [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi]
        .into_iter()
        .enumerate()
    {
        for builtin in 0..64_u32 {
            let mut session = ProjectSession::new(ProjectDocument::new());
            let instrument = kind == DeviceKind::Instrument;
            let create = Command::CreateInstrumentTrack {
                kind: if instrument { builtin } else { 9 },
            };
            if session.apply(session.stamp(), &[create]).is_err() {
                continue;
            }
            let track = session.track_id(0).unwrap();
            let insert = Command::InsertDevice {
                track,
                kind,
                builtin_kind: builtin as i32,
                index: 0,
            };
            if !instrument && session.apply(session.stamp(), &[insert]).is_err() {
                continue;
            }
            let mut save = request(&session, 0, format!("{kind:?} {builtin}"));
            save.kind = kind;
            let local = devices(&session, track)
                .into_iter()
                .find(|device| device.family.kind() == kind)
                .and_then(|device| device.capture(&session, save.display_name.clone()).ok());
            let shared = Preset::mcp_capture(&session, &save, &[]);
            let Some(shared) = shared else {
                if local.is_some() {
                    missed.push((kind, builtin));
                }
                continue;
            };
            assert!(shared.mcp_complete().is_some());
            let target = if instrument {
                PresetTarget::NewTrack
            } else {
                PresetTarget::Append(track)
            };
            let apply =
                shared
                    .device_command(target)
                    .unwrap_or_else(|| Command::ApplyDevicePreset {
                        target,
                        patch: shared.load_patch().unwrap(),
                        tag: None,
                    });
            session.apply(session.stamp(), &[apply]).unwrap();
            if instrument {
                save.track = session.track_id(1).unwrap();
            } else {
                save.index = 1;
            }
            let restored = Preset::mcp_capture(&session, &save, &[]).unwrap();
            assert!(
                serde_json::to_value(&restored).unwrap() == serde_json::to_value(&shared).unwrap(),
                "{kind:?} {builtin}"
            );
            offered[slot] += 1;
        }
    }
    assert_eq!(missed, []);
    assert!(offered.iter().all(|&count| count > 0), "{offered:?}");
}

#[test]
fn f2254_plugin_presets_share_the_save_limit_and_names_and_stay_out_of_the_controls_catalog() {
    let plugin_id = ndms_session::PluginId::Vst2(0x4e44_4732);
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let hosted = |index, bytes: Vec<u8>| Command::ApplyHostedPreset {
        track,
        index: Some(index),
        existing: None,
        plugin_id,
        plugin_name: "Fixture".into(),
        preset_name: "Loaded".into(),
        bytes,
    };
    let unsaved = Command::InsertNamedHostedPlugin {
        track,
        index: Some(1),
        plugin_id,
        name: "Fixture".into(),
    };
    let edits = [hosted(0, vec![1, 2, 3]), unsaved];
    session.apply(session.stamp(), &edits).unwrap();
    let effect = |index, name: &str| PresetSave {
        kind: DeviceKind::Audio,
        index,
        ..request(&session, 0, name.into())
    };
    let temp = tempfile::tempdir().unwrap();
    let mut browser = open(temp.path());
    // A hosted device without saved settings has nothing to store.
    let empty = effect(1, "No settings");
    assert_eq!(browser.mcp_save_preset(&session, &empty, &[]), Ok(false));
    for index in 0..USER_PRESET_LIMIT - 1 {
        let saved = preset(&session, 0, format!("Controls {index}"));
        browser.preferences.presets.push(saved);
    }
    let last = effect(0, "Hosted");
    let taken = effect(0, "controls 7");
    assert_eq!(
        browser.mcp_save_preset(&session, &taken, &[]),
        Err(HostRequestError::Denied)
    );
    assert_eq!(browser.mcp_save_preset(&session, &last, &[]), Ok(true));
    let path = browser.settings_path().unwrap();
    let saved = std::fs::read(&path).unwrap();
    for extra in [effect(0, "Over"), request(&session, 0, "Over".into())] {
        assert_eq!(
            browser.mcp_save_preset(&session, &extra, &[]),
            Err(HostRequestError::PresetLibraryFull)
        );
    }
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    let browser = open(temp.path());
    assert_eq!(browser.mcp_user_presets().len(), USER_PRESET_LIMIT - 1);
    assert_eq!(browser.mcp_complete_presets().len(), USER_PRESET_LIMIT);

    let good = serde_json::to_value(browser.preferences.presets.last().unwrap()).unwrap();
    for (field, value) in [
        ("params", json!([0.5])),
        ("grain", json!("bits")),
        ("kind", json!(4)),
        ("family", json!("Midi")),
        ("name", json!("../outside")),
    ] {
        let mut case = good.clone();
        case[field] = value;
        let mut browser = BrowserState::default();
        let Ok(preset) = serde_json::from_value(case.clone()) else {
            continue;
        };
        browser.preferences.presets.push(preset);
        assert_eq!(browser.mcp_complete_presets(), [], "{case}");
    }
}

#[test]
fn contradictory_state_presets_stay_local() {
    let session = session();
    let controls = serde_json::to_value(preset(&session, 0, "Controls".into())).unwrap();
    let mosaic = json!({"program": "mosaic 1\n", "samples": []});
    let custom = json!({"state": "", "scripts": {}});
    for (field, value) in [
        ("effect_state", json!("TkVRMQ==")),
        ("mosaic", mosaic),
        ("custom", custom),
    ] {
        let mut case = controls.clone();
        case[field] = value;
        let mut browser = BrowserState::default();
        let preset = serde_json::from_value(case.clone()).unwrap();
        browser.preferences.presets.push(preset);
        assert_eq!(browser.mcp_complete_presets(), [], "{case}");
        assert_eq!(browser.mcp_user_presets(), [], "{case}");
    }
}
