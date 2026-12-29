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

mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost};
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn a_confirmed_tool_edits_staged_chains_and_undoes_the_whole_run() {
    let host = host();
    let mut session = session(json!([{
        "type": 1, "name": "Synthetic Instrument", "instrument": {"kind": 6},
        "devices": [{"builtinKind": 1}, {"builtinKind": 4}],
        "midiEffects": [{"kind": 0}]
    }]));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let compressor = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let utility = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let arp = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let source = r#"
        tool({can: 'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const add = nota.add_device({trackId, kind: 7});
            const midi = nota.add_midi_fx({trackId, kind: 6});
            const replies = [
                nota.set_device_bypass({trackId, deviceIndex: add, bypassed: true}),
                nota.move_device({trackId, fromIndex: add, toIndex: 0}),
                nota.remove_device({trackId, deviceIndex: 1}),
                nota.remove_midi_fx({trackId, index: 0}),
                nota.set_midi_fx_bypass({trackId, index: midi - 1, bypassed: true}),
                nota.set_device_bypass({trackId, deviceIndex: -1, bypassed: true})
            ];
            const [track] = nota.get_overview().tracks;
            return {
                added: [add, midi],
                replies: replies.map(reply => reply === null),
                audio: nota.list_devices({trackId}), midi: nota.list_midi_fx({trackId}),
                overview: [track.devices, track.midiFx, track.instrumentOff]
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.stamp(), stamp);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();

    let audio = json!([
        {"index": 0, "builtinKind": 7, "name": "Auto Filter", "bypassed": true},
        {"index": 1, "builtinKind": 4, "name": "Utility", "bypassed": false}
    ]);
    let midi = json!([
        {"index": 0, "kind": 6, "name": "Nota MIDI Effect Rack", "bypassed": true}
    ]);
    assert_eq!(
        result.result,
        json!({
            "added": [2, 1], "replies": [true, true, true, true, true, true],
            "audio": audio, "midi": midi, "overview": [audio, midi, true]
        })
    );
    let saved = &session.document().manifest()["tracks"][0];
    assert_eq!(saved["devices"].as_array().unwrap().len(), 2);
    assert_eq!(saved["devices"][0]["builtinKind"], 7);
    assert_eq!(saved["devices"][0]["bypassed"], true);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 1),
        Some(utility)
    );
    assert_eq!(saved["midiEffects"].as_array().unwrap().len(), 1);
    assert_eq!(saved["midiEffects"][0]["kind"], 6);
    assert_eq!(saved["midiEffects"][0]["bypassed"], true);
    assert_eq!(saved["instrument"]["bypassed"], true);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 0),
        Some(compressor)
    );
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 1),
        Some(utility)
    );
    assert_eq!(session.device_id(track, DeviceKind::Midi, 0), Some(arp));
    assert!(!session.can_undo());
}

#[test]
fn invalid_device_edits_reject_the_full_run_even_if_caught() {
    let host = host();
    let session = session(json!([
        {"type": 0, "name": "Synthetic Audio", "devices": [
            {"builtinKind": 4, "pluginId": "synthetic.hosted"},
            {"builtinKind": 28}
        ]},
        {"type": 1, "name": "Synthetic Instrument", "instrument": {
            "kind": 6, "pluginId": "synthetic.instrument"
        }}
    ]));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    for (operation, args, reason) in [
        (
            "add_device",
            "{trackId, kind: 28}",
            "effect kind is unavailable",
        ),
        (
            "add_midi_fx",
            "{trackId: instrumentId, kind: 7}",
            "effect kind is unavailable",
        ),
        (
            "add_midi_fx",
            "{trackId, kind: 4}",
            "MIDI effects and instruments require an instrument track",
        ),
        (
            "set_device_bypass",
            "{trackId, deviceIndex: 0, bypassed: true}",
            "device is not a supported built-in",
        ),
        (
            "set_device_bypass",
            "{trackId, deviceIndex: 1, bypassed: true}",
            "device is not a supported built-in",
        ),
        (
            "set_device_bypass",
            "{trackId: instrumentId, deviceIndex: -1, bypassed: true}",
            "device is not a supported built-in",
        ),
        (
            "set_device_bypass",
            "{trackId, deviceIndex: -2, bypassed: true}",
            "unknown device index",
        ),
        (
            "move_device",
            "{trackId, fromIndex: 2, toIndex: 3}",
            "device destination is out of bounds",
        ),
        (
            "add_device",
            "{trackId: 0, kind: 4}",
            "master device edits are unavailable",
        ),
        (
            "add_device",
            "{trackId, kind: 4, path: '/synthetic/unused'}",
            "invalid Nota edit arguments",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can: 'change', run() {{
                const [audio, instrument] = nota.get_overview().tracks;
                const trackId = audio.id, instrumentId = instrument.id;
                nota.add_device({{trackId, kind: 4}});
                try {{
                    nota.{operation}({args});
                }} catch (error) {{
                    if (error.name !== 'NotaError' || error.tool !== '{operation}')
                        throw new Error('unexpected device error');
                }}
            }}}});
        "#
        );
        host.approve(Fingerprint::of(&source).unwrap());
        let refusal = refused(&source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host.prepare(&session, source, json!({})).unwrap();
            host.execute(run, &Cancellation::default())
        });
        assert_eq!(refusal, reason, "{operation}({args})");
        assert_eq!(session.document().manifest(), &original);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn change_tools_can_edit_tracks_added_in_their_run() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let source = r#"
        tool({can: 'change', run() {
            const trackId = nota.add_instrument_track({kind: 6});
            const index = nota.add_midi_fx({trackId, kind: 4});
            nota.set_midi_fx_bypass({trackId, index, bypassed: true});
            const utility = nota.add_device({trackId, kind: 4});
            const filter = nota.add_device({trackId, kind: 7});
            nota.move_device({trackId, fromIndex: filter, toIndex: utility});
            nota.set_device_bypass({trackId, deviceIndex: utility, bypassed: true});
            return {
                audio: nota.list_devices({trackId}).map(({builtinKind, bypassed}) => [builtinKind, bypassed]),
                midi: nota.list_midi_fx({trackId})
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "audio": [[7, true], [4, false]],
            "midi": [{"index": 0, "kind": 4, "name": "Nota Velocity", "bypassed": true}]
        })
    );
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["instrument"]["kind"], 6);
    assert_eq!(track["midiEffects"][0]["kind"], 4);
    assert_eq!(track["midiEffects"][0]["bypassed"], true);
    assert_eq!(track["devices"][0]["builtinKind"], 7);
    assert_eq!(track["devices"][0]["bypassed"], true);
    assert_eq!(track["devices"][1]["builtinKind"], 4);
    assert_eq!(track["devices"][1]["bypassed"], false);
}

#[test]
fn a_staged_device_batch_bypasses_an_instrument_whose_part_is_a_key() {
    let host = host();
    let mut session = session(json!([
        {"type": 1, "instrument": {"kind": 11, "sidechainSource": 1, "sidechainPart": 0}},
        {"type": 1, "instrument": {"kind": 12}}
    ]));
    let original = session.document().manifest().clone();
    let code = r#"
        tool({can: 'change', run() {
            const [, source] = nota.get_overview().tracks;
            nota.add_device({trackId: source.id, kind: 4});
            nota.set_device_bypass({trackId: source.id, deviceIndex: -1, bypassed: true});
        }});
    "#;
    host.approve(Fingerprint::of(code).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, code, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["instrument"]["bypassed"], true);
    assert_eq!(tracks[1]["devices"][0]["builtinKind"], 4);
    assert_eq!(tracks[0]["instrument"]["sidechainPart"], 0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}
