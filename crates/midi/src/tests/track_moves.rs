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
            // The engine resolves each event like this before it reaches an instrument.
            events.push((frame, timeline.playback_event(event)));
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
    let mut next = timeline(json!([melody(60), {"type":0}, other]), session());
    let previous = |track: usize| [Some(2), None, Some(1)][track];
    let mut prepared = next.new_player();
    assert!(edited.rebind_session_tracks(&old, &mut next, &mut prepared, previous, Some));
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
    // Nota ends a note by its pitch, so a new number does not restart it
    // (EngineLifecycle.cpp:170).
    assert_eq!(moved, melody);
}

/// The note edges of a track with each ID replaced by the order in which it started.
fn voices(events: &Events, track: usize) -> Vec<(u64, bool, u8, usize)> {
    let mut started = vec![];
    (notes(&on_track(events, track)).into_iter())
        .map(|(frame, on, pitch, id)| {
            if on {
                started.push(id);
            }
            let voice = started.iter().rposition(|&start| start == id).unwrap();
            (frame, on, pitch, voice)
        })
        .collect()
}

#[test]
fn repeated_edits_end_the_notes_that_started_before_them() {
    let slot = |pitch: u8| {
        json!({"type":1, "sessionSlots":[{"scene":0, "lengthBeats":2, "notes":[
            {"pitch":pitch, "start":0, "length":1.9},
            {"pitch":pitch + 1, "start":0.1, "length":1.7}
        ]}]})
    };
    let filler = |count: usize| {
        let notes: Vec<_> = (0..count)
            .map(|_| json!({"pitch":90, "length":1}))
            .collect();
        json!({"type":1, "sessionSlots":[{"scene":1, "lengthBeats":1, "notes":notes}]})
    };
    let song = |count: usize| timeline(json!([filler(count), slot(40), slot(60)]), session());
    let first = song(0);
    let mut unedited = first.new_player();
    let mut edited = first.new_player();
    for player in [&mut unedited, &mut edited] {
        player.queue_scene(&first, 0).unwrap();
    }
    let expected = run(&mut unedited, &first, 777 + 5 * 333);
    let mut actual = run(&mut edited, &first, 777);
    // Each count moves the numbers of both slots, first onto each other's and later back.
    let mut old = first;
    for count in [2, 1, 4, 0, 3] {
        let mut next = song(count);
        let mut prepared = next.new_player();
        assert!(edited.rebind_session_tracks(&old, &mut next, &mut prepared, Some, Some));
        old = next;
        actual.extend(run(&mut edited, &old, 333));
    }
    for track in [1, 2] {
        assert_eq!(voices(&actual, track), voices(&expected, track), "{track}");
    }
}

#[test]
fn a_note_edit_on_another_track_keeps_held_switches_and_notes() {
    // Nota sends no switch for an edit (RenderMidiAndSynth.cpp 1229-1248).
    let articulated = |pitch: u8| {
        json!({"type":1,
            "articulationMap":{"format":"nota-articulation-map","version":1,"articulations":[
                {"id":3,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","data1":pitch,"data2":127},
                    {"kind":"keyswitch","data1":pitch + 1,"data2":127}]}]},
            "midiClips":[{"lengthBeats":8,"notes":[{"pitch":60,"length":4,"articulation":3}]}]})
    };
    let other = |count: u8| {
        let notes: Vec<_> = (0..count)
            .map(|n| json!({"pitch":70 + n,"length":1}))
            .collect();
        json!({"type":1,"midiClips":[{"lengthBeats":8,"notes":notes}]})
    };
    let song = |count, pitch| timeline(json!([other(count), articulated(pitch)]), session());
    let arrangement = |timeline: &MidiTimeline, range: std::ops::Range<u64>| -> Events {
        let mut events = vec![];
        let frames = (range.end - range.start) as u32;
        timeline.arrangement_track_events(1, range.start, frames, |event| {
            let frame = range.start + u64::from(event.frame_offset);
            let event = timeline.playback_event(event);
            events.push((
                frame,
                MidiEvent {
                    frame_offset: 0,
                    ..event
                },
            ));
        });
        events
    };
    let old = song(1, 24);
    let started = arrangement(&old, 0..1);
    let ends = arrangement(&old, 100..5000);
    let mut previous = old.new_player();
    let mut same = song(3, 24);
    let mut player = same.new_player();
    let mut reconcile = |next: &mut MidiTimeline, player: &mut MidiPlayer| {
        let handover = crate::Handover::at(100, 0.0);
        player.reconcile_arrangement(next, &mut previous, &old, handover, 512, (Some, |_| true))
    };
    assert!(reconcile(&mut same, &mut player));
    assert_eq!(player.note_edit_events(1, 100).count(), 0);
    assert_eq!(arrangement(&same, 100..5000), ends);

    // A map with other keys never lets the old ones go, so the edit does.
    let mut moved = song(3, 30);
    let mut player = moved.new_player();
    assert!(reconcile(&mut moved, &mut player));
    let mut let_go: Vec<_> = player
        .note_edit_events(1, 100)
        .map(|event| event.kind)
        .collect();
    let_go.sort_by_key(|kind| format!("{kind:?}"));
    let mut pressed: Vec<_> = (started.iter())
        .filter_map(|(_, event)| match event.kind {
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOn { pitch, note_id, .. },
                addressed,
            } => Some(MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { pitch, note_id },
                addressed,
            }),
            _ => None,
        })
        .collect();
    pressed.sort_by_key(|kind| format!("{kind:?}"));
    assert_eq!(pressed.len(), 2);
    assert_eq!(let_go, pressed);
}

