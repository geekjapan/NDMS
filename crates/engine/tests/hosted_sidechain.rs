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
const IMPULSE: usize = 127;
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
