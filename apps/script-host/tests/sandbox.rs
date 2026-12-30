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
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    session.mark_saved();
    session
}

#[test]
fn approved_nota_tool_edits_as_one_undoable_batch() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let source = r#"
        export default tool({
            can: 'change',
            params: { volume: number(0, 1, 0.25), name: text('Quiet') },
            run({ volume, name }) {
                const trackId = nota.get_overview().tracks[0].id;
                nota.set_track_volume({ trackId, volume });
                nota.rename_track({ trackId, name });
                nota.set_tempo({bpm: nota.get_transport().bpm + 10});
                log('staged');
                return { name, volume };
            }
        });
    "#;
    let fingerprint = Fingerprint::of(source).unwrap();
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(fingerprint);
    assert!(matches!(
        host.prepare(&session, &format!("{source}\n"), json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let cancel = Cancellation::default();
    let staged = host
        .execute(
            host.prepare(&session, source, json!({"volume": 0.5}))
                .unwrap(),
            &cancel,
        )
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(outcome.fingerprint, fingerprint);
    assert_eq!(outcome.result, json!({"name": "Quiet", "volume": 0.5}));
    assert_eq!(outcome.log, ["staged"]);
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Quiet");
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.5);
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn reference_results_and_errors_match_the_published_interface() {
    let host = host();
    let mut session = session();
    let source = r#"
        tool({can:"read", run() {
            for (const [name, call] of [
                ["absent", () => nota.describe("absent")],
                ["get_skill", () => nota.get_skill({id:"missing-skill"})],
                ["get_overview", () => nota.get_overview([])],
                ["get_transport", () => nota.get_transport({bogus:true})],
                ["list_returns", () => nota.list_returns(1)],
                ["check_dsp", () => nota.check_dsp({source:" ".repeat(65537)})],
            ]) {
                try { call(); } catch (error) {
                    if (error.name === "NotaError" && error.tool === name) continue;
                    throw Error("unexpected error for " + name);
                }
                throw Error("accepted " + name);
            }
            if (!nota.get_transport(null).bpm) throw Error("null args");
            const dsp = "export default device({process(l, r) { return [l, r]; }});";
            if (nota.check_dsp({source:dsp.padEnd(65536)}).length) throw Error("DSP");
            if (nota.validate_theme({theme:"[]".padEnd(262144)}).valid) throw Error("theme");
            return nota.list_factory_presets();
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let presets = result.result.as_array().unwrap();
    // The ten sampled Mosaic sounds are listed too (FactoryPresetCatalog.cs:1063-1080).
    let catalog: Vec<_> = ndms_session::preset::browser_factory_catalog().collect();
    assert_eq!(presets.len(), catalog.len());
    for (entry, preset) in presets.iter().zip(catalog) {
        assert_eq!(entry["id"], preset.id);
    }
}

#[test]
fn read_tools_share_the_bundled_reference_catalog_without_opening_a_server() {
    let host = host();
    let mut session = session();
    let stamp = session.stamp();
    let source = r#"
        tool({can:"read", run() {
            const failed = [
                () => nota.get_theme_catalogue({unknown: true}),
                () => nota.check_dsp({}),
                () => nota.get_skill({id: "unknown"}),
                () => nota.search_skills({query: "gain", limit: -1}),
            ];
            for (const call of failed) {
                try { call(); } catch { continue; }
                throw Error("invalid reference request accepted");
            }
            const workflow = nota.list_skills({kind:"workflow"}).workflow.find(id => id === "gain-staging");
            return {
                workflow, file: nota.get_skill({id: workflow}).files[0],
                match: nota.search_skills({query:"gain staging"})[0].id,
                themes: nota.get_theme_catalogue().tokens.length,
                valid: nota.validate_theme({theme:"[]"}).valid,
                dsp: nota.list_dsp_library().find(x => x.name === "mix").args,
                block: nota.list_patch_blocks().some(x => x.type === "audio.gain"),
                check: nota.check_dsp({source:"export default device({process(l, r) { return [l, r]; }});"}),
                kinds: [nota.list_device_kinds(), nota.list_instrument_kinds(), nota.list_midi_fx_kinds()]
                    .every(items => items.length && items.every(x => typeof x.name === "string")),
                presets: nota.list_factory_presets().length > 0,
            };
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "workflow":"gain-staging", "file":"SKILL.md", "match":"gain-staging",
            "themes":122, "valid":false, "dsp":["a","b","amount"], "block":true,
            "check":[], "kinds":true, "presets":true,
        })
    );
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn catalog_describes_registered_operations_without_exposing_other_tools() {
    let mut session = session();
    let host = host();
    let source = r#"
        tool({can:"read", run() {
            const operations = [0].map(() => nota.list())[0];
            const schemas = operations.map(({name}) => nota.describe(name));
            for (const [i, {name, description, safety}] of operations.entries()) {
                if (typeof description !== "string" || !description.trim() || !safety) throw Error(name);
                if (typeof nota[name] !== "function") throw Error("not registered: " + name);
                const schema = schemas[i];
                if (schema.type !== "object" || !schema.properties) throw Error(name);
            }
            for (const name of ["user_unapproved", "constructor", "__proto__", "absent"]) {
                try { nota.describe(name); } catch { continue; }
                throw Error("unexpected access: " + name);
            }
            const schema = nota.describe("set_track_volume");
            schema.properties.volume.type = "text";
            return {
                safety: operations.find(op => op.name === "set_track_volume").safety,
                mandatory: schema.required,
                kind: nota.describe("set_track_volume").properties.volume.type,
                controller: nota.describe("set_clip_controller").properties.points.type,
                length: nota.describe("add_session_midi_clip").properties.lengthBeats.default,
            };
        }});
    "#;
    let stamp = session.stamp();
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "safety":"change", "mandatory":["trackId", "volume"], "kind":"number", "controller":"array", "length":4,
        })
    );
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn approved_mixer_tool_discovers_returns_and_stages_send_and_color_together() {
    let host = host();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Return,
                    name: "Near".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Other".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Return,
                    name: "Far".into(),
                },
                Command::SetSend {
                    track,
                    bus: 1,
                    value: 0.25,
                },
                Command::SetTrackColor {
                    track,
                    color_index: 2,
                },
            ],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({
            can: 'change',
            run() {
                const {id: trackId, colorIndex} = nota.get_overview().tracks[0];
                const returns = nota.list_returns();
                const bus = returns.find(bus => bus.name === 'Far').bus;
                const before = nota.get_send({trackId, bus});
                nota.set_send({trackId, returnBus: bus, level: 0.5});
                nota.set_send({trackId, returnBus: bus, level: 0.75});
                nota.set_track_color({trackId, colorIndex: colorIndex + 1});
                const after = nota.get_send({trackId, bus});
                const operations = nota.list();
                return {returns, before, after,
                    read: operations.find(op => op.name === 'get_send').safety,
                    change: operations.find(op => op.name === 'set_send').safety};
            },
        });
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "returns": [
                {"id": session.track_id(1).unwrap(), "name": "Near", "bus": 0},
                {"id": session.track_id(3).unwrap(), "name": "Far", "bus": 1}
            ],
            "before": 0.25, "after": 0.75, "read": "read", "change": "change"
        })
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["sends"],
        json!([0, 0.75, 0, 0])
    );
    assert_eq!(session.document().manifest()["tracks"][0]["colorIndex"], 3);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn mixer_edits_obey_read_capability_cancellation_and_routing_validation() {
    let host = host();
    let mut session = session();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let read_tool = r#"
        tool({ can: 'read', run() {
            const {id: trackId} = nota.get_overview().tracks[0];
            try { nota.set_send({ trackId, returnBus: 0, level: 0.5 }); } catch (_) {}
        }});
    "#;
    host.approve(Fingerprint::of(read_tool).unwrap());
    let run = host.prepare(&session, read_tool, json!({})).unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));

    let edit = r#"
        const {id: trackId} = nota.get_overview().tracks[0];
        nota.set_track_color({trackId, colorIndex: 6});
        nota.set_send({trackId, returnBus: 0, level: 0.75});
    "#;
    host.approve(Fingerprint::of(edit).unwrap());
    let run = host.prepare(&session, edit, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty());

    let stamp = session
        .apply(
            stamp,
            &[Command::CreateTrack {
                kind: TrackKind::Return,
                name: "Return".into(),
            }],
        )
        .unwrap();
    let run = host.prepare(&session, edit, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest()["tracks"][0]["colorIndex"], -1);
    assert_eq!(
        session.document().manifest()["tracks"][0]["sends"],
        json!([0, 0, 0, 0])
    );
}

