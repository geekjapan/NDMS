// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{HardwareMonitorRoute, HybridObserver};
use ndms_realtime::{AudioEndpoint, DeviceTrackMonitor};

const INPUT: HardwareMonitorRoute = HardwareMonitorRoute {
    track_id: 17,
    first_channel: 1,
    width: 2,
};

fn monitored_project(tracks: usize, layers: usize) -> ProjectDocument {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let mut track = manifest["tracks"][0].clone();
    let mut live = track.clone();
    live["mainOutput"] = json!(-1);
    let sample = track["audioClips"][0]["sample"].clone();
    track["audioClips"] = json!(
        (0..layers)
            .map(|i| json!({
                "sample":sample, "startBeat":i as f64 / 96_000.0,
                "pitchSemitones":i as f64 / 21.0, "gain":0.5 / layers as f64
            }))
            .collect::<Vec<_>>()
    );
    let mut rows = vec![track; tracks];
    rows[0]["cue"] = json!(true);
    rows[0]["devices"] = json!([{
        "builtinKind":1, "params":[-35,8,0.1,20,0,0,100,1],
        "sidechainSource":tracks+1, "sidechainTapPre":true
    }]);
    rows.push(json!({"type":0,"monitor":true,"recordInput":2,"volume":0.2}));
    rows.push(live);
    manifest["tracks"] = json!(rows);
    source.with_manifest(manifest).unwrap()
}

fn device(
    doc: &ProjectDocument,
    auto: bool,
) -> (
    ndms_realtime::Control,
    AudioEndpoint,
    Option<HybridObserver>,
) {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    renderer.set_hardware_monitor_routes(vec![(
        INPUT,
        doc.manifest()["tracks"].as_array().unwrap().len() - 1,
    )]);
    let duration = renderer.duration_frames();
    let observer = if auto {
        renderer
            .enable_device_hybrid(doc, 0, Default::default())
            .unwrap()
    } else {
        None
    };
    assert_eq!(renderer.duration_frames(), duration);
    let (mut control, audio) = connect(renderer, FIRST);
    control.play();
    (control, audio, observer)
}

fn callback(audio: &mut AudioEndpoint, pcm: &mut [f32], input: f32) {
    audio.process_interleaved_with_device_monitor(
        pcm,
        4,
        Some([0, 1, 2, 3]),
        |v| v,
        |_, _, _, _| {},
        Some(DeviceTrackMonitor {
            generation: FIRST.generation,
            route: INPUT,
            read: &mut |frames| {
                frames.fill([input; 2]);
                true
            },
        }),
    );
}

#[test]
fn monitored_sidechain_and_cue_use_the_current_input_with_cached_siblings() {
    let doc = monitored_project(2, 1);
    let (reference, mut serial, _) = device(&doc, false);
    let (control, mut audio, observer) = device(&doc, true);
    let (unkeyed_control, mut unkeyed, _) = device(&doc, false);
    let mut differs = false;
    let mut cue = false;
    for (count, level) in [(193, 0.9), (64, 0.9), (73, 0.0), (511, 0.0)] {
        let mut expected = vec![0.0; 4 * count];
        let mut actual = expected.clone();
        let mut without_key = expected.clone();
        callback(&mut serial, &mut expected, level);
        callback(&mut unkeyed, &mut without_key, 0.0);
        assert_eq!(
            memory_operations(|| callback(&mut audio, &mut actual, level)),
            (0, 0)
        );
        assert_eq!(actual, expected);
        assert_eq!(control.snapshot(), reference.snapshot());
        assert!(!control.snapshot().render_faulted);
        differs |= actual != without_key;
        cue |= actual.chunks_exact(4).any(|frame| frame[2] != 0.0);
    }
    assert!(unkeyed_control.snapshot().playing && differs && cue);
    let stats = observer
        .expect("the two clip tracks can run ahead")
        .stats(true);
    assert_eq!((stats.anticipative_tracks, stats.live_tracks), (2, 2));
    assert!(stats.cache_hits > 0);
    assert_eq!((stats.cache_misses, stats.drop_ticks), (0, 0));
}

