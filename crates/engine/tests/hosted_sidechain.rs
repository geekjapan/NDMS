// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use ndms_engine::{HostedNode, HostedOfflineRenderer, PreparedOfflineHostedInsert};
use ndms_media::Audio;
use ndms_plugins::{BLOCK_FRAMES, BinaryFormat, PluginHost, PluginId, StagedBinary};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);
const IMPULSE: usize = 191;
const FRAMES: usize = 512;
const MAIN: [f32; 2] = [0.5, -0.25];
const KEY: [f32; 2] = [-0.125, 0.375];

fn project(root: &Path, id: PluginId) -> ProjectDocument {
    for (sample, signal) in [("main.wav", MAIN), ("key.wav", KEY)] {
        let mut frames = vec![[0.; 2]; FRAMES];
        frames[IMPULSE] = signal;
        if sample == "key.wav" {
            frames[IMPULSE + 1] = signal;
        }
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join(sample))
        .unwrap();
    }
    let manifest = json!({
        "formatVersion":39, "tracks":[
            {"type":0,"volume":1,"audioClips":[{"sample":"main.wav","startBeat":0}],
            "devices":[{"builtinKind":-1,"pluginId":id,"sidechainSource":1,"sidechainTapPre":true}]},
            {"type":0,"mainOutput":-1,"volume":1,"audioClips":[{"sample":"key.wav","startBeat":0}]}
        ]
    });
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn fixture(
    format: BinaryFormat,
    variable: &str,
) -> (PathBuf, PluginId, ndms_plugins::ApprovedBinary) {
    let worker = std::env::var_os("NDMS_TEST_HOSTED_WORKER").unwrap().into();
    let path = std::env::var_os(variable).unwrap();
    let approval = StagedBinary::stage(format, Path::new(&path))
        .unwrap()
        .approve();
    let id = match format {
        BinaryFormat::Vst3 => PluginId::Vst3(*b"NDMSTESTGAINV3T1"),
        BinaryFormat::Vst2 => PluginId::Vst2(u32::from_be_bytes(*b"NDG2")),
        _ => unreachable!(),
    };
    (worker, id, approval)
}

fn offline(format: BinaryFormat, variable: &str, key: [f32; 2]) {
    let (worker, id, approval) = fixture(format, variable);
    let temp = tempfile::tempdir().unwrap();
    let project = project(temp.path(), id);
    let host = PluginHost::open_binary(&worker, id, &approval, RATE, TIMEOUT).unwrap();
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
    let mut graph = HostedOfflineRenderer::prepare(&project, RATE, vec![insert]).unwrap();
    let latency = graph.prepare_track_capture(0).unwrap();
    let (delay, sign) = if format == BinaryFormat::Vst3 {
        (16, -1.)
    } else {
        (0, 1.)
    };
    assert_eq!(latency, BLOCK_FRAMES + delay);
    let mut expected = [[0.; 2]; FRAMES];
    expected[IMPULSE + latency] = std::array::from_fn(|i| sign * (MAIN[i] * 0.5 + key[i]));
    expected[IMPULSE + 1 + latency] = key.map(|v| v * sign);
    for partition in [17, 64, 129] {
        graph.seek(0).unwrap();
        let (mut output, mut tap) = ([[0.; 2]; FRAMES], [[0.; 2]; FRAMES]);
        for (out, track) in output.chunks_mut(partition).zip(tap.chunks_mut(partition)) {
            graph.process_freeze_tap(out, 0, track).unwrap();
        }
        for (frame, (actual, want)) in tap.iter().zip(expected).enumerate() {
            assert_eq!(*actual, want, "frame {frame} in blocks of {partition}");
        }
    }
}

#[test]
#[ignore = "requires the self-built VST3 key fixtures and worker"]
fn vst3_sidechain_survives_offline_mode_seek_and_split_blocks() {
    offline(BinaryFormat::Vst3, "NDMS_TEST_VST3_KEY", KEY);
    offline(BinaryFormat::Vst3, "NDMS_TEST_VST3_MONO", [0.125; 2]);
}

