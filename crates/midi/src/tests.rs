// SPDX-License-Identifier: AGPL-3.0-only

mod track_moves;

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{
    ExpressionDimension, LaneOutput, MAX_BLOCK_EVENTS, MidiError, MidiEvent, MidiEventKind,
    MidiPlayer, MidiTimeline, SessionMeter, SlotChange,
};

mod moves;

fn timeline(tracks: Value, session: Value) -> MidiTimeline {
    prepare_fixture(tracks, session, 1000)
}

fn prepare_fixture(tracks: Value, session: Value, sample_rate: impl Into<f64>) -> MidiTimeline {
    let empty = ProjectDocument::new();
    let mut manifest = empty.manifest().clone();
    manifest["tracks"] = tracks;
    manifest["session"] = session;
    manifest["midiOutputRoles"] = json!([{ "id": "stage", "name": "Stage" }]);
    let doc = empty.with_manifest(manifest).unwrap();
    let map = TempoMap::constant(120.0).unwrap();
    MidiTimeline::prepare(&doc, &map, sample_rate).unwrap()
}

/// Play the arrangement in host calls of `block` frames. As in Nota, a call ends early at a tempo
/// change (RenderBlockLoop.cpp:578-590) and reads controller lanes and moving expression where it
/// begins.
fn arrangement(timeline: &MidiTimeline, block: u32) -> Vec<(u64, MidiEvent)> {
    arrangement_in_pieces(timeline, block, block)
}

/// Prepare each host call in pieces of at most `piece` frames.
fn arrangement_in_pieces(timeline: &MidiTimeline, block: u32, piece: u32) -> Vec<(u64, MidiEvent)> {
    let mut lanes = LaneOutput::new(timeline.tracks.len());
    let changes = timeline.tempo.change_beats();
    let changes: Vec<_> = changes
        .map(|beat| timeline.tempo.beat_to_frame(beat, timeline.sample_rate))
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    let mut call = 0;
    let mut call_end = 0;
    while start < timeline.duration_frames() {
        if start == call_end {
            call_end += u64::from(block);
            call = start;
        }
        if changes.contains(&start) {
            call = start;
        }
        let change = changes.iter().copied().find(|&frame| frame > start);
        let end = change.map_or(call_end, |frame| frame.min(call_end));
        let end = end.min(start + u64::from(piece));
        let beat = timeline.tempo.frame_to_beat(start, timeline.sample_rate);
        for track in 0..timeline.tracks.len() {
            let mut events = Vec::with_capacity(MAX_BLOCK_EVENTS);
            let frames = (end - start) as u32;
            timeline.arrangement_track_events(track, start, frames, |event| events.push(event));
            timeline.arrangement_moves(track, &[call], start..end, 0.0, |event| {
                assert!(crate::insert_in_order(&mut events, event));
            });
            assert!(start != call || lanes.send(timeline, track, (0, beat), &mut events));
            lanes.observe(timeline, track, &events);
            for mut event in events {
                let frame = start + u64::from(event.frame_offset);
                event.frame_offset = 0;
                event.kind = match event.kind {
                    MidiEventKind::ArticulationAction { action, .. } => action.as_midi(),
                    kind => kind,
                };
                out.push((frame, event));
            }
        }
        start = end;
    }
    out.sort_by_key(|&(frame, _)| frame);
    out
}

fn notes(events: &[(u64, MidiEvent)]) -> Vec<(u64, bool, u8, u64)> {
    events
        .iter()
        .filter_map(|(frame, event)| match event.kind {
            MidiEventKind::NoteOn { note_id, pitch, .. } => Some((*frame, true, pitch, note_id)),
            MidiEventKind::NoteOff { note_id, pitch, .. } => Some((*frame, false, pitch, note_id)),
            _ => None,
        })
        .collect()
}

#[test]
fn arrangement_loop_and_boundaries_are_sample_exact() {
    let midi = timeline(
        json!([{ "type": 1, "midiClips": [
        { "startBeat": 1, "lengthBeats": 2.5, "loop": {"begin": 0, "end": 1, "offset": 0}, "notes": [
            { "pitch": 63, "start": 0, "length": 0.25, "velocity": 0.5 },
            { "pitch": 61, "start": 0.75, "length": 0.5, "velocity": 1.0 }
        ] },
        { "startBeat": 0, "lengthBeats": 8, "active": false, "notes": [
            { "pitch": 80, "start": 1, "length": 1 }
        ] }
    ] }]),
        Value::Null,
    );
    let events = arrangement(&midi, 500);
    assert_eq!(events, arrangement(&midi, 373));
    let n = notes(&events);
    assert_eq!(
        n.iter()
            .map(|(frame, on, pitch, _)| (*frame, *on, *pitch))
            .collect::<Vec<_>>(),
        [
            (500, true, 63),
            (625, false, 63),
            (875, true, 61),
            (1000, false, 61),
            (1000, true, 63),
            (1125, false, 63),
            (1375, true, 61),
            (1500, false, 61),
            (1500, true, 63),
            (1625, false, 63)
        ]
    );
    assert_eq!(n[2].3, n[3].3);
    assert_ne!(n[2].3, n[6].3);
    assert_eq!(midi.note_length_beats(n[2].3, None), Some(0.25));
}

fn loop_with_controllers(count: usize, carry: bool) -> MidiTimeline {
    let mut clips = vec![json!({
        "startBeat":1, "lengthBeats":3.5, "loop":{"begin":1,"end":2,"offset":-0.75},
        "notes":[{"pitch":60,"start":1.5,"length":0.25}],
        "controllers":[
            {"ctl":1,"beats":[1.375],"values":[0.25]},
            {"ctl":64,"beats":[1.375],"values":[1]},
            {"ctl":128,"beats":[1.375],"values":[0.5]},
            {"ctl":129,"beats":[1.375],"values":[0.75]}
        ]
    })];
    if carry {
        clips.push(json!({"lengthBeats":5,"controllers":[
            {"ctl":64,"beats":[0.875],"values":[1]},
            {"ctl":128,"beats":[0.875],"values":[0.5]}
        ]}));
    }
    clips.resize(count, json!({"startBeat":12, "lengthBeats":1}));
    prepare_fixture(json!([{"type":1,"midiClips":clips}]), Value::Null, 48_000)
}

/// Rounds curve values to the integer units used by the expectations below.
fn in_midi_units(event: MidiEventKind) -> MidiEventKind {
    match event {
        MidiEventKind::Controller {
            controller: 128,
            value,
            ..
        } => MidiEventKind::PitchBend {
            value: (8192.0 + value * 8192.0).round() as u16,
        },
        _ => event.with_wire_controller(),
    }
}

fn control_value(event: MidiEventKind) -> Option<(u8, u16)> {
    match in_midi_units(event) {
        MidiEventKind::ControlChange { controller, value } => Some((controller, value.into())),
        MidiEventKind::PitchBend { value } => Some((128, value)),
        MidiEventKind::ChannelPressure { value } => Some((129, value.into())),
        _ => None,
    }
}

#[test]
fn arrangement_loop_repeats_notes_without_replaying_controller_lanes() {
    for count in [1, 16, 17] {
        let midi = loop_with_controllers(count, false);
        let events = arrangement(&midi, 257);
        let times: Vec<_> = notes(&events).iter().map(|n| n.0).collect();
        assert_eq!(
            times,
            [30000, 36000, 54000, 60000, 78000, 84000, 102000, 108000]
        );
        let controls: Vec<_> = events
            .iter()
            .filter_map(|(frame, event)| Some((*frame, control_value(event.kind)?)))
            .collect();
        let resets = [(108000, (64, 0)), (108000, (128, 8192))];
        assert_eq!(controls, if count == 17 { &resets[..] } else { &[] });
    }
}

#[test]
fn seeking_back_into_a_loop_chases_only_the_overlapping_clip_controls() {
    let midi = loop_with_controllers(2, true);
    let mut player = midi.new_player();
    for start in [55123, 31111, 78001, 30001] {
        player.seek(start);
        let mut events = Vec::new();
        player
            .process(&midi, 16000, |event| {
                events.push((event.frame_offset, in_midi_units(event.kind)))
            })
            .unwrap();
        assert!(
            matches!(
                events[..],
                [
                    (0, MidiEventKind::AllNotesOff),
                    (
                        0,
                        MidiEventKind::ControlChange {
                            controller: 64,
                            value: 0
                        }
                    ),
                    (0, MidiEventKind::NoteOn { pitch: 60, .. }),
                    (
                        0,
                        MidiEventKind::ControlChange {
                            controller: 64,
                            value: 127
                        }
                    ),
                    (0, MidiEventKind::PitchBend { value: 12288 }),
                    ..
                ]
            ),
            "{events:?}"
        );
        let controls: Vec<_> = events
            .iter()
            .filter_map(|(frame, kind)| Some((*frame, control_value(*kind)?)))
            .collect();
        assert_eq!(controls, [(0, (64, 0)), (0, (64, 127)), (0, (128, 12288))]);
    }
}

#[test]
fn starting_exactly_on_a_control_point_dispatches_both_chase_and_recorded_values() {
    let midi = loop_with_controllers(2, true);
    let mut player = midi.new_player();
    for frame in [21000, 21001, 20999, 21000] {
        player.seek(frame);
        let mut controls = Vec::new();
        player
            .process(&midi, 23, |event| {
                if let Some(value) = control_value(event.kind) {
                    controls.push((event.frame_offset, value));
                }
            })
            .unwrap();
        let pedal = (64, 127);
        let wheel = (128, 12288);
        let mut expected = vec![(0, (64, 0))];
        if frame == 21000 {
            expected.extend([(0, pedal), (0, pedal), (0, wheel), (0, wheel)]);
        } else {
            let at = u32::from(frame < 21000);
            expected.extend([(at, pedal), (at, wheel)]);
        }
        assert_eq!(controls, expected, "start {frame}");
    }
}

#[test]
fn clip_curves_follow_same_sample_notes_without_reordering_discrete_midi() {
    let midi = timeline(
        json!([{"type":1,"midiClips":[{
            "lengthBeats":1,
            "notes":[{"pitch":60,"start":0.5,"length":0.25}],
            "events":[{"beat":0.5,"controller":1,"value":19}],
            "controllers":[{"ctl":128,"beats":[0.5],"values":[0.5]}]
        }]}]),
        Value::Null,
    );
    let kinds: Vec<_> = arrangement(&midi, 64)
        .into_iter()
        .filter_map(|(frame, event)| (frame == 250).then_some(in_midi_units(event.kind)))
        .collect();
    assert!(
        matches!(
            kinds[..],
            [
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 19
                },
                MidiEventKind::NoteOn { pitch: 60, .. },
                MidiEventKind::PitchBend { value: 12288 }
            ]
        ),
        "{kinds:?}"
    );
}

#[test]
fn clip_notes_keep_velocity_between_midi_steps() {
    let velocities = |clip: Value| -> Vec<f32> {
        arrangement(
            &timeline(json!([{"type":1,"midiClips":[clip]}]), Value::Null),
            64,
        )
        .into_iter()
        .filter_map(|(_, event)| match event.kind {
            MidiEventKind::NoteOn { velocity, .. } => Some(velocity),
            _ => None,
        })
        .collect()
    };
    let notes = json!([
        {"pitch":60,"start":0.0,"length":0.25,"velocity":0.0},
        {"pitch":61,"start":0.25,"length":0.25,"velocity":0.001},
        {"pitch":62,"start":0.5,"length":0.25,"velocity":0.8}
    ]);
    assert_eq!(
        velocities(json!({"lengthBeats":1,"notes":notes.clone()})),
        [0.001, 0.8]
    );
    assert_eq!(
        velocities(json!({"lengthBeats":1,"notes":notes,
            "velocityEnvelope":[{"beat":0,"value":0.503}]})),
        [0.001 * 0.503, 0.8 * 0.503]
    );
}

