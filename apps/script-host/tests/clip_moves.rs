// SPDX-License-Identifier: AGPL-3.0-only
// F2213: a script reads the clips and lanes that move_clip leaves in the song.

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::io::Write;
use std::path::Path;

use ndms_project::{PreparedAudio, ProjectDocument, StreamedAudio};
use ndms_scripts::{Cancellation, Fingerprint, RunResult, ScriptError, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

fn run(session: &mut ProjectSession, source: &str) -> Result<RunResult, ScriptError> {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host.execute(host.prepare(session, source, json!({})).unwrap(), &cancel)?;
    host.commit(session, staged, &cancel)
}

/// Everything a script can read about the first track's clips and lanes.
const READ: &str = r#"
    const read = trackId => ({
        clips: nota.get_overview().tracks.find(t => t.id === trackId).clips,
        notes: nota.get_overview().tracks.find(t => t.id === trackId).clips
            .filter(c => c.isMidi).map(c => nota.get_clip_notes({trackId, clipIndex: c.index})),
        lanes: nota.list_automation({trackId}).map(lane =>
            [lane.pointCount, nota.get_automation_points({trackId, laneIndex: lane.index})]),
    });
"#;

/// What the script saw in its own run must be what a new run reads after the edits are applied.
fn moves_read_back(session: &mut ProjectSession, moves: &[(usize, f64)]) -> Value {
    let moves = json!(moves);
    let seen = run(
        session,
        &format!(
            "tool({{can: 'change', run() {{
                {READ}
                const trackId = nota.get_overview().tracks[0].id;
                for (const [clipIndex, newStartBeat] of {moves})
                    nota.move_clip({{trackId, clipIndex, newStartBeat}});
                return read(trackId);
            }}}})"
        ),
    )
    .unwrap()
    .result;
    let read = run(
        session,
        &format!("tool({{run() {{ {READ} return read(nota.get_overview().tracks[0].id); }}}})"),
    )
    .unwrap()
    .result;
    assert_eq!(seen, read);
    seen
}

fn midi_song(locked: bool) -> ProjectSession {
    let note =
        |pitch, start, length| json!({"pitch":pitch,"start":start,"length":length,"velocity":0.5});
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["transport"]["automationLock"] = json!(locked);
    data["tracks"] = json!([{
        "type":1,
        "midiClips":[
            {"name":"A","startBeat":0,"lengthBeats":4,"active":true,"notes":[note(60, 1., 1.)]},
            {"name":"B","startBeat":8,"lengthBeats":8,"active":true,"clipSourceId":4,
             "notes":[note(61, 0., 6.), note(62, 7., 1.)],
             "controllers":[{"ctl":64,"beats":[0.,4.],"values":[1.,0.]}]},
            {"name":"C","startBeat":20,"lengthBeats":8,"active":true,"notes":[note(63, 0.5, 0.5)],
             "loop":{"begin":0,"end":2,"offset":0.5,"duration":8}}
        ],
        "automation":[
            {"target":0,"points":[
                {"beat":1,"value":0.25,"curve":0.5},{"beat":2,"value":0.3},{"beat":2,"value":0.4},
                {"beat":9,"value":0.5},{"beat":11,"value":0.6},{"beat":21,"value":0.7}]},
            {"target":1,"points":[{"beat":12,"value":0.4}]}
        ]
    }]);
    ProjectSession::new(doc.with_manifest(data).unwrap())
}

#[test]
fn f2213_a_script_reads_the_midi_clips_cut_by_a_move_and_the_automation_that_follows() {
    let mut session = midi_song(false);
    let before = session.document().manifest().clone();
    // A lands inside B. Index 2 is then C, and A is the last clip.
    let seen = moves_read_back(&mut session, &[(0, 10.)]);
    let names = |seen: &Value| -> Vec<Value> {
        let clips = seen["clips"].as_array().unwrap();
        clips
            .iter()
            .map(|clip| json!([clip["name"], clip["startBeat"], clip["lengthBeats"]]))
            .collect()
    };
    assert_eq!(
        names(&seen),
        [
            json!(["B", 8, 2]),
            json!(["B", 14, 2]),
            json!(["C", 20, 8]),
            json!(["A", 10, 4])
        ]
    );
    assert_eq!(
        seen["lanes"][0],
        json!([5, [
            {"beat":9,"value":0.5,"curve":0},{"beat":11,"value":0.25,"curve":0.5},
            {"beat":12,"value":0.3,"curve":0},{"beat":12,"value":0.4,"curve":0},
            {"beat":21,"value":0.7,"curve":0}
        ]])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // Several moves in one run: into the loop, past every clip, and onto beat zero.
    let seen = moves_read_back(&mut session, &[(0, 22.), (0, 40.), (1, -4.)]);
    assert_eq!(seen["clips"].as_array().unwrap().len(), 4);
}

#[test]
fn f2213_a_script_leaves_locked_lanes_in_place() {
    let mut session = midi_song(true);
    let lanes = session.document().manifest()["tracks"][0]["automation"].clone();
    moves_read_back(&mut session, &[(0, 10.)]);
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        lanes
    );
}

