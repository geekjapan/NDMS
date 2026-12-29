// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;

fn snare(volume: f32, chain: &[(u32, bool, &[f32])]) -> Renderer {
    let mut bytes = ndms_instruments::with_parameter_value(12, None, 59, volume).unwrap();
    bytes.extend(b"RFX1");
    bytes.extend([0, chain.len() as u8]);
    for &(kind, bypass, params) in chain {
        bytes.extend(kind.to_le_bytes());
        bytes.push(u8::from(bypass));
        bytes.extend((params.len() as u32).to_le_bytes());
        bytes.extend(params.iter().flat_map(|value| value.to_le_bytes()));
    }
    bytes.extend([0; 6 + 4]);
    let (doc, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 12, "state": state}}],
        }))
        .unwrap();
    Renderer::prepare(&doc, RATE).unwrap()
}

#[test]
fn eq_snare_sleeps_after_both_hangovers_and_wakes_for_another_hit() {
    let mut renderer = snare(0.8, &[(0, false, &[])]);
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let actions = readback.instrument_actions(0).unwrap();
    let mut audio = [[0.0; 2]; BLOCK];
    for _ in 0..2 {
        assert!(!renderer.has_live_preview());
        assert!(actions.enqueue(8, 1, 0.9));
        let mut blocks = 0;
        let mut last_loud = 0;
        while renderer.has_live_preview() && blocks < 750 {
            renderer.process_live_preview(&mut audio, None);
            blocks += 1;
            if audio.iter().flatten().any(|s| s.abs() > 1e-5) {
                last_loud = blocks;
            }
        }
        assert!(last_loud > 0);
        assert_eq!(readback.active_voices(0), Some(0));
        assert!(
            !renderer.has_live_preview(),
            "EQ still rendering after {blocks} blocks, last audible at {last_loud}"
        );
        assert!((blocks - last_loud) * BLOCK > 2 * 16_384);
        assert_eq!(renderer.position(), 0);
    }
}

#[test]
fn snare_hangover_starts_at_the_same_block_with_the_kit_muted() {
    for volume in [0.0, 0.8, 1.0] {
        let mut renderer = snare(volume, &[]);
        let readback = renderer.observe_instruments().unwrap().unwrap();
        assert!(readback.instrument_actions(0).unwrap().enqueue(8, 1, 0.9));
        let mut audio = [[0.; 2]; BLOCK];
        let mut audible = false;
        for block in 0..185 {
            assert!(
                renderer.has_live_preview(),
                "volume {volume}, block {block}"
            );
            renderer.process_live_preview(&mut audio, None);
            audible |= audio.iter().flatten().any(|s| s.abs() > 1e-5);
        }
        assert_eq!(audible, volume != 0.0);
        assert!(!renderer.has_live_preview());
    }
}
