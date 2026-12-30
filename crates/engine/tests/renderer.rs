// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::PathBuf};

use ndms_engine::{GraphMap, RenderError, Renderer};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FRAMES: usize = 8_192;
const GOLDEN: &[u8] = include_bytes!("../../../tests/reference/offline128.f32le");

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference")
}

fn reference() -> ProjectDocument {
    ProjectDocument::open(&fixture().join("source.nota")).unwrap()
}

fn variant(change: impl FnOnce(&mut Value)) -> ProjectDocument {
    let doc = reference();
    let mut manifest = doc.manifest().clone();
    change(&mut manifest);
    doc.with_manifest(manifest).unwrap()
}

fn golden() -> Vec<[f32; 2]> {
    GOLDEN
        .chunks_exact(8)
        .map(|bytes| {
            [
                f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                f32::from_le_bytes(bytes[4..].try_into().unwrap()),
            ]
        })
        .collect()
}

fn assert_pcm(actual: &[[f32; 2]], expected: &[[f32; 2]]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        for channel in 0..2 {
            assert!(
                actual[channel].is_finite() && (actual[channel] - expected[channel]).abs() <= 1e-6,
                "frame {index}, channel {channel}: {} != {}",
                actual[channel],
                expected[channel]
            );
        }
    }
}

fn peaks(frames: &[[f32; 2]]) -> [usize; 2] {
    [0, 1].map(|channel| {
        frames
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a[channel].abs().total_cmp(&b[channel].abs()))
            .unwrap()
            .0
    })
}

#[test]
fn reference_pcm_matches_at_all_block_sizes_through_both_entry_points() {
    let org = reference();
    let golden = golden();
    let mut renderer = Renderer::prepare(&org, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 4_800);
    for block_size in [64, 128, 512] {
        renderer.seek(0);
        let offline = renderer.render(FRAMES, block_size).unwrap();
        assert_eq!(offline.sample_rate, RATE);
        assert_eq!(renderer.position(), FRAMES as u64);
        assert_pcm(&offline.frames, &golden);
        assert_eq!(peaks(&offline.frames), [257, 513]);
        assert!(offline.frames[257][0] > 0.0);
        assert!(offline.frames[513][1] < 0.0);

        renderer.seek(0);
        let mut buffered = vec![[f32::NAN; 2]; FRAMES];
        for block in buffered.chunks_mut(block_size) {
            renderer.process(block);
        }
        assert_eq!(buffered, offline.frames);
        assert!(buffered[4_800..].iter().all(|&frame| frame == [0.0; 2]));
    }
}

#[test]
fn pre_v17_audio_defaults_to_active_and_integer_wav_matches() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("legacy.nota");
    fs::create_dir_all(project.join("samples")).unwrap();
    fs::copy(
        fixture().join("impulse.wav"),
        project.join("samples/impulse.wav"),
    )
    .unwrap();
    let document = reference();
    let mut manifest = document.manifest().clone();
    manifest["formatVersion"] = json!(16);
    manifest.as_object_mut().unwrap().remove("mixer");
    let clip = manifest["tracks"][0]["audioClips"][0]
        .as_object_mut()
        .unwrap();
    clip.remove("active");
    clip.insert("sample".into(), json!("samples/impulse.wav"));
    fs::write(project.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&project).unwrap();
    assert_eq!(doc.original_version(), 16);
    assert_eq!(doc.manifest()["mixer"]["panLawLegacy"], true);
    let output = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &golden());
}

#[test]
fn zero_fader_and_inactive_clip_preserve_the_arrangement_end() {
    for doc in [
        variant(|m| m["tracks"][0]["volume"] = json!(0)),
        variant(|m| m["tracks"][0]["audioClips"][0]["active"] = json!(false)),
    ] {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        assert_eq!(renderer.duration_frames(), 4_800);
        renderer.seek(200);
        let mut output = [[1.0; 2]; 512];
        renderer.process(&mut output);
        assert_eq!(output, [[0.0; 2]; 512]);
        assert_eq!(renderer.position(), 712);
    }
}

#[test]
fn inactive_trimmed_clip_keeps_its_delayed_end_without_playing() {
    let doc = variant(|m| {
        let clip = &mut m["tracks"][0]["audioClips"][0];
        clip["active"] = json!(false);
        clip["startBeat"] = json!(1);
        clip["lengthFrames"] = json!(2_750);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 26_750);
    let rendered = renderer.render(32_768, 128).unwrap();
    assert!(rendered.frames.iter().all(|&frame| frame == [0.0; 2]));
}

#[test]
fn hard_left_balance_and_stereo_apply_distinct_native_matrices() {
    let mut expected = vec![[0.0; 2]; FRAMES];
    expected[257][0] = 0.25;
    for law in ["balance", "stereo"] {
        let doc = variant(|m| {
            m["tracks"][0]["pan"] = json!(-1);
            m["mixer"]["panLaw"] = json!(law);
        });
        if law == "stereo" {
            expected[257][0] = 0.125;
            expected[513][0] = -0.0625;
        }
        let output = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(FRAMES, 128)
            .unwrap();
        assert_pcm(&output.frames, &expected);
    }
}

#[test]
fn one_beat_delay_preserves_shifted_golden_and_seek_resumes_at_exact_frame() {
    let doc = variant(|m| m["tracks"][0]["audioClips"][0]["startBeat"] = json!(1));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 28_800);
    let output = renderer.render(32_768, 128).unwrap();
    assert_eq!(peaks(&output.frames), [24_257, 24_513]);
    assert!(
        output.frames[..24_000]
            .iter()
            .all(|&frame| frame == [0.0; 2])
    );
    assert_pcm(&output.frames[24_000..32_192], &golden());
    assert!(
        output.frames[32_192..]
            .iter()
            .all(|&frame| frame == [0.0; 2])
    );
    renderer.seek(24_250);
    let mut block = [[f32::NAN; 2]; 512];
    renderer.process(&mut block);
    assert_eq!(block, output.frames[24_250..24_762]);
}

#[test]
fn trims_source_frames_and_reuses_decoded_pcm_at_other_sample_rates() {
    let doc = variant(|m| {
        m["tracks"][0]["pan"] = json!(-1);
        let clip = &mut m["tracks"][0]["audioClips"][0];
        clip["sourceOffsetFrames"] = json!(100);
        clip["startBeat"] = json!(0.5);
        clip["lengthFrames"] = json!(400);
    });
    let mut renderer = Renderer::prepare(&doc, RATE * 2).unwrap();
    assert_eq!(renderer.sample_rate(), 96_000.0);
    assert_eq!(renderer.duration_frames(), 24_800);
    renderer.seek(24_000);
    let output = renderer.render(1_024, 127).unwrap();
    let mut expected = [[0.0; 2]; 1_024];
    expected[313][0] = 0.125;
    expected[314][0] = 0.25;
    expected[315][0] = 0.125;
    assert_pcm(&output.frames, &expected);
}