#[test]
fn rejected_runs_and_stale_results_leave_history_intact() {
    let host = host();
    let mut session = session();
    let before = session.stamp();
    let cancel = Cancellation::default();
    for script in [
        "nota.set_tempo({bpm: 140}); throw new Error('synthetic error');",
        "nota.set_tempo({bpm: 140}); try { nota.set_tempo({bpm: null}); } catch (_) {}",
        "on('not-a-nota-event', () => {}); nota.set_tempo({bpm: 140});",
        "tool({can: 'read', run() {try {nota.set_tempo({bpm: 140})} catch (_) {}}});",
        "nota.set_tempo({bpm: 140}); tool({can: 'read', run() {}});",
        "tool({run() {import('ndms-synthetic-missing'); return 42;}});",
        "nota.set_tempo({bpm: 140}); while (true) {}",
        "nota.set_tempo({bpm: 140}); (function again(){return again()})()",
        "nota.set_tempo({bpm: 140}); new ArrayBuffer(70 * 1024 * 1024)",
        "nota.set_tempo({bpm: 140}); try { new ArrayBuffer(70 * 1024 * 1024); } catch (_) {}",
    ] {
        host.approve(Fingerprint::of(script).unwrap());
        let run = host.prepare(&session, script, json!({})).unwrap();
        assert!(
            matches!(
                host.execute(run, &cancel),
                Err(ScriptError::Rejected(_) | ScriptError::Timeout)
            ),
            "{script}"
        );
        assert_eq!(session.stamp(), before);
        assert!(!session.is_dirty());
    }
    let script = "nota.set_tempo({bpm: 999});";
    host.approve(Fingerprint::of(script).unwrap());
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.stamp(), before);

    let script = "nota.set_tempo({bpm: 140});";
    let fingerprint = Fingerprint::of(script).unwrap();
    host.approve(fingerprint);
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    session
        .apply(before, &[Command::SetTempo { bpm: 150. }])
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.document().manifest()["transport"]["bpm"], 150.);
}

