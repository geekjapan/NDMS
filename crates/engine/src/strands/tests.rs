// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::{Barrier, Mutex},
    thread::{self, ThreadId},
};

use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::{Value, json};

use super::*;
use crate::{
    ExternalMidiEvent, ExternalMidiOutput, LiveMidiEvent, MidiEventKind, RenderThreads, Renderer,
    test_heap::HEAP_OPERATIONS,
};

const RATE: u32 = 48_000;

/// Supply measured costs that need helpers without depending on machine load.
fn press(renderer: &mut Renderer) {
    let pressure = Timing {
        work: Duration::from_millis(12),
        peak: Duration::from_millis(3),
        phase: Duration::from_millis(12),
        lanes: 1,
    };
    let schedule = &mut renderer.waves.as_mut().unwrap().schedule;
    for _ in 0..4 {
        schedule.observe(0.01, pressure.phase, &pressure);
    }
}

/// Every bit of each strip and of the outputs. Waves only change the order in
/// which different strips report.
#[derive(Default, PartialEq)]
pub(crate) struct Taps(pub std::collections::BTreeMap<usize, Vec<u32>>);

impl Taps {
    pub fn push(&mut self, node: NodeId, frames: &[Frame]) {
        let strip = match node {
            NodeId::Track(track) => track + 2,
            NodeId::Master => 1,
        };
        self.add(strip, frames);
    }

    pub fn output(&mut self, frames: &[Frame]) {
        self.add(0, frames);
    }

    fn add(&mut self, key: usize, frames: &[Frame]) {
        let bits = frames.as_flattened().iter().map(|value| value.to_bits());
        self.0.entry(key).or_default().extend(bits);
    }

    pub fn peak(&self) -> f32 {
        let samples = self.0[&0].iter().map(|&bits| f32::from_bits(bits).abs());
        samples.fold(0.0, f32::max)
    }

    pub fn check(&self, expected: &Self, context: &str) {
        assert!(self.0.keys().eq(expected.0.keys()), "{context}");
        for (strip, (actual, expected)) in self.0.values().zip(expected.0.values()).enumerate() {
            assert_eq!(actual.len(), expected.len(), "{context}, strip {strip}");
            let first = actual.iter().zip(expected).position(|(a, b)| a != b);
            assert_eq!(first, None, "{context}, strip {strip}");
        }
    }
}

fn detectors() -> ProjectDocument {
    let mut tracks = vec![];
    for track in 0..6 {
        let mut insert = json!({"builtinKind":1, "params":[-30,6,0.1,20,0,0,100,1]});
        if track > 1 {
            insert["sidechainSource"] = json!(track - 2);
        }
        tracks.push(json!({
            "armed":true, "volume":0.2, "cue":track == 4,
            "devices":[insert], "mainOutput":6, "sends":[0.25], "sendPre":[track == 3]
        }));
    }
    tracks.push(json!({"type":3, "volume":0.5}));
    tracks.push(json!({"type":2, "returnIndex":0}));
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
        .unwrap()
}

fn render_input(renderer: &mut Renderer, level: f32) -> Taps {
    let mut main = [[0.0; 2]; 8192];
    let mut cue = main;
    let mut taps = Taps::default();
    renderer.begin_device_output_callback(main.len());
    let began = renderer.begin_device_hybrid_callback();
    // The device converts its callback in shorter spans.
    for (main, cue) in main.chunks_mut(128).zip(cue.chunks_mut(128)) {
        renderer
            .process_device_with_track_monitor(
                main,
                Some(cue),
                |node, _, frames| taps.push(node, frames),
                |_| {},
                Some(&mut |track, start, frames| {
                    for (i, frame) in frames.iter_mut().enumerate() {
                        let t = (start as usize + i) % 213;
                        let signal = if track < 2 { level } else { 0.25 };
                        *frame = if t < 129 {
                            [signal, -signal * 0.5]
                        } else {
                            [0.0; 2]
                        };
                    }
                    true
                }),
            )
            .unwrap();
    }
    if let Some(began) = began {
        renderer.finish_device_hybrid_callback(main.len(), began);
    }
    assert!(cue.iter().any(|frame| frame[0] != 0.0));
    assert!(main.iter().any(|frame| frame[0] != 0.0));
    taps.output(&main);
    taps.output(&cue);
    taps
}