#[test]
fn tempo_lane_and_fractional_clip_start_use_the_same_sample_clock() {
    let doc = variant(|m| {
        m["master"]["automation"] = json!([{"target": 6, "points": [{"beat": 0, "value": 60}]}]);
        m["tracks"][0]["pan"] = json!(-1);
        let clip = &mut m["tracks"][0]["audioClips"][0];
        clip["startBeat"] = json!(1.0 + 0.25 / f64::from(RATE));
        clip["sourceOffsetFrames"] = json!(100.5);
        clip["lengthFrames"] = json!(1024);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 49_025);
    renderer.seek(48_000);
    let output = renderer.render(1_025, 127).unwrap();
    let mut expected = [[0.0; 2]; 1_025];
    expected[156][0] = 0.0625;
    expected[157][0] = 0.1875;
    assert_pcm(&output.frames, &expected);
}

#[test]
fn mixes_plain_tracks_and_respects_master_gain_mute_and_solo() {
    let doc = variant(|m| {
        let tracks = m["tracks"].as_array_mut().unwrap();
        let mut right = tracks[0].clone();
        tracks[0]["pan"] = json!(-1);
        tracks[0]["audioClips"][0]["gain"] = json!(0.5);
        right["pan"] = json!(1);
        right["volume"] = json!(0.25);
        tracks.push(right);
        m["transport"]["masterVolume"] = json!(0.5);
    });
    let mut expected = vec![[0.0; 2]; FRAMES];
    expected[257][0] = 0.0625;
    expected[513][1] = -0.03125;
    let output = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut muted = doc.manifest().clone();
    muted["tracks"][0]["mute"] = json!(true);
    let muted = doc.with_manifest(muted).unwrap();
    expected[257][0] = 0.0;
    let output = Renderer::prepare(&muted, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut solo = doc.manifest().clone();
    solo["tracks"][1]["solo"] = json!(true);
    solo["tracks"][1]["mute"] = json!(true);
    let solo = doc.with_manifest(solo).unwrap();
    let output = Renderer::prepare(&solo, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut pan = solo.manifest().clone();
    pan["master"]["pan"] = json!(-1);
    let pan = solo.with_manifest(pan).unwrap();
    let output = Renderer::prepare(&pan, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &vec![[0.0; 2]; FRAMES]);
}

#[test]
fn unsupported_devices_and_missing_samples_fail_preparation() {
    let active = variant(|m| m["tracks"][0]["devices"] = json!([{"builtinKind": 99}]));
    let error = Renderer::prepare(&active, RATE).unwrap_err();
    assert!(matches!(error, RenderError::Unsupported { .. }));
    assert!(error.to_string().contains("99"));

    let bypassed = variant(|m| {
        m["tracks"][0]["devices"] = json!([{"builtinKind": 4, "bypassed": true}]);
    });
    let output = Renderer::prepare(&bypassed, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &golden());

    let missing = variant(|m| {
        m["tracks"][0]["audioClips"][0]["sample"] = json!("samples/missing.wav");
    });
    let error = Renderer::prepare(&missing, RATE).unwrap_err();
    assert!(matches!(error, RenderError::SampleReference { .. }));
    assert!(error.to_string().contains("samples/missing.wav"));
}

#[test]
fn silent_empty_renderer_validates_rate_and_block_size() {
    let doc = ProjectDocument::new();
    assert!(matches!(
        Renderer::prepare(&doc, 0),
        Err(RenderError::InvalidSampleRate)
    ));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 0);
    assert!(matches!(
        renderer.render(8, 0),
        Err(RenderError::InvalidBlockSize)
    ));
    assert_eq!(renderer.position(), 0);
    renderer.seek(u64::MAX - 1);
    let mut output = [[1.0; 2]; 3];
    renderer.process(&mut output);
    assert_eq!(output, [[0.0; 2]; 3]);
    assert_eq!(renderer.position(), u64::MAX);
}

#[test]
fn routes_audio_into_group_prefader_return_and_independent_cue() {
    let doc = variant(|manifest| {
        let tracks = manifest["tracks"].as_array_mut().unwrap();
        tracks[0]["groupId"] = json!(1);
        tracks[0]["volume"] = json!(0);
        tracks[0]["sends"] = json!([1]);
        tracks[0]["sendPre"] = json!([true]);
        tracks[0]["cue"] = json!(true);
        tracks.push(json!({"type": 3, "volume": 0.5}));
        tracks.push(json!({"type": 2, "returnIndex": 0, "pan": -1}));
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 0);
    assert_eq!(renderer.cue_latency(), 0);
    let mut main = [[f32::NAN; 2]; 1_024];
    let mut cue = [[f32::NAN; 2]; 1_024];
    renderer.process_with_cue(&mut main, &mut cue).unwrap();
    let mut expected_cue = [[0.0; 2]; 1_024];
    let mut expected_main = expected_cue;
    expected_main[257][0] = 0.5;
    expected_cue[257][0] = 0.5;
    expected_cue[513][1] = -0.25;
    assert_pcm(&main, &expected_main);
    assert_pcm(&cue, &expected_cue);
}

#[test]
fn tap_and_frozen_override_keep_faders_and_routing() {
    use ndms_engine::{MixTarget, NodeId};
    use ndms_media::Audio;
    use std::sync::Arc;

    let mut renderer = Renderer::prepare(&reference(), RATE).unwrap();
    let mut main = [[0.0; 2]; 1_024];
    let mut tap = [[0.0; 2]; 1_024];
    renderer.process_track_tap(&mut main, 0, &mut tap).unwrap();
    assert_pcm(&main, &golden()[..1_024]);
    assert_eq!(tap[257], [0.5, 0.0]);
    assert_eq!(tap[513], [0.0, -0.25]);

    let original = variant(|manifest| {
        manifest["tracks"][0]["devices"] = json!([{"builtinKind": 99}]);
        manifest["tracks"][0]["mainOutput"] = json!(-1);
        manifest["tracks"][0]["cue"] = json!(true);
    });
    let audio = Arc::new(Audio {
        frames: tap.to_vec(),
        sample_rate: RATE,
    });
    let mut renderer = Renderer::prepare_frozen(&original, RATE, 0, Arc::clone(&audio)).unwrap();
    let mut cue = [[0.0; 2]; 1_024];
    renderer.process_with_cue(&mut main, &mut cue).unwrap();
    assert_eq!(main, [[0.0; 2]; 1_024]);
    assert_eq!(cue, tap);
    assert_eq!(renderer.duration_frames(), 1_024);

    let mut renderer = Renderer::prepare_frozen(&reference(), RATE, 0, audio).unwrap();
    let target = MixTarget::Volume(NodeId::Track(0));
    renderer.set_mix_override(target, 0.0).unwrap();
    renderer.process(&mut main);
    assert_eq!(main, [[0.0; 2]; 1_024]);
    renderer.resume_mix_automation(target).unwrap();
    renderer.seek(0);
    renderer.process(&mut main);
    assert_pcm(&main, &golden()[..1_024]);
}

#[test]
fn arrangement_note_passes_through_midi_effect_to_pinned_synth() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("synth.nota");
    fs::create_dir_all(project.join("plugin-states")).unwrap();
    fs::write(
        project.join("plugin-states/synth.bin"),
        include_bytes!("../../instruments/tests/reference/synth.bin"),
    )
    .unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [{
            "type": 1,
            "pan": 0,
            "volume": 1,
            "midiEffects": [{"kind": 4, "params": [1,90.0/126.0,0,0,2,1,0,0,0]}],
            "instrument": {"kind": 0, "state": "plugin-states/synth.bin"},
            "midiClips": [{
                "startBeat": 0,
                "lengthBeats": 1024.0/24_000.0,
                "notes": [{"pitch": 69, "start": 17.0/24_000.0, "length": 256.0/24_000.0, "velocity": 1}]
            }]
        }]
    });
    fs::write(project.join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(&project).unwrap();
    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    let native = include_bytes!("../../instruments/tests/reference/synth.f32le");
    let expected: Vec<_> = native
        .chunks_exact(8)
        .map(|frame| {
            [
                f32::from_le_bytes(frame[..4].try_into().unwrap()),
                f32::from_le_bytes(frame[4..].try_into().unwrap()),
            ]
        })
        .collect();
    let expected_main: Vec<_> = expected
        .iter()
        .map(|frame| frame.map(|sample| sample * std::f32::consts::FRAC_1_SQRT_2))
        .collect();
    for block_size in [64, 127, 512] {
        renderer.seek(0);
        let mut tap = vec![[0.0; 2]; expected.len()];
        let mut main = vec![[0.0; 2]; expected.len()];
        for (tap, main) in tap.chunks_mut(block_size).zip(main.chunks_mut(block_size)) {
            renderer.process_track_tap(main, 0, tap).unwrap();
        }
        assert_pcm(&tap, &expected);
        assert_pcm(&main, &expected_main);
    }
}

fn midi_session_project(with_loop: bool) -> ProjectDocument {
    let empty = ProjectDocument::new();
    empty.with_manifest(json!({
        "formatVersion": 39,
        "transport": {"bpm": 120, "loopOn": with_loop, "loopStart":120.0/24_000.0, "loopEnd":240.0/24_000.0},
        "sceneCount": 2,
        "session": {"launchQuant": 1, "follow": false, "scenes": [
            {"index":0,"tempo":60}, {"index":1,"tempo":90}
        ]},
        "tracks": [{
            "type": 1,
            "midiClips": [{"startBeat":0,"lengthBeats":2,"notes":[
                {"pitch":60,"start":0,"length":1.5,"velocity":0.7}
            ]}],
            "sessionSlots": [{"scene":0,"lengthBeats":1,"loop":true,"notes":[
                {"pitch":69,"start":0,"length":0.25,"velocity":0.7}
            ]}, {"scene":1,"lengthBeats":1,"loop":true,"notes":[
                {"pitch":73,"start":0,"length":0.25,"velocity":0.7}
            ]}]
        }]
    })).unwrap()
}

#[test]
fn session_commits_only_uncancelled_scene_and_returns_to_chased_arrangement() {
    use ndms_engine::{SceneError, SessionTransition};

    let mut renderer = Renderer::prepare(&midi_session_project(false), RATE).unwrap();
    renderer.process(&mut [[0.0; 2]; 64]);
    assert_eq!(renderer.queue_scene(0).unwrap(), 24_000);
    assert_eq!(renderer.pending_scene_frame(), Some(24_000));
    assert_eq!(renderer.queue_scene(9), Err(SceneError::InvalidScene(9)));
    assert_eq!(renderer.pending_scene(), Some(0));
    assert!(renderer.cancel_scene());

    let mut transitions = Vec::new();
    renderer.process_with_session_changes(&mut vec![[0.0; 2]; 23_936], |x| transitions.push(x));
    assert!(transitions.is_empty());
    assert_eq!(renderer.session_bpm(), 120.0);
    assert_eq!(renderer.queue_scene(0).unwrap(), 24_000);
    let mut main = [[0.0; 2]; 128];
    renderer.process_with_session_changes(&mut main, |x| transitions.push(x));
    assert_eq!(renderer.active_scene(), Some(0));
    assert_eq!(renderer.active_slot(0), Some(0));
    assert_eq!(renderer.session_bpm(), 60.0);
    assert_eq!(
        transitions,
        [SessionTransition {
            track: 0,
            scene: 0,
            frame: 24_000,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        }]
    );
    assert!(main.iter().any(|sample| *sample != [0.0; 2]));

    renderer.return_to_arrangement_with_session_changes(|x| transitions.push(x));
    assert_eq!(renderer.active_slot(0), None);
    assert_eq!(renderer.active_scene(), None);
    renderer.process_with_session_changes(&mut main, |x| transitions.push(x));
    assert_eq!(transitions.len(), 2);
    assert_eq!(
        transitions[1],
        SessionTransition {
            track: 0,
            scene: 0,
            frame: 24_128,
            started: false,
            capture: None,
        }
    );
    assert_eq!(renderer.session_bpm(), 60.0);
    assert!(main.iter().any(|sample| *sample != [0.0; 2]));
}

/// Nota ea4778c2 keeps one signature that a scene and an edit both set
/// (session/EngineSessionScenes.cpp 379, core/EngineTransport.cpp 184).
#[test]
fn the_later_of_a_scene_and_a_signature_edit_counts() {
    let project = |numerator: u32, name: &str| {
        let mut manifest = midi_session_project(false).manifest().clone();
        manifest["transport"]["timeSigNumerator"] = json!(numerator);
        manifest["transport"]["timeSigDenominator"] = json!(4);
        manifest["session"]["scenes"][0]["sigNum"] = json!(3);
        manifest["session"]["scenes"][0]["sigDen"] = json!(4);
        manifest["tracks"][0]["name"] = json!(name);
        midi_session_project(false).with_manifest(manifest).unwrap()
    };
    let before = project(4, "Before");
    for (saved, edited, meter) in [
        // An edit that was made before the launch says nothing about the signature.
        (&before, project(4, "After"), Some(3)),
        // The project keeps the scene's signature, and then the user sets another one. That may
        // be the one the playing graph was prepared with.
        (&project(3, "Before"), project(5, "Before"), None),
        (&project(3, "Before"), project(4, "Before"), None),
    ] {
        let mut playing = Renderer::prepare(&before, RATE).unwrap();
        playing.queue_scene(0).unwrap();
        playing.process(&mut [[0.0; 2]; 128]);
        assert_eq!(playing.session_meter().unwrap().numerator, 3);
        let mut next = Renderer::prepare(&edited, RATE).unwrap();
        assert!(next.continue_from(&mut playing, &GraphMap::in_place(saved, &edited)));
        assert_eq!(next.active_scene(), Some(0));
        assert_eq!(next.session_meter().map(|meter| meter.numerator), meter);
    }
}

#[test]
fn slot_queue_seek_and_cancel_have_exact_transition_frames() {
    use ndms_engine::SessionTransition;

    let mut renderer = Renderer::prepare(&midi_session_project(false), RATE).unwrap();
    let mut transitions = Vec::new();
    assert_eq!(renderer.queue_slot(0, 1).unwrap(), 0);
    assert_eq!(renderer.pending_slot(0), Some(1));
    assert!(renderer.cancel_slot(0));
    assert_eq!(renderer.queue_slot(0, 0).unwrap(), 0);
    let mut block = [[0.0; 2]; 128];
    renderer.process_with_session_changes(&mut block, |x| transitions.push(x));
    assert_eq!(renderer.active_slot(0), Some(0));
    assert_eq!(renderer.session_bpm(), 120.0);
    renderer.seek_with_session_changes(10_000, |x| transitions.push(x));
    assert_eq!(renderer.active_slot(0), None);
    renderer.process_with_session_changes(&mut block, |x| transitions.push(x));
    assert_eq!(
        transitions,
        [
            SessionTransition {
                track: 0,
                scene: 0,
                frame: 0,
                started: true,
                capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
            },
            SessionTransition {
                track: 0,
                scene: 0,
                frame: 128,
                started: false,
                capture: None,
            },
        ]
    );
    assert!(block.iter().any(|sample| *sample != [0.0; 2]));

    renderer.seek(40_000);
    renderer.process(&mut block);
    assert_eq!(block, [[0.0; 2]; 128]);
}

#[test]
fn rolling_seek_keeps_session_launches_and_playing_slot_phase() {
    let doc = midi_session_project(false);
    let mut manifest = doc.manifest().clone();
    manifest["session"]["scenes"][0] = json!({"index": 0});
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    renderer.seek(12_000);
    assert_eq!(
        renderer.queue_scene_with_arrangement(0, false).unwrap(),
        24_000
    );

    renderer.seek_while_playing(30_000, |_| panic!("queued scene stopped on seek"));
    assert_eq!(renderer.pending_scene_frame(), Some(48_000));
    renderer.seek_while_playing(0, |_| panic!("queued scene stopped on seek"));
    assert_eq!(renderer.pending_scene_frame(), Some(0));
    renderer.process(&mut [[0.0; 2]; 128]);

    assert_eq!(renderer.active_slot(0), Some(0));
    let phase = renderer.active_slot_position(0).unwrap();
    renderer.seek_while_playing(20_000, |_| panic!("active slot stopped on seek"));
    assert_eq!(renderer.active_slot(0), Some(0));
    assert!((renderer.active_slot_position(0).unwrap() - phase).abs() < 1e-9);
    assert!(!renderer.arrangement_active());
}

#[test]
fn arrangement_loop_restarts_crossing_notes_without_partition_drift() {
    let doc = midi_session_project(true);
    // A scene that sets a tempo starts inside the loop as well (EngineSession.cpp 238-298).
    let mut launched = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(launched.queue_scene(0), Ok(0));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut joined = [[0.0; 2]; 600];
    renderer.process(&mut joined);
    assert_eq!(renderer.position(), 120);
    // Retrigger crossing notes at the seam while retaining the previous voice's release tail.
    let mut linear = doc.manifest().clone();
    linear["transport"]["loopOn"] = json!(false);
    linear["tracks"][0]["midiClips"][0]["notes"] = json!([
        {"pitch":60,"start":0,"length":240.0/24_000.0,"velocity":0.7},
        {"pitch":60,"start":240.0/24_000.0,"length":120.0/24_000.0,"velocity":0.7},
        {"pitch":60,"start":360.0/24_000.0,"length":120.0/24_000.0,"velocity":0.7},
        {"pitch":60,"start":480.0/24_000.0,"length":120.0/24_000.0,"velocity":0.7}
    ]);
    let mut explicit = Renderer::prepare(&doc.with_manifest(linear).unwrap(), RATE).unwrap();
    let mut expected = [[0.0; 2]; 600];
    explicit.process(&mut expected);
    // Nota fades Main over 72 frames on each side of a seam, multiplying down then up
    // (RenderBlockLoop.cpp 81-86, 650-660).
    let gain = |distance: usize| {
        (0.5 - 0.5 * (std::f64::consts::PI * distance as f64 / 73.0).cos()) as f32
    };
    for (index, frame) in expected.iter_mut().enumerate() {
        let (since, until) = (index % 120, 120 - index % 120);
        if index >= 120 && until <= 72 {
            *frame = frame.map(|sample| sample * gain(until));
        }
        if index >= 240 && since < 72 {
            *frame = frame.map(|sample| sample * gain(since + 1));
        }
    }
    assert_eq!(joined, expected);
    assert!(joined[240..360].iter().any(|&frame| frame != [0.0; 2]));

    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut partitioned = [[0.0; 2]; 600];
    for block in partitioned.chunks_mut(53) {
        renderer.process(block);
    }
    assert_eq!(joined, partitioned);
    renderer.seek(250);
    renderer.process(&mut partitioned[..20]);
    assert_eq!(renderer.position(), 270);
}

#[test]
fn authored_split_join_plays_only_when_active_edges_still_meet() {
    use ndms_media::Audio;
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("split.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    let mut source = vec![[0.0; 2]; 2_000];
    source[1_000] = [0.5, 0.0];
    Audio {
        sample_rate: RATE,
        frames: source,
    }
    .write_wav(&bundle.join("samples/split.wav"))
    .unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "tracks": [{"pan":-1, "audioClips":[
            {"sample":"samples/split.wav", "lengthFrames":1000, "joinedEdges":2},
            {"sample":"samples/split.wav", "sourceOffsetFrames":1000, "startBeat":1000.0/24_000.0, "joinedEdges":1}
        ]}]
    });
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&bundle).unwrap();

    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, RATE)
            .unwrap()
            .render(1_100, 127)
            .unwrap()
    };
    assert_eq!(render(&doc).frames[1_000], [0.5, 0.0]);
    for property in [("active", json!(false)), ("lengthFrames", json!(900))] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["audioClips"][0][property.0] = property.1;
        let changed = doc.with_manifest(manifest).unwrap();
        assert_eq!(render(&changed).frames[1_000], [0.0; 2]);
    }
}

