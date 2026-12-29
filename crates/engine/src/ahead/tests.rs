// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::{Value, json};

use super::*;
use crate::{
    ActivityStripPlan, ExternalMidiEvent, HybridObserver, LiveMidiEvent, MidiEventKind,
    RoutingActivityPlan, RoutingActivityRequest, RoutingEndpointSerials,
    strands::tests::{Taps, notes},
    test_heap::HEAP_OPERATIONS,
};

const RATE: u32 = 48_000;
/// Tracks of the song the reference renders ahead. Track 7 only needs its clip's pages.
const AHEAD: [usize; 5] = [0, 1, 2, 3, 6];

fn rack(kind: RackKind, children: &[i32]) -> RackState {
    let mut rack = RackState::empty(kind);
    for &kind_id in children {
        let child = Child {
            kind: kind_id,
            ..Child::default()
        };
        rack.chains.push(match kind {
            RackKind::Instrument => Chain {
                instrument: child,
                ..Chain::default()
            },
            _ => Chain {
                effects: vec![child],
                ..Chain::default()
            },
        });
    }
    rack
}

/// Independent instruments, racks and a clip next to a keyed pair, a group and a return.
fn song(edit: impl FnOnce(&mut Value)) -> ProjectDocument {
    let source = ProjectDocument::open(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota"),
    )
    .unwrap();
    let mut clips = source.manifest()["tracks"][0].clone();
    clips["volume"] = json!(0.4);
    let mut treated = clips.clone();
    treated["recordInput"] = json!(2);
    treated["devices"] = json!([{"builtinKind":2}, {"builtinKind":3}]);
    let instruments = rack(RackKind::Instrument, &[6, 0]).encode().unwrap();
    let (doc, instruments) = source.with_plugin_state(&instruments).unwrap();
    let effects = rack(RackKind::Audio, &[1, 3]).encode().unwrap();
    let (doc, effects) = doc.with_plugin_state(&effects).unwrap();
    let detector = |source: i32| json!({"builtinKind":1, "params":[-30,8,0.1,20,0,0,100,1], "sidechainSource":source});
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"bpm":120});
    manifest["tracks"] = json!([
        {"type":1, "instrument":{"kind":6}, "midiClips":notes(48), "volume":0.3,
         "devices":[detector(-1), {"builtinKind":3}], "sends":[0.4]},
        {"type":1, "instrument":{"kind":0}, "midiClips":notes(36), "volume":0.3,
         "devices":[{"builtinKind":2}], "mainOutput":8},
        {"type":1, "instrument":{"kind":5}, "midiClips":notes(60), "volume":0.3,
         "devices":[{"builtinKind":4}, {"builtinKind":5, "state":effects}],
         "automation":[{"target":0, "points":[{"beat":0, "value":0.1}, {"beat":0.5, "value":0.4}]}]},
        {"type":1, "instrument":{"kind":3, "state":instruments}, "midiClips":notes(52),
         "volume":0.3, "devices":[{"builtinKind":2}], "mainOutput":8},
        {"type":1, "instrument":{"kind":0}, "midiClips":notes(40), "volume":0.3,
         "devices":[detector(5)]},
        {"type":1, "instrument":{"kind":6}, "midiClips":notes(55), "volume":0.3},
        treated,
        clips,
        {"type":3, "volume":0.7, "devices":[{"builtinKind":3}]},
        {"type":2, "returnIndex":0, "devices":[{"builtinKind":2}]}
    ]);
    edit(&mut manifest);
    doc.with_manifest(manifest).unwrap()
}

fn looped(manifest: &mut Value) {
    manifest["transport"] = json!({"bpm":120, "loopOn":true, "loopStart":0.1, "loopEnd":0.9});
}

/// Track 5 only feeds a key. The modulator divides the whole graph's blocks.
fn modulated(manifest: &mut Value) {
    manifest["tracks"][5]["modulators"] =
        json!([{"id":3, "kind":0, "waveform":0, "tempoSync":false, "rateHz":7.0}]);
    manifest["tracks"][5]["cvLinks"] = json!([{
        "source":3, "targetTrack":4, "device":0, "param":0, "sourceChain":null,
        "sourceSlot":null, "targetChain":null, "targetSlot":null
    }]);
}