#[test]
fn track_lanes_follow_same_sample_notes() {
    let midi = timeline(
        json!([{"type":1,
            "automation":[{"target":7,"paramIndex":128,"points":[
                {"beat":0,"value":-0.5},{"beat":0.5,"value":-0.5},{"beat":0.5,"value":0.5}
            ]}],
            "midiClips":[{"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":0.5},{"pitch":62,"start":0.5,"length":0.25}
            ]}]
        }]),
        Value::Null,
    );
    let at = |frame| -> Vec<_> {
        arrangement(&midi, 50)
            .into_iter()
            .filter_map(|(at, event)| (at == frame).then_some(event.kind))
            .collect()
    };
    for (frame, pitch, value) in [(0, 60, -0.5), (250, 62, 0.5)] {
        let kinds = at(frame);
        let note = kinds
            .iter()
            .position(
                |kind| matches!(kind, MidiEventKind::NoteOn { pitch: on, .. } if *on == pitch),
            )
            .unwrap();
        assert!(
            matches!(
                kinds[note + 1..],
                [.., MidiEventKind::Controller { controller: 128, value: wheel, .. }] if wheel == value
            ),
            "{kinds:?}"
        );
        assert!(
            !kinds[..note]
                .iter()
                .any(|kind| matches!(kind, MidiEventKind::Controller { .. })),
            "{kinds:?}"
        );
    }
}

#[test]
fn loop_wrap_does_not_run_the_indexed_controller_reset_pass() {
    let midi = loop_with_controllers(17, false);
    for previous_end in [Some(119000), None] {
        let mut player = midi.new_player();
        player.wrap_arrangement(107999, previous_end);
        let mut events = Vec::new();
        player.process(&midi, 128, |e| events.push(e)).unwrap();
        assert!(
            events
                .iter()
                .any(|e| e.frame_offset == 1 && matches!(e.kind, MidiEventKind::NoteOff { .. }))
        );
        let controls: Vec<_> = events
            .iter()
            .filter_map(|e| control_value(e.kind))
            .collect();
        // RenderMidiAndSynth.cpp skips clipCtlEndResets while seamOffs_ is set, and the
        // RenderBlockLoop.cpp wrap leaves the instrument's held controllers alone.
        assert!(controls.is_empty(), "{controls:?}");
    }
}

#[test]
fn consolidated_controls_use_the_endpoint_value_for_release() {
    let midi = prepare_fixture(
        json!([{"type":1, "midiClips":[
            {"startBeat":1,"lengthBeats":3.5,"controllers":[
                {"ctl":64,"beats":[1.375,3.5],"values":[1,0]},
                {"ctl":128,"beats":[1.375,3.5],"values":[0.5,0]}
            ]},
            {"startBeat":5,"lengthBeats":1,"controllers":[
                {"ctl":64,"beats":[0.5],"values":[1]},
                {"ctl":128,"beats":[0.5],"values":[-0.5]}
            ]}
        ]}]),
        Value::Null,
        48_000,
    );
    let controls: Vec<_> = arrangement(&midi, 128)
        .into_iter()
        .filter_map(|(frame, event)| Some((frame, control_value(event.kind)?)))
        .collect();
    assert_eq!(
        &controls[..3],
        &[
            (57000, (64, 127)),
            (57000, (128, 12288)),
            (57024, (128, 12286))
        ]
    );
    assert_eq!(
        &controls[controls.len() - 5..],
        &[
            (107968, (128, 8195)),
            (132000, (64, 127)),
            (132000, (128, 4096)),
            (144000, (64, 0)),
            (144000, (128, 8192)),
        ]
    );
}

#[test]
fn note_expression_is_independent_of_point_density_and_chases_at_seek() {
    let prepare = |segments: u16| {
        let bend: Vec<_> = (0..=segments)
            .flat_map(|i| {
                let beat = f32::from(i) / f32::from(segments);
                [beat, beat * 12.0]
            })
            .collect();
        prepare_fixture(
            json!([{"type":1, "midiClips":[{
                "startBeat":0.1, "lengthBeats":2,
                "notes":[{"pitch":57,"start":0,"length":2,"mpe":{"bend":bend}}]
            }]}]),
            Value::Null,
            48_000,
        )
    };
    let sparse = prepare(1);
    let dense = prepare(1024);
    let events = arrangement(&sparse, 373);
    // Both are read on the grid of the same calls (RenderLiveMidi.cpp:83-111).
    let dense_events = arrangement_in_pieces(&dense, 373, 256);
    assert_eq!(events.len(), dense_events.len());
    for (sparse_event, dense_event) in events.iter().zip(dense_events) {
        assert_eq!(*sparse_event, dense_event);
    }
    assert!(
        events
            .iter()
            .any(|(_, event)| matches!(event.kind, MidiEventKind::Expression { value: 12.0, .. }))
    );

    let chase = |timeline: &MidiTimeline| {
        let mut player = timeline.new_player();
        player.seek(14_400);
        let mut events = Vec::new();
        player
            .process(timeline, 257, |event| events.push(event))
            .unwrap();
        events
    };
    let chased = chase(&sparse);
    assert_eq!(chased, chase(&dense));
    assert!(chased.iter().any(|event| event.frame_offset == 0
        && matches!(event.kind, MidiEventKind::Expression { value: 6.0, .. })));
}

#[test]
fn controller_pickup_role_articulation_and_polyphonic_expression() {
    let midi = timeline(
        json!([{ "type": 1, "instrument": { "kind": 10, "externalMidi": {"roleId":"stage", "channel":0} },
            "articulationMap": { "format":"nota-articulation-map", "version":1, "articulations": [
                {"id":5,"trigger":"latching","triggerLeadMs":25,
                 "actions":[{"kind":"programChange","channel":3,"data1":8},
                            {"kind":"keyswitch","channel":3,"data1":25,"data2":75}]}
            ] },
            "midiClips": [{ "startBeat": 1, "lengthBeats": 2,
                "notes":[
                    {"pitch":60,"start":0,"length":1,"articulation":5, "mpe":{"bend":[0,-1,0.5,-2], "bendRoute":[0,67]}},
                    {"pitch":60,"start":0,"length":1,"mpe":{"bend":[0,1], "bendRoute":[0,68], "pressure":[0,0.5]}},
                    {"pitch":75,"start":0,"length":1,"muted":true},
                    {"pitch":76,"start":0,"length":1,"probability":0}
                ],
                "controllers":[
                    {"ctl":64,"channel":3,"beats":[-0.25,2],"values":[1,0]},
                    {"ctl":128,"channel":3,"beats":[-0.25,2],"values":[0.5,0]}
                ],
                "events":[{"beat":0.5,"channel":3,"pitch":60,"pressure":82}]
            }]
        }]),
        Value::Null,
    );
    let events = arrangement(&midi, 127);
    // The host calls set the grid of moving expression (RenderLiveMidi.cpp:83-111).
    assert_eq!(events, arrangement_in_pieces(&midi, 127, 64));
    assert!(
        events
            .iter()
            .all(|(_, event)| event.track == 0 && event.role == 1)
    );
    assert!(events.iter().any(|(frame, event)| *frame == 475
        && event.channel == 2
        && event.kind == MidiEventKind::ProgramChange { program: 8 }));
    assert!(events.iter().any(|(frame, event)| *frame == 495
        && matches!(event.kind, MidiEventKind::NoteOff { pitch: 25, .. })));
    let onsets: Vec<_> = events
        .iter()
        .filter_map(|(frame, event)| match event.kind {
            MidiEventKind::NoteOn {
                note_id, pitch: 60, ..
            } if *frame == 500 => Some((note_id, event.channel)),
            _ => None,
        })
        .collect();
    assert_eq!(onsets.len(), 2);
    assert_eq!((onsets[0].1, onsets[1].1), (2, 3));
    assert_ne!(onsets[0].0, onsets[1].0);
    assert!(matches!(
        in_midi_units(events.iter().find(|event| event.0 == 500).unwrap().1.kind),
        MidiEventKind::ControlChange {
            controller: 64,
            value: 127
        }
    ));
    assert!(events.iter().any(|(frame, event)| *frame == 500 && matches!(event.kind,
        MidiEventKind::Expression { note_id, dimension: ExpressionDimension::Pitch, value: -1.0, .. } if note_id == onsets[0].0)));
    assert!(events.iter().any(|(frame, event)| *frame == 500 && matches!(event.kind,
        MidiEventKind::Expression { note_id, dimension: ExpressionDimension::Pitch, value: 1.0, .. } if note_id == onsets[1].0)));
    assert!(events.iter().any(|(frame, event)| *frame == 750
        && matches!(
            event.kind,
            MidiEventKind::PolyPressure {
                pitch: 60,
                value: 82
            }
        )));
    assert!(events.iter().any(|(frame, event)| *frame == 1500
        && matches!(
            in_midi_units(event.kind),
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0
            }
        )));
    assert!(events.iter().any(|(frame, event)| *frame == 1500
        && matches!(
            in_midi_units(event.kind),
            MidiEventKind::PitchBend { value: 8192 }
        )));
}

fn scene_fixture() -> MidiTimeline {
    timeline(
        json!([{ "type": 1, "midiClips":[
            {"startBeat":0, "lengthBeats":12,"notes":[{"pitch":58,"start":0,"length":12}]}
        ], "sessionSlots":[
            {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1.5}]},
            {"scene":1,"lengthBeats":1,"notes":[{"pitch":61,"start":0,"length":0.5}]},
            {"scene":2,"lengthBeats":1,"notes":[{"pitch":62,"start":0,"length":0.5}]}
        ]}]),
        json!({"launchQuant":4,"scenes":[
            {"index":0,"tempo":90,"follow":true,"followBeats":4},
            {"index":1,"tempo":60},
            {"index":2,"tempo":120}
        ]}),
    )
}

#[test]
fn scene_replacement_cancellation_and_arrangement_chase() {
    let midi = scene_fixture();
    let mut player = midi.new_player();
    player.process(&midi, 700, |_| {}).unwrap();
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 2000);
    player.process(&midi, 1299, |_| {}).unwrap();
    assert!(player.cancel_scene());
    player.process(&midi, 1, |_| {}).unwrap();
    assert_eq!(player.active_scene(), None);
    assert_eq!(player.bpm(), 120.0);
    player.process(&midi, 100, |_| {}).unwrap();
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 4000);
    assert_eq!(player.queue_scene(&midi, 1).unwrap(), 4000);
    let mut events = Vec::new();
    let mut changes = Vec::new();
    player
        .process_with_changes(
            &midi,
            2400,
            |event| events.push(event),
            |change| changes.push(change),
        )
        .unwrap();
    assert_eq!(player.bpm(), 60.0);
    assert_eq!(player.active_scene(), Some(1));
    // Transport.h 47-59: the scene's 60 BPM puts sample 4,000 on beat 4.
    assert_eq!(player.active_slot(&midi, 0), Some((1, 4.0)));
    assert_eq!(
        changes,
        [SlotChange {
            track: 0,
            scene: 1,
            frame_offset: 1900,
            started: true
        }]
    );
    assert!(events.iter().any(|event| event.frame_offset == 1900
        && matches!(event.kind, MidiEventKind::NoteOn { pitch: 61, .. })));
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.kind, MidiEventKind::NoteOn { pitch: 60, .. }))
    );

    player.return_to_arrangement();
    let mut resumed = Vec::new();
    player
        .process(&midi, 7, |event| resumed.push(event))
        .unwrap();
    assert!(matches!(resumed[0].kind, MidiEventKind::AllNotesOff));
    assert!(resumed.iter().any(|event| event.frame_offset == 0
        && matches!(event.kind, MidiEventKind::NoteOn { pitch: 58, .. })));
    assert_eq!(player.bpm(), 60.0);
    assert_eq!(player.active_slot(&midi, 0), None);
    assert!((player.beat() - 4.507).abs() < 1e-9);
}