#[test]
fn audio_session_repeats_local_pcm_and_stops_when_launched_from_stopped() {
    use ndms_engine::SessionTransition;

    let doc = variant(|manifest| {
        manifest["session"]["launchQuant"] = json!(0);
        let track = &mut manifest["tracks"][0];
        let clip = track["audioClips"][0].clone();
        track["sessionSlots"] =
            json!([{"scene":0, "loop":true, "lengthBeats":0.03125, "audio":clip}]);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert!(renderer.session_audio_available());
    assert_eq!(
        renderer.queue_slot_with_arrangement(0, 0, false).unwrap(),
        0
    );
    let mut output = [[0.0; 2]; 1_500];
    let mut events = Vec::new();
    for block in output.chunks_mut(127) {
        renderer.process_with_session_changes(block, |event| events.push(event));
    }
    let golden = golden();
    assert_pcm(&output[..750], &golden[..750]);
    assert_pcm(&output[750..], &golden[..750]);
    assert_eq!(
        events[0],
        SessionTransition {
            track: 0,
            scene: 0,
            frame: 0,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        }
    );
    assert_eq!(renderer.active_slot(0), Some(0));
    assert_eq!(renderer.stop_slot(0).unwrap(), 1_500);
    let mut next = [[1.0; 2]; 64];
    renderer.process_with_session_changes(&mut next, |event| events.push(event));
    assert_eq!(next, [[0.0; 2]; 64]);
    assert_eq!(renderer.active_slot(0), None);
    assert_eq!(
        events.last(),
        Some(&SessionTransition {
            track: 0,
            scene: 0,
            frame: 1_500,
            started: false,
            capture: None,
        })
    );
}

#[test]
fn audio_slots_keep_their_own_loop_while_the_song_loops() {
    // RenderBlockLoop.cpp:541-553 wraps the transport only. RenderSessionAndMonitor.cpp:162-243
    // advances every slot on its own localBeats.
    let project = |song_loop: bool, slots: bool| {
        variant(|manifest| {
            manifest["transport"]["loopOn"] = json!(song_loop);
            manifest["transport"]["loopStart"] = json!(100.0 / 24_000.0);
            manifest["transport"]["loopEnd"] = json!(600.0 / 24_000.0);
            manifest["session"]["launchQuant"] = json!(0);
            let track = &mut manifest["tracks"][0];
            let clip = track["audioClips"][0].clone();
            if slots {
                track["sessionSlots"] =
                    json!([{"scene":0, "loop":true, "lengthBeats":0.03125, "audio":clip}]);
            } else {
                track["armed"] = json!(true);
            }
        })
    };
    let play = |song_loop, block| {
        let mut renderer = Renderer::prepare(&project(song_loop, true), RATE).unwrap();
        assert_eq!(renderer.queue_slot_immediate(0, 0), Ok(0));
        let mut output = vec![[0.0; 2]; 3_000];
        for block in output.chunks_mut(block) {
            renderer.process(block);
        }
        assert_eq!(renderer.active_slot(0), Some(0));
        (output, renderer.position())
    };
    let (straight, end) = play(false, 127);
    assert_eq!(end, 3_000);
    assert!(peaks(&straight[2_250..])[0] == 257);
    for block in [64, 127, 1_000] {
        let (looped, end) = play(true, block);
        assert_eq!(end, 500, "block {block}");
        assert_pcm(&looped, &straight);
    }

    // A rolling seek moves the song under the slot in the same way.
    let mut renderer = Renderer::prepare(&project(false, true), RATE).unwrap();
    assert_eq!(renderer.queue_slot_immediate(0, 0), Ok(0));
    let mut sought = vec![[0.0; 2]; 3_000];
    for (block, frame) in sought.chunks_mut(1_000).zip([5, 40, 9_000]) {
        renderer.process(block);
        renderer.seek_while_playing(frame, |_| panic!("the slot stopped on seek"));
    }
    assert_pcm(&sought, &straight);

    // An armed input offers the same clock, so its first take starts inside a song loop too.
    let mut armed = Renderer::prepare(&project(true, false), RATE).unwrap();
    assert!(armed.session_available());
    let mut arrangement = vec![[0.0; 2]; 1_100];
    armed.process(&mut arrangement);
    let golden = golden();
    assert_pcm(&arrangement[..600], &golden[..600]);
    assert_pcm(&arrangement[600..], &golden[100..600]);
}

#[test]
fn a_scene_without_a_tempo_launches_while_the_song_loops() {
    // SessionOps::launchScene (EngineSession.cpp:238-291) launches every slot of the row and does
    // not look at the song loop.
    let project = |song_loop: bool| {
        let doc = midi_session_project(song_loop);
        let mut manifest = doc.manifest().clone();
        manifest["session"]["scenes"] = json!([{"index":0},{"index":1}]);
        manifest["transport"]["loopStart"] = json!(0);
        manifest["transport"]["loopEnd"] = json!(0.5);
        let mut second = manifest["tracks"][0].clone();
        second["sessionSlots"][0]["notes"][0]["pitch"] = json!(76);
        manifest["tracks"].as_array_mut().unwrap().push(second);
        doc.with_manifest(manifest).unwrap()
    };
    let play = |song_loop, whole_row, block| {
        let mut renderer = Renderer::prepare(&project(song_loop), RATE).unwrap();
        let mut output = vec![[0.0; 2]; 40_000];
        renderer.process(&mut output[..6_000]);
        // The next quantum is one beat away. The song wraps after half a beat.
        if whole_row {
            assert_eq!(renderer.queue_scene(0), Ok(24_000));
        } else {
            for track in 0..2 {
                assert_eq!(renderer.queue_slot(track, 0), Ok(24_000));
            }
        }
        for block in output[6_000..].chunks_mut(block) {
            renderer.process(block);
        }
        assert_eq!(renderer.active_slot(0), Some(0));
        assert_eq!(renderer.active_slot(1), Some(0));
        output
    };
    let slots = play(true, false, 512);
    assert!(slots[12_000..].iter().any(|frame| *frame != [0.0; 2]));
    for block in [512, 333, 34_000] {
        assert_eq!(play(true, true, block), slots, "block {block}");
    }
    assert_ne!(play(false, true, 512), slots);
}

#[test]
fn meters_observe_post_fader_main_and_tracks_with_independent_cue() {
    use ndms_engine::NodeId;

    let doc = variant(|m| {
        let tracks = m["tracks"].as_array_mut().unwrap();
        let mut second = tracks[0].clone();
        second["cue"] = json!(true);
        second["mute"] = json!(true);
        tracks.push(second);
        m["master"]["automation"] = json!([
            {"target":1,"points":[{"beat":0,"value":0},{"beat":0.03125,"value":-1}]}
        ]);
        m["masterVolumeAutomation"] = json!([{"beat":0,"value":0.5}]);
        m["mixer"]["cueVolume"] = json!(0.5);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut main = [[0.0; 2]; 750];
    let mut cue = [[0.0; 2]; 750];
    let mut observed = [[[0.0; 2]; 750]; 3];
    renderer
        .process_with_meters(&mut main, &mut cue, |node, start, samples| {
            let index = match node {
                NodeId::Track(index) => index,
                NodeId::Master => 2,
            };
            observed[index][start as usize..][..samples.len()].copy_from_slice(samples);
        })
        .unwrap();
    assert_eq!(observed[2], main);
    assert_eq!(observed[1], [[0.0; 2]; 750]);
    assert_pcm(&observed[0], &golden()[..750]);
    assert_eq!(cue[257], [0.25, 0.0]);
    let [pan, volume] = renderer.master_controls();
    assert!((pan + 749.0 / 750.0).abs() < 1e-6);
    assert_eq!(volume, 0.5);
}

#[test]
fn grouped_freeze_replaces_independent_tracks_in_one_graph() {
    use ndms_media::Audio;
    use std::sync::Arc;

    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type":0, "volume":0.5, "pan":-1, "devices":[{"builtinKind":99}]},
                {"type":1, "volume":0.25, "pan":1, "devices":[{"builtinKind":99}]}
            ]
        }))
        .unwrap();
    let a = Arc::new(Audio {
        frames: vec![[0.5, 0.0]],
        sample_rate: RATE,
    });
    let b = Arc::new(Audio {
        frames: vec![[0.0; 2], [0.0, 0.5]],
        sample_rate: RATE,
    });
    let mut renderer =
        Renderer::prepare_frozen_tracks(&doc, RATE, [(1, b.clone()), (0, a.clone())]).unwrap();
    assert_eq!(renderer.duration_frames(), 2);
    let mut main = [[0.0; 2]; 3];
    let mut tap = [[0.0; 2]; 3];
    renderer.process_track_tap(&mut main, 1, &mut tap).unwrap();
    assert_eq!(main, [[0.25, 0.0], [0.0, 0.125], [0.0; 2]]);
    assert_eq!(tap, [[0.0; 2], [0.0, 0.5], [0.0; 2]]);
    assert_eq!(doc.manifest()["tracks"][0]["devices"][0]["builtinKind"], 99);
    assert!(matches!(
        Renderer::prepare_frozen_tracks(&doc, RATE, [(0, a.clone()), (0, b.clone())]),
        Err(RenderError::InvalidSetting(message)) if message.contains("duplicate")
    ));
    assert!(matches!(
        Renderer::prepare_frozen_tracks(&doc, RATE, [(2, a)]),
        Err(RenderError::InvalidSetting(message)) if message.contains("index 2")
    ));
}

