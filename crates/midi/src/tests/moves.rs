// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
//! When the expression of a sounding note is read. Expected frames from Nota ea4778c2:
//! `EngineRuntime::noteExprEvents`, RenderLiveMidi.cpp:83-111.

use super::*;

/// Beat 0.1 is frame 2400. The curve moves until frame 4800 and the note ends at 7200.
fn bent() -> Value {
    json!({"pitch":57,"start":0,"length":0.2,"mpe":{"bend":[0,0, 0.1,12], "pressure":[0,0.5]}})
}

fn moves(events: impl IntoIterator<Item = (u64, MidiEvent)>) -> Vec<(u64, f32)> {
    let pitch = |(frame, event): (u64, MidiEvent)| match event.kind {
        MidiEventKind::Expression {
            dimension: ExpressionDimension::Pitch,
            value,
            ..
        } => Some((frame, value)),
        _ => None,
    };
    events.into_iter().filter_map(pitch).collect()
}

/// The attack at 2400, the call's own grid of 64 frames after it, and each later call's start.
/// The last reading is at most one step past the last point.
fn expected(calls: &[u64]) -> Vec<u64> {
    let mut frames = vec![2400];
    for &call in calls {
        if call > 2400 {
            frames.push(call);
        }
        let grid = (call + 64..).step_by(64).take_while(|&frame| {
            let next = calls.iter().find(|&&next| next > call);
            next.is_none_or(|&next| frame < next) && frame <= 4864.max(call)
        });
        frames.extend(grid.filter(|&frame| frame > 2400));
    }
    frames.retain(|&frame| frame <= 4864);
    frames
}

fn check(found: Vec<(u64, f32)>, frames: &[u64], label: &str) {
    assert_eq!(
        found.iter().map(|entry| entry.0).collect::<Vec<_>>(),
        frames,
        "{label}"
    );
    for (frame, value) in found {
        let expected = ((frame - 2400) as f32 / 200.0).min(12.0);
        assert!((value - expected).abs() < 1e-5, "{label}: {frame} {value}");
    }
}

#[test]
fn a_moving_curve_is_read_where_calls_begin_and_every_64_frames_after() {
    let midi = prepare_fixture(
        json!([{"type":1, "midiClips":[{"startBeat":0.1, "lengthBeats":2, "notes":[bent()]}]}]),
        Value::Null,
        48_000,
    );
    // 2448 is the seventh step of the call at 2000.
    assert_eq!(
        expected(&[0, 1000, 2000, 3000, 4000])[..3],
        [2400, 2448, 2512]
    );
    for block in [1000, 480, 64, 373, 32_768] {
        let calls: Vec<_> = (0..7200).step_by(block as usize).collect();
        let found = moves(arrangement(&midi, block));
        check(found, &expected(&calls), &format!("calls of {block}"));
    }
}

#[test]
fn pieces_of_a_call_read_a_curve_where_the_whole_call_does() {
    let midi = prepare_fixture(
        json!([{"type":1, "midiClips":[{"startBeat":0.1, "lengthBeats":2, "notes":[bent()]}]}]),
        Value::Null,
        48_000,
    );
    let calls = [0, 1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000];
    for piece in [17, 100, 1000, 2500] {
        let mut found = Vec::new();
        for start in (0..8000).step_by(piece) {
            let end = start + piece as u64;
            let first = calls.partition_point(|&call| call <= start) - 1;
            let last = calls.partition_point(|&call| call < end);
            midi.arrangement_moves(0, &calls[first..last], start..end, 0.0, |event| {
                found.push((start + u64::from(event.frame_offset), event));
            });
        }
        let frames = expected(&calls);
        // The attack comes with the prepared events.
        check(moves(found), &frames[1..], &format!("pieces of {piece}"));
    }
}

#[test]
fn session_notes_read_a_curve_where_calls_begin() {
    let midi = prepare_fixture(
        json!([{"type":1, "sessionSlots":[{"scene":0, "lengthBeats":4, "notes":[
            {"pitch":57,"start":0.1,"length":0.2,"mpe":{"bend":[0,0, 0.1,12]}}
        ]}]}]),
        json!({"launchQuant":0}),
        48_000,
    );
    let calls: Vec<_> = (0..8000).step_by(1000).collect();
    for piece in [17, 1000, 2500] {
        let mut player = midi.new_player();
        player.queue_scene(&midi, 0).unwrap();
        let mut found = Vec::new();
        while player.position() < 7500 {
            let start = player.position();
            let end = start + piece;
            let first = calls.partition_point(|&call| call <= start) - 1;
            let last = calls.partition_point(|&call| call < end);
            player.set_calls(&calls[first..last]);
            player
                .process(&midi, piece as u32, |event| {
                    found.push((start + u64::from(event.frame_offset), event));
                })
                .unwrap();
        }
        check(
            moves(found),
            &expected(&calls),
            &format!("pieces of {piece}"),
        );
    }
}

#[test]
fn a_note_under_way_is_read_at_the_call_and_not_outside_its_life() {
    let midi = prepare_fixture(
        json!([{"type":1, "midiClips":[{"startBeat":0.1, "lengthBeats":2, "notes":[
            // The curve goes on past the release at 3600.
            {"pitch":57,"start":0,"length":0.05,"mpe":{"bend":[0,0, 0.1,12]}}
        ]}, {"startBeat":0.25, "lengthBeats":1, "notes":[
            // The curve begins 1500 frames after the attack at 6000.
            {"pitch":60,"start":0,"length":0.25,"mpe":{"bend":[0.0625,-1, 0.078125,1]}}
        ]}]}]),
        Value::Null,
        48_000,
    );
    let at = |start: u64, frames: u64| {
        let mut found = Vec::new();
        midi.arrangement_moves(0, &[start], start..start + frames, 0.0, |event| {
            found.push((start + u64::from(event.frame_offset), event));
        });
        let frames = moves(found).into_iter().map(|entry| entry.0);
        frames.collect::<Vec<_>>()
    };
    assert_eq!(at(3472, 1000), [3472, 3536]);
    assert!(at(3600, 1000).is_empty());
    // It moves in 7500..=7875, and Nota reads it one step around that.
    let moving = [7492, 7556, 7620, 7684, 7748, 7812, 7876];
    assert_eq!(at(7300, 1000), moving);
    assert_eq!(at(7436, 128), [7436, 7500]);
    assert_eq!(at(7435, 65), [7499]);
    assert_eq!(at(7939, 100), [7939]);
    assert!(at(7940, 100).is_empty());
}

#[test]
fn events_go_after_those_of_the_same_frame_and_rank() {
    let event = |frame, kind| MidiEvent {
        frame_offset: frame,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    };
    let bend = |value| MidiEventKind::Expression {
        note_id: 1,
        pitch: 60,
        dimension: ExpressionDimension::Pitch,
        value,
    };
    let on = MidiEventKind::NoteOn {
        note_id: 1,
        pitch: 60,
        velocity: 1.0,
    };
    let mut events = Vec::with_capacity(5);
    events.extend([event(3, on), event(3, bend(0.0)), event(4, on)]);
    assert!(crate::insert_in_order(&mut events, event(3, bend(1.0))));
    assert!(crate::insert_in_order(&mut events, event(2, bend(2.0))));
    assert_eq!(
        events,
        [
            event(2, bend(2.0)),
            event(3, on),
            event(3, bend(0.0)),
            event(3, bend(1.0)),
            event(4, on),
        ]
    );
    assert!(!crate::insert_in_order(&mut events, event(5, bend(3.0))));
}
