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

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut samples = vec![[0.; 2]; 12288];
    assert!(ndms_engine::Renderer::render_audition(doc, 48000, &mut samples, || false).unwrap());
    samples
}

#[test]
fn sampler_recording_keeps_the_binary_program_and_uses_its_start_before_the_gesture() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("source.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    std::fs::create_dir(root.join("plugin-states")).unwrap();
    ndms_media::Audio {
        sample_rate: 48000,
        frames: (0..16384)
            .map(|i| [(i % 53 - 26) as f32 / 128.; 2])
            .collect(),
    }
    .write_pcm16(&root.join("samples/test.wav"))
    .unwrap();
    let sampler = json!({"sample":"samples/test.wav","rootNote":60,"params":[1,0.5,0.5,0.5,0]});
    let mut program = ndms_instruments::SamplerProgram::default();
    program.set_cuts(vec![1024, 3072]);
    let state = ndms_instruments::sampler_program_state(&sampler, None, &program).unwrap();
    let state = ndms_instruments::sampler_control_state(&sampler, &state, 4, 0.5).unwrap();
    std::fs::write(root.join("plugin-states/sampler.bin"), &state).unwrap();
    let manifest = json!({"formatVersion":39, "tracks":[{
        "type":1, "instrument":{"kind":1,"state":"plugin-states/sampler.bin","sampler":sampler},
        "midiClips":[{"startBeat":0,"lengthBeats":0.5,"notes":[
            {"pitch":60,"start":0,"length":0.2,"velocity":1.0},
            {"pitch":60,"start":0.25,"length":0.2,"velocity":1.0}
        ]}]
    }]});
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let mut s = ProjectSession::new(ProjectDocument::open(&root).unwrap());
    let before = s.document().clone();
    let original = render(&before);
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let command = Command::SetDeviceParameter {
        device,
        index: 4,
        value: 0.125,
    };
    let writes = [(command, vec![point(0.0625, 0.25), point(0.125, 0.125)])];
    let (preview, _) = s
        .command_snapshot()
        .prepare_recorded_parameters(&writes)
        .unwrap();
    assert_eq!(s.document().manifest(), before.manifest());
    s.apply_recorded_parameters(s.stamp(), &writes).unwrap();
    let recorded = s.document().clone();
    let lane = &lanes(&s)[0];
    assert_eq!(lane["pluginParamId"], "start");
    assert_eq!(lane["points"][0]["beat"], 0.0625);
    assert_eq!(lane["points"][0]["value"], 0.5);
    assert_eq!(lane["points"][1]["value"], 0.25);
    assert_eq!(lane["points"][2]["value"], 0.125);
    let pcm = render(&recorded);
    assert_eq!(pcm, render(preview.document()));
    assert!(pcm[..6000].iter().any(|frame| frame[0].abs() > 0.01));
    assert_eq!(pcm[..6000], original[..6000]);
    assert!(pcm[6000..].iter().any(|frame| frame[0].abs() > 0.01));
    assert_ne!(pcm[6000..], original[6000..]);
    s.undo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), before.manifest());
    assert_eq!(render(s.document()), original);
    s.redo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), recorded.manifest());
    let path = temp.path().join("copy.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["automation"], *lanes(&s));
    assert_eq!(render(&reopened), pcm);
    let expected = ndms_instruments::sampler_control_state(&sampler, &state, 4, 0.125).unwrap();
    for doc in [s.document(), &reopened] {
        let node = &doc.manifest()["tracks"][0]["instrument"];
        assert_eq!(
            ndms_instruments::capture_sampler_state(doc, node).unwrap(),
            expected
        );
        assert!(
            DeviceKind::Instrument
                .builtin_parameter_values(doc, node)
                .is_none()
        );
    }
    assert_eq!(
        std::fs::read(root.join("plugin-states/sampler.bin")).unwrap(),
        state
    );
}

#[test]
fn invalid_sampler_state_cannot_leave_a_partially_recorded_lane() {
    use ndms_session::SessionError;

    for state in [b"SLC2".to_vec(), vec![0; 4097]] {
        let (doc, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
        let doc = doc
            .with_manifest(json!({"formatVersion":39,"tracks":[{
                "type":1, "instrument":{"kind":1,"state":reference}
            }]}))
            .unwrap();
        let mut s = ProjectSession::new(doc.clone());
        let track = s.track_id(0).unwrap();
        let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let writes = [
            (
                Command::SetVolume { track, value: 0.5 },
                vec![point(0., 0.5)],
            ),
            (
                Command::SetDeviceParameter {
                    device,
                    index: 4,
                    value: 0.25,
                },
                vec![point(1., 0.25)],
            ),
        ];
        let stamp = s.stamp();
        let error = s.apply_recorded_parameters(stamp, &writes).unwrap_err();
        if state.len() > 4096 {
            assert!(matches!(error, SessionError::InvalidEdit(_)));
        } else {
            assert!(matches!(error, SessionError::Instrument(_)));
        }
        assert_eq!(s.stamp(), stamp);
        assert_eq!(s.document().manifest(), doc.manifest());
        assert!(!s.can_undo());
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
fn a_display_only_instrument_lane_can_be_removed_but_never_created() {
    let param = builtin_instrument_parameter_index(18, "view").unwrap();
    let legacy = json!([{"target":2,"deviceIndex":-1,"paramIndex":param,"points":[]}]);
    let mut s = instrument_session(18, legacy.clone());
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    s.apply(
        s.stamp(),
        &[Command::RemoveAutomationLane {
            track: Some(track),
            index: 0,
        }],
    )
    .unwrap();
    assert_eq!(lanes(&s), &json!([]));
    let stamp = s.stamp();
    let target = AutomationTarget::Device { device, param };
    assert!(
        s.apply(stamp, &[Command::AddAutomationLane { target }])
            .is_err()
    );
    assert_eq!(s.stamp(), stamp);
    assert_eq!(lanes(&s), &json!([]));
    s.undo(stamp).unwrap();
    assert_eq!(lanes(&s), &legacy);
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

#[test]
fn a_gain_step_renders_the_same_after_undo_redo_and_reopen() {
    use ndms_engine::Renderer;

    // Nota's export call length, and a step 25 frames before a multiple of 256.
    const CALL: usize = 8192;
    const STEP: usize = 743;
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([{
        "type": 1,
        "instrument": {"kind": 0},
        "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
            {"pitch": 57, "start": 0, "length": 3, "velocity": 0.8}
        ]}],
        "devices": [{"builtinKind": 6}],
        "automation": [{"target": 2, "deviceIndex": 0, "paramIndex": 6, "points": [
            {"beat": 0, "value": 2}
        ]}]
    }]);
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, 48_000)
            .unwrap()
            .render(2 * CALL, CALL)
            .unwrap()
            .frames
    };
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let point = |frame: usize, value| Command::SetAutomationPoint {
        target: AutomationTarget::Device { device, param: 6 },
        beat: frame as f64 / 24_000.,
        point: Some(AutomationPoint { value, curve: 0. }),
    };
    let original = render(session.document());
    session
        .apply(session.stamp(), &[point(STEP - 1, 2.), point(STEP, 8.)])
        .unwrap();
    let edited = render(session.document());
    assert!(original[..STEP - 1] == edited[..STEP - 1]);
    assert!(original[STEP..] != edited[STEP..]);

    session.undo(session.stamp()).unwrap();
    assert!(render(session.document()) == original);
    session.redo(session.stamp()).unwrap();
    assert!(render(session.document()) == edited);

    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("step.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    assert!(render(&ProjectDocument::open(&saved).unwrap()) == edited);
}