#[test]
fn same_cycle_workers_match_three_key_levels_and_resume_after_seek_and_detach() {
    let doc = detectors();
    let prepare = || Renderer::prepare(&doc, RATE).unwrap();
    let mut serial = prepare();
    let mut parallel = prepare();
    let observer = parallel
        .enable_device_workers(&doc, 0, None, Some(1))
        .unwrap()
        .unwrap();
    assert_eq!(parallel.main_latency(), 3 * 48);
    assert_eq!(parallel.cue_latency(), 3 * 48);
    let expected = render_input(&mut serial, 0.8);
    let quiet = render_input(&mut prepare(), 0.0);
    assert!(expected != quiet);
    press(&mut parallel);
    render_input(&mut parallel, 0.8).check(&expected, "start");
    for level in [0.0, 0.5, 0.1] {
        // Makeup gain ramps once per callback, not once per span.
        for renderer in [&mut serial, &mut parallel] {
            for track in 0..6 {
                renderer.effects.set_leaf_parameter(track, 4, 12.0 * level);
            }
        }
        render_input(&mut parallel, level).check(&render_input(&mut serial, level), "level");
    }
    assert_eq!(observer.stats(true).anticipative_tracks, 0);
    assert_eq!(observer.track_helpers(), 1);
    assert!(observer.callback_worker_tracks() > 0);
    assert_eq!(observer.failed_workers(), 0);
    for renderer in [&mut serial, &mut parallel] {
        renderer.seek(177);
    }
    render_input(&mut parallel, 0.2).check(&render_input(&mut serial, 0.2), "level");
    parallel.disable_device_hybrid();
    assert!(!observer.stats(true).active);
    render_input(&mut parallel, 0.1).check(&render_input(&mut serial, 0.1), "level");
}

pub(crate) fn notes(low: i32) -> Value {
    let notes: Vec<_> = (0..16)
        .flat_map(|step| {
            [0, 7].map(|voice| {
                json!({
                    "pitch":low + (step * 5) % 12 + voice, "velocity":0.7,
                    "start":0.0625 * f64::from(step) + 0.003 * f64::from(voice), "length":0.05
                })
            })
        })
        .collect();
    json!([{"startBeat":0, "lengthBeats":1, "notes":notes}])
}

