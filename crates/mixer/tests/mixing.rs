// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_media::Audio;
use ndms_mixer::{Frame, MixTarget, Mixer, MixerError, NodeId, Parameter, Point};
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
    let feedback = document(json!([
        {"devices":[{"sidechainSource":1}]},
        {"devices":[{"sidechainSource":0}]}
    ]));
    assert!(matches!(
        Mixer::prepare(&feedback, &tempo, 48_000, 7, |_| 0),
        Err(MixerError::SidechainFeedback)
    ));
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