fn ahead(doc: &ProjectDocument) -> (Renderer, HybridObserver) {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let observer = renderer
        .enable_device_workers(doc, 0, Some(HybridCounters::default()), None)
        .unwrap()
        .unwrap();
    renderer.settle_ahead();
    (renderer, observer)
}

/// Render callbacks, with a pause for the look-ahead worker after each one.
fn play(renderer: &mut Renderer, blocks: usize, block: usize) -> Taps {
    let mut main = vec![[0.0; 2]; block];
    let mut taps = Taps::default();
    for _ in 0..blocks {
        let began = renderer.begin_device_hybrid_callback();
        renderer.begin_device_output_callback(block);
        // The device converts its callback in shorter spans.
        for main in main.chunks_mut(512) {
            renderer
                .process_device_observed(
                    main,
                    None,
                    |node, _, frames| taps.push(node, frames),
                    |_| {},
                )
                .unwrap();
        }
        if let Some(began) = began {
            renderer.finish_device_hybrid_callback(block, began);
            renderer.settle_ahead();
        }
        taps.output(&main);
    }
    assert!(!renderer.faulted());
    taps
}

fn away(renderer: &Renderer) -> Vec<usize> {
    let ahead = renderer.ahead.as_deref();
    (0..renderer.tracks.len())
        .filter(|&track| ahead.is_some_and(|ahead| ahead.is_away(track)))
        .collect()
}

/// Compare every strip's output with a graph that renders each track live.
fn matches_live(edit: fn(&mut Value)) {
    let doc = song(edit);
    for block in [64, 128, 512, 333, 1024] {
        let context = format!("block {block}");
        let mut serial = Renderer::prepare(&doc, RATE).unwrap();
        let (mut parallel, observer) = ahead(&doc);
        for start in [0, 3001] {
            serial.seek(start);
            parallel.seek(start);
            let blocks = 20_000 / block;
            let expected = play(&mut serial, blocks, block);
            assert!(expected.peak() > 0.05);
            play(&mut parallel, blocks, block).check(&expected, &context);
        }
        let stats = observer.stats(true);
        // The first look-ahead block and the rest after a seek or a wrap are live.
        let blocks = 2 * 20_000 / block;
        assert!(
            stats.cache_hits > (AHEAD.len() * blocks / 2) as u64,
            "{context}"
        );
        assert_eq!(stats.anticipative_tracks, AHEAD.len() + 1, "{context}");
        assert_eq!(stats.live_tracks, 4, "{context}");
        assert_eq!(stats.drop_ticks, 0, "{context}");
    }
}

#[test]
fn tracks_rendered_ahead_match_the_live_render_bit_for_bit() {
    matches_live(|_| {});
}

#[test]
fn a_loop_that_wraps_inside_a_block_matches_the_live_render() {
    matches_live(looped);
}

#[test]
fn control_intervals_of_a_modulated_graph_match_the_live_render() {
    matches_live(modulated);
}

#[test]
fn control_intervals_match_across_a_loop() {
    matches_live(|manifest| {
        looped(manifest);
        modulated(manifest);
    });
}

