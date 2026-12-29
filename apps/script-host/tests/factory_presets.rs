// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError, TrackKind};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

const CREATE: &str = r#"
    tool({can: 'change', run() {
        return nota.apply_factory_preset({id: 'synth/Warm Pad'});
    }});
"#;

#[test]
fn built_in_presets_support_sequential_reads_and_one_undo() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can: 'change', run() {
            const id = nota.list_factory_presets().find(p => p.id === 'synth/Warm Pad').id;
            const replies = [nota.apply_factory_preset({id, targetTrackId: -1})];
            const track = nota.get_overview().tracks.at(-1);
            const trackId = track.id;
            const tag = (deviceIndex, midiEffect = false) =>
                nota.read_preset_state({trackId, deviceIndex, midiEffect});
            const param = (chain, index, id) =>
                nota.get_device_state({device: {track: trackId, chain, index}, raw: true})
                    .parameters.find(p => p.id === id || p.name === id).value;
            const initial = [tag(-1), Math.round(100 * param('instrument', 0, 'attack'))];
            nota.set_device_params({device: {track: trackId, chain: 'instrument'},
                raw: [{id: 'attack', value: 0.1}]});
            replies.push(nota.apply_factory_preset_in_place({id: 'synth/Glass Pad', trackId, deviceIndex: -1}));
            const loaded = [tag(-1), Math.round(100 * param('instrument', 0, 'attack'))];
            replies.push(nota.apply_factory_preset({id: 'util/Boost +6 dB', targetTrackId: trackId}));
            replies.push(nota.apply_factory_preset({id: 'chord/Major Triad', targetTrackId: trackId}));
            const appended = [param('audio', 0, 'Gain'), param('midi', 0, 'Voice 1')];
            replies.push(nota.apply_factory_preset_in_place({id: 'util/Stereo Widener', trackId, deviceIndex: 0}));
            replies.push(nota.apply_factory_preset_in_place({id: 'chord/Minor Triad', trackId, deviceIndex: 0}));
            const replaced = [param('audio', 0, 'Gain'), param('audio', 0, 'Width'),
                param('midi', 0, 'Voice 1')];
            nota.set_device_params({device: {track: trackId, chain: 'instrument'},
                raw: [{id: 'attack', value: 0.2}]});
            return {replies, name: track.name, initial, loaded, appended, replaced,
                tags: [tag(-1), tag(0), tag(0, true)],
                devices: [nota.list_devices({trackId})[0].builtinKind, nota.list_midi_fx({trackId})[0].kind],
                safety: nota.list().filter(t => t.name.includes('factory_preset')).map(t => t.safety),
                forbidden: ['apply_user_preset', 'save_preset'].map(name => typeof nota[name])};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let synth = json!({"id":"synth/Glass Pad","name":"Glass Pad","modified":false});
    let utility = json!({"id":"util/Stereo Widener","name":"Stereo Widener","modified":false});
    let chord = json!({"id":"chord/Minor Triad","name":"Minor Triad","modified":false});
    assert_eq!(
        result.result,
        json!({
            "replies":["", "", "", "", "", ""],
            "name":"synth",
            "initial":[{"id":"","name":"","modified":false}, 55],
            "loaded":[synth, 45],
            "appended":[6, 4],
            "replaced":[0, 175, 3],
            "tags":[{"id":"synth/Glass Pad","name":"Glass Pad","modified":true}, utility, chord],
            "devices":[4, 1],
            "safety":["change","change","read"],
            "forbidden":["undefined","undefined"]
        })
    );
    let track = session.track_id(0).unwrap();
    let document = session.document().manifest();
    assert_eq!(document["tracks"][0]["name"], "synth");
    assert_eq!(document["tracks"][0]["devices"][0]["params"][0], 0.);
    assert_eq!(document["tracks"][0]["midiEffects"][0]["params"][0], 3.);
    let read = r#"
        tool({can: 'read', run() {
            const trackId = nota.get_overview().tracks[0].id;
            return [
                nota.read_preset_state({trackId, deviceIndex: -1}),
                nota.read_preset_state({trackId, deviceIndex: 0}),
                nota.read_preset_state({trackId, deviceIndex: 0, midiEffect: true}),
            ];
        }});
    "#;
    let read = stage(&host, &session, read, &cancel).unwrap();
    let read = host.commit(&mut session, read, &cancel).unwrap();
    assert_eq!(read.stamp, result.stamp);
    assert_eq!(read.result, result.result["tags"]);
    assert!(ndms_session::preset::state(&session, track, DeviceKind::Instrument, 0).modified);
    let after = session.document().manifest().clone();
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.track_id(0), Some(track));
}

