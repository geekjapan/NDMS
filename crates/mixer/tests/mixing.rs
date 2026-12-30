// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_media::Audio;
use ndms_mixer::{
    EffectId, Frame, InstrumentKey, MixTarget, Mixer, MixerError, NodeId, Parameter,
    ParameterBlock, Point, Processors, RackKeyBlock, Sidechain, Wave,
};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

fn document(tracks: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":tracks}))
        .unwrap()
}

fn mixer(tracks: Value) -> Mixer {
    Mixer::prepare(
        &document(tracks),
        &TempoMap::constant(120.0).unwrap(),
        48_000,
        7,
        |_| 0,
    )
    .unwrap()
}

fn process(mixer: &mut Mixer, samples: &[Frame]) -> (Frame, Frame) {
    let mut main = [[0.0; 2]];
    let mut cue = [[0.0; 2]];
    mixer.process(
        0,
        &mut main,
        Some(&mut cue),
        |track, _, frames| frames.fill(samples[track]),
        |_, _, _, _| {},
    );
    (main[0], cue[0])
}

fn close(actual: Frame, expected: Frame) {
    for (value, expected) in actual.into_iter().zip(expected) {
        assert!(
            (value - expected).abs() < 1e-7,
            "{actual:?} differs from {expected}"
        );
    }
}

#[test]
fn pinned_nota_reference_is_bit_exact_at_each_block_size() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference");
    let doc = ProjectDocument::open(&path.join("source.nota")).unwrap();
    let wave = Audio::read(&path.join("impulse.wav")).unwrap();
    let reference = std::fs::read(path.join("offline128.f32le")).unwrap();
    let tempo = TempoMap::from_manifest(doc.manifest()).unwrap();
    for block in [64, 128, 512] {
        let mut mixer = Mixer::prepare(&doc, &tempo, 48_000, block, |_| 0).unwrap();
        let mut pcm = vec![[0.0; 2]; 8192];
        mixer.process(
            0,
            &mut pcm,
            None,
            |_, start, frames| {
                for (index, frame) in frames.iter_mut().enumerate() {
                    *frame = wave
                        .frames
                        .get(start as usize + index)
                        .copied()
                        .unwrap_or_default();
                }
            },
            |_, _, _, _| {},
        );
        let pcm: Vec<_> = pcm
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect();
        assert!(pcm == reference, "PCM differs for block size {block}");
    }
}

#[test]
fn group_and_return_contribute_once_and_group_pan_is_unity_at_center() {
    let mut mixer = mixer(json!([
        {"groupId": 2, "sends": [0.5]},
        {"type": 2, "returnIndex":0, "mainOutput":3},
        {"type": 3, "volume":0.5, "groupId":3},
        {"type": 3, "pan":0.5},
    ]));
    let (main, cue) = process(&mut mixer, &[[0.5, 0.5]]);
    let mono = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    let sum = mono * 0.5 + mono * 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    close(main, [sum * 0.5, sum]);
    assert_eq!(cue, [0.0; 2]);
}

#[test]
fn backward_routes_preserve_track_taps_main_and_cue() {
    let doc = document(json!([
        {"type": 3},
        {"groupId": 0, "pan": -1.0, "sends": [0.5], "cue": true},
        {"type": 2, "returnIndex": 0, "mainOutput": 0, "pan": -1.0},
    ]));
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut mixer = Mixer::prepare_inserts(&doc, &tempo, 48_000, 7, |_| 0).unwrap();
    let mut main = [[0.0; 2]];
    let mut cue = [[0.0; 2]];
    let mut taps = Vec::new();
    mixer.process_inserts_tapped(
        0,
        &mut main,
        Some(&mut cue),
        |track, _, frames| {
            assert_eq!(track, 1);
            frames.fill([0.25, 0.125]);
        },
        |_, _, _, _, _| unreachable!(),
        |id, _, frames| taps.push((id, frames[0])),
    );

    assert_eq!(mixer.group_descendants(0), &[1]);
    assert_eq!(
        taps,
        [
            (NodeId::Track(1), [0.25, 0.125]),
            (NodeId::Track(2), [0.125, 0.0]),
            (NodeId::Track(0), [0.375, 0.0]),
            (NodeId::Master, [0.375, 0.0]),
        ]
    );
    assert_eq!(main, [[0.375, 0.0]]);
    assert_eq!(cue, [[0.25, 0.125]]);
}