#[test]
fn only_tracks_the_reference_accepts_render_ahead() {
    // HybridBufferController.cpp:239-283.
    let tracks = |edit: &dyn Fn(&mut Value)| {
        let doc = song(edit);
        let (mut renderer, _) = ahead(&doc);
        play(&mut renderer, 4, 128);
        away(&renderer)
    };
    let without = |track| AHEAD.into_iter().filter(move |&other| other != track);
    let cases: [(&str, usize, Value); 10] = [
        ("armed", 0, json!(true)),
        // ExternalMidi.h:76.
        (
            "instrument",
            0,
            json!({"kind":19, "externalMidi":{"channel":1}}),
        ),
        ("monitor", 6, json!(true)),
        ("midiEffects", 0, json!([{"kind":0, "bypassed":true}])),
        ("midiFromTracks", 2, json!([4])),
        (
            "automation",
            1,
            json!([{"target":2, "deviceIndex":0, "paramIndex":0, "points":[{"beat":0, "value":0.5}]}]),
        ),
        (
            "automation",
            3,
            json!([{"target":3, "deviceIndex":-1, "pluginParamId":"macro1",
                    "points":[{"beat":0, "value":0.5}]}]),
        ),
        (
            "modulators",
            3,
            json!([{"id":3, "kind":0, "waveform":0, "tempoSync":false, "rateHz":7.0}]),
        ),
        (
            "devices",
            6,
            json!([{"builtinKind":1, "params":[-30,8,0.1,20,0,0,100,1], "sidechainSource":4}]),
        ),
        (
            "devices",
            0,
            json!([{"builtinKind":1, "params":[-30,8,0.1,20,0,0,100,1], "sidechainSource":4,
                    "sidechainPart":-2}]),
        ),
    ];
    for (key, track, value) in cases {
        let actual = tracks(&|manifest| manifest["tracks"][track][key] = value.clone());
        assert!(
            actual.into_iter().eq(without(track)),
            "{key} of track {track}"
        );
    }
    // The other end of a MIDI route, a key and a group input also need the block.
    let source = tracks(&|manifest| manifest["tracks"][4]["midiFromTracks"] = json!([2]));
    assert!(source.into_iter().eq(without(2)));
    let key = tracks(&|manifest| manifest["tracks"][4]["devices"][0]["sidechainSource"] = json!(3));
    // Track 5 no longer feeds a key.
    assert_eq!(key, [0, 1, 2, 5, 6]);
    let tempo = tracks(&|manifest| {
        manifest["master"]["automation"] = json!([{"target":6, "deviceIndex":-1, "paramIndex":-1,
            "points":[{"beat":0, "value":120}, {"beat":4, "value":90}]}]);
    });
    assert_eq!(tempo, [0; 0]);
}

fn note(track: usize, on: bool) -> LiveMidiEvent {
    LiveMidiEvent::new(ExternalMidiEvent {
        frame_offset: 0,
        track,
        role: 0,
        channel: 0,
        kind: if on {
            MidiEventKind::NoteOn {
                note_id: 9,
                pitch: 71,
                velocity: 0.8,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: 9,
                pitch: 71,
                velocity: 0,
            }
        },
    })
}

#[test]
fn a_played_track_turns_live_at_once_and_runs_ahead_again_after_the_release() {
    let doc = song(|_| {});
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let (mut parallel, observer) = ahead(&doc);
    play(&mut parallel, 20, 128).check(&play(&mut serial, 20, 128), "before");
    let before = observer.stats(true).invalidations;
    let strips = |taps: &Taps| {
        (3..10)
            .map(|strip| taps.0[&strip].clone())
            .collect::<Vec<_>>()
    };

    parallel.queue_live_midi(&[note(0, true)]).unwrap();
    serial.queue_live_midi(&[note(0, true)]).unwrap();
    let (played, expected) = (play(&mut parallel, 1, 128), play(&mut serial, 1, 128));
    assert_eq!(away(&parallel), [1, 2, 3, 6]);
    assert_eq!(observer.stats(true).invalidations, before + 1);
    // The other strips keep every sample. The key sounds in this very block.
    assert_eq!(strips(&played), strips(&expected));
    let receipts = parallel.controller_receipts().unwrap();
    assert_ne!(receipts.pressed_pitches(0), 0);

    play(&mut parallel, 20, 128);
    play(&mut serial, 20, 128);
    assert_eq!(away(&parallel), [1, 2, 3, 6], "a held key stays live");
    parallel.queue_live_midi(&[note(0, false)]).unwrap();
    serial.queue_live_midi(&[note(0, false)]).unwrap();
    // HybridBufferController.cpp:440 rests for eight blocks first.
    let (played, expected) = (play(&mut parallel, 8, 128), play(&mut serial, 8, 128));
    assert_eq!(strips(&played), strips(&expected));
    assert_eq!(away(&parallel), [1, 2, 3, 6]);
    play(&mut parallel, 1, 128);
    assert_eq!(away(&parallel), AHEAD);
    assert_eq!(observer.stats(true).drop_ticks, 0);
}

