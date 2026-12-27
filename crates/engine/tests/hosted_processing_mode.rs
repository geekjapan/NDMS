// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        any(target_os = "linux", windows),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]

use std::{path::PathBuf, time::Duration};

use ndms_engine::{
    HostedNode, HostedOfflineRenderer, PreparedOfflineHostedInsert, StreamingPolicy,
};
use ndms_media::Audio;
use ndms_plugins::{BLOCK_FRAMES, BinaryFormat, PluginHost, PluginId, StagedBinary};
use ndms_project::ProjectDocument;
use serde_json::json;

#[test]
#[ignore = "requires the self-built worker and mode VST3 fixture"]
fn capture_tap_latency_matches_the_requested_plugin_mode() {
    const RATE: u32 = 48_000;
    const FRAMES: usize = 512;
    const IMPULSE: usize = 211;
    let worker = PathBuf::from(std::env::var_os("NDMS_TEST_HOSTED_WORKER").unwrap());
    let fixture = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_MODE").unwrap());
    let id = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &fixture)
        .unwrap()
        .approve();

    let root = tempfile::tempdir().unwrap();
    let mut frames = vec![[0.0; 2]; FRAMES];
    frames[IMPULSE] = [0.5, -0.25];
    Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&root.path().join("impulse.wav"))
    .unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [{
            "type": 0,
            "volume": 1.0,
            "audioClips": [{"sample": "impulse.wav", "startBeat": 0}],
            "devices": [{"builtinKind": -1, "pluginId": id.to_string()}]
        }]
    });
    std::fs::write(root.path().join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(root.path()).unwrap();

    for (offline_mode, fixture_delay, expected) in [
        (Some(false), 0, [0.25, -0.125]),
        (Some(true), 16, [-0.25, 0.125]),
        (None, 16, [-0.25, 0.125]),
    ] {
        let host =
            PluginHost::open_binary(&worker, id, &approval, RATE, Duration::from_secs(5)).unwrap();
        let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
        let mut graph = match offline_mode {
            Some(mode) => HostedOfflineRenderer::prepare_with_frozen_in_mode(
                &document,
                RATE,
                vec![insert],
                Default::default(),
                &Default::default(),
                StreamingPolicy::Memory,
                [],
                mode,
            ),
            None => HostedOfflineRenderer::prepare(&document, RATE, vec![insert]),
        }
        .unwrap();
        let latency = graph.prepare_track_capture(0).unwrap();
        assert_eq!(latency, BLOCK_FRAMES + fixture_delay);
        let (mut output, mut tap) = ([[0.0; 2]; FRAMES], [[0.0; 2]; FRAMES]);
        graph.process_freeze_tap(&mut output, 0, &mut tap).unwrap();
        let impulses: Vec<_> = tap
            .into_iter()
            .enumerate()
            .filter(|&(_, frame)| frame != [0.0; 2])
            .collect();
        assert_eq!(impulses, [(IMPULSE + latency, expected)]);
    }
}
