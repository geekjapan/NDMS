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
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession, SessionError, SessionNote};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["sceneCount"] = json!(4);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

#[test]
fn approved_launcher_edits_feed_arrangement_reads_and_one_undo() {
    let note = json!({
        "pitch":52,"start":0.25,"length":1,"velocity":0.5,"articulation":2,
        "mpe":{"bend":[0,0,0.5,1]},"futureNoteData":{"keep":true}
    });
    let mut session = session(json!([{
        "type":1,
        "articulationMap":{"articulations":[{"id":2}]},
        "sessionSlots":[{"scene":0,"lengthBeats":2,"name":"Pattern","notes":[note]}]
    }]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({ can: 'change', run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const authored = nota.get_session_notes({trackId, scene:0});
            const absent = nota.get_session_notes({trackId, scene:-1});
            const added = nota.add_session_midi_clip({trackId, scene:1});
            const empty = nota.get_session_notes({trackId, scene:1});
            const created = nota.session_slot_to_arrangement({trackId, scene:1, startBeat:-2});
            const resized = nota.set_session_slot_length({trackId, scene:1, lengthBeats:0});
            const short = nota.session_slot_to_arrangement({trackId, scene:1, startBeat:5});
            const copied = nota.session_slot_to_arrangement({trackId, scene:0, startBeat:8});
            const missing = nota.session_slot_to_arrangement({trackId, scene:3, startBeat:10});
            const copyNotes = nota.get_clip_notes({trackId, clipIndex:copied});
            const negative = nota.get_clip_notes({trackId, clipIndex:-1});
            return {authored, absent, added, empty, created, resized, short, copied, missing,
                copyNotes, negative, clips:nota.get_overview().tracks[0].clips};
        } })
    "#;
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    let summary = json!([{"pitch":52,"start":0.25,"length":1,"velocity":0.5,"articulation":2}]);
    assert_eq!(
        output.result,
        json!({
            "authored":summary, "absent":[], "added":null, "empty":[], "created":0, "resized":null,
            "short":1, "copied":2, "missing":-1, "copyNotes":summary, "negative":[],
            "clips":[
                {"index":0,"startBeat":0,"lengthBeats":4,"isMidi":true,"name":""},
                {"index":1,"startBeat":5,"lengthBeats":0.25,"isMidi":true,"name":""},
                {"index":2,"startBeat":8,"lengthBeats":2,"isMidi":true,"name":"Pattern"}
            ]
        })
    );
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(
        track["sessionSlots"][0],
        before["tracks"][0]["sessionSlots"][0]
    );
    assert_eq!(track["sessionSlots"][1]["lengthBeats"], 0.25);
    assert_eq!(track["midiClips"][2]["notes"][0], note);
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn session_clip_settings_follow_script_order_and_one_undo() {
    let note = json!({"pitch":62,"start":0,"length":1,"velocity":0.75});
    let mut session = session(json!([{"type":1,"sessionSlots":[{
        "scene":0,"lengthBeats":2,"name":"Original","notes":[note],"chanceA":20,"future":{"keep":true}
    }]}]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        export default tool({can:'change', run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const added = nota.add_session_midi_clip({trackId, scene:1});
            const settings = nota.set_session_clip({trackId, scene:0, name:'Verse', color:5,
                launchMode:' Gate ', quantBeats:2, legato:true, loop:false, velocityAmount:1.5,
                followA:'jump', chanceA:110, followB:'again', chanceB:25, followBeats:4,
                jumpScene:2, followBypass:true});
            nota.set_session_clip({trackId, scene:0, name:'Updated verse'});
            nota.set_session_clip({trackId, scene:1, name:'New slot', quantBeats:-3});
            const copy = nota.session_slot_to_arrangement({trackId, scene:0, startBeat:4});
            const newCopy = nota.session_slot_to_arrangement({trackId, scene:1, startBeat:8});
            const clips = nota.get_overview().tracks[0].clips;
            return {added, settings, names:[clips[copy].name,clips[newCopy].name]};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!({"added":null,"settings":null,"names":["Updated verse","New slot"]})
    );
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(
        track["sessionSlots"][0],
        json!({
            "scene":0,"lengthBeats":2,"name":"Updated verse","notes":[note],"future":{"keep":true},
            "color":5,"launchMode":1,"quant":2.0,"legato":true,"loop":false,"velocityAmount":1.0,
            "followA":9,"chanceA":100,"followB":2,"chanceB":25,"followBeats":4.0,
            "jumpScene":2,"followBypass":true
        })
    );
    assert_eq!(track["sessionSlots"][1]["name"], "New slot");
    assert!(track["sessionSlots"][1]["quant"].is_null());
    assert_eq!(track["midiClips"][0]["name"], "Updated verse");
    assert_eq!(track["midiClips"][0]["notes"], json!([note]));
    assert_eq!(track["midiClips"][1]["name"], "New slot");
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn session_clip_settings_reject_invalid_cancelled_and_stale_batches() {
    let mut session = session(json!([{"type":1,"sessionSlots":[{"scene":0,"lengthBeats":2}]}]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"tool({ can:'change', run() {
        const trackId = nota.get_overview().tracks[0].id;
        nota.set_session_clip({trackId, scene:0, name:'Verse'});
    }})"#;
    for restricted in [
        source.replace("can:'change'", "can:'read'"),
        source.replace("scene:0", "scene:1"),
        source.replace("name:'Verse'", "name:'Verse', unknown:true"),
        source.replace("name:'Verse'", "name:'x'.repeat(512)"),
        "nota.set_session_clip({trackId:1,scene:0,name:'Verse'});".into(),
    ] {
        assert!(
            matches!(
                stage(&host, &session, &restricted, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{restricted}"
        );
    }
    let invalid = source.replace("name:'Verse'", "name:'Verse', jumpScene:4");
    let staged = stage(&host, &session, &invalid, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    let cancelled = Cancellation::default();
    let staged = stage(&host, &session, source, &cancelled).unwrap();
    cancelled.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancelled),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let staged = stage(&host, &session, source, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    let newer = session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track,
                name: "Newer".into(),
            }],
        )
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), newer);
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Newer");
    assert_eq!(
        session.document().manifest()["tracks"][0]["sessionSlots"],
        before["tracks"][0]["sessionSlots"]
    );
}

#[test]
fn consolidation_returns_arrangement_indexes_in_track_order_and_reads_later_edits() {
    let head = json!({"pitch":52,"start":0,"length":1,"velocity":0.5,"articulation":2,
                      "mpe":{"bend":[0,0,0.5,1]},"futureNoteData":{"keep":true}});
    let mut session = session(json!([
        {
            "type":1, "articulationMap":{"articulations":[{"id":2}]},
            "midiClips":[
                {"startBeat":8,"lengthBeats":2,"active":true,"name":"Late","notes":[head]},
                {"startBeat":20,"lengthBeats":2,"active":true,"name":"Keep"},
                {"startBeat":4,"lengthBeats":2,"active":true,"name":"First","notes":[]}
            ]
        },
        {"type":1,"midiClips":[{"startBeat":6,"lengthBeats":2,"active":true,"name":"Other"}]}
    ]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({ can: 'change', run() {
            const [first, second] = nota.get_overview().tracks;
            nota.add_notes({trackId:first.id, clipIndex:2,
                notes:[{pitch:60,start:0.5,length:0.5,velocity:0.75,articulation:-9}]});
            const placed = nota.consolidate_clips({
                trackIds:[second.id, first.id, second.id], startBeat:4, endBeat:10});
            const [a, b] = placed;
            if (a.trackId !== first.id || b.trackId !== second.id) throw Error('track order');
            const notes = nota.get_clip_notes(a);
            nota.move_clip({...a, newStartBeat:12});
            const empty = nota.consolidate_clips({trackIds:[first.id],startBeat:30,endBeat:34});
            return {indices:[a.clipIndex,b.clipIndex], notes, empty,
                clips:nota.get_overview().tracks.map(track => track.clips)};
        } })
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!({
            "indices":[1,0], "empty":[], "notes":[
                {"pitch":60,"start":0.5,"length":0.5,"velocity":0.75,"articulation":0},
                {"pitch":52,"start":4,"length":1,"velocity":0.5,"articulation":2}
            ],
            "clips":[
                [{"index":0,"startBeat":20,"lengthBeats":2,"isMidi":true,"name":"Keep"},
                 {"index":1,"startBeat":12,"lengthBeats":6,"isMidi":true,"name":"First"}],
                [{"index":0,"startBeat":4,"lengthBeats":6,"isMidi":true,"name":"Other"}]
            ]
        })
    );
    let merged = &session.document().manifest()["tracks"][0]["midiClips"][1]["notes"][1];
    assert_eq!(merged["futureNoteData"], head["futureNoteData"]);
    assert_eq!(merged["mpe"], head["mpe"]);
    assert_eq!(merged["articulation"], 2);
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn partial_consolidation_preserves_remainders_and_uses_the_new_clip_indexes() {
    let note = |pitch, start, length| {
        json!({
            "pitch":pitch,"start":start,"length":length,"velocity":0.5,"articulation":0
        })
    };
    let mut session = session(json!([{"type":1,"midiClips":[
        {"startBeat":4,"lengthBeats":3,"active":true,"name":"Later","notes":[note(70, 0.0, 2.0)]},
        {"startBeat":2,"lengthBeats":4,"active":true,"name":"Earlier","notes":[
            note(60, 0.5, 1.25), note(61, 1.0, 0.5), note(62, 2.5, 1.0),
            note(63, 3.0, 0.5), note(64, 4.5, 0.25)
        ]},
        {"startBeat":0,"lengthBeats":3,"active":true,"name":"Touching left"},
        {"startBeat":5,"lengthBeats":2,"active":true,"name":"Touching right"}
    ]}]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change', run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const [placed] = nota.consolidate_clips({trackIds:[trackId],startBeat:3,endBeat:5});
            const notes = [0, 1, 2, placed.clipIndex].map(clipIndex =>
                nota.get_clip_notes({trackId, clipIndex}));
            nota.move_clip({...placed, newStartBeat:9});
            const clips = nota.get_overview().tracks[0].clips.map(clip =>
                [clip.index, clip.startBeat, clip.lengthBeats, clip.name]);
            return {index:placed.clipIndex, notes, clips};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    let notes = json!([
        [],
        [note(60, 0.5, 1.25)],
        [note(63, 0.0, 0.5), note(64, 1.5, 0.25)],
        [note(61, 0.0, 0.5), note(62, 1.5, 0.5), note(70, 1.0, 1.0)]
    ]);
    let clips = json!([
        [0, 5, 2, "Later"],
        [1, 2, 1, "Earlier"],
        [2, 5, 1, "Earlier"],
        [3, 0, 3, "Touching left"],
        [4, 5, 2, "Touching right"],
        [5, 9, 2, "Earlier"]
    ]);
    assert_eq!(output.result["index"], 5);
    assert_eq!(output.result["clips"], clips);
    let note_lists =
        |value: &Value| serde_json::from_value::<Vec<Vec<SessionNote>>>(value.clone()).unwrap();
    let expected_notes = note_lists(&notes);
    assert_eq!(note_lists(&output.result["notes"]), expected_notes);
    let track = &session.document().manifest()["tracks"][0]["midiClips"];
    assert_eq!(
        note_lists(&json!([
            track[0]["notes"],
            track[1]["notes"],
            track[2]["notes"],
            track[5]["notes"]
        ])),
        expected_notes
    );
    for row in clips.as_array().unwrap() {
        let clip = &track[row[0].as_u64().unwrap() as usize];
        assert_eq!(clip["startBeat"].as_f64(), row[1].as_f64());
        assert_eq!(clip["lengthBeats"].as_f64(), row[2].as_f64());
        assert_eq!(clip["name"], row[3]);
    }
    assert_eq!(track[3], before["tracks"][0]["midiClips"][2]);
    assert_eq!(track[4], before["tracks"][0]["midiClips"][3]);
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn script_consolidation_reads_loop_notes_and_curved_controls_before_commit() {
    let mut session = session(json!([{"type":1,"midiClips":[
        {"startBeat":2,"lengthBeats":4,"active":true,"name":"Loop",
            "loop":{"begin":1,"end":2,"offset":-0.75},
            "notes":[{"pitch":60,"start":1.5,"length":0.25,"velocity":0.75}],
            "velocityEnvelope":[{"beat":0,"value":0.5,"curve":-0.25},{"beat":4,"value":1}],
            "volumeEnvelope":[{"beat":0,"value":0.25,"curve":0.5},{"beat":4,"value":1}],
            "events":[{"beat":1.625,"channel":3,"program":12,"extra":42}],
            "controllers":[
                {"ctl":1,"beats":[0,4],"values":[0,1],"curves":[0.5,0]},
                {"ctl":64,"channel":4,"beats":[0.5],"values":[1]},
                {"ctl":128,"beats":[0.5,2],"values":[-0.75,0.5]}
            ]
        },
        {"startBeat":3,"lengthBeats":1,"active":false,"name":"Keep"}
    ]}]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change',run(){
            const {id:trackId} = nota.get_overview().tracks[0];
            nota.set_clip_controller({trackId,clipIndex:0,ctl:'sustain',
                points:[{beat:0.5,value:0.625},{beat:3.5,value:0}]});
            const [placed] = nota.consolidate_clips({trackIds:[trackId],startBeat:2.25,endBeat:5.5});
            const read = clipIndex => nota.get_clip_controllers({trackId,clipIndex});
            const notes = nota.get_clip_notes(placed);
            return {index:placed.clipIndex, notes, left:read(0), right:read(1), merged:read(placed.clipIndex)};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    let result = output.result;
    // The deactivated clip is merged away with the rest (ClipRangeOps.cpp:517-541).
    assert_eq!(result["index"], 2);
    assert_eq!(result["left"], result["right"]);
    assert_eq!(result["right"][0]["points"][1]["beat"], 4);
    let lanes = &result["merged"];
    assert_eq!(lanes.as_array().unwrap().len(), 3);
    assert_eq!(lanes[1]["points"], json!([{"beat":0.25,"value":0.625}]));
    assert_eq!(
        lanes[2]["points"],
        json!([
            {"beat":0.25,"value":-0.75},{"beat":1.75,"value":0.5},{"beat":3.25,"value":0}
        ])
    );
    for (index, value) in [0.225326210, 0.987896562].into_iter().enumerate() {
        assert!((lanes[0]["points"][index]["value"].as_f64().unwrap() - value).abs() < 1e-7);
    }
    let after = session.document().manifest().clone();
    let clips = &after["tracks"][0]["midiClips"];
    assert_eq!(clips.as_array().unwrap().len(), 3);
    assert_eq!(clips[1]["loop"]["offset"], 2.75);
    let merged = &clips[2];
    assert_eq!(merged["name"], "Loop");
    assert_eq!(merged["controllers"][0]["curves"][0], 0.40625);
    assert_eq!(merged["controllers"][2]["channel"], 4);
    assert_eq!(merged["volumeEnvelope"][0]["curve"], 0.40625);
    assert_eq!(merged["events"].as_array().unwrap().len(), 4);
    assert_eq!(merged["events"][3]["extra"], 42);
    assert_eq!(result["notes"].as_array().unwrap().len(), 4);
    for index in 0..4 {
        let note = &result["notes"][index];
        assert_eq!(note["start"], index);
        let velocity = note["velocity"].as_f64().unwrap();
        assert!((velocity - 0.440561324).abs() < 1e-7);
        assert_eq!(merged["notes"][index]["velocity"].as_f64(), Some(velocity));
    }
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn script_trim_and_repeated_consolidation_keep_the_loop_phase_and_placement() {
    let mut session = session(json!([{"type":1,"midiClips":[
        {"startBeat":0,"lengthBeats":4,"active":true,"loop":{"begin":0,"end":1},
         "notes":[{"pitch":60,"start":0.5,"length":0.125,"velocity":1}],
         "controllers":[{"ctl":64,"beats":[0.75],"values":[1]}]}
    ]}]));
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"tool({run(){
        const {id:trackId}=nota.get_overview().tracks[0];
        nota.trim_clip({trackId,clipIndex:0,newStartBeat:0.25,newLengthBeats:3.75});
        const merge=(startBeat,endBeat)=>nota.consolidate_clips({trackIds:[trackId],startBeat,endBeat})[0];
        merge(0.25,1.25);
        merge(1.25,4);
        const clip=merge(0.25,4);
        return [nota.get_clip_notes(clip).map(n=>n.start),nota.get_clip_controllers(clip)[0].points];
    }})"#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!([[0.25,1.25,2.25,3.25],[
            {"beat":0.75,"value":1},{"beat":1.75,"value":1}
        ]])
    );
}

#[test]
fn partial_consolidation_rejects_growth_past_the_clip_snapshot_limit() {
    let clip = json!({"startBeat":0,"lengthBeats":4,"active":true});
    let session = session(json!([{"type":1,"midiClips":vec![clip; 2048]}]));
    let cancel = Cancellation::default();
    let source = r#"
        tool({run() {
            const {id:trackId, clips} = nota.get_overview().tracks[0];
            if (clips.length !== 2048) throw Error('incomplete fixture');
            return nota.consolidate_clips({trackIds:[trackId],startBeat:1,endBeat:3});
        }})
    "#;
    let result = stage(&host(), &session, source, &cancel);
    assert!(matches!(result, Err(ScriptError::Rejected(ref reason))
        if reason.contains("consolidated clips exceed the script snapshot limit")));
    assert!(!session.can_undo());
}

#[test]
fn unsupported_and_stale_clip_edits_leave_project_untouched() {
    let mut session = session(json!([
        {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":2}],
            "midiClips":[
                {"startBeat":0,"lengthBeats":4,"active":true,"loop":{"begin":0,"end":0.0004},
                    "notes":[{"pitch":60,"start":0,"length":0.0002,"velocity":1}]},
                {"startBeat":4,"lengthBeats":4,"active":true,"notes":[
                    {"pitch":60,"start":2,"length":1,"velocity":0.5,"mpe":{"bend":[0,0]}}
                ]}
            ]},
        {"type":0}
    ]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for refusal in [
        "nota.add_session_midi_clip({trackId,scene:0})",
        "nota.add_session_midi_clip({trackId,scene:4})",
        "nota.set_session_slot_length({trackId,scene:0,lengthBeats:1e9})",
        "nota.consolidate_clips({trackIds:[trackId],startBeat:1,endBeat:3})",
        "nota.consolidate_clips({trackIds:[trackId],startBeat:5,endBeat:7})",
        "nota.consolidate_clips({trackIds:[audioId],startBeat:0,endBeat:4})",
    ] {
        let source = format!(
            r#"tool({{run(){{
            const [track,audio] = nota.get_overview().tracks;
            const trackId=track.id, audioId=audio.id;
            nota.add_session_midi_clip({{trackId,scene:1}});
            try {{ {refusal}; }} catch (_) {{}}
        }}}})"#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{refusal}"
        );
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
    let edit = r#"tool({run(){
        const trackId = nota.get_overview().tracks[0].id;
        const destructive = ['duplicate_clip','split_clip','set_clip_loop'];
        if (destructive.some(name => typeof nota[name] !== 'undefined')) throw Error('unsafe catalogue');
        nota.add_session_midi_clip({trackId,scene:1});
    }})"#;
    let read_ceiling = edit.replace("tool({run", "tool({can:'read',run");
    assert!(matches!(
        stage(&host, &session, &read_ceiling, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    let staged = stage(&host, &session, edit, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track,
                name: "New".into(),
            }],
        )
        .unwrap();
    let changed = session.document().manifest().clone();
    let changed_at = session.stamp();
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &changed);
    assert_eq!(session.stamp(), changed_at);
    session.undo(changed_at).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn authoritative_consolidation_rejects_lossy_clip_metadata_atomically() {
    let mut session = session(json!([{
        "type":1,
        "midiClips":[
            {"startBeat":0,"lengthBeats":2,"active":true,"futureClipData":{"keep":"first"}},
            {"startBeat":2,"lengthBeats":2,"active":true,"futureClipData":{"keep":"second"}}
        ]
    }]));
    let host = host();
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let staged = stage(
        &host,
        &session,
        r#"tool({run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            nota.add_session_midi_clip({trackId,scene:1});
            return nota.consolidate_clips({trackIds:[trackId],startBeat:0,endBeat:4});
        }})"#,
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn partial_script_consolidation_handles_empty_loops_and_omitted_midi_defaults() {
    let mut session = session(json!([
        {"type":1,"midiClips":[
            {"startBeat":0,"lengthBeats":4,"active":true,"loop":{"begin":0,"end":2}}
        ]},
        {"type":1,"midiClips":[
            {"lengthBeats":4,"loop":{"end":1},
             "notes":[{"pitch":64,"length":0.25}],
             "controllers":[{"beats":[0.75],"values":[1]}]}
        ]}
    ]));
    let before = session.document().manifest().clone();
    let host = host();
    let cancel = Cancellation::default();
    let source = r#"tool({run(){
        const trackIds = nota.get_overview().tracks.map(t=>t.id);
        const clips = nota.consolidate_clips({trackIds,startBeat:1,endBeat:3});
        return clips.map(c=>[c.clipIndex,nota.get_clip_notes(c).map(n=>[n.start,n.velocity]),
                             nota.get_clip_controllers(c).map(l=>[l.ctl,l.points])]);
    }})"#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let output = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!([
            [2,[],[]], [2,[[0,1],[1,1]],[[64,[{"beat":0,"value":1},{"beat":2,"value":0}]]]]
        ])
    );
    let after = session.document().manifest().clone();
    let clips = &after["tracks"][0]["midiClips"];
    assert_eq!(clips[0]["lengthBeats"].as_f64(), Some(1.));
    assert_eq!(clips[1]["loop"]["offset"].as_f64(), Some(3.));
    assert_eq!(clips[2]["lengthBeats"].as_f64(), Some(2.));
    assert!(clips[2]["loop"].is_null());
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn script_consolidation_rejects_controller_growth_without_editing_any_track() {
    let source = r#"tool({run(){
        const trackIds = nota.get_overview().tracks.map(t=>t.id);
        nota.consolidate_clips({trackIds,startBeat:0,endBeat:2});
    }})"#;
    // Two clips join into one lane: 4096 points fill the per-clip limit, 4098 exceed it.
    for (points, fits) in [(2048_usize, true), (2049, false)] {
        let beats = (0..points).map(|i| i as f64 / 4096.).collect::<Vec<_>>();
        let make = |start| {
            json!({"startBeat":start,"lengthBeats":1,
            "controllers":[{"ctl":1,"beats":beats,"values":vec![0.5;points]}]})
        };
        let session = session(json!([
            {"type":1,"midiClips":[{"lengthBeats":2,"loop":{"begin":0,"end":1}}]},
            {"type":1,"midiClips":[make(0),make(1)]}
        ]));
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let result = stage(&host(), &session, source, &Cancellation::default());
        if fits {
            result.unwrap();
        } else {
            assert!(matches!(result,
                Err(ScriptError::Rejected(message)) if message.contains("snapshot limit")));
        }
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}