type Timed<T> = Vec<(u64, T)>;

/// Play in pieces of `block` frames of host calls of 1000. Moving expression is read where the
/// host calls begin (RenderLiveMidi.cpp:83-111).
fn session(timeline: &MidiTimeline, block: u32) -> (Timed<MidiEvent>, Timed<SlotChange>) {
    let mut player = timeline.new_player();
    player.queue_scene(timeline, 0).unwrap();
    let mut events = Vec::new();
    let mut changes = Vec::new();
    while player.position() < 2500 {
        let frame = player.position();
        let count = block.min((2500 - frame) as u32);
        let calls = frame / 1000..(frame + u64::from(count)).div_ceil(1000);
        player.set_calls(&calls.map(|call| call * 1000).collect::<Vec<_>>());
        player
            .process_with_changes(
                timeline,
                count,
                |mut event| {
                    let frame = frame + u64::from(event.frame_offset);
                    event.frame_offset = 0;
                    events.push((frame, event));
                },
                |mut event| {
                    let frame = frame + u64::from(event.frame_offset);
                    event.frame_offset = 0;
                    changes.push((frame, event));
                },
            )
            .unwrap();
    }
    (events, changes)
}

#[test]
fn session_loop_tails_and_weighted_follow_are_block_independent() {
    let midi = timeline(
        json!([{ "type": 1, "sessionSlots":[
        {"scene":0,"lengthBeats":1,"followA":1,"followB":4,"chanceA":0,"chanceB":100,"followBeats":2,
         "notes":[{"pitch":60,"start":0,"length":1.5,"mpe":{"slide":[0,0,1,1]}}]},
        {"scene":1,"lengthBeats":1,"notes":[{"pitch":62,"start":0,"length":0.5}]}
    ] }]),
        json!({"launchQuant":0}),
    );
    let playback = session(&midi, 1000);
    assert_eq!(playback, session(&midi, 17));
    let n = notes(&playback.0);
    assert_eq!(
        &n.iter()
            .map(|(frame, on, pitch, _)| (*frame, *on, *pitch))
            .collect::<Vec<_>>()[..5],
        &[
            (0, true, 60),
            (500, true, 60),
            (750, false, 60),
            (1000, true, 62),
            (1250, false, 62)
        ]
    );
    assert_eq!(n[0].3, n[2].3);
    assert_ne!(n[0].3, n[1].3);
    assert_eq!(
        playback
            .1
            .iter()
            .map(|(frame, change)| (*frame, change.scene, change.started))
            .collect::<Vec<_>>(),
        [(0, 0, true), (1000, 0, false), (1000, 1, true)]
    );
}

#[test]
fn scene_follow_uses_new_clock_and_rejects_a_foreign_timeline() {
    let midi = scene_fixture();
    let mut player = midi.new_player();
    player.queue_scene(&midi, 0).unwrap();
    let mut events = Vec::new();
    player
        .process_with_changes(&midi, 3000, |_| {}, |change| events.push(change))
        .unwrap();
    assert_eq!(
        events,
        [
            SlotChange {
                track: 0,
                scene: 0,
                frame_offset: 0,
                started: true
            },
            SlotChange {
                track: 0,
                scene: 0,
                frame_offset: 2667,
                started: false
            },
            SlotChange {
                track: 0,
                scene: 1,
                frame_offset: 2667,
                started: true
            }
        ]
    );
    assert_eq!(player.active_scene(), Some(1));
    let other = scene_fixture();
    assert!(matches!(
        player.process(&other, 16, |_| panic!("foreign event")),
        Err(MidiError::Field("player timeline"))
    ));
}

#[test]
fn tempo_map_and_track_automation_share_the_same_clock() {
    let empty = ProjectDocument::new();
    let mut manifest = empty.manifest().clone();
    manifest["master"]["automation"] = json!([{
        "target":6, "points":[{"beat":0,"value":120},{"beat":1,"value":120},{"beat":1,"value":60}]
    }]);
    manifest["tracks"] = json!([{
        "type":1,
        "automation":[{"target":7,"paramIndex":64,"points":[{"beat":0,"value":1},{"beat":1,"value":0}]}],
        "midiClips":[{"startBeat":0,"lengthBeats":3,
            "notes":[{"pitch":60,"start":1.5,"length":0.5}],
            "controllers":[{"ctl":64,"beats":[-0.25,0.25],"values":[0,1]}]}]
    }]);
    let tempo = TempoMap::from_manifest(&manifest).unwrap();
    let doc = empty.with_manifest(manifest).unwrap();
    let midi = MidiTimeline::prepare(&doc, &tempo, 1000).unwrap();
    let events = arrangement(&midi, 31);
    let sustain: Vec<_> = events
        .iter()
        .filter_map(|(frame, event)| match in_midi_units(event.kind) {
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            } => Some((*frame, value)),
            _ => None,
        })
        .collect();
    // Nota reads the lane where each 31-frame call begins, and again at the tempo change.
    let expected: Vec<_> = (0..17)
        .map(|call| 31 * call)
        .chain([500])
        .map(|frame| (frame, (127.0 * (1.0 - frame as f64 / 500.0)).round() as u8))
        .collect();
    assert_eq!(sustain, expected);
    let n = notes(&events);
    assert_eq!((n[0].0, n[1].0), (1000, 1500));
    let mut track = Vec::new();
    midi.arrangement_track_events(0, 500, 1000, |event| track.push(event));
    let mut lanes = vec![track[0]];
    lanes.reserve(1);
    assert!(LaneOutput::new(1).send(&midi, 0, (0, 1.0), &mut lanes));
    assert_eq!(lanes.len(), 2);
    assert_eq!(lanes[0].frame_offset, 0);
    assert_eq!(lanes[1].frame_offset, 500);
    assert_eq!(midi.arrangement_max_track_events(500), 1);
    assert_eq!(midi.arrangement_max_track_events(501), 2);
}

#[test]
fn probability_repeats_with_the_project_seed() {
    fn seeded(seed: u64) -> MidiTimeline {
        let empty = ProjectDocument::new();
        let mut manifest = empty.manifest().clone();
        manifest["midiSeed"] = json!(seed);
        manifest["tracks"] = json!([{"type":1,"midiClips":[
            {"lengthBeats":64,"loop":{"begin":0,"end":1,"offset":0},
             "notes":[{"pitch":60,"start":0,"length":0.5,"probability":0.5}]}
        ]}]);
        let doc = empty.with_manifest(manifest).unwrap();
        MidiTimeline::prepare(&doc, &TempoMap::constant(120.0).unwrap(), 1000).unwrap()
    }
    let a = arrangement(&seeded(11), 991);
    assert_eq!(a, arrangement(&seeded(11), 100));
    assert_ne!(a, arrangement(&seeded(17), 991));
    assert!(
        notes(&a)
            .chunks_exact(2)
            .all(|pair| pair[0].1 && !pair[1].1 && pair[0].3 == pair[1].3)
    );
}

struct CountingAllocator;

thread_local! {
    static ALLOCATOR_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = ALLOCATOR_CALLS.try_with(|count| count.set(count.get().wrapping_add(1)));
        // SAFETY: Forward the caller's layout unchanged.
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        let _ = ALLOCATOR_CALLS.try_with(|count| count.set(count.get().wrapping_add(1)));
        // SAFETY: Allocations come from System and use the original layout.
        unsafe { std::alloc::System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static TEST_ALLOCATOR: CountingAllocator = CountingAllocator;

fn dense_timeline(sample_rate: u32) -> MidiTimeline {
    let chord: Vec<_> = (0..1024)
        .map(|index| {
            json!({ "pitch": index % 128, "length": 0.25, "velocity":0.5,
            "mpe":{"bendRoute":[0, 65 + index % 16]} })
        })
        .collect();
    prepare_fixture(
        json!([{ "type":1, "instrument":{"externalMidi":{"roleId":"stage","channel":0}},
            "midiClips":[{"lengthBeats":1,"notes":chord}],
            "sessionSlots":[{"scene":0,"lengthBeats":1,"notes":chord}]
        }]),
        json!({"launchQuant":0}),
        sample_rate,
    )
}

#[test]
fn scheduler_releases_and_processes_1024_simultaneous_events_without_allocating() {
    let midi = dense_timeline(1000);
    let mut player = midi.new_player();
    ALLOCATOR_CALLS.set(0);
    let mut arrangement_count = 0;
    midi.arrangement_track_events(0, 0, 1, |_| arrangement_count += 1);
    let mut releases = 0;
    midi.release_events(|event| {
        if event.role == 1 && matches!(event.kind, MidiEventKind::AllNotesOff) {
            releases += 1;
        }
    });
    let queued = player.queue_scene(&midi, 0);
    let mut onsets = 0;
    let result = player.process(&midi, 128, |event| {
        if matches!(event.kind, MidiEventKind::NoteOn { .. }) {
            onsets += 1;
        }
    });
    let allocs = ALLOCATOR_CALLS.get();
    assert_eq!(queued.unwrap(), 0);
    result.unwrap();
    assert_eq!(allocs, 0);
    assert_eq!(onsets, 1024);
    assert_eq!(arrangement_count, 1024);
    assert_eq!(midi.arrangement_max_track_events(1), 1024);
    assert_eq!(releases, 16);
}

#[cfg(not(debug_assertions))]
#[test]
#[ignore = "run explicitly for the P12 scheduler latency budget"]
fn p12_dense_callback_budget() {
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    const DRAWS: usize = 500;
    const FRAMES: u32 = 128;
    let midi = dense_timeline(48_000);
    let mut player = midi.new_player();
    let mut allocation = [Duration::ZERO; DRAWS];
    let mut scene_commit = [Duration::ZERO; DRAWS];
    for (assignment, commit) in allocation.iter_mut().zip(&mut scene_commit) {
        player.seek(0);
        player.queue_scene(&midi, 0).unwrap();
        let mut count = 0;
        ALLOCATOR_CALLS.set(0);
        let start = Instant::now();
        midi.arrangement_track_events(0, 0, FRAMES, |event| {
            if matches!(black_box(event.kind), MidiEventKind::NoteOn { .. }) {
                count += 1;
            }
        });
        *assignment = start.elapsed();
        assert_eq!(ALLOCATOR_CALLS.get(), 0);
        assert_eq!(count, 1024);

        count = 0;
        ALLOCATOR_CALLS.set(0);
        let start = Instant::now();
        let result = player.process(&midi, FRAMES, |event| {
            if matches!(black_box(event.kind), MidiEventKind::NoteOn { .. }) {
                count += 1;
            }
        });
        *commit = start.elapsed();
        assert_eq!(ALLOCATOR_CALLS.get(), 0);
        result.unwrap();
        assert_eq!(count, 1024);
        assert_eq!(player.active_scene(), Some(0));
        assert_eq!(player.position(), u64::from(FRAMES));
    }
    allocation.sort_unstable();
    scene_commit.sort_unstable();
    let p99 = (99 * DRAWS).div_ceil(100) - 1;
    println!(
        "P12 {DRAWS} × 1024 events, 128 frames/48 kHz. Assignment min/p50/p99/max: {:?}/{:?}/{:?}/{:?}. Scene commit min/p50/p99/max: {:?}/{:?}/{:?}/{:?}. Zero missed note events or allocator calls.",
        allocation[0],
        allocation[DRAWS / 2],
        allocation[p99],
        allocation[DRAWS - 1],
        scene_commit[0],
        scene_commit[DRAWS / 2],
        scene_commit[p99],
        scene_commit[DRAWS - 1]
    );
    assert!(allocation[p99] <= Duration::from_micros(500));
    assert!(scene_commit[p99] <= Duration::from_micros(2130));
}

#[test]
fn scene_density_failure_releases_destinations_and_stops_the_source() {
    let notes: Vec<_> = (32..96)
        .map(|pitch| json!({"pitch":pitch,"length":0.0004}))
        .collect();
    let midi = timeline(
        json!([{ "type":1, "sessionSlots":[
        {"scene":0,"lengthBeats":0.001,"notes":notes}
    ] }]),
        json!({"launchQuant":0}),
    );
    let mut player = midi.new_player();
    player.queue_scene(&midi, 0).unwrap();
    let mut output = Vec::new();
    assert!(matches!(
        player.process(&midi, 256, |event| output.push(event)),
        Err(MidiError::Density)
    ));
    assert_eq!(output.len(), 2);
    assert!(matches!(output[1].kind, MidiEventKind::AllNotesOff));
    assert_eq!(player.position(), 256);
    assert_eq!(player.active_scene(), None);
    player
        .process(&midi, 17, |_| {
            panic!("released scene emitted another event")
        })
        .unwrap();
}

#[test]
fn cancelling_a_track_launch_makes_the_next_scene_slot_own_the_commit_clock() {
    let midi = timeline(
        json!([
            {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,"quant":1,"notes":[{"pitch":60,"length":0.5}]}]},
            {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,"quant":4,"notes":[{"pitch":61,"length":0.5}]}]}
        ]),
        json!({"launchQuant":4,"scenes":[{"index":0,"tempo":90}]}),
    );
    let mut player = midi.new_player();
    player.sync_arrangement(600);
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 1000);
    assert_eq!(player.pending_scene_frame(), Some(1000));
    assert_eq!(player.pending_scene_launch_beat(), Some(2.0));
    assert_eq!(player.pending_slot(0), Some(0));
    assert!(player.cancel_slot(0));
    assert_eq!(player.pending_slot(0), None);
    assert_eq!(player.pending_slot(1), Some(0));
    assert_eq!(player.pending_scene_frame(), Some(2000));
    assert_eq!(player.pending_scene_launch_beat(), Some(4.0));
    let mut anchors = Vec::new();
    let mut changes = Vec::new();
    player
        .process_with_changes_and_clock(
            &midi,
            1401,
            |_| {},
            |change| changes.push(change),
            |offset, beat, bpm| anchors.push((offset, beat, bpm)),
        )
        .unwrap();
    assert!(
        anchors
            .iter()
            .filter(|anchor| anchor.0 < 1400)
            .all(|anchor| anchor.2 == 120.0)
    );
    // Transport.h 47-59: the scene's 90 BPM puts sample 2,000 on beat 3.
    assert_eq!(anchors.last().copied(), Some((1400, 3.0, 90.0)));
    assert_eq!(
        changes,
        [SlotChange {
            track: 1,
            scene: 0,
            frame_offset: 1400,
            started: true
        }]
    );
    assert_eq!(player.pending_scene_frame(), None);
}