#[test]
fn an_edit_behind_a_playing_slot_leaves_its_voices_alone() {
    let old = timeline(json!([melody(60), melody(40)]), session());
    let mut next = timeline(json!([melody(60), {"type":0}]), session());
    let mut unedited = old.new_player();
    let mut edited = old.new_player();
    for player in [&mut unedited, &mut edited] {
        player.queue_slot(&old, 0, 0).unwrap();
        run(player, &old, 777);
    }
    let previous = |track: usize| [Some(0), None][track];
    let mut prepared = next.new_player();
    assert!(edited.rebind_session_tracks(&old, &mut next, &mut prepared, previous, Some));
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
    let mut next = timeline(
        json!([{"type":1, "midiClips":arrangement}]),
        json!({"launchQuant":0}),
    );
    let mut player = old.new_player();
    player.queue_slot(&old, 0, 0).unwrap();
    run(&mut player, &old, 400);
    player.queue_slot(&old, 0, 1).unwrap();
    let mut prepared = next.new_player();
    assert!(player.rebind_session_tracks(&old, &mut next, &mut prepared, Some, Some));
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
    let mut shorter = slot(1.0, true);
    let mut prepared = shorter.new_player_with_audio();
    assert!(player.rebind_session_tracks(&old, &mut shorter, &mut prepared, Some, Some));
    assert_eq!(player.active_slot_position(&shorter, 0), Some(0.5));
    assert_eq!(player.active_audio_slot_frame(&shorter, 0), Some((0, 250)));
    // A single pass that would already be over is silent.
    let mut once = slot(1.0, false);
    let mut prepared = once.new_player_with_audio();
    assert!(player.rebind_session_tracks(&shorter, &mut once, &mut prepared, Some, Some));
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
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOn { .. },
                    ..
                } => Some((frame, event.track, true)),
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOff { .. },
                    ..
                } => Some((frame, event.track, false)),
                _ => None,
            })
            .collect()
    };
    let old = timeline(json!([track(true), {"type":0}]), json!({"launchQuant":0}));
    for (articulated, released) in [(true, 2000), (false, 100)] {
        let mut next = timeline(
            json!([{"type":0}, track(articulated)]),
            json!({"launchQuant":0}),
        );
        let mut player = old.new_player();
        player.queue_slot(&old, 0, 0).unwrap();
        assert_eq!(keys(&run(&mut player, &old, 100)), [(0, 0, true)]);
        let previous = |track: usize| Some(1 - track);
        let mut prepared = next.new_player();
        assert!(player.rebind_session_tracks(&old, &mut next, &mut prepared, previous, Some));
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
    let mut plain = timeline(json!([keys()]), json!({"launchQuant":0}));
    let mut audio = timeline(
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
    assert!(player.rebind_session_tracks(
        &plain,
        &mut audio,
        &mut prepared,
        |t| t.checked_sub(1),
        Some
    ));
    events.extend(run(&mut player, &audio, 1100));
    player.queue_slot(&audio, 0, 0).unwrap();
    events.extend(run(&mut player, &audio, 100));
    let mut prepared = plain.new_player();
    assert!(player.rebind_session_tracks(&audio, &mut plain, &mut prepared, |t| Some(t + 1), Some));
    events.extend(run(&mut player, &plain, 1200));
    assert_eq!(edges(&events), expected);
}