/// Built-in instruments, both kinds of rack, sends, detectors, modulation,
/// MIDI routes and a loop that wraps inside a block.
fn song() -> ProjectDocument {
    let mut instruments = RackState::empty(RackKind::Instrument);
    for kind in [6, 0] {
        instruments.chains.push(Chain {
            instrument: Child {
                kind,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut effects = RackState::empty(RackKind::Audio);
    for kind in [1, 3] {
        effects.chains.push(Chain {
            effects: vec![Child {
                kind,
                ..Child::default()
            }],
            ..Chain::default()
        });
    }
    let (doc, instruments) = ProjectDocument::new()
        .with_plugin_state(&instruments.encode().unwrap())
        .unwrap();
    let (doc, effects) = doc.with_plugin_state(&effects.encode().unwrap()).unwrap();
    let detector = |source: i32| json!({"builtinKind":1, "params":[-30,8,0.1,20,0,0,100,1], "sidechainSource":source});
    // The root moves within every block, so a stale read is audible.
    let roots: Vec<_> = (0..120)
        .map(|step| json!({"beat":0.005 * f64::from(step), "value":(step % 2) * 11}))
        .collect();
    // Follows the Scale of track 4, once before and once after that track.
    let tuner = json!({"builtinKind":10, "params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]});
    doc.with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120, "loopOn":true, "loopStart":0.0, "loopEnd":0.61},
        "tracks":[
            {"type":1, "instrument":{"kind":6}, "midiClips":notes(48), "volume":0.3,
             "devices":[detector(-1), tuner], "sends":[0.4, 0.0],
             "modulators":[{"id":3, "kind":0, "waveform":0, "tempoSync":false, "rateHz":7.0}],
             "cvLinks":[{"source":3, "targetTrack":2, "device":0, "param":7, "sourceChain":null,
                         "sourceSlot":null, "targetChain":null, "targetSlot":null}]},
            {"type":1, "instrument":{"kind":0}, "midiClips":notes(36), "volume":0.3,
             "devices":[detector(3), {"builtinKind":3}], "sends":[0.0, 0.3], "mainOutput":8},
            {"type":1, "instrument":{"kind":5}, "midiClips":notes(60), "volume":0.3,
             "devices":[{"builtinKind":4}, {"builtinKind":5, "state":effects}],
             "automation":[{"target":0, "points":[{"beat":0, "value":0.1}, {"beat":0.5, "value":0.4}]}]},
            {"type":1, "instrument":{"kind":3, "state":instruments}, "midiClips":notes(52),
             "volume":0.3, "devices":[{"builtinKind":2}], "mainOutput":8},
            {"type":1, "instrument":{"kind":0}, "midiFromTracks":[1], "volume":0.3,
             "midiEffects":[{"kind":2, "params":[0,10,0,1,0,0,0,0,0,0,0,0,0,0,0]}],
             "automation":[{"target":4, "deviceIndex":0, "paramIndex":0,
                            "points":roots}],
             "devices":[detector(1)]},
            {"type":1, "instrument":{"kind":6}, "midiFromTracks":[0], "armed":true,
             "volume":0.3, "devices":[{"builtinKind":4}]},
            {"type":1, "instrument":{"kind":6}, "midiClips":[{"startBeat":0, "lengthBeats":1, "notes":[
                {"pitch":69, "velocity":0.9, "start":0, "length":0.6}]}], "volume":0.3,
             "devices":[tuner], "sends":[0.2, 0.2]},
            {"type":1, "instrument":{"kind":19}, "midiFromTracks":[1, 0], "armed":true},
            {"type":3, "volume":0.7, "devices":[detector(0)]},
            {"type":2, "returnIndex":0, "devices":[{"builtinKind":2}]},
            {"type":2, "returnIndex":1, "devices":[{"builtinKind":3}]}
        ]
    }))
    .unwrap()
}

/// Songs with one track to render at a time: racks on a track and a return, a drum
/// rack inside an Instrument Rack, and an Aurora chord.
fn alone() -> [ProjectDocument; 3] {
    let child = |kind| Child {
        kind,
        ..Child::default()
    };
    let chains = |kinds: &[i32], effects: &[i32]| -> Vec<_> {
        let chain = |(index, &kind): (usize, &i32)| Chain {
            instrument: child(kind),
            effects: effects.iter().copied().map(child).collect(),
            trigger: 48 + index as i32,
            pan: 0.3 - index as f32 * 0.1,
            ..Chain::default()
        };
        kinds.iter().enumerate().map(chain).collect()
    };
    let rack = |kind, chains| RackState {
        chains,
        ..RackState::empty(kind)
    };
    let save = |doc: ProjectDocument, rack: &RackState| {
        doc.with_plugin_state(&rack.encode().unwrap()).unwrap()
    };
    let track = |instrument: Value, devices: Value| {
        json!({"type":1, "instrument":instrument, "midiClips":notes(48), "volume":0.3,
               "devices":devices, "sends":[0.4]})
    };
    let song = |doc: ProjectDocument, track: Value, devices: Value| {
        doc.with_manifest(
            json!({"formatVersion":39, "transport":{"bpm":120}, "tracks":[
            track, {"type":2, "returnIndex":0, "devices":devices}]}),
        )
        .unwrap()
    };

    let instruments = rack(RackKind::Instrument, chains(&[6, 0, 6, 0, 6], &[1]));
    let effects = rack(RackKind::Audio, chains(&[-1; 5], &[1, 3]));
    let (doc, instruments) = save(ProjectDocument::new(), &instruments);
    let (doc, effects) = save(doc, &effects);
    let audio = json!([{"builtinKind":5, "state":effects}]);
    let racks = song(
        doc,
        track(json!({"kind":3, "state":instruments}), audio.clone()),
        audio,
    );

    let kit = rack(RackKind::Drum, chains(&[6, 0, 6, 0, 6, 0], &[]));
    let carrier = Chain {
        instrument: Child {
            payload: ndms_racks::Payload::Rack(Box::new(kit)),
            ..child(4)
        },
        ..Chain::default()
    };
    let carrier = rack(RackKind::Instrument, vec![carrier]);
    let (doc, carrier) = save(ProjectDocument::new(), &carrier);
    let drums = track(json!({"kind":3, "state":carrier}), json!([]));
    let drums = song(doc, drums, json!([]));

    let chord: Vec<_> = (0..16)
        .map(|note| json!({"pitch":36 + 3 * note, "velocity":0.6, "start":0, "length":3}))
        .collect();
    let mut aurora = track(json!({"kind":5}), json!([]));
    aurora["midiClips"] = json!([{"startBeat":0, "lengthBeats":4, "notes":chord}]);
    [
        racks,
        drums,
        song(ProjectDocument::new(), aurora, json!([])),
    ]
}

fn parallel_song(doc: &ProjectDocument, threads: &RenderThreads) -> Renderer {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    renderer.use_render_threads(threads);
    renderer
        .enable_device_workers(doc, 0, None, None)
        .unwrap()
        .unwrap();
    renderer
}

fn render(renderer: &mut Renderer, blocks: usize, block: usize) -> Taps {
    let mut main = vec![[0.0; 2]; block];
    let mut taps = Taps::default();
    for _ in 0..blocks {
        if renderer.waves.is_some() {
            press(renderer);
        }
        renderer
            .process_device_observed(
                &mut main,
                None,
                |node, _, frames| taps.push(node, frames),
                |_| {},
            )
            .unwrap();
        taps.output(&main);
    }
    assert!(!renderer.faulted());
    taps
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
                pitch: 64,
                velocity: 0.8,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id: 9,
                pitch: 64,
                velocity: 0,
            }
        },
    })
}

