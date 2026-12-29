// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Chain, Child, FPB, HEAP_OPS, ProjectDocument, RATE, RackKind, RackState, Renderer, Value,
    instrument, json, note, project, tap,
};

fn lane(id: &str, points: &[(f64, f32, f32)]) -> Value {
    let points: Vec<_> = points
        .iter()
        .map(|(frame, value, curve)| json!({"beat":frame / FPB, "value":value, "curve":curve}))
        .collect();
    json!({"target":3, "deviceIndex":-1, "pluginParamId":id, "points":points})
}

fn song(kind: i32, lanes: Value, notes: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "instrument":{"kind":kind}, "automation":lanes,
                "midiClips":[{"startBeat":0, "lengthBeats":2, "notes":notes}]}]
        }))
        .unwrap()
}

fn assert_native(pcm: &[[f32; 2]], probes: &[(usize, f32, f32)]) {
    for &(frame, left, right) in probes {
        for (actual, expected) in pcm[frame].into_iter().zip([left, right]) {
            assert!(
                (actual - expected).abs() < 2e-6,
                "frame {frame}: {actual} vs {expected}"
            );
        }
    }
}

fn ramp(kind: i32) -> ProjectDocument {
    let bend = lane("bend", &[(1024., 0.5, 0.), (1152., 1., 0.)]);
    song(kind, json!([bend]), json!([note(69, 127, 0, 4500)]))
}

// Nota ea4778c2, renderWithAutomation at 48 kHz and 120 BPM.
#[test]
fn aurora_follows_the_ramp_between_grid_lines() {
    let doc = ramp(5);
    let pcm = tap(&doc, 0, 4096, 73);
    assert_native(
        &pcm,
        &[
            (1023, 0.17420009, 0.14480686),
            (1045, 0.018652827, 0.12486825),
            (1087, -0.12380835, -0.17046554),
            (1103, 0.039008252, -0.07933732),
            (1152, -0.026723688, 0.0875708),
            (2906, -0.017774781, -0.026644265),
            (4095, -0.1871651, -0.19250907),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 4096, 256));
}

#[test]
fn operator_bend_still_follows_the_song_grid() {
    let doc = ramp(9);
    let pcm = tap(&doc, 0, 4096, 73);
    assert_native(
        &pcm,
        &[
            (1023, -0.1957811, -0.1957811),
            (1045, -0.200034, -0.200034),
            (1087, 0.15323506, 0.15323506),
            (1103, 0.20164727, 0.20164727),
            (1152, -0.19940557, -0.19940557),
            (2906, 0.1906095, 0.1906095),
            (4095, -0.14830546, -0.14830546),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 4096, 256));
}

fn curved_bend() -> Value {
    lane(
        "bend",
        &[
            (17.25, 0.17, -0.7),
            (883., 0.83, 0.66),
            (901., 0.24, 0.),
            (901., 0.8, 0.25),
            (2638.5, 0.65, -0.24),
            (7079., 0.02, 0.),
        ],
    )
}

fn tempo_ramp(kind: i32) -> ProjectDocument {
    let doc = song(
        kind,
        json!([curved_bend()]),
        json!([note(69, 127, 0, 16000)]),
    );
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6, "points":[
        {"beat":0, "value":120, "curve":-0.5}, {"beat":0.16, "value":165}
    ]}]});
    doc.with_manifest(manifest).unwrap()
}

// Nota ea4778c2, renderWithAutomation with TempoMap::fromLane at 48 kHz.
#[test]
fn aurora_bend_follows_the_mapped_sample_clock() {
    let doc = tempo_ramp(5);
    let pcm = tap(&doc, 0, 8192, 73);
    assert_native(
        &pcm,
        &[
            (874, -0.02823326, 0.09660806),
            (922, -0.021767972, -0.1286853),
            (3548, -0.08363127, -0.04204315),
            (8191, 0.04676618, -0.005026813),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 8192, 256));
}

#[test]
fn operator_bend_follows_the_mapped_grid_clock() {
    let doc = tempo_ramp(9);
    let pcm = tap(&doc, 0, 8192, 73);
    assert_native(
        &pcm,
        &[
            (874, -0.20927937, -0.20927937),
            (922, 0.011578749, 0.011578749),
            (2334, -0.06733702, -0.06733702),
            (8191, -0.16776326, -0.16776326),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 8192, 256));
}

