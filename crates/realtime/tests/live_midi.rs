// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_engine::LiveMidiKind as MidiEventKind;
use ndms_engine::{GraphMap, LIVE_MIDI_CAPACITY, LiveMidiEvent, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{Control, GraphStamp, LiveMidiSubmitError, connect};
use serde_json::json;

fn renderer() -> Renderer {
    Renderer::prepare(&song(), 48_000).unwrap()
}

fn song() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0}}]}))
        .unwrap()
}

/// Publish the next version of a project whose tracks and devices keep their places.
fn publish_version(
    control: &mut Control,
    stamp: GraphStamp,
    old: &ProjectDocument,
    next: &ProjectDocument,
) {
    let renderer = Renderer::prepare(next, 48_000).unwrap();
    control
        .publish_edit(stamp, renderer, GraphMap::in_place(old, next))
        .unwrap();
}

fn event(kind: MidiEventKind) -> LiveMidiEvent {
    LiveMidiEvent::new(ndms_engine::MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    })
}

#[test]
fn stopped_endpoint_consumes_live_events_and_rejects_superseded_events() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 91.0 / 127.0,
    });
    let controller = event(MidiEventKind::ControlChange {
        controller: 1,
        value: 91,
    });
    control
        .enqueue_live_midi(stamp, &[press, controller])
        .unwrap();
    assert_eq!(control.delivered_controller(0, 1), None);
    let mut output = [0.0; 512];
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|value| value.abs() > 1e-4));
    assert_eq!(control.delivered_controller(0, 1), Some(91.0 / 127.0));
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);

    control.enqueue_live_midi(stamp, &[controller]).unwrap();
    control.stop();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 512]);
    assert_eq!(control.delivered_controller(0, 1), None);
    assert_eq!(control.live_midi_stats().stale_batches, 1);

    let replacement = GraphStamp {
        generation: 2,
        revision: 1,
    };
    control.publish(replacement, renderer()).unwrap();
    assert_eq!(
        control.enqueue_live_midi(stamp, &[press]),
        Err(LiveMidiSubmitError::Stale)
    );
    control
        .enqueue_live_midi(replacement, &[press; LIVE_MIDI_CAPACITY])
        .unwrap();
    assert_eq!(
        control.enqueue_live_midi(replacement, &[press]),
        Err(LiveMidiSubmitError::Full)
    );
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|value| value.abs() > 1e-4));
    assert_eq!(control.live_midi_stats().rejected, 2);
}

/// Nota writes a held control to the device itself, whether or not the transport runs.
#[test]
fn a_held_control_changes_the_note_played_while_the_transport_is_stopped() {
    use ndms_engine::{EffectId, EffectTarget, NodeId};
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":1,
            "instrument":{"kind":0},
            "devices":[{"builtinKind":4,"params":[0.0]}]
        }]}))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let gain = EffectTarget::Insert(EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    });
    let render = |touches: &[(EffectTarget, u32, f32)]| {
        let graph = Renderer::prepare(&doc, 48_000).unwrap();
        let (mut control, mut audio) = connect(graph, stamp);
        let press = event(MidiEventKind::NoteOn {
            note_id: u64::MAX,
            pitch: 69,
            velocity: 0.75,
        });
        control.enqueue_live_midi(stamp, &[press]).unwrap();
        let mut peak = |control: &mut ndms_realtime::Control, touches: &[_]| {
            assert!(control.preview_effect_parameters(stamp, touches));
            let mut last = 0.0_f32;
            for _ in 0..40 {
                let mut output = [0.0; 1024];
                check_callback(|| audio.process_interleaved(&mut output, 2));
                last = output
                    .iter()
                    .fold(0.0, |peak, sample| peak.max(sample.abs()));
            }
            assert!(!control.snapshot().playing);
            last
        };
        [peak(&mut control, touches), peak(&mut control, &[])]
    };
    let saved = render(&[]);
    assert!(saved.iter().all(|peak| *peak > 0.001), "{saved:?}");
    let [held, released] = render(&[(gain, 0, -24.0)]);
    let ratio = 10.0_f32.powf(-24.0 / 20.0);
    assert!(
        (held / saved[0] - ratio).abs() < 1e-3,
        "held {held} of {saved:?}"
    );
    assert!(
        (released / saved[1] - 1.0).abs() < 1e-3,
        "released {released} of {saved:?}"
    );
}

