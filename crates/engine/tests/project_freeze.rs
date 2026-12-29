// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_engine::{RenderError, Renderer};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const STATE: &str = "plugin-states/state-0.bin";

fn project(path: &Path, manifest: &Value) -> ProjectDocument {
    fs::write(
        path.join("project.json"),
        serde_json::to_vec(manifest).unwrap(),
    )
    .unwrap();
    ProjectDocument::open(path).unwrap()
}

fn stereo(bytes: &mut Vec<u8>, frames: &[[f32; 2]]) {
    for sample in frames.as_flattened() {
        bytes.extend_from_slice(&sample.to_ne_bytes());
    }
}

fn legacy(frames: &[[f32; 2]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&24_000_f64.to_ne_bytes());
    bytes.extend_from_slice(&(frames.len() as i64).to_ne_bytes());
    stereo(&mut bytes, frames);
    bytes
}

#[test]
fn renderer_entry_points_accept_integer_print_latencies() {
    use ndms_engine::{StreamingPolicy, WarpCacheProvider, WarpClipId};
    use ndms_media::Audio;
    use std::sync::Arc;

    struct NoWarp;
    impl WarpCacheProvider for NoWarp {
        fn cache(
            &mut self,
            _: WarpClipId,
            _: &Path,
            _: ndms_clip::WarpRequest,
        ) -> Result<Option<ndms_clip::WarpCache>, ndms_clip::ClipError> {
            unreachable!("both tracks are frozen")
        }
    }

    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"pan":-1}, {"pan":-1}]);
    let doc = doc.with_manifest(manifest).unwrap();
    let prints = [0_usize, 16].map(|delay| {
        let mut frames = vec![[0.0; 2]; 64];
        frames[3 + delay] = [0.125, 0.0];
        let audio = Arc::new(Audio {
            sample_rate: f64::from(RATE),
            frames,
        });
        (usize::from(delay != 0), audio, delay)
    });
    let custom = Default::default();
    let policy = StreamingPolicy::Memory;
    let mut expected = [[0.0; 2]; 64];
    expected[19] = [0.25, 0.0];
    let mut live = Renderer::prepare_with_warp(
        &doc,
        RATE,
        prints.clone(),
        &custom,
        policy,
        &Default::default(),
        &mut NoWarp,
    )
    .unwrap();
    assert_eq!(live.render(64, 7).unwrap().frames, expected);

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    {
        use ndms_engine::HostedOfflineRenderer;
        let mut live = Renderer::prepare_with_hosted_and_frozen(
            &doc,
            RATE,
            vec![],
            &custom,
            policy,
            prints.clone().into_iter(),
        )
        .unwrap();
        assert_eq!(live.render(64, 13).unwrap().frames, expected);
        for mut offline in [
            HostedOfflineRenderer::prepare_with_frozen(
                &doc,
                RATE,
                vec![],
                Default::default(),
                &custom,
                policy,
                prints.to_vec(),
            )
            .unwrap(),
            HostedOfflineRenderer::prepare_with_frozen_in_mode(
                &doc,
                RATE,
                vec![],
                Default::default(),
                &custom,
                policy,
                prints,
                false,
            )
            .unwrap(),
        ] {
            let mut output = [[0.0; 2]; 64];
            offline.process(&mut output).unwrap();
            assert_eq!(output, expected);
        }
    }
}

fn mapped_print() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(-12_000_f64).to_ne_bytes());
    bytes.extend_from_slice(&2_i64.to_ne_bytes());
    bytes.extend_from_slice(b"FTM3");
    bytes.extend_from_slice(&0_u32.to_ne_bytes());
    bytes.extend_from_slice(&24_000_f64.to_ne_bytes());
    bytes.extend_from_slice(&(1.0_f64 / 24_000.0).to_ne_bytes());
    bytes.extend_from_slice(&0_u32.to_ne_bytes());
    bytes.extend_from_slice(&60_f64.to_ne_bytes());
    stereo(&mut bytes, &[[0.25, -0.5], [0.75, 0.5]]);
    bytes.extend_from_slice(b"FRT1");
    bytes.extend_from_slice(&1_i32.to_ne_bytes());
    bytes.extend_from_slice(&24_000_f64.to_ne_bytes());
    bytes
}