#[test]
fn sample_and_grid_lanes_on_separate_tracks_take_the_same_step() {
    let doc = tempo_ramp(5);
    let mut manifest = doc.manifest().clone();
    let step = 0.15936187531350673; // Nota beatAt(3548 / 48000).
    manifest["tracks"][0]["automation"][0]["points"] = json!([
        {"beat":0, "value":0.125},
        {"beat":step, "value":0.125}, {"beat":step, "value":0.875}
    ]);
    let mut operator = manifest["tracks"][0].clone();
    operator["instrument"]["kind"] = json!(9);
    manifest["tracks"].as_array_mut().unwrap().push(operator);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut tempo = ndms_transport::TempoMap::from_manifest(doc.manifest()).unwrap();
    assert!(tempo.sample_at(step, RATE) > 3548.01);
    // Nota reads every song position from its table (Transport.h 90-91, TempoMap.h 111-130).
    tempo.prepare_playback();
    assert_eq!(tempo.playback_beat_at_sample(3548., f64::from(RATE)), step);
    for (frames, expected) in [(3548, 0.125), (3549, 0.875)] {
        for block in [73, 256] {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            let mut pcm = vec![[0.; 2]; frames];
            HEAP_OPS.set(Some(0));
            for out in pcm.chunks_mut(block) {
                renderer.process(out);
            }
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            assert_eq!(renderer.instrument_automation_value(0, 144), Some(expected));
            assert_eq!(renderer.instrument_automation_value(1, 43), Some(expected));
            assert_eq!(
                renderer.session_beat(),
                tempo.playback_beat_at_sample(frames as f64, f64::from(RATE))
            );
        }
    }
}

#[test]
fn mapped_grid_stays_at_absolute_samples_after_a_fractional_seek() {
    let doc = tempo_ramp(9);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"][0]["points"] = json!([
        {"beat":0, "value":0}, {"beat":0.16, "value":1}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, 48000.5).unwrap();
    // AutomationPieceTime::laneValue at samples 831..897 in Nota ea4778c2.
    for (phase, first) in [(-0.375, 833), (0.375, 832)] {
        for (last, value) in [
            (first - 1, 0.2007456),
            (first, 0.21756431),
            (first + 63, 0.21756431),
            (first + 64, 0.23440164),
        ] {
            let mut pcm = [[0.; 2]; 67];
            HEAP_OPS.set(Some(0));
            renderer.seek_with_phase(831, phase, false);
            renderer.process(&mut pcm[..=last - 831]);
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            assert_eq!(
                renderer.instrument_automation_value(0, 43),
                Some(value),
                "{phase} at {last}"
            );
        }
    }
}

#[test]
fn fractional_seek_and_loop_restore_the_bend_at_the_song_phase() {
    let rate = 48000.5;
    let doc = tempo_ramp(5);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"][0]["points"] = json!([
        {"beat":0, "value":0}, {"beat":0.16, "value":1}
    ]);
    // Nota converts the loop points with its table (Transport.h 90-91, TempoMap.h 111-130).
    let mut tempo = ndms_transport::TempoMap::from_manifest(&manifest).unwrap();
    tempo.prepare_playback();
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(tempo.playback_beat_at_sample(874.375, rate));
    manifest["transport"]["loopEnd"] = json!(tempo.playback_beat_at_sample(3548.51, rate));
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, rate).unwrap();
    for (phase, beat) in [
        (-0.375, 0.036562353630376465),
        (0.375, 0.036593925887145884),
    ] {
        HEAP_OPS.set(Some(0));
        renderer.seek_with_phase(874, phase, false);
        renderer.process(&mut [[0.; 2]; 1]);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert_eq!(
            renderer.instrument_automation_value(0, 144),
            Some((beat / 0.16) as f32)
        );
    }
    renderer.seek(0);
    let mut pcm = [[0.; 2]; 3550];
    for frames in [3550, 2674, 2674] {
        HEAP_OPS.set(Some(0));
        renderer.process(&mut pcm[..frames]);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert_eq!(renderer.position(), 875);
        assert_eq!(
            renderer.instrument_automation_value(0, 144),
            Some((0.036593925887145884 / 0.16) as f32)
        );
    }
}