#[test]
#[ignore = "requires the self-built VST2 key fixtures and worker"]
fn vst2_sidechain_survives_offline_mode_seek_and_split_blocks() {
    offline(BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY", KEY);
    offline(BinaryFormat::Vst2, "NDMS_TEST_VST2_MONO", [0.125; 2]);
}

#[test]
#[ignore = "requires the self-built key fixtures and worker"]
fn live_key_changes_reuse_the_worker_and_keep_partial_blocks_aligned() {
    use ndms_engine::{PreparedHostedInsert, Renderer};
    use ndms_plugins::{PlaybackConfig, PluginEvent, start_binary_playback_for_callback};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    for (format, variable) in [
        (BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY"),
        (BinaryFormat::Vst3, "NDMS_TEST_VST3_KEY"),
    ] {
        let (worker, id, approval) = fixture(format, variable);
        let temp = tempfile::tempdir().unwrap();
        let connected = project(temp.path(), id);
        let mut manifest = connected.manifest().clone();
        manifest["tracks"][0]["devices"][0]["sidechainSource"] = json!(-1);
        let disconnected = connected.with_manifest(manifest).unwrap();
        let (mut control, endpoint) = start_binary_playback_for_callback(
            PlaybackConfig {
                worker,
                id,
                sample_rate: RATE,
                initial_state: None,
                timeout: TIMEOUT,
            },
            &approval,
            128,
        )
        .unwrap();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(event) = control.poll_event() {
                assert!(matches!(event, PluginEvent::Ready(_)), "{event:?}");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let insert = PreparedHostedInsert::new(
            HostedNode::Track(0),
            0,
            endpoint,
            Arc::new(Mutex::new(control)),
        )
        .unwrap();
        let reuse = insert.continuation().unwrap();
        let mut live =
            Renderer::prepare_with_hosted_inserts(&connected, RATE, vec![insert]).unwrap();
        for (doc, key) in [
            (&connected, KEY),
            (&disconnected, [0.; 2]),
            (&connected, KEY),
        ] {
            let mut next =
                Renderer::prepare_with_hosted_inserts(doc, RATE, vec![reuse.prepare()]).unwrap();
            assert!(next.continue_hosted_attach_from(&mut live, true));
            live = next;
            assert_eq!(live.main_latency(), BLOCK_FRAMES);
            live.seek(0);
            let mut output = [[0.; 2]; FRAMES];
            for (index, block) in output.chunks_exact_mut(BLOCK_FRAMES).enumerate() {
                let (a, b) = block.split_at_mut(19);
                live.process(a);
                if index == 3 {
                    let mut next =
                        Renderer::prepare_with_hosted_inserts(doc, RATE, vec![reuse.prepare()])
                            .unwrap();
                    assert!(next.continue_hosted_attach_from(&mut live, true));
                    live = next;
                }
                live.process(b);
                live.wait_for_pending_hosted_insert_wet(Instant::now() + TIMEOUT)
                    .unwrap();
            }
            assert_eq!(live.hosted_telemetry().underruns, 0);
            let pan = std::f32::consts::FRAC_1_SQRT_2;
            for (i, frame) in output.into_iter().enumerate() {
                let sample = match i.checked_sub(IMPULSE + BLOCK_FRAMES) {
                    Some(0) => std::array::from_fn(|c| (MAIN[c] * 0.5 + key[c]) * pan),
                    Some(1) => key.map(|v| v * pan),
                    _ => [0.; 2],
                };
                assert_eq!(frame, sample, "{variable}, frame {i}");
            }
        }
    }
}

#[test]
#[ignore = "requires the self-built key and main-only fixtures and worker"]
fn stale_routes_bypass_and_delayed_dry_mix_do_not_disturb_the_main_input() {
    for (format, variable) in [
        (BinaryFormat::Vst3, "NDMS_TEST_VST3_FIXTURE"),
        (BinaryFormat::Vst2, "NDMS_TEST_VST2_FIXTURE"),
        (BinaryFormat::Vst3, "NDMS_TEST_VST3_KEY"),
        (BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY"),
    ] {
        let (worker, id, approval) = fixture(format, variable);
        let temp = tempfile::tempdir().unwrap();
        let doc = project(temp.path(), id);
        let supported = variable.ends_with("_KEY");
        let delayed = supported && format == BinaryFormat::Vst3;
        for (source, part, bypass) in [
            (1, -1, false),
            (1, -1, true),
            (-1, -1, false),
            (99, -1, false),
            (1, 77, false),
        ] {
            let mut manifest = doc.manifest().clone();
            let device = &mut manifest["tracks"][0]["devices"][0];
            device["sidechainSource"] = json!(source);
            device["sidechainPart"] = json!(part);
            device["sidechainGain"] = json!(-6.0206);
            device["sidechainMix"] = json!(0.25);
            device["bypassed"] = json!(bypass);
            let project = doc.with_manifest(manifest.clone()).unwrap();
            let mut inserts = Vec::new();
            if !bypass {
                let host = PluginHost::open_binary(&worker, id, &approval, RATE, TIMEOUT).unwrap();
                inserts
                    .push(PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap());
            }
            let mut graph = HostedOfflineRenderer::prepare(&project, RATE, inserts).unwrap();
            let latency = graph.prepare_track_capture(0).unwrap();
            assert_eq!(
                latency,
                if bypass {
                    0
                } else if delayed {
                    80
                } else {
                    64
                }
            );
            let (mut output, mut tap) = ([[0.; 2]; FRAMES], [[0.; 2]; FRAMES]);
            graph.process_freeze_tap(&mut output, 0, &mut tap).unwrap();
            for (i, frame) in tap.into_iter().enumerate() {
                let hit = IMPULSE + latency;
                for c in 0..2 {
                    let dry = if i == hit { MAIN[c] } else { 0. };
                    let key = if source == 1 && part < 0 && (hit..=hit + 1).contains(&i) {
                        KEY[c] * 0.5
                    } else {
                        0.
                    };
                    let wet = (dry * 0.5 + key) * if delayed { -1. } else { 1. };
                    let expected = if bypass {
                        dry
                    } else if supported {
                        0.75 * dry + 0.25 * wet
                    } else {
                        dry * 0.5
                    };
                    assert!(
                        (frame[c] - expected).abs() < 1e-6,
                        "{variable}, frame {i}, {frame:?} vs {expected}"
                    );
                }
            }
            assert_eq!(project.manifest(), &manifest);
        }
    }
}

#[test]
#[ignore = "requires self-built VST key fixtures and worker"]
fn reciprocal_keys_read_the_previous_callback_without_delaying_the_main_bus() {
    for (format, variable, sign, latency) in [
        (BinaryFormat::Vst2, "NDMS_TEST_VST2_KEY", 1., 64),
        (BinaryFormat::Vst3, "NDMS_TEST_VST3_KEY", -1., 80),
    ] {
        let (worker, id, approval) = fixture(format, variable);
        let temp = tempfile::tempdir().unwrap();
        let doc = project(temp.path(), id);
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][1]["devices"] = json!([{
            "builtinKind":-1, "pluginId":id, "sidechainSource":0, "sidechainTapPre":true
        }]);
        let doc = doc.with_manifest(manifest).unwrap();
        let inserts = (0..2)
            .map(|track| {
                let host = PluginHost::open_binary(&worker, id, &approval, RATE, TIMEOUT).unwrap();
                PreparedOfflineHostedInsert::new(HostedNode::Track(track), 0, host).unwrap()
            })
            .collect();
        let mut graph = HostedOfflineRenderer::prepare(&doc, RATE, inserts).unwrap();
        assert_eq!(graph.prepare_track_capture(0).unwrap(), latency);
        let mut tap = [[0.; 2]; FRAMES];
        for block in tap.chunks_mut(BLOCK_FRAMES) {
            graph
                .process_freeze_tap(&mut [[0.; 2]; BLOCK_FRAMES], 0, block)
                .unwrap();
        }
        let hits: Vec<_> = tap
            .into_iter()
            .enumerate()
            .filter(|(_, frame)| *frame != [0.; 2])
            .collect();
        let hit = IMPULSE + latency;
        assert_eq!(
            hits,
            [
                (hit, MAIN.map(|value| value * sign * 0.5)),
                (hit + BLOCK_FRAMES, KEY.map(|value| value * sign)),
                (hit + BLOCK_FRAMES + 1, KEY.map(|value| value * sign)),
            ]
        );
    }
}