#[test]
fn opens_a_saved_print_and_uses_retained_clock_and_routing_latency() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("plugin-states")).unwrap();
    fs::write(root.path().join(STATE), mapped_print()).unwrap();
    let routed = "plugin-states/state-1.bin";
    fs::write(root.path().join(routed), legacy(&[[0.9; 2]; 4])).unwrap();

    let doc = project(
        root.path(),
        &json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [
                {
                    "type": 1, "name": "Printed", "frozenState": STATE,
                    "monitor": true, "volume": 0.5,
                    "instrument": {"kind": -1, "pluginId": "unapproved"},
                    "devices": [{"builtinKind": -1, "pluginId": "unapproved",
                                 "sidechainSource": 1, "sidechainPart": 4}],
                    "modulators": [{"id": 0, "kind": 0}],
                    "cvLinks": [{"source": 0, "device": 0, "param": 0}],
                    "nestedSidechains": [{"source": 1, "part": 1}]
                },
                {"type": 0, "mainOutput": 0, "frozenState": routed}
            ]
        }),
    );
    assert!(
        !doc.warnings()
            .iter()
            .any(|warning| warning.contains("frozen audio"))
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.track_tap_latency(0), Some(2));
    assert_eq!(renderer.duration_frames(), 10);
    let expected = [
        [0.0, 0.0],
        [0.0, 0.0],
        [0.125, -0.25],
        [0.1875, -0.125],
        [0.25, 0.0],
        [0.3125, 0.125],
        [0.375, 0.25],
        [0.375, 0.25],
        [0.375, 0.25],
        [0.375, 0.25],
    ];
    for block in [3, 7] {
        renderer.seek(0);
        let rendered = renderer.render(10, block).unwrap();
        for (actual, expected) in rendered.frames.iter().zip(expected) {
            let center = std::f32::consts::FRAC_1_SQRT_2;
            assert!(
                (actual[0] - expected[0] * center).abs() < 1e-6,
                "{actual:?}"
            );
            assert!(
                (actual[1] - expected[1] * center).abs() < 1e-6,
                "{actual:?}"
            );
        }
    }
}

#[test]
fn reads_staged_frozen_audio_before_bundle_save() {
    let doc = ProjectDocument::new();
    let bytes = legacy(&[[0.25, -0.5], [0.75, 0.5]]);
    for retained in [false, true] {
        let (doc, reference) = if retained {
            let (doc, reference, _) = doc.with_retained_plugin_state(&bytes).unwrap();
            (doc, reference)
        } else {
            doc.with_plugin_state(&bytes).unwrap()
        };
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"frozenState": reference}]);
        let doc = doc.with_manifest(manifest).unwrap();
        let frames = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(2, 2)
            .unwrap()
            .frames;
        let center = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(
            frames,
            [
                [0.25 * center, -0.5 * center],
                [0.75 * center, 0.5 * center]
            ]
        );
    }
}

#[test]
fn a_short_legacy_print_keeps_its_last_sample_and_delayed_return() {
    let doc = ProjectDocument::new();
    let bytes = legacy(&[[0.0; 2], [0.25, 0.0]]);
    let (doc, reference) = doc.with_plugin_state(&bytes).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"frozenState":reference, "pan":-1, "sends":[0.5],
         "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,0,0,0,0,0,0,0,-14,0,1,-1]}]},
        {"type":2, "returnIndex":0, "pan":-1}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 18);
    let mut expected = [[0.0; 2]; 18];
    expected[1] = [0.25, 0.0];
    expected[17] = [0.125, 0.0];
    assert_eq!(renderer.render(18, 7).unwrap().frames, expected);
}

#[test]
fn refuses_missing_unrecognized_and_unsafe_frozen_state() {
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("project.nota");
    fs::create_dir(&bundle).unwrap();
    fs::create_dir(bundle.join("plugin-states")).unwrap();
    let mut corrupted = legacy(&[[0.3; 2]; 2]);
    corrupted.extend_from_slice(b"FRT");
    fs::write(bundle.join(STATE), corrupted).unwrap();
    let unsupported = "plugin-states/future.bin";
    let mut future = mapped_print();
    future[16..20].copy_from_slice(b"FTM9");
    fs::write(bundle.join(unsupported), future).unwrap();
    fs::write(root.path().join("out.bin"), legacy(&[[0.3; 2]; 2])).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        root.path().join("out.bin"),
        bundle.join("plugin-states/link.bin"),
    )
    .unwrap();

    for (reference, message) in [
        ("plugin-states/missing.bin", "missing.bin"),
        (STATE, "unsupported or corrupt"),
        (unsupported, "unsupported or corrupt"),
        ("plugin-states/../../out.bin", "permitted directory"),
        ("", "expected a plugin-states/ bundle reference"),
        ("../out.bin", "expected a plugin-states/ bundle reference"),
        #[cfg(unix)]
        ("plugin-states/link.bin", "permitted directory"),
    ] {
        let doc = project(&bundle, &json!({"tracks":[{"frozenState": reference}]}));
        assert!(
            matches!(
                Renderer::prepare(&doc, RATE),
                Err(RenderError::InvalidSetting(detail))
                    if detail.contains("Track 1.frozenState") && detail.to_lowercase().contains(message)
            ),
            "{reference:?}"
        );
    }
}