#[test]
fn meters_and_session_transitions_share_one_render_pass() {
    use ndms_engine::{NodeId, SessionTransition};

    let mut renderer = Renderer::prepare(&midi_session_project(false), RATE).unwrap();
    renderer.queue_slot(0, 0).unwrap();
    let mut main = [[0.0; 2]; 128];
    let mut cue = [[0.0; 2]; 128];
    let mut master_peak = 0.0_f32;
    let mut switches = Vec::new();
    renderer
        .process_with_meters_and_session_changes(
            &mut main,
            &mut cue,
            |node, frame, pcm| {
                if node == NodeId::Master {
                    assert_eq!(frame, 0);
                    for sample in pcm.as_flattened() {
                        master_peak = master_peak.max(sample.abs());
                    }
                }
            },
            |switch| switches.push(switch),
        )
        .unwrap();
    assert_eq!(renderer.position(), 128);
    assert_eq!(
        switches,
        [SessionTransition {
            track: 0,
            scene: 0,
            frame: 0,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        }]
    );
    let peak = main
        .as_flattened()
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert_eq!(master_peak, peak);
    assert!(peak > 0.0);
}

#[test]
fn frozen_print_retains_baked_latency_and_replaces_routed_input() {
    use ndms_media::Audio;
    use std::sync::Arc;

    let doc = variant(|manifest| {
        let mut delayed = manifest["tracks"][0].clone();
        let mut sibling = delayed.clone();
        let mut routed = delayed.clone();
        let mut params = vec![0.0; 17];
        params[2] = 100.0;
        params[4] = 120.0;
        params[13] = -14.0;
        params[15] = 1.0;
        params[16] = -1.0;
        delayed["devices"] = json!([{"builtinKind":4,"params":params}]);
        delayed["volume"] = json!(0.25);
        sibling["volume"] = json!(0.25);
        routed["volume"] = json!(0.25);
        routed["mainOutput"] = json!(0);
        manifest["tracks"] = json!([delayed, sibling, routed]);
    });
    let mut live = Renderer::prepare(&doc, RATE).unwrap();
    let latency = live.track_tap_latency(0).unwrap();
    assert_eq!(latency, 16);
    assert_eq!(live.track_tap_latency(1), Some(0));
    assert_eq!(live.track_tap_latency(3), None);
    let mut original = vec![[0.0; 2]; live.duration_frames() as usize];
    let mut tap = vec![[0.0; 2]; original.len()];
    live.process_track_tap(&mut original, 0, &mut tap).unwrap();

    let mut frozen = Renderer::prepare_frozen_tracks_with_latency(
        &doc,
        RATE,
        [(
            0,
            Arc::new(Audio {
                frames: tap,
                sample_rate: RATE,
            }),
            latency,
        )],
    )
    .unwrap();
    assert_eq!(frozen.duration_frames(), live.duration_frames());
    assert_eq!(frozen.track_tap_latency(0), Some(latency));
    let rerendered = frozen.render(original.len(), 113).unwrap();
    assert_pcm(&rerendered.frames, &original);
}