#[test]
fn seeks_to_the_same_ring_slots_never_replay_old_audio_or_allocate_in_the_callback() {
    let doc = monitored_project(8, 3);
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, observer) = device(&doc, true);
    let observer = observer.unwrap();
    let mut expected = [0.0; 4 * 128];
    let mut actual = expected;
    let compressor_latency = RATE as usize / 1000;
    let delayed = 257 - 230 + compressor_latency;
    for i in 0..128 {
        let frame = 230 + 8192 * (i % 2);
        reference.seek(frame);
        control.seek(frame);
        callback(&mut serial, &mut expected, 0.0);
        assert_eq!(
            memory_operations(|| callback(&mut audio, &mut actual, 0.0)),
            (0, 0)
        );
        assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
        assert_eq!(actual[4 * delayed] != 0.0, i % 2 == 0);
        if i % 2 == 1 {
            // Only the monitoring row still plays. It hears the first track one block late, as a
            // stream that a seek does not cut (Nota RenderSessionAndMonitor.cpp 302-314).
            let late = delayed + compressor_latency;
            for (at, frame) in actual.chunks_exact(4).enumerate() {
                assert_eq!(frame[0] != 0.0, at == late || at + 1 == late, "{at}");
                assert_eq!(frame[1..], [0.0; 3], "{at}");
            }
        }
        assert_eq!(control.snapshot(), reference.snapshot());
        assert!(!control.snapshot().render_faulted);
    }
    assert_eq!(observer.failed_workers(), 0);
    assert_eq!(observer.stats(true).drop_ticks, 0);
}

#[test]
#[ignore = "release-mode device callback timing with a synthetic monitor and a keyed insert"]
fn monitored_callback_timing() {
    let doc = monitored_project(8, 24);
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, observer) = device(&doc, true);
    let mut expected = [0.0; 1024];
    let mut actual = expected;
    let mut times = [[Duration::ZERO; 256]; 2];
    let mut nonzero = 0;
    let mut misses = [0; 2];
    let period = Duration::from_secs_f64(256. / f64::from(RATE));
    for i in 0..272 {
        if i % 16 == 0 {
            reference.seek(0);
            control.seek(0);
        }
        let mut run = |index: usize, endpoint: &mut AudioEndpoint, pcm: &mut [f32]| {
            let began = Instant::now();
            callback(endpoint, pcm, 0.5);
            let elapsed = began.elapsed();
            if i >= 16 {
                times[index][i - 16] = elapsed;
                misses[index] += usize::from(elapsed > period);
            }
        };
        if i % 2 == 0 {
            run(0, &mut serial, &mut expected);
            run(1, &mut audio, &mut actual);
        } else {
            run(1, &mut audio, &mut actual);
            run(0, &mut serial, &mut expected);
        }
        assert_eq!(actual, expected);
        assert_eq!(control.snapshot(), reference.snapshot());
        assert!(!control.snapshot().render_faulted && control.snapshot().playing);
        nonzero += actual.iter().filter(|&&v| v != 0.).count();
    }
    assert!(nonzero > 0);
    let stats = observer
        .map(|observer| observer.stats(true))
        .unwrap_or_default();
    for series in &mut times {
        series.sort_unstable();
    }
    println!(
        "serial_ns={} auto_ns={} serial_p99_ns={} auto_p99_ns={} late={misses:?} nonzero={nonzero} hits={} misses={}",
        times[0][128].as_nanos(),
        times[1][128].as_nanos(),
        times[0][253].as_nanos(),
        times[1][253].as_nanos(),
        stats.cache_hits,
        stats.cache_misses
    );
}

#[test]
fn arrangement_preview_replaces_cached_audio_until_cancelled() {
    let doc = impulse();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observer = renderer
        .enable_device_hybrid(&doc, 0, Default::default())
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();
    let mut reference = [0.0; 1024];
    audio.process_interleaved(&mut reference, 2);
    assert_ne!(reference[514], 0.0);
    for gain in [0.25, 0.0, 1.0] {
        if gain == 1.0 {
            control.cancel_midi_preview();
        } else {
            let mut manifest = doc.manifest().clone();
            manifest["tracks"][0]["audioClips"][0]["volumeEnvelope"] =
                json!([{"beat":0,"value":gain}]);
            let candidate = doc.with_manifest(manifest).unwrap();
            let edit =
                ndms_engine::MidiPreview::prepare_clip_envelopes(&candidate, RATE.into(), 0, 0)
                    .unwrap();
            control.preview_midi(FIRST, edit).unwrap();
        }
        control.seek(0);
        let before = observer.stats(true).cache_hits;
        let mut actual = [0.0; 1024];
        assert_eq!(
            memory_operations(|| audio.process_interleaved(&mut actual, 2)),
            (0, 0)
        );
        assert!(!control.midi_preview_rejected());
        assert_eq!(actual, reference.map(|v| v * gain));
        assert_eq!(observer.stats(true).cache_hits > before, gain == 1.0);
    }
}