#[test]
fn instruments_racks_routes_and_live_input_match_the_serial_render_bit_for_bit() {
    let doc = song();
    let threads = RenderThreads::new(Some(3));
    for block in [64, 128, 512, 333] {
        let mut serial = Renderer::prepare(&doc, RATE).unwrap();
        let mut parallel = parallel_song(&doc, &threads);
        let blocks = 16_384 / block;
        let mut worked = 0;
        for change in 0..4 {
            for renderer in [&mut serial, &mut parallel] {
                match change {
                    1 => renderer.queue_live_midi(&[note(5, true), note(2, true)]),
                    2 => renderer.queue_live_midi(&[note(5, false), note(2, false)]),
                    _ => Ok(()),
                }
                .unwrap();
                if change == 3 {
                    renderer.seek(3001);
                }
            }
            let expected = render(&mut serial, blocks, block);
            let actual = render(&mut parallel, blocks, block);
            assert!(expected.peak() > 0.05);
            actual.check(&expected, &format!("block {block}, change {change}"));
            let stats = &parallel.waves.as_ref().unwrap().stats;
            assert!(stats.helpers.load(Relaxed) > 0);
            let completed = stats.completed.load(Relaxed);
            assert!(completed > worked, "block {block}, change {change}");
            worked = completed;
        }
    }
    assert_eq!(threads.pool().unwrap().health().failed_workers(), 0);
}

