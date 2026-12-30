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

#[test]
fn a_rack_stays_on_the_audio_thread_while_its_plug_in_loads() {
    // RenderGraphExecutor.cpp:504-511 and HybridBufferController.cpp:239-283.
    let workers = |instrument: Child| {
        let mut state = rack(RackKind::Instrument, &[6, 0]);
        state.chains[1].instrument = instrument;
        let state = state.encode().unwrap();
        let (doc, state) = ProjectDocument::new().with_plugin_state(&state).unwrap();
        let doc = doc
            .with_manifest(json!({"formatVersion":39, "tracks":[
                {"type":1, "instrument":{"kind":3, "state":state}, "midiClips":notes(48)}
            ]}))
            .unwrap();
        let mut renderer = Renderer::prepare_with_loading_hosted_sources(
            &doc,
            RATE,
            Vec::new(),
            &crate::CustomPrograms::default(),
            crate::StreamingPolicy::default(),
        )
        .unwrap();
        renderer
            .enable_device_workers(&doc, 0, Some(HybridCounters::default()), None)
            .unwrap()
            .is_some()
    };
    assert!(workers(Child {
        kind: 0,
        ..Child::default()
    }));
    assert!(!workers(Child {
        plugin_id: "vst2:42".into(),
        payload: ndms_racks::Payload::Bytes(vec![7; 64]),
        ..Child::default()
    }));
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

/// Where the worker's events of the track end, while the strip is home.
fn played_until(renderer: &Renderer, track: usize) -> u64 {
    match &renderer.tracks[track] {
        TrackSource::Instrument(source) => source.played_until,
        _ => panic!("track {track} is away"),
    }
}

/// Press and release a key, so that the track continues live from here.
fn interrupt(renderer: &mut Renderer, track: usize) -> Taps {
    renderer.queue_live_midi(&[note(track, true)]).unwrap();
    let taps = play(renderer, 1, 128);
    renderer.queue_live_midi(&[note(track, false)]).unwrap();
    taps
}

#[test]
fn a_pad_inserts_action_reaches_a_kit_that_renders_ahead_at_once() {
    // A kick through a Reverb of its own, without a pattern.
    let mut kit = ndms_instruments::with_parameter_value(12, None, 1, 0.0).unwrap();
    kit[4 + 95 * 4 + 4..].fill(0);
    kit.extend(b"RFX1");
    kit.push(1);
    kit.extend(2_u32.to_le_bytes());
    kit.extend([0; 5 + 7 + 4]);
    let (doc, kit) = song(|_| {}).with_plugin_state(&kit).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0] = json!({
        "type":1, "instrument":{"kind":12, "state":kit}, "volume":0.8,
        "midiClips":[{"startBeat":0, "lengthBeats":8, "notes":[
            {"pitch":36, "velocity":1, "start":0, "length":0.1}
        ]}]
    });
    let doc = doc.with_manifest(manifest).unwrap();
    let tail = |mut renderer: Renderer, act: bool| {
        let pads = renderer.enable_rhythm_observers();
        assert_eq!(pads.len(), 1);
        play(&mut renderer, 240, 128);
        if act {
            assert!(pads[0].actions.as_ref().unwrap().enqueue(0, 0, 0.0));
        }
        // The worker looks at the track again within one of its chunks. What it had
        // rendered before lasts four of them.
        play(&mut renderer, 9, 128);
        let taps = play(&mut renderer, 2, 128);
        let samples = taps.0[&2].iter().map(|&bits| f32::from_bits(bits).abs());
        samples.fold(0.0, f32::max)
    };
    let live = |act| tail(Renderer::prepare(&doc, RATE).unwrap(), act);
    let (ringing, killed) = (live(false), live(true));
    assert!(
        ringing > 1e-3 && killed < ringing / 10.0,
        "{ringing} {killed}"
    );
    let (parallel, _) = ahead(&doc);
    let actual = tail(parallel, true);
    assert!(actual < ringing / 10.0, "{actual} of {ringing}");
}

#[test]
fn a_strata_on_a_lent_track_is_not_taken_for_missing() {
    let doc = song(|manifest| {
        manifest["tracks"][2]["devices"] = json!([{"builtinKind":15}]);
    });
    let (mut renderer, _) = ahead(&doc);
    let strata = |track, slot| EffectId {
        node: NodeId::Track(track),
        slot: Some(slot),
    };
    assert!(renderer.may_hold_strata(strata(2, 0)));
    assert!(!renderer.may_hold_strata(strata(1, 0)));
    play(&mut renderer, 4, 128);
    assert!(away(&renderer).contains(&2));
    assert!(renderer.may_hold_strata(strata(2, 0)));
    // Track 4 has a key, so it stays with the callback.
    assert!(!renderer.may_hold_strata(strata(4, 0)));
}