#[test]
fn cancelled_or_revoked_approval_cannot_commit() {
    let host = host();
    let mut session = session();
    let script = "nota.set_tempo({bpm: 140});";
    let fingerprint = Fingerprint::of(script).unwrap();
    host.approve(fingerprint);
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    host.revoke(fingerprint);
    host.approve(fingerprint);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert!(!session.is_dirty());
}

#[test]
fn parent_interrupts_live_worker_and_next_run_recovers() {
    let host = host();
    let session = session();
    let script = "while (true) { /a+/.test('synthetic'); }";
    host.approve(Fingerprint::of(script).unwrap());
    let run = host.prepare(&session, script, json!({})).unwrap();
    let started = Arc::new(Barrier::new(2));
    let cancel = Cancellation::default();
    let handle = thread::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        let started = started.clone();
        move || {
            started.wait();
            host.execute(run, &cancel)
        }
    });
    started.wait();
    thread::sleep(Duration::from_millis(10));
    cancel.cancel();
    assert!(matches!(
        handle.join().unwrap(),
        Err(ScriptError::Cancelled)
    ));
    let script = "tool({run() {return 42;}});";
    host.approve(Fingerprint::of(script).unwrap());
    assert!(
        host.execute(
            host.prepare(&session, script, json!({})).unwrap(),
            &Cancellation::default()
        )
        .is_ok()
    );
}

#[test]
fn worker_reports_stack_limit_for_recursive_tool() {
    let host = host();
    let session = session();
    let script = "tool({run() { return (function again() { return again(); })(); }});";
    host.approve(Fingerprint::of(script).unwrap());
    let run = host.prepare(&session, script, json!({})).unwrap();
    assert!(matches!(
        host.execute(run, &Cancellation::default()),
        Err(ScriptError::Rejected(reason)) if reason.contains("Maximum call stack size exceeded")
    ));
}