#[test]
fn tracks_that_key_each_other_match_the_serial_render_bit_for_bit() {
    // Two kits duck each other's snare. One of the keys reads the previous block.
    let song = |keyed: bool| {
        let kit = |source: usize, part: i32| {
            let source = if keyed { json!(source) } else { json!(-1) };
            json!({"type":1, "instrument":{"kind":12}, "midiClips":notes(36), "volume":0.4,
                   "devices":[{"builtinKind":1, "params":[-45,12,0.1,40,0,0,100,1],
                               "sidechainSource":source, "sidechainPart":part}]})
        };
        let tracks = json!([
            kit(1, 1), kit(0, 1), kit(3, -1), kit(2, -1),
            {"type":1, "instrument":{"kind":6}, "midiClips":notes(48), "volume":0.3}
        ]);
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "transport":{"bpm":120}, "tracks":tracks}))
            .unwrap()
    };
    let threads = RenderThreads::new(Some(3));
    let (doc, plain) = (song(true), song(false));
    for block in [64, 333, 512] {
        let mut serial = Renderer::prepare(&doc, RATE).unwrap();
        let mut parallel = parallel_song(&doc, &threads);
        let blocks = 16_384 / block;
        let expected = render(&mut serial, blocks, block);
        render(&mut parallel, blocks, block).check(&expected, &format!("block {block}"));
        assert!(
            parallel
                .waves
                .as_ref()
                .unwrap()
                .stats
                .completed
                .load(Relaxed)
                > 0
        );
        let plain = render(&mut Renderer::prepare(&plain, RATE).unwrap(), blocks, block);
        for strip in 2..6 {
            assert_ne!(expected.0[&strip], plain.0[&strip], "strip {strip}");
        }
    }
    assert_eq!(threads.pool().unwrap().health().failed_workers(), 0);
}

#[test]
fn a_track_that_renders_alone_shares_its_chains_and_voices_bit_for_bit() {
    // RenderGraphWaves.cpp:126 and 668. The reference waits for load as well.
    let threads = RenderThreads::new(Some(3));
    for (index, doc) in alone().iter().enumerate() {
        for block in [64, 512, 333] {
            let mut serial = Renderer::prepare(doc, RATE).unwrap();
            let mut parallel = parallel_song(doc, &threads);
            assert!(parallel.waves.as_ref().unwrap().idle().is_none());
            let blocks = 16_384 / block;
            let mut taken = 0;
            for position in [0, 3001] {
                for renderer in [&mut serial, &mut parallel] {
                    renderer.seek(position);
                }
                let expected = render(&mut serial, blocks, block);
                let actual = render(&mut parallel, blocks, block);
                assert!(expected.peak() > 0.01, "song {index}");
                actual.check(&expected, &format!("song {index}, block {block}"));
                let parts = parallel.waves.as_ref().unwrap().stats.parts.load(Relaxed);
                assert!(parts > taken, "song {index}, block {block}");
                taken = parts;
            }
        }
    }
    assert_eq!(threads.pool().unwrap().health().failed_workers(), 0);
}

#[test]
fn rendering_on_any_thread_neither_allocates_nor_frees() {
    let [racks, drums, aurora] = alone();
    for doc in [song(), racks, drums, aurora] {
        allocates_nowhere(&doc);
    }
}

fn allocates_nowhere(doc: &ProjectDocument) {
    let threads = RenderThreads::new(Some(3));
    let mut renderer = parallel_song(doc, &threads);
    let mut main = [[0.0; 2]; 256];
    // Every lane takes exactly one task while the others wait for it.
    let on_every_thread = |task: &(dyn Fn() + Sync)| {
        let lanes = Barrier::new(4);
        threads.pool().unwrap().run(4, 3, &|_, _| {
            lanes.wait();
            task();
        });
    };
    for _ in 0..32 {
        press(&mut renderer);
        renderer.process(&mut main);
    }
    let counts = Mutex::new(Vec::with_capacity(4));
    on_every_thread(&|| HEAP_OPERATIONS.set(Some(0)));
    for _ in 0..256 {
        press(&mut renderer);
        renderer.process(&mut main);
    }
    on_every_thread(&|| {
        let count = HEAP_OPERATIONS.take();
        counts.lock().unwrap().push(count);
    });
    assert_eq!(counts.into_inner().unwrap(), [Some(0); 4]);
    let stats = &renderer.waves.as_ref().unwrap().stats;
    assert!(stats.completed.load(Relaxed) + stats.parts.load(Relaxed) > 0);
}