#[test]
fn direct_slot_keeps_its_request_when_an_unrelated_scene_is_cancelled() {
    let midi = timeline(
        json!([{"type":1,"sessionSlots":[
            {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"length":0.5}]},
            {"scene":1,"lengthBeats":1,"quant":1,"launchMode":2,"notes":[{"pitch":61,"length":0.5}]},
            {"scene":2,"lengthBeats":1,"launchMode":1},
            {"scene":3,"lengthBeats":1,"launchMode":3}
        ]}, {"type":1,"sessionSlots":[
            {"scene":0,"lengthBeats":1,"notes":[{"pitch":62,"length":0.5}]}
        ]}, {"type":0,"sessionSlots":[{"scene":5,"lengthBeats":1,"audio":{}}]}
        ]),
        json!({"launchQuant":0.5,"scenes":[{"index":0,"tempo":90},{"index":6,"sigNum":7,"sigDen":8}]}),
    );
    let mut player = midi.new_player();
    player.sync_arrangement(100);
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 250);
    assert_eq!(player.queue_slot(&midi, 0, 1).unwrap(), 500);
    assert!(player.cancel_scene());
    assert_eq!(player.pending_scene(), None);
    assert_eq!(player.pending_slot(0), Some(1));
    assert_eq!(player.pending_slot(1), None);
    assert!(matches!(
        player.queue_slot(&midi, 2, 5),
        Err(MidiError::SlotTrack(2))
    ));
    assert!(matches!(
        player.queue_scene(&midi, 5),
        Err(MidiError::SessionAudio(5))
    ));
    assert_eq!(player.pending_slot(0), Some(1));

    player.process(&midi, 401, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), Some((1, 1.0)));
    assert_eq!(player.bpm(), 120.0);
    assert_eq!(player.queue_slot(&midi, 0, 1).unwrap(), 750);
    player.process(&midi, 250, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), None);

    assert_eq!(player.queue_slot(&midi, 0, 0).unwrap(), 1000);
    player.process(&midi, 250, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), Some((0, 2.0)));
    assert_eq!(player.queue_slot(&midi, 0, 4).unwrap(), 1250);
    player.process(&midi, 250, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), None);
}

#[test]
fn syncing_an_indexed_player_does_not_chase_an_already_playing_note() {
    let midi = scene_fixture();
    let mut player = midi.new_player();
    player.sync_arrangement(200);
    player
        .process(&midi, 32, |_| panic!("sync rescheduled a held note"))
        .unwrap();
    player.seek(200);
    let mut chased = Vec::new();
    player
        .process(&midi, 32, |event| chased.push(event))
        .unwrap();
    assert!(matches!(chased[0].kind, MidiEventKind::AllNotesOff));
    assert!(chased.iter().any(|event| event.frame_offset == 0
        && matches!(event.kind, MidiEventKind::NoteOn { pitch: 58, .. })));
}

#[test]
fn smf_discrete_controls_preserve_wire_values_at_the_authored_samples() {
    let midi = timeline(
        json!([{"type":1,"midiClips":[{"lengthBeats":1,"events":[
            {"beat":0,"channel":4,"controller":1,"value":19},
            {"beat":0.25,"channel":4,"channelPressure":75},
            {"beat":0.5,"channel":4,"pitchBend":16383},
            {"beat":1,"channel":4,"controller":1,"value":126},
            {"beat":1,"channel":4,"pitchBend":8192}
        ]}]}]),
        Value::Null,
    );
    let events = arrangement(&midi, 125);
    assert_eq!(events, arrangement(&midi, 511));
    assert_eq!(
        events
            .iter()
            .map(|(frame, event)| (*frame, event.channel, event.kind))
            .collect::<Vec<_>>(),
        [
            (
                0,
                3,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 19
                }
            ),
            (125, 3, MidiEventKind::ChannelPressure { value: 75 }),
            (250, 3, MidiEventKind::PitchBend { value: 16383 }),
            (
                500,
                3,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 126
                }
            ),
            (500, 3, MidiEventKind::PitchBend { value: 8192 }),
        ]
    );
}

#[test]
fn gate_release_withdraws_a_queued_launch_and_repeat_retriggers_until_stop() {
    let midi = timeline(
        json!([{"type":1,"sessionSlots":[
            {"scene":0,"lengthBeats":2,"launchMode":1,"quant":0.25,"notes":[{"pitch":60,"length":1}]},
            {"scene":1,"lengthBeats":2,"launchMode":3,"quant":0,"notes":[{"pitch":61,"length":1}]}
        ]}]),
        json!({"launchQuant":1}),
    );
    let mut player = midi.new_player();
    player.sync_session_only(100);
    assert_eq!(player.queue_slot(&midi, 0, 0).unwrap(), 125);
    assert_eq!(player.release_slot(&midi, 0, 0).unwrap(), Some(500));
    player
        .process(&midi, 401, |_| panic!("released Gate emitted an event"))
        .unwrap();

    assert_eq!(player.queue_slot(&midi, 0, 0).unwrap(), 625);
    player.process(&midi, 125, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), Some((0, 1.25)));
    assert_eq!(player.release_slot(&midi, 0, 0).unwrap(), Some(1000));
    player.process(&midi, 375, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), None);

    assert_eq!(player.queue_slot(&midi, 0, 1).unwrap(), 1001);
    let mut onsets = Vec::new();
    player
        .process(&midi, 380, |event| {
            if let MidiEventKind::NoteOn { pitch: 61, .. } = event.kind {
                onsets.push(event.frame_offset);
            }
        })
        .unwrap();
    assert_eq!(onsets, [0, 124, 249, 374]);
    assert_eq!(player.stop_slot(&midi, 0).unwrap(), 1500);
    player
        .process(&midi, 250, |event| {
            assert!(!matches!(event.kind, MidiEventKind::NoteOn { .. }))
        })
        .unwrap();
    assert_eq!(player.active_slot(&midi, 0), None);
}

#[test]
fn audio_session_spans_split_at_rounded_seams_and_one_shot_end() {
    use crate::SessionAudioSource;
    let midi = timeline(
        json!([{"type":0,"sessionSlots":[
            {"scene":1,"lengthBeats":0.125,"loop":false,"audio":{}},
            {"scene":0,"lengthBeats":1.0/3.0,"audio":{}}
        ]}]),
        json!({"launchQuant":0,"scenes":[{"index":0,"tempo":90}]}),
    );
    let slots: Vec<_> = midi.audio_slots().collect();
    assert_eq!(
        slots
            .iter()
            .map(|slot| (
                slot.track,
                slot.scene,
                slot.manifest_slot_index,
                slot.looped
            ))
            .collect::<Vec<_>>(),
        [(0, 0, 1, true), (0, 1, 0, false)]
    );
    assert!(matches!(
        midi.new_player().queue_scene(&midi, 0),
        Err(MidiError::SessionAudio(0))
    ));
    let mut player = midi.new_player_with_audio();
    player.sync_session_only(0);
    player.queue_scene(&midi, 0).unwrap();
    assert!(matches!(
        player.process(&midi, 1, |_| {}),
        Err(MidiError::SessionAudioSink)
    ));
    assert_eq!(player.position(), 0);
    let mut spans = Vec::new();
    player
        .process_with_audio_segments(
            &midi,
            740,
            |_| {},
            |_| {},
            |_, _, _| {},
            |segment| spans.push(segment),
        )
        .unwrap();
    assert_eq!(
        spans
            .iter()
            .map(|segment| (segment.frame_offset, segment.frames))
            .collect::<Vec<_>>(),
        [(0, 222), (222, 222), (444, 223), (667, 73)]
    );
    assert!(spans.iter().all(|segment| matches!(
        segment.source,
        SessionAudioSource::Slot {
            scene: 0,
            local_frame: 0,
            ..
        }
    )));

    assert_eq!(player.queue_slot(&midi, 0, 1).unwrap(), 740);
    let mut changes = Vec::new();
    spans.clear();
    player
        .process_with_audio_segments(
            &midi,
            100,
            |_| {},
            |change| changes.push(change),
            |_, _, _| {},
            |segment| spans.push(segment),
        )
        .unwrap();
    assert_eq!(
        spans
            .iter()
            .map(|segment| (segment.frame_offset, segment.frames))
            .collect::<Vec<_>>(),
        [(0, 83), (83, 17)]
    );
    assert!(matches!(
        spans[0].source,
        SessionAudioSource::Slot {
            scene: 1,
            local_frame: 0,
            ..
        }
    ));
    assert_eq!(spans[1].source, SessionAudioSource::Silence);
    assert!(matches!(
        changes.last(),
        Some(SlotChange {
            scene: 1,
            frame_offset: 83,
            started: false,
            ..
        })
    ));
}