#[test]
fn switching_projects_drops_midi_already_queued_during_playback() {
    let old = GraphStamp {
        generation: 1,
        revision: 4,
    };
    let new = GraphStamp {
        generation: 2,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), old);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 91.0 / 127.0,
    });
    let controller = |value| {
        event(MidiEventKind::ControlChange {
            controller: 1,
            value,
        })
    };
    let mut output = [0.0; 512];
    control.play();
    control.enqueue_live_midi(old, &[press]).unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(control.snapshot().playing);
    assert_eq!(control.snapshot().position, 256);
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));

    control
        .enqueue_live_midi(old, &[press, controller(91)])
        .unwrap();
    control.publish(new, renderer()).unwrap();
    control.play();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    let snapshot = control.snapshot();
    assert_eq!(snapshot.stamp, new);
    assert_eq!(snapshot.position, 256);
    assert!(snapshot.playing);
    assert_eq!(output, [0.0; 512]);
    assert_eq!(control.delivered_controller(0, 1), None);
    assert_eq!(control.live_midi_stats().stale_batches, 1);

    control
        .enqueue_live_midi(new, &[press, controller(45)])
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));
    assert_eq!(control.delivered_controller(0, 1), Some(45.0 / 127.0));
    assert_eq!(control.live_midi_stats().stale_batches, 1);
}

thread_local! {
    static MEMORY: Cell<Option<usize>> = const { Cell::new(None) };
}

struct TestAllocator;

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

fn count_operation() {
    let _ = MEMORY.try_with(|state| {
        if let Some(count) = state.get() {
            state.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_operation();
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn check_callback(operation: impl FnOnce()) {
    MEMORY.set(Some(0));
    operation();
    assert_eq!(MEMORY.replace(None), Some(0));
}

#[test]
fn instrument_bypass_fades_a_held_voice_and_requires_a_new_press() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let press = event(MidiEventKind::NoteOn {
        note_id: u64::MAX,
        pitch: 69,
        velocity: 110.0 / 127.0,
    });
    let mut output = [0.0; 1024];
    control.enqueue_live_midi(stamp, &[press]).unwrap();
    for _ in 0..8 {
        check_callback(|| audio.process_interleaved(&mut output, 2));
    }
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |max, x| max.max(x.abs()));
    let playing = peak(&output);
    assert!(playing > 0.01);

    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":1,"instrument":{"kind":0,"bypassed":true}
        }]}))
        .unwrap();
    let off = GraphStamp {
        revision: 2,
        ..stamp
    };
    publish_version(&mut control, off, &song(), &doc);
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(peak(&output[..64]) > playing * 0.2);
    assert_eq!(output[1022..], [0.0; 2]);
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 1024]);

    let on = GraphStamp {
        revision: 3,
        ..stamp
    };
    publish_version(&mut control, on, &doc, &song());
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(output, [0.0; 1024]);
    control.enqueue_live_midi(on, &[press]).unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(peak(&output) > 0.01);
}

#[test]
fn instrument_parameter_edit_preserves_held_voice_and_note_off() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let next_stamp = GraphStamp {
        revision: 2,
        ..stamp
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 14}}]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let before = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(renderer, stamp);
    let press = |note_id, pitch| {
        event(MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 91.0 / 127.0,
        })
    };
    let release = |note_id, pitch| {
        event(MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        })
    };
    let typing = 0xc000_0000_0000_0045;
    let remote = 0xa000_0000_0000_00c0;
    let queued = 0xa000_0000_0000_00dc;
    control
        .enqueue_live_midi(
            stamp,
            &[press(typing, 69), press(remote, 64), press(queued, 92)],
        )
        .unwrap();
    let mut output = [0.0; 1024];
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(
        before.sounding_notes(0),
        Some([0, (1 << 5) | (1 << 28) | 1])
    );
    control
        .enqueue_live_midi(stamp, &[release(queued, 92)])
        .unwrap();

    // Pentad amp sustain
    let state = ndms_instruments::with_parameter_value(14, None, 55, 0.2).unwrap();
    let (edited, state) = document.with_plugin_state(&state).unwrap();
    let mut manifest = edited.manifest().clone();
    manifest["tracks"][0]["instrument"]["state"] = json!(state);
    let edited = edited.with_manifest(manifest).unwrap();
    let mut next = Renderer::prepare(&edited, 48_000).unwrap();
    let after = next.observe_instruments().unwrap().unwrap();
    control
        .publish_edit(next_stamp, next, GraphMap::in_place(&document, &edited))
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 1e-4));
    assert_eq!(after.sounding_notes(0), Some([0, (1 << 5) | 1]));
    assert_eq!(
        control.pressed_pitches(next_stamp, 0),
        (1 << 69) | (1 << 64)
    );

    control
        .enqueue_live_midi(next_stamp, &[release(remote, 64), press(remote, 64)])
        .unwrap();
    control
        .enqueue_live_midi(stamp, &[release(typing, 69), release(remote, 64)])
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(after.sounding_notes(0), Some([0, 1]));
    assert_eq!(control.pressed_pitches(next_stamp, 0), 1 << 64);
    assert_eq!(control.live_midi_stats().stale_batches, 1);

    control
        .enqueue_live_midi(next_stamp, &[release(remote, 64)])
        .unwrap();
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(after.sounding_notes(0), Some([0; 2]));
    assert_eq!(control.pressed_pitches(next_stamp, 0), 0);

    let another_project = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control
        .publish(
            another_project,
            Renderer::prepare(&document, 48_000).unwrap(),
        )
        .unwrap();
    control
        .enqueue_live_midi(another_project, &[press(typing, 69)])
        .unwrap();
    assert_eq!(
        control.enqueue_live_midi(stamp, &[release(typing, 69)]),
        Err(LiveMidiSubmitError::Stale)
    );
    check_callback(|| audio.process_interleaved(&mut output, 2));
    assert_eq!(control.pressed_pitches(another_project, 0), 1 << 69);
}