#[test]
fn explicit_main_none_and_master_bypass_group() {
    let mut mixer = mixer(json!([
        {"groupId": 2, "mainOutput": -1, "cue": true},
        {"groupId": 2, "mainOutput": -2},
        {"type": 3, "volume": 0.0},
    ]));
    let (main, cue) = process(&mut mixer, &[[0.25; 2], [0.5; 2]]);
    close(main, [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert_eq!(cue, [0.25; 2]);
}

#[test]
fn cue_only_remains_independent_of_mute_solo_and_master() {
    let doc = document(json!([
        {"cue":true, "mute":true, "volume":0.0},
        {"solo":true, "volume":0.0},
    ]));
    let doc = doc
        .with_manifest({
            let mut manifest = doc.manifest().clone();
            manifest["mixer"] = json!({"cueVolume":0.5});
            manifest["transport"]["masterVolume"] = json!(0.0);
            manifest
        })
        .unwrap();
    let mut mixer =
        Mixer::prepare(&doc, &TempoMap::constant(120.0).unwrap(), 48_000, 16, |_| 0).unwrap();
    let (main, cue) = process(&mut mixer, &[[0.5; 2], [0.5; 2]]);
    assert_eq!(main, [0.0; 2]);
    assert_eq!(cue, [0.25; 2]);
}

#[test]
fn muted_cued_group_keeps_child_feed_but_does_not_send_it_outside() {
    let mut mixer = mixer(json!([
        {"groupId":1, "sends":[1.0]},
        {"type":3, "cue":true, "mute":true},
        {"type":2, "returnIndex":0},
    ]));
    let (main, cue) = process(&mut mixer, &[[0.5; 2]]);
    assert_eq!(main, [0.0; 2]);
    close(cue, [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2]);
}

#[test]
fn return_solo_only_opens_senders_on_the_main_graph() {
    let tracks = json!([
        {"pan":-1,"sends":[0.5],"cue":true},
        {"pan":-1,"sends":[0.5],"groupId":3},
        {"pan":-1},
        {"type":3,"groupId":5,"sends":[0.0]},
        {"type":2,"returnIndex":0,"pan":-1,"solo":true},
        {"type":3},
        {"type":2,"returnIndex":1,"pan":-1},
    ]);
    let samples = [[0.25, 0.0], [0.125, 0.0], [0.5, 0.0]];
    let check = |index: usize, field: &str, value: Value, expected: f32| {
        let mut variant = tracks.clone();
        variant[index][field] = value;
        let (main, cue) = process(&mut mixer(variant), &samples);
        assert_eq!(cue, samples[0]);
        assert_eq!(main, [expected, 0.0], "track {index} {field}");
    };
    check(0, "mainOutput", Value::Null, 0.0);
    check(1, "solo", json!(true), 0.1875);
    check(5, "solo", json!(true), 0.1875);
    check(0, "mainOutput", json!(-2), 0.5625);
    check(2, "mainOutput", json!(-1), 0.5625);
    check(3, "sends", json!([0.5]), 0.625);
    check(6, "sends", json!([0.5]), 0.5625);
}

#[test]
fn solo_gates_leaf_audio_but_keeps_unmuted_bus_processors_in_the_mix() {
    for output in [Value::Null, json!(-2)] {
        for (mute_group, mute_return, expected) in [
            (false, false, 0.375),
            (true, false, 0.25),
            (false, true, 0.125),
            (true, true, 0.0),
        ] {
            let mut mixer = mixer(json!([
                {"solo":true,"mainOutput":output},
                {"pan":-1},
                {"type":3,"mute":mute_group,"devices":[{"sidechainSource":1}]},
                {"type":2,"returnIndex":0,"pan":-1,"volume":2,"mute":mute_return,
                 "devices":[{"sidechainSource":1}]},
            ]));
            let mut main = [[0.0; 2]];
            mixer.process(
                0,
                &mut main,
                None,
                |track, _, frames| {
                    if track == 1 {
                        frames.fill([0.125, 0.0]);
                    }
                },
                |node, _, frames, key| {
                    if matches!(node, NodeId::Track(2 | 3)) {
                        frames.copy_from_slice(key);
                    }
                },
            );
            assert_eq!(main[0], [expected, 0.0]);
        }
    }
}

#[test]
fn explicit_solo_survives_routed_bus_without_its_own_source() {
    let mut mixer = mixer(json!([
        {"mainOutput":1,"solo":true,"mute":true},
        {},
        {},
    ]));
    let (main, _) = process(&mut mixer, &[[0.25; 2], [0.5; 2], [1.0; 2]]);
    close(main, [0.125; 2]);
}

#[test]
fn only_prefader_send_survives_a_zero_fader() {
    let mut mixer = mixer(json!([
        {"volume":0.0, "sends":[1.0, 1.0], "sendPre":[true, false]},
        {"type":2, "returnIndex":0, "pan":-1.0},
        {"type":2, "returnIndex":1, "pan":1.0},
    ]));
    let (main, _) = process(&mut mixer, &[[0.5; 2]]);
    assert_eq!(main, [0.5, 0.0]);
}

#[test]
fn compensation_is_sample_exact_across_partitions_and_reset() {
    let doc = document(json!([{}, {}, {"cue":true, "mainOutput":-1}]));
    let tempo = TempoMap::constant(120.0).unwrap();
    for block in [1, 17, 128] {
        let mut mixer = Mixer::prepare(&doc, &tempo, 48_000, block, |id| {
            usize::from(id == NodeId::Track(0)) * 128
        })
        .unwrap();
        assert_eq!(mixer.main_latency(), 128);
        assert_eq!(mixer.cue_latency(), 0);
        let mut left = [0.0; 128];
        let mut cursor = 0;
        let mut main = [[0.0; 2]; 140];
        let mut cue = [[0.0; 2]; 140];
        mixer.process(
            0,
            &mut main,
            Some(&mut cue),
            |track, start, frames| {
                if start == 0 {
                    frames[0] = match track {
                        0 => [0.5, 0.0],
                        1 => [0.0, 0.5],
                        _ => [0.25; 2],
                    };
                }
            },
            |node, _, frames, _| {
                if node == NodeId::Track(0) {
                    for frame in frames {
                        std::mem::swap(&mut frame[0], &mut left[cursor]);
                        cursor = (cursor + 1) % left.len();
                    }
                }
            },
        );
        assert_eq!(cue[0], [0.25; 2]);
        assert!(cue[1..].iter().all(|frame| *frame == [0.0; 2]));
        close(main[128], [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2]);
        main[128] = [0.0; 2];
        assert!(main.iter().all(|frame| *frame == [0.0; 2]));

        mixer.process(
            0,
            &mut main[..1],
            None,
            |track, _, frames| {
                if track == 1 {
                    frames[0] = [0.0, 0.5];
                }
            },
            |_, _, _, _| {},
        );
        mixer.reset();
        mixer.process(500, &mut main, None, |_, _, _| {}, |_, _, _, _| {});
        assert!(main.iter().all(|frame| *frame == [0.0; 2]));
    }
}

#[test]
fn ordinary_compensation_reaches_cue_and_pre_fader_send_before_the_return() {
    for explicit in [false, true] {
        let mut tracks = json!([
            {"volume":0, "cue":true, "sends":[0.5], "sendPre":[true]},
            {"mute":true},
            {"type":2, "returnIndex":0, "pan":-1}
        ]);
        if explicit {
            tracks[0]["mainOutput"] = json!(-2);
        }
        for block in [1, 7, 64] {
            let mut mixer = Mixer::prepare(
                &document(tracks.clone()),
                &TempoMap::constant(120.0).unwrap(),
                48_000,
                block,
                |id| usize::from(id == NodeId::Track(1)) * 16,
            )
            .unwrap();
            let cue_at = if explicit { 0 } else { 16 };
            let wet_at = cue_at + 16;
            assert_eq!(mixer.main_latency(), 16);
            assert_eq!(mixer.output_latency(), wet_at);
            assert_eq!(mixer.cue_latency(), cue_at);
            let mut main = [[0.0; 2]; 48];
            let mut cue = [[0.0; 2]; 48];
            let pulse = |track, start, frames: &mut [Frame]| {
                if track == 0 && start == 0 {
                    frames[0] = [0.5, 0.0];
                }
            };
            mixer.process(0, &mut main, Some(&mut cue), pulse, |_, _, _, _| {});
            let mut expected = [[0.0; 2]; 48];
            expected[wet_at] = [0.25, 0.0];
            assert_eq!(main, expected);
            expected[wet_at] = [0.0; 2];
            expected[cue_at] = [0.5, 0.0];
            assert_eq!(cue, expected);

            mixer.process(0, &mut main[..1], None, pulse, |_, _, _, _| {});
            mixer.reset();
            mixer.process(
                500,
                &mut main,
                Some(&mut cue),
                |_, _, _| {},
                |_, _, _, _| {},
            );
            assert_eq!(main, [[0.0; 2]; 48]);
            assert_eq!(cue, [[0.0; 2]; 48]);
        }
    }
}

#[test]
fn muted_and_solo_excluded_paths_still_set_the_main_arrival() {
    for tracks in [json!([{"mute":true}, {}]), json!([{}, {"solo":true}])] {
        for latency in [4, 0] {
            let mut mixer = Mixer::prepare(
                &document(tracks.clone()),
                &TempoMap::constant(120.0).unwrap(),
                48_000,
                8,
                |id| {
                    if id == NodeId::Track(0) { latency } else { 0 }
                },
            )
            .unwrap();
            assert_eq!(mixer.main_latency(), latency);
            let mut main = [[0.0; 2]; 8];
            mixer.process(
                0,
                &mut main,
                None,
                |track, _, frames| frames[0] = if track == 0 { [0.8; 2] } else { [0.5; 2] },
                |_, _, _, _| {},
            );
            let mut expected = [[0.0; 2]; 8];
            expected[latency] = [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2];
            assert_eq!(main, expected);
        }
    }
}

#[test]
fn insert_keys_remain_distinct_and_compensated_at_each_insert() {
    let doc = document(json!([
        {"mainOutput":-1, "volume":0.0},
        {"mainOutput":-1,"devices":[{}]},
        {"devices":[
            {"sidechainSource":0, "sidechainTapPre":true, "sidechainGain":-3.0, "sidechainMix":0.5},
            {"sidechainSource":1},
        ]},
    ]));
    let mut mixer =
        Mixer::prepare_inserts(&doc, &TempoMap::constant(120.0).unwrap(), 48_000, 3, |id| {
            if id.node == NodeId::Track(1) { 2 } else { 0 }
        })
        .unwrap();
    assert_eq!(mixer.main_latency(), 2);
    let mut dry_delay = [[0.0; 2]; 2];
    let mut cursor = 0;
    let mut main = [[0.0; 2]; 6];
    let mut observed = [[None; 6]; 2];
    mixer.process_inserts(
        0,
        &mut main,
        None,
        |_, start, frames| {
            if start == 0 {
                frames[0] = [0.5; 2];
            }
        },
        |effect, start, frames, key, _| {
            if effect.node == NodeId::Track(1) {
                for sample in frames {
                    std::mem::swap(sample, &mut dry_delay[cursor]);
                    cursor = (cursor + 1) % dry_delay.len();
                }
            } else {
                let slot = effect.slot.unwrap();
                for (offset, (&signal, &detector)) in frames.iter().zip(key.frames).enumerate() {
                    observed[slot][start as usize + offset] = Some((signal, detector));
                }
                if slot == 0 {
                    assert_eq!((key.gain_db, key.mix), (-3.0, 0.5));
                }
            }
        },
    );
    assert_eq!(observed[0][0], Some(([0.5; 2], [0.5; 2])));
    let mono = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert_eq!(observed[1][2], Some(([0.5; 2], [mono; 2])));
    assert_eq!(observed[1][0], Some(([0.0; 2], [0.0; 2])));
    assert_eq!(main[2], [mono; 2]);
}

#[test]
fn cycle_rejection_leaves_prior_graph_usable() {
    let prior = document(json!([{"mainOutput":1}, {}]));
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut current = Mixer::prepare(&prior, &tempo, 48_000, 7, |_| 0).unwrap();
    let before = process(&mut current, &[[0.25; 2], [0.0; 2]]);
    for bad in [
        json!([{"mainOutput":1}, {"mainOutput":0}]),
        json!([{"type":3, "groupId":1}, {"type":3, "groupId":0}]),
        json!([{"sends":[1.0]}, {"type":2, "returnIndex":0, "mainOutput":0}]),
    ] {
        let replacement = Mixer::prepare(&document(bad), &tempo, 48_000, 7, |_| 0);
        assert!(matches!(replacement, Err(MixerError::Cycle)));
    }
    assert_eq!(process(&mut current, &[[0.25; 2], [0.0; 2]]), before);
}

#[test]
fn recorded_automation_resumes_at_current_frame_and_is_partition_independent() {
    let doc = document(json!([{"automation":[
        {"target":0, "points":[{"beat":0.0,"value":0.0,"curve":0.5}, {"beat":1.0,"value":1.0}]}
    ]}]));
    let tempo = TempoMap::constant(120.0).unwrap();
    let target = MixTarget::Volume(NodeId::Track(0));
    let render = |mixer: &mut Mixer, position, output: &mut [Frame]| {
        mixer.process(
            position,
            output,
            None,
            |_, _, frames| frames.fill([0.5; 2]),
            |_, _, _, _| {},
        );
    };
    let mut baseline = Mixer::prepare(&doc, &tempo, 48_000, 1024, |_| 0).unwrap();
    let mut expected = [[0.0; 2]; 64];
    render(&mut baseline, 12_000, &mut expected);
    let mut mixer = Mixer::prepare(&doc, &tempo, 48_000, 7, |_| 0).unwrap();
    mixer.set_override(target, 0.0).unwrap();
    let mut output = [[0.0; 2]; 64];
    render(&mut mixer, 11_936, &mut output);
    assert_eq!(output, [[0.0; 2]; 64]);
    mixer.resume_automation(target).unwrap();
    render(&mut mixer, 12_000, &mut output);
    assert_eq!(output, expected);
    let shaped = ((-2.0f64).exp_m1() / (-4.0f64).exp_m1()) as f32;
    close(
        output[0],
        [shaped * 0.5 * std::f32::consts::FRAC_1_SQRT_2; 2],
    );

    mixer.set_override(target, 0.25).unwrap();
    mixer
        .record_point(
            target,
            Point {
                beat: 0.5,
                value: 0.25,
                curve: 0.0,
            },
        )
        .unwrap();
    mixer.resume_automation(target).unwrap();
    render(&mut mixer, 12_000, &mut output[..1]);
    close(output[0], [0.125 * std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert_eq!(mixer.automation(target).unwrap().points().len(), 3);
}

#[test]
fn plugin_automation_keeps_the_parameter_identifier() {
    for slot in [0, 1] {
        let doc = document(json!([{"devices": [{}, {}], "automation": [
            {"target":3, "deviceIndex":slot, "paramIndex":19, "pluginParamId":"vst3:823",
             "points":[{"beat":0.0,"value":0.25},{"beat":1.0,"value":0.75}]}
        ]}]));
        let mut mixer =
            Mixer::prepare_inserts(&doc, &TempoMap::constant(120.0).unwrap(), 48_000, 8, |_| 0)
                .unwrap();
        let mut seen = 0;
        mixer.process_inserts(
            12_000,
            &mut [[0.0; 2]],
            None,
            |_, _, _| {},
            |id, _, _, _, automation| {
                for (target, value) in automation.values(0) {
                    assert_eq!(id.slot, Some(slot));
                    assert_eq!(target, Parameter::Plugin("vst3:823"));
                    assert_eq!(value, 0.5);
                    seen += 1;
                }
            },
        );
        assert_eq!(seen, 1);
    }
}

#[test]
fn same_beat_points_preserve_the_instantaneous_jump() {
    let mut mixer = mixer(json!([{"automation":[{"target":0,"points":[
        {"beat":-1.0,"value":0.0},
        {"beat":0.125,"value":0.0},
        {"beat":0.125,"value":1.0},
        {"beat":1.0,"value":1.0}
    ]}]}]));
    let mut output = [[0.0; 2]; 3];
    mixer.process(
        2999,
        &mut output,
        None,
        |_, _, frames| frames.fill([0.5; 2]),
        |_, _, _, _| {},
    );
    assert_eq!(output[0], [0.0; 2]);
    assert_eq!(output[1], [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert_eq!(output[1], output[2]);
}

#[test]
fn tapped_block_receives_each_nodes_post_insert_signal_before_its_fader() {
    let doc = document(json!([
        {"volume":0.5, "devices":[{}]},
        {"volume":0.0},
    ]));
    let mut mixer =
        Mixer::prepare_inserts(&doc, &TempoMap::constant(120.0).unwrap(), 48_000, 2, |_| 0)
            .unwrap();
    let mut taps = [None; 3];
    let mut main = [[0.0; 2]; 2];
    mixer.process_inserts_tapped(
        10,
        &mut main,
        None,
        |_, _, output| output.fill([0.25; 2]),
        |effect, _, output, sidechain, _| {
            assert_eq!(effect.node, NodeId::Track(0));
            assert!(!sidechain.connected);
            output.fill([0.5; 2]);
        },
        |node, position, output| {
            assert_eq!(position, 10);
            assert_eq!(output.len(), 2);
            let i = match node {
                NodeId::Track(index) => index,
                NodeId::Master => 2,
            };
            assert_eq!(taps[i].replace(output[0]), None);
        },
    );
    assert_eq!(taps[0], Some([0.5; 2]));
    assert_eq!(taps[1], Some([0.25; 2]));
    assert_eq!(taps[2], Some([0.25 * std::f32::consts::FRAC_1_SQRT_2; 2]));
    assert_eq!(taps[2], Some(main[0]));
}

#[test]
fn inserts_receive_unclipped_unity_input_and_master_limits_the_result() {
    let smallest = f32::from_bits(1);
    let input = [
        [-0.0, 0.0],
        [smallest, -smallest],
        [f32::NAN, f32::INFINITY],
        [2.0, -3.0],
    ];
    let doc = document(json!([{"devices":[{"builtinKind":4}]}]));
    let mut mixer =
        Mixer::prepare_inserts(&doc, &TempoMap::constant(120.0).unwrap(), 48_000, 3, |_| 0)
            .unwrap();
    let mut observed = 0;
    let mut main = [[f32::NAN; 2]; 4];
    mixer.process_inserts(
        0,
        &mut main,
        None,
        |_, start, frames| {
            let start = start as usize;
            frames.copy_from_slice(&input[start..start + frames.len()]);
        },
        |id, start, frames, _, _| {
            assert_eq!(id.node, NodeId::Track(0));
            assert_eq!(id.slot, Some(0));
            for (frame, expected) in frames.iter().zip(&input[start as usize..]) {
                for (&sample, &expected) in frame.iter().zip(expected) {
                    if expected.is_nan() {
                        assert!(sample.is_nan());
                    } else {
                        assert_eq!(sample.to_bits(), (0.0 + expected).to_bits());
                    }
                }
                observed += 1;
            }
        },
    );
    assert_eq!(observed, input.len());
    assert_eq!(main[0].map(f32::to_bits), [0; 2]);
    assert_eq!(main[1], [smallest, -smallest]);
    assert_eq!(main[2], [0.0, 0.0]);
    assert_eq!(main[3], [1.0, -1.0]);
}

#[test]
fn static_stereo_pan_keeps_master_clipping_and_nonfinite_handling() {
    let doc = document(json!([{"pan":-1.0}]));
    let mut manifest = doc.manifest().clone();
    manifest["mixer"] = json!({"panLaw":"stereo"});
    manifest["master"] = json!({"pan":1.0});
    manifest["transport"]["masterVolume"] = json!(2.0);
    let doc = doc.with_manifest(manifest).unwrap();
    let tempo = TempoMap::from_manifest(doc.manifest()).unwrap();
    let mut mixer = Mixer::prepare_inserts(&doc, &tempo, 48_000, 3, |_| 0).unwrap();
    let input = [[0.25, 0.75], [2.0, 2.0], [f32::INFINITY, 0.0]];
    let mut output = [[0.0; 2]; 3];
    mixer.process_inserts(
        0,
        &mut output,
        None,
        |_, _, frames| frames.copy_from_slice(&input),
        |_, _, _, _, _| {},
    );
    close(output[0], [0.0, std::f32::consts::FRAC_1_SQRT_2]);
    close(output[1], [0.0, 1.0]);
    assert_eq!(output[1][1], 1.0);
    assert_eq!(output[2], [0.0, 0.0]);
}

#[test]
fn source_latency_compensates_incoming_audio_without_delaying_the_source_twice() {
    let doc = document(json!([{"mainOutput":1,"pan":-1}, {}]));
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut mixer = Mixer::prepare_inserts_with_source_latency(
        &doc,
        &tempo,
        48_000,
        7,
        |track| if track == 1 { 16 } else { 0 },
        |_| 0,
    )
    .unwrap();
    assert_eq!(mixer.main_latency(), 16);
    let mut main = [[0.0; 2]; 32];
    mixer.process_inserts(
        0,
        &mut main,
        None,
        |track, start, frames| {
            let onset: u64 = if track == 0 { 0 } else { 16 };
            if let Some(offset) = onset.checked_sub(start)
                && let Some(frame) = frames.get_mut(offset as usize)
            {
                frame[track] = 0.5;
            }
        },
        |_, _, _, _, _| {},
    );
    close(main[16], [0.5 * std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert!(
        main.iter()
            .enumerate()
            .all(|(index, frame)| index == 16 || *frame == [0.0; 2])
    );
}

#[test]
fn pan_law_checkpoint_ramps_tracks_for_ten_ms_and_master_for_one_block() {
    use ndms_mixer::PanLaw;

    fn render(mixer: &mut Mixer, output: &mut [Frame]) {
        mixer.process_inserts(
            0,
            output,
            None,
            |_, _, frames| frames.fill([0.0, 0.5]),
            |_, _, _, _, _| {},
        );
    }

    let tempo = TempoMap::constant(120.0).unwrap();
    let doc = document(json!([{"pan":-1}]));
    let mut track = Mixer::prepare_inserts(&doc, &tempo, 48_000, 73, |_| 0).unwrap();
    track.set_pan_law(PanLaw::Stereo, true);
    let mut first = [[0.0; 2]; 240];
    render(&mut track, &mut first);
    close(first[0], [0.0; 2]);
    close(first[239], [0.25 * 239.0 / 480.0, 0.0]);
    track.set_pan_law(PanLaw::Balance, true);
    let mut reversed = [[0.0; 2]; 241];
    render(&mut track, &mut reversed);
    close(reversed[0], [0.125, 0.0]);
    close(reversed[240], [0.0; 2]);
    track.set_pan_law(PanLaw::Stereo, false);
    render(&mut track, &mut first);
    close(first[0], [0.25, 0.0]);

    let mut manifest = document(json!([{}])).manifest().clone();
    manifest["master"]["pan"] = json!(-1);
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut master = Mixer::prepare_inserts(&doc, &tempo, 48_000, 73, |_| 0).unwrap();
    master.set_pan_law(PanLaw::Stereo, true);
    render(&mut master, &mut first);
    close(first[0], [0.25 / 240.0, 0.0]);
    close(first[239], [0.25, 0.0]);
    master.set_pan_law(PanLaw::Balance, true);
    master.reset();
    render(&mut master, &mut first);
    close(first[0], [0.0; 2]);
}

#[test]
fn track_capture_opens_only_unmuted_upstream_main_and_send_paths() {
    let tracks = json!([
        {"mainOutput": 2, "pan": -1, "sends": [0.5]},
        {"mainOutput": 2, "pan": -1, "mute": true},
        {"pan": -1},
        {"type": 2, "returnIndex": 0, "mainOutput": 2, "pan": -1},
        {"solo": true, "pan": -1},
    ]);
    let mut mixer = Mixer::prepare_inserts(
        &document(tracks),
        &TempoMap::constant(120.0).unwrap(),
        48_000,
        7,
        |_| 0,
    )
    .unwrap();
    let render = |mixer: &mut Mixer| {
        let mut main = [[0.0; 2]];
        let mut tap = [[0.0; 2]];
        mixer.process_inserts_tapped(
            0,
            &mut main,
            None,
            |track, _, frames| frames.fill([if track == 0 { 0.125 } else { 0.25 }, 0.0]),
            |_, _, _, _, _| {},
            |node, _, frames| {
                if node == NodeId::Track(2) {
                    tap.copy_from_slice(frames);
                }
            },
        );
        (main[0], tap[0])
    };

    let (main, before) = render(&mut mixer);
    mixer.prepare_track_capture(2).unwrap();
    mixer.activate_track_capture(2).unwrap();
    let (during_main, during) = render(&mut mixer);
    mixer.deactivate_track_capture();
    let (after_main, after) = render(&mut mixer);

    close(before, [0.25, 0.0]);
    close(during, [0.4375, 0.0]);
    close(after, before);
    close(during_main, main);
    close(after_main, main);
}

#[test]
fn cyclic_root_and_rack_keys_read_their_previous_pre_and_post_taps() {
    for reverse in [false, true] {
        let root = usize::from(reverse);
        let nested = 1 - root;
        let mut tracks = [
            json!({"volume":1.0,"devices":[{"builtinKind":1,"sidechainSource":nested}]}),
            json!({"volume":0.5,"devices":[{"builtinKind":5}],
                "nestedSidechains":[{"host":0,"chain":0,"slot":1,"source":root,"tapPre":true}]}),
        ];
        if reverse {
            tracks.swap(0, 1);
        }
        let tempo = TempoMap::constant(120.0).unwrap();
        let mut mixer =
            Mixer::prepare_inserts(&document(json!(tracks)), &tempo, 48_000, 2, |_| 0).unwrap();
        let mut heard = [[[0.; 2]; 15]; 2];
        let mut render = |mixer: &mut Mixer, position: usize, n: usize| {
            mixer.process_inserts(
                position as u64,
                &mut [[0.; 2]; 5][..n],
                None,
                |track, start, frames| {
                    let role = usize::from(track == nested) as f32;
                    for (i, frame) in frames.iter_mut().enumerate() {
                        let value = (start as f32 + i as f32 + 2.0) / 64.0;
                        *frame = [value, -value - role / 16.0];
                    }
                },
                |effect, start, frames, key, params| {
                    let side = if effect.node == NodeId::Track(root) {
                        key
                    } else {
                        let key = params.rack_sidechain((0, 1)).unwrap();
                        for frame in frames.iter_mut() {
                            frame[0] *= 2.0;
                        }
                        key
                    };
                    assert!(side.connected);
                    let channel = usize::from(effect.node == NodeId::Track(nested));
                    let offset = start as usize;
                    heard[channel][offset..offset + frames.len()].copy_from_slice(side.frames);
                },
            );
        };
        // The first callback spans several mixer chunks and separate calls.
        mixer.begin_callback(5);
        render(&mut mixer, 0, 3);
        render(&mut mixer, 3, 2);
        render(&mut mixer, 5, 3);
        // Shorter callbacks must not leave stale samples after the valid previous tap.
        render(&mut mixer, 8, 5);
        mixer.reset();
        render(&mut mixer, 13, 2);
        for (channel, samples) in heard.into_iter().enumerate() {
            assert_eq!(samples[..5], [[0.; 2]; 5]);
            for i in 0..3 {
                let original = (i as f32 + 2.0) / 64.0;
                let shifted = (i as f32 + 7.0) / 64.0;
                let expected = |value: f32| {
                    if channel == 0 {
                        [value, (-value - 1.0 / 16.0) * 0.5]
                            .map(|sample| sample * std::f32::consts::FRAC_1_SQRT_2)
                    } else {
                        [value, -value]
                    }
                };
                close(samples[5 + i], expected(original));
                close(samples[8 + i], expected(shifted));
            }
            assert_eq!(samples[11..], [[0.; 2]; 4]);
        }
    }
}

#[test]
fn a_self_key_is_delayed_for_the_whole_callback() {
    let doc = document(json!([{
        "devices":[{"builtinKind":1,"sidechainSource":0,"sidechainTapPre":true}]
    }]));
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut mixer = Mixer::prepare_inserts(&doc, &tempo, 48_000, 256, |_| 0).unwrap();
    let mut output = [[0.; 2]; 512];
    for block in 0..2 {
        mixer.process_inserts(
            block * 512,
            &mut output,
            None,
            |_, _, frames| frames.fill([0.125, -0.25]),
            |_, _, frames, key, _| {
                assert!(key.connected);
                let expected = if block == 0 { [0.; 2] } else { [0.125, -0.25] };
                assert!(key.frames.iter().all(|&frame| frame == expected));
                frames.copy_from_slice(key.frames);
            },
        );
    }
    assert!(output.iter().all(|&frame| frame != [0.; 2]));
}

struct Strips {
    order: Order,
    widths: Vec<usize>,
    boundaries: Vec<(NodeId, Vec<Frame>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Plain,
    /// Run each wave backwards to expose any dependency within it.
    Reversed,
    Threads,
}

impl Processors for Strips {
    fn source(
        &mut self,
        track: usize,
        start: u64,
        frames: &mut [Frame],
        key: Option<InstrumentKey<'_>>,
        _: RackKeyBlock<'_>,
    ) {
        frames.fill([0.01 * (track + 1) as f32, -(start as f32 + 1.0) * 0.001]);
        if let Some(InstrumentKey::Track(key)) = key {
            for (frame, key) in frames.iter_mut().zip(key) {
                frame[0] += key[1];
            }
        }
    }

    fn effect(
        &mut self,
        _: EffectId,
        _: u64,
        frames: &mut [Frame],
        key: Sidechain<'_>,
        _: ParameterBlock<'_>,
    ) {
        for (out, detector) in frames.iter_mut().zip(key.frames) {
            for channel in 0..2 {
                out[channel] = out[channel] * 0.7 + detector[channel] * 0.3;
            }
        }
    }

    fn boundary(&mut self, node: NodeId, frames: &[Frame]) {
        self.boundaries.push((node, frames.to_vec()));
    }

    fn wave(&mut self, start: u64, mut wave: Wave<'_>) {
        self.widths.push(wave.len());
        if self.order == Order::Reversed {
            for index in (0..wave.len()).rev() {
                wave.run(index, start, false, self);
            }
            return;
        }
        let wave = &wave;
        std::thread::scope(|scope| {
            let strips: Vec<_> = (0..wave.len())
                .map(|index| {
                    scope.spawn(move || {
                        let mut strip = Strips::new(Order::Plain);
                        // SAFETY: each index belongs to one thread.
                        unsafe { wave.run_shared(index, start, false, &mut strip) };
                        strip.boundaries
                    })
                })
                .collect();
            for strip in strips {
                self.boundaries.extend(strip.join().unwrap());
            }
        });
    }
}

impl Strips {
    fn new(order: Order) -> Self {
        Self {
            order,
            widths: vec![],
            boundaries: vec![],
        }
    }
}

#[test]
fn waves_resolve_current_keys_before_reducing_routes_and_feedback() {
    let doc = document(json!([
        {"devices":[{"sidechainSource":3}],"cue":true,"sends":[0.2],"sendPre":[true]},
        {"devices":[{"sidechainSource":0}],"mainOutput":4},
        {"devices":[{"sidechainSource":3}],"groupId":4,"pan":0.1},
        {"devices":[{}],"volume":0.8},
        {"type":3,"devices":[{"sidechainSource":5}]},
        {"type":2,"returnIndex":0,"devices":[{"sidechainSource":4}]},
        {"devices":[{}],"sends":[0.2]},
        {"type":1,"instrument":{"sidechainSource":1},"devices":[{},{"sidechainSource":6},{}]}
    ]));
    let render = |order, sources: bool| {
        let tempo = TempoMap::constant(120.0).unwrap();
        let mut mixer = Mixer::prepare_inserts(&doc, &tempo, 48_000, 7, |_| 0).unwrap();
        if order != Order::Plain {
            assert!(mixer.prepare_waves(|_| sources, |_| true, 2) >= 2);
        }
        let mut strips = Strips::new(order);
        let mut pcm = vec![];
        let mut taps = vec![];
        for start in [0, 19, 38] {
            let mut main = [[0.0; 2]; 19];
            let mut cue = main;
            mixer.begin_callback(main.len());
            mixer.process_waves(
                start,
                &mut main,
                (Some(&mut cue), None),
                &mut strips,
                (
                    |_, _, _| {},
                    |id, start, frames| taps.push((id, start, frames.to_vec())),
                ),
            );
            pcm.extend(main.into_iter().chain(cue).flatten().map(f32::to_bits));
        }
        assert_eq!(
            strips.widths.iter().any(|&width| width > 1),
            order != Order::Plain
        );
        assert!(pcm.iter().any(|&bits| bits != 0));
        // A wave only changes the order in which different strips report.
        let strip = |node: &NodeId| match node {
            NodeId::Track(track) => *track,
            NodeId::Master => usize::MAX,
        };
        let mut boundaries = strips.boundaries;
        boundaries.sort_by_key(|(node, _)| strip(node));
        taps.sort_by_key(|(node, ..)| strip(node));
        (pcm, taps, boundaries)
    };
    let plain = render(Order::Plain, false);
    for order in [Order::Reversed, Order::Threads] {
        for sources in [false, true] {
            assert_eq!(render(order, sources), plain);
        }
    }
}

/// Each wave's strands as (strip, holds its source, inserts).
#[derive(Default)]
struct Shape(Vec<Vec<(NodeId, bool, usize)>>, usize);

impl Processors for Shape {
    fn source(
        &mut self,
        _: usize,
        _: u64,
        _: &mut [Frame],
        _: Option<InstrumentKey<'_>>,
        _: RackKeyBlock<'_>,
    ) {
    }

    fn effect(
        &mut self,
        _: EffectId,
        _: u64,
        _: &mut [Frame],
        _: Sidechain<'_>,
        _: ParameterBlock<'_>,
    ) {
        self.1 += 1;
    }

    fn wave(&mut self, start: u64, mut wave: Wave<'_>) {
        let mut strands = vec![];
        for index in 0..wave.len() {
            self.1 = 0;
            let source = wave.source(index).is_some();
            wave.run(index, start, false, self);
            strands.push((wave.node(index), source, self.1));
        }
        self.0.push(strands);
    }
}

fn wave_shapes(tracks: Value, width: usize) -> Vec<Vec<(NodeId, bool, usize)>> {
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut mixer = Mixer::prepare_inserts(&document(tracks), &tempo, 48_000, 16, |_| 0).unwrap();
    assert_eq!(mixer.prepare_waves(|_| true, |_| true, 2), width);
    let mut shape = Shape::default();
    mixer.process_waves(
        0,
        &mut [[0.0; 2]; 16],
        (None, None),
        &mut shape,
        (|_, _, _| {}, |_, _, _| {}),
    );
    shape.0
}

#[test]
fn a_strip_renders_whole_on_its_key_level() {
    let track = NodeId::Track;
    // RenderGraphWaves.cpp:74-82 orders whole tracks by key level.
    assert_eq!(
        wave_shapes(
            json!([
                {"devices":[{},{}]},
                {"devices":[{},{"sidechainSource":0},{}]},
                {"devices":[{}]},
                {"devices":[{"sidechainSource":1}]},
                {"devices":[{"sidechainSource":0}]}
            ]),
            2
        ),
        [
            vec![(track(0), true, 2), (track(2), true, 1)],
            vec![(track(1), true, 3), (track(4), true, 1)],
            vec![(track(3), true, 1)],
        ]
    );
}

fn independent(tracks: Value) -> Vec<bool> {
    let tempo = TempoMap::constant(120.0).unwrap();
    let count = tracks.as_array().unwrap().len();
    let mixer = Mixer::prepare_inserts(&document(tracks), &tempo, 48_000, 16, |_| 0).unwrap();
    (0..count)
        .map(|track| mixer.is_independent_strip(track))
        .collect()
}

#[test]
fn only_a_strip_that_shares_no_signal_is_independent() {
    // HybridBufferController.cpp:239-283. Volume, pan, sends and mute act later.
    assert_eq!(
        independent(json!([
            {"volume":-3.0, "pan":0.5, "sends":[0.5], "devices":[{},{}]},
            {"mute":true, "devices":[{}]},
            {"type":2, "returnIndex":0, "devices":[{}]}
        ])),
        [true, true, false]
    );
    // Both ends of a key wait for the current block, also across a nested device.
    assert_eq!(
        independent(json!([
            {"devices":[{}]},
            {"devices":[{"sidechainSource":0}]},
            {"devices":[{}]},
            {"devices":[{"builtinKind":5}], "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":2}]},
            {"devices":[{"bypassed":true, "sidechainSource":5}]},
            {"devices":[{}]}
        ])),
        [false, false, false, false, true, true]
    );
    // A key whose part is missing stays connected and silent.
    assert_eq!(
        independent(json!([
            {"devices":[{}]},
            {"devices":[{"sidechainSource":0, "sidechainPart":-2}]}
        ])),
        [true, false]
    );
    // Group input.
    assert_eq!(
        independent(json!([
            {"groupId":1, "devices":[{}]},
            {"type":3, "devices":[{}]}
        ])),
        [true, false]
    );
}

#[test]
fn a_strip_splits_when_its_source_is_needed_before_its_own_key() {
    let track = NodeId::Track;
    // Track 1 keys from track 0 before its inserts and feeds the return, which
    // keys an insert of track 0.
    let waves = wave_shapes(
        json!([
            {"devices":[{}, {"sidechainSource":3}]},
            {"sends":[1.0], "devices":[{"sidechainSource":0, "sidechainTapPre":true}]},
            {"devices":[{}]},
            {"type":2, "returnIndex":0, "devices":[{}]}
        ]),
        3,
    );
    assert_eq!(
        waves,
        [
            vec![
                (track(0), true, 1),
                (track(1), true, 0),
                (track(2), true, 1)
            ],
            vec![(track(1), false, 1)],
            vec![(track(3), false, 1)],
            vec![(track(0), false, 1)],
        ]
    );
}
