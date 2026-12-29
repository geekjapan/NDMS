// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 clones a track with its slot player (EngineLifecycle.cpp:170), so no edit moves,
// restarts or stops a Session slot.

use serde_json::{Value, json};

use super::{notes, timeline};
use crate::{
    ArticulationAction, MidiEvent, MidiEventKind, MidiPlayer, MidiTimeline, SessionAudioSource,
};

type Events = Vec<(u64, MidiEvent)>;

/// Run in blocks that do not divide a beat, so that every later block starts between notes.
fn run(player: &mut MidiPlayer, timeline: &MidiTimeline, frames: u64) -> Events {
    let mut events = vec![];
    let end = player.position() + frames;
    while player.position() < end {
        let from = player.position();
        let block = (end - from).min(37) as u32;
        let emit = |mut event: MidiEvent| {
            let frame = from + u64::from(std::mem::take(&mut event.frame_offset));
            events.push((frame, event));
        };
        player
            .process_with_audio_segments(timeline, block, emit, |_| {}, |_, _, _| {}, |_| {})
            .unwrap();
    }
    events
}

fn on_track(events: &Events, track: usize) -> Events {
    (events.iter())
        .filter(|(_, event)| event.track == track)
        .map(|&(frame, event)| (frame, MidiEvent { track: 0, ..event }))
        .collect()
}

/// Pitches and frames only, because an inserted track renumbers every note.
fn edges(events: &Events) -> Vec<(u64, bool, u8)> {
    (notes(events).into_iter())
        .map(|(frame, on, pitch, _)| (frame, on, pitch))
        .collect()
}

fn melody(pitch: u8) -> Value {
    json!({"type":1, "sessionSlots":[
        {"scene":0, "lengthBeats":1.5, "notes":[
            {"pitch":pitch, "start":0.1, "length":0.3},
            {"pitch":pitch + 1, "start":0.7, "length":0.9}
        ]},
        {"scene":1, "lengthBeats":1, "quant":4, "notes":[{"pitch":pitch + 2, "start":0.25, "length":0.5}]}
    ]})
}

fn session() -> Value {
    json!({"launchQuant":0, "scenes":[{"index":0,"tempo":90},{"index":1}]})
}

#[test]
fn slots_launches_and_the_scene_clock_follow_their_tracks() {
    let other =
        json!({"type":1, "midiClips":[{"lengthBeats":8,"notes":[{"pitch":90,"length":7}]}]});
    let old = timeline(json!([melody(40), other, melody(60)]), session());
    let mut unedited = old.new_player();
    let mut edited = old.new_player();
    for player in [&mut unedited, &mut edited] {
        player.queue_scene(&old, 0).unwrap();
        run(player, &old, 777);
        // Launches at beat 4, after the edit.
        player.queue_slot(&old, 2, 1).unwrap();
    }
    let expected = run(&mut unedited, &old, 4000);

    // Delete the first track, move the last one to the front and add one between.
    let next = timeline(json!([melody(60), {"type":0}, other]), session());
    let previous = |track: usize| [Some(2), None, Some(1)][track];
    let mut prepared = next.new_player();
    assert!(edited.rebind_session_tracks(&old, &next, &mut prepared, previous));
    assert_eq!(edited.active_scene(), Some(0));
    assert_eq!(edited.pending_slot(0), Some(1));
    assert_eq!(edited.scene_bpm_override(), Some(90.0));
    let actual = run(&mut edited, &next, 4000);
    let melody = edges(&on_track(&expected, 2));
    assert!(
        melody.iter().any(|&(_, _, pitch)| pitch == 62),
        "{melody:?}"
    );
    let moved = edges(&on_track(&actual, 0));
    // The renumbered note that was sounding starts again at the edit. Nothing else changes.
    let restarted: Vec<_> = moved.iter().filter(|edge| !melody.contains(edge)).collect();
    assert_eq!(restarted, [&(777, true, 61)]);
    assert!(melody.iter().all(|edge| moved.contains(edge)), "{moved:?}");
}

#[test]
fn an_edit_behind_a_playing_slot_leaves_its_voices_alone() {
    let old = timeline(json!([melody(60), melody(40)]), session());
    let next = timeline(json!([melody(60), {"type":0}]), session());
    let mut unedited = old.new_player();
    let mut edited = old.new_player();
    for player in [&mut unedited, &mut edited] {
        player.queue_slot(&old, 0, 0).unwrap();
        run(player, &old, 777);
    }
    let previous = |track: usize| [Some(0), None][track];
    assert!(edited.rebind_session_tracks(&old, &next, &mut next.new_player(), previous));
    assert_eq!(
        on_track(&run(&mut edited, &next, 3000), 0),
        on_track(&run(&mut unedited, &old, 3000), 0)
    );
}

