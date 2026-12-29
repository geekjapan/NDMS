// SPDX-License-Identifier: AGPL-3.0-only
//! What an event may change besides the mixer. Nota keeps these values in a journal and puts them
//! back when the listener stops (Nota.Scripting/Runtime/EditJournal.cs 34-45).

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod common;

use std::path::Path;

use common::in_time;
use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, Cancellation, ListenerSession, ScriptError, ScriptHost, review_session_script,
    validate_tool_patch,
};
use ndms_session::{Command, DeviceKind, ProjectSession, ScriptAsset, ScriptAssetKind, TrackKind};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

/// An instrument rack with an effect behind it, and the script.
fn session(source: &str) -> (ProjectSession, BundleScript) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3},"devices":[{"builtinKind":16,"params":[0.5]}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let asset = ScriptAsset {
        id: "00000000-0000-4000-8000-000000000001".into(),
        name: "Listener".into(),
        kind: ScriptAssetKind::Script,
        source: source.into(),
        version: 1,
        enabled: true,
        author: None,
        description: None,
    };
    session
        .apply(session.stamp(), &[Command::PutScript { asset }])
        .unwrap();
    let review = review_session_script(&session, 0).unwrap();
    (session, review)
}

fn listen(host: &ScriptHost, session: &ProjectSession, review: &BundleScript) -> ListenerSession {
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle_inspection(session, review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    host.start_listeners(session, review, &inspection).unwrap()
}

fn event(
    host: &ScriptHost,
    session: &mut ProjectSession,
    listener: &mut ListenerSession,
    value: u8,
) -> Result<(), ScriptError> {
    let staged = in_time(|| {
        let payload = json!({"cc":value,"value":value,"channel":1,"track":-1});
        let run = listener.prepare_event(host, session, "midiCc", payload)?;
        host.execute(run.unwrap(), listener.cancellation())
    })?;
    listener.apply_event(host, session, staged).map(|_| ())
}

/// Master volume, the first two parameters and the bypass of the effect, two macros.
fn values(document: &ProjectDocument) -> Value {
    let manifest = document.manifest();
    let effect = &manifest["tracks"][0]["devices"][0];
    let params = DeviceKind::Audio
        .builtin_parameter_values(document, effect)
        .unwrap();
    let view = ProjectSession::new(document.clone());
    let track = view.track_id(0).unwrap();
    let rack = view.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let macros = view.rack_state(rack).unwrap().macro_values;
    json!([
        manifest["transport"]["masterVolume"].as_f64().unwrap_or(1.),
        [params[0], params[1]],
        effect["bypassed"] == true,
        [macros[0], macros[1]],
    ])
}

const EDITS: &str = r#"
    const track = nota.get_overview().tracks[0].id, device = {track, chain:'audio'};
    [
        () => nota.set_master_volume({volume:0.5}),
        () => nota.set_device_params({device, raw:[{index:0,value:0.25}]}),
        () => nota.set_device_params({device, raw:[{index:1,value:0.75}]}),
        () => nota.set_device_bypass({trackId:track,deviceIndex:0,bypassed:true}),
        () => nota.set_macro({trackId:track,macro:0,value:0.5}),
        () => nota.set_macro({trackId:track,macro:1,value:0.25}),
    ][value - 1]();
"#;

#[test]
fn f2337_temporary_device_edits_of_several_events_stay_until_the_stop() {
    let source = format!("on('midiCc', ({{value}}) => {{ {EDITS} }});");
    let (mut session, review) = session(&source);
    let host = host();
    let mut listener = listen(&host, &session, &review);
    let stamp = session.stamp();
    let before = values(session.document());
    let original = &before[1][1];
    for (value, expected) in [
        (1, json!([0.5, [0.5, original], false, [0., 0.]])),
        (2, json!([0.5, [0.25, original], false, [0., 0.]])),
        (3, json!([0.5, [0.25, 0.75], false, [0., 0.]])),
        (4, json!([0.5, [0.25, 0.75], true, [0., 0.]])),
        (5, json!([0.5, [0.25, 0.75], true, [0.5, 0.]])),
        (6, json!([0.5, [0.25, 0.75], true, [0.5, 0.25]])),
    ] {
        event(&host, &mut session, &mut listener, value).unwrap();
        let preview = listener.preview(&session).unwrap();
        assert_eq!(values(preview), expected, "event {value}");
    }
    assert_eq!(session.stamp(), stamp);

    // A hand edit takes over its own parameter only.
    let edit = Command::SetBuiltinDeviceParameters {
        track: session.track_id(0).unwrap(),
        chain: DeviceKind::Audio,
        device_index: 0,
        values: vec![(0, 0.125)],
    };
    session.apply(stamp, &[edit]).unwrap();
    listener.refresh_preview(&session).unwrap();
    let preview = values(listener.preview(&session).unwrap());
    assert_eq!(preview, json!([0.5, [0.125, 0.75], true, [0.5, 0.25]]));
    listener.stop();
    assert!(listener.preview(&session).is_none());
    let after = values(session.document());
    assert_eq!(after, json!([1., [0.125, original], false, [0., 0.]]));
}

#[test]
fn f2337_kept_device_edits_add_no_step_and_survive_undo_and_redo() {
    let source = format!("on('midiCc', ({{value}}) => {{ {EDITS} }}, {{onStop:'keep'}});");
    let (mut session, review) = session(&source);
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Later".into(),
            }],
        )
        .unwrap();
    let host = host();
    let mut listener = listen(&host, &session, &review);
    for value in 1..=6 {
        event(&host, &mut session, &mut listener, value).unwrap();
    }
    listener.stop();
    let kept = json!([0.5, [0.25, 0.75], true, [0.5, 0.25]]);
    assert_eq!(values(session.document()), kept);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(values(session.document()), kept);
    session.redo(session.stamp()).unwrap();
    assert_eq!(values(session.document()), kept);
}

