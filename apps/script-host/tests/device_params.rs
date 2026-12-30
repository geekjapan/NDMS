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
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError};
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
fn raw_parameter_reads_follow_staged_devices_and_undo_as_one_edit() {
    let host = host();
    let mut session = session(json!([{
        "type": 1,
        "instrument": {"kind": 6, "name": "Synthetic Volt"},
        "devices": [{"builtinKind": 4, "name": "Original Utility", "params": [-3.0]}]
    }]));
    let original = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let utility = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let source = r#"
        tool({can: 'destroy', run() {
            const track = nota.get_overview().tracks[0].id;
            const index = nota.add_device({trackId: track, kind: 4});
            const added = {track, chain: 'audio', index};
            const defaultGain = nota.get_device_state({device: added, raw: true}).parameters[0].value;
            nota.set_device_params({device: added, raw: [{index: 0, value: -6}]});
            nota.move_device({trackId: track, fromIndex: index, toIndex: 0});
            const first = {track, chain: 'audio', rack: null};
            const moved = nota.get_device_state({device: first, raw: true});
            nota.remove_device({trackId: track, deviceIndex: 0});
            const audio = nota.set_device_params({device: first, raw: [{index: 0, value: 2}]});
            const page = nota.describe_device({device: first, offset: 1, limit: 1});
            const indexMidi = nota.add_midi_fx({trackId: track, kind: 0});
            const midi = {track, chain: 'midi', index: indexMidi};
            nota.set_device_params({device: midi, raw: [{index: 2, value: 16}]});
            const instrument = {track, chain: 'instrument'};
            const [control] = nota.describe_device({device: instrument, limit: 1}).parameters;
            nota.set_device_params({device: instrument, raw: [{id: control.id, value: 0.5}]});
            const synth = nota.set_device_params({
                device: instrument, raw: [{index: 1, value: 0.25}]
            });
            const created = {track: nota.add_instrument_track({kind: 6}), chain: 'instrument'};
            const addedSynth = nota.set_device_params({device: created, raw: [{index: 0, value: 0.75}]});
            return {
                names: [moved.identity.name, audio.identity.name, synth.identity.name],
                gains: [defaultGain, moved.parameters[0].value, audio.parameters[0].value],
                page: [page.parameterCount, page.parameters.map(p => p.index)],
                midi: nota.get_device_state({device: midi, raw: true}).parameters[2].value,
                synth: synth.parameters.slice(0, 2).map(p => p.value),
                addedSynth: addedSynth.parameters[0].value
            };
        }});
    "#;
    let cancel = Cancellation::default();
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(staged.destructive_operations(), ["remove_device"]);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!({
            "names": ["Utility", "Original Utility", "Synthetic Volt"],
            "gains": [0, -6, 2],
            "page": [18, [1]],
            "midi": 16,
            "synth": [0.5, 0.25],
            "addedSynth": 0.75
        })
    );
    assert_eq!(
        session.device_id(track, DeviceKind::Audio, 0),
        Some(utility)
    );
    let saved = &session.document().manifest()["tracks"][0];
    assert_eq!(saved["devices"][0]["params"][0], 2.0);
    assert_eq!(saved["midiEffects"][0]["params"][2], 16.0);

    let read = r#"
        tool({can: 'read', run() {
            const [track, created] = nota.get_overview().tracks;
            const device = {track: track.id, chain: 'instrument'};
            const state = nota.get_device_state({device, raw: true});
            return {
                values: state.parameters.slice(0, 2).map(p => p.value),
                added: nota.get_device_state({device: {...device, track: created.id}, raw: true})
                    .parameters[0].value,
                snapshotExposed: 'parameterInstrument' in track || 'state' in state,
                readWithoutRaw: nota.get_device_state({device}).parameters,
                safety: nota.list().filter(({name}) =>
                    ['describe_device', 'get_device_state', 'set_device_params'].includes(name)
                ).map(({safety}) => safety)
            };
        }});
    "#;
    host.approve(Fingerprint::of(read).unwrap());
    let run = host.prepare(&session, read, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let readback = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        readback.result,
        json!({
            "values": [0.5, 0.25], "added": 0.75, "snapshotExposed": false,
            "readWithoutRaw": null, "safety": ["change", "read", "read"]
        })
    );
    session.undo(readback.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn caught_malformed_or_unauthorized_writes_reject_the_run() {
    let host = host();
    let session = session(json!([{
        "type": 0,
        "devices": [
            {"builtinKind": 4},
            {"builtinKind": 4, "pluginId": "synthetic.hosted"},
            {"builtinKind": 28}
        ]
    }]));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    for (access, args, reason) in [
        (
            "read",
            "{device, raw: [{index: 0, value: 2}]}",
            "edit needs change capability",
        ),
        (
            "change",
            "{device, raw: [{index: 0, value: 2}, {index: 1, value: 2}]}",
            "invalid built-in device parameter edit",
        ),
        (
            "change",
            "{device, raw: [{index: 0, id: 'gain', value: 2}]}",
            "invalid built-in device parameter edit",
        ),
        (
            "change",
            "{device, raw: [{index: 0, value: Infinity}]}",
            "invalid built-in device parameter edit",
        ),
        (
            "change",
            "{device, values: {gain: 2}}",
            "invalid built-in device parameter edit",
        ),
        (
            "change",
            "{device: {...device, rack: {chain: 0, kind: 'audio'}}, raw: []}",
            "invalid Nota edit arguments",
        ),
        (
            "change",
            "{device: {...device, index: 1}, raw: [{index: 0, value: 2}]}",
            "invalid built-in device parameter edit",
        ),
        (
            "change",
            "{device: {...device, index: 2}, raw: [{index: 0, value: 2}]}",
            "invalid built-in device parameter edit",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can: '{access}', run() {{
                const track = nota.get_overview().tracks[0].id;
                const device = {{track, chain: 'audio'}};
                try {{
                    nota.set_device_params({args});
                }} catch (error) {{
                    if (error.name !== 'NotaError' || error.tool !== 'set_device_params') throw error;
                    return nota.get_device_state({{device, raw: true}}).parameters[0].value;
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
        assert_eq!(refusal, reason, "{access} {args}");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }
}

#[test]
fn a_stale_parameter_run_cannot_write_to_a_reordered_chain() {
    let host = host();
    let mut session = session(json!([{
        "type": 0,
        "devices": [{"builtinKind": 4, "name": "First"}, {"builtinKind": 4, "name": "Second"}]
    }]));
    let source = r#"
        tool({can: 'change', run() {
            const track = nota.get_overview().tracks[0].id;
            nota.set_device_params({device: {track, chain: 'audio'}, raw: [{index: 0, value: 3}]});
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let first = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::MoveDevice {
                device: first,
                index: 1,
            }],
        )
        .unwrap();
    let reordered = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest(), &reordered);
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn eq3_profile_is_available_to_scripts_and_commits_as_one_edit() {
    let host = host();
    let mut session = session(json!([{"type":0,"devices":[
        {"builtinKind":16,"params":[0.2,0.3,0.9,1,0,0,1,1,0,0.5,1]}
    ]}]));
    let original = session.document().manifest().clone();
    let source = r#"
        tool({can: 'change', run() {
            const device = {track: nota.get_overview().tracks[0].id, chain: 'audio'};
            const desc = nota.describe_device({device, offset: 8, limit: 1});
            const edit = nota.set_device_params({
                device,
                values: {range: ' classic ', lowDb: -100, lowMidHz: 1800, midHighHz: 600,
                         slope: 48, outputDb: -100, highKill: true},
                raw: [{index: 5, value: 0}]
            });
            const rawOnly = nota.set_device_params({device, raw: [{index: 5, value: 0}]});
            const again = nota.set_device_params({device, values: {lowDb: -5}});
            const after = nota.get_device_state({device, raw: true});
            const r = after.readouts;
            return {
                profile: desc.identity.profile,
                version: desc.profile.version,
                control: desc.parameters[0].name,
                supported: desc.profile.values.map(({name}) => name),
                frequencies: [r.lowMidHz, r.midHighHz],
                range: r.range, slope: r.slopeDbPerOct, output: r.outputDb,
                gains: r.bands.map(band => band.gainDb),
                kills: r.bands.map(band => band.killed),
                clamped: edit.readouts.bands[0].gainDb,
                valuesOnly: edit.parameters === null && rawOnly.parameters === null,
                readback: again.readouts.summary === r.summary,
                spectrum: r.spectrumValid,
                normalizedLow: after.parameters[0].value
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "profile":"nota-eq-3","version":1,"control":"Slope",
            "supported":["lowDb","midDb","highDb","lowKill","midKill","highKill","lowMidHz","midHighHz","slope","outputDb","range"],
            "frequencies":[300,600],"range":"Classic","slope":48,"output":-24,
            "gains":[-5,-15,3],"kills":[true,false,false],"clamped":-15,
            "valuesOnly":true,"readback":true,"spectrum":false,
            "normalizedLow":f64::from(1_f32 / 3.)
        })
    );
    let params = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(params[0], result.result["normalizedLow"]);
    assert_eq!(params[8], 1.0);
    assert_eq!(params[10], 0.0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn eq3_invalid_named_or_raw_arguments_reject_the_script_run() {
    let host = host();
    let session = session(json!([{"type":0,"devices":[{"builtinKind":16}]}]));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    for invalid in [
        "{values: {lowDb: -5, slope: 36}}",
        "{values: {lowDb: -5, range: 'Other'}}",
        "{values: {lowDb: -5, highKill: 1}}",
        "{values: {lowDb: NaN, highKill: true}}",
        "{values: {midDb: Infinity, lowKill: true}}",
        "{values: {midHighHz: -Infinity, outputDb: 1}}",
        "{values: {lowDb: -5}, raw: [{index: 9, value: 2}]}",
    ] {
        let source = format!(
            r#"
            tool({{can: 'change', run() {{
                const device = {{track: nota.get_overview().tracks[0].id, chain: 'audio'}};
                nota.set_device_params({{device, values: {{highDb: -5}}}});
                try {{ nota.set_device_params({{device, ...{invalid}}}); }}
                catch (error) {{
                    if (error.name !== 'NotaError' || error.tool !== 'set_device_params') throw error;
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
        assert_eq!(
            refusal, "invalid built-in device parameter edit",
            "{invalid}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }
}

/// DeviceInterfaceTools.cs:111-154 takes the same values from a script as from a client.
#[test]
fn f2211_scripts_set_devices_in_units_as_one_edit() {
    let host = host();
    let mut session = session(json!([{"type":0,"devices":[
        {"builtinKind":18},{"builtinKind":23},{"builtinKind":4}
    ]}]));
    let original = session.document().manifest().clone();
    let source = r#"
        tool({can: 'change', run() {
            const track = nota.get_overview().tracks[0].id;
            const device = index => ({track, chain: 'audio', index});
            const level = nota.describe_device({device: device(0), limit: 1});
            nota.set_device_params({device: device(0), values: {targetLufs: -18, scale: 'integrated'}});
            nota.set_device_params({device: device(1), values: {division: '1/4', sync: false},
                                    raw: [{index: 2, value: 0.25}]});
            return [level.profile.slug, level.profile.values.some(({name}) => name === 'targetLufs'),
                    nota.describe_device({device: device(2)}).profile.values.length];
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!(["nota-level", true, 0]));
    let params = |index: usize| {
        session.document().manifest()["tracks"][0]["devices"][index]["params"].clone()
    };
    // DeviceTools.cs:922-968 and 1079-1108
    assert_eq!([&params(0)[0], &params(0)[1]], [0.5, 1.]);
    assert_eq!(
        [&params(1)[2], &params(1)[6], &params(1)[7]],
        [0.25, 1., 0.5]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}
