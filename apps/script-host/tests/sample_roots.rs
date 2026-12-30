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
use ndms_session::{Command, ProjectSession, SampleInstrumentKind, SessionError};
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
fn roots_clamp_independently_of_raw_parameters_and_undo_together() {
    let host = host();
    let mut session = session(json!([
        {"type": 1, "instrument": {"kind": 1, "sampler": {"rootNote": 60, "params": [0.5], "extra": 42}}},
        {"type": 1, "instrument": {"kind": 10, "sampler": {"rootNote": 59, "extra": 43}}}
    ]));
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can: 'change', run() {
            const [sampler, grain] = nota.get_overview().tracks;
            const device = track => ({track, chain: 'instrument'});
            const value = track =>
                nota.get_device_state({device: device(track), raw: true}).parameters[0].value;
            const write = (track, value) =>
                nota.set_device_params({device: device(track), raw: [{index: 0, value}]});
            write(sampler.id, 0.25);
            const samplerChanged = nota.set_sampler_root({trackId: sampler.id, rootNote: 48});
            const grainChanged = nota.set_grain_root({trackId: grain.id, rootNote: 52});
            write(grain.id, 0.75);
            const newSampler = nota.add_instrument_track({kind: 1});
            const lowChanged = nota.set_sampler_root({trackId: newSampler, rootNote: -2147483648});
            const newGrain = nota.add_instrument_track({kind: 10});
            const highChanged = nota.set_grain_root({trackId: newGrain, rootNote: 2147483647});
            return {
                changed: [samplerChanged, grainChanged, lowChanged, highChanged],
                parameters: [value(sampler.id), value(grain.id)],
                safety: nota.list().filter(({name}) =>
                    ['set_sampler_root', 'set_grain_root'].includes(name)).map(({safety}) => safety)
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert!(staged.destructive_operations().is_empty());
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "changed": [true, true, true, true],
            "parameters": [0.25, 0.75],
            "safety": ["change", "change"]
        })
    );
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    for (track, root) in tracks.iter().zip([48, 52, 0, 127]) {
        assert_eq!(track["instrument"]["sampler"]["rootNote"], root);
    }
    assert_eq!(tracks[0]["instrument"]["sampler"]["extra"], 42);
    assert_eq!(tracks[1]["instrument"]["sampler"]["extra"], 43);

    let read = r#"
        tool({can: 'read', run() {
            return nota.get_overview().tracks.slice(0, 2).map(({id}) =>
                nota.get_device_state({
                    device: {track: id, chain: 'instrument'}, raw: true
                }).parameters[0].value);
        }});
    "#;
    host.approve(Fingerprint::of(read).unwrap());
    let run = host.prepare(&session, read, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let readback = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(readback.result, json!([0.25, 0.75]));
    session.undo(readback.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn invalid_sample_root_requests_discard_the_run_even_if_caught() {
    let host = host();
    let session = session(json!([
        {"type": 1, "instrument": {"kind": 1}},
        {"type": 1, "instrument": {"kind": 10}},
        {"type": 1, "instrument": {"kind": 6}},
        {"type": 0},
        {"type": 1, "instrument": {"kind": 1, "pluginId": "synthetic.hosted"}}
    ]));
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let target_error = "sample root needs a matching native instrument track";
    let argument_error = "invalid Nota edit arguments";
    for (access, operation, id, root, reason) in [
        ("change", "set_sampler_root", "grain.id", "48", target_error),
        ("change", "set_grain_root", "sampler.id", "48", target_error),
        ("change", "set_grain_root", "synth.id", "48", target_error),
        ("change", "set_sampler_root", "audio.id", "48", target_error),
        (
            "change",
            "set_sampler_root",
            "hosted.id",
            "48",
            target_error,
        ),
        ("change", "set_sampler_root", "0", "48", target_error),
        ("change", "set_grain_root", "4294967295", "48", target_error),
        ("change", "set_grain_root", "-1", "48", argument_error),
        (
            "change",
            "set_grain_root",
            "grain.id",
            "60.5",
            argument_error,
        ),
        (
            "change",
            "set_grain_root",
            "grain.id",
            "2147483648",
            argument_error,
        ),
        (
            "change",
            "set_grain_root",
            "grain.id",
            "undefined",
            argument_error,
        ),
        (
            "read",
            "set_grain_root",
            "grain.id",
            "48",
            "edit needs change capability",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can: '{access}', run() {{
                const [sampler, grain, synth, audio, hosted] = nota.get_overview().tracks;
                if ('{access}' === 'change') {{
                    nota.set_sampler_root({{trackId: sampler.id, rootNote: 55}});
                }}
                try {{
                    nota.{operation}({{trackId: {id}, rootNote: {root}}});
                }} catch (error) {{
                    if (error.name !== 'NotaError' || error.tool !== '{operation}') throw error;
                    return true;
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
        assert_eq!(refusal, reason, "{access} {operation}({id}, {root})");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }
}

#[test]
fn stale_root_run_cannot_overwrite_a_newer_root() {
    let host = host();
    let mut session = session(json!([{"type": 1, "instrument": {"kind": 10}}]));
    let source = r#"
        tool({can: 'change', run() {
            const [track] = nota.get_overview().tracks;
            return nota.set_grain_root({trackId: track.id, rootNote: 48});
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::SetSampleRoot {
                track,
                kind: SampleInstrumentKind::Grain,
                root: 64,
            }],
        )
        .unwrap();
    let updated = session.document().manifest().clone();
    assert_eq!(
        updated["tracks"][0]["instrument"]["sampler"]["rootNote"],
        64
    );
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest(), &updated);
    assert_eq!(session.stamp(), stamp);
    session.undo(stamp).unwrap();
    assert!(!session.can_undo());
}