#[test]
fn pressed_pitches_follow_live_keys_without_allocating_or_following_sustain() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":4,"notes":[
                        {"pitch":72,"start":0,"length":2,"velocity":0.8}
                    ]}
                ]},
                {"type":1,"instrument":{"kind":0}}
            ]
        }))
        .unwrap();
    let prepare = || Renderer::prepare(&document, 48_000).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(prepare(), stamp);
    let mut output = [[0.0; 2]; 256];
    let mut block = || check_callback(|| audio.process(&mut output));

    let key = |track, channel, note_id, pitch, velocity: u8| {
        LiveMidiEvent::new(ndms_engine::MidiWireEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel,
            kind: MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: f32::from(velocity) / 127.0,
            },
        })
    };
    control.play();
    block();
    assert!(control.snapshot().peak[0] > 0.0);
    assert_eq!(control.pressed_pitches(stamp, 0), 0);

    let local = key(0, 0, 18, 60, 96);
    let peer = key(0, 0, 19, 60, 96);
    let highest = key(0, 15, 20, 127, 96);
    let other = key(1, 0, 21, 67, 96);
    let sustain = event(MidiEventKind::ControlChange {
        controller: 64,
        value: 127,
    });
    control
        .enqueue_live_midi(stamp, &[local, peer, highest, other, sustain])
        .unwrap();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), (1 << 60) | (1 << 127));
    assert_eq!(control.pressed_pitches(stamp, 1), 1 << 67);

    control
        .enqueue_live_midi(
            stamp,
            &[event(MidiEventKind::NoteOff {
                note_id: 18,
                pitch: 60,
                velocity: 0,
            })],
        )
        .unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), (1 << 60) | (1 << 127));
    control
        .enqueue_live_midi(stamp, &[key(0, 0, 19, 60, 0), key(0, 15, 20, 127, 0)])
        .unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    assert_eq!(control.delivered_controller(0, 64), Some(1.0));
    assert_eq!(control.pressed_pitches(stamp, 1), 1 << 67);

    control.enqueue_live_midi(stamp, &[local]).unwrap();
    block();
    control.stop();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    assert_eq!(control.pressed_pitches(stamp, 1), 0);

    control.enqueue_live_midi(stamp, &[other]).unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 1), 1 << 67);
    let replacement = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control.publish(replacement, prepare()).unwrap();
    assert_eq!(control.pressed_pitches(stamp, 1), 0);
    assert_eq!(control.pressed_pitches(replacement, 1), 0);
    block();
    assert_eq!(control.pressed_pitches(replacement, 1), 0);
}

