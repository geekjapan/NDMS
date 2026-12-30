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
use std::{fs, path::Path};

use ndms_project::{ProjectDocument, StreamedAudio};
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession, SessionError};
use serde_json::{Value, json};

fn fixture(document: ProjectDocument, tracks: Value) -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(4);
    manifest["tracks"] = tracks;
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (host, session)
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({}))?, cancel)
}

#[test]
fn copies_authored_and_staged_midi_by_track_identity_with_one_undo() {
    let authored = json!({
        "startBeat":8,"lengthBeats":4,"name":"Phrase","active":false,"clipSourceId":7,
        "loop":{"begin":0,"end":2,"offset":1},
        "notes":[{"pitch":61,"start":0.25,"length":1,"velocity":0.5,
            "mpe":{"slide":[0,0,0.5,1]}}],
        "future":{"step":1}
    });
    let (host, mut session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,"midiClips":[authored],"sessionNoStop":[1]},{"type":0}]),
    );
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const operation = nota.list().find(({name}) => name === 'arrangement_clip_to_session');
            nota.move_track({trackId,toIndex:1});
            const authored = nota.arrangement_clip_to_session({trackId,clipIndex:0,scene:1});
            const created = nota.add_midi_clip({trackId,startBeat:16,lengthBeats:2});
            nota.add_notes({trackId,clipIndex:created,notes:[
                {pitch:68,start:0.75,length:0.5,velocity:1}
            ]});
            const staged = nota.arrangement_clip_to_session({trackId,clipIndex:created,scene:2});
            nota.set_session_clip({trackId,scene:2,name:'New pattern'});
            const copied = nota.get_session_notes({trackId,scene:2});
            const launcher = nota.get_session();
            return {safety:operation.safety,authored,staged,copied,
                slots:launcher.filledSlots.map(({scene,name,lengthBeats,loop}) =>
                    [scene,name,lengthBeats,loop]),
                stops:launcher.noStopButton};
        }})
    "#;
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let run = stage(&host, &session, source, &cancel).unwrap();
    assert!(run.destructive_operations().is_empty());
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!({
            "safety":"change","authored":true,"staged":true,
            "copied":[{"pitch":68,"start":0.75,"length":0.5,"velocity":1,"articulation":0}],
            "slots":[[1,"Phrase",4,true],[2,"New pattern",2,true]],
            "stops":[]
        })
    );
    assert_eq!(session.track_id(1), Some(track));
    let target = &session.document().manifest()["tracks"][1];
    assert_eq!(target["midiClips"][0], authored);
    let copied = &target["sessionSlots"][0];
    assert_eq!(copied["notes"], authored["notes"]);
    assert_eq!(copied["future"], authored["future"]);
    for field in ["startBeat", "loop", "clipSourceId", "active"] {
        assert!(copied.get(field).is_none());
    }
    assert_eq!(target["sessionSlots"][1]["name"], "New pattern");
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn copies_the_post_consolidation_clip_index() {
    let (host, mut session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,"midiClips":[
            {"active":true,"startBeat":0,"lengthBeats":2,"name":"Phrase","color":7,
                "notes":[{"pitch":60,"start":0.5,"length":0.5,"velocity":0.5}]},
            {"active":true,"startBeat":2,"lengthBeats":2,"color":7,
                "notes":[{"pitch":64,"start":1,"length":0.5,"velocity":0.5}]},
            {"active":true,"startBeat":12,"lengthBeats":2,"name":"Unchanged"}
        ]}]),
    );
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const [{clipIndex}] = nota.consolidate_clips({trackIds:[trackId],startBeat:0,endBeat:4});
            const copied = nota.arrangement_clip_to_session({trackId,clipIndex,scene:0});
            const {name,color,lengthBeats} = nota.get_session().filledSlots[0];
            const notes = nota.get_session_notes({trackId,scene:0}).map(({pitch,start}) => [pitch,start]);
            return {clipIndex,copied,name,color,lengthBeats,notes};
        }})
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!({"clipIndex":1,"copied":true,"name":"Phrase","color":7,"lengthBeats":4,
            "notes":[[60,0.5],[64,3]]})
    );
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["midiClips"][0]["name"], "Unchanged");
    assert_eq!(
        track["sessionSlots"][0]["notes"],
        track["midiClips"][1]["notes"]
    );
}