#[test]
fn session_readiness_matches_the_prepared_clock_and_sources() {
    use ndms_engine::SceneError;

    // An audio track records into its slots and launches scenes before it holds a clip there
    // (EngineSession.cpp 238-298 and 434-483).
    let audio_only = Renderer::prepare(&reference(), RATE).unwrap();
    assert!(audio_only.session_available() && audio_only.session_audio_available());
    assert_eq!(audio_only.scene_readiness(), Ok(()));
    let buses_only = ProjectDocument::new()
        .with_manifest(json!({"formatVersion": 39, "tracks": [{"type": 2, "returnIndex": 0}]}))
        .unwrap();
    let buses_only = Renderer::prepare(&buses_only, RATE).unwrap();
    assert!(!buses_only.session_available());
    assert_eq!(buses_only.scene_readiness(), Err(SceneError::Unavailable));

    let midi = Renderer::prepare(&midi_session_project(false), RATE).unwrap();
    assert!(midi.session_available());
    assert_eq!(midi.scene_readiness(), Ok(()));

    let mut arrangement_loop = Renderer::prepare(&midi_session_project(true), RATE).unwrap();
    assert!(arrangement_loop.session_available());
    assert_eq!(arrangement_loop.queue_slot_immediate(0, 0), Ok(0));
    arrangement_loop.process(&mut [[0.0; 2]; 600]);
    assert_eq!(arrangement_loop.active_slot(0), Some(0));
    // EngineSession.cpp 238-298 launches a scene with a tempo whatever the song holds.
    assert_eq!(arrangement_loop.scene_readiness(), Ok(()));
}