struct Sink {
    seen: Arc<Mutex<Vec<ThreadId>>>,
    delay: Duration,
}

impl ExternalMidiOutput for Sink {
    fn submit(&mut self, _: &[ExternalMidiEvent], _: f64) {
        let current = thread::current();
        if current
            .name()
            .is_some_and(|name| name.starts_with("ndms-render"))
        {
            thread::sleep(self.delay);
        }
        self.seen.lock().unwrap().push(current.id());
    }

    fn flush(&mut self) {}
}

#[test]
fn an_armed_midi_receiver_stays_on_the_audio_thread() {
    // RenderGraphExecutor.cpp:504-511.
    let doc = song();
    let threads = RenderThreads::new(Some(3));
    for armed in [true, false] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][7]["armed"] = json!(armed);
        let doc = doc.with_manifest(manifest).unwrap();
        let mut renderer = parallel_song(&doc, &threads);
        let seen = Arc::new(Mutex::new(Vec::new()));
        assert!(renderer.connect_external_midi(
            7,
            Box::new(Sink {
                seen: seen.clone(),
                delay: Duration::ZERO,
            }),
        ));
        for _ in 0..40 {
            render(&mut renderer, 8, 64);
        }
        let here = thread::current().id();
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty());
        assert_eq!(seen.iter().all(|&id| id == here), armed);
    }
}

#[test]
fn a_late_worker_is_awaited_and_no_track_falls_back_to_another_signal() {
    // AudioThreadPool.h:192-196 waits without a deadline.
    let mut manifest = song().manifest().clone();
    manifest["tracks"][7]["armed"] = json!(false);
    let doc = song().with_manifest(manifest).unwrap();
    let threads = RenderThreads::new(Some(3));
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let mut parallel = parallel_song(&doc, &threads);
    let seen = Arc::new(Mutex::new(Vec::new()));
    // Several blocks of 64 frames pass while a worker sleeps.
    assert!(parallel.connect_external_midi(
        7,
        Box::new(Sink {
            seen: seen.clone(),
            delay: Duration::from_millis(5),
        }),
    ));
    let here = thread::current().id();
    for round in 0.. {
        assert!(round < 200, "no worker took the slow track");
        let expected = render(&mut serial, 16, 64);
        render(&mut parallel, 16, 64).check(&expected, "late worker");
        if seen.lock().unwrap().iter().any(|&id| id != here) {
            break;
        }
    }
}

#[test]
fn graphs_on_one_pool_hand_over_without_changing_a_sample() {
    let doc = song();
    let threads = RenderThreads::new(Some(2));
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let mut parallel = parallel_song(&doc, &threads);
    for _ in 0..3 {
        render(&mut parallel, 24, 128).check(&render(&mut serial, 24, 128), "handover");
        let mut next = Renderer::prepare(&doc, RATE).unwrap();
        assert!(next.continue_hosted_attach_from(&mut serial, true));
        serial = next;
        let mut next = parallel_song(&doc, &threads);
        assert!(next.continue_hosted_attach_from(&mut parallel, true));
        parallel = next;
    }
    render(&mut parallel, 24, 128).check(&render(&mut serial, 24, 128), "handover");
    // The threads outlive the graphs, and a graph without them still renders.
    parallel.disable_device_hybrid();
    render(&mut parallel, 24, 128).check(&render(&mut serial, 24, 128), "handover");
    assert_eq!(threads.pool().unwrap().workers(), 2);
}