#[test]
fn invalid_or_occupied_destinations_abort_the_batch_even_if_script_catches_error() {
    let (host, session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,
            "midiClips":[{"active":true,"lengthBeats":2}],
            "sessionSlots":[{"scene":0,"lengthBeats":1,"name":"Keep"}]
        }]),
    );
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for (prior, args) in [
        ("", "{trackId,clipIndex:0,scene:0}"),
        ("", "{trackId,clipIndex:0,scene:4}"),
        ("", "{trackId,clipIndex:0,scene:-1}"),
        ("", "{trackId,clipIndex:0,scene:null}"),
        ("", "{trackId,clipIndex:0}"),
        ("", "{trackId,clipIndex:0.5,scene:1}"),
        ("", "{trackId,clipIndex:2,scene:1}"),
        ("", "{trackId,clipIndex:0,scene:1,path:'unapproved.wav'}"),
        (
            "nota.arrangement_clip_to_session({trackId,clipIndex:0,scene:1});",
            "{trackId,clipIndex:0,scene:1}",
        ),
        (
            "nota.insert_scene({at:0});",
            "{trackId,clipIndex:0,scene:1}",
        ),
    ] {
        let source = format!(
            r#"tool({{can:'change',run() {{
                const {{id:trackId}} = nota.get_overview().tracks[0];
                nota.set_tempo({{bpm:95}});
                {prior}
                try {{ nota.arrangement_clip_to_session({args}); }} catch (e) {{}}
            }}}})"#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn unknown_track_is_a_noop_and_stale_scripts_cannot_write() {
    let (host, mut session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,"midiClips":[{"lengthBeats":2,"name":"A"}]}]),
    );
    let cancel = Cancellation::default();
    let absent = r#"
        tool({can:'change',run() {
            return nota.arrangement_clip_to_session({trackId:0,clipIndex:0,scene:1});
        }})
    "#;
    let run = stage(&host, &session, absent, &cancel).unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result, json!(false));
    assert!(!session.can_undo());
    let source = r#"
        tool({can:'change',run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            return nota.arrangement_clip_to_session({trackId,clipIndex:0,scene:1});
        }})
    "#;
    let read_only = source.replace("can:'change'", "can:'read'");
    assert!(matches!(
        stage(&host, &session, &read_only, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    let cancelled = Cancellation::default();
    let run = stage(&host, &session, source, &cancelled).unwrap();
    cancelled.cancel();
    assert!(matches!(
        host.commit(&mut session, run, &cancelled),
        Err(ScriptError::Cancelled)
    ));
    assert!(!session.can_undo());
    let run = stage(&host, &session, source, &cancel).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 97. }])
        .unwrap();
    let current = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, run, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest(), &current);
}

fn silent_wav(frames: u32) -> Vec<u8> {
    let bytes = frames * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((bytes + 36).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend(96_000_u32.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.resize(44 + bytes as usize, 0);
    wav
}

#[test]
fn long_clip_names_leave_room_for_scripts_that_do_not_copy_slots() {
    let clip = json!({"name": "🎹".repeat(256), "lengthBeats": 4, "notes": []});
    let (host, session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,"midiClips":vec![clip; 2048]}]),
    );
    stage(
        &host,
        &session,
        "tool({can:'read',run() { return true; }})",
        &Cancellation::default(),
    )
    .unwrap();
}

#[test]
fn copying_requires_complete_metadata_without_disabling_other_clips() {
    let rich = json!({
        "lengthBeats":4, "name":"Phrase", "notes":[], "color":9, "launchMode":1,
        "quant":1, "legato":true, "velocityAmount":0.5, "followA":1, "followB":0,
        "chanceA":1, "chanceB":0, "followBeats":2, "jumpScene":1, "followBypass":false
    });
    let mut clips = vec![rich; 1024];
    clips[1]["name"] = json!("曲".repeat(257));
    let (host, session) = fixture(
        ProjectDocument::new(),
        json!([{"type":1,"midiClips":clips}]),
    );
    let cancel = Cancellation::default();
    let copy = |index: usize| {
        let source = format!(
            r#"
            tool({{can:'change', run() {{
                const trackId = nota.get_overview().tracks[0].id;
                return nota.arrangement_clip_to_session({{trackId,clipIndex:{index},scene:0}});
            }}}});
        "#
        );
        stage(&host, &session, &source, &cancel)
    };
    copy(0).unwrap();
    for index in [1, 1023] {
        assert!(matches!(copy(index), Err(ScriptError::Rejected(_))));
    }
    assert!(!session.can_undo());
}

