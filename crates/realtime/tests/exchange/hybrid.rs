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