#[test]
fn device_lane_previews_match_the_serial_graph_while_sources_run_ahead() {
    use ndms_engine::{MidiPreview, NodeId};

    let source = impulse();
    let notes = json!([{"pitch":57,"velocity":1.0,"start":0,"length":4}]);
    let instrument = |kind, effects: serde_json::Value, lane: serde_json::Value| {
        json!({"type":1,"instrument":{"kind":kind},"midiEffects":effects,"automation":[lane],
            "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":notes}]})
    };
    let mut insert = source.manifest()["tracks"][0].clone();
    insert["devices"] = json!([{"builtinKind":4}]);
    insert["automation"] = json!([{"target":2,"deviceIndex":0,"paramIndex":7,
        "points":[{"beat":0,"value":0}]}]);
    let scale = instrument(
        0,
        json!([{"kind":2,"params":[0,0,0]}]),
        json!({"target":4,"deviceIndex":0,"paramIndex":2,"points":[{"beat":0,"value":0}]}),
    );
    let named = instrument(
        5,
        json!([]),
        json!({"target":3,"deviceIndex":-1,"pluginParamId":"bend","points":[{"beat":0,"value":0.5}]}),
    );
    for (row, parameter, value) in [(insert, 7, 1.), (scale, 2, 12.), (named, 144, 0.75)] {
        let mut manifest = source.manifest().clone();
        manifest["tracks"] = json!([row, source.manifest()["tracks"][0]]);
        let doc = source.with_manifest(manifest.clone()).unwrap();
        manifest["tracks"][0]["automation"][0]["points"][0]["value"] = json!(value);
        let edited = source.with_manifest(manifest).unwrap();
        let render = |hybrid: bool| {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            let observer = hybrid.then(|| {
                renderer
                    .enable_device_hybrid(&doc, 0, Default::default())
                    .unwrap()
                    .expect("the clip track can run ahead")
            });
            let (mut control, mut audio) = connect(renderer, FIRST);
            control.play();
            let passes = [None, Some(()), None].map(|preview| {
                if preview.is_some() {
                    let edit = MidiPreview::prepare_device_automation(
                        &edited,
                        RATE.into(),
                        None,
                        NodeId::Track(0),
                        0,
                        parameter,
                    )
                    .unwrap();
                    control.preview_midi(FIRST, edit).unwrap();
                } else {
                    control.cancel_midi_preview();
                }
                control.seek(0);
                let mut pcm = vec![0.0; 16_384];
                for block in pcm.chunks_mut(256) {
                    audio.process_interleaved(block, 2);
                }
                assert!(!control.midi_preview_rejected());
                pcm
            });
            assert!(observer.is_none_or(|observer| observer.stats(true).cache_hits > 0));
            passes
        };
        let serial = render(false);
        assert_ne!(serial[0], serial[1], "parameter {parameter}");
        if parameter != 144 {
            // Aurora's oscillators run on across a seek, so its passes never repeat.
            assert_eq!(serial[0], serial[2], "parameter {parameter}");
        }
        assert_eq!(render(true), serial, "parameter {parameter}");
    }
}

#[test]
fn fractional_seeks_do_not_reuse_the_integer_grid() {
    let doc = impulse();
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let mut cached = Renderer::prepare(&doc, RATE).unwrap();
    cached
        .enable_device_hybrid(&doc, 0, Default::default())
        .unwrap()
        .unwrap();
    for phase in [0.25, -0.375, 0.0] {
        serial.seek_with_phase(233, phase, false);
        cached.seek_with_phase(233, phase, false);
        let mut expected = [[0.0; 2]; 53];
        let mut actual = expected;
        serial.process(&mut expected);
        assert_eq!(memory_operations(|| cached.process(&mut actual)), (0, 0));
        assert_eq!(actual, expected);
        assert_ne!(expected[24], [0.0; 2]);
    }
}

