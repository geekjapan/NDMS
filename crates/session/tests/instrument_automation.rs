// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, AutomationPoint, AutomationTarget,
    BuiltinAutomationEdit as Edit, Command, DeviceKind, ProjectSession,
    builtin_instrument_parameter_index,
};
use serde_json::{Value, json};

fn session(lanes: Value) -> ProjectSession {
    instrument_session(9, lanes)
}

fn instrument_session(kind: i32, lanes: Value) -> ProjectSession {
    ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":kind}, "automation": lanes,
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":69,"start":0,"length":1,"velocity":0.8}]}]}]
    })).unwrap())
}

fn lanes(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["automation"]
}

fn point(beat: f64, value: f64) -> AutomationBreakpoint {
    AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    }
}

#[test]
fn named_filter_record_edit_take_over_resume_and_reopen() {
    let mut s = session(json!([]));
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let index = builtin_instrument_parameter_index(9, "filfreq").unwrap();
    let change = |value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    let edit = |action| Command::EditBuiltinAutomation {
        track: Some(track),
        expected: AutomationLaneKey(2, -1, index as i64),
        action,
    };
    let add = || {
        edit(Edit::AddInstrumentParameter {
            id: "filfreq".into(),
        })
    };
    s.apply(s.stamp(), &[add()]).unwrap();
    s.apply_recorded_parameters(
        s.stamp(),
        &[(change(0.25), vec![point(0., 0.75), point(0.5, 0.25)])],
    )
    .unwrap();
    assert_eq!(lanes(&s)[0]["pluginParamId"], "filfreq");
    assert_eq!(lanes(&s)[0]["target"], 3);
    let recorded = lanes(&s).clone();
    let replace = edit(Edit::Replace {
        index: 0,
        points: vec![point(0.25, 0.4), point(0., 0.1)],
    });
    s.apply(s.stamp(), &[replace, add()]).unwrap();
    assert_eq!(lanes(&s).as_array().unwrap().len(), 1);
    assert_eq!(lanes(&s)[0]["points"][0]["value"], 0.1);
    let replaced = lanes(&s).clone();
    s.undo(s.stamp()).unwrap();
    assert_eq!(lanes(&s), &recorded);
    s.redo(s.stamp()).unwrap();
    assert_eq!(lanes(&s), &replaced);
    s.apply_manual(s.stamp(), &[change(0.875)]).unwrap();
    assert_eq!(
        s.overridden_automation(Some(track)).collect::<Vec<_>>(),
        vec![0]
    );
    s.apply(
        s.stamp(),
        &[Command::ReenableBuiltinAutomation {
            track: Some(track),
            index: Some(0),
        }],
    )
    .unwrap();
    assert!(!s.has_automation_overrides());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["automation"], replaced);
    let render = |doc: &ProjectDocument| {
        let mut samples = vec![[0.; 2]; 12288];
        assert!(
            ndms_engine::Renderer::render_audition(doc, 48000, &mut samples, || false).unwrap()
        );
        samples
    };
    let automated = render(&reopened);
    assert_eq!(automated, render(s.document()));
    s.apply(s.stamp(), &[edit(Edit::Remove { index: 0 })])
        .unwrap();
    assert!(lanes(&s).as_array().unwrap().is_empty());
    assert_ne!(automated, render(s.document()));
    s.undo(s.stamp()).unwrap();
    assert_eq!(lanes(&s), &replaced);
}

