// SPDX-License-Identifier: AGPL-3.0-only
//! What the endpoint reports about MIDI that tracks send to other tracks.
//! Nota ea4778c2 RenderMidiAndSynth.cpp:845-978 reads the same wires in the callback.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{
    AudioEndpoint, Control, GraphStamp, RoutedMidi, RoutedMidiKind as Kind, connect,
};
use serde_json::{Value, json};

const STAMP: GraphStamp = GraphStamp {
    generation: 1,
    revision: 1,
};
const LIVE: u64 = u64::MAX;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

fn count() {
    HEAP_OPS.with(|ops| {
        if let Some(total) = ops.get() {
            ops.set(Some(total + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Track 0 listens to track 1. A beat is 24000 frames.
fn project(source: Value) -> ProjectDocument {
    let mut track = json!({"type":1,"instrument":{"kind":0}});
    for (key, value) in source.as_object().unwrap() {
        track[key] = value.clone();
    }
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm":120.0,"loopOn":true,"loopStart":0.0,"loopEnd":1.0},
        "tracks": [{"type":1,"instrument":{"kind":0},"midiFromTracks":[1]}, track]
    });
    ProjectDocument::new().with_manifest(manifest).unwrap()
}

fn clip(notes: Value) -> Value {
    json!([{"active":true,"startBeat":0.0,"lengthBeats":4.0,"notes":notes}])
}

fn prepared(document: &ProjectDocument) -> Renderer {
    Renderer::prepare(document, 48_000).unwrap()
}

fn open(source: Value) -> (Control, AudioEndpoint) {
    connect(prepared(&project(source)), STAMP)
}

fn rolling(frame: u64, looped: u64) -> Kind {
    Kind::Rolling { frame, looped }
}

/// Device callbacks of 256 frames, which must not use the heap.
fn render(audio: &mut AudioEndpoint, frames: usize) {
    let mut output = [0.0; 512];
    HEAP_OPS.set(Some(0));
    for _ in 0..frames / 256 {
        audio.process_interleaved(&mut output, 2);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
}

fn read(control: &mut Control) -> (Vec<RoutedMidi>, u64) {
    let mut items = Vec::new();
    let through = control.routed_midi().read(|item| items.push(item));
    assert_eq!(control.routed_midi().lost(), 0);
    (items, through)
}

/// Note starts and ends as (clock, song frame, pitch, down).
fn keys(items: &[RoutedMidi]) -> Vec<(u64, Option<u64>, u8, bool)> {
    let notes = items.iter().filter_map(|item| match item.kind {
        Kind::Event { frame, event } => match event.kind {
            LiveMidiKind::NoteOn { pitch, .. } => Some((item.clock, frame, pitch, true)),
            LiveMidiKind::NoteOff { pitch, .. } => Some((item.clock, frame, pitch, false)),
            _ => None,
        },
        _ => None,
    });
    notes.collect()
}

fn transport(items: &[RoutedMidi]) -> Vec<RoutedMidi> {
    let marks = items.iter().copied();
    marks
        .filter(|item| !matches!(item.kind, Kind::Event { .. }))
        .collect()
}

fn mark(clock: u64, kind: Kind) -> RoutedMidi {
    RoutedMidi { clock, kind }
}

fn key(down: bool, track: usize) -> LiveMidiEvent {
    let kind = if down {
        LiveMidiKind::NoteOn {
            note_id: LIVE,
            pitch: 72,
            velocity: 0.5,
        }
    } else {
        LiveMidiKind::NoteOff {
            note_id: LIVE,
            pitch: 72,
            velocity: 0,
        }
    };
    LiveMidiEvent::new(MidiWireEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel: 0,
        kind,
    })
}

#[test]
fn the_clock_runs_on_where_the_song_wraps() {
    let notes = json!([{"pitch":60,"start":0.25,"length":0.25,"velocity":0.8}]);
    let (mut control, mut audio) = open(json!({"midiClips": clip(notes)}));
    control.play();
    render(&mut audio, 48_128);
    let (items, through) = read(&mut control);
    assert_eq!(
        keys(&items),
        [
            (6_000, Some(6_000), 60, true),
            (12_000, Some(12_000), 60, false),
            (30_000, Some(6_000), 60, true),
            (36_000, Some(12_000), 60, false),
        ]
    );
    assert_eq!(through, 48_128);
    let marks = transport(&items);
    assert_eq!(marks[0], mark(0, Kind::Graph(STAMP)));
    // A wrap is reported within the callback of 256 frames that plays it.
    let passes: Vec<_> = marks[1..].iter().map(|mark| mark.clock / 24_000).collect();
    assert_eq!(passes, [0, 1, 2]);
    for marked in &marks[1..] {
        let frame = marked.clock % 24_000;
        // Together they count the frames that a take runs on.
        assert_eq!(marked.kind, rolling(frame, marked.clock - frame));
        assert!(frame < 256);
    }
}

#[test]
fn a_source_is_heard_after_its_effects_whether_or_not_it_sounds() {
    let effects = json!([{"kind":1,"bypass":false,"params":[12.0]}]);
    let notes = json!([{"pitch":60,"start":0.25,"length":0.25,"velocity":0.8}]);
    let heard = |source: Value| {
        let (mut control, mut audio) = open(source);
        control.play();
        render(&mut audio, 12_288);
        keys(&read(&mut control).0)
    };
    let plain = heard(json!({"midiClips": clip(notes.clone())}));
    assert_eq!(plain[0], (6_000, Some(6_000), 60, true));
    let muted = heard(json!({"midiClips": clip(notes.clone()), "mute": true}));
    assert_eq!(muted, plain);
    let moved = heard(json!({"midiClips": clip(notes), "midiEffects": effects}));
    let pitches: Vec<_> = moved.iter().map(|note| note.2).collect();
    assert_ne!(pitches, [60, 60]);
}

#[test]
fn keys_played_while_stopped_and_during_a_count_in_keep_the_clock_going() {
    let (mut control, mut audio) = open(json!({}));
    control.enqueue_live_midi(STAMP, &[key(true, 1)]).unwrap();
    render(&mut audio, 256);
    let (items, through) = read(&mut control);
    assert_eq!(keys(&items), [(0, None, 72, true)]);
    assert_eq!(through, 256);

    control
        .play_after_arrangement_count_in(STAMP, 0, 1_000, Box::new(|_, _| {}))
        .unwrap();
    render(&mut audio, 256);
    control.enqueue_live_midi(STAMP, &[key(false, 1)]).unwrap();
    render(&mut audio, 1_024);
    let (items, through) = read(&mut control);
    assert_eq!(keys(&items), [(512, None, 72, false)]);
    assert_eq!(
        transport(&items),
        [mark(256, Kind::Restarted), mark(1_256, rolling(0, 0))]
    );
    assert_eq!(through, 1_536);
}

#[test]
fn a_rolling_take_is_marked_on_its_first_frame() {
    let (mut control, mut audio) = open(json!({}));
    control.play();
    render(&mut audio, 1_024);
    control
        .arm_rolling_take(STAMP, None, None, Box::new(|_| true), false)
        .unwrap();
    render(&mut audio, 512);
    let (items, _) = read(&mut control);
    assert_eq!(
        transport(&items).last(),
        Some(&mark(1_024, Kind::Take { frame: 1_024 }))
    );
}

/// A held clip note and a held key, 1024 frames into the song.
fn holding() -> (Control, AudioEndpoint) {
    let (mut control, mut audio) = open(sustained());
    control.play();
    control.enqueue_live_midi(STAMP, &[key(true, 1)]).unwrap();
    render(&mut audio, 1_024);
    assert_eq!(keys(&read(&mut control).0).len(), 2);
    (control, audio)
}

fn sustained() -> Value {
    json!({"midiClips": clip(json!([{"pitch":60,"start":0.0,"length":4.0,"velocity":0.8}]))})
}

const CLIP_NOTE: (u64, Option<u64>, u8, bool) = (1_024, Some(1_024), 60, true);

#[test]
fn a_seek_and_a_stop_say_that_clips_started_over() {
    let (mut control, mut audio) = holding();
    control.seek(12_000);
    render(&mut audio, 1_024);
    let (items, _) = read(&mut control);
    assert_eq!(
        transport(&items),
        [
            mark(1_024, rolling(12_000, 0)),
            mark(1_024, Kind::Restarted)
        ]
    );
    assert_eq!(keys(&items), [(1_024, Some(12_000), 60, true)]);

    control.stop_at(0);
    render(&mut audio, 1_024);
    let (items, _) = read(&mut control);
    assert_eq!(
        items,
        [mark(2_048, Kind::Stopped), mark(2_048, Kind::Restarted)]
    );
}

#[test]
fn a_new_graph_says_whether_its_clips_play_on() {
    let next = GraphStamp {
        revision: 2,
        ..STAMP
    };
    let graph = mark(1_024, Kind::Graph(next));
    let restarted = mark(1_024, Kind::Restarted);
    for (source, notes) in [(sustained(), &[CLIP_NOTE][..]), (json!({}), &[])] {
        let (mut control, mut audio) = holding();
        let renderer = prepared(&project(source));
        control.publish(next, renderer).unwrap();
        render(&mut audio, 1_024);
        let (items, _) = read(&mut control);
        assert_eq!(transport(&items), [graph, restarted]);
        assert_eq!(keys(&items), notes);
    }
    let released = (1_024, Some(1_024), 60, false);
    let previous = project(sustained());
    for (source, notes) in [(sustained(), &[][..]), (json!({}), &[released])] {
        let (mut control, mut audio) = holding();
        let next_doc = project(source);
        let renderer = prepared(&next_doc);
        let map = ndms_engine::GraphMap::in_place(&previous, &next_doc);
        control.publish_edit(next, renderer, map).unwrap();
        render(&mut audio, 1_024);
        let (items, _) = read(&mut control);
        assert_eq!(transport(&items), [graph]);
        assert_eq!(keys(&items), notes);
    }
}

#[test]
fn a_reader_that_falls_behind_learns_that_events_are_missing() {
    let (mut control, mut audio) = open(json!({}));
    for _ in 0..5_000 {
        control
            .enqueue_live_midi(STAMP, &[key(true, 1), key(false, 1)])
            .unwrap();
        render(&mut audio, 256);
    }
    assert!(control.routed_midi().lost() > 0);
    assert!(!control.snapshot().render_faulted);
}