#[test]
fn indexed_copy_never_loads_an_uncached_file_at_commit() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("uncached.wav");
    fs::write(&wav, silent_wav(24_000)).unwrap();
    let path = wav.canonicalize().unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(dir.path(), &path)
        .unwrap();
    let (_, mut session) = fixture(
        document,
        json!([{"type":0,"audioClips":[{"sample":path,"startBeat":1}]}]),
    );
    let command = Command::ArrangementClipToSessionAt {
        track: session.track_id(0).unwrap(),
        index: 0,
        scene: 1,
        bpm: 120.0,
        expected_length: 1.0,
    };
    assert!(session.apply(session.stamp(), &[command]).is_err());
    assert!(!session.can_undo());
}

// EngineSessionSlots.cpp:384 measures the clip at the tempo that plays, which is the lane's.
#[test]
fn audio_lasts_as_long_as_it_plays_on_the_tempo_lane() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("silent.wav");
    fs::write(&wav, silent_wav(24_000)).unwrap();
    let asset = StreamedAudio::stage_wav(fs::File::open(&wav).unwrap()).unwrap();
    let path = asset.path().to_owned();
    let (host, session) = fixture(
        ProjectDocument::new().with_staged_streamed_audio(asset),
        json!([{"type":0,"audioClips":[{"sample":path,"startBeat":4}]}]),
    );
    let mut manifest = session.document().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["master"]["automation"] = json!([{"target":6,"points":[{"beat":0,"value":90}]}]);
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            const length = (scene) => {
                nota.arrangement_clip_to_session({trackId,clipIndex:0,scene});
                return nota.get_session().filledSlots.at(-1).lengthBeats;
            };
            const lane = length(1);
            nota.set_tempo({bpm:60});
            const held = length(2);
            nota.reenable_automation({trackId:0});
            return [lane,held,length(3)];
        }})
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(output.result, json!([0.75, 0.5, 0.75]));
    let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
    assert_eq!(
        [0, 1, 2].map(|slot| &slots[slot]["lengthBeats"]),
        [0.75, 0.5, 0.75]
    );
}