#[test]
fn worker_exposes_no_io_or_native_module_api() {
    let host = host();
    let mut session = session();
    let script = r#"
        tool({run() {
            const absent = [typeof require, typeof fetch, typeof process, typeof std,
                            typeof os, typeof load, typeof XMLHttpRequest, typeof WebSocket,
                            typeof Deno, typeof Bun];
            return absent.every(value => value === 'undefined');
        }});
    "#;
    host.approve(Fingerprint::of(script).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        true
    );
    let script = "import * as sandbox from 'ndms-synthetic-missing';";
    host.approve(Fingerprint::of(script).unwrap());
    assert!(matches!(
        host.execute(host.prepare(&session, script, json!({})).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
}

#[test]
fn midi_script_creates_appends_reads_moves_and_trims_in_one_undo_step() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let original_note = json!({
        "pitch":56,"start":0.25,"length":0.5,"velocity":0.75,"articulation":3,
        "mpe":{"bend":[0,0,0.5,1]},"futureNoteData":{"keep":true}
    });
    let mut linked_clip = json!({
        "startBeat":0,"lengthBeats":4,"clipSourceId":42, "name":"Pattern",
        "loop":{"start":0,"length":2,"offset":0},"notes":[original_note]
    });
    manifest["tracks"] = json!([
        {"type":1, "articulationMap":{"articulations":[{"id":3}]}, "midiClips":[linked_clip]},
        {"type":1, "articulationMap":{"articulations":[{"id":3}]}, "midiClips":[linked_clip]}
    ]);
    linked_clip["startBeat"] = json!(8);
    manifest["tracks"][1]["midiClips"][0] = linked_clip;
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let first_clip = session
        .clip_id(
            session.track_id(0).unwrap(),
            ndms_session::ClipKind::Midi,
            0,
        )
        .unwrap();
    let first_note = session.note_id(first_clip, 0);
    let source = r#"
        tool({ run() {
            const [track, linked] = nota.get_overview().tracks;
            const trackId = track.id;
            const original = track.clips[0];
            const clipIndex = nota.add_midi_clip({trackId, startBeat: 12, lengthBeats: 4});
            if (nota.get_clip_notes({trackId, clipIndex}).length !== 0) throw Error('new clip has notes');
            const note = {pitch: 71, start: 0.75, length: 0.25, velocity: 2};
            nota.add_notes({trackId, clipIndex, notes:[note]});
            nota.add_notes({trackId, clipIndex: original.index, notes:[{...note, articulation: 3}]});
            nota.move_clip({trackId, clipIndex, newStartBeat: 16});
            const moved = nota.get_overview().tracks[0].clips[clipIndex];
            nota.trim_clip({trackId, clipIndex, newStartBeat: 16.25, newLengthBeats: 3});
            nota.trim_clip({trackId, clipIndex:original.index, newStartBeat:0.125, newLengthBeats:4});
            return {
                clipIndex,
                original,
                moved,
                placed: nota.get_overview().tracks[0].clips[clipIndex],
                created: nota.get_clip_notes({trackId, clipIndex}),
                linked: nota.get_clip_notes({trackId:linked.id, clipIndex:0}),
                tools: nota.list().filter(tool => ['get_clip_notes', 'add_notes']
                    .includes(tool.name)).map(({name, safety}) => ({name, safety})),
            };
        } })
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        outcome.result,
        json!({
            "clipIndex": 1,
            "original": {"index":0,"startBeat":0,"lengthBeats":4,"isMidi":true,"name":"Pattern"},
            "moved": {"index":1,"startBeat":16,"lengthBeats":4,"isMidi":true,"name":""},
            "placed": {"index":1,"startBeat":16.25,"lengthBeats":3,"isMidi":true,"name":""},
            "created": [{"pitch":71,"start":0.5,"length":0.25,"velocity":1,"articulation":0}],
            "linked": [
                {"pitch":56,"start":0.25,"length":0.5,"velocity":0.75,"articulation":3},
                {"pitch":71,"start":0.75,"length":0.25,"velocity":1,"articulation":3}
            ],
            "tools": [{"name":"add_notes","safety":"change"},{"name":"get_clip_notes","safety":"read"}]
        })
    );
    let tracks = &session.document().manifest()["tracks"];
    for index in 0..2 {
        let clip = &tracks[index]["midiClips"][0];
        assert_eq!(clip["loop"]["length"], 2);
        assert_eq!(clip["notes"][0], original_note);
        assert_eq!(clip["notes"][1]["articulation"], 3);
    }
    assert_eq!(tracks[0]["midiClips"][0]["loop"]["offset"], 0.125);
    assert_eq!(tracks[1]["midiClips"][0]["loop"]["offset"], 0.);
    assert_eq!(tracks[0]["midiClips"][1]["startBeat"], 16.25);
    assert_eq!(tracks[0]["midiClips"][1]["notes"][0]["start"], 0.5);
    assert_eq!(tracks[0]["midiClips"][1]["notes"][0]["velocity"], 1.);
    assert_eq!(session.note_id(first_clip, 0), first_note);
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn midi_script_rejects_forbidden_and_invalid_appends_without_partial_edits() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type": 1}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let denied = r#"
        tool({can:'read', run() {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.add_midi_clip({trackId, startBeat:0, lengthBeats:4}); } catch {}
        }})
    "#;
    host.approve(Fingerprint::of(denied).unwrap());
    assert!(matches!(
        host.execute(host.prepare(&session, denied, json!({})).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
    for invalid in [
        "{pitch:128,start:0,length:1,velocity:1}",
        "{pitch:64,start:0,length:0,velocity:1}",
        "{pitch:64,start:0,length:1,velocity:1,articulation:3}",
    ] {
        let source = format!(
            r#"
            const trackId = nota.get_overview().tracks[0].id;
            const clipIndex = nota.add_midi_clip({{trackId, startBeat:0, lengthBeats:4}});
            nota.add_notes({{trackId, clipIndex, notes:[{invalid}]}});
        "#
        );
        host.approve(Fingerprint::of(&source).unwrap());
        let staged = host
            .execute(host.prepare(&session, &source, json!({})).unwrap(), &cancel)
            .unwrap();
        assert!(matches!(
            host.commit(&mut session, staged, &cancel),
            Err(ScriptError::Session(_))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn midi_script_read_snapshot_refuses_oversized_clips_without_truncating_notes() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let note = json!({"pitch":52,"start":0.5,"length":0.25,"velocity":0.5});
    let oversized = vec![note.clone(); 4097];
    manifest["tracks"] = json!([{"type":1, "midiClips":[
        {"startBeat":0,"lengthBeats":4,"notes":[note]},
        {"startBeat":8,"lengthBeats":4,"notes":oversized}
    ]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let stamp = session.stamp();
    let source = r#"
        tool({can:'read', run() {
            const {id: trackId, clips} = nota.get_overview().tracks[0];
            const first = nota.get_clip_notes({trackId, clipIndex:clips[0].index});
            let bounded = false;
            try { nota.get_clip_notes({trackId, clipIndex:clips[1].index}); }
            catch (error) { bounded = error instanceof RangeError; }
            return {first, bounded};
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "first": [{"pitch":52,"start":0.5,"length":0.25,"velocity":0.5,"articulation":0}],
            "bounded": true
        })
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn script_controller_curves_follow_staged_edits_and_undo_without_touching_their_peers() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let other_channel = json!({"ctl":64,"channel":2,"beats":[0],"values":[1]});
    let untouched_curve = json!({
        "ctl":3,"beats":[0],"values":[0.25],"curves":[0.5],"retained":true
    });
    let source_clip = json!({
        "startBeat":0,"lengthBeats":4,"clipSourceId":7,
        "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.75}],
        "controllers":[{"ctl":64,"beats":[0,1],"values":[1,0]},other_channel,untouched_curve]
    });
    let mut linked = source_clip.clone();
    linked["startBeat"] = json!(8);
    manifest["tracks"] = json!([
        {"type":1,"midiClips":[source_clip]},
        {"type":1,"midiClips":[linked]},
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();

    let source = r#"
        tool({run() {
            const [track, peer] = nota.get_overview().tracks;
            const clip = {trackId:track.id, clipIndex:0};
            const before = nota.get_clip_controllers(clip);
            const updated = nota.set_clip_controller({...clip, ctl:' SuStAiN Pedal ',
                points:[{beat:4,value:2},{beat:0,value:0.5}]});
            const replaced = nota.get_clip_controllers(clip);
            nota.set_clip_controller({...clip, ctl:'cc_64', points:[]});
            nota.set_clip_controller({...clip, ctl:'cc74', points:[
                {beat:6,value:0.5},{beat:-90,value:-1},{beat:1,value:0.25},
                {beat:1.0000000001,value:0.75},
            ]});
            const index = nota.add_midi_clip({trackId:track.id, startBeat:16,lengthBeats:2});
            const created = {...clip, clipIndex:index};
            nota.set_clip_controller({...created,ctl:'Pitch Bend',
                points:[{beat:0,value:-2},{beat:2,value:0.25}]});
            nota.trim_clip({...created,newStartBeat:16.25,newLengthBeats:1.75});
            return {
                voidReturn: updated === undefined,
                before,
                replaced,
                after: nota.get_clip_controllers(clip),
                created: nota.get_clip_controllers(created),
                peer: nota.get_clip_controllers({...clip,trackId:peer.id}),
                missing: [50,-1].map(clipIndex => nota.get_clip_controllers({...clip,clipIndex})),
                tools: nota.list().filter(tool => tool.name.includes('controller')).map(({name, safety}) => ({name, safety})),
            };
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    let cc3 = json!({"ctl":3,"name":"CC 3","points":[{"beat":0,"value":0.25}]});
    let original = json!([cc3, {"ctl":64,"name":"Sustain","points":[
        {"beat":0,"value":1},{"beat":1,"value":0}
    ]}]);
    assert_eq!(
        outcome.result,
        json!({
            "voidReturn":true,
            "before":original,
            "replaced":[cc3,{"ctl":64,"name":"Sustain","points":[
                {"beat":0,"value":0.5},{"beat":4,"value":1}
            ]}],
            "after":[cc3,{"ctl":74,"name":"Brightness","points":[
                {"beat":-64,"value":0},{"beat":1.0000000001,"value":0.75},{"beat":6,"value":0.5}
            ]}],
            "created":[{"ctl":128,"name":"Pitch wheel","points":[
                {"beat":-0.25,"value":-1},{"beat":1.75,"value":0.25}
            ]}],
            "peer":original,
            "missing":[[],[]],
            "tools":[{"name":"set_clip_controller","safety":"change"},{"name":"get_clip_controllers","safety":"read"}]
        })
    );

    let tracks = &session.document().manifest()["tracks"];
    let mut edited = before["tracks"][0]["midiClips"][0].clone();
    edited["controllers"] = json!([
        other_channel, untouched_curve,
        {"ctl":74,"beats":[-64.0,1.0000000001,6.0],"values":[0.0,0.75,0.5]}
    ]);
    assert_eq!(tracks[0]["midiClips"][0], edited);
    assert_eq!(tracks[1], before["tracks"][1]);
    assert_eq!(
        tracks[0]["midiClips"][1]["controllers"],
        json!([
            {"ctl":128,"beats":[-0.25,1.75],"values":[-1.0,0.25]}
        ])
    );

    let read = r#"
        tool({can:'read', run() {
            const trackId = nota.get_overview().tracks[0].id;
            return [0,1].map(clipIndex => nota.get_clip_controllers({trackId,clipIndex}));
        }})
    "#;
    host.approve(Fingerprint::of(read).unwrap());
    let staged = host
        .execute(host.prepare(&session, read, json!({})).unwrap(), &cancel)
        .unwrap();
    let read = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        read.result,
        json!([outcome.result["after"], outcome.result["created"]])
    );
    session.undo(read.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn script_controller_validation_rolls_back_the_whole_batch() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":2}]},
        {"type":0,"audioClips":[{"startBeat":0,"warpBeats":2}]},
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for args in [
        "{ctl:'CC 6',points:[]}",
        "{ctl:'1290',points:[]}",
        "{ctl:64,points:[]}",
        "{ctl:'sustain'}",
        "{ctl:'sustain',points:[{beat:NaN,value:1}]}",
        "{ctl:'sustain',points:(()=>{ const p=[]; p.push(p); return p; })()}",
        "{ctl:'sustain',points:[{beat:0,value:1,curve:0.5}]}",
        "{ctl:'sustain',points:Array.from({length:4097},(_,beat)=>({beat,value:1}))}",
        "{ctl:'sustain',points:[],clipIndex:9}",
        "{ctl:'sustain',points:[],trackId:tracks[1].id}",
    ] {
        let source = format!(
            r#"
            tool({{run() {{
                const tracks = nota.get_overview().tracks;
                const trackId = tracks[0].id;
                nota.set_clip_controller({{trackId,clipIndex:0,ctl:'mod',points:[{{beat:0,value:1}}]}});
                try {{ nota.set_clip_controller({{trackId,clipIndex:0,...{args}}}); }} catch {{}}
            }}}})
        "#
        );
        host.approve(Fingerprint::of(&source).unwrap());
        assert!(
            matches!(
                host.execute(host.prepare(&session, &source, json!({})).unwrap(), &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{args}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
    let source = r#"
        const trackId = nota.get_overview().tracks[0].id;
        nota.rename_track({trackId,name:'would change'});
        nota.set_clip_controller({trackId,clipIndex:0,ctl:'mod',points:[{beat:100000001,value:1}]});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let denied = r#"
        tool({can:'read',run() {
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.set_clip_controller({trackId,clipIndex:0,ctl:'mod',points:[]}); } catch {}
        }})
    "#;
    host.approve(Fingerprint::of(denied).unwrap());
    assert!(matches!(
        host.execute(host.prepare(&session, denied, json!({})).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
}

#[test]
fn script_controller_snapshot_rejects_an_oversized_clip_without_returning_a_partial_curve() {
    let host = host();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":[{"startBeat":0,"lengthBeats":4,
        "controllers":[{"ctl":1,"beats":(0..4097).collect::<Vec<_>>(),"values":vec![0.5;4097]}]
    }]}]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let read = r#"
        tool({can:'read',run() {
            const trackId = nota.get_overview().tracks[0].id;
            return nota.get_clip_controllers({trackId,clipIndex:0});
        }})
    "#;
    host.approve(Fingerprint::of(read).unwrap());
    let cancel = Cancellation::default();
    let run = host.prepare(&session, read, json!({})).unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(reason)) if reason.contains("script snapshot limit")
    ));
}

#[test]
fn track_creation_and_mixer_reads_follow_script_order_in_one_undo() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can: "change", run() {
            const before = nota.get_overview();
            const audio = nota.add_audio_track();
            if (nota.get_overview().tracks.find(t => t.id === audio).name !== "") throw Error("expected an unnamed track");
            const room = nota.add_return_track(null);
            const group = nota.add_group_track({});
            nota.rename_track({trackId: room, name: "Room"});
            nota.set_track_color({trackId: audio, colorIndex: 3});
            nota.set_track_pan({trackId: audio, pan: -0.25});
            nota.set_track_volume({trackId: audio, volume: 0.5});
            nota.set_track_mute({trackId: audio, mute: true});
            nota.set_track_solo({trackId: audio, solo: true});
            nota.set_track_mute({trackId: audio, mute: false});
            const solo = nota.get_overview().tracks.find(t => t.id === audio);
            nota.set_track_solo({trackId: audio, solo: false});
            nota.set_send({trackId: audio, returnBus: 0, level: 0.75});
            nota.set_tempo({bpm: 130});
            nota.set_tempo({bpm: nota.get_transport().bpm + 5});
            nota.set_loop({enabled: true, startBeat: -1, endBeat: 8});
            nota.add_return_track();
            nota.add_return_track();
            nota.add_return_track();
            const full = nota.add_return_track();
            const now = nota.get_overview();
            const [a, r, g] = now.tracks.slice(1);
            return {
                ids: [audio, room, group],
                trackIds: now.tracks.slice(1, 4).map(t => t.id),
                trackCountBefore: before.tracks.length,
                trackCountAfter: now.tracks.length,
                types: [a.type, r.type, g.type],
                audio: {muted:a.muted, soloed:a.soloed, pan:a.pan, volume:a.volume,
                        colorIndex:a.colorIndex, clips:a.clips},
                duringSolo: [solo.muted, solo.soloed],
                returns: nota.list_returns().map(t => [t.name, t.bus]),
                send: nota.get_send({trackId: audio, bus: 0}),
                transport: nota.get_transport(),
                overviewBpm: now.bpm,
                full,
                creation: nota.list().filter(t => /^add_(audio|group|return)_track$/.test(t.name)).map(({name, safety}) => ({name, safety})),
            };
        }});
    "#;
    let fingerprint = Fingerprint::of(source).unwrap();
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(fingerprint);
    let cancel = Cancellation::default();
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    let ids = json!([
        session.track_id(1).unwrap(),
        session.track_id(2).unwrap(),
        session.track_id(3).unwrap()
    ]);
    assert_eq!(
        outcome.result,
        json!({
            "ids": ids, "trackIds": ids, "trackCountBefore": 1, "trackCountAfter": 7,
            "types": ["audio", "return", "group"],
            "audio": {"muted": true, "soloed": false, "pan": -0.25, "volume": 0.5,
                      "colorIndex": 3, "clips": []},
            "duringSolo": [false, true],
            // A new track has no name of its own (TrackTools.cs:19).
            "returns": [["Room", 0], ["", 1], ["", 2], ["", 3]],
            "send": 0.75,
            "transport": {
                "bpm": 135, "playing": false, "positionBeats": 0,
                "loopEnabled": true, "loopStart": 0, "loopEnd": 8, "loopRecordReplace": false
            },
            "overviewBpm": 135,
            "full": 0,
            "creation": [
                {"name": "add_audio_track", "safety": "change"},
                {"name": "add_return_track", "safety": "change"},
                {"name": "add_group_track", "safety": "change"},
            ]
        })
    );
    let manifest = session.document().manifest();
    assert_eq!(manifest["tracks"][1]["name"], "");
    assert_eq!(manifest["tracks"][1]["mute"], true);
    assert_eq!(manifest["tracks"][1]["solo"], false);
    assert_eq!(manifest["tracks"][1]["pan"], -0.25);
    assert_eq!(manifest["tracks"][1]["volume"], 0.5);
    assert_eq!(manifest["tracks"][1]["colorIndex"], 3);
    assert_eq!(manifest["tracks"][1]["sends"][0], 0.75);
    assert_eq!(manifest["tracks"][2]["name"], "Room");
    assert_eq!(manifest["transport"]["bpm"], 135.0);
    assert_eq!(manifest["transport"]["loopOn"], true);
    assert_eq!(manifest["transport"]["loopEnd"], 8.0);
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn failed_or_cancelled_track_creation_preserves_project_and_redo() {
    let host = host();
    let mut session = session();
    let stamp = session.undo(session.stamp()).unwrap();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    for source in [
        "nota.add_audio_track(); throw new Error('synthetic');",
        "nota.add_group_track(); nota.add_audio_track({trackId: 1});",
        "tool({can:'read', run() { try { nota.add_group_track(); } catch (_) {} }});",
    ] {
        host.approve(Fingerprint::of(source).unwrap());
        let run = host.prepare(&session, source, json!({})).unwrap();
        assert!(matches!(
            host.execute(run, &cancel),
            Err(ScriptError::Rejected(_))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }

    let source = "nota.add_audio_track(); nota.set_loop({enabled:true,startBeat:5,endBeat:4});";
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));

    let source = "nota.add_audio_track();";
    let fingerprint = Fingerprint::of(source).unwrap();
    host.approve(fingerprint);
    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.revoke(fingerprint);
    host.approve(fingerprint);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));

    let run = host.prepare(&session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    assert!(session.can_redo());
}

#[test]
fn script_transport_reads_dispatch_state_and_staged_changes() {
    use ndms_scripts::ScriptTransport;

    let host = host();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"] = json!({"bpm":120, "loopOn":true, "loopStart":4, "loopEnd":16});
    manifest["master"]["automation"] = json!([{
        "target": 6, "points": [{"beat":0,"value":100},{"beat":8,"value":144}]
    }]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = r#"
        tool({can: "change", run({edit}) {
            const {tracks, ...before} = nota.get_overview();
            const transport = nota.get_transport();
            if (!edit) return {before, transport};
            nota.set_tempo({bpm: 151});
            nota.set_loop({enabled: false, startBeat: 3, endBeat: 7});
            const {tracks: afterTracks, ...after} = nota.get_overview();
            return {before, transport, after, stagedTransport: nota.get_transport()};
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = |session: &mut ProjectSession, transport, edit| {
        let run = host
            .prepare(session, source, json!({"edit": edit}))
            .unwrap()
            .with_transport(session, transport)
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        host.commit(session, staged, &cancel).unwrap().result
    };
    let live = ScriptTransport {
        playing: true,
        position_beats: 8.0,
        loop_record_replace: true,
        ..Default::default()
    };
    let result = run(&mut session, live, true);
    assert_eq!(
        result,
        json!({
            "before": {
                "bpm":144, "playing":true, "positionBeats":8,
                "masterTrackId":0, "tempoAutomated":true
            },
            "transport": {
                "bpm":144, "playing":true, "positionBeats":8,
                "loopEnabled":true, "loopStart":4, "loopEnd":16, "loopRecordReplace":true
            },
            "after": {
                "bpm":151, "playing":true, "positionBeats":8,
                "masterTrackId":0, "tempoAutomated":false
            },
            "stagedTransport": {
                "bpm":151, "playing":true, "positionBeats":8,
                "loopEnabled":false, "loopStart":3, "loopEnd":7, "loopRecordReplace":true
            }
        })
    );

    let committed = run(&mut session, live, false);
    assert_eq!(committed["before"], result["after"]);
    assert_eq!(committed["transport"], result["stagedTransport"]);
    assert_eq!(
        session
            .reenable_automation(session.stamp(), None, None)
            .unwrap(),
        1
    );
    let following = run(&mut session, live, false);
    assert_eq!(following["before"]["bpm"], 144);
    assert_eq!(following["before"]["tempoAutomated"], true);

    session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 129.0 }])
        .unwrap();
    let stopped = ScriptTransport {
        position_beats: 2.5,
        ..Default::default()
    };
    let result = run(&mut session, stopped, false);
    assert_eq!(
        result["before"],
        json!({
            "bpm":129, "playing":false, "positionBeats":2.5,
            "masterTrackId":0, "tempoAutomated":false
        })
    );
    assert_eq!(result["transport"]["bpm"], 129.0);
    assert_eq!(result["transport"]["loopRecordReplace"], false);
}

#[test]
fn f2310_editor_diagnostics_are_inert_and_keep_logs_but_never_staged_edits() {
    let host = host();
    let session = session();
    let before = session.stamp();
    let cancel = Cancellation::default();
    let source = "log('before');\r\nnota.set_tempo({bpm:153});\r\nthrow Error('stopped');";
    let checked = host
        .check_javascript_with_source_diagnostics(source.into(), &cancel)
        .unwrap();
    assert_eq!(checked.into_source(), source);
    let invalid = "// syntax\r\nconst = 1;";
    let Err(ScriptError::Source(syntax)) =
        host.check_javascript_with_source_diagnostics(invalid.into(), &cancel)
    else {
        panic!("expected location")
    };
    assert_eq!(syntax.line.get(), 2);
    assert!(syntax.log.is_empty());
    assert!(matches!(
        host.check_javascript(invalid.into(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(Fingerprint::of(source).unwrap());
    let prepare = || host.prepare(&session, source, json!({})).unwrap();
    let Err(ScriptError::Source(error)) = host.execute_with_source_diagnostics(prepare(), &cancel)
    else {
        panic!("expected runtime diagnostic")
    };
    assert_eq!(error.line.get(), 3);
    assert_eq!(error.log, ["before"]);
    assert_eq!(error.message, "stopped");
    assert!(
        matches!(host.execute(prepare(),&cancel),Err(ScriptError::Rejected(message)) if message=="stopped")
    );
    assert_eq!(session.stamp(), before);
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 120.);
}
