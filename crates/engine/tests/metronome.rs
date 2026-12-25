// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{ClickDestination, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;

fn click(frame: usize, hz: f64) -> f32 {
    let length = 1440.0_f32;
    (std::f64::consts::TAU * hz * frame as f64 / f64::from(RATE)).sin() as f32
        * ((length - frame as f32) / length)
        * 0.5
}

#[test]
fn click_enters_main_before_master_and_cue_without_master() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120,"metronomeOn":true,"masterVolume":0.5},
            "mixer":{"cueVolume":0.25},
            "master":{"devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,0,1]}]}
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert!(renderer.set_click_output(ClickDestination::Both, 0.4));
    assert_eq!(renderer.duration_frames(), 0);
    let mut main = [[0.0; 2]; 128];
    let mut cue = [[0.0; 2]; 128];
    renderer.process_with_cue(&mut main, &mut cue).unwrap();
    for (i, (&[left, right], &[cue_l, cue_r])) in main.iter().zip(&cue).enumerate() {
        let expected = click(i, 1500.0) * 0.4;
        assert!((left + expected * 0.5).abs() < 1e-7);
        assert!((right - expected * 0.5).abs() < 1e-7);
        assert!((cue_l - expected * 0.25).abs() < 1e-7);
        assert_eq!(cue_l, cue_r);
    }
    renderer.seek(12_000);
    renderer.process_with_cue(&mut main, &mut cue).unwrap();
    assert_eq!(main, [[0.0; 2]; 128]);
    assert_eq!(cue, [[0.0; 2]; 128]);
}

#[test]
fn click_respects_meter_accents_and_block_partitioning() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120,"metronomeOn":true,"meterMarkers":[
                {"bar":0,"numerator":4,"denominator":4,"clickCount":4,"clickAccents":18}
            ]}
        }))
        .unwrap();
    let frames = 48_128;
    let a = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(frames, 29)
        .unwrap();
    let b = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(frames, 1024)
        .unwrap();
    assert_eq!(a.frames, b.frames);
    assert!((a.frames[1][0] - click(1, 1500.0)).abs() < 1e-7);
    assert_eq!(a.frames[24_001], [0.0; 2]);
    assert!((a.frames[48_001][0] - click(1, 1000.0)).abs() < 1e-7);
}
