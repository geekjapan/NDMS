// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceKind, HostedEffect, PluginId, ProjectSession,
};
use serde_json::json;

const PLUGIN: PluginId = PluginId::Vst2(42);

fn fixture() -> ProjectSession {
    let effect = json!({"builtinKind":-1,"pluginId":PLUGIN,"sidechainSource":1});
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":PLUGIN},"devices":[effect],
                    "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"7","extra":"retain",
                        "points":[{"beat":1,"value":0.5}]}]}, {"type":0}],
                "master":{"devices":[{"builtinKind":-1,"pluginId":PLUGIN}]}
            }))
            .unwrap(),
    )
}

fn set(target: AutomationTarget, value: f64) -> Command {
    Command::SetAutomationPoint {
        target,
        beat: 2.,
        point: Some(AutomationPoint {
            value,
            curve: -0.25,
        }),
    }
}

#[test]
fn f0988_hosted_instrument_sidechain_and_master_keep_distinct_curves_and_history() {
    let mut session = fixture();
    let track = session.track_id(0).unwrap();
    let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let effect = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let master = session.master_audio_device_id(0).unwrap();
    let before = session.document().manifest().clone();
    let target = |device| AutomationTarget::HostedDevice {
        device,
        plugin: PLUGIN,
        parameter: 7,
    };
    session
        .apply(
            session.stamp(),
            &[
                set(target(instrument), 0.25),
                set(target(effect), 0.75),
                set(target(master), 1.),
            ],
        )
        .unwrap();
    let edited = session.document().manifest().clone();
    let lanes = &edited["tracks"][0]["automation"];
    assert_eq!(lanes.as_array().unwrap().len(), 2);
    assert_eq!(lanes[0]["extra"], "retain");
    assert_eq!(lanes[0]["pluginParamId"], "7");
    assert_eq!(
        lanes[0]["points"][0],
        before["tracks"][0]["automation"][0]["points"][0]
    );
    assert_eq!(
        lanes[0]["points"][1],
        json!({"beat":2.0,"value":0.25,"curve":-0.25})
    );
    assert_eq!(lanes[1]["deviceIndex"], 0);
    assert_eq!(lanes[1]["pluginParamId"], "vst2-p7");
    assert_eq!(lanes[1]["points"][0]["value"], 0.75);
    assert_eq!(
        edited["tracks"][0]["devices"],
        before["tracks"][0]["devices"]
    );
    assert_eq!(edited["master"]["automation"][0]["points"][0]["value"], 1.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Automation.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    for owner in ["tracks", "master"] {
        assert_eq!(reopened.manifest()[owner], edited[owner]);
    }
}

#[test]
fn f0988_invalid_identity_or_value_cannot_leave_a_partial_edit_or_expand_shared_access() {
    let mut session = fixture();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let effect = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let target = |plugin| AutomationTarget::HostedDevice {
        device,
        plugin,
        parameter: 7,
    };
    let before = session.document().manifest().clone();
    for invalid in [
        set(target(PluginId::Vst2(99)), 0.5),
        set(target(PLUGIN), 1.5),
        set(
            AutomationTarget::HostedEffect {
                effect: HostedEffect::Track(effect),
                plugin: PLUGIN,
                parameter: 7,
            },
            0.25,
        ),
    ] {
        assert!(
            session
                .apply(session.stamp(), &[set(target(PLUGIN), 0.1), invalid])
                .is_err()
        );
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn f1016_master_card_save_overrides_only_its_own_parameter_and_round_trips() {
    let mut session = fixture();
    let device = session.master_audio_device_id(0).unwrap();
    let target = AutomationTarget::HostedDevice {
        device,
        plugin: PLUGIN,
        parameter: 7,
    };
    session
        .apply(session.stamp(), &[set(target, 0.25)])
        .unwrap();
    let before = session.document().manifest().clone();
    let bytes = [b"NDP2\0".as_slice(), &0.625_f32.to_le_bytes()].concat();
    let command = Command::SetHostedPluginState {
        device,
        expected_state: None,
        bytes: bytes.clone(),
    };
    session
        .apply_manual_hosted_state(session.stamp(), &command, PLUGIN, &[7])
        .unwrap();
    let edited = session.document().manifest().clone();
    let reference = edited["master"]["devices"][0]["state"].as_str().unwrap();
    assert_eq!(edited["tracks"], before["tracks"]);
    assert_eq!(session.overridden_automation(None).collect::<Vec<_>>(), [0]);
    assert_eq!(
        session.overridden_automation(session.track_id(0)).count(),
        0
    );
    let playback = session.playback_document().unwrap();
    assert_eq!(
        playback.manifest()["master"]["automation"][0]["points"],
        json!([])
    );
    assert_eq!(playback.manifest()["tracks"], before["tracks"]);
    assert_eq!(
        session
            .reenable_automation(session.stamp(), None, Some(0))
            .unwrap(),
        1
    );
    assert_eq!(session.playback_document().unwrap().manifest(), &edited);
    assert!(
        session
            .apply_manual_hosted_state(session.stamp(), &command, PLUGIN, &[7])
            .is_err()
    );
    assert_eq!(session.document().manifest(), &edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Master.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["master"], edited["master"]);
    assert_eq!(
        ndms_session::read_hosted_plugin_state(&reopened, PLUGIN, reference)
            .unwrap()
            .as_bytes(),
        bytes
    );
}
