// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const FRAMES: usize = 640;
const KEY_START: usize = 96;
const KEY_END: usize = 416;

fn tap(doc: &ProjectDocument, track: usize, block_size: usize) -> [[f32; 2]; FRAMES] {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut main = [[0.0; 2]; FRAMES];
    let mut tap = [[0.0; 2]; FRAMES];
    for (main, tap) in main.chunks_mut(block_size).zip(tap.chunks_mut(block_size)) {
        renderer.process_track_tap(main, track, tap).unwrap();
    }
    tap
}

#[test]
fn one_audio_signal_drives_cv_and_compressor_at_their_respective_taps() {
    // At 48 kHz the compressor's 1 ms lookahead delays both the key's meter
    // and the Utility tap by 48 frames on the ordinary path.
    check_taps(false, 0.1, 240..624);
    check_taps(true, 0.1, 128..512);
    // The C ABI clamps release to 1 ms. With explicit Main the master adds
    // 48 frames after this tap (176..624 in tools/reference/routing/cv_sidechain.py).
    check_taps(false, 1.0, 240..624);
    check_taps(true, 1.0, 128..576);
}

fn check_taps(explicit: bool, release: f32, inverted: std::ops::Range<usize>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let mut key = vec![[0.0; 2]; FRAMES];
    key[KEY_START..KEY_END].fill([0.8; 2]);
    for (name, frames) in [("key", key), ("program", vec![[0.05; 2]; FRAMES])] {
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join(format!("{name}.wav")))
        .unwrap();
    }
    let mut manifest = json!({
        "formatVersion":39,
        "tracks":[
            {"type":0,"audioClips":[{"sample":"program.wav","startBeat":0}],
             "devices":[{"builtinKind":1,"params":[-24,8,0.1,20,0,0,100,1],
                         "sidechainSource":2,"sidechainTapPre":true}]},
            {"type":0,"audioClips":[{"sample":"program.wav","startBeat":0}],
             "devices":[{"builtinKind":4}]},
            {"type":0,"audioClips":[{"sample":"key.wav","startBeat":0}],
             "modulators":[{"id":3,"kind":1,"attack":0.1,"release":release}],
             "cvLinks":[{"source":3,"targetTrack":1,"device":0,"param":7,"base":0.4}]}
        ]
    });
    if explicit {
        manifest["tracks"][2]["mainOutput"] = json!(-1);
    }
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let active = ProjectDocument::open(root).unwrap();

    let mut silent_key = manifest.clone();
    silent_key["tracks"][2]["audioClips"] = json!([]);
    let silent_key = active.with_manifest(silent_key).unwrap();
    let mut muted_key = manifest;
    muted_key["tracks"][2]["mute"] = json!(true);
    let muted_key = active.with_manifest(muted_key).unwrap();

    for block_size in [64, 128] {
        let compressed = tap(&active, 0, block_size);
        let cv = tap(&active, 1, block_size);
        let dry_compressor = tap(&silent_key, 0, block_size);
        let dry_cv = tap(&silent_key, 1, block_size);
        assert_eq!(dry_compressor[200], [0.05; 2]);
        assert_eq!(dry_cv[200], [0.05; 2]);

        // Nota reads acyclic keys from this span and the Envelope Follower reads the previous span.
        let onset = compressed
            .iter()
            .zip(&dry_compressor)
            .position(|(wet, dry)| wet != dry);
        assert_eq!(onset, Some(KEY_START));
        assert!(compressed[127][0] < dry_compressor[127][0] / 2.0);
        for (frame, sample) in cv.iter().enumerate() {
            let expected_left = if inverted.contains(&frame) {
                -dry_cv[frame][0]
            } else {
                dry_cv[frame][0]
            };
            assert_eq!(*sample, [expected_left, dry_cv[frame][1]], "frame {frame}");
        }

        assert!(
            tap(&muted_key, 0, block_size) == compressed,
            "pre-fader key changed when muted"
        );
        assert!(
            tap(&muted_key, 1, block_size) == dry_cv,
            "post-fader CV followed a muted key"
        );
    }
}