#[test]
fn session_only_can_suppress_arrangement_before_first_slot_is_recorded() {
    let mut renderer = Renderer::prepare(&reference(), RATE).unwrap();
    assert!(renderer.arrangement_active());
    assert!(renderer.session_available());
    renderer.set_session_only();
    assert!(!renderer.arrangement_active());
    let mut audio = [[0.0; 2]; 1024];
    renderer.process(&mut audio);
    assert_eq!(audio, [[0.0; 2]; 1024]);
    renderer.seek(0);
    assert!(renderer.arrangement_active());
    renderer.process(&mut audio);
    assert_pcm(&audio, &golden()[..1024]);
}

#[test]
fn track_return_cancels_its_launch_without_stopping_other_tracks() {
    use ndms_engine::SessionTransition;

    let doc = midi_session_project(false);
    let mut manifest = doc.manifest().clone();
    manifest["session"]["scenes"] = json!([]);
    let mut track = manifest["tracks"][0].clone();
    track["sessionSlots"][0]["lengthBeats"] = json!(60.0 / 24_000.0);
    track["sessionSlots"][0]["notes"][0]["length"] = json!(30.0 / 24_000.0);
    manifest["tracks"] = json!([track.clone(), track]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    renderer.queue_slot(0, 0).unwrap();
    renderer.queue_slot(1, 0).unwrap();
    renderer.process(&mut [[0.0; 2]; 80]);
    for track in 0..2 {
        assert_eq!(renderer.active_slot(track), Some(0));
        assert!((renderer.active_slot_position(track).unwrap() - 20.0 / 24_000.0).abs() < 1e-12);
    }

    assert_eq!(renderer.queue_slot(0, 1).unwrap(), 24_000);
    let mut changes = Vec::new();
    renderer
        .return_track_to_arrangement_with_session_changes(0, |change| changes.push(change))
        .unwrap();
    assert_eq!(renderer.pending_slot(0), None);
    assert_eq!(renderer.active_slot(0), None);
    assert_eq!(renderer.active_slot_position(0), None);
    assert_eq!(renderer.active_slot(1), Some(0));
    renderer.process_with_session_changes(&mut [[0.0; 2]; 1], |change| changes.push(change));
    assert_eq!(
        changes,
        [SessionTransition {
            track: 0,
            scene: 0,
            frame: 80,
            started: false,
            capture: None,
        }]
    );

    renderer.return_track_to_arrangement(1).unwrap();
    renderer.process_with_session_changes(&mut [[0.0; 2]; 1], |change| changes.push(change));
    assert_eq!(
        changes[1],
        SessionTransition {
            track: 1,
            scene: 0,
            frame: 81,
            started: false,
            capture: None,
        }
    );
    assert!(renderer.arrangement_active());
}

#[test]
fn session_slot_position_includes_legato_carry() {
    let doc = midi_session_project(false);
    let mut manifest = doc.manifest().clone();
    manifest["session"]["launchQuant"] = json!(0.0);
    manifest["session"]["scenes"] = json!([]);
    manifest["tracks"][0]["sessionSlots"][1]["legato"] = json!(true);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    renderer.queue_slot(0, 0).unwrap();
    renderer.process(&mut [[0.0; 2]; 73]);
    renderer.queue_slot(0, 1).unwrap();
    renderer.process(&mut [[0.0; 2]; 1]);
    assert_eq!(renderer.active_slot(0), Some(1));
    assert!((renderer.active_slot_position(0).unwrap() - 74.0 / 24_000.0).abs() < 1e-12);
}

#[test]
fn audio_session_uses_tempo_lane_cycle_boundaries() {
    let doc = variant(|manifest| {
        manifest["master"]["automation"] = json!([{"target":6, "points":[
            {"beat":0,"value":120},{"beat":0.0625,"value":60}
        ]}]);
        manifest["session"]["launchQuant"] = json!(0);
        let track = &mut manifest["tracks"][0];
        let mut sample = track["audioClips"][0].clone();
        sample["lengthFrames"] = json!(300);
        track["sessionSlots"] = json!([{"scene":0,"loop":true,"lengthBeats":0.03125,
            "audio":sample}]);
    });
    let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest()).unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    renderer.queue_slot_with_velocity(0, 0, 1.0, false).unwrap();
    let mut pcm = vec![[0.; 2]; tempo.beat_to_frame(0.125, RATE) as usize];
    for block in pcm.chunks_mut(127) {
        renderer.process(block);
    }
    let hits: Vec<_> = pcm
        .iter()
        .enumerate()
        .filter_map(|(i, frame)| (*frame != [0.; 2]).then_some(i))
        .collect();
    assert_eq!(
        hits,
        (0..4)
            .map(|cycle| { tempo.beat_to_frame(f64::from(cycle) * 0.03125, RATE) as usize + 257 })
            .collect::<Vec<_>>()
    );
}