#[test]
fn f2344_event_boxes_start_restorable_device_edits_only() {
    let device = json!({"track":1,"chain":"audio"});
    for (operation, params, accepted) in [
        ("set_master_volume", json!({"volume":0.5}), true),
        (
            "set_device_params",
            json!({"device":device,"raw":[{"index":0,"value":0.5}]}),
            true,
        ),
        (
            "set_device_bypass",
            json!({"trackId":1,"deviceIndex":0,"bypassed":true}),
            true,
        ),
        (
            "set_macro",
            json!({"trackId":1,"macro":0,"value":0.5}),
            true,
        ),
        (
            "set_macro_name",
            json!({"trackId":1,"macro":0,"name":"Tone"}),
            false,
        ),
        ("add_device", json!({"trackId":1,"kind":4}), false),
        ("set_track_arm", json!({"trackId":1,"armed":false}), false),
    ] {
        let patch = json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[
                {"id":"event","type":"event.bar"},
                {"id":"edit","type":format!("op.{operation}"),"params":params}
            ],
            "wires":[{"from":"event.fired","to":"edit.run"}]
        });
        let result = validate_tool_patch(&patch.to_string());
        assert_eq!(result.is_ok(), accepted, "{operation}: {:?}", result.err());
    }
}

// Nota.Scripting/Runtime/ScriptHost.Listeners.cs 150-172 registers every on() of a script.
#[test]
fn f2337_a_script_may_listen_more_than_16_times() {
    let host = host();
    let source = "for (let i = 0; i < 40; i++) on('midiCc', () => log(i));";
    let (mut session, review) = session(source);
    let mut listener = listen(&host, &session, &review);
    let staged = in_time(|| {
        let payload = json!({"cc":1,"value":1,"channel":1,"track":-1});
        let run = listener.prepare_event(&host, &session, "midiCc", payload)?;
        host.execute(run.unwrap(), listener.cancellation())
    });
    let result = listener
        .apply_event(&host, &mut session, staged.unwrap())
        .unwrap();
    let expected: Vec<_> = (0..40).map(|index: usize| index.to_string()).collect();
    assert_eq!(result.log, expected);
}