#[test]
fn an_audio_slot_keeps_its_beats_when_a_slower_tempo_puts_its_start_before_frame_zero() {
    use crate::SessionAudioSource;
    // The reference reads a slot from its own beat counter: RenderSessionAndMonitor.cpp 222-247.
    let at = |bpm| {
        let empty = ProjectDocument::new();
        let mut manifest = empty.manifest().clone();
        manifest["session"] = json!({"launchQuant": 0});
        manifest["tracks"] = json!([
            {"type":0,"sessionSlots":[{"scene":0,"lengthBeats":4,"loop":true,"audio":{}}]},
            {"type":0,"sessionSlots":[{"scene":0,"lengthBeats":8,"loop":false,"audio":{}}]}
        ]);
        let document = empty.with_manifest(manifest).unwrap();
        MidiTimeline::prepare(&document, &TempoMap::constant(bpm).unwrap(), 1_000).unwrap()
    };
    let old = at(120.0);
    let mut player = old.new_player_with_audio();
    player.sync_arrangement(0);
    for track in [0, 1] {
        player.queue_slot(&old, track, 0).unwrap();
    }
    let render = |player: &mut MidiPlayer, midi: &MidiTimeline, frames| {
        let mut slots = Vec::new();
        player
            .process_with_audio_segments(
                midi,
                frames,
                |_| {},
                |_| {},
                |_, _, _| {},
                |segment| {
                    let SessionAudioSource::Slot {
                        local_frame,
                        local_beat,
                        ..
                    } = segment.source
                    else {
                        panic!("{segment:?}");
                    };
                    slots.push((segment.track, local_frame, local_beat));
                },
            )
            .unwrap();
        slots
    };
    render(&mut player, &old, 500);
    assert_eq!(player.beat(), 1.0);
    // Beat 1 of the slot is source frame 1,000 at 60 BPM, although the playhead is at frame 500.
    let slow = at(60.0);
    let mut next = slow.new_player_with_audio();
    let page =
        [0, 1].map(|track| player.active_audio_slot_at_tempo(&old, &next, (500, 0.0), track));
    assert_eq!(page, [Some((0, 1_000)); 2]);
    assert!(player.rebind_session_tempo(&old, &slow, &mut next, (500, 0.0)));
    assert_eq!(player.beat(), 0.5);
    let page = [0, 1].map(|track| player.active_audio_slot_frame(&slow, track));
    assert_eq!(page, [Some((0, 1_000)); 2]);
    let slots = render(&mut player, &slow, 100);
    assert_eq!(slots, [(0, 1_000, 1.0), (1, 1_000, 1.0)]);
}

#[test]
fn a_scene_tempo_keeps_the_playhead_time_or_its_beat_over_a_held_lane() {
    // EngineSessionScenes.cpp 371-380 sets a scene's tempo through Transport.h 47-59 after the row
    // started. The follow keeps its transport beat (423), and a slot its own counter.
    for (bpm, held, landed, follow, repeat) in [
        (90, false, 3.0, 8.0, 4.0),
        (150, false, 5.0, 8.0, 8.0),
        (300, false, 10.0, 12.0, 12.0),
        (90, true, 4.0, 8.0, 8.0),
        (150, true, 4.0, 8.0, 8.0),
    ] {
        let midi = timeline(
            json!([
                {"type":1,"sessionSlots":[
                    {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"length":0.25}]},
                    {"scene":1,"lengthBeats":1,"notes":[{"pitch":72,"length":0.25}]}
                ]},
                {"type":1,"sessionNoStop":[0,1],"sessionSlots":[
                    {"scene":2,"lengthBeats":1,"notes":[{"pitch":48,"length":0.25}]}
                ]}
            ]),
            json!({"launchQuant":4,"scenes":[
                {"index":0,"tempo":bpm,"follow":true,"followBeats":4}, {"index":1}, {"index":2}
            ]}),
        );
        let mut player = midi.new_player();
        player.hold_tempo(held);
        let mut now = 0;
        let mut run = |player: &mut MidiPlayer, frames: u32| {
            let (mut started, mut heard, mut clocks) = (Vec::new(), Vec::new(), Vec::new());
            player
                .process_with_changes_and_clock(
                    &midi,
                    frames,
                    |event| {
                        if let MidiEventKind::NoteOn { pitch, .. } = event.kind {
                            heard.push((now + event.frame_offset, pitch));
                        }
                    },
                    |change| {
                        if change.started {
                            started.push((now + change.frame_offset, change.scene));
                        }
                    },
                    |offset, beat, bpm| clocks.push((now + offset, beat, bpm)),
                )
                .unwrap();
            now += frames;
            (started, heard, clocks)
        };
        run(&mut player, 1_000);
        player.queue_scene(&midi, 0).unwrap();
        let (started, heard, clocks) = run(&mut player, 1_001);
        assert_eq!(started, [(2_000, 0)]);
        assert_eq!(heard, [(2_000, 60)]);
        let clock = *clocks.last().unwrap();
        assert_eq!(clock, (2_000, landed, f64::from(bpm)));
        assert_eq!(player.active_slot(&midi, 0), Some((0, landed)));

        // A slot launched now waits for a boundary of the moved transport.
        let frames = |beats: f64| (beats * 60_000.0 / f64::from(bpm)).round() as u32;
        assert_eq!(
            player.queue_slot(&midi, 1, 2).unwrap(),
            u64::from(2_000 + frames(repeat - landed)),
            "{bpm} BPM, held {held}"
        );
        let (started, heard, _) = run(&mut player, frames(follow - landed));
        let boundary = 2_000 + frames(follow - landed);
        assert_eq!(
            started.iter().find(|(_, scene)| *scene == 1),
            Some(&(boundary, 1)),
            "{bpm} BPM, held {held}"
        );
        // The slot repeats on its own beats until the row follows.
        let hits = (heard.iter()).filter(|(_, pitch)| *pitch == 60);
        let expected = (1..).map(|beat| 2_000 + beat * 60_000 / bpm);
        assert_eq!(
            hits.map(|hit| hit.0).collect::<Vec<_>>(),
            expected.take_while(|at| *at < boundary).collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_scene_tempo_restarts_arrangement_notes_where_the_playhead_lands() {
    // The scene leaves the first track alone.
    let midi = timeline(
        json!([
            {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":32,"notes":[
                {"pitch":40,"start":3.5,"length":1}, {"pitch":41,"start":5,"length":1}
            ]}],"sessionNoStop":[0]},
            {"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[]}]}
        ]),
        json!({"launchQuant":4,"scenes":[{"index":0,"tempo":150}]}),
    );
    let mut player = midi.new_player();
    player.process(&midi, 1_000, |_| {}).unwrap();
    player.queue_scene(&midi, 0).unwrap();
    let mut events = Vec::new();
    player
        .process(&midi, 1_001, |event| {
            events.push((event.frame_offset, event.kind))
        })
        .unwrap();
    let at = |frame: u32| {
        (events.iter())
            .filter(move |(offset, _)| *offset == frame)
            .map(|(_, kind)| kind)
    };
    assert!(at(750).any(|kind| matches!(kind, MidiEventKind::NoteOn { pitch: 40, .. })));
    // Beat 4 becomes beat 5: the first note ends and the second starts.
    assert!(at(1_000).any(|kind| matches!(kind, MidiEventKind::AllNotesOff)));
    assert!(at(1_000).any(|kind| matches!(kind, MidiEventKind::NoteOn { pitch: 41, .. })));
}

#[test]
fn scene_meter_and_tempo_wait_for_global_quant_after_an_earlier_slot() {
    let midi = timeline(
        json!([{"type":1,"sessionSlots":[
            {"scene":0,"lengthBeats":2,"quant":0,"notes":[{"pitch":60,"length":0.5}]}
        ]}]),
        json!({"launchQuant":1, "scenes":[{"index":0,"sigNum":7,"sigDen":8,"tempo":90}]}),
    );
    let mut player = midi.new_player();
    player.sync_arrangement(100);
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 100);
    let mut clocks = Vec::new();
    let mut changes = Vec::new();
    player
        .process_session(
            &midi,
            401,
            |_| {},
            |change| changes.push(change),
            |clock| clocks.push(clock),
            |_, _| {},
        )
        .unwrap();
    assert_eq!(changes.first().unwrap().frame_offset, 0);
    assert!(
        clocks
            .iter()
            .filter(|clock| clock.frame_offset < 400)
            .all(|clock| clock.meter.is_none() && clock.bpm == 120.0)
    );
    let clock = clocks.last().unwrap();
    let meter = SessionMeter {
        numerator: 7,
        denominator: 8,
    };
    assert_eq!(
        (clock.frame_offset, clock.beat, clock.bpm, clock.meter),
        (400, 0.75, 90.0, Some(meter)) // Transport.h 47-59: sample 500 at 90 BPM.
    );
    player.return_to_arrangement();
    assert_eq!(player.scene_meter(), Some(meter));
    player.seek(100);
    assert_eq!(player.scene_meter(), Some(meter));

    let mut stopped = midi.new_player();
    stopped.sync_session_only(100);
    assert_eq!(
        stopped
            .queue_scene_with_clock_running(&midi, 0, false)
            .unwrap(),
        100
    );
    assert_eq!(stopped.scene_meter(), Some(meter));
    assert_eq!(stopped.bpm(), 90.0);
    let change = stopped.take_scene_clock_change().unwrap();
    assert_eq!(
        (change.scene, change.bpm, change.meter),
        (0, Some(90.0), Some(meter))
    );
    stopped.process(&midi, 1_000, |_| {}).unwrap();
    assert_eq!(stopped.take_scene_clock_change(), None);
}

#[test]
fn weighted_slot_gain_follows_clip_and_stops_quantized_without_resuming_arrangement() {
    let midi = timeline(
        json!([
            {"type":1,"sessionSlots":[
                {"scene":0,"lengthBeats":2,"quant":0,"followA":3,"followBeats":0.25,"velocityAmount":1,
                 "notes":[{"pitch":60,"length":0.125,"velocity":1}]},
                {"scene":1,"lengthBeats":2,"quant":0,"notes":[{"pitch":61,"length":0.125,"velocity":1}]}
            ]},
            {"type":1,"sessionSlots":[
                {"scene":2,"lengthBeats":2,"quant":0,"notes":[{"pitch":62,"length":0.125,"velocity":1}]}
            ]}
        ]),
        json!({"launchQuant":1, "follow":true}),
    );
    let mut player = midi.new_player();
    player.sync_session_only(0);
    player.queue_slot_with_velocity(&midi, 0, 0, 0.25).unwrap();
    player.queue_slot(&midi, 1, 2).unwrap();
    let mut onsets = Vec::new();
    player
        .process(&midi, 126, |event| {
            if let MidiEventKind::NoteOn {
                pitch, velocity, ..
            } = event.kind
            {
                onsets.push((event.frame_offset, pitch, velocity));
            }
        })
        .unwrap();
    // The slot gain is no longer rounded to a MIDI step before the note reaches the instrument.
    assert_eq!(
        onsets.iter().map(|on| on.2).collect::<Vec<_>>(),
        [0.25, 1.0, 0.25]
    );
    let onsets: Vec<_> = onsets
        .into_iter()
        .map(|(frame, pitch, velocity)| {
            let byte = crate::velocity_byte(velocity);
            (frame, pitch, crate::normalized_velocity(byte))
        })
        .collect();
    assert_eq!(
        onsets,
        [
            (0, 60, crate::normalized_velocity(32)),
            (0, 62, 1.0),
            (125, 61, crate::normalized_velocity(32))
        ]
    );
    assert_eq!(player.stop_scene(&midi, 1).unwrap(), Some(500));
    assert_eq!(player.active_slot(&midi, 0).map(|slot| slot.0), Some(1));
    let mut changes = Vec::new();
    player
        .process_with_changes(&midi, 375, |_| {}, |event| changes.push(event))
        .unwrap();
    assert_eq!(
        changes,
        [SlotChange {
            track: 0,
            scene: 1,
            frame_offset: 374,
            started: false
        }]
    );
    assert_eq!(player.active_slot(&midi, 1).map(|slot| slot.0), Some(2));
    assert_eq!(player.stop_all_session(&midi).unwrap(), Some(1000));
    player.process(&midi, 500, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 1), None);
}

