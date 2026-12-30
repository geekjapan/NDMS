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
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::ProjectSession;
use serde_json::json;

fn fixture() -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1, "instrument":{"kind":6},
        "midiClips":[{"startBeat":0,"lengthBeats":1024,"notes":[]}],
        "sessionSlots":[{"scene":0,"lengthBeats":1024,"notes":[]}]
    }]);
    (
        host,
        ProjectSession::new(document.with_manifest(manifest).unwrap()),
    )
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    cancel: &Cancellation,
    can: &str,
    body: &str,
) -> Result<StagedRun, ScriptError> {
    let source = format!(
        r#"
        tool({{can:'{can}',run(){{
            const trackId = nota.get_overview().tracks[0].id;
            const clip = {{trackId,clipIndex:0}}, slot = {{trackId,scene:0}};
            const notes = n => Array.from({{length:n}}, (_,i) =>
                ({{pitch:60,start:i/8,length:0.125,velocity:0.5}}));
            {body}
        }}}})
    "#
    );
    host.approve(Fingerprint::of(&source).unwrap());
    host.execute(host.prepare(session, &source, json!({}))?, cancel)
}

#[test]
fn append_sixteen_notes_in_one_call() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const args = {...clip,notes:notes(16)};
        nota.add_notes(args);
        return [JSON.stringify(args).length, nota.get_clip_notes(clip).length];
    "#,
    )
    .unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert!(output.result[0].as_u64().unwrap() > 512);
    assert_eq!(output.result[1], 16);
    let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["notes"][15]["start"], 1.875);
}

#[test]
fn clip_and_slot_replacements_read_back_in_the_same_and_next_worker() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let read = r#"
        const a = nota.get_clip_notes(clip), b = nota.get_session_notes(slot);
        return [a.length, a[2047].start, b.length, b[1023].start, b[0].start, b[0].velocity];
    "#;
    let body = format!(
        r#"
        nota.set_clip_notes({{...clip,notes:notes(2048)}});
        const copy = nota.get_clip_notes(clip).slice(0,1024);
        copy[0].velocity = 1;
        nota.set_session_notes({{...slot,notes:copy}});
        {read}
    "#
    );
    let run = stage(&host, &session, &cancel, "destroy", &body).unwrap();
    assert_eq!(
        run.destructive_operations(),
        ["set_clip_notes", "set_session_notes"]
    );
    assert_eq!(session.document().manifest(), &before);
    let output = host
        .commit_with_destroy_confirmation(&mut session, run, &cancel)
        .unwrap();
    assert_eq!(output.result, json!([2048, 255.875, 1024, 127.875, 0, 1]));
    let after = session.document().manifest().clone();
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let run = stage(&host, &session, &cancel, "read", read).unwrap();
    assert_eq!(
        host.commit(&mut session, run, &cancel).unwrap().result,
        output.result
    );
}

#[test]
fn controller_curve_survives_the_next_snapshot() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let read = r#"
        const curve = nota.get_clip_controllers(clip)[0];
        return [curve.ctl,curve.points.length,curve.points[4095]];
    "#;
    let body = format!(
        r#"
        const points = Array.from({{length:4096}},(_,i)=>({{beat:i/8,value:i%2}}));
        nota.set_clip_controller({{...clip,ctl:'mod',points}});
        {read}
    "#
    );
    let run = stage(&host, &session, &cancel, "change", &body).unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result, json!([1,4096,{"beat":511.875,"value":1}]));
    let run = stage(&host, &session, &cancel, "read", read).unwrap();
    assert_eq!(
        host.commit(&mut session, run, &cancel).unwrap().result,
        output.result
    );
}

#[test]
fn full_automation_lane_keeps_curve_and_sort_order() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const laneIndex = nota.add_automation_lane({trackId,target:'pan'});
        const points = Array.from({length:256},(_,i)=>({beat:255-i,value:0.5,curve:0.25}));
        nota.set_automation_points({trackId,laneIndex,points});
        return nota.get_automation_points({trackId,laneIndex});
    "#,
    )
    .unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result.as_array().unwrap().len(), 256);
    assert_eq!(
        output.result[255],
        json!({"beat":255,"value":0.5,"curve":0.25})
    );
    let lane = &session.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["points"][255]["beat"], 255.);
}

#[test]
fn sections_keep_multibyte_names() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let run = stage(&host, &session, &cancel, "change", r#"
        const sections = Array.from({length:256},(_,i)=>({startBeat:i,lengthBeats:1,name:'区間'+i}));
        nota.set_sections({sections});
        return nota.list_sections()[255].name;
    "#).unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result, "区間255");
    assert_eq!(
        session.document().manifest()["sections"][255]["name"],
        "区間255"
    );
}

#[test]
fn raw_device_parameter_batch_matches_readback() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const device = {track:trackId,chain:'instrument'};
        const raw = Array.from({length:24},(_,index)=>({index,value:0.5}));
        nota.set_device_params({device,raw});
        return nota.get_device_state({device,raw:true}).parameters.slice(0,24).map(p=>p.value);
    "#,
    )
    .unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result, json!(vec![0.5; 24]));
}

