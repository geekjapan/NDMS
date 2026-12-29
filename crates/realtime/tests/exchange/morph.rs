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
fn fusion_routing_edits_match_continuous_offline_playback_with_aux() {
    use ndms_engine::{EffectId, InsertContinuation};

    let doc = synthetic(|i| {
        [
            ((i * 17 % 73) as f32 - 36.0) / 256.0,
            ((i * 13 % 51) as f32 - 25.0) / 256.0,
        ]
    });
    let prepare = |algo: u8, resolution: u8| {
        let mut manifest = doc.manifest().clone();
        let mut key = manifest["tracks"][0].clone();
        key["mainOutput"] = json!(-1);
        manifest["tracks"].as_array_mut().unwrap().push(key);
        manifest["tracks"][0]["devices"] = json!([{
            "builtinKind":29, "sidechainSource":1, "sidechainTapPre":true,
            "params":[0.5,0.5,0.5,0,f32::from(algo)/14.0, f32::from(resolution)/2.0]
        }]);
        let mut renderer = Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap();
        renderer.enable_effect_observation();
        renderer
    };
    let mut offline = prepare(4, 0);
    let (mut control, mut audio) = connect(prepare(4, 0), FIRST);
    control.play();
    let id = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    for (revision_index, (algo, resolution, index, frames)) in [
        (4, 0, 4, 2048),
        (1, 0, 4, 256),
        (4, 0, 4, 128),
        (3, 0, 4, 2048),
        (3, 2, 5, 4608),
        (4, 2, 4, 4992),
    ]
    .into_iter()
    .enumerate()
    {
        let stamp = revision(revision_index as u64);
        if revision_index > 0 {
            let mut next = prepare(algo, resolution);
            next.seek(offline.position());
            let value = if index == 4 {
                f32::from(algo) / 14.0
            } else {
                f32::from(resolution) / 2.0
            };
            next.continue_insert_from(
                &mut offline,
                id,
                InsertContinuation::Parameter { index, value },
            );
            offline = next;
            control
                .publish_routing_edit(stamp, prepare(algo, resolution))
                .unwrap();
        }
        let expected = offline.render(frames, 227).unwrap().frames;
        let mut actual = vec![[0.0; 2]; frames];
        for block in actual.chunks_mut(128) {
            assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
            assert!(block.iter().flatten().any(|s| s.abs() > 1e-4));
        }
        let snapshot = control.snapshot();
        assert_eq!(snapshot.stamp, stamp);
        assert!(snapshot.playing && !snapshot.faulted && !snapshot.render_faulted);
        assert_eq!(snapshot.position, offline.position());
        for (i, (live, rendered)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(live, rendered, "revision {revision_index}, frame {i}");
        }
        control.reclaim();
    }
}

#[test]
fn fusion_stopped_graph_drains_the_delayed_input_without_advancing_the_transport() {
    let doc = synthetic(|_| [0.25, -0.125]);
    let prepare = |algo: u8| {
        let mut manifest = doc.manifest().clone();
        manifest["master"]["devices"] = json!([{
            "builtinKind":29, "params":[0.5,0.5,0.5,0,f32::from(algo)/14.0,1]
        }]);
        Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap()
    };
    let (mut control, mut audio) = connect(prepare(3), FIRST);
    control.play();
    let mut block = [[0.0; 2]; 128];
    for _ in 0..32 {
        audio.process(&mut block);
    }
    let sustained = block[127];
    assert!(sustained[0] > 0.1);
    control.stop_at_beat(0.25);
    audio.process(&mut []);
    control
        .publish_routing_edit(revision(1), prepare(4))
        .unwrap();
    for i in 0..256 {
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        if i < 8 {
            assert_eq!(block, [sustained; 128]);
        } else {
            assert_eq!(block, [[0.0; 2]; 128]);
        }
    }
    let snapshot = control.snapshot();
    assert_eq!(snapshot.position, 6000);
    assert!(!snapshot.playing && !snapshot.faulted && !snapshot.render_faulted);
}

#[test]
fn paused_echo_displays_scroll_while_audio_waits_for_the_next_callback() {
    const BEFORE: usize = 192 * 65;
    let doc = synthetic(|i| {
        if i < 192 || (BEFORE - 192..BEFORE + 192).contains(&i) {
            [0.5, 0.25]
        } else {
            [0.0; 2]
        }
    });
    for kind in [2, 3] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["devices"] = json!([{"builtinKind":kind}]);
        let doc = doc.with_manifest(manifest).unwrap();
        let expected = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(BEFORE + 192, 128)
            .unwrap();
        let mut live = Renderer::prepare(&doc, RATE).unwrap();
        let reader = live.observe_effects().remove(0).observer.unwrap();
        let (mut control, mut audio) = connect(live, FIRST);
        let mut scope = [0.0; 5131];
        assert_eq!(reader.read_scope(&mut scope), scope.len());
        control.play();
        let mut pcm = vec![[0.0; 2]; BEFORE + 192];
        for block in pcm[..BEFORE].chunks_mut(128) {
            assert_eq!(memory_operations(|| audio.process(block)), (0, 0));
        }
        assert_eq!(reader.read_scope(&mut scope), scope.len());
        assert!(scope[11 + 1535] > -30.0);
        assert!(scope[3083..].iter().any(|s| s.abs() > 1e-6), "kind {kind}");
        control.stop_at(BEFORE as u64);
        audio.process(&mut []);
        std::thread::sleep(std::time::Duration::from_millis(85));
        assert_eq!(reader.read_desktop_scope(&mut scope), scope.len());
        assert!(scope[11 + 1516..11 + 1536].iter().all(|&db| db == -120.0));
        assert!(scope[3083..].iter().all(|&s| s == 0.0));
        assert_eq!(control.snapshot().position, BEFORE as u64);
        assert!(!control.snapshot().playing);

        control.play();
        assert_eq!(
            memory_operations(|| audio.process(&mut pcm[BEFORE..])),
            (0, 0)
        );
        assert_eq!(reader.read_scope(&mut scope), scope.len());
        assert!(scope[11 + 1535] > -30.0);
        assert!(scope[11 + 1516..11 + 1534].iter().all(|&db| db == -120.0));
        assert_eq!(control.snapshot().position, pcm.len() as u64);
        for (i, (sample, reference)) in pcm.iter().zip(expected.frames).enumerate() {
            assert_eq!(*sample, reference, "kind {kind} frame {i}");
        }
    }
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
