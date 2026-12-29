// SPDX-License-Identifier: AGPL-3.0-only

//! What keeps sounding when the tempo changes.
//!
//! Nota shares every device and delay line with the edited graph (core/EngineLifecycle.cpp,
//! `cloneTrack` 166-219) and keeps the sample of the playhead (core/Transport.h, `setBpm` 47-59).
//! A flat tempo sends no release. A changed Tempo lane ends the notes and starts those under a
//! rolling playhead again (render/RenderBlockLoop.cpp 396-499), but the effects still ring.

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_realtime::{AudioEndpoint, Control};
use serde_json::Value;

use super::edit_continuity::{EDIT_AT, Song, first_difference, ids, launch, render};
use super::*;

const BLOCK: usize = 128;
/// The next note of `Song` in its own tempo, 3 beats at 120 BPM.
const NEXT_NOTE: usize = 72_000;

/// These states do not follow the beat, so the tempo must not be heard before the next note.
const STATES: [&str; 9] = [
    "voices",
    "instrument rack voices",
    "reverb and delay",
    "compressor envelope",
    "compensation delay",
    "return reverb",
    "Master insert",
    "envelope modulator",
    "articulated voices",
];

fn at_tempo(document: &ProjectDocument, bpm: f64) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    document.with_manifest(manifest).unwrap()
}

/// A constant tempo from the first beat, but on a lane.
fn on_a_lane(document: &ProjectDocument, bpm: f64) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    let points = json!([{"beat": 0.0, "value": bpm, "curve": 0.0}]);
    manifest["master"]["automation"] = json!([{"target": 6, "points": points}]);
    document.with_manifest(manifest).unwrap()
}

/// Play the song up to the edit, with the slots of its second scene beside the Arrangement.
fn start(document: &ProjectDocument) -> (Control, AudioEndpoint) {
    let (mut control, mut audio) = connect(Renderer::prepare(document, RATE).unwrap(), FIRST);
    control.play();
    render(&mut audio, BLOCK);
    launch(&mut control, document);
    render(&mut audio, EDIT_AT - BLOCK);
    (control, audio)
}

fn map(old: &ProjectDocument, next: &ProjectDocument) -> GraphMap {
    GraphMap::new(ids(old).of(old), ids(next).of(next))
}

/// Publish `next`, render its first block without touching the heap, and `after` frames in all.
fn through(
    (control, audio): (&mut Control, &mut AudioEndpoint),
    (next, map): (Renderer, GraphMap),
    after: usize,
) -> Vec<[f32; 2]> {
    let stamp = revision(control.requested_stamp().revision + 1);
    control.publish_edit(stamp, next, map).unwrap();
    let mut pcm = vec![[0.0; 2]; BLOCK];
    assert_eq!(memory_operations(|| audio.process(&mut pcm)), (0, 0));
    assert_eq!(control.snapshot().stamp, stamp);
    pcm.extend(render(audio, after - BLOCK));
    let snapshot = control.snapshot();
    assert!(!snapshot.faulted && !snapshot.render_faulted);
    pcm
}

/// Play one document, and the other one after `EDIT_AT` frames.
fn through_edit(old: &ProjectDocument, next: &ProjectDocument, after: usize) -> Vec<[f32; 2]> {
    let (mut control, mut audio) = start(old);
    let renderer = Renderer::prepare(next, RATE).unwrap();
    through(
        (&mut control, &mut audio),
        (renderer, map(old, next)),
        after,
    )
}

fn peak(pcm: &[[f32; 2]]) -> f32 {
    pcm.iter().flatten().fold(0.0, |peak, s| peak.max(s.abs()))
}

fn plain(document: &ProjectDocument, after: usize) -> Vec<[f32; 2]> {
    let (_control, mut audio) = start(document);
    let pcm = render(&mut audio, after);
    assert!(peak(&pcm) > 1e-3);
    pcm
}

fn states() -> Vec<(&'static str, ProjectDocument)> {
    let mut states = Song::new().states();
    states.retain(|(name, _)| STATES.contains(name));
    for (_, song) in &mut states {
        // A Delay that counts milliseconds.
        let mut manifest = song.manifest().clone();
        let tracks = manifest["tracks"].as_array_mut().unwrap().iter_mut();
        let rows = tracks.filter_map(|track| track.get_mut("devices")?.as_array_mut());
        for device in rows.flatten() {
            if device["builtinKind"] == 3 {
                device["params"] = json!([0.0]);
            }
        }
        *song = song.with_manifest(manifest).unwrap();
    }
    assert_eq!(states.len(), STATES.len());
    states
}

