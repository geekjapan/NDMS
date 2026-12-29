// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_project::PreparedAudio;

fn synthetic(mut fill: impl FnMut(usize) -> [f32; 2]) -> ProjectDocument {
    let mut pcm = silent().render(32_768, 128).unwrap();
    for (i, frame) in pcm.frames.iter_mut().enumerate() {
        *frame = fill(i);
    }
    let asset = PreparedAudio::stage(pcm.into(), 2).unwrap();
    let manifest = json!({"formatVersion":39,"tracks":[{
        "type":0, "volume":1, "audioClips":[{"sample":asset.path(),"startBeat":0}]
    }]});
    ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap()
        .with_manifest(manifest)
        .unwrap()
}

#[test]
fn chamber_live_graph_keeps_the_old_tail_and_hands_the_impulse_to_the_new_ir() {
    let doc = synthetic(|i| if i == 128 { [0.75, 0.0] } else { [0.0; 2] });
    for master in [false, true] {
        let prepare = |sign: f32| {
            let mut ir = b"CHMB".to_vec();
            for word in [1, 1, 0, 48_000_f32.to_bits(), 1, 4096] {
                ir.extend(word.to_le_bytes());
            }
            for i in 0..4096 {
                let tap = if matches!(i, 0 | 1100 | 3600) {
                    sign
                } else {
                    0.0
                };
                ir.extend(tap.to_le_bytes());
            }
            let (doc, state) = doc.with_plugin_state(&ir).unwrap();
            let mut manifest = doc.manifest().clone();
            let strip = if master {
                &mut manifest["master"]
            } else {
                &mut manifest["tracks"][0]
            };
            strip["devices"] = json!([{
                "builtinKind":20, "params":[0,1,1,0,0,0,1,0,1,0,0.5,0], "state":state
            }]);
            let mut renderer =
                Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap();
            renderer.enable_effect_observation();
            renderer
        };
        for (stopped, same_insert) in [(false, true), (true, true), (false, false)] {
            let (mut control, mut audio) = connect(prepare(-1.0), FIRST);
            control.play();
            let mut output = [[0.0; 2]; 4096];
            audio.process(&mut output[..256]);
            assert!(output[128][0] > 0.1);
            if stopped {
                control.stop_at_beat(0.25);
                audio.process(&mut []);
            }
            if same_insert {
                control
                    .publish_routing_edit(revision(1), prepare(1.0))
                    .unwrap();
            } else {
                control.publish(revision(1), prepare(1.0)).unwrap();
            }
            for block in output[256..].chunks_mut(128) {
                assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
            }
            if !same_insert {
                assert!(output[256..].iter().all(|frame| *frame == [0.0; 2]));
                continue;
            }
            assert!(
                output[1228][0] < -0.01,
                "old tap {:?}, stopped {stopped}, master {master}",
                output[1228]
            );
            assert!(
                output[3728][0] > 0.01,
                "new tap {:?}, stopped {stopped}, master {master}",
                output[3728]
            );
            assert_eq!(
                control.snapshot().position,
                if stopped { 6000 } else { 4096 }
            );
            assert_eq!(control.snapshot().playing, !stopped);
        }
    }
}