#[test]
fn cross_track_modulation_still_reaches_inserts_on_cached_sources() {
    let doc = impulse();
    let mut manifest = doc.manifest().clone();
    let mut a = manifest["tracks"][0].clone();
    let mut b = a.clone();
    a["modulators"] = json!([{"id":3,"kind":4,"depth":1.0}]);
    a["cvLinks"] = json!([{"source":3,"targetTrack":1,"device":0,"param":7,"sourceChain":null,"sourceSlot":null,"targetChain":null,"targetSlot":null}]);
    b["pan"] = json!(-1);
    b["devices"] = json!([{"builtinKind":4}]);
    manifest["tracks"] = json!([a, b]);
    let mut unmodulated = manifest.clone();
    unmodulated["tracks"][0]["cvLinks"] = json!([]);
    let project = doc.with_manifest(manifest).unwrap();
    let baseline = doc.with_manifest(unmodulated).unwrap();
    let render = |doc: &ProjectDocument, auto: bool| {
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        let observer = auto.then(|| {
            renderer
                .enable_device_hybrid(doc, 0, Default::default())
                .unwrap()
                .unwrap()
        });
        let (mut control, mut audio) = connect(renderer, FIRST);
        control.play();
        let mut pcm = [0.0; 2048];
        for block in pcm.chunks_mut(2 * 113) {
            assert_eq!(
                memory_operations(|| audio.process_interleaved(block, 2)),
                (0, 0)
            );
        }
        if let Some(observer) = observer {
            assert!(observer.stats(true).cache_hits > 0);
        }
        (pcm, control.snapshot())
    };
    let expected = render(&project, false);
    assert_ne!(expected.0, render(&baseline, false).0);
    assert_eq!(expected, render(&project, true));
}

#[test]
fn looping_preserves_seams_and_fractional_landings() {
    let source = impulse();
    for start in [125.0, 125.25] {
        let mut manifest = source.manifest().clone();
        manifest["transport"] = json!({"bpm":120,"loopOn":true,
            "loopStart":start / 24_000.0,"loopEnd":625.0 / 24_000.0});
        let doc = source.with_manifest(manifest).unwrap();
        let render = |auto: bool| {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            let observer = auto.then(|| {
                renderer
                    .enable_device_hybrid(&doc, 0, Default::default())
                    .unwrap()
                    .unwrap()
            });
            let (mut control, mut audio) = connect(renderer, FIRST);
            control.play();
            let pass = control.start_session_pass(FIRST).unwrap();
            let mut pcm = [0.; 2 * 1850];
            let mut events = Vec::new();
            for block in pcm.chunks_mut(2 * 279) {
                assert_eq!(
                    memory_operations(|| audio.process_interleaved(block, 2)),
                    (0, 0)
                );
                while let Some(event) = control.poll_session_event() {
                    if matches!(event.kind, SessionEventKind::Wrapped { .. }) {
                        events.push(event.kind);
                    }
                }
            }
            assert_eq!(
                control.snapshot().session_recording_position,
                Some((pass.id(), 1850))
            );
            assert_eq!(
                events,
                vec![
                    SessionEventKind::Wrapped {
                        end: 625,
                        landing: 125
                    };
                    3
                ]
            );
            assert_ne!(pcm[2 * 757], 0.);
            if let Some(observer) = observer {
                let stats = observer.stats(true);
                assert!(stats.cache_hits > 0);
                assert_eq!(stats.anticipative_tracks, usize::from(start == 125.0));
            }
            let state = control.snapshot();
            assert!(state.playing && !state.render_faulted && !state.faulted);
            assert_eq!(state.position, 350);
            (pcm, state.session_beat)
        };
        assert_eq!(render(false), render(true));
    }
}

