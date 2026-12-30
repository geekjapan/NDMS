// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::{MixerLevel, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;

#[test]
fn visible_mixer_reads_post_fader_stereo_pcm_and_recovers_after_a_polling_gap() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "volume": 0.5}, {"type": 0, "mute": true}],
            "mixer": {"panLaw": "balance"},
            "transport": {"masterVolume": 0.5}
        }))
        .unwrap();
    // A 12 kHz sine at a 45° phase has four equal-magnitude samples per cycle.
    let source = Arc::new(Audio {
        frames: (0..24_576)
            .map(|i| [if i % 4 < 2 { 0.8 } else { -0.8 }, 0.2])
            .collect(),
        sample_rate: RATE,
    });
    let mut renderer =
        Renderer::prepare_frozen_tracks(&doc, RATE, [(0, source.clone()), (1, source)]).unwrap();
    let mut meters = renderer.observe_mixer_levels().unwrap();
    let mut tracks = Vec::new();
    let mut output = [[0.0; 2]; 128];
    renderer.process(&mut output);
    assert_eq!(meters.poll(&mut tracks), None);
    assert_eq!(tracks, [None, None]);

    meters.set_visible(true);
    assert_eq!(meters.poll(&mut tracks), None);
    let mut actual = vec![];
    for _ in 0..4 {
        renderer.process(&mut output);
        actual.extend_from_slice(&output);
    }
    let master = meters.poll(&mut tracks).unwrap();
    let lead = tracks[0].unwrap();
    let expected = [0.4, 0.1].map(|value| value * std::f32::consts::FRAC_1_SQRT_2);
    let expected_main = expected.map(|value| value * 0.5);
    assert_eq!(lead.peak, expected);
    assert_eq!(lead.rms, expected);
    assert_eq!(tracks[1], Some(MixerLevel::default()));
    assert_eq!(master.peak, expected_main);
    assert_eq!(master.rms, expected_main);
    assert!(
        actual
            .iter()
            .all(|frame| [frame[0].abs(), frame[1]] == expected_main)
    );
    assert!((lead.true_peak[0] - expected[0] * 2.0_f32.sqrt()).abs() < 0.025);
    assert!((master.true_peak[0] - lead.true_peak[0] * 0.5).abs() < 0.001);
    assert!((lead.true_peak[1] - expected[1]).abs() < 0.02);
    renderer.process(&mut output);
    let _ = meters.poll(&mut tracks);
    assert!(tracks[0].unwrap().true_peak[0] > tracks[0].unwrap().peak[0] * 1.35);

    // Nota's meters hold the last block however rarely the interface reads them,
    // Track.cpp lines 98 to 103 and EngineLifecycle.cpp lines 881 to 903.
    for _ in 0..2 {
        for _ in 0..72 {
            renderer.process(&mut output);
        }
        assert_eq!(meters.poll(&mut tracks).unwrap().peak, expected_main);
        assert_eq!(tracks[0].unwrap().peak, expected);
        assert_eq!(tracks[1], Some(MixerLevel::default()));
    }
    renderer.process(&mut output);
    assert_eq!(meters.poll(&mut tracks).unwrap().peak, expected_main);

    meters.set_visible(false);
    renderer.process(&mut output);
    assert_eq!(meters.poll(&mut tracks), None);
    meters.set_visible(true);
    assert_eq!(meters.poll(&mut tracks), None);
    renderer.process(&mut output);
    assert_eq!(meters.poll(&mut tracks).unwrap().peak, expected_main);
}