#[test]
fn audio_reads_staged_tempo_and_copies_only_existing_project_assets() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("silent.wav");
    fs::write(&wav, silent_wav(24_000)).unwrap();
    let asset = StreamedAudio::stage_wav(fs::File::open(&wav).unwrap()).unwrap();
    let path = asset.path().to_owned();
    let sample = json!({
        "sample":path,"startBeat":4,"name":"Trimmed","sourceOffsetFrames":1000,"active":true,
        "lengthFrames":12000,"gain":0.5,"pitchSemitones":12,"reversed":true
    });
    let warped = json!({
        "sample":path,"startBeat":8,"name":"Warped","warpEnabled":1,
        "warpBeats":4,"warpPlayStart":0.5,"warpPlayEnd":2.0
    });
    let document = ProjectDocument::new().with_staged_streamed_audio(asset);
    let (host, mut session) = fixture(
        document,
        json!([{"type":0,"audioClips":[sample,warped,{"sample":wav}]}]),
    );
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'change',run() {
            const {id:trackId} = nota.get_overview().tracks[0];
            nota.set_tempo({bpm:180});
            const first = nota.arrangement_clip_to_session({trackId,clipIndex:0,scene:1});
            const second = nota.arrangement_clip_to_session({trackId,clipIndex:1,scene:2});
            const slots = nota.get_session().filledSlots;
            return {first,second,slots:slots.map(({name,lengthBeats}) => [name,lengthBeats]),
                leaked:JSON.stringify(slots).includes('import.wav')};
        }})
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let output = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(
        output.result,
        json!({"first":true,"second":true,"slots":[["Trimmed",0.375],["Warped",1.5]],"leaked":false})
    );
    let track = &session.document().manifest()["tracks"][0];
    let mut retimed = sample.clone();
    retimed["startBeat"] = json!(6.0);
    assert_eq!(track["audioClips"][0], retimed);
    let copied = &track["sessionSlots"][0];
    let mut region = sample.clone();
    let fields = region.as_object_mut().unwrap();
    fields.remove("name");
    fields.remove("startBeat");
    assert_eq!(copied["audio"], region);
    assert_eq!(copied["lengthBeats"], 0.375);
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let unsafe_copy = source.replace("clipIndex:0", "clipIndex:2");
    assert!(matches!(
        stage(&host, &session, &unsafe_copy, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    let run = stage(&host, &session, source, &cancel).unwrap();
    fs::remove_file(path).unwrap();
    let failure = host.commit(&mut session, run, &cancel).err().unwrap();
    assert!(matches!(failure, ScriptError::Session(_)));
    assert!(!failure.to_string().contains("import.wav"));
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

// SessionTools.cs 79-99 and SessionOps::sessionSlotState: a slot reports what the playback does with
// it, a take shows before it has a clip, and `playing` holds the scene and loop position of a track.
#[test]
fn f2315_get_session_reads_the_playback_of_the_start_of_the_run() {
    use ndms_scripts::{SessionRuntimeView, SessionSlotState, SessionSlotView};
    let clip = |scene: usize| json!({"scene":scene,"name":"Clip","lengthBeats":4,"notes":[]});
    let (host, mut session) = fixture(
        ProjectDocument::new(),
        json!([
            {"type":1,"sessionSlots":[clip(0),clip(1)]},
            {"type":1,"sessionSlots":[clip(1)]},
            {"type":0,"sessionSlots":[]}
        ]),
    );
    let source = r#"
        tool({can:'destroy',run({edit}) {
            const states = () => {
                const {filledSlots,playing} = nota.get_session();
                const tracks = nota.get_overview().tracks.map(({id}) => id);
                const index = id => tracks.indexOf(id);
                return [filledSlots.map(({trackId,scene,state}) => [index(trackId),scene,state]),
                    playing.map(({trackId,playingScene,positionBeats}) =>
                        [index(trackId),playingScene,positionBeats])];
            };
            const before = states();
            if (!edit) return [before];
            nota.insert_scene({at:1});
            const moved = states();
            nota.remove_track({trackId:nota.get_overview().tracks[0].id});
            return [before,moved,states()];
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let run = |session: &ProjectSession, edit: bool, view: Option<&SessionRuntimeView>| {
        let run = host.prepare(session, source, json!({"edit":edit})).unwrap();
        let run = match view {
            Some(view) => run.with_session_runtime(view)?,
            None => run,
        };
        host.execute(run, &cancel)
    };
    let commit = |session: &mut ProjectSession, edit, view: Option<&SessionRuntimeView>| {
        let staged = run(session, edit, view).unwrap();
        if edit {
            host.commit_with_destroy_confirmation(session, staged, &cancel)
        } else {
            host.commit(session, staged, &cancel)
        }
        .unwrap()
        .result
    };

    assert_eq!(
        commit(&mut session, false, None),
        json!([[[[0, 0, "filled"], [0, 1, "filled"], [1, 1, "filled"]], []]])
    );

    let slot = |track, scene, state, position_beats| SessionSlotView {
        track: session.track_id(track).unwrap(),
        scene,
        state,
        position_beats,
    };
    let mut view = SessionRuntimeView {
        stamp: session.stamp(),
        position_beats: 9.0,
        active_slots: vec![
            slot(0, 0, SessionSlotState::Playing, 1.234_56),
            slot(0, 1, SessionSlotState::Queued, 0.0),
            slot(1, 1, SessionSlotState::Playing, 0.5),
            slot(2, 2, SessionSlotState::Recording, 0.0),
            slot(2, 3, SessionSlotState::RecordPending, 0.0),
        ],
    };
    assert_eq!(
        commit(&mut session, true, Some(&view)),
        json!([
            [
                [
                    [0, 0, "playing"],
                    [0, 1, "queued"],
                    [1, 1, "playing"],
                    [2, 2, "recording"],
                    [2, 3, "record pending"]
                ],
                [[0, 0, 1.235], [1, 1, 0.5]]
            ],
            [
                [
                    [0, 0, "playing"],
                    [0, 2, "queued"],
                    [1, 2, "playing"],
                    [2, 3, "recording"],
                    [2, 4, "record pending"]
                ],
                [[0, 0, 1.235], [1, 2, 0.5]]
            ],
            [
                [
                    [0, 2, "playing"],
                    [1, 3, "recording"],
                    [1, 4, "record pending"]
                ],
                [[0, 2, 0.5]]
            ]
        ])
    );

    // A snapshot that repeats a slot, or that belongs to another project, never reaches the script.
    view.stamp = session.stamp();
    view.active_slots = vec![
        SessionSlotView {
            track: session.track_id(0).unwrap(),
            scene: 0,
            state: SessionSlotState::Playing,
            position_beats: 0.0,
        },
        SessionSlotView {
            track: session.track_id(0).unwrap(),
            scene: 0,
            state: SessionSlotState::Queued,
            position_beats: 0.0,
        },
    ];
    assert!(matches!(
        run(&session, false, Some(&view)),
        Err(ScriptError::Input(_))
    ));
    view.active_slots.clear();
    view.stamp = ProjectSession::new(ProjectDocument::new()).stamp();
    assert!(matches!(
        run(&session, false, Some(&view)),
        Err(ScriptError::Input(_))
    ));
}