#[test]
fn queued_audio_slot_takes_only_its_track_live_and_stops_on_the_same_frame() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let mut row = manifest["tracks"][0].clone();
    let mut sibling = row.clone();
    sibling["pan"] = json!(-1.0);
    row["pan"] = json!(1.0);
    manifest["session"]["launchQuant"] = json!(0.01);
    row["sessionSlots"] = json!([{"scene":0,"lengthBeats":0.03125,"loop":false,
        "velocityAmount":1.0,"audio":row["audioClips"][0]}]);
    manifest["tracks"] = json!([row, sibling]);
    let doc = source.with_manifest(manifest).unwrap();
    let render = |auto: bool| {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let observer = auto.then(|| {
            renderer
                .enable_device_hybrid(&doc, 0, Default::default())
                .unwrap()
                .unwrap()
        });
        let (mut control, mut audio) = connect(renderer, FIRST);
        control.play();
        let mut pcm = [0.; 2 * 1200];
        let mut events = Vec::new();
        for (start, end) in [(0, 113), (113, 320), (320, 846), (846, 1056), (1056, 1200)] {
            if start == 113 {
                control.queue_slot_with_velocity(FIRST, 0, 0, 0.5).unwrap();
            }
            assert_eq!(
                memory_operations(|| audio.process_interleaved(&mut pcm[2 * start..2 * end], 2)),
                (0, 0)
            );
            if start == 113 {
                assert_eq!(
                    control.poll_session_receipt().unwrap().outcome,
                    SessionOutcome::SlotQueued {
                        track: 0,
                        scene: 0,
                        frame: 240
                    }
                );
            }
            if let Some(observer) = &observer {
                let stats = observer.stats(true);
                assert_eq!(
                    stats.anticipative_tracks,
                    if (240..990).contains(&end) { 1 } else { 2 },
                    "end={end} stats={stats:?}"
                );
                assert!(stats.cache_hits > 0);
            }
            while let Some(event) = control.poll_session_event() {
                if let SessionEventKind::Transition(change) = event.kind {
                    events.push((change.frame, change.started));
                }
            }
        }
        assert_eq!(events, [(240, true), (990, false)]);
        assert_ne!(pcm[257 * 2], 0.0);
        assert_eq!(pcm[513 * 2 + 1], 0.0);
        assert_ne!(pcm[(240 + 513) * 2 + 1], 0.0);
        (pcm, control.snapshot())
    };
    let serial = render(false);
    assert_eq!(serial, render(true));
}

#[test]
#[ignore = "release-mode device callbacks after alternating cold seeks"]
fn cold_callback_timing() {
    let doc = monitored_project(16, 64);
    let mut manifest = doc.manifest().clone();
    for row in &mut manifest["tracks"].as_array_mut().unwrap()[..16] {
        let clips = row["audioClips"].as_array_mut().unwrap();
        for mut clip in clips.clone() {
            clip["startBeat"] = json!(clip["startBeat"].as_f64().unwrap() + 8192.0 / 24000.0);
            clips.push(clip);
        }
    }
    let doc = doc.with_manifest(manifest).unwrap();
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, observer) = device(&doc, true);
    let observer = observer.unwrap();
    let mut timings = [Duration::ZERO; 120];
    let mut serial_times = timings;
    let mut late = 0;
    let mut actual = [0.0; 1024];
    let mut expected = actual;
    for i in 0..128 {
        let frame = 256 + (i % 2) as u64 * 8192;
        reference.seek(frame);
        control.seek(frame);
        let began = Instant::now();
        callback(&mut serial, &mut expected, 0.75);
        let solo = began.elapsed();
        let began = Instant::now();
        callback(&mut audio, &mut actual, 0.75);
        let elapsed = began.elapsed();
        assert_eq!(actual, expected);
        assert!(actual.iter().any(|v| *v != 0.0));
        assert_eq!(control.snapshot(), reference.snapshot());
        assert!(control.snapshot().playing && !control.snapshot().render_faulted);
        if i >= 8 {
            serial_times[i - 8] = solo;
            timings[i - 8] = elapsed;
            late += usize::from(elapsed.as_secs_f64() > 256.0 / f64::from(RATE));
        }
    }
    timings.sort_unstable();
    serial_times.sort_unstable();
    let stats = observer.stats(true);
    assert_eq!(observer.failed_workers(), 0);
    println!(
        "cold_serial_ns={} cold_auto_ns={} cold_p99_ns={} late={} hits={} misses={} callback_worker_pages={}",
        serial_times[60].as_nanos(),
        timings[60].as_nanos(),
        timings[118].as_nanos(),
        late,
        stats.cache_hits,
        stats.cache_misses,
        observer.callback_worker_pages()
    );
}