/// Four seconds of silent mono audio at 48 kHz.
fn asset() -> PreparedAudio {
    let bytes = 192_000_u32 * 2;
    let mut wav = tempfile::tempfile().unwrap();
    wav.write_all(b"RIFF").unwrap();
    wav.write_all(&(36 + bytes).to_le_bytes()).unwrap();
    wav.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0").unwrap();
    wav.write_all(&48_000_u32.to_le_bytes()).unwrap();
    wav.write_all(&96_000_u32.to_le_bytes()).unwrap();
    wav.write_all(b"\x02\0\x10\0data").unwrap();
    wav.write_all(&bytes.to_le_bytes()).unwrap();
    wav.write_all(&vec![0; bytes as usize]).unwrap();
    StreamedAudio::stage_wav(wav).unwrap().decode().unwrap()
}

fn audio_song(tempo: Value, known: bool) -> ProjectSession {
    let asset = asset();
    let sample = asset.path().to_str().unwrap().to_owned();
    let doc = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap();
    let mut data = doc.manifest().clone();
    data["transport"]["bpm"] = json!(120.);
    data["master"]["automation"] = tempo;
    let clip = |name: &str, start: f64, frames: u64| json!({"name":name,"startBeat":start,"sample":sample,"sourceOffsetFrames":0,"lengthFrames":frames});
    let mut held = clip("C", 20., 24_000);
    if !known {
        held["retainedTiming"] = json!({"startSeconds":10.,"endSeconds":10.5});
    }
    data["tracks"] = json!([{"type":0,
        "audioClips":[clip("A", 0., 48_000), clip("B", 4., 144_000), held],
        "automation":[{"target":0,"points":[{"beat":1,"value":0.25},{"beat":7,"value":0.5}]}]
    }]);
    ProjectSession::new(doc.with_manifest(data).unwrap())
}

#[test]
fn f2213_a_script_reads_the_audio_clips_cut_by_a_move_at_any_tempo() {
    let curve = json!([{"target":6,"points":[{"beat":0,"value":120},{"beat":8,"value":60}]}]);
    for tempo in [json!([]), curve] {
        let mut session = audio_song(tempo, true);
        let seen = moves_read_back(&mut session, &[(0, 6.), (1, 16.)]);
        let clips = seen["clips"].as_array().unwrap();
        assert_eq!(clips.len(), 4);
        assert_eq!(clips[3]["name"], "B");
        assert_eq!(clips[3]["startBeat"], 16);
    }
}

#[test]
fn f2213_a_move_the_snapshot_cannot_follow_still_applies_and_asks_for_a_new_run() {
    let source = |after: &str| {
        format!(
            "tool({{can: 'change', run() {{
                const trackId = nota.get_overview().tracks[0].id;
                nota.move_clip({{trackId, clipIndex: 0, newStartBeat: 6}});
                {after}
            }}}})"
        )
    };
    let mut session = audio_song(json!([]), false);
    let before = session.document().manifest().clone();
    let error = run(
        &mut session,
        &source("nota.move_clip({trackId, clipIndex: 1, newStartBeat: 9});"),
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("new script run"), "{error}");
    assert_eq!(session.document().manifest(), &before);
    run(&mut session, &source("")).unwrap();
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips.as_array().unwrap().len(), 4);
    assert_eq!(clips[3]["name"], "A");
}