#[test]
fn quick_chord_and_retrigger_keep_pedal_order_across_callbacks() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let key = |pitch: u8, velocity| {
        event(MidiEventKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity,
        })
    };
    let pedal = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    let mut frames = [[0.0; 2]; 512];
    let mut block = || check_callback(|| audio.process(&mut frames));
    control.play();
    control
        .enqueue_live_midi(
            stamp,
            &[
                key(60, 0.8),
                key(67, 0.7),
                pedal(127),
                key(60, 0.0),
                key(67, 0.0),
                pedal(0),
            ],
        )
        .unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), (1 << 60) | (1 << 67));
    assert_eq!(control.delivered_controller(0, 64), Some(1.0));
    // A full batch must wait for space behind the carried releases.
    control
        .enqueue_live_midi(stamp, &vec![pedal(127); LIVE_MIDI_CAPACITY])
        .unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    assert_eq!(control.delivered_controller(0, 64), Some(0.0));
    block();
    assert_eq!(control.delivered_controller(0, 64), Some(1.0));
    assert_eq!(control.live_midi_stats().rejected_batches, 0);

    control
        .enqueue_live_midi(
            stamp,
            &[
                pedal(0),
                key(60, 0.8),
                key(60, 0.0),
                key(60, 0.9),
                key(60, 0.0),
            ],
        )
        .unwrap();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 1 << 60);
    control.stop();
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    block();
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
    assert_eq!(frames, [[0.0; 2]; 512]);
}

#[test]
fn a_note_edit_keeps_pending_multi_channel_taps_and_pedal_up_in_order() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let next = GraphStamp {
        revision: 2,
        ..stamp
    };
    let mut events = Vec::new();
    for velocity in [0.8, 0.0] {
        for channel in 0..16 {
            let pitch = 48 + channel;
            events.push(LiveMidiEvent::new(ndms_engine::MidiWireEvent {
                track: 0,
                channel,
                role: 0,
                frame_offset: 0,
                kind: MidiEventKind::NoteOn {
                    note_id: u64::MAX - u64::from(channel),
                    pitch,
                    velocity,
                },
            }));
        }
    }
    let pedal = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    events.push(pedal(0));
    let (mut control, mut audio) = connect(renderer(), stamp);
    let (mut reference, mut plain) = connect(renderer(), stamp);
    for sender in [&mut control, &mut reference] {
        sender.play();
        sender.enqueue_live_midi(stamp, &[pedal(127)]).unwrap();
    }
    for block in 0..65 {
        if block == 1 {
            control.enqueue_live_midi(stamp, &events).unwrap();
            reference.enqueue_live_midi(stamp, &events).unwrap();
            publish_version(&mut control, next, &song(), &song());
        }
        let mut expected = [[0.0; 2]; 256];
        let mut actual = expected;
        plain.process(&mut expected);
        check_callback(|| audio.process(&mut actual));
        if block == 1 {
            assert!(expected.iter().flatten().any(|s| s.abs() > 1e-3));
            assert_eq!(control.pressed_pitches(next, 0), 0xffff << 48);
        }
        assert!(actual == expected, "lost input in block {block}");
    }
    assert_eq!(control.pressed_pitches(next, 0), 0);
    assert_eq!(control.delivered_controller(0, 64), Some(0.0));
    assert_eq!(control.live_midi_stats().stale_batches, 0);
}

#[test]
fn consecutive_presses_retrigger_once_per_block_before_the_release() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let (mut reference, mut plain) = connect(renderer(), stamp);
    let presses = [0.4, 0.9, 0.6, 0.0].map(|velocity| {
        event(MidiEventKind::NoteOn {
            note_id: u64::MAX,
            pitch: 64,
            velocity,
        })
    });
    control.enqueue_live_midi(stamp, &presses).unwrap();
    for block in 0..64 {
        if let Some(press) = presses.get(block) {
            reference.enqueue_live_midi(stamp, &[*press]).unwrap();
        }
        let mut expected = [[0.0; 2]; 128];
        let mut actual = expected;
        plain.process(&mut expected);
        check_callback(|| audio.process(&mut actual));
        assert!(actual == expected, "retrigger block {block}");
    }
    assert_eq!(control.pressed_pitches(stamp, 0), 0);
}

#[test]
fn one_release_ends_a_retriggered_voice_at_the_source_and_receiver() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[
                {"type":1,"instrument":{"kind":0},"volume":0.0},
                {"type":1,"instrument":{"kind":0},"midiFromTracks":[0]}
            ]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let (mut control, mut audio) = connect(renderer, stamp);
    let keys = [0.4, 0.9, 0.0].map(|velocity| {
        event(MidiEventKind::NoteOn {
            note_id: u64::MAX,
            pitch: 60,
            velocity,
        })
    });
    control.enqueue_live_midi(stamp, &keys).unwrap();
    let mut frames = [[0.0; 2]; 256];
    for block in 0..128 {
        check_callback(|| audio.process(&mut frames));
        for track in [0, 1] {
            let held = if block < 2 { 1 << 60 } else { 0 };
            assert_eq!(
                readback.sounding_notes(track),
                Some([held, 0]),
                "track {track} block {block}"
            );
        }
        if block < 2 {
            assert!(frames.iter().flatten().any(|s| s.abs() > 1e-3));
        }
    }
    assert!(frames.iter().flatten().all(|s| s.abs() < 1e-6));
}

