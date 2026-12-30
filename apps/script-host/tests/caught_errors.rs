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
use ndms_scripts::{Cancellation, Fingerprint, RunResult, ScriptError, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"Keys","instrument":{"kind":6},
         "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[]}]},
        {"type":0,"name":"Voice"}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn run(session: &mut ProjectSession, body: &str) -> Result<RunResult, ScriptError> {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let source = format!(
        "tool({{can:'change',run(){{
            const [keys,voice] = nota.get_overview().tracks.map(track => track.id);
            const attempt = f => {{ try {{ return ['done',f()]; }} catch (e) {{ return [e.name,e.tool]; }} }};
            {body}
        }}}})"
    );
    host.approve(Fingerprint::of(&source).unwrap());
    let cancel = Cancellation::default();
    let staged = host.execute(host.prepare(session, &source, json!({}))?, &cancel)?;
    host.commit(session, staged, &cancel)
}

fn names(session: &ProjectSession) -> Vec<Value> {
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    tracks.iter().map(|track| track["name"].clone()).collect()
}

// Nota's CatalogBridge.cs 176-186 and 205: a refused operation throws a NotaError. The script may
// catch it and go on, and the run stays one undo step.
#[test]
fn f2315_a_script_goes_on_after_a_refused_edit() {
    let mut session = session();
    let before = session.document().manifest().clone();
    let output = run(
        &mut session,
        r#"
        nota.set_tempo({bpm:133});
        const refused = [
            attempt(() => nota.set_tempo({bpm:"fast"})),
            attempt(() => nota.rename_track({trackId:4000000,name:"Nobody"})),
            attempt(() => nota.add_notes({trackId:keys,clipIndex:9,notes:[]})),
            attempt(() => nota.group_tracks({trackIds:[keys,4000000]})),
            attempt(() => nota.move_track({trackId:4000000,index:0})),
            attempt(() => nota.no_such_tool())
        ];
        const added = nota.add_instrument_track({kind:6});
        nota.rename_track({trackId:added,name:"Bass"});
        nota.rename_track({trackId:voice,name:"Lead"});
        return [refused, nota.get_transport().bpm, nota.get_overview().tracks.map(t => t.name)];
    "#,
    )
    .unwrap();
    assert_eq!(
        output.result,
        json!([
            [
                ["NotaError", "set_tempo"],
                ["NotaError", "rename_track"],
                ["NotaError", "add_notes"],
                ["NotaError", "group_tracks"],
                ["NotaError", "move_track"],
                ["TypeError", null]
            ],
            133,
            ["Keys", "Lead", "Bass"]
        ])
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 133.);
    assert_eq!(names(&session), ["Keys", "Lead", "Bass"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn f2315_refused_edits_do_not_change_the_ids_of_later_tracks() {
    let mut session = session();
    let output = run(
        &mut session,
        r#"
        const first = nota.add_instrument_track({kind:6});
        const refused = [1,2,3].map(() => attempt(() => nota.group_tracks({trackIds:[first,4000000]}))[0]);
        const second = nota.add_audio_track();
        nota.rename_track({trackId:first,name:"First"});
        nota.rename_track({trackId:second,name:"Second"});
        return refused;
    "#,
    )
    .unwrap();
    assert_eq!(
        output.result,
        json!(["NotaError", "NotaError", "NotaError"])
    );
    assert_eq!(names(&session), ["Keys", "Voice", "First", "Second"]);
}

#[test]
fn f2315_a_refused_edit_that_is_not_caught_ends_the_run_without_edits() {
    let mut session = session();
    let before = session.stamp();
    for body in [
        "nota.set_tempo({bpm:133}); nota.rename_track({trackId:4000000,name:'Nobody'});",
        "nota.set_tempo({bpm:133}); attempt(() => nota.no_such_tool()); throw new Error('Stop here');",
    ] {
        assert!(run(&mut session, body).is_err(), "{body}");
        assert_eq!(session.stamp(), before);
    }
}

// Nota's ScriptLimits.cs 10-22 limits time, statements, memory and depth. It counts no edits,
// argument bytes, automation points or log lines.
#[test]
fn f2315_a_run_can_make_a_thousand_edits() {
    let mut session = session();
    run(
        &mut session,
        "for (let i = 0; i < 1000; i++) nota.set_tempo({bpm:60 + i / 10});",
    )
    .unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 159.9);
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn f2315_long_arguments_and_automation_curves_are_accepted() {
    let mut session = session();
    let name = "長い名前".repeat(60);
    run(
        &mut session,
        &format!(
            r#"
            nota.rename_track({{trackId:voice,name:"{name}"}});
            const laneIndex = nota.add_automation_lane({{trackId:voice,target:"pan"}});
            const points = Array.from({{length:1000}},(_,i) => ({{beat:i/4,value:0.5,curve:0}}));
            nota.set_automation_points({{trackId:voice,laneIndex,points}});
        "#
        ),
    )
    .unwrap();
    let voice = &session.document().manifest()["tracks"][1];
    assert_eq!(voice["name"], name);
    let points = voice["automation"][0]["points"].as_array().unwrap();
    assert_eq!(points.len(), 1000);
}

#[test]
fn f2315_a_long_log_does_not_fail_the_run() {
    let mut session = session();
    let output = run(
        &mut session,
        "for (let i = 0; i < 20000; i++) log('line ' + i); nota.set_tempo({bpm:133});",
    )
    .unwrap();
    assert_eq!(output.log[1000], "line 1000");
    assert_eq!(
        output.log.last().unwrap(),
        "The log is full. Later lines are not shown."
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 133.);
}