#[test]
fn curved_bend_keeps_exact_steps_while_gain_cutoff_and_range_use_the_grid() {
    let lanes = json!([
        curved_bend(),
        lane(
            "gain",
            &[
                (100., 0.67, 0.),
                (101., 0.19, 0.),
                (117., 0.67, -0.125),
                (1019., 0.42, 0.8),
                (6000., 0.28, 0.)
            ]
        ),
        lane("cutoff", &[(0., 0.9, -0.6), (4352., 0.67, 0.)]),
        lane(
            "bendrange",
            &[(0., 0.1, 0.), (1800., 0.4, 0.), (4311., 0.1, 0.)]
        )
    ]);
    let doc = song(5, lanes, json!([note(69, 127, 0, 6231)]));
    let pcm = tap(&doc, 0, 8192, 73);
    assert_native(
        &pcm,
        &[
            (100, -0.1203647, -0.0910046),
            (101, -0.03297721, -0.0270213),
            (883, -0.04062006, 0.04152765),
            (901, -0.09946456, -0.0510981),
            (1044, 0.0909423, 0.04794231),
            (1811, 0.04805743, 0.01629458),
            (4049, -0.05660293, -0.03379227),
            (6333, 0.02252293, -0.01103585),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 8192, 256));
}

#[test]
fn a_bend_across_silence_reaches_the_first_note_in_a_partial_block() {
    let bend = lane("bend", &[(12000., 0.25, 0.23), (24100., 0.92, 0.)]);
    let doc = song(5, json!([bend]), json!([note(69, 127, 22461, 26711)]));
    let pcm = tap(&doc, 0, 28672, 256);
    assert!(pcm[..22461].iter().flatten().all(|&x| x == 0.));
    assert_native(
        &pcm,
        &[
            (22505, 0.09514289, 0.1174695),
            (22912, 0.04955931, 0.1350287),
            (23671, 0.05758468, -0.05260324),
            (25111, -0.06105499, -0.05414241),
            (26730, -0.1430876, -0.06303354),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 28672, 73));
}