#[test]
fn persisted_launch_velocity_scales_only_the_audio_slot_and_quantizes_scene_stop() {
    let doc = variant(|manifest| {
        manifest["session"]["launchQuant"] = json!(0.03125);
        let track = &mut manifest["tracks"][0];
        track["sessionSlots"] = json!([{"scene":0,"loop":true,"lengthBeats":0.03125,
            "velocityAmount":0.5,"audio":track["audioClips"][0].clone()}]);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(
        renderer.queue_slot_with_velocity(0, 0, 0.0, false).unwrap(),
        0
    );
    let mut actual = [[0.0; 2]; 270];
    renderer.process(&mut actual);
    let expected: Vec<_> = golden()[..270]
        .iter()
        .map(|frame| frame.map(|sample| sample * 0.5))
        .collect();
    assert_pcm(&actual, &expected);
    assert!(!renderer.arrangement_active());
    assert_eq!(renderer.stop_scene(0).unwrap(), Some(750));
    let mut changes = Vec::new();
    let mut tail = [[0.0; 2]; 650];
    renderer.process_with_session_changes(&mut tail, |change| changes.push(change));
    assert_eq!(
        changes,
        [ndms_engine::SessionTransition {
            track: 0,
            scene: 0,
            frame: 750,
            started: false,
            capture: None,
        }]
    );
    assert!(tail[480..].iter().all(|frame| *frame == [0.0; 2]));
    assert!(!renderer.arrangement_active());
}

#[test]
fn scene_signature_runs_the_click_clock_and_keeps_authored_meter_lane_precedence() {
    let prepare = |lane: bool| {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["metronomeOn"] = json!(true);
        if lane {
            manifest["transport"]["meterMarkers"] =
                json!([{"bar":0,"numerator":4,"denominator":4}]);
        }
        manifest["session"] = json!({"launchQuant":0,"scenes":[{"index":0,"sigNum":7,"sigDen":8}]});
        Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap()
    };
    let mut reference = prepare(false);
    let mut with_scene = prepare(false);
    let mut with_lane = prepare(true);
    assert!(with_scene.scene_readiness().is_ok());
    for renderer in [&mut with_scene, &mut with_lane] {
        renderer.queue_scene_with_arrangement(0, false).unwrap();
        assert_eq!(
            renderer.session_meter(),
            Some(ndms_engine::SessionMeter {
                numerator: 7,
                denominator: 8
            })
        );
    }
    let baseline = reference.render(26_000, 113).unwrap();
    let overridden = with_scene.render(26_000, 131).unwrap();
    let lane = with_lane.render(26_000, 373).unwrap();
    assert_eq!(baseline.frames, lane.frames);
    assert_eq!(baseline.frames[12_001], [0.0; 2]);
    assert!((overridden.frames[12_001][0] - 0.065_217_77).abs() < 1e-7);
    with_scene.return_to_arrangement();
    assert_eq!(with_scene.session_meter().unwrap().numerator, 7);
}

#[test]
fn slot_capture_survives_follow_in_the_same_render_callback() {
    let session = midi_session_project(false);
    let mut manifest = session.manifest().clone();
    manifest["session"] = json!({"launchQuant": 0.0});
    manifest["tracks"][0]["sessionSlots"] = json!([
        {"scene":0,"lengthBeats":0.25,"loop":true,"notes":[]},
        {"scene":1,"lengthBeats":0.25,"loop":true,"legato":true,"velocityAmount":1.0,
         "followA":3,"chanceA":100,"followBeats":0.004,"notes":[]}
    ]);
    let project = session.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&project, RATE).unwrap();
    renderer.queue_slot(0, 0).unwrap();
    renderer.process_with_session_changes(&mut [[0.0; 2]; 240], |_| {});
    renderer.queue_slot_with_velocity(0, 1, 0.5, true).unwrap();
    let mut transitions = Vec::new();
    renderer.process_with_session_changes(&mut [[0.0; 2]; 256], |event| transitions.push(event));
    assert_eq!(renderer.active_slot(0), Some(0));
    let superseded = transitions
        .iter()
        .find(|event| event.scene == 1 && event.started)
        .unwrap();
    let capture = superseded.capture.unwrap();
    assert!((capture.phase() - 0.01).abs() < 1e-9);
    assert_eq!(capture.gain(), 0.5);
}

#[test]
fn keys_distortion_lane_changes_rendered_notes_after_the_step() {
    let fixture = |automation: Value| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":1, "instrument":{"kind":16}, "automation":automation,
                    "midiClips":[{"startBeat":0, "lengthBeats":1, "notes":[
                        {"pitch":57,"start":0,"length":0.3,"velocity":0.9}
                    ]}]}]
            }))
            .unwrap()
    };
    let step = 1024.0 / 24_000.0;
    let baseline = fixture(json!([]));
    let automated = fixture(json!([{
        "target":3,"deviceIndex":-1,"pluginParamId":"dist",
        "points":[{"beat":0.0,"value":0.4},{"beat":step,"value":0.4},{"beat":step,"value":0.9}]
    }]));
    let render = |doc, block| {
        Renderer::prepare(doc, RATE)
            .unwrap()
            .render(4096, block)
            .unwrap()
            .frames
    };
    let baseline = render(&baseline, 128);
    let first = render(&automated, 73);
    assert_pcm(&first[..1024], &baseline[..1024]);
    assert!(
        first[1024..]
            .iter()
            .zip(&baseline[1024..])
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.01)
    );
    assert_pcm(&first, &render(&automated, 512));
}