fn live_keys(level: f32) -> ProjectDocument {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let mut rows = vec![manifest["tracks"][0].clone(); 4];
    for (index, row) in rows.iter_mut().enumerate() {
        row["armed"] = json!(true);
        row["volume"] = json!(level);
        row["cue"] = json!(index == 2);
        row["mainOutput"] = json!(4);
        row["sends"] = json!([0.125]);
        row["sendPre"] = json!([index == 1]);
        row["devices"] = json!([{
            "builtinKind":1, "params":[-39,8,0.1,20,0,0,100,1],
            "sidechainSource":if index < 2 { 6 } else { index - 2 },
            "sidechainTapPre":index == 1
        }]);
    }
    rows.push(json!({"type":3,"volume":0.7}));
    rows.push(json!({"type":2,"returnIndex":0}));
    rows.push(json!({"type":0,"mainOutput":-1,"devices":[{"builtinKind":1}]}));
    manifest["tracks"] = json!(rows);
    source.with_manifest(manifest).unwrap()
}

fn live_renderer(doc: &ProjectDocument, auto: bool) -> (Renderer, Option<HybridObserver>) {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    renderer.set_hardware_monitor_routes(vec![(INPUT, 6)]);
    let observer = if auto {
        renderer
            .enable_device_hybrid(doc, 0, Default::default())
            .unwrap()
    } else {
        None
    };
    (renderer, observer)
}

#[test]
fn recording_armed_keyed_buses_keeps_silent_frames_and_live_input_across_graph_edits() {
    let doc = live_keys(0.3);
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, mut observer) = device(&doc, true);
    let (no_key_control, mut no_key, _) = device(&doc, false);
    let mut previous = None;
    let mut different = false;
    for revision_id in 0..3 {
        let stamp = revision(revision_id);
        if revision_id != 0 {
            let edited = live_keys(if revision_id == 1 { 0.1 } else { 0.3 });
            let (graph, next) = live_renderer(&edited, true);
            control.publish(stamp, graph).unwrap();
            reference
                .publish(stamp, live_renderer(&edited, false).0)
                .unwrap();
            previous = observer.take();
            observer = next;
        }
        let node = NodeId::Track(2);
        let mut capture = control.start_bus_capture(stamp, node, 1024).unwrap();
        let mut expected_capture = reference.start_bus_capture(stamp, node, 1024).unwrap();
        control.seek(0);
        reference.seek(0);
        for frames in [192, 193, 511, 128] {
            let mut expected = vec![0.0; frames * 4];
            let mut actual = expected.clone();
            callback(&mut serial, &mut expected, 0.95);
            assert_eq!(
                memory_operations(|| callback(&mut audio, &mut actual, 0.95)),
                (0, 0)
            );
            assert!(
                actual
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            assert_eq!(control.snapshot(), reference.snapshot());
            if revision_id == 0 {
                let mut unkeyed = vec![0.0; frames * 4];
                callback(&mut no_key, &mut unkeyed, 0.0);
                assert!(no_key_control.snapshot().playing);
                different |= actual != unkeyed;
            }
        }
        assert_eq!(capture.available_frames(), 1024);
        let mut recorded = [[0.0; 2]; 1024];
        let mut expected = recorded;
        assert_eq!(capture.read(&mut recorded), 1024);
        assert_eq!(expected_capture.read(&mut expected), 1024);
        assert_eq!(recorded, expected);
        assert!(recorded[..257].iter().all(|f| *f == [0.0; 2]));
        assert!(recorded[257..].iter().any(|f| *f != [0.0; 2]));
        assert_eq!(control.snapshot().position, 1024);
        if std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() > 2) {
            let current = observer
                .as_ref()
                .expect("an all-live graph can distribute inserts");
            assert_eq!(current.stats(true).anticipative_tracks, 0);
            assert_eq!(current.failed_workers(), 0);
            assert_eq!(current.late_inserts(), 0);
        }
        control.reclaim();
        reference.reclaim();
        if let Some(retired) = previous.take() {
            assert!(!retired.stats(true).active);
        }
    }
    assert!(different);
}