#[test]
fn session_loop_seam_starts_waiting_slot_and_keeps_its_note_through_next_wrap() {
    let midi = timeline(
        json!([{"type": 1, "sessionSlots": [
            {"scene": 0, "lengthBeats": 8, "notes": [{"pitch": 60, "start": 0, "length": 4}]}
        ]}]),
        json!({"launchQuant": 4}),
    );
    let mut player = midi.new_player();
    player.sync_arrangement(2500); // Beat 5 inside [4.5, 7.5).
    assert_eq!(player.queue_slot(&midi, 0, 0).unwrap(), 4000);
    player.process(&midi, 1250, |_| {}).unwrap();
    assert_eq!(player.pending_slot(0), Some(0));

    player.wrap_session(2250);
    let mut note_on = None;
    player
        .process(&midi, 1500, |event| {
            if let MidiEventKind::NoteOn { note_id, .. } = event.kind {
                assert!(note_on.replace(note_id).is_none());
                assert_eq!(event.frame_offset, 0);
            }
        })
        .unwrap();
    let note_on = note_on.expect("slot fired at the seam");
    player.wrap_session(2250);
    let mut release = Vec::new();
    player
        .process(&midi, 501, |event| release.push(event))
        .unwrap();
    assert_eq!(
        release
            .into_iter()
            .filter(|event| matches!(event.kind, MidiEventKind::NoteOff { note_id, .. } if note_id == note_on))
            .map(|event| event.frame_offset)
            .collect::<Vec<_>>(),
        [500]
    );
}

#[test]
fn f2228_slot_note_with_an_unknown_articulation_uses_the_default_entry() {
    // ArticulationTable.cpp:71-74, which a slot copied to another track relies on.
    use crate::ArticulationAction::KeyOn;
    for (default, expected) in [(Some(1), Some(24)), (None, None)] {
        let mut map = json!({
            "format":"nota-articulation-map","version":1,"articulations":[
                {"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":100}]}
            ]
        });
        if let Some(default) = default {
            map["defaultArticulationId"] = json!(default);
        }
        let midi = timeline(
            json!([{"type":1,"articulationMap":map,"sessionSlots":[{"scene":0,"lengthBeats":4,
                "notes":[{"pitch":67,"start":0,"length":1,"articulation":9}]}]}]),
            json!({"launchQuant":0}),
        );
        let mut player = midi.new_player();
        player.queue_slot(&midi, 0, 0).unwrap();
        let mut keyswitch = None;
        player
            .process(&midi, 10, |event| {
                if let MidiEventKind::ArticulationAction {
                    action: KeyOn { pitch, .. },
                    ..
                } = event.kind
                {
                    keyswitch = Some(pitch);
                }
            })
            .unwrap();
        assert_eq!(keyswitch, expected);
    }
}

#[test]
fn short_wraps_release_and_replay_only_arrangement_switches_without_allocating() {
    use crate::ArticulationAction::{KeyOff, KeyOn};
    let map = json!({
        "format":"nota-articulation-map","version":1,"articulations":[
            {"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":100}]},
            {"id":2,"trigger":"momentary","actions":[{"kind":"keyswitch","data1":30,"data2":100}]}
        ]
    });
    let midi = timeline(
        json!([
            {"type":1,"articulationMap":map,"midiClips":[{"lengthBeats":2,"notes":[
                {"pitch":60,"start":0,"length":1,"articulation":1}
            ]}]},
            {"type":1,"articulationMap":map,"sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[
                {"pitch":67,"start":0,"length":0.25,"articulation":2}
            ]}]}
        ]),
        json!({"launchQuant":0}),
    );
    for session in [false, true] {
        let mut player = midi.new_player();
        if session {
            player.queue_slot(&midi, 1, 0).unwrap();
        }
        let mut edges = Vec::with_capacity(16);
        let collect = |edges: &mut Vec<_>, event: MidiEvent| {
            if let MidiEventKind::ArticulationAction { action, .. } = event.kind {
                edges.push((event.track, event.frame_offset, action));
            }
        };
        player
            .process(&midi, 10, |event| collect(&mut edges, event))
            .unwrap();
        assert_eq!(edges.len(), if session { 2 } else { 1 });
        for _ in 0..4 {
            edges.clear();
            ALLOCATOR_CALLS.set(0);
            if session {
                player.wrap_session(0);
            } else {
                player.wrap_arrangement(0, None);
            }
            player
                .process(&midi, 10, |event| {
                    assert_ne!(event.kind, MidiEventKind::AllNotesOff);
                    collect(&mut edges, event);
                })
                .unwrap();
            assert_eq!(ALLOCATOR_CALLS.get(), 0);
            assert!(
                matches!(
                    edges.as_slice(),
                    [
                        (0, 0, KeyOff { pitch: 24, .. }),
                        (0, 0, KeyOn { pitch: 24, .. })
                    ]
                ),
                "{edges:?}"
            );
        }
        edges.clear();
        player
            .process(&midi, 100, |event| collect(&mut edges, event))
            .unwrap();
        assert_eq!(edges.len(), if session { 2 } else { 1 });
        assert!(matches!(edges[0], (0, 10, KeyOff { pitch: 24, .. })));
        if session {
            assert!(matches!(edges[1], (1, 75, KeyOff { pitch: 30, .. })));
        }
    }
}

#[test]
fn scene_at_the_rendered_block_end_can_no_longer_be_cancelled() {
    let midi = scene_fixture();
    let mut player = midi.new_player();
    player.sync_arrangement(1990);
    assert_eq!(player.queue_scene(&midi, 0).unwrap(), 2000);
    player.process(&midi, 10, |_| {}).unwrap();
    assert_eq!(player.pending_scene(), Some(0));
    assert_eq!(player.pending_scene_frame(), Some(2000));
    assert!(!player.scene_queued(0));
    assert!(!player.cancel_scene());
    assert!(!player.cancel_scene_row(0));

    let mut applied = Vec::new();
    player
        .process_with_changes(&midi, 1, |_| {}, |change| applied.push(change))
        .unwrap();
    assert_eq!(
        applied,
        [SlotChange {
            track: 0,
            scene: 0,
            frame_offset: 0,
            started: true
        }]
    );
}

#[test]
fn fractional_note_edges_stay_in_their_half_open_render_window() {
    let midi = timeline(
        json!([{"type":1,"midiClips":[{
            "startBeat":0,"lengthBeats":1,
            "notes":[{"pitch":60,"start":0.2015,"length":0.004,"velocity":1.0}]
        }]}]),
        Value::Null,
    );
    let mut events = Vec::new();
    midi.arrangement_track_events(0, 100, 1, |event| events.push((100, event)));
    midi.arrangement_track_events(0, 101, 2, |event| {
        events.push((101 + u64::from(event.frame_offset), event))
    });
    assert_eq!(note_edges(&events), [(100, true, 60), (102, false, 60)]);
}

fn note_edges(events: &[(u64, MidiEvent)]) -> Vec<(u64, bool, u8)> {
    notes(events)
        .into_iter()
        .map(|(frame, on, pitch, _)| (frame, on, pitch))
        .collect()
}

#[test]
fn indexed_and_chased_notes_follow_the_fractional_playhead() {
    for rate in [48_000.0, 48_000.5] {
        let beat = |sample: f64| sample / (rate / 2.0);
        let midi = prepare_fixture(
            json!([{"type":1,"midiClips":[{
                "startBeat":0,"lengthBeats":1,
                "notes":[
                    {"pitch":59,"start":beat(97.125),"length":beat(2.5)},
                    {"pitch":60,"start":beat(101.125),"length":beat(2.5)},
                    {"pitch":61,"start":beat(101.875),"length":beat(1.0)},
                    {"pitch":63,"start":beat(104.125),"length":beat(2.0)}
                ]
            }]}]),
            Value::Null,
            rate,
        );
        for (phase, expected) in [
            (
                0.25,
                [
                    (0, true, 60),
                    (1, true, 61),
                    (2, false, 61),
                    (3, false, 60),
                    (3, true, 63),
                ],
            ),
            (
                -0.25,
                [
                    (1, true, 60),
                    (2, true, 61),
                    (3, false, 60),
                    (3, false, 61),
                    (4, true, 63),
                ],
            ),
        ] {
            let indexed = |blocks: &[u32]| {
                let mut start = 100;
                let mut events = Vec::with_capacity(expected.len());
                ALLOCATOR_CALLS.set(0);
                for &frames in blocks {
                    midi.arrangement_track_events_with_phase(0, start, frames, phase, |event| {
                        events.push((start - 100 + u64::from(event.frame_offset), event));
                    });
                    start += u64::from(frames);
                }
                assert_eq!(ALLOCATOR_CALLS.get(), 0);
                note_edges(&events)
            };
            assert_eq!(indexed(&[5]), expected, "rate {rate}, phase {phase}");
            assert_eq!(indexed(&[1, 1, 3]), expected, "rate {rate}, phase {phase}");

            let mut player = midi.new_player();
            player.wrap_arrangement_with_phase(100, phase, None);
            let mut played = Vec::new();
            player
                .process(&midi, 5, |event| {
                    played.push((u64::from(event.frame_offset), event));
                })
                .unwrap();
            assert_eq!(note_edges(&played), expected, "rate {rate}, phase {phase}");
        }

        let releases = midi.arrangement_loop_releases_at_sample(102.99);
        assert_eq!(releases.len(), 1);
        assert!(matches!(
            releases[0].kind,
            MidiEventKind::NoteOff { pitch: 60, .. }
        ));
    }
}

#[test]
fn recorded_note_edges_truncate_like_nota() {
    for phase in [0.0, 0.25, -0.25] {
        let beat = |sample: f64| 1.0 + (sample + phase) / 4000.0;
        let midi = prepare_fixture(
            json!([{"type":1,"midiClips":[{
                "startBeat":0,"lengthBeats":2,
                "notes":[
                    {"pitch":60,"start":beat(22.99999),"length":0.125},
                    {"pitch":61,"start":beat(23.0),"length":0.125}
                ]
            }]}]),
            Value::Null,
            8000,
        );
        let mut indexed = Vec::new();
        midi.arrangement_track_events_with_phase(0, 4000, 24, phase, |event| {
            indexed.push((u64::from(event.frame_offset), event));
        });
        let mut player = midi.new_player();
        player.seek_with_phase(4000, phase);
        let mut played = Vec::new();
        player
            .process(&midi, 24, |event| {
                played.push((u64::from(event.frame_offset), event));
            })
            .unwrap();
        // 1.00575 * 4000 is 4022.9999999999995, which Nota truncates (RenderMidiAndSynth.cpp
        // 126-150). Taking the phase away first gives 23 again.
        let recorded = if phase == 0.0 { 22 } else { 23 };
        let expected = [(22, true, 60), (recorded, true, 61)];
        assert_eq!(note_edges(&indexed), expected);
        assert_eq!(note_edges(&played), expected);
    }
}

/// Play a track in blocks, from prepared events and through a player.
fn played(midi: &MidiTimeline, block: u32, frames: u64) -> [Vec<(u64, MidiEvent)>; 2] {
    let mut player = midi.new_player();
    let mut out = [Vec::new(), Vec::new()];
    for start in (0..frames).step_by(block as usize) {
        midi.arrangement_track_events(0, start, block, |event| {
            out[0].push((start + u64::from(event.frame_offset), event));
        });
        player
            .process(midi, block, |event| {
                out[1].push((start + u64::from(event.frame_offset), event));
            })
            .unwrap();
    }
    out
}