#[test]
fn factory_warnings_have_no_edits_or_identity_changes() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can: 'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            return [
                nota.apply_factory_preset({id: '/tmp/foreign-preset.json'}),
                nota.apply_factory_preset({id: 'grain/Unknown Source'}),
                nota.apply_factory_preset({id: 'util/Init', targetTrackId: 0}),
                nota.apply_factory_preset({id: 'util/Init'}),
                nota.apply_factory_preset_in_place({id: 'synth/Glass Pad', trackId, deviceIndex: 0}),
                nota.apply_factory_preset_in_place({id: 'aurora/Warm Pad', trackId, deviceIndex: -1}),
                nota.read_preset_state({trackId: 0, deviceIndex: 0}),
            ];
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.stamp, stamp);
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        result.result,
        json!([
            "Unknown factory preset.", "Unknown factory preset.",
            "Select a track first.", "Select a track first.",
            "Preset needs a matching built-in device.", "Preset needs a matching built-in device.",
            {"id":"","name":"","modified":false}
        ])
    );
}

#[test]
fn factory_batch_rejects_invalid_cancelled_and_stale_runs_atomically() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();

    for source in [
        r#"tool({can: 'change', run() {
            nota.apply_factory_preset({id: 'synth/Warm Pad'});
            try { nota.apply_factory_preset({id: 'util/Init', path: 'foreign.json'}); } catch {}
        }});"#,
        r#"tool({can: 'read', run() {
            try { nota.apply_factory_preset({id: 'synth/Warm Pad'}); } catch {}
        }});"#,
    ] {
        assert!(matches!(
            stage(&host, &session, source, &cancel),
            Err(ScriptError::Rejected(_))
        ));
    }
    let invalid_commit = r#"tool({can: 'change', run() {
        nota.apply_factory_preset({id: 'synth/Warm Pad'});
        nota.set_loop({enabled: true, startBeat: 5, endBeat: 4});
    }});"#;
    let staged = stage(&host, &session, invalid_commit, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    let cancelled = Cancellation::default();
    let staged = stage(&host, &session, CREATE, &cancelled).unwrap();
    cancelled.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancelled),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let staged = stage(&host, &session, CREATE, &cancel).unwrap();
    let newer = session
        .apply(
            stamp,
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Concurrent edit".into(),
            }],
        )
        .unwrap();
    let intervening = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), newer);
    assert_eq!(session.document().manifest(), &intervening);
    session.undo(newer).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn in_place_recall_preserves_existing_device_identity_and_rejects_hosted_devices() {
    let host = host();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 0,
        "name": "Synthetic",
        "devices": [
            {"builtinKind": 4, "bypassed": true, "params": [5.]},
            {"builtinKind": 4, "pluginId": "SyntheticHostedDevice"},
        ],
    }]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let identity = session.device_id(track, DeviceKind::Audio, 0);
    let source = r#"
        tool({can: 'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const recall = deviceIndex => nota.apply_factory_preset_in_place({
                id: 'util/Narrow', trackId, deviceIndex,
            });
            return [recall(1), recall(0), nota.read_preset_state({trackId, deviceIndex: 0}),
                nota.list_devices({trackId})[0].bypassed];
        }});
    "#;
    let cancel = Cancellation::default();
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let applied = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        applied.result,
        json!([
            "Preset needs a matching built-in device.", "",
            {"id":"util/Narrow","name":"Narrow","modified":false}, true
        ])
    );
    assert!(identity.is_some());
    assert_eq!(identity, session.device_id(track, DeviceKind::Audio, 0));
    let after = session.document().manifest();
    assert_eq!(after["tracks"][0]["devices"][0]["params"][0], 0.);
    assert_eq!(after["tracks"][0]["devices"][0]["bypassed"], true);
    assert_eq!(
        after["tracks"][0]["devices"][1],
        before["tracks"][0]["devices"][1]
    );
    session.undo(applied.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