#[test]
fn a_deleted_slot_returns_its_track_to_the_arrangement() {
    let arrangement = json!([{"lengthBeats":8, "notes":[{"pitch":80, "length":8}]}]);
    let mut track = melody(60);
    track["midiClips"] = arrangement.clone();
    let old = timeline(json!([track]), session());
    let next = timeline(
        json!([{"type":1, "midiClips":arrangement}]),
        json!({"launchQuant":0}),
    );
    let mut player = old.new_player();
    player.queue_slot(&old, 0, 0).unwrap();
    run(&mut player, &old, 400);
    player.queue_slot(&old, 0, 1).unwrap();
    assert!(player.rebind_session_tracks(&old, &next, &mut next.new_player(), Some));
    assert!(!player.has_active_or_pending_slots());
    let events = run(&mut player, &next, 100);
    let releases = (events.iter()).filter(|(_, event)| event.kind == MidiEventKind::AllNotesOff);
    assert_eq!(
        releases.map(|(frame, _)| *frame).collect::<Vec<_>>(),
        [400],
        "{events:?}"
    );
    assert_eq!(edges(&events), [(400, true, 80)]);
}

#[test]
fn a_new_loop_length_keeps_the_time_since_the_launch() {
    let slot = |length: f64, looped: bool| {
        timeline(
            json!([{"type":0,"sessionSlots":[{"scene":0,"lengthBeats":length,"loop":looped,"audio":{}}]}]),
            json!({"launchQuant":0}),
        )
    };
    let old = slot(4.0, true);
    let mut player = old.new_player_with_audio();
    player.queue_slot(&old, 0, 0).unwrap();
    run(&mut player, &old, 1250);
    let shorter = slot(1.0, true);
    let mut prepared = shorter.new_player_with_audio();
    assert!(player.rebind_session_tracks(&old, &shorter, &mut prepared, Some));
    assert_eq!(player.active_slot_position(&shorter, 0), Some(0.5));
    assert_eq!(player.active_audio_slot_frame(&shorter, 0), Some((0, 250)));
    // A single pass that would already be over is silent.
    let once = slot(1.0, false);
    let mut prepared = once.new_player_with_audio();
    assert!(player.rebind_session_tracks(&shorter, &once, &mut prepared, Some));
    let mut sources = vec![];
    player
        .process_with_audio_segments(
            &once,
            10,
            |_| {},
            |_| {},
            |_, _, _| {},
            |segment| sources.push(segment.source),
        )
        .unwrap();
    assert_eq!(sources, [SessionAudioSource::Arrangement]);
}

#[test]
fn held_articulation_keys_move_with_their_track() {
    let track = |articulated: bool| {
        let mut track = json!({"type":1, "sessionSlots":[{"scene":0, "lengthBeats":8, "notes":[
            {"pitch":60, "length":4, "articulation":3}
        ]}]});
        if articulated {
            track["articulationMap"] = json!({
                "format":"nota-articulation-map", "version":1,
                "articulations":[{"id":3, "trigger":"momentary", "actions":[
                    {"kind":"keyswitch", "data1":30, "data2":127}
                ]}]
            });
        }
        track
    };
    let keys = |events: &Events| -> Vec<(u64, usize, bool)> {
        (events.iter())
            .filter_map(|&(frame, event)| match event.kind {
                MidiEventKind::ArticulationAction(ArticulationAction::KeyOn { .. }) => {
                    Some((frame, event.track, true))
                }
                MidiEventKind::ArticulationAction(ArticulationAction::KeyOff { .. }) => {
                    Some((frame, event.track, false))
                }
                _ => None,
            })
            .collect()
    };
    let old = timeline(json!([track(true), {"type":0}]), json!({"launchQuant":0}));
    for (articulated, released) in [(true, 2000), (false, 100)] {
        let next = timeline(
            json!([{"type":0}, track(articulated)]),
            json!({"launchQuant":0}),
        );
        let mut player = old.new_player();
        player.queue_slot(&old, 0, 0).unwrap();
        assert_eq!(keys(&run(&mut player, &old, 100)), [(0, 0, true)]);
        let previous = |track: usize| Some(1 - track);
        assert!(player.rebind_session_tracks(&old, &next, &mut next.new_player(), previous));
        assert_eq!(keys(&run(&mut player, &next, 3000)), [(released, 1, false)]);
    }
}

#[test]
fn a_playing_slot_continues_when_the_first_audio_track_arrives_or_leaves() {
    // The engine prepares the audio part of the player only for a project that has audio.
    let keys = || {
        json!({"type":1, "sessionSlots":[{"scene":0, "lengthBeats":1, "notes":[
            {"pitch":60, "start":0, "length":0.5}
        ]}]})
    };
    let plain = timeline(json!([keys()]), json!({"launchQuant":0}));
    let audio = timeline(
        json!([{"type":0,"sessionSlots":[{"scene":0,"lengthBeats":1,"audio":{}}]}, keys()]),
        json!({"launchQuant":0}),
    );
    let mut alone = plain.new_player();
    alone.queue_slot(&plain, 0, 0).unwrap();
    let expected = edges(&run(&mut alone, &plain, 3000));

    let mut player = plain.new_player();
    player.queue_slot(&plain, 0, 0).unwrap();
    let mut events = run(&mut player, &plain, 600);
    let mut prepared = audio.new_player_with_audio();
    assert!(player.rebind_session_tracks(&plain, &audio, &mut prepared, |t| t.checked_sub(1)));
    events.extend(run(&mut player, &audio, 1100));
    player.queue_slot(&audio, 0, 0).unwrap();
    events.extend(run(&mut player, &audio, 100));
    let mut prepared = plain.new_player();
    assert!(player.rebind_session_tracks(&audio, &plain, &mut prepared, |t| Some(t + 1)));
    events.extend(run(&mut player, &plain, 1200));
    assert_eq!(edges(&events), expected);
}