/// Clips whose edges fall between samples, at 22050.5 samples per beat.
fn fractional_clips() -> MidiTimeline {
    prepare_fixture(
        json!([{"type":1,"midiClips":[
            {"startBeat":0.1,"lengthBeats":2.2,"notes":[
                {"pitch":60,"start":0.3,"length":0.45},
                {"pitch":62,"start":1.0 / 3.0,"length":0.7}
            ],"controllers":[
                {"ctl":1,"beats":[0.1,0.103,0.11,0.112],"values":[0.2_f32,0.8_f32,0.8_f32,0.1_f32]},
                {"ctl":64,"beats":[0.2,0.70001],"values":[1,0]}
            ]},
            {"startBeat":2.5,"lengthBeats":1.1,
             "loop":{"begin":0.1,"end":0.1 + 1.0 / 3.0,"offset":0.2},"notes":[
                {"pitch":65,"start":0.15,"length":0.2},{"pitch":67,"start":0.35,"length":0.3}
            ]}
        ]}]),
        Value::Null,
        44_101,
    )
}

// The frames come from the pinned build's gatherInstrumentNotes (RenderMidiAndSynth.cpp:101-240).
#[test]
fn arrangement_notes_sound_on_the_frames_of_the_pinned_build() {
    let merged = prepare_fixture(
        json!([{"type":1,"midiClips":[{"startBeat":1,"lengthBeats":3.5,"notes":[
            {"pitch":64,"start":1.85,"length":1.499_999_999_999_999_6}
        ]}]}]),
        Value::Null,
        48_000,
    );
    let split = [
        (8820, true, 60),
        (9555, true, 62),
        (18742, false, 60),
        (24990, false, 62),
        (55126, true, 65),
        (56228, false, 65),
        (56228, true, 67),
        (58066, false, 67),
        (59168, true, 65),
        (63578, false, 65),
        (63578, true, 67),
        (65416, false, 67),
        (66519, true, 65),
        (70929, false, 65),
        (70929, true, 67),
        (72766, false, 67),
        (73869, true, 65),
        (78279, false, 65),
        (78279, true, 67),
        (79381, false, 67),
    ];
    for block in [23, 256, 4096] {
        for events in played(&merged, block, 126_000) {
            assert_eq!(
                note_edges(&events),
                [(68400, true, 64), (104_399, false, 64)]
            );
        }
        for events in played(&fractional_clips(), block, 90_000) {
            assert_eq!(note_edges(&events), split);
        }
    }
}

// The values come from the pinned build's clipCtlEvents (RenderLiveMidi.cpp:113-161). It sends a
// value again on each 64-frame step of a call in which the curve moves anywhere, while NDMS sends
// it only on the steps that move, so the two agree on every change.
#[test]
fn clip_controllers_sound_on_the_frames_of_the_pinned_build() {
    for block in [23, 256, 4096] {
        for events in played(&fractional_clips(), block, 90_000) {
            let values = |ctl| -> Vec<_> {
                events
                    .iter()
                    .filter_map(|(frame, event)| match event.kind {
                        MidiEventKind::Controller {
                            controller, value, ..
                        } if controller == ctl => Some((*frame, value.to_bits())),
                        _ => None,
                    })
                    .collect()
            };
            assert_eq!(values(64), [(6615, 1.0f32.to_bits()), (17640, 0)]);
            let wheel = values(1);
            let mut changes = wheel.clone();
            changes.dedup_by_key(|&mut (_, value)| value);
            assert_eq!(
                changes,
                [
                    (4410, 0.2f32.to_bits()),
                    (4445, 1_057_242_206),
                    (4476, 0.8f32.to_bits()),
                    (4637, 1_060_294_791),
                    (4674, 0.1f32.to_bits()),
                ]
            );
            assert!(wheel.len() < 9, "{wheel:?}");
        }
    }
}

#[test]
fn exact_sample_grid_note_after_noninteger_rate_seek() {
    let midi = prepare_fixture(
        json!([{"type":1,"midiClips":[{
            "startBeat":0,"lengthBeats":8,
            "notes":[{"pitch":60,"start":4,"length":0.25}]
        }]}]),
        Value::Null,
        48_000.5,
    );
    let mut player = midi.new_player();
    // Four beats at 120 BPM and 48000.5 Hz is exactly sample 96001.
    for (phase, offset) in [(0.0, 1), (0.25, 0), (-0.25, 1)] {
        player.seek_with_phase(96_000, phase);
        let mut played = Vec::new();
        player
            .process(&midi, 2, |event| {
                played.push((u64::from(event.frame_offset), event));
            })
            .unwrap();
        assert_eq!(note_edges(&played), [(offset, true, 60)]);
    }
    player.seek(96_000);
    let mut played = Vec::new();
    player
        .process(&midi, 2, |event| {
            played.push((u64::from(event.frame_offset), event));
        })
        .unwrap();
    assert_eq!(note_edges(&played), [(1, true, 60)]);
}

#[test]
fn fractional_seek_and_wrap_preserve_the_session_slot_clock() {
    let rate = 48_000.5;
    let beat = |sample: f64| sample / (rate / 2.0);
    let midi = prepare_fixture(
        json!([
            {"type":1,"sessionSlots":[{
                "scene":0,"lengthBeats":1,
                "notes":[
                    {"pitch":60,"start":0,"length":beat(2.75)},
                    {"pitch":61,"start":beat(4.75),"length":beat(1.5)}
                ]
            }]},
            {"type":1,"midiClips":[{
                "startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":63,"start":beat(200.5),"length":beat(3.0)}]
            }]}
        ]),
        json!({"launchQuant":0}),
        rate,
    );
    let mut player = midi.new_player();
    player.sync_arrangement_with_phase(100, 0.25);
    player.queue_slot_immediate(&midi, 0, 0).unwrap();
    let process = |player: &mut crate::MidiPlayer, frames| {
        let mut events = Vec::new();
        player
            .process(&midi, frames, |event| {
                events.push((u64::from(event.frame_offset), event));
            })
            .unwrap();
        note_edges(&events)
    };
    assert_eq!(process(&mut player, 2), [(0, true, 60)]);
    player.seek_session_with_phase(200, -0.25);
    assert_eq!(
        process(&mut player, 3),
        [(0, false, 60), (0, true, 63), (2, true, 61)]
    );
    player.wrap_session_with_phase(300, 0.25);
    assert_eq!(process(&mut player, 3), [(1, false, 61)]);
}

#[test]
fn pattern_clearing_a_playing_slot_releases_the_last_channel_and_keeps_queued_launches() {
    let prepare = |notes| {
        timeline(
            json!([{"type":1,"sessionSlots":[
                {"scene":1,"quant":0,"lengthBeats":1,"notes":notes},
                {"scene":0,"quant":2,"lengthBeats":1,"notes":[]}
            ]}]),
            json!({"launchQuant":0}),
        )
    };
    let mut old = prepare(json!([{"pitch":60,"start":0,"length":0.9,"channel":7,
        "velocity":0.8,"mpe":{"bendRoute":[0,71],"pressure":[0.0,0.5,0.75,0.9]}}]));
    let mut cleared = prepare(json!([]));
    let mut player = old.new_player();
    player.queue_slot(&old, 0, 1).unwrap();
    let mut events = vec![];
    player
        .process(&old, 125, |event| events.push(event))
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, MidiEventKind::NoteOn { pitch: 60, .. }))
    );
    assert!(events.iter().any(|e| matches!(
        e.kind,
        MidiEventKind::Expression {
            dimension: ExpressionDimension::Pressure,
            ..
        }
    )));
    player.queue_slot(&old, 0, 0).unwrap();
    let mut prepared = cleared.new_player();
    assert!(player.rebind_session_tracks(&old, &mut cleared, &mut prepared, Some, Some));
    events.clear();
    player
        .process(&cleared, 125, |event| events.push(event))
        .unwrap();
    assert_eq!(player.active_slot_position(&cleared, 0), Some(0.5));
    assert_eq!(player.pending_slot(0), Some(0));
    assert!(
        events
            .iter()
            .any(|e| e.channel == 6 && matches!(e.kind, MidiEventKind::AllNotesOff))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, MidiEventKind::NoteOn { .. }))
    );
    let mut prepared = old.new_player();
    assert!(player.rebind_session_tracks(&cleared, &mut old, &mut prepared, Some, Some));
    events.clear();
    player.process(&old, 1, |event| events.push(event)).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.kind, MidiEventKind::NoteOn { pitch: 60, .. }))
    );
    assert!(events.iter().any(|e| matches!(
        e.kind,
        MidiEventKind::Expression {
            dimension: ExpressionDimension::Pressure,
            ..
        }
    )));
}

#[test]
fn resizing_an_active_midi_slot_releases_old_notes_and_chases_the_new_loop_phase() {
    let prepare = |length| {
        timeline(
            json!([{"type":1,"sessionSlots":[
                {"scene":0,"quant":0,"lengthBeats":length,"notes":[
                    {"pitch":60,"start":0.2,"length":0.1},
                    {"pitch":62,"start":0.5,"length":0.4}
                ]},
                {"scene":1,"quant":2}
            ]}]),
            json!({"launchQuant":0}),
        )
    };
    let old = prepare(1.0);
    let mut next = prepare(0.5);
    let mut active = old.new_player();
    active.queue_slot(&old, 0, 0).unwrap();
    let mut old_events = Vec::new();
    active
        .process(&old, 375, |event| {
            old_events.push((u64::from(event.frame_offset), event))
        })
        .unwrap();
    assert!(
        notes(&old_events)
            .iter()
            .any(|&(frame, on, pitch, _)| (frame, on, pitch) == (250, true, 62))
    );
    assert_eq!(active.queue_slot(&old, 0, 1).unwrap(), 1000);

    let mut prepared = next.new_player();
    assert!(active.rebind_session_tracks(&old, &mut next, &mut prepared, Some, Some));
    assert_eq!(active.active_slot_position(&next, 0), Some(0.25));
    assert_eq!(active.pending_slot(0), Some(1));
    let mut events = Vec::new();
    active
        .process(&next, 126, |event| {
            events.push((375 + u64::from(event.frame_offset), event))
        })
        .unwrap();
    assert!(events.iter().any(|(frame, event)| *frame == 375 && matches!(event.kind, MidiEventKind::AllNotesOff)));
    assert_eq!(
        notes(&events)
            .into_iter()
            .map(|(frame, on, pitch, _)| (frame, on, pitch))
            .collect::<Vec<_>>(),
        [(375, true, 60), (400, false, 60)]
    );
}

fn follow_fixture(action: u8, bypass: bool, enabled: bool, beats: f64) -> MidiTimeline {
    timeline(
        json!([{"type":1, "sessionSlots":[
            {"scene":0, "lengthBeats":4, "followA":action, "followBeats":beats, "followBypass":bypass},
            {"scene":1, "lengthBeats":4, "quant":8}
        ]}]),
        json!({"launchQuant":0, "follow":enabled}),
    )
}

#[test]
fn live_follow_changes_use_elapsed_beats_without_relaunching() {
    let next = (4, false, true, 4.);
    let bypass = (4, true, true, 4.);
    let none = (0, false, true, 4.);
    let disabled = (4, false, false, 4.);
    for (before, after, expected) in [
        (next, next, Some(4.)),
        (next, bypass, None),
        (bypass, next, Some(4.)),
        (none, next, Some(4.)),
        (next, none, None),
        (next, disabled, None),
        (disabled, next, Some(4.)),
        (next, (4, false, true, 3.), Some(3.)),
        (next, (4, false, true, 7.), Some(7.)),
        (next, (4, false, true, 1.), Some(2.)),
        (next, (4, false, true, 0.), Some(4.)),
    ] {
        let old = follow_fixture(before.0, before.1, before.2, before.3);
        let new = follow_fixture(after.0, after.1, after.2, after.3);
        let mut player = old.new_player();
        player.queue_slot(&old, 0, 0).unwrap();
        player.process(&old, 1000, |_| {}).unwrap();
        assert!(player.rebind_session(&old, &new, &mut new.new_player()));
        assert_eq!(player.active_slot(&new, 0), Some((0, 0.)));
        let mut starts = vec![];
        player
            .process_with_changes(
                &new,
                3000,
                |_| {},
                |event| {
                    if event.started {
                        starts.push((event.scene, event.frame_offset));
                    }
                },
            )
            .unwrap();
        let wanted: Vec<_> = expected
            .map(|beat| (1, ((beat - 2.) * 500.) as u32))
            .into_iter()
            .collect();
        assert_eq!(starts, wanted, "{before:?} to {after:?}");
        assert_eq!(
            player.active_slot(&new, 0),
            Some(expected.map_or((0, 0.), |beat| (1, beat)))
        );
    }
}