#[test]
fn script_catalog_limits_allow_a_full_clip_but_keep_lane_and_selection_limits() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const max = (name, key) => nota.describe(name).properties[key].maxItems;
        const count = max('add_notes','notes');
        nota.add_notes({...clip, notes:notes(count)});
        return [count,nota.get_clip_notes(clip).length,max('set_clip_notes','notes'),
            max('set_session_notes','notes'),max('set_clip_controller','points'),
            max('set_automation_points','points'),max('set_sections','sections'),
            max('set_device_params','raw'),max('consolidate_clips','trackIds')];
    "#,
    )
    .unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!([4096, 4096, 4096, 4096, 4096, 4096, 1024, 1024, 1024])
    );
}

#[test]
fn consolidate_accepts_a_full_track_selection() {
    let (host, mut session) = fixture();
    let mut manifest = session.document().manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["midiClips"][0]["lengthBeats"] = json!(1);
    tracks.resize(256, json!({"type":1,"midiClips":[]}));
    session.replace(session.document().with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const trackIds = nota.get_overview().tracks.map(t => t.id);
        const args = {trackIds,startBeat:0,endBeat:4};
        const placed = nota.consolidate_clips(args);
        return [trackIds.length,JSON.stringify(args).length,placed.length];
    "#,
    )
    .unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result[0], 256);
    assert!(output.result[1].as_u64().unwrap() > 512);
    assert_eq!(output.result[2], 1);
    let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 4.);
}

#[test]
fn appending_cannot_overfill_a_clip() {
    let (host, session) = fixture();
    let cancel = Cancellation::default();
    let source = "nota.add_notes({...clip,notes:notes(4096)});";
    let filled = format!("{source} try {{nota.add_notes({{...clip,notes:notes(1)}})}} catch {{}}");
    refused(&filled, |source| {
        stage(&host, &session, &cancel, "change", source)
    });
}

#[test]
fn linked_notes_count_towards_the_run_limit() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let source = "nota.add_notes({...clip,notes:notes(4096)});";
    let mut manifest = session.document().manifest().clone();
    let mut linked = manifest["tracks"][0]["midiClips"][0].clone();
    linked["clipSourceId"] = json!(7);
    manifest["tracks"][0]["midiClips"] = json!(vec![linked; 3]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    assert!(matches!(
        stage(&host, &session, &cancel, "change", source),
        Err(ScriptError::Rejected(_))
    ));
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        "nota.add_notes({...clip,notes:notes(1024)});",
    )
    .unwrap();
    host.commit(&mut session, run, &cancel).unwrap();
    for clip in session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap()
    {
        assert_eq!(clip["notes"].as_array().unwrap().len(), 1024);
    }
}

#[test]
fn rejected_batches_preserve_the_project_and_redo_even_when_caught() {
    use ndms_session::Command;
    let (host, mut session) = fixture();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 148. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    for action in [
        "nota.set_clip_notes({...clip,notes:notes(512)})",
        "nota.set_session_notes({...slot,notes:notes(512)})",
        "nota.add_notes({...clip,notes:[...notes(512),{pitch:60}]})",
        "nota.add_notes({...clip,notes:[...notes(512),{...notes(1)[0],length:NaN}]})",
        "const n = notes(512); n.push(n); nota.add_notes({...clip,notes:n})",
        "let n = notes(512); for(let i=0;i<140;i++) n=[n]; nota.add_notes({...clip,notes:n})",
        "const laneIndex=nota.add_automation_lane({trackId,target:'pan'}); nota.set_automation_points({trackId,laneIndex,points:[{beat:0,value:0,curve:'no'}]})",
        "nota.set_device_params({device:{track:trackId,chain:'instrument'},raw:[{index:9999,value:0.5}]})",
        // Nota skips unknown track ids in consolidate_clips (ClipRangeOps.cpp:678-683,
        // MidiTools.cs:118-126), so test a rejected range instead.
        "nota.consolidate_clips({trackIds:[trackId],startBeat:0,endBeat:1e9})",
        "nota.rename_track({trackId,name:5})",
    ] {
        let body = format!("nota.set_tempo({{bpm:133}}); try {{ {action}; }} catch {{}}");
        refused(&body, |source| {
            stage(&host, &session, &cancel, "change", source)
        });
    }
    // Nota has no such limits (Nota.Scripting/ScriptLimits.cs 10-22). NDMS stops the run far above
    // the largest projects.
    for action in [
        "nota.add_notes({...clip,notes:notes(4097)})",
        "const laneIndex=nota.add_automation_lane({trackId,target:'pan'}); nota.set_automation_points({trackId,laneIndex,points:Array.from({length:4097},(_,beat)=>({beat,value:0,curve:0}))})",
        "nota.set_device_params({device:{track:trackId,chain:'instrument'},raw:Array(1025).fill({index:0,value:0.5})})",
        "nota.consolidate_clips({trackIds:Array(1025).fill(trackId),startBeat:0,endBeat:4})",
        "for(let i=0;i<16*1024;i++) nota.set_tempo({bpm:121})",
        "nota.rename_track({trackId,name:'x'.repeat(64*1024+1)})",
        "nota.group_tracks({trackIds:Array(1025).fill(trackId)})",
        "nota.set_sections({sections:Array(1025).fill({startBeat:0,lengthBeats:1,name:''})})",
        "nota.set_clip_controller({...clip,ctl:'sustain',points:Array.from({length:4097},(_,beat)=>({beat,value:1}))})",
    ] {
        let body = format!("nota.set_tempo({{bpm:133}}); try {{ {action}; }} catch {{}}");
        assert!(
            matches!(
                stage(&host, &session, &cancel, "change", &body),
                Err(ScriptError::Rejected(_))
            ),
            "{action}"
        );
    }

    assert!(matches!(
        stage(
            &host,
            &session,
            &cancel,
            "change",
            "nota.add_notes({...clip,notes:notes(512)}); while(true) {}"
        ),
        Err(ScriptError::Rejected(_) | ScriptError::Timeout)
    ));
    let bad = stage(
        &host,
        &session,
        &cancel,
        "change",
        r#"
        const batch = notes(1024);
        batch[1023].pitch = 128;
        nota.set_tempo({bpm:133});
        nota.add_notes({...clip,notes:batch});
    "#,
    )
    .unwrap();
    assert!(matches!(
        host.commit(&mut session, bad, &cancel),
        Err(ScriptError::Session(_))
    ));
    let run = stage(
        &host,
        &session,
        &cancel,
        "change",
        "nota.add_notes({...clip,notes:notes(4096)})",
    )
    .unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, run, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
    session.redo(stamp).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 148.);
}