#[test]
fn a_full_queue_of_short_chords_survives_note_previews_commits_and_stop() {
    use ndms_engine::MidiPreview;
    let make = |pitch| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[
                    {"pitch":pitch,"start":2.0,"length":0.25}
                ]}]}]
            }))
            .unwrap()
    };
    let mut stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let base = make(70);
    let edited = make(71);
    let (mut control, mut audio) = connect(Renderer::prepare(&base, 48_000).unwrap(), stamp);
    let (mut reference, mut plain) = connect(Renderer::prepare(&base, 48_000).unwrap(), stamp);
    let first = stamp;
    let mut events = Vec::new();
    for pass in 0..32 {
        for down in [true, false] {
            for channel in 0..16 {
                events.push(LiveMidiEvent::new(ndms_engine::MidiWireEvent {
                    track: 0,
                    channel,
                    role: 0,
                    frame_offset: 0,
                    kind: MidiEventKind::NoteOn {
                        note_id: u64::MAX - u64::from(channel),
                        pitch: 48 + channel,
                        velocity: if down {
                            (64 + pass) as f32 / 127.0
                        } else {
                            0.0
                        },
                    },
                }));
            }
        }
    }
    assert_eq!(events.len(), LIVE_MIDI_CAPACITY);
    control.play();
    reference.play();
    control.enqueue_live_midi(stamp, &events).unwrap();
    for (block, chord) in events.chunks_exact(16).enumerate() {
        reference.enqueue_live_midi(first, chord).unwrap();
        match block % 8 {
            0 | 5 => control
                .preview_midi(stamp, MidiPreview::prepare(&edited, 48_000.0).unwrap())
                .unwrap(),
            1 | 6 => control.cancel_midi_preview(),
            3 => {
                let old = if stamp == first { &base } else { &edited };
                stamp.revision += 1;
                publish_version(&mut control, stamp, old, &edited);
            }
            _ => {}
        }
        let mut expected = [[0.0; 2]; 128];
        let mut actual = expected;
        plain.process(&mut expected);
        check_callback(|| audio.process(&mut actual));
        assert!(!control.midi_preview_rejected(), "preview at block {block}");
        assert!(!control.snapshot().render_faulted);
        assert!(actual == expected, "lost chord in block {block}");
        assert_eq!(
            control.pressed_pitches(stamp, 0),
            if block % 2 == 0 { 0xffff << 48 } else { 0 }
        );
        control.reclaim();
    }
    assert_eq!(control.live_midi_stats(), Default::default());
    control.stop();
    let mut output = [[0.0; 2]; 128];
    check_callback(|| audio.process(&mut output));
    assert_eq!(output, [[0.0; 2]; 128]);
}

#[test]
fn clearing_the_last_clip_note_does_not_drop_an_incoming_live_tap() {
    let version = |notes| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":notes}]}]
            }))
            .unwrap()
    };
    let stamp = GraphStamp {
        generation: 1,
        revision: 1,
    };
    let next = GraphStamp {
        revision: 2,
        ..stamp
    };
    let (played, cleared) = (
        version(json!([{"pitch":64,"start":0,"length":1}])),
        version(json!([])),
    );
    let (mut control, mut audio) = connect(Renderer::prepare(&played, 48_000).unwrap(), stamp);
    control.play();
    let mut block = [[0.0; 2]; 256];
    audio.process(&mut block);
    let key = |velocity| {
        event(MidiEventKind::NoteOn {
            note_id: u64::MAX,
            pitch: 69,
            velocity,
        })
    };
    control
        .enqueue_live_midi(stamp, &[key(0.85), key(0.0)])
        .unwrap();
    publish_version(&mut control, next, &played, &cleared);
    check_callback(|| audio.process(&mut block));
    assert_eq!(control.pressed_pitches(next, 0), 1 << 69);
    assert!(block.iter().flatten().any(|s| s.abs() > 1e-3));
    check_callback(|| audio.process(&mut block));
    assert_eq!(control.pressed_pitches(next, 0), 0);
    assert_eq!(control.live_midi_stats(), Default::default());
}