#[test]
fn f2213_a_script_trims_audio_and_places_audio_slots_like_the_owner() {
    let curve = json!([{"target":6,"points":[{"beat":0,"value":120},{"beat":8,"value":60}]}]);
    for tempo in [json!([]), curve] {
        let mut session = audio_song(tempo, true);
        let before = session.document().manifest().clone();
        let seen = run(
            &mut session,
            &format!(
                "tool({{can: 'change', run() {{
                    {READ}
                    const trackId = nota.get_overview().tracks[0].id;
                    nota.trim_clip({{trackId, clipIndex: 1, newStartBeat: 4.5, newLengthBeats: 1}});
                    if (!nota.arrangement_clip_to_session({{trackId, clipIndex: 2, scene: 2}})) throw Error('slot');
                    const placed = nota.session_slot_to_arrangement({{trackId, scene: 2, startBeat: -1}});
                    nota.move_clip({{trackId, clipIndex: 0, newStartBeat: 30}});
                    return [placed, read(trackId)];
                }}}})"
            ),
        )
        .unwrap()
        .result;
        assert_eq!(seen[0], 3);
        let read = run(
            &mut session,
            &format!("tool({{run() {{ {READ} return read(nota.get_overview().tracks[0].id); }}}})"),
        )
        .unwrap()
        .result;
        assert_eq!(seen[1], read);
        let clips = session.document().manifest()["tracks"][0]["audioClips"]
            .as_array()
            .unwrap();
        let rows = clips
            .iter()
            .map(|clip| {
                (
                    clip["name"].as_str().unwrap(),
                    clip["startBeat"].as_f64().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(rows, [("B", 4.5), ("C", 20.), ("C", 0.), ("A", 30.)]);
        assert_eq!(clips[1]["lengthFrames"], clips[2]["lengthFrames"]);
        assert_ne!(clips[0]["sourceOffsetFrames"], json!(0));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f2213_an_audio_trim_past_the_recording_leaves_the_project_untouched() {
    let mut session = audio_song(json!([]), true);
    let before = session.document().manifest().clone();
    let source = "tool({can: 'change', run() {
        const trackId = nota.get_overview().tracks[0].id;
        nota.trim_clip({trackId, clipIndex: 0, newStartBeat: 0, newLengthBeats: 100});
    }})";
    assert!(run(&mut session, source).is_err());
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f2213_a_script_consolidates_audio_and_midi_tracks_like_the_owner() {
    // MidiTools.cs:118-126, ClipRangeOps.cpp:603-705
    let curve = json!([{"target":6,"points":[{"beat":0,"value":120},{"beat":8,"value":60}]}]);
    for (tempo, warp) in [(json!([]), false), (json!([]), true), (curve, false)] {
        let mut session = audio_song(tempo, true);
        let mut data = session.document().manifest().clone();
        if warp {
            let clip = &mut data["tracks"][0]["audioClips"][1];
            clip["warpEnabled"] = json!(1);
            clip["warpMarkers"] = json!([{"src":0,"beat":0},{"src":144_000,"beat":6}]);
        }
        data["tracks"].as_array_mut().unwrap().extend([
            json!({"type":1,"midiClips":[
                {"startBeat":0,"lengthBeats":4,"active":true,"notes":[{"pitch":60,"start":2,"length":1}]}
            ]}),
            json!({"type":2,"name":"Return"}),
        ]);
        session = ProjectSession::new(session.document().with_manifest(data).unwrap());
        session.set_render_sample_rate(Some(44_100));
        let before = session.document().manifest().clone();
        let seen = run(
            &mut session,
            &format!(
                "tool({{can: 'change', run() {{
                    {READ}
                    const ids = nota.get_overview().tracks.map(track => track.id);
                    const empty = nota.consolidate_clips({{trackIds: [ids[0], 9999], startBeat: 12, endBeat: 18}});
                    const placed = nota.consolidate_clips({{trackIds: [...ids, 9999], startBeat: 1, endBeat: 6}});
                    nota.move_clip({{trackId: ids[0], clipIndex: placed[0].clipIndex, newStartBeat: 30}});
                    return [empty, placed.map(place => [ids.indexOf(place.trackId), place.clipIndex]),
                        read(ids[0]), read(ids[1])];
                }}}})"
            ),
        )
        .unwrap()
        .result;
        assert_eq!(seen[0], json!([]));
        assert_eq!(seen[1], json!([[0, 3], [1, 1]]));
        let read = run(
            &mut session,
            &format!(
                "tool({{run() {{ {READ} return nota.get_overview().tracks.slice(0, 2).map(t => read(t.id)); }}}})"
            ),
        )
        .unwrap()
        .result;
        assert_eq!(json!([seen[2], seen[3]]), read);
        let clips = session.document().manifest()["tracks"][0]["audioClips"]
            .as_array()
            .unwrap();
        let merged = &clips[3];
        assert_eq!(
            [&merged["name"], &merged["startBeat"]],
            [&json!("A"), &json!(30.)]
        );
        assert_eq!(merged["warpEnabled"].as_i64().unwrap_or(0) != 0, warp);
        assert_eq!(merged["warpBeats"].as_f64(), warp.then_some(5.));
        let sample = Path::new(merged["sample"].as_str().unwrap());
        let (audio, _) = session.document().resident_sample(sample).unwrap();
        assert_eq!(audio.sample_rate, 44_100);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn f2213_a_script_leaves_audio_whose_length_the_snapshot_lacks() {
    let mut session = audio_song(json!([]), false);
    let before = session.document().manifest().clone();
    let source = |end: f64| {
        format!(
            "tool({{can: 'change', run() {{
                const trackId = nota.get_overview().tracks[0].id;
                nota.consolidate_clips({{trackIds: [trackId], startBeat: 1, endBeat: {end}}});
            }}}})"
        )
    };
    let error = run(&mut session, &source(6.)).err().unwrap();
    assert!(error.to_string().contains("clip lengths"), "{error}");
    assert_eq!(session.document().manifest(), &before);
}