#[test]
fn editor_parameters_and_hidden_or_ambiguous_lanes_are_not_written() {
    let row =
        json!({"target":3,"deviceIndex":-1,"pluginParamId":"filfreq","points":[],"extension":17});
    for lanes in [
        json!([row, row]),
        json!([{"target":3,"pluginParamId":"filfreq","suppressRead":true}]),
        json!([{"target":3,"pluginParamId":"filfreq","chain":0,"slot":-1}]),
    ] {
        let mut s = session(lanes.clone());
        let track = s.track_id(0).unwrap();
        let index = builtin_instrument_parameter_index(9, "filfreq").unwrap();
        assert!(
            s.apply(
                s.stamp(),
                &[Command::EditBuiltinAutomation {
                    track: Some(track),
                    expected: AutomationLaneKey(2, -1, index as i64),
                    action: Edit::Replace {
                        index: 0,
                        points: vec![point(1., 0.5)]
                    }
                }]
            )
            .is_err()
        );
        assert_eq!(self::lanes(&s), &lanes);
    }
    let mut s = instrument_session(0, json!([]));
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let param = builtin_instrument_parameter_index(0, "view").unwrap();
    assert!(
        s.recordable_parameter(&Command::SetDeviceParameter {
            device,
            index: param,
            value: 0.5
        })
        .is_none()
    );
    assert!(
        s.apply(
            s.stamp(),
            &[Command::SetAutomationPoint {
                target: AutomationTarget::Device { device, param },
                beat: 1.,
                point: Some(AutomationPoint {
                    value: 0.5,
                    curve: 0.
                })
            }]
        )
        .is_err()
    );
    assert_eq!(lanes(&s), &json!([]));
}

#[test]
fn analog_instrument_lanes_record_undo_redo_and_reopen_by_name() {
    let dir = tempfile::tempdir().unwrap();
    for kind in [0, 11, 9, 13, 14] {
        let mut s = instrument_session(kind, json!([]));
        let track = s.track_id(0).unwrap();
        let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let parameters = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|row| row.kind == kind)
            .unwrap()
            .parameters
            .iter()
            .enumerate()
            .filter(|(_, param)| param.id != "view");
        let mut writes = Vec::new();
        // Give each lane a distinct, exactly representable value to detect swapped IDs.
        let end = |index: usize| (index + 1) as f64 / 128.;
        for (index, param) in parameters.clone() {
            let change = Command::SetDeviceParameter {
                device,
                index,
                value: end(index),
            };
            assert!(s.recordable_parameter(&change).is_some(), "{}", param.id);
            writes.push((change, vec![point(0., 0.), point(0.2, end(index))]));
        }
        s.apply_recorded_parameters(s.stamp(), &writes).unwrap();
        let rows = lanes(&s).as_array().unwrap();
        assert_eq!(rows.len(), writes.len());
        for (index, param) in parameters {
            let row = rows
                .iter()
                .find(|row| row["pluginParamId"] == param.id)
                .unwrap();
            assert_eq!(row["points"][1]["value"], end(index), "{}", param.id);
        }
        let recorded = s.document().manifest().clone();
        s.undo(s.stamp()).unwrap();
        assert_eq!(lanes(&s), &json!([]));
        s.redo(s.stamp()).unwrap();
        assert_eq!(*s.document().manifest(), recorded);
        let path = dir.path().join(format!("{kind}.nota"));
        ndms_storage::save_as(s.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["tracks"][0]["automation"], *lanes(&s));
    }
}

#[test]
fn implicit_synth_accepts_named_curves_without_materializing_a_patch() {
    let mut s = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":1}]
            }))
            .unwrap(),
    );
    let track = s.track_id(0).unwrap();
    let index = builtin_instrument_parameter_index(0, "cutoff").unwrap();
    let edit = |action| Command::EditBuiltinAutomation {
        track: Some(track),
        expected: AutomationLaneKey(2, -1, index as i64),
        action,
    };
    s.apply(
        s.stamp(),
        &[edit(Edit::AddInstrumentParameter {
            id: "cutoff".into(),
        })],
    )
    .unwrap();
    s.apply(
        s.stamp(),
        &[edit(Edit::Replace {
            index: 0,
            points: vec![point(0., 0.25)],
        })],
    )
    .unwrap();
    assert_eq!(lanes(&s)[0]["pluginParamId"], "cutoff");
    assert_eq!(lanes(&s)[0]["points"][0]["value"], 0.25);
    assert!(
        s.document().manifest()["tracks"][0]
            .get("instrument")
            .is_none()
    );
}