#[test]
fn a_track_rendered_ahead_still_reports_its_routing_activity() {
    // RenderSessionAndMonitor.cpp:396-428. The pinned worker measures in the same way.
    let doc = song(|manifest| {
        manifest["tracks"][7]["devices"] = json!([{"builtinKind":3}]);
        // The short clips sound after the rings have filled, one chunk at a time.
        for track in [6, 7] {
            manifest["tracks"][track]["audioClips"][0]["startBeat"] = json!(0.5);
        }
    });
    let rows = doc.manifest()["tracks"].as_array().unwrap();
    let mut results = [false, true].map(|hybrid| {
        let mut renderer = if hybrid {
            ahead(&doc).0
        } else {
            Renderer::prepare(&doc, RATE).unwrap()
        };
        let requested = Arc::new(RoutingActivityRequest::default());
        let mut serials = vec![];
        let mut identity = 0;
        let mut endpoint = || {
            serials.push(Arc::<RoutingEndpointSerials>::default());
            identity += 1;
            Some((identity, Arc::clone(serials.last().unwrap())))
        };
        let tracks = rows
            .iter()
            .map(|row| ActivityStripPlan {
                boundary: endpoint(),
                instrument: endpoint(),
                audio: row["devices"].as_array().map_or_else(Vec::new, |devices| {
                    devices.iter().map(|_| endpoint()).collect()
                }),
                ..ActivityStripPlan::default()
            })
            .collect();
        let readback = renderer.observe_routing_activity(RoutingActivityPlan {
            requested: Arc::clone(&requested),
            master: ActivityStripPlan::default(),
            tracks,
        });
        let mut peaks = vec![0.0_f32; serials.len()];
        // The live graph also hears what the worker has already measured by then.
        for _ in 0..if hybrid { 160 } else { 200 } {
            requested.request();
            play(&mut renderer, 1, 128);
            for (peak, identity) in peaks.iter_mut().zip(1..) {
                *peak = peak.max(readback.peak(identity, false));
            }
        }
        let read = |serial: fn(&RoutingEndpointSerials) -> u64| -> Vec<u64> {
            serials.iter().map(|serials| serial(serials)).collect()
        };
        let midi = read(|serials| serials.midi_output_serial());
        let input = read(|serials| serials.activity_serial(false));
        // Nothing is left on display when the track sleeps or nobody looks.
        play(&mut renderer, 160, 128);
        let left = (1..).zip(&serials).map(|(id, _)| readback.peak(id, false));
        assert_eq!(left.fold(0.0, f32::max), 0.0);
        (peaks, midi, input, renderer)
    });
    let ((live, live_midi, live_input, _), (peaks, midi, input, renderer)) = {
        let [live, ahead] = &mut results;
        (live, ahead)
    };
    assert_eq!(away(renderer).len(), AHEAD.len() + 1);
    for (index, (&live, &peak)) in live.iter().zip(&*peaks).enumerate() {
        assert_eq!(peak > 0.0, live > 0.0, "endpoint {index}: {live} {peak}");
        assert!(peak <= live, "endpoint {index}: {live} {peak}");
    }
    let sounds = |serials: &[u64]| -> Vec<bool> { serials.iter().map(|&s| s > 0).collect() };
    assert_eq!(sounds(midi), sounds(live_midi));
    assert_eq!(sounds(input), sounds(live_input));
    assert!(live_midi.iter().any(|&serial| serial > 0));
}

#[test]
fn callbacks_that_come_in_bursts_leave_their_pauses_to_the_worker() {
    let period = Duration::from_millis(8);
    let origin = Instant::now();
    let mut pace = Pace::default();
    let mut now = Duration::ZERO;
    let mut call = |pace: &mut Pace, after: u64| {
        now += Duration::from_millis(after);
        pace.begin(origin + now, period);
        (pace.is_steady(256), pace.next(period))
    };
    // A regular stream is trusted after three intervals.
    call(&mut pace, 0);
    for expected in [false, false, true] {
        assert_eq!(call(&mut pace, 8).0, expected);
    }
    // One callback that hurries is not followed by another.
    call(&mut pace, 1);
    assert_eq!(call(&mut pace, 15), (true, Duration::ZERO));
    assert_ne!(call(&mut pace, 8).1, Duration::ZERO);
    // Four at a time. The worker starts after the last of them.
    for _ in 0..8 {
        call(&mut pace, 29);
        for _ in 0..3 {
            call(&mut pace, 1);
        }
    }
    assert_eq!(call(&mut pace, 29), (true, Duration::ZERO));
    assert_eq!(call(&mut pace, 1).1, Duration::ZERO);
    assert_eq!(call(&mut pace, 1).1, Duration::ZERO);
    assert_eq!(call(&mut pace, 1).1, Duration::from_millis(29));
    // A stream that does not follow its clock at all, even when it stalls once.
    for _ in 0..20 {
        call(&mut pace, 1);
    }
    assert!(!call(&mut pace, 1).0);
    assert!(!call(&mut pace, 40).0);
}