#[test]
fn seeking_back_into_a_curve_resumes_at_the_destination_sample() {
    let doc = song(
        5,
        json!([curved_bend()]),
        json!([note(69, 127, 1053, 4137)]),
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut main = [[0.; 2]; 4096];
    let mut pcm = main;
    renderer.process(&mut main);
    HEAP_OPS.set(Some(0));
    renderer.seek(1053);
    renderer.process_track_tap(&mut main, 0, &mut pcm).unwrap();
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert_native(
        &pcm,
        &[
            (12, 0.01793684, -0.02818122),
            (77, -0.1593697, 0.00674371),
            (726, -0.07635753, -0.1502103),
            (1927, 0.2028894, 0.2103333),
            (2906, 0.04982128, 0.0494233),
            (3172, -0.08058251, -0.06573561),
        ],
    );
}

fn compare_parallel(doc: &ProjectDocument) {
    let mut live = Renderer::prepare(doc, RATE).unwrap();
    let mut offline = Renderer::prepare(doc, RATE).unwrap();
    let mut workers = ndms_engine::RenderWorkers::new(4).unwrap();
    let mut a = [[0.; 2]; 4096];
    let mut b = a;
    HEAP_OPS.set(Some(0));
    for out in a.chunks_mut(73) {
        live.process(out);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    for out in b.chunks_mut(256) {
        workers
            .process_offline_observed(&mut offline, out, None, |_, _, _| {}, |_| {})
            .unwrap();
    }
    assert!(a.iter().flatten().any(|x| x.abs() > 0.001));
    assert_eq!(a, b);
}

#[test]
fn parallel_voices_and_rack_children_keep_independent_bend_values() {
    let notes: Vec<_> = (0..12).map(|v| note(69 - v, 127, 0, 3592)).collect();
    compare_parallel(&song(5, json!([curved_bend()]), json!(notes)));

    let mut rack = RackState::empty(RackKind::Instrument);
    let mut lanes = vec![];
    let notes = json!([note(69, 127, 0, 3592)]);
    let mut expected = vec![[0.; 2]; 4096];
    for (kind, mut bend) in [
        (5, curved_bend()),
        (9, curved_bend()),
        (5, lane("bend", &[(0., 0.7, 0.), (4000., 0.1, -0.3)])),
    ] {
        let direct = song(kind, json!([bend]), notes.clone());
        for (frame, signal) in expected.iter_mut().zip(tap(&direct, 0, 4096, 73)) {
            frame[0] += signal[0];
            frame[1] += signal[1];
        }
        bend["chain"] = json!(rack.chains.len());
        bend["slot"] = json!(-1);
        lanes.push(bend);
        rack.chains.push(Chain {
            instrument: Child {
                kind,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut track = instrument(3, "rack.bin", notes);
    track["automation"] = json!(lanes);
    let dir = tempfile::tempdir().unwrap();
    let doc = project(
        dir.path(),
        json!([track]),
        &[("rack.bin", &rack.encode().unwrap())],
    );
    assert_eq!(expected, tap(&doc, 0, 4096, 256));
    compare_parallel(&doc);
}

#[test]
fn bend_readback_follows_the_last_sample_until_suppression_or_cv_takes_over() {
    let doc = ramp(5);
    let mut manifest = doc.manifest().clone();
    let mut delayed = manifest.clone();
    delayed["tracks"][0]["midiClips"][0]["notes"][0] = note(69, 127, 2100, 4500);
    let mut pcm = [[0.; 2]; 1092];
    for (project, silent) in [(&doc, false), (&doc.with_manifest(delayed).unwrap(), true)] {
        let mut rendered = Renderer::prepare(project, RATE).unwrap();
        rendered.process(&mut pcm);
        assert_eq!(pcm.iter().flatten().all(|&x| x == 0.), silent);
        assert_eq!(
            rendered.instrument_automation_value(0, 144),
            Some(0.5 + 67. / 256.)
        );
    }

    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(true);
    let suppressed = doc.with_manifest(manifest.clone()).unwrap();
    let dry = song(5, json!([]), json!([note(69, 127, 0, 4500)]));
    assert_eq!(tap(&suppressed, 0, 4096, 73), tap(&dry, 0, 4096, 73));

    let track = &mut manifest["tracks"][0];
    track["modulators"] = json!([{"id":0,"kind":4,"depth":0.2}]);
    track["cvLinks"] = json!([{"source":0,"targetKind":1,"device":-1,"param":144}]);
    let cv = tap(&doc.with_manifest(manifest.clone()).unwrap(), 0, 4096, 73);
    assert_ne!(cv, tap(&dry, 0, 4096, 73));
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(false);
    let both = doc.with_manifest(manifest).unwrap();
    assert_eq!(cv, tap(&both, 0, 4096, 73));
    let mut rendered = Renderer::prepare(&both, RATE).unwrap();
    rendered.process(&mut pcm);
    assert_eq!(rendered.instrument_automation_value(0, 144), None);
}

#[test]
fn removing_the_bend_lane_on_a_held_voice_restores_the_patch() {
    let mut playing = Renderer::prepare(&ramp(5), RATE).unwrap();
    let notes = json!([note(69, 127, 0, 4500)]);
    let mut restored = Renderer::prepare(&song(5, json!([]), notes.clone()), RATE).unwrap();
    let step = lane(
        "bend",
        &[(1024., 0.5, 0.), (1092., 0.765625, 0.), (1092., 0.5, 0.)],
    );
    let mut reference = Renderer::prepare(&song(5, json!([step]), notes), RATE).unwrap();
    let mut expected = [[0.; 2]; 4096];
    reference.process(&mut expected);
    let mut actual = [[0.; 2]; 4096];
    HEAP_OPS.set(Some(0));
    playing.process(&mut actual[..1092]);
    assert!(restored.continue_routing_from(&mut playing));
    restored.continue_session_wires(&mut playing, true);
    restored.process(&mut actual[1092..]);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert_eq!(actual, expected);
}