fn with_tracks(tracks: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion":39,"sceneCount":2,"transport":{"bpm":120},
            "session":{"launchQuant":0},"master":{},"tracks":tracks}),
        )
        .unwrap()
}

fn clip(notes: Value) -> Value {
    json!([{"startBeat":0.0,"lengthBeats":16.0,"notes":notes}])
}

#[test]
fn f0075_voices_tails_and_delay_lines_play_on_through_a_tempo_change() {
    let mut failures = Vec::new();
    for (name, old) in states() {
        let expected = plain(&old, NEXT_NOTE - EDIT_AT);
        for bpm in [90.0, 121.0] {
            // A faster tempo brings the next note forward.
            let until = NEXT_NOTE.min((3.0 * 60.0 / bpm * f64::from(RATE)) as usize) - EDIT_AT;
            let actual = through_edit(&old, &at_tempo(&old, bpm), until / BLOCK * BLOCK);
            if let Some(frame) = first_difference(&actual, &expected) {
                failures.push(format!("{name} | {bpm} BPM | frame {frame}"));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Nota handles a new Tempo lane like a jump to the place where the playhead already is.
#[test]
fn f0075_a_changed_tempo_lane_starts_the_notes_again_and_leaves_the_effects() {
    let mut failures = Vec::new();
    for (name, old) in states() {
        let (mut control, mut audio) = start(&old);
        control.seek(EDIT_AT as u64);
        let expected = render(&mut audio, 200 * BLOCK);
        let actual = through_edit(&old, &on_a_lane(&old, 120.0), 200 * BLOCK);
        if let Some(frame) = first_difference(&actual, &expected) {
            failures.push(format!("{name} | frame {frame}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A held tempo keeps the beat, so the playhead lands on another frame
/// (core/Transport.cpp 28-46).
#[test]
fn f0075_voices_play_on_while_a_tempo_is_held() {
    let old = with_tracks(json!([
        {"type":1,"name":"a","instrument":{"kind":0},"devices":[{"builtinKind":2}],
            "midiClips":clip(json!([{"pitch":60,"length":3.0},{"pitch":64,"length":16.0}]))}
    ]));
    let expected = plain(&old, NEXT_NOTE - EDIT_AT);
    let next = at_tempo(&old, 90.0);
    let (mut control, mut audio) = start(&old);
    let mut renderer = Renderer::prepare(&next, RATE).unwrap();
    renderer.hold_tempo(true);
    let edit = (renderer, map(&old, &next));
    let actual = through((&mut control, &mut audio), edit, NEXT_NOTE - EDIT_AT);
    assert_eq!(first_difference(&actual, &expected), None);
    // The note that ends at beat 3 ends there on the slower clock.
    let beat = EDIT_AT as f64 / 24_000.0;
    let landed = (beat * 32_000.0).round() as u64;
    assert_eq!(
        control.snapshot().position,
        landed + (NEXT_NOTE - EDIT_AT) as u64
    );
    let left = 96_000 - control.snapshot().position as usize;
    let mut whole = with_tracks(json!([
        {"type":1,"name":"a","instrument":{"kind":0},"devices":[{"builtinKind":2}],
            "midiClips":clip(json!([{"pitch":60,"length":4.0},{"pitch":64,"length":16.0}]))}
    ]));
    whole = at_tempo(&whole, 120.0);
    let longer = plain(&whole, NEXT_NOTE - EDIT_AT + left + 40 * BLOCK);
    let rest = render(&mut audio, left + 40 * BLOCK);
    let ends = first_difference(&rest, &longer[NEXT_NOTE - EDIT_AT..]).unwrap();
    assert!((left..left + BLOCK).contains(&ends), "{ends} is not {left}");
}

/// Nota forgets the release of a note that the playhead jumps out of, and starts no note that it
/// jumps into (render/RenderMidiAndSynth.cpp 140-155). A note that nothing ends would sound until
/// the transport stops, so NDMS ends it.
#[test]
fn f0075_a_note_that_the_tempo_jumps_out_of_ends() {
    let tracks = |slots: bool| {
        let mut tracks = json!([
            {"type":1,"name":"a","volume":0.5,"instrument":{"kind":0},"midiClips":clip(json!([
                {"pitch":60,"length":3.0},{"pitch":72,"start":3.5,"length":4.0}]))}
        ]);
        if slots {
            tracks.as_array_mut().unwrap().push(json!(
                {"type":1,"name":"b","volume":0.0,"instrument":{"kind":0},"sessionSlots":[
                    {"scene":1,"lengthBeats":4.0,"notes":[{"pitch":60,"length":4.0}]}]}));
        }
        with_tracks(tracks)
    };
    for slots in [false, true] {
        let old = tracks(slots);
        // Beat 2.13 becomes beat 4.27.
        let pcm = through_edit(&old, &at_tempo(&old, 240.0), 300 * BLOCK);
        assert!(peak(&pcm[..BLOCK]) > 1e-3);
        assert!(peak(&pcm[200 * BLOCK..]) < 1e-6, "slots {slots}");
    }
}

/// A slot keeps its phase, and the Arrangement of the other tracks plays on beside it.
#[test]
fn f0075_session_slots_and_the_tracks_beside_them_play_on() {
    let held = |pitch: u8| json!([{"pitch":pitch,"length":16.0}]);
    let tracks = |controller: &str| {
        with_tracks(json!([
            {"type":1,"name":"slot","volume":0.5,"instrument":{"kind":0},
                "devices":[{"builtinKind":2}],
                "sessionSlots":[{"scene":1,"lengthBeats":16.0,"notes":held(60)}]},
            {"type":1,"name":controller,"volume":0.5,"instrument":{"kind":0},
                "midiClips":clip(held(64))}
        ]))
    };
    let old = tracks("beside");
    let expected = plain(&old, 200 * BLOCK);
    for bpm in [90.0, 121.0, 60.0] {
        let actual = through_edit(&old, &at_tempo(&old, bpm), 200 * BLOCK);
        assert_eq!(first_difference(&actual, &expected), None, "{bpm} BPM");
    }
    // A lane does not release the slot either (render/RenderBlockLoop.cpp 428-441).
    let (mut control, mut audio) = start(&old);
    control.seek(EDIT_AT as u64);
    let expected = render(&mut audio, 200 * BLOCK);
    let actual = through_edit(&old, &on_a_lane(&old, 120.0), 200 * BLOCK);
    assert_eq!(first_difference(&actual, &expected), None);
}

/// Only a rolling transport releases notes for a changed lane (render/RenderBlockLoop.cpp 404).
#[test]
fn f0075_a_tempo_edit_in_a_stopped_song_leaves_held_keys_and_tails() {
    let old = with_tracks(json!([
        {"type":1,"name":"a","instrument":{"kind":0},"devices":[{"builtinKind":2}]}
    ]));
    let key = LiveMidiEvent::new(MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: LiveMidiKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 0.8,
        },
    });
    let hold = || {
        let (mut control, mut audio) = connect(Renderer::prepare(&old, RATE).unwrap(), FIRST);
        control.seek(EDIT_AT as u64);
        control.enqueue_live_midi(FIRST, &[key]).unwrap();
        render(&mut audio, 40 * BLOCK);
        (control, audio)
    };
    let (_control, mut audio) = hold();
    let expected = render(&mut audio, 100 * BLOCK);
    assert!(peak(&expected) > 1e-3);
    for next in [at_tempo(&old, 90.0), on_a_lane(&old, 90.0)] {
        let (mut control, mut audio) = hold();
        let edit = (Renderer::prepare(&next, RATE).unwrap(), map(&old, &next));
        let actual = through((&mut control, &mut audio), edit, 100 * BLOCK);
        assert_eq!(first_difference(&actual, &expected), None);
        assert_eq!(control.snapshot().position, EDIT_AT as u64);
    }
}

/// The playhead lands past the end of its loop, so it goes to the start of the loop at once
/// (render/RenderBlockLoop.cpp 541-560).
#[test]
fn f0075_a_tempo_that_passes_the_loop_end_leaves_no_voice_behind() {
    let looped = |bpm: f64| {
        let song = with_tracks(json!([
            {"type":1,"name":"a","instrument":{"kind":0},"midiClips":clip(json!([
                {"pitch":60,"start":0.0,"length":0.5},{"pitch":64,"start":2.0,"length":1.0}]))}
        ]));
        let mut manifest = at_tempo(&song, bpm).manifest().clone();
        manifest["transport"]["loopOn"] = json!(true);
        manifest["transport"]["loopStart"] = json!(1.0);
        manifest["transport"]["loopEnd"] = json!(3.5);
        song.with_manifest(manifest).unwrap()
    };
    // Beat 2.13 becomes beat 4.27. Beat 1 is frame 12,000 at 240 BPM.
    let actual = through_edit(&looped(120.0), &looped(240.0), 300 * BLOCK);
    let (mut control, mut audio) = connect(Renderer::prepare(&looped(240.0), RATE).unwrap(), FIRST);
    control.seek(12_000);
    control.play();
    let expected = render(&mut audio, 300 * BLOCK);
    assert!(peak(&expected) > 1e-3);
    assert_eq!(first_difference(&actual, &expected), None);
}