#[test]
fn argument_and_response_budgets_are_independent() {
    let (host, session) = fixture();
    for (body, expected) in [
        (
            "const name = 'x'.repeat(64*1000); for(let i=0;i<140;i++) nota.rename_track({trackId,name});",
            "total edit argument size limit",
        ),
        (
            "nota.add_notes({...clip,notes:notes(512)}); return 'x'.repeat(256*1024);",
            "result size limit",
        ),
    ] {
        let result = stage(&host, &session, &Cancellation::default(), "destroy", body);
        assert!(
            matches!(result,Err(ScriptError::Rejected(reason)) if reason.contains(expected)),
            "{expected}"
        );
    }
    // A long result does not take room from the edits (ScriptLimits.cs 10-22).
    let long = "nota.add_notes({...clip,notes:notes(4096)}); return 'x'.repeat(240*1024);";
    stage(&host, &session, &Cancellation::default(), "destroy", long).unwrap();
    assert!(!session.can_undo());
}

#[test]
fn damaged_worker_replies_never_commit_a_prefix_of_the_batch() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    // Record a real sandboxed reply before simulating corruption on the pipe.
    let dir = tempfile::tempdir().unwrap();
    let writer = dir.path().join("reply");
    let path = dir.path().join("response");
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_ndms-script-host"),
        dir.path().join("worker"),
    )
    .unwrap();
    fs::write(&writer, "#!/bin/sh\n./worker | /usr/bin/tee response\n").unwrap();
    fs::set_permissions(&writer, fs::Permissions::from_mode(0o700)).unwrap();
    let host = ScriptHost::new(&writer).unwrap();
    let (_, mut session) = fixture();
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let body = "nota.set_tempo({bpm:140}); nota.add_notes({...clip,notes:notes(1024)});";
    let valid = stage(&host, &session, &cancel, "change", body).unwrap();
    let reply = fs::read_to_string(&path).unwrap();
    fs::write(
        &writer,
        "#!/bin/sh\n/bin/cat >/dev/null\nexec /bin/cat response\n",
    )
    .unwrap();
    for (case, damaged) in [
        ("truncated", reply[..reply.len() / 2].to_string()),
        ("trailing", format!("{reply}{reply}")),
        ("access", reply.replace("\"change\"", "\"read\"")),
        (
            "capacity",
            format!("{reply}{}", " ".repeat(16 * 1024 * 1024)),
        ),
        (
            "duplicate",
            reply.replacen("\"pitch\":60", "\"pitch\":64,\"pitch\":60", 1),
        ),
    ] {
        fs::write(&path, damaged).unwrap();
        let error = match stage(&host, &session, &cancel, "change", body) {
            Ok(_) => panic!("accepted damaged reply: {case}"),
            Err(error) => error,
        };
        match case {
            "capacity" => assert!(matches!(error, ScriptError::Host(_))),
            "access" | "duplicate" => assert!(matches!(error, ScriptError::Input(_))),
            _ => assert!(matches!(error, ScriptError::Protocol(_))),
        }
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
    host.commit(&mut session, valid, &cancel).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        1024
    );
}
