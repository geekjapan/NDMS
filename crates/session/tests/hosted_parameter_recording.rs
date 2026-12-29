// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_session::{AutomationBreakpoint, Command, DeviceId, DeviceKind, ProjectSession};
use serde_json::json;

const PLUGIN: PluginId = PluginId::Vst3(*b"NDMSTESTGAINV3T1");

fn session(sidechain: i64) -> (ProjectSession, DeviceId) {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {
                    "type": 1,
                    "instrument": {"kind": -1, "pluginId": PLUGIN},
                    "devices": [{
                        "builtinKind": -1, "pluginId": PLUGIN, "sidechainSource": sidechain,
                    }],
                },
                {"type": 0},
            ],
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    (session, device)
}

fn moved(device: DeviceId, value: f64, before: Option<f64>) -> Command {
    Command::RecordHostedParameter {
        device,
        plugin: PLUGIN,
        parameter: 7,
        value,
        before,
    }
}

fn point(beat: f64, value: f64) -> AutomationBreakpoint {
    AutomationBreakpoint {
        beat,
        value,
        curve: 0.0,
    }
}

fn points(session: &ProjectSession) -> Vec<(f64, f64)> {
    session.document().manifest()["tracks"][0]["automation"][0]["points"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|point| {
            let number = |name: &str| point[name].as_f64().unwrap();
            (number("beat"), number("value"))
        })
        .collect()
}

#[test]
fn a_recorded_move_writes_only_its_lane_and_undoes_in_one_step() {
    let (mut session, device) = session(-1);
    let before = session.document().manifest().clone();
    let samples = vec![point(1.0, 0.25), point(2.0, 0.5)];
    let writes = [(moved(device, 0.5, Some(0.75)), samples)];
    session
        .apply_recorded_parameters(session.stamp(), &writes)
        .unwrap();
    assert_eq!(points(&session), [(1.0, 0.75), (1.0, 0.25), (2.0, 0.5)]);
    assert!(session.hosted_parameter_automated(device, PLUGIN, 7));
    let mut manifest = session.document().manifest().clone();
    let lane = &manifest["tracks"][0]["automation"][0];
    assert_eq!(
        (&lane["target"], &lane["deviceIndex"]),
        (&json!(3), &json!(0))
    );
    assert_eq!(lane["pluginParamId"], PLUGIN.automation_parameter_id(7));
    manifest["tracks"][0]
        .as_object_mut()
        .unwrap()
        .remove("automation");
    assert_eq!(manifest, before);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(points(&session).len(), 3);
}

#[test]
fn recording_takes_back_a_lane_from_a_manual_move() {
    let (mut session, device) = session(-1);
    let first = [(moved(device, 0.5, None), vec![point(0.0, 0.5)])];
    session
        .apply_recorded_parameters(session.stamp(), &first)
        .unwrap();
    session
        .apply_manual_hosted_snapshot(
            session.stamp(),
            &[Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes: vec![1],
            }],
            PLUGIN,
            &[7],
        )
        .unwrap();
    assert_eq!(session.automation_override_count(), 1);
    let second = [(moved(device, 0.25, None), vec![point(4.0, 0.25)])];
    session
        .apply_recorded_parameters(session.stamp(), &second)
        .unwrap();
    assert_eq!(session.automation_override_count(), 0);
}

#[test]
fn a_recovered_take_rebinds_the_recorded_move() {
    let (source, device) = session(-1);
    let writes = vec![(moved(device, 0.5, Some(0.75)), vec![point(3.0, 0.5)])];
    let snapshot = source.command_snapshot();
    let checkpoint = snapshot
        .checkpoint_parameters(&[(0, writes.clone())].into())
        .unwrap();
    let checkpoint: ndms_session::ParameterCheckpoint =
        serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap();
    let reopened = ProjectSession::new(source.document().clone());
    let recovered = checkpoint
        .prepare(&reopened, reopened.stamp(), 0)
        .unwrap()
        .unwrap();
    let (direct, _) = snapshot.prepare_recorded_parameters(&writes).unwrap();
    assert_eq!(
        recovered.document().manifest(),
        direct.document().manifest()
    );
}

#[test]
fn a_move_without_a_playable_lane_is_not_recordable() {
    let (plain, device) = session(-1);
    assert!(
        plain
            .recordable_parameter(&moved(device, 0.5, None))
            .is_some()
    );
    let track = plain.track_id(0).unwrap();
    let instrument = plain.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert!(
        plain
            .recordable_parameter(&moved(instrument, 0.5, None))
            .is_none()
    );
    let (mut keyed, device) = session(1);
    assert!(
        keyed
            .recordable_parameter(&moved(device, 0.5, None))
            .is_none()
    );
    let stamp = keyed.stamp();
    assert!(keyed.apply(stamp, &[moved(device, 0.5, None)]).is_err());
    assert_eq!(keyed.stamp(), stamp);
}
