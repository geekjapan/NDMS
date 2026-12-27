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

fn session(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn run(session: &mut ProjectSession, source: &str) -> Value {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let staged = host
        .execute(host.prepare(session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    if staged.destructive_operations().is_empty() {
        host.commit(session, staged, &cancel)
    } else {
        host.commit_with_destroy_confirmation(session, staged, &cancel)
    }
    .unwrap()
    .result
}

#[test]
fn retained_overviews_preserve_track_order_and_nested_values_across_edits() {
    let mut session = session(json!([
        {"type": 1, "name": "Before", "instrument": {"kind": 6},
         "midiClips": [{"startBeat": 1, "lengthBeats": 2, "notes": []}],
         "devices": [{"builtinKind": 4}], "midiEffects": [{"kind": 0}]},
        {"type": 0, "name": "Other"}
    ]));
    let original = session.document().manifest().clone();
    let result = run(
        &mut session,
        r#"
        tool({can: 'destroy', run() {
            const first = nota.get_overview();
            const [kept, other] = first.tracks;
            const trackId = kept.id;
            nota.rename_track({trackId, name: 'After'});
            nota.move_clip({trackId, clipIndex: 0, newStartBeat: 5});
            nota.set_device_bypass({trackId, deviceIndex: 0, bypassed: true});
            nota.set_midi_fx_bypass({trackId, index: 0, bypassed: true});
            nota.move_track({trackId: other.id, toIndex: 0});
            const second = nota.get_overview();
            const summary = t => [t.name, t.clips[0].startBeat,
                t.devices[0].bypassed, t.midiFx[0].bypassed];
            const oldAfterEdits = summary(kept);
            nota.remove_track({trackId});
            return {
                oldAfterEdits,
                oldAfterRemoval: summary(kept),
                newAfterRemoval: summary(second.tracks[1]),
                orders: [first, second, nota.get_overview()].map(o => o.tracks.map(t => t.name)),
            };
        }})
        "#,
    );
    assert_eq!(
        result,
        json!({
            "oldAfterEdits": ["Before", 1, false, false],
            "oldAfterRemoval": ["Before", 1, false, false],
            "newAfterRemoval": ["After", 5, true, true],
            "orders": [["Before", "Other"], ["Other", "After"], ["Other"]],
        })
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn retained_clips_survive_section_edits_and_new_stale_reads_fail_on_access() {
    let mut session = session(json!([{"type": 1, "instrument": {"kind": 6},
                "midiClips": [{"startBeat": 1, "lengthBeats": 2, "notes": []}]}]));
    let result = run(
        &mut session,
        r#"
        tool({can: 'change', run() {
            nota.set_sections({sections:[
                {startBeat: 0, lengthBeats: 4, name: 'Section'},
                {startBeat: 4, lengthBeats: 4, name: 'Next'},
            ]});
            const [before] = nota.get_overview().tracks;
            nota.duplicate_section_with_content({index: 0});
            const [after] = nota.get_overview().tracks;
            let error;
            try { void after.clips; } catch (caught) { error = caught.message; }
            return {old: before.clips.map(c => c.startBeat), error};
        }})
        "#,
    );
    assert_eq!(result["old"], json!([1]));
    assert!(
        result["error"]
            .as_str()
            .unwrap()
            .contains("Arrangement clip operations"),
        "{result}"
    );
}

#[test]
fn large_overviews_keep_metadata_reads_usable_when_nested_lists_exceed_limits() {
    let clip = json!({"startBeat": 1, "lengthBeats": 2, "name": "Clip", "notes": []});
    let mut tracks = vec![
        json!({
            "type": 1, "instrument": {"kind": 6}, "midiClips": vec![clip.clone(); 24],
            "devices": [{"builtinKind": 4}, {"builtinKind": 999, "name": "Unknown"}],
            "midiEffects": [{"kind": 0}]
        });
        64
    ];
    tracks.push(json!({
        "type": 1, "instrument": {"kind": 6}, "midiClips": vec![clip; 600],
        "devices": vec![json!({"builtinKind": 4}); 1025]
    }));
    let mut session = session(json!(tracks));
    let result = run(
        &mut session,
        r#"
        tool({can: 'read', run() {
            let visited = 0;
            for (let i = 0; i < 8; i++) visited += nota.get_overview().tracks.length;
            const tracks = nota.get_overview().tracks;
            const first = tracks[0], last = tracks.at(-1);
            const errors = ['clips', 'devices'].map(key => {
                try { void last[key]; } catch (error) { return [error.name, error.message]; }
            });
            return {visited, clips: first.clips.length, unknown: first.devices[1], errors};
        }})
        "#,
    );
    assert_eq!(
        result,
        json!({
            "visited": 520, "clips": 24,
            "unknown": {"index": 1, "builtinKind": 999, "name": "Unknown", "bypassed": false},
            "errors": [
                ["RangeError", "clip overview exceeds its size limit"],
                ["RangeError", "device list exceeds the script snapshot limit"]
            ],
        })
    );
}