#[test]
fn live_follow_bypass_skips_elapsed_cycles_even_while_queued_and_globally_disabled() {
    let held = follow_fixture(4, true, false, 4.);
    let disabled = follow_fixture(4, false, false, 4.);
    let enabled = follow_fixture(4, false, true, 4.);
    let mut player = held.new_player();
    player.queue_slot(&held, 0, 0).unwrap();
    player.process(&held, 2500, |_| {}).unwrap();
    player.queue_slot(&held, 0, 1).unwrap();
    assert!(player.rebind_session(&held, &disabled, &mut disabled.new_player()));
    player.process(&disabled, 500, |_| {}).unwrap();
    assert!(player.cancel_slot(0));
    assert!(player.rebind_session(&disabled, &enabled, &mut enabled.new_player()));
    player.process(&enabled, 1000, |_| {}).unwrap();
    assert_eq!(player.active_slot(&enabled, 0), Some((0, 0.)));
    player.process(&enabled, 1, |_| {}).unwrap();
    assert_eq!(player.active_slot(&enabled, 0), Some((1, 8.)));
}

/// EngineSessionScenes.cpp 421-427: a row queues the next one a launch quantum before its own time
/// runs out, and SessionPlayer.cpp 41-53 starts that one at the first boundary after it.
#[test]
fn a_scene_follow_is_queued_one_quantum_early_and_counts_from_the_time_it_was_given() {
    let run = |quant: f64, beats: [f64; 2], slot_quant: f64, moves: &[(f64, f64)]| {
        let midi = timeline(
            json!([{"type":1,"sessionSlots":[
                {"scene":0,"lengthBeats":1},
                {"scene":1,"lengthBeats":1,"quant":slot_quant},
                {"scene":2,"lengthBeats":1}
            ]}]),
            json!({"launchQuant":quant,"scenes":[
                {"index":0,"follow":true,"followBeats":beats[0]},
                {"index":1,"follow":true,"followBeats":beats[1]}, {"index":2}
            ]}),
        );
        let mut player = midi.new_player();
        player.queue_scene(&midi, 0).unwrap();
        let mut started = Vec::new();
        let mut run = |player: &mut MidiPlayer, frames: u64| {
            let from = player.position();
            player
                .process_with_changes(
                    &midi,
                    frames as u32,
                    |_| {},
                    |change| {
                        if change.started {
                            let frame = from + u64::from(change.frame_offset);
                            started.push((change.scene, frame as f64 / 500.0));
                        }
                    },
                )
                .unwrap();
        };
        let frame = |beat: f64| (beat * 500.0) as u64;
        for &(at, landing) in moves {
            let frames = frame(at) - player.position();
            run(&mut player, frames);
            if landing == 0.0 {
                player.wrap_session(0);
            } else {
                player.seek_session(frame(landing));
            }
        }
        run(&mut player, 10_000);
        started
    };
    // A row's time that ends between two boundaries hands over at the earlier one, and the
    // following row's time still counts from where the first one ran out.
    assert_eq!(run(4., [6., 4.], -1., &[]), [(0, 0.), (1, 4.), (2, 8.)]);
    assert_eq!(run(4., [8., 6.], -1., &[]), [(0, 0.), (1, 8.), (2, 12.)]);
    assert_eq!(run(1., [2.5, 2.], -1., &[]), [(0, 0.), (1, 2.), (2, 4.)]);
    // A row shorter than the quantum plays until the next boundary.
    assert_eq!(run(4., [2., 2.], -1., &[]), [(0, 0.), (1, 4.), (2, 8.)]);
    assert_eq!(run(0., [2.5, 2.], -1., &[]), [(0, 0.), (1, 2.5), (2, 4.5)]);
    // A slot with its own quantum takes its own first boundary after the row was queued.
    assert_eq!(run(4., [8., 8.], 1., &[]), [(0, 0.), (1, 5.), (2, 16.)]);

    // The time is a position in the song: a loop that ends before it never gets there.
    let loops = [(3., 0.); 4];
    assert_eq!(run(4., [8., 8.], -1., &loops), [(0, 0.), (1, 8.), (2, 16.)]);
    // A row that was queued before the loop's end starts where the loop lands.
    assert_eq!(
        run(4., [8., 8.], -1., &[(6., 0.)]),
        [(0, 0.), (1, 0.), (2, 16.)]
    );
    // A seek past the time lets the next boundary start the row.
    assert_eq!(
        run(4., [8., 4.], -1., &[(1., 9.)]),
        [(0, 0.), (1, 12.), (2, 16.)]
    );
}

/// EngineSession.cpp 269-284 and EngineSessionScenes.cpp 387: the tempo and signature wait for
/// their own position in the song, after the row has started.
#[test]
fn a_scene_clock_waits_for_its_position_in_the_song() {
    let midi = timeline(
        json!([{"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1}]}]),
        json!({"launchQuant":4,"scenes":[{"index":0,"tempo":60,"sigNum":3,"sigDen":4}]}),
    );
    let mut player = midi.new_player();
    player.process(&midi, 2_500, |_| {}).unwrap();
    player.queue_scene(&midi, 0).unwrap();
    player.process(&midi, 500, |_| {}).unwrap();
    // The loop ends on beat 6, before the boundary on beat 8.
    player.wrap_session(1_000);
    player.process(&midi, 2_000, |_| {}).unwrap();
    assert_eq!(player.active_scene(), Some(0));
    assert_eq!((player.bpm(), player.scene_meter()), (120.0, None));
    player.wrap_session(1_000);
    player.process(&midi, 2_999, |_| {}).unwrap();
    assert_eq!((player.bpm(), player.scene_meter()), (120.0, None));
    player.process(&midi, 2, |_| {}).unwrap();
    assert_eq!(player.bpm(), 60.0);
    assert!(player.scene_meter().is_some());
}

#[test]
fn live_follow_scene_uses_current_global_switch_and_scene_interval() {
    let prepare = |enabled, beats| {
        timeline(
            json!([{"type":1,"sessionSlots":[{"scene":0},{"scene":1}]}]),
            json!({"launchQuant":1, "follow":enabled, "scenes":[{"index":0,"follow":true,"followBeats":beats}]}),
        )
    };
    for (old_enabled, enabled, interval, expected) in [
        (true, false, 4., None),
        (false, true, 4., Some(4.)),
        (true, true, 6., Some(6.)),
    ] {
        let old = prepare(old_enabled, 4.);
        let next = prepare(enabled, interval);
        let mut player = old.new_player();
        player.queue_scene(&old, 0).unwrap();
        player.process(&old, 1000, |_| {}).unwrap();
        assert!(player.rebind_session(&old, &next, &mut next.new_player()));
        player.process(&next, 2500, |_| {}).unwrap();
        assert_eq!(
            player.active_slot(&next, 0),
            Some(expected.map_or((0, 0.), |beat| (1, beat)))
        );
    }
}

#[test]
fn bend_routes_follow_arrangement_and_slot_ids_without_reusing_muted_notes() {
    use crate::BendRoute;
    let midi = timeline(
        json!([{"type":1,"midiClips":[{"lengthBeats":1,"notes":[
            {"pitch":60,"length":1,"muted":true},
            {"pitch":61,"length":1,"mpe":{"bend":[0,1],"bendRoute":[0,65]}},
            {"pitch":62,"length":1,"mpe":{"pressure":[0,1],"bendRoute":[0,1536]}},
            {"pitch":63,"length":1,"mpe":{"bend":[0,1],"bendRoute":[0,31]}}
        ]}],"sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[
            {"pitch":65,"length":1,"mpe":{"bend":[0,-5],"bendRoute":[0,308736]}}
        ]}]}]),
        json!({"launchQuant":0}),
    );
    let routes: Vec<_> = notes(&arrangement(&midi, 64))
        .into_iter()
        .filter_map(|(_, on, pitch, id)| on.then_some((pitch, midi.bend_route(id))))
        .collect();
    assert_eq!(
        routes,
        [(61, BendRoute::new(1, 2, None)), (62, None), (63, None)]
    );
    let mut player = midi.new_player();
    player.queue_scene(&midi, 0).unwrap();
    let mut attacks = Vec::new();
    player
        .process(&midi, 1050, |event| {
            if let MidiEventKind::NoteOn { note_id, .. } = event.kind {
                attacks.push(midi.bend_route(note_id));
            }
        })
        .unwrap();
    assert_eq!(attacks, [BendRoute::new(0, 48, Some(74)); 3]);
    assert_eq!(midi.bend_route(u64::MAX), None);
}

#[test]
fn bend_route_packing_matches_nota_channel_range_and_cc_limits() {
    use crate::BendRoute;
    for (packed, channel, range, cc) in [
        (65, 1, 2, None),
        (1536, 0, 48, None),
        (4128, 0, 1, Some(0)),
        (494608, 16, 96, Some(119)),
    ] {
        let route = BendRoute::from_packed(packed).unwrap();
        assert_eq!(
            (route.channel(), route.range(), route.controller()),
            (channel, range, cc)
        );
        assert_eq!(BendRoute::new(channel, range, cc).unwrap().packed(), packed);
    }
    for invalid in [0, 1, 32 + 17, 97 << 5, (121 << 12) + 65, u32::MAX] {
        assert_eq!(BendRoute::from_packed(invalid), None);
    }
}

/// EngineSession.cpp:556-584 launches the clip that a MIDI take adds to, on the clip's own
/// quantum. The recorded audio of a slot stays silent under its new take (:510-515).
#[test]
fn f2228_a_take_over_a_clip_plays_a_midi_slot_and_silences_an_audio_track() {
    let note = json!([{"pitch": 60, "start": 0, "length": 1}]);
    let midi = timeline(
        json!([
            {"type": 1, "sessionSlots": [
                {"scene": 0, "lengthBeats": 4, "notes": note},
                {"scene": 1, "lengthBeats": 4, "quant": 1, "legato": true, "notes": note}
            ]},
            {"type": 1}
        ]),
        json!({"launchQuant": 4}),
    );
    let onsets = |scene, immediate| {
        let mut player = midi.new_player();
        player.sync_arrangement(500); // Beat 1.
        let at = player.queue_empty_recording(&midi, 0, scene, immediate)?;
        let mut onsets = Vec::new();
        player
            .process(&midi, 3_000, |event| {
                if matches!(event.kind, MidiEventKind::NoteOn { .. }) {
                    onsets.push(500 + u64::from(event.frame_offset));
                }
            })
            .unwrap();
        Ok::<_, MidiError>((at, onsets))
    };
    assert_eq!(onsets(0, false).unwrap(), (2_000, vec![2_000]));
    assert_eq!(onsets(0, true).unwrap(), (500, vec![500, 2_500]));
    // The clip's own quantum of one beat, which is this frame.
    assert_eq!(onsets(1, false).unwrap(), (500, vec![500, 2_500]));

    // A legato clip starts at its first beat, where the take counts from.
    let mut player = midi.new_player();
    player.queue_slot_immediate(&midi, 0, 0).unwrap();
    player.process(&midi, 750, |_| {}).unwrap();
    player.queue_empty_recording(&midi, 0, 1, true).unwrap();
    player.process(&midi, 1, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 0), Some((1, 1.5)));
    assert!(player.active_slot_position(&midi, 0).unwrap() < 0.01);

    let mut player = midi.new_player();
    player.queue_empty_recording(&midi, 1, 0, true).unwrap();
    player.process(&midi, 100, |_| {}).unwrap();
    assert_eq!(player.active_slot(&midi, 1), None);
}