#[test]
fn a_key_before_the_loop_ends_leaves_the_next_pass_complete() {
    let doc = song(looped);
    let keys = |mut renderer: Renderer| {
        let notes = renderer.observe_instruments().unwrap().unwrap();
        // The worker has reached the end of the loop, frame 21600.
        play(&mut renderer, 160, 128);
        // The track stays live as long as the key is down.
        renderer.queue_live_midi(&[note(0, true)]).unwrap();
        play(&mut renderer, 9, 128);
        assert!(renderer.position < 21_600 / 2);
        let read = |_| {
            play(&mut renderer, 1, 128);
            notes.sounding_notes(0).unwrap()
        };
        (0..140).map(read).collect::<Vec<_>>()
    };
    let live = keys(Renderer::prepare(&doc, RATE).unwrap());
    assert_eq!(keys(ahead(&doc).0), live);
    let pitches = live.iter().fold(0, |all, keys| all | keys[0]);
    assert!(pitches.count_ones() > 6);
}

#[test]
fn a_slot_launched_after_a_key_starts_with_its_first_note() {
    let doc = song(|manifest| {
        manifest["session"] = json!({"launchQuant":0.01});
        manifest["tracks"][0]["sessionSlots"] = json!([{"scene":0, "lengthBeats":1, "loop":true,
            "notes":[{"pitch":90, "start":0, "length":0.9, "velocity":0.8}]}]);
    });
    let sounding = |mut renderer: Renderer| -> Vec<_> {
        let notes = renderer.observe_instruments().unwrap().unwrap();
        play(&mut renderer, 40, 128);
        interrupt(&mut renderer, 0);
        renderer.queue_slot(0, 0).unwrap();
        // The launch comes at most 240 frames later.
        play(&mut renderer, 3, 128);
        let mut read = |_| {
            play(&mut renderer, 1, 128);
            notes.sounding_notes(0).unwrap()
        };
        (0..60).map(&mut read).collect()
    };
    let live = sounding(Renderer::prepare(&doc, RATE).unwrap());
    assert_eq!(live[0], [0, 1 << (90 - 64)]);
    assert_eq!(sounding(ahead(&doc).0), live);
}

#[test]
fn a_graph_that_takes_over_repeats_no_event() {
    let doc = song(|_| {});
    let bypassed = song(|manifest| manifest["tracks"][5]["instrument"]["bypassed"] = json!(true));
    let param_edited =
        song(|manifest| manifest["tracks"][0]["instrument"]["params"] = json!([0.3]));
    let insert_edited =
        song(|manifest| manifest["tracks"][6]["devices"][0]["params"] = json!([0.3]));
    type Change = fn(&mut Renderer, &mut Renderer, &ProjectDocument, &ProjectDocument);
    let changes: [(&str, &ProjectDocument, &[usize], Change); 4] = [
        ("attach", &doc, &[0, 1, 2, 3], |next, old, _, _| {
            assert!(next.continue_hosted_attach_from(old, true));
        }),
        (
            "bypass",
            &bypassed,
            &[0, 1, 2, 3],
            |next, old, before, after| {
                assert!(next.continue_from(old, &crate::GraphMap::in_place(before, after)));
            },
        ),
        (
            "parameter",
            &param_edited,
            &[0],
            |next, old, before, after| {
                assert!(next.continue_from(old, &crate::GraphMap::in_place(before, after)));
            },
        ),
        (
            "insert",
            &insert_edited,
            &[0, 1, 2, 3],
            |next, old, before, after| {
                assert!(next.continue_from(old, &crate::GraphMap::in_place(before, after)));
            },
        ),
    ];
    for (name, edited, tracks, change) in changes {
        let (mut old, _) = ahead(&doc);
        play(&mut old, 40, 128);
        old.fence_ahead();
        assert!(old.release_ahead(false));
        let marks = |renderer: &Renderer| -> Vec<u64> {
            tracks
                .iter()
                .map(|&track| played_until(renderer, track))
                .collect()
        };
        let expected = marks(&old);
        assert!(expected.iter().all(|&frame| frame > old.position), "{name}");
        let mut next = Renderer::prepare(edited, RATE).unwrap();
        next.seek(old.position);
        change(&mut next, &mut old, &doc, edited);
        assert_eq!(marks(&next), expected, "{name}");
    }
}

#[test]
fn a_state_carrying_change_waits_for_events_that_were_played_early() {
    // No other strip has a lead that the change would wait for.
    let doc = song(|manifest| {
        for track in [1, 2, 3, 6] {
            manifest["tracks"][track]["armed"] = json!(true);
        }
    });
    let (mut renderer, _) = ahead(&doc);
    play(&mut renderer, 40, 128);
    assert_eq!(away(&renderer), [0]);
    interrupt(&mut renderer, 0);
    let end = played_until(&renderer, 0);
    assert!(end > renderer.position + 2048);
    while !renderer.release_ahead(true) {
        assert!(renderer.position < end);
        play(&mut renderer, 1, 128);
    }
    assert!(renderer.position >= end);
}

#[test]
fn a_second_key_does_not_repeat_what_the_worker_played_before_the_first() {
    let doc = song(|_| {});
    let (mut renderer, _) = ahead(&doc);
    play(&mut renderer, 40, 128);
    interrupt(&mut renderer, 0);
    let end = played_until(&renderer, 0);
    play(&mut renderer, 2, 128);
    // As if the strip had left again and the worker had played one more block.
    let position = renderer.position;
    let ahead = renderer.ahead.as_mut().unwrap();
    let lane = ahead.slots[0].unwrap();
    ahead.lanes[lane].lead = position + 128;
    interrupt(&mut renderer, 0);
    assert_eq!(played_until(&renderer, 0), end);
}