#[test]
fn failed_device_workers_fall_back_until_a_fresh_graph_replaces_them() {
    let doc = live_keys(0.3);
    let (mut control, mut audio, observer) = device(&doc, true);
    let Some(observer) = observer else { return };
    let (mut reference, mut serial, _) = device(&doc, false);
    let fail_once = std::sync::atomic::AtomicBool::new(true);
    let _lease = audio
        .device_workgroup()
        .start(move || {
            assert!(
                !fail_once.swap(false, std::sync::atomic::Ordering::Relaxed),
                "injected device failure"
            );
            None
        })
        .unwrap();
    let mut actual = [0.0; 4 * 512];
    let mut expected = actual;
    callback(&mut audio, &mut actual, 0.9);
    callback(&mut serial, &mut expected, 0.9);
    assert_eq!(actual, expected);
    let end = Instant::now() + Duration::from_secs(5);
    while observer.failed_workers() == 0 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
    for stamp in [FIRST, revision(1)] {
        let mut next = None;
        if stamp != FIRST {
            let (graph, observer) = live_renderer(&doc, true);
            control.publish(stamp, graph).unwrap();
            reference
                .publish(stamp, live_renderer(&doc, false).0)
                .unwrap();
            next = observer;
        }
        control.seek(0);
        reference.seek(0);
        assert_eq!(
            memory_operations(|| callback(&mut audio, &mut actual, 0.9)),
            (0, 0)
        );
        callback(&mut serial, &mut expected, 0.9);
        assert_eq!(actual, expected);
        assert!(actual.iter().any(|v| *v != 0.0));
        assert_eq!(control.snapshot(), reference.snapshot());
        if let Some(next) = next {
            control.reclaim();
            assert_eq!(next.failed_workers(), 0);
            assert!(next.stats(true).active);
        }
    }
    assert!(!observer.stats(true).active);
    assert_eq!(observer.failed_workers(), 1);
}

#[test]
#[ignore = "requires measured sustained load and a release build"]
fn measured_overruns_activate_insert_workers_during_monitored_recording() {
    measure_keyed_recording(false, true, 1);
}

#[test]
#[ignore = "release-mode comparison with normal device blocks"]
fn monitored_recording_without_overruns() {
    measure_keyed_recording(false, false, 1);
    measure_keyed_recording(true, false, 1);
}

#[test]
#[ignore = "release-mode comparison with two filtered detectors per track"]
fn measured_overruns_distribute_filtered_stereo_detectors() {
    measure_keyed_recording(true, true, 1);
}

#[test]
#[ignore = "requires enough insert work to overrun normal release-mode callbacks"]
fn sustained_load_distributes_monitored_insert_chains() {
    measure_keyed_recording(true, false, 3);
}

