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
use ndms_session::ProjectSession;
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

#[test]
fn builtin_tracks_can_be_inspected_and_edited_in_the_run_that_creates_them() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can: "change", run() {
            const kindProperty = nota.describe('add_instrument_track').properties.kind;
            const { safety } = nota.list().find(t => t.name === 'add_instrument_track');
            const kinds = Array.from({length: 20}, (_, i) => i);
            const ids = kinds.map(kind => nota.add_instrument_track({kind}));
            const tracks = nota.get_overview().tracks.map(({id, type, name, instrumentKind, instrumentOff}) => [id, type, name, instrumentKind, instrumentOff]);
            const trackId = ids[6];
            nota.rename_track({trackId, name: "Synthetic Volt"});
            const clipIndex = nota.add_midi_clip({trackId, startBeat: 2, lengthBeats: 4});
            nota.add_notes({trackId, clipIndex, notes: [{pitch: 60, start: 0, length: 1, velocity: 0.75}]});
            nota.add_session_midi_clip({trackId, scene: 0, lengthBeats: 3});
            nota.set_session_clip({trackId, scene: 0, name: "Synthetic slot"});
            const track = nota.get_overview().tracks.find(t => t.id === trackId);
            return { contract: [safety, kindProperty.type], tracks, name: track.name,
                     clips: track.clips, pitches: nota.get_clip_notes({trackId, clipIndex}).map(n => n.pitch) };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();

    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 20);
    let staged_tracks: Vec<_> = (0..20)
        .map(|index| {
            json!([
                session.track_id(index).unwrap(),
                "instrument",
                "Instrument",
                index,
                false
            ])
        })
        .collect();
    assert_eq!(outcome.result["tracks"], json!(staged_tracks));
    assert_eq!(outcome.result["contract"], json!(["change", "integer"]));
    assert_eq!(outcome.result["name"], "Synthetic Volt");
    assert_eq!(outcome.result["pitches"], json!([60]));
    assert_eq!(outcome.result["clips"][0]["startBeat"], 2.);
    assert_eq!(outcome.result["clips"][0]["lengthBeats"], 4.);
    for (kind, track) in tracks.iter().enumerate() {
        assert_eq!(track["type"], 1);
        assert_eq!(track["instrument"]["kind"], kind);
        assert_eq!(
            track["name"],
            if kind == 6 {
                "Synthetic Volt"
            } else {
                "Instrument"
            }
        );
    }
    assert_eq!(tracks[6]["sessionSlots"][0]["name"], "Synthetic slot");
    assert_eq!(tracks[6]["midiClips"][0]["notes"][0]["pitch"], 60);

    let after = session.document().manifest().clone();
    let undone = session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(json!(session.track_id(6).unwrap()), staged_tracks[6][0]);
}

#[test]
fn invalid_and_read_only_creation_reject_the_entire_script() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let invalid = r#"
        tool({can: "change", run(args) {
            nota.add_instrument_track({kind: 6});
            try { nota.add_instrument_track(args); } catch {}
        }});
    "#;
    let read_only = r#"
        tool({can: "read", run() {
            try { nota.add_instrument_track({kind: 6}); } catch {}
        }});
    "#;
    for (source, arguments) in [
        (invalid, json!({"kind": 20})),
        (invalid, json!({"kind": 99})),
        (invalid, json!({"kind": 4294967296_u64})),
        (invalid, json!({"kind": -1})),
        (invalid, json!({"kind": 6.5})),
        (invalid, json!({"kind": "6"})),
        (invalid, json!({"kind": null})),
        (invalid, json!({"kind": 6, "extra": true})),
        (invalid, json!({})),
        (read_only, json!({})),
    ] {
        host.approve(Fingerprint::of(source).unwrap());
        refused(source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host.prepare(&session, source, arguments.clone()).unwrap();
            host.execute(run, &cancel)
        });
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }

    let failed_commit = r#"
        nota.add_instrument_track({kind: 6});
        nota.set_loop({enabled: true, startBeat: 5, endBeat: 4});
    "#;
    host.approve(Fingerprint::of(failed_commit).unwrap());
    let run = host.prepare(&session, failed_commit, json!({})).unwrap();
    // The script can handle this error (CatalogBridge.cs 176-186).
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}
