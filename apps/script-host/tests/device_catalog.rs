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
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

fn run(session: &mut ProjectSession, source: &str) -> Value {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let prepared = host.prepare(session, source, json!({})).unwrap();
    let staged = host.execute(prepared, &cancel).unwrap();
    let output = host.commit(session, staged, &cancel).unwrap();
    assert_eq!(output.stamp, stamp);
    assert_eq!(session.stamp(), stamp);
    output.result
}

fn session(tracks: Value, master: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["master"] = master;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn scripts_read_sanitized_track_and_device_summaries() {
    let long_name = "音".repeat(257);
    let mut session = session(
        json!([
            {
                "type": 1, "name": "Synth", "groupId": 1, "colorIndex": 3, "mute": true,
                "volume": 0.5, "pan": -0.25, "instrument": {"kind": 6, "bypassed": true},
                "midiEffects": [
                    {"kind": 4, "params": [0.75]},
                    {"kind": 0, "name": long_name, "bypassed": true}
                ],
                "devices": [
                    {"builtinKind": 4, "params": [0.5], "path": "/synthetic/private"},
                    {"pluginId": "test.plugin", "name": "Hosted effect", "bypassed": true}
                ],
                "sends": [0.25, 0, 0, 0]
            },
            {"type": 3, "name": "Group", "groupId": -1}
        ]),
        json!({
            "devices": [{"builtinKind": 1, "bypassed": true, "params": [0.1]}],
            "midiEffects": [{"kind": 4}]
        }),
    );
    let group_id = session.track_id(1).unwrap();
    let track_id = session.track_id(0).unwrap();
    let result = run(
        &mut session,
        r#"
        tool({ can: 'read', run() {
            const [track, group] = nota.get_overview().tracks;
            const trackId = track.id;
            const list = nota.list().filter(entry =>
                entry.name === 'list_devices' || entry.name === 'list_midi_fx');
            const schema = list.map(entry => [
                entry.name, entry.safety, nota.describe(entry.name).properties.trackId.type
            ]);
            const failures = [-1, 1.5, String(trackId), 4294967295, trackId].map((id, i) => {
                try {
                    return nota.list_devices(i === 4 ? {trackId: id, extra: true} : {trackId: id});
                } catch (error) {
                    if (error.name !== "NotaError" || error.tool !== "list_devices") throw error;
                    return error instanceof RangeError ? "RangeError" : error instanceof TypeError ? "TypeError" : "other";
                }
            });
            return {
                track, groupId: group.groupId, noInstrument: group.instrumentKind,
                instrumentOff: group.instrumentOff, devices: nota.list_devices({trackId}),
                midi: nota.list_midi_fx({trackId}), empty: nota.list_midi_fx({trackId: group.id}),
                master: nota.list_devices({trackId: 0}), masterMidi: nota.list_midi_fx({trackId: 0}),
                schema, failures
            };
        } });
        "#,
    );
    let devices = json!([
        {"index": 0, "builtinKind": 4, "name": "Utility", "bypassed": false},
        {"index": 1, "builtinKind": -1, "name": "Hosted effect", "bypassed": true}
    ]);
    let midi = json!([
        {"index": 0, "kind": 4, "name": "Nota Velocity", "bypassed": false},
        {"index": 1, "kind": 0, "name": "音".repeat(256), "bypassed": true}
    ]);
    assert_eq!(
        result,
        json!({
            "track": {
                "id": track_id, "name": "Synth", "colorIndex": 3, "type": "instrument",
                "muted": true, "soloed": false, "volume": 0.5, "pan": -0.25,
                "groupId": group_id, "instrumentKind": 6, "instrumentOff": true,
                "clips": [], "devices": devices, "midiFx": midi
            },
            "groupId": -1, "noInstrument": -1, "instrumentOff": false,
            "devices": devices, "midi": midi, "empty": [],
            "master": [{"index": 0, "builtinKind": 1, "name": "Compressor", "bypassed": true}],
            "masterMidi": [],
            "schema": [["list_devices", "read", "integer"], ["list_midi_fx", "read", "integer"]],
            "failures": ["TypeError", "TypeError", "TypeError", "RangeError", "TypeError"]
        })
    );
}

#[test]
fn an_oversized_device_chain_leaves_other_track_reads_available() {
    let mut session = session(
        json!([
            {"type": 0, "name": "Large", "devices": vec![json!({"builtinKind": 4}); 1025]},
            {"type": 0, "name": "Small", "devices": [{"builtinKind": 4}]}
        ]),
        json!({}),
    );
    let result = run(
        &mut session,
        r#"
        tool({ can: 'read', run() {
            const [large, small] = nota.get_overview().tracks;
            function read(get) {
                try { return get(); }
                catch (error) {
                    if (!(error instanceof RangeError)) throw error;
                    return [error.name, error.tool, error.message];
                }
            }
            return {
                oversized: read(() => nota.list_devices({trackId: large.id})),
                overview: read(() => large.devices),
                names: [large.name, small.name],
                other: small.devices[0].name
            };
        } });
        "#,
    );
    let error = "device list exceeds the script snapshot limit";
    assert_eq!(
        result,
        json!({"oversized": ["NotaError", "list_devices", error], "overview": ["RangeError", null, error], "names": ["Large", "Small"], "other": "Utility"})
    );
}
