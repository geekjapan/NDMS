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
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ndms_scripts::ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

fn project(sections: Value, tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sections"] = sections;
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn section_tools_edit_and_read_in_order_and_undo_the_batch() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:"change", run() {
            const trackId = nota.add_instrument_track({kind:6});
            nota.add_midi_clip({trackId,startBeat:1,lengthBeats:2});
            nota.add_midi_clip({trackId,startBeat:5,lengthBeats:2});
            nota.add_session_midi_clip({trackId,scene:0,lengthBeats:2});
            if (nota.list_sections().length) throw Error("expected no initial sections");
            const set = nota.set_sections({sections:[
                {startBeat:8,lengthBeats:4,name:"Bridge"},
                {startBeat:12,lengthBeats:0,name:"Ignored"},
                {startBeat:0,lengthBeats:4,name:"ignored",automatic:true},
                {startBeat:4,lengthBeats:4,name:" Verse "}
            ]});
            const moved = nota.move_section({index:0,toBoundary:3});
            const copied = nota.duplicate_section_with_content({index:0});
            let staleReadsDenied = 0;
            for (const read of [
                () => nota.get_overview().tracks[0].clips,
                () => nota.get_clip_notes({trackId,clipIndex:0}),
                () => nota.get_clip_controllers({trackId,clipIndex:0})
            ]) {
                try { read(); }
                catch (error) {
                    if (String(error.message).includes("Arrangement clip")) staleReadsDenied++;
                }
            }
            return {set,moved,copied,current:nota.list_sections({}),staleReadsDenied,
                slotNotes:nota.get_session_notes({trackId,scene:0})};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let section = |start, name, automatic| json!({"startBeat":start,"lengthBeats":4,"name":name,"automatic":automatic});
    let set = json!([
        section(0, "Section 1", true),
        section(4, " Verse ", false),
        section(8, "Bridge", false),
    ]);
    let moved = json!([
        section(0, " Verse ", false),
        section(4, "Bridge", false),
        section(8, "Section 3", true),
    ]);
    let copied = json!([
        section(0, " Verse ", false),
        section(4, " Verse ", false),
        section(8, "Bridge", false),
        section(12, "Section 4", true),
    ]);
    assert_eq!(
        result.result,
        json!({"set":set,"moved":moved,"copied":copied,"current":copied,
            "staleReadsDenied":3,"slotNotes":[]})
    );
    let track = &session.document().manifest()["tracks"][0];
    let mut beats: Vec<_> = track["midiClips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|clip| clip["startBeat"].as_f64().unwrap())
        .collect();
    beats.sort_by(f64::total_cmp);
    assert_eq!(beats, [1., 5., 13.]);
    assert_eq!(track["sessionSlots"][0]["scene"], 0);

    let read = r#"
        tool({can:"read", run() {
            const schema = nota.describe("set_sections");
            return {sections:nota.list_sections(),
                input:schema.properties.sections.items.required,
                clips:nota.get_overview().tracks[0].clips.length};
        }})
    "#;
    let staged = stage(&host, &session, read, &cancel).unwrap();
    let read = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        read.result,
        json!({"sections":copied,"input":["startBeat","lengthBeats","name"],"clips":3})
    );
    assert_eq!(read.stamp, result.stamp);
    session.undo(read.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn list_and_set_round_trip_preserves_legacy_names_metadata_and_redo() {
    let mut session = project(
        json!([
            {"start":0,"length":4,"name":"  Intro  ","futureField":true},
            {"start":4,"length":4,"name":""}
        ]),
        json!([]),
    );
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 133. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({run() {
            return nota.set_sections({sections:nota.list_sections()});
        }})
    "#;
    let stamp = session.stamp();
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result[0]["name"], "  Intro  ");
    assert_eq!(result.result[1]["name"], "Section 2");
    assert_eq!(result.result[1]["automatic"], true);
    assert_eq!(result.stamp, stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
}

#[test]
fn invalid_sections_and_edits_after_remap_reject_the_run_and_keep_redo() {
    let mut session = project(
        json!([
            {"start":0,"length":4,"name":"A"},
            {"start":4,"length":4,"name":"B"}
        ]),
        json!([]),
    );
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 133. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    for edit in [
        "nota.set_sections({sections:[{startBeat:-1,lengthBeats:2,name:'bad'}]})",
        "nota.set_sections({sections:[{startBeat:1,lengthBeats:2,name:'bad',extra:1}]})",
        "nota.set_sections({sections:Array(257).fill({startBeat:0,lengthBeats:1,name:''})})",
        "nota.move_section({index:0,toBoundary:1})",
        "nota.move_section({index:0,toBoundary:3})",
        "nota.duplicate_section_with_content({index:2})",
        "nota.set_sections({sections:[{startBeat:0,lengthBeats:4,name:''},{startBeat:3,lengthBeats:4,name:''}]}); nota.move_section({index:0,toBoundary:2})",
        "nota.move_section({index:0,toBoundary:2}); nota.add_midi_clip({trackId,startBeat:0,lengthBeats:4})",
    ] {
        let source = format!(
            "tool({{can:'change',run() {{const trackId=nota.add_instrument_track({{kind:6}}); try {{ {edit}; }} catch (e) {{}} }}}})"
        );
        let result = stage(&host, &session, &source, &cancel)
            .and_then(|staged| host.commit(&mut session, staged, &cancel));
        assert!(result.is_err(), "{edit}");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }
}

#[test]
fn owner_content_validation_rejects_the_batch_without_losing_redo() {
    let mut session = project(
        json!([{"start":0,"length":4,"name":"A"}]),
        json!([{
            "type":0,
            "automation":[{"target":0,"points":[{"beat":2,"value":0.2},{"beat":1,"value":0.1}]}]
        }]),
    );
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 133. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"
        tool({run() {
            nota.set_project_key({key:"F# minor"});
            return nota.duplicate_section_with_content({index:0});
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap_err();
    assert!(
        result
            .to_string()
            .contains("automation points are out of order")
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
}

#[test]
fn deleting_section_content_requires_confirmation_and_undoes_cleanly() {
    let mut session = project(
        json!([
            {"start":0,"length":4,"name":"Intro"},
            {"start":4,"length":4,"name":""}
        ]),
        json!([{"type":1,"midiClips":[
            {"startBeat":1,"lengthBeats":2,"name":"Intro clip","notes":[]},
            {"startBeat":5,"lengthBeats":2,"name":"Remaining clip","notes":[]}
        ]}]),
    );
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let host = host();
    let cancel = Cancellation::default();
    let read = r#"
        tool({can:"read",run() {
            return nota.list().find(tool => tool.name === "delete_section_with_content").safety;
        }})
    "#;
    let staged = stage(&host, &session, read, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        "destroy"
    );
    let change = r#"
        tool({can:"change",run() {
            try { nota.delete_section_with_content({index:0}); } catch (e) {}
        }})
    "#;
    assert!(stage(&host, &session, change, &cancel).is_err());

    let destroy = r#"
        tool({can:"destroy",run() {
            const removed = nota.delete_section_with_content({index:0});
            return {removed, current:nota.list_sections()};
        }})
    "#;
    for edit in [
        "nota.clear_notes({trackId,clipIndex:0})",
        "nota.set_clip_notes({trackId,clipIndex:0,notes:[]})",
    ] {
        let script = format!(
            "tool({{can:'destroy',run(){{const trackId=nota.get_overview().tracks[0].id; nota.delete_section_with_content({{index:0}}); try {{ {edit}; }} catch (e) {{}} }} }})"
        );
        assert!(stage(&host, &session, &script, &cancel).is_err(), "{edit}");
    }
    let staged = stage(&host, &session, destroy, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        ["delete_section_with_content"]
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let staged = stage(&host, &session, destroy, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let remaining = json!([{"startBeat":0,"lengthBeats":4,"name":"Section 1","automatic":true}]);
    assert_eq!(
        result.result,
        json!({"removed":remaining,"current":remaining})
    );
    let clips = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["name"], "Remaining clip");
    assert_eq!(clips[0]["startBeat"].as_f64(), Some(1.));
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}