fn measure_keyed_recording(filtered: bool, pressure: bool, stages: usize) {
    const WIDTH: usize = 192;
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let mut row = manifest["tracks"][0].clone();
    row["armed"] = json!(true);
    row["volume"] = json!(0.5 / WIDTH as f32);
    row["devices"] = json!([{
        "builtinKind":1, "params":[-35,8,0.1,20,0,0,100,1],
        "sidechainSource":WIDTH
    }]);
    if filtered {
        // Unlinked detectors, each with a high-pass and a low-pass filter.
        row["devices"][0]["params"] = json!([
            -35, 8, 0.1, 20, 0, 0, 100, 1, 1, 1, 0, 48, 0, 80, 12000, 0, 0, 0, 0.7, 1, 0
        ]);
    }
    if stages > 1 {
        row["devices"] = json!(vec![row["devices"][0].clone(); stages]);
    }
    let mut rows = vec![row; WIDTH];
    rows[0]["cue"] = json!(true);
    rows.push(json!({"type":0, "mainOutput":-1}));
    manifest["tracks"] = json!(rows);
    let doc = source.with_manifest(manifest).unwrap();
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, observer) = device(&doc, true);
    let observer = observer.unwrap();
    let mut capture = control
        .start_bus_capture(FIRST, NodeId::Track(0), 32768)
        .unwrap();
    let mut reference_capture = reference
        .start_bus_capture(FIRST, NodeId::Track(0), 32768)
        .unwrap();
    // Only the short-buffer scenario uses one-frame warmups. The sustained
    // load must activate workers at the normal device period.
    let mut times = [[Duration::ZERO; 64]; 2];
    let mut actual = [0.0; 1024];
    let mut expected = actual;
    let mut nonzero = 0;
    let mut peak = 0;
    let mut recorded = [[0.0; 2]; 256];
    let mut reference_bus = recorded;
    for i in 0..68 {
        if i % 8 == 4 {
            reference.seek(0);
            control.seek(0);
        }
        let count = if pressure && i < 4 { 1 } else { 256 };
        let input = if i % 16 < 8 { 0.9 } else { 0.3 };
        let mut run = |index: usize, endpoint: &mut AudioEndpoint, pcm: &mut [f32]| {
            let began = Instant::now();
            assert_eq!(
                memory_operations(|| callback(endpoint, &mut pcm[..count * 4], input)),
                (0, 0)
            );
            if i >= 4 {
                times[index][i - 4] = began.elapsed();
            }
        };
        if i % 2 == 0 {
            run(0, &mut serial, &mut expected);
            run(1, &mut audio, &mut actual);
        } else {
            run(1, &mut audio, &mut actual);
            run(0, &mut serial, &mut expected);
        }
        peak = peak.max(observer.insert_helpers());
        assert_eq!(
            control.snapshot(),
            reference.snapshot(),
            "block {i}, late={}",
            observer.late_inserts()
        );
        assert_eq!(capture.read(&mut recorded), count);
        assert_eq!(reference_capture.read(&mut reference_bus), count);
        assert!(
            recorded
                .iter()
                .flatten()
                .zip(reference_bus.iter().flatten())
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
        assert!(
            actual
                .iter()
                .zip(&expected)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "block {i}, late={}",
            observer.late_inserts()
        );
        nonzero += actual.iter().filter(|&&v| v != 0.).count();
    }
    for series in &mut times {
        series.sort_unstable();
    }
    let period = Duration::from_secs_f64(256.0 / f64::from(RATE));
    let missed = times.map(|series| series.into_iter().filter(|&t| t > period).count());
    println!(
        "serial_ns={} auto_ns={} serial_max_ns={} auto_max_ns={} peak_helpers={peak} completed={} late={} failures={} nonzero={nonzero} filtered={filtered} pressure={pressure} stages={stages} serial_misses={} auto_misses={}",
        times[0][32].as_nanos(),
        times[1][32].as_nanos(),
        times[0][63].as_nanos(),
        times[1][63].as_nanos(),
        observer.callback_worker_inserts(),
        observer.late_inserts(),
        observer.failed_workers(),
        missed[0],
        missed[1]
    );
    assert!(nonzero > 0);
    if pressure || stages > 1 {
        assert!(peak > 0 && observer.callback_worker_inserts() > 0);
    }
    assert_eq!(observer.failed_workers(), 0);
    assert_eq!(observer.late_inserts(), 0);
}

#[test]
fn only_the_recorded_source_leaves_lookahead_until_the_bus_is_sealed() {
    let doc = monitored_project(2, 1);
    let (mut reference, mut serial, _) = device(&doc, false);
    let (mut control, mut audio, observer) = device(&doc, true);
    let observer = observer.unwrap();
    let node = NodeId::Track(1);
    let mut capture = control.start_bus_capture(FIRST, node, 512).unwrap();
    let mut reference_capture = reference.start_bus_capture(FIRST, node, 512).unwrap();
    let mut actual = [0.0; 4 * 512];
    let mut expected = actual;
    for tracks in [1, 2] {
        let before = observer.stats(true);
        callback(&mut serial, &mut expected, 0.9);
        assert_eq!(
            memory_operations(|| callback(&mut audio, &mut actual, 0.9)),
            (0, 0)
        );
        assert_eq!(actual, expected);
        assert_eq!(control.snapshot(), reference.snapshot());
        let stats = observer.stats(true);
        assert_eq!(stats.anticipative_tracks, tracks);
        assert!(stats.cache_hits > before.cache_hits);
        if tracks == 1 {
            let mut recorded = [[0.0; 2]; 512];
            let mut reference_bus = recorded;
            assert_eq!(capture.read(&mut recorded), 512);
            assert_eq!(reference_capture.read(&mut reference_bus), 512);
            assert_eq!(recorded, reference_bus);
            assert_ne!(recorded[257][0], 0.0);
            capture.seal();
            reference_capture.seal();
        }
    }
}