#[test]
fn fractional_song_position_drives_mixer_automation_across_tempo_and_block_changes() {
    const RATE: f64 = 48_000.5;
    let doc = variant(|manifest| {
        manifest["master"]["automation"] = json!([
            {"target":6, "points":[{"beat":0,"value":120},{"beat":1,"value":90},{"beat":4,"value":145}]},
            {"target":1, "points":[{"beat":0,"value":0},{"beat":4,"value":-1}]}
        ]);
    });
    // Nota reads every song position from its table (Transport.h 90-91, TempoMap.h 111-130).
    let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest()).unwrap();
    let change = tempo.sample_at(1.0, RATE);
    let start = change.round() as u64 - 67;
    for phase in [0.375, -0.375] {
        for chunk in [1, 31, 64, 512] {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            renderer.seek_with_phase(start, phase, false);
            let mut out = [[0.; 2]; 163];
            let mut count = 0;
            for block in out.chunks_mut(chunk) {
                renderer.process_offline(block).unwrap();
                count += block.len();
                let last = (start + count as u64 - 1) as f64 + phase;
                let pan = -tempo.beat_at_sample(last, RATE) / 4.;
                assert!((f64::from(renderer.master_controls()[0]) - pan).abs() < 1e-7);
            }
        }
    }
}