/// Render callbacks while the worker does not let go of the track's strip.
fn play_beside_a_busy_worker(renderer: &mut Renderer, track: usize, blocks: usize) {
    let slot = |renderer: &Renderer| renderer.ahead.as_ref().unwrap().slots[track].unwrap();
    let index = slot(renderer);
    let state = |renderer: &Renderer, state| {
        let shared = &renderer.ahead.as_ref().unwrap().shared;
        shared.slots[index].state.store(state, Release);
    };
    assert!(away(renderer).contains(&track));
    state(renderer, BUSY);
    for _ in 0..blocks {
        let began = renderer.begin_device_hybrid_callback().unwrap();
        renderer.process(&mut [[0.0; 2]; 128]);
        renderer.finish_device_hybrid_callback(128, began);
    }
    state(renderer, PARKED);
}

#[test]
fn no_note_hangs_after_the_worker_fell_behind_the_playhead() {
    for start in 20..26 {
        let doc = song(|_| {});
        let (mut renderer, observer) = ahead(&doc);
        let notes = renderer.observe_instruments().unwrap().unwrap();
        play(&mut renderer, start, 128);
        play_beside_a_busy_worker(&mut renderer, 1, 60);
        assert!(observer.stats(true).drop_ticks > 0);
        // The clip ends at frame 24000.
        play(&mut renderer, 200, 128);
        assert_eq!(notes.sounding_notes(1), Some([0; 2]), "from block {start}");
    }
}

#[test]
fn a_held_note_sounds_on_after_the_worker_fell_behind_the_playhead() {
    // The track plays live from the current block (RenderGraphExecutor.cpp:722-731).
    let doc = song(|manifest| {
        manifest["tracks"][1]["midiClips"][0]["notes"] = json!([
            {"pitch":36, "velocity":0.7, "start":0, "length":0.95},
            {"pitch":50, "velocity":0.7, "start":0, "length":0.3}
        ]);
    });
    let (mut renderer, _) = ahead(&doc);
    let notes = renderer.observe_instruments().unwrap().unwrap();
    play(&mut renderer, 20, 128);
    play_beside_a_busy_worker(&mut renderer, 1, 60);
    assert!(renderer.position > 7200);
    let taps = play(&mut renderer, 40, 128);
    assert_eq!(notes.sounding_notes(1), Some([1 << 36, 0]));
    let late = taps.0[&3].iter().rev().take(256);
    assert!(
        late.map(|&bits| f32::from_bits(bits).abs())
            .fold(0.0, f32::max)
            > 0.005
    );
}

#[test]
fn keys_are_not_left_down_when_the_song_wraps_under_a_busy_worker() {
    let doc = song(looped);
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let (mut parallel, _) = ahead(&doc);
    let expected = serial.observe_instruments().unwrap().unwrap();
    let actual = parallel.observe_instruments().unwrap().unwrap();
    play(&mut serial, 150 + 60, 128);
    play(&mut parallel, 150, 128);
    play_beside_a_busy_worker(&mut parallel, 1, 60);
    assert_eq!(parallel.position, serial.position);
    for block in 0..8 {
        play(&mut serial, 1, 128);
        play(&mut parallel, 1, 128);
        let keys = [&actual, &expected].map(|notes| notes.sounding_notes(1).unwrap());
        let extra = [0, 1].map(|word| keys[0][word] & !keys[1][word]);
        assert_eq!(extra, [0; 2], "block {block}");
    }
}

#[test]
fn keys_are_not_left_down_when_the_worker_returns_a_strip_at_the_wrap() {
    let doc = song(looped);
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let (mut parallel, _) = ahead(&doc);
    let expected = serial.observe_instruments().unwrap().unwrap();
    let actual = parallel.observe_instruments().unwrap().unwrap();
    play(&mut serial, 100 + 60, 128);
    play(&mut parallel, 100, 128);
    play_beside_a_busy_worker(&mut parallel, 1, 60);
    for renderer in [&mut serial, &mut parallel] {
        renderer.wrap_to_loop_start();
        play(renderer, 1, 128);
    }
    let keys = [actual, expected].map(|notes| notes.sounding_notes(1).unwrap());
    assert_eq!([0, 1].map(|word| keys[0][word] & !keys[1][word]), [0; 2]);
}

#[test]
fn a_strip_lost_in_a_failed_worker_keeps_the_graph_from_playing_without_it() {
    let doc = song(|_| {});
    let (mut renderer, _) = ahead(&doc);
    play(&mut renderer, 20, 128);
    let shared = Arc::clone(&renderer.ahead.as_ref().unwrap().shared);
    shared.slots[1].state.store(BUSY, Release);
    shared.failed.store(true, Release);
    renderer.disable_device_hybrid();
    for _ in 0..2 {
        renderer.seek(0);
        renderer.process(&mut [[0.0; 2]; 128]);
        assert!(renderer.faulted());
    }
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