#[test]
fn one_chunk_that_the_machine_held_up_does_not_keep_a_track_live() {
    let us = Duration::from_micros;
    let (left, period) = (1_300_000, 1_333_333);
    let mut cost = Cost::default();
    assert!(cost.fits(256, left, period));
    assert!(!cost.fits(256, period / 8, period));
    cost.learn(us(200), 256);
    assert!(cost.fits(256, left, period));
    // The thread lost its core for 30 ms.
    cost.learn(us(30_000), 256);
    let refusals = (0..).take_while(|_| !cost.fits(256, left, period)).count();
    assert!((8..100).contains(&refusals), "{refusals}");
    // A track that is always too slow is refused again after each attempt.
    cost.learn(us(5_000), 256);
    assert!(!cost.fits(256, left, period));
}

#[test]
fn a_strip_the_worker_still_renders_is_silent_and_nothing_waits_for_it() {
    // HybridBufferController.cpp:391-399 and RenderGraphExecutor.cpp:722-731.
    let doc = song(|_| {});
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let (mut parallel, observer) = ahead(&doc);
    play(&mut parallel, 20, 128).check(&play(&mut serial, 20, 128), "before");
    let late = |parallel: &Renderer, state| {
        let slot = &parallel.ahead.as_ref().unwrap().shared.slots[1];
        assert_eq!(slot.track, 1);
        slot.filled.store(parallel.position, Relaxed);
        slot.state.store(state, Release);
    };
    late(&parallel, BUSY);
    let render = |renderer: &mut Renderer| {
        let mut main = [[0.0; 2]; 128];
        let mut taps = Taps::default();
        let began = renderer.begin_device_hybrid_callback();
        renderer
            .process_device_observed(
                &mut main,
                None,
                |node, _, frames| taps.push(node, frames),
                |_| {},
            )
            .unwrap();
        if let Some(began) = began {
            renderer.finish_device_hybrid_callback(128, began);
        }
        taps
    };
    for _ in 0..3 {
        let (actual, expected) = (render(&mut parallel), render(&mut serial));
        assert!(actual.0[&3].iter().all(|&bits| bits == 0));
        for strip in [2, 4, 5, 6, 7, 8, 9] {
            assert_eq!(actual.0[&strip], expected.0[&strip], "strip {strip}");
        }
    }
    let stats = observer.stats(true);
    assert_eq!((stats.cache_misses, stats.drop_ticks), (1, 3));
    // It plays live as soon as the worker lets go, and then rests.
    late(&parallel, PARKED);
    assert!(
        render(&mut parallel).0[&3]
            .iter()
            .any(|&bits| bits << 1 != 0)
    );
    assert!(!away(&parallel).contains(&1));
    play(&mut parallel, 8, 128);
    assert_eq!(away(&parallel), AHEAD);
    assert_eq!(observer.stats(true).drop_ticks, 3);
}

#[test]
fn the_callback_neither_allocates_nor_frees_while_strips_change_hands() {
    let doc = song(looped);
    let (mut renderer, observer) = ahead(&doc);
    let mut main = [[0.0; 2]; 256];
    let events = [[note(0, true)], [note(0, false)]];
    for step in 0..600 {
        HEAP_OPERATIONS.set(Some(0));
        if step % 60 == 40 {
            renderer.queue_live_midi(&events[step / 60 % 2]).unwrap();
        }
        let began = renderer.begin_device_hybrid_callback().unwrap();
        renderer.process(&mut main);
        renderer.finish_device_hybrid_callback(256, began);
        assert_eq!(HEAP_OPERATIONS.take(), Some(0), "block {step}");
        renderer.settle_ahead();
    }
    let stats = observer.stats(true);
    assert!(stats.cache_hits > 1000 && stats.invalidations > 5);
}
