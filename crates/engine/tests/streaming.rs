// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use ndms_engine::{RenderError, Renderer, StreamingPolicy};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;
use tempfile::TempDir;

const RATE: u32 = 48_000;
const PAGE: usize = ndms_clip::PAGE_FRAMES;
const FRAMES: usize = 23 * PAGE + 17;

fn fixture_frame(i: usize) -> [f32; 2] {
    [
        (i % 251 + 1) as f32 / 512.0,
        -((i % 127 + 1) as f32) / 512.0,
    ]
}

fn project(channels: u16) -> (TempDir, ProjectDocument, PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("paged.wav");
    let frames = (0..FRAMES).map(fixture_frame).collect();
    Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav_with_channels(&file, channels)
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{"sample":"paged.wav","startBeat":0.0,"lengthFrames":FRAMES}]}]);
    fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    let path = doc.resolve_sample("paged.wav").unwrap();
    (dir, doc, path)
}

fn disk(doc: &ProjectDocument) -> Renderer {
    Renderer::prepare_with_streaming(doc, RATE, StreamingPolicy::Disk).unwrap()
}

#[test]
fn offline_paged_pcm_matches_memory_through_interpolation_reversal_and_loops() {
    let (_dir, doc, path) = project(2);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["audioClips"] = json!([
        {"sample":"paged.wav","startBeat":0.000037,"lengthFrames":FRAMES - 11,
         "sourceOffsetFrames":3.25,"pitchSemitones":0.37,"gain":0.75},
        {"sample":"paged.wav","startBeat":2.000037,"lengthFrames":FRAMES / 2,
         "sourceOffsetFrames":(PAGE-23) as f64+0.25,"pitchSemitones":-0.37,"reversed":true}
    ]);
    let doc = doc.with_manifest(manifest.clone()).unwrap();
    let mut memory = Renderer::prepare(&doc, RATE).unwrap();
    let mut paged = disk(&doc);
    assert_eq!(memory.duration_frames(), paged.duration_frames());
    let frames = memory.duration_frames() as usize + 753;
    let expected = memory.render(frames, 129).unwrap().frames;
    assert!(expected[PAGE..].iter().any(|frame| *frame != [0.0; 2]));
    assert_eq!(paged.render(frames, 713).unwrap().frames, expected);
    let stats = paged.streaming_stats();
    assert!(paged.is_sample_streaming(&path));
    assert_eq!(stats.active_streams, 1);
    assert_eq!(stats.stream_cache_bytes, (2 * 8 * PAGE * 8) as u64);
    assert_eq!(stats.resident_sample_bytes, stats.stream_cache_bytes);
    assert!(stats.resident_sample_bytes < (FRAMES * 8) as u64);
    assert!(stats.pages_served_sync > 0);
    assert_eq!(
        stats.pages_faulted,
        stats.pages_served_sync + stats.pages_served_async
    );
    assert_eq!(stats.rt_underruns, 0);
    assert_eq!(stats.read_errors, 0);

    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(2.9);
    manifest["transport"]["loopEnd"] = json!(3.01);
    let looped = doc.with_manifest(manifest).unwrap();
    let mut memory = Renderer::prepare(&looped, RATE).unwrap();
    let mut paged = disk(&looped);
    let near_wrap = 72_100;
    memory.seek(near_wrap);
    paged.seek(near_wrap);
    assert_eq!(
        paged.render(10_000, 711).unwrap().frames,
        memory.render(10_000, 333).unwrap().frames
    );
    assert_eq!(paged.position(), memory.position());
}

#[test]
fn transport_loop_head_survives_a_seek_to_the_same_disk_cache_slot() {
    let (_dir, doc, _) = project(2);
    let mut manifest = doc.manifest().clone();
    let start = 4 * PAGE + 32;
    let end = 12 * PAGE + 64;
    manifest["transport"] = json!({
        "bpm":120, "loopOn":true,
        "loopStart":start as f64/24000.0, "loopEnd":end as f64/24000.0
    });
    let looped = doc.with_manifest(manifest).unwrap();
    let mut memory = Renderer::prepare(&looped, RATE).unwrap();
    let mut paged = disk(&looped);
    let frame = (end - 32) as u64;
    memory.seek(frame);
    paged.seek(frame);
    paged.preload_streaming_at(frame).unwrap();

    let mut expected = [[0.0; 2]; 129];
    let mut actual = expected;
    memory.process(&mut expected);
    paged.process(&mut actual);
    assert_eq!(paged.streaming_stats().rt_underruns, 0);
    assert_eq!(actual, expected);
    assert_eq!(paged.position(), memory.position());
}

#[test]
fn paused_attach_warms_only_the_current_span_at_high_playback_rates() {
    let (_dir, doc, _) = project(2);
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({
        "bpm":120, "loopOn":true, "loopStart":0., "loopEnd":16./24000.
    });
    manifest["tracks"][0]["audioClips"][0]["pitchSemitones"] = json!(84.);
    let looped = doc.with_manifest(manifest).unwrap();
    let live = disk(&looped);
    let candidate = disk(&looped);
    assert!(
        candidate
            .hosted_attach_stream_pages_ready(&live, 1024)
            .unwrap()
    );
}

#[test]
fn attach_only_requests_the_loop_head_when_this_callback_wraps() {
    let (_dir, doc, _) = project(2);
    let mut manifest = doc.manifest().clone();
    // The two sides of the wrap used to compete for one direct-mapped slot.
    let start = 9 * PAGE + 32;
    let end = 17 * PAGE + 512;
    manifest["transport"] = json!({
        "bpm":120, "loopOn":true,
        "loopStart":start as f64/24000.0, "loopEnd":end as f64/24000.0
    });
    let mut live = disk(&doc.with_manifest(manifest).unwrap());
    // Prepare with only the current page warm, independent of transport loop priming.
    let candidate = disk(&doc);
    live.seek((end - 128) as u64);
    let ready = |frames| {
        candidate
            .hosted_attach_stream_pages_ready(&live, frames)
            .unwrap()
    };
    assert!(!ready(1024));
    candidate.preload_streaming_at(live.position()).unwrap();
    assert!(ready(128));
    assert!(!ready(129));
    candidate.preload_streaming_at(start as u64).unwrap();
    assert!(ready(256));
    candidate.stream_cancellation().unwrap().cancel();
    assert!(
        candidate
            .hosted_attach_stream_pages_ready(&live, 256)
            .is_err()
    );
}

#[test]
fn mixed_rate_auto_streaming_keeps_beat_lengths_and_interpolates_the_final_page() {
    let dir = TempDir::new().unwrap();
    let sources = [
        ("forward.wav", RATE, 3_u32, 0.25),
        ("reverse.wav", 44_100, 7, 8.0),
    ];
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([]);
    for (channel, (name, sample_rate, trim, start_beat)) in sources.into_iter().enumerate() {
        Audio {
            sample_rate,
            frames: (0..FRAMES)
                .map(|index| {
                    let mut frame = [0.0; 2];
                    frame[channel] = fixture_frame(index)[channel];
                    frame
                })
                .collect(),
        }
        .write_wav(&dir.path().join(name))
        .unwrap();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type": 0,
            "volume": 1,
            "audioClips": [{
                "sample": name,
                "startBeat": start_beat,
                "sourceOffsetFrames": f64::from(trim) + if channel == 0 { 0.25 } else { 0.5 },
                "lengthFrames": FRAMES - trim as usize,
                "reversed": channel == 1
            }]
        }));
    }
    fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    let last_page = FRAMES - 17;
    for output_rate in [RATE, 96_000] {
        let mut resident = Renderer::prepare(&doc, output_rate).unwrap();
        let mut streamed = Renderer::prepare_with_streaming(
            &doc,
            output_rate,
            StreamingPolicy::Auto {
                threshold_bytes: (16 * PAGE * 8) as u64,
            },
        )
        .unwrap();
        for (name, ..) in sources {
            assert!(streamed.is_sample_streaming(&doc.resolve_sample(name).unwrap()));
        }
        let prepared = streamed.streaming_stats();
        assert_eq!(prepared.active_streams, 2);
        assert_eq!(prepared.resident_sample_bytes, (2 * 8 * PAGE * 8) as u64);

        let scale = u64::from(output_rate / RATE);
        let starts = [6_000 * scale, 192_000 * scale];
        let ends = std::array::from_fn::<_, 2, _>(|channel| {
            let (_, source_rate, trim, _) = sources[channel];
            starts[channel]
                + ((FRAMES as u64 - trim as u64) * u64::from(output_rate))
                    .div_ceil(u64::from(source_rate))
        });
        assert_eq!(streamed.duration_frames(), ends[1]);
        assert_eq!(resident.duration_frames(), ends[1]);

        // Each probe lands between the last sample of one page and the first of the 17-frame tail.
        let seams = [
            starts[0] + (last_page as u64 - 4) * scale,
            starts[1] + 18 * scale,
        ];
        let mut actual = [[0.0; 2]; 128];
        let mut expected = actual;
        for (channel, landmark) in [
            (0, seams[0]),
            (1, seams[1]),
            (0, ends[0]),
            (1, ends[1]),
            (0, seams[0]),
            (1, seams[1]),
        ] {
            let start = landmark - 11;
            streamed.seek(start);
            resident.seek(start);
            streamed.process_offline(&mut actual).unwrap();
            resident.process_offline(&mut expected).unwrap();
            assert_eq!(streamed.position(), start + actual.len() as u64);
            assert_eq!(actual, expected, "{output_rate} Hz at frame {start}");

            if landmark == seams[channel] {
                let fraction = [0.25, 0.9625][channel];
                let left = fixture_frame(last_page - 1)[channel];
                let right = fixture_frame(last_page)[channel];
                let elapsed = landmark - starts[channel];
                let remaining = ends[channel] - landmark;
                let edge_frames = 144.0 * scale as f32;
                let gain = elapsed.min(remaining) as f32 / edge_frames;
                let sample =
                    (left + (right - left) * fraction) * gain * std::f32::consts::FRAC_1_SQRT_2;
                assert!(
                    (actual[11][channel] - sample).abs() < 1e-7,
                    "{output_rate} Hz channel {channel} frame {landmark}: got {}, expected {sample}",
                    actual[11][channel]
                );
                assert_ne!(actual[11][1 - channel], 0.0);
            } else {
                assert_ne!(actual[10][channel], 0.0);
                assert!(actual[11..].iter().all(|frame| frame[channel] == 0.0));
            }

            streamed.seek(start);
            streamed.preload_streaming_at(start).unwrap();
            let sync_fills = streamed.streaming_stats().pages_served_sync;
            streamed.process(&mut actual);
            assert_eq!(
                actual, expected,
                "{output_rate} Hz callback at frame {start}"
            );
            assert_eq!(streamed.streaming_stats().pages_served_sync, sync_fills);
        }
        let final_stats = streamed.streaming_stats();
        assert!(final_stats.pages_faulted > prepared.pages_faulted);
        assert_eq!(
            final_stats.resident_sample_bytes,
            prepared.resident_sample_bytes
        );
        assert_eq!(final_stats.rt_underruns, 0);
        assert_eq!(final_stats.read_errors, 0);
    }
}

#[test]
fn auto_uses_original_mono_decoded_size_and_forced_disk_validates_transforms() {
    let (_dir, doc, path) = project(1);
    let threshold = (FRAMES * 4) as u64;
    for (threshold_bytes, expected) in [(0, false), (threshold, false), (threshold - 1, true)] {
        let mut renderer =
            Renderer::prepare_with_streaming(&doc, RATE, StreamingPolicy::Auto { threshold_bytes })
                .unwrap();
        assert_eq!(renderer.is_sample_streaming(&path), expected);
        assert_eq!(
            renderer.streaming_stats().active_streams,
            u64::from(expected)
        );
        let actual = renderer.render(PAGE + 53, 333).unwrap();
        let original = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(PAGE + 53, 229)
            .unwrap();
        assert_eq!(actual.frames, original.frames);
    }

    for (fallback, override_policy) in [
        (StreamingPolicy::Disk, StreamingPolicy::Memory),
        (StreamingPolicy::Memory, StreamingPolicy::Disk),
    ] {
        let overrides = BTreeMap::from([(path.clone(), override_policy)]);
        let renderer =
            Renderer::prepare_with_streaming_overrides(&doc, RATE, fallback, &overrides).unwrap();
        assert_eq!(
            renderer.is_sample_streaming(&path),
            override_policy == StreamingPolicy::Disk
        );
    }

    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["audioClips"][0]["warpEnabled"] = json!(1);
    let warped = doc.with_manifest(manifest).unwrap();
    assert!(matches!(
        Renderer::prepare_with_streaming(&warped, RATE, StreamingPolicy::Disk),
        Err(RenderError::Unsupported { feature, .. }) if feature == "streaming with clip warp"
    ));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["audioClips"][0]["loop"] =
        json!({"begin": 0.0, "end": 7.0, "duration": 9.0});
    let looped = doc.with_manifest(manifest).unwrap();
    assert!(matches!(
        Renderer::prepare_with_streaming(&looped, RATE, StreamingPolicy::Disk),
        Err(RenderError::Unsupported { feature, .. }) if feature == "streaming a varispeed clip loop beyond eight WAV pages"
    ));
}

#[test]
fn seek_publishes_async_prefetch_and_cancelled_cache_misses_are_silence() {
    let (_dir, doc, _) = project(2);
    let mut paged = disk(&doc);
    let mut memory = Renderer::prepare(&doc, RATE).unwrap();
    let target = (13 * PAGE + 73) as u64;
    let mut actual = [[0.0; 2]; 256];
    let mut expected = actual;
    paged.seek(target);
    let deadline = Instant::now() + Duration::from_secs(5);
    while paged.streaming_stats().pages_served_async < 7 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(paged.streaming_stats().pages_served_async >= 7);
    paged.preload_streaming_at(target).unwrap();
    memory.seek(target);
    paged.process(&mut actual);
    memory.process(&mut expected);
    assert_eq!(actual, expected);
    assert!(actual.iter().any(|frame| *frame != [0.0; 2]));

    paged.stream_cancellation().unwrap().cancel();
    paged.seek((21 * PAGE + 7) as u64);
    paged.process(&mut actual);
    assert_eq!(actual, [[0.0; 2]; 256]);
    assert_eq!(paged.streaming_stats().rt_underruns, 256);
    assert!(matches!(
        paged.process_offline(&mut actual),
        Err(RenderError::Streaming("streaming cancelled"))
    ));
}

#[test]
fn truncated_wav_stops_checked_render_and_reports_read_failure() {
    let (_dir, doc, path) = project(2);
    let mut paged = disk(&doc);
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(44)
        .unwrap();
    paged.seek((16 * PAGE) as u64);
    let mut output = [[0.0; 2]; 128];
    assert!(matches!(
        paged.process_offline(&mut output),
        Err(RenderError::Streaming("WAV page read failed"))
    ));
    assert_eq!(paged.streaming_stats().read_errors, 1);
    assert_eq!(paged.streaming_stats().rt_underruns, 0);
}

#[test]
fn auto_opens_a_large_sparse_wav_and_preloads_the_far_source_offset() {
    use std::io::{Seek, SeekFrom, Write};

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("large.wav");
    Audio {
        sample_rate: RATE,
        frames: vec![[0.0; 2]],
    }
    .write_wav(&path)
    .unwrap();

    const WAV_HEADER: u64 = 44;
    const DECODED_BYTES: u32 = 24 * 1024 * 1024;
    let offset = u64::from(DECODED_BYTES) / 8 - 8 * PAGE as u64;
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), WAV_HEADER + 8);
    file.set_len(WAV_HEADER + u64::from(DECODED_BYTES)).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&(DECODED_BYTES + 36).to_le_bytes()).unwrap();
    file.seek(SeekFrom::Start(40)).unwrap();
    file.write_all(&DECODED_BYTES.to_le_bytes()).unwrap();
    file.seek(SeekFrom::Start(WAV_HEADER + (offset + 252) * 8))
        .unwrap();
    for sample in [0.25_f32, -0.375] {
        file.write_all(&sample.to_le_bytes()).unwrap();
    }
    drop(file);

    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0, "volume":1, "audioClips":[
        {"sample":"large.wav","startBeat":0,"sourceOffsetFrames":offset,"lengthFrames":512}
    ]}]);
    fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    let mut renderer = Renderer::prepare_with_streaming(
        &doc,
        RATE,
        StreamingPolicy::Auto {
            threshold_bytes: 16 * 1024 * 1024,
        },
    )
    .unwrap();
    let stats = renderer.streaming_stats();
    assert_eq!(stats.active_streams, 1);
    assert_eq!(stats.resident_sample_bytes, (8 * PAGE * 8) as u64);
    assert!(stats.pages_served_sync >= 3);
    let expected = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(512, 128)
        .unwrap();
    let mut actual = [[0.0; 2]; 512];
    renderer.process(&mut actual);
    assert_eq!(actual, expected.frames.as_slice());
    for (sample, source) in actual[252].into_iter().zip([0.25, -0.375]) {
        assert!((sample - source * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-7);
    }
    assert_eq!(renderer.streaming_stats().rt_underruns, 0);
}

#[test]
fn prepared_sources_keep_frozen_custom_and_live_readback_in_checked_offline_graph() {
    use std::sync::Arc;

    use ndms_custom::{Approval, Program, ProgramDigest, compiler::compile};
    use ndms_engine::{
        NodeId, SessionTransition,
        custom::{CustomPrograms, CustomTelemetry},
    };

    let (_dir, doc, path) = project(2);
    let bytes =
        compile(r#"export default device({ process(l,r) { return [l*0.5,r*0.5]; } });"#).unwrap();
    let digest = ProgramDigest::of(&bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval)).unwrap();
    let mut custom = CustomPrograms::default();
    custom
        .register(
            1,
            program,
            Default::default(),
            Arc::new(CustomTelemetry::default()),
        )
        .unwrap();

    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([
        {"builtinKind":28,"ndmsCustomInstance":1,"ndmsCustomProgram":digest.to_string()}
    ]);
    manifest["tracks"].as_array_mut().unwrap().extend([
        json!({"type":1,"sessionSlots":[{"scene":0,"lengthBeats":1,"loop":true,
               "notes":[{"pitch":69,"start":0,"length":0.25,"velocity":0.7}]}]}),
        json!({"type":0}),
    ]);
    manifest["sceneCount"] = json!(1);
    let doc = doc.with_manifest(manifest).unwrap();
    let audio = Arc::new(Audio {
        sample_rate: RATE,
        frames: vec![[0.075, -0.05]; PAGE + 177],
    });
    let prepare = |overrides: &BTreeMap<_, _>| {
        Renderer::prepare_with_sources(
            &doc,
            RATE,
            [(2, Arc::clone(&audio), 7)],
            &custom,
            StreamingPolicy::Memory,
            overrides,
        )
        .unwrap()
    };
    let mut memory = prepare(&BTreeMap::new());
    let mut paged = prepare(&BTreeMap::from([(path, StreamingPolicy::Disk)]));
    let observer = paged.streaming_observer();
    assert_eq!(paged.track_tap_latency(2), Some(7));
    assert_eq!(observer.stats().active_streams, 1);
    paged.queue_slot(1, 0).unwrap();
    memory.queue_slot(1, 0).unwrap();

    let len = PAGE + 161;
    let mut main = vec![[0.0; 2]; len];
    let mut cue = main.clone();
    let mut expected_main = main.clone();
    let mut expected_cue = cue.clone();
    let mut meter_main = main.clone();
    let mut transitions = Vec::new();
    let mut memory_transitions = Vec::new();
    memory
        .process_with_meters_and_session_changes(
            &mut expected_main,
            &mut expected_cue,
            |_, _, _| {},
            |event| memory_transitions.push(event),
        )
        .unwrap();
    paged
        .process_offline_with_meters_and_session_changes(
            &mut main,
            &mut cue,
            |node, frame, pcm| {
                if node == NodeId::Master {
                    let at = frame as usize;
                    meter_main[at..at + pcm.len()].copy_from_slice(pcm);
                }
            },
            |event| transitions.push(event),
        )
        .unwrap();

    assert_eq!(main, expected_main);
    assert_eq!(cue, expected_cue);
    assert_eq!(main, meter_main);
    assert_eq!(transitions, memory_transitions);
    assert_eq!(
        transitions,
        [SessionTransition {
            frame: 0,
            track: 1,
            scene: 0,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        }]
    );
    let before = observer.stats().pages_faulted;
    paged.preload_streaming_at((16 * PAGE) as u64).unwrap();
    assert!(observer.stats().pages_faulted > before);
    assert_eq!(observer.stats(), paged.streaming_stats());
    assert_eq!(observer.stats().rt_underruns, 0);
}

#[test]
fn offline_track_tap_matches_resident_pcm_across_disk_pages() {
    let (_dir, doc, _) = project(2);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["volume"] = json!(0.0);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut resident = Renderer::prepare(&doc, RATE).unwrap();
    let mut streamed = disk(&doc);
    resident.seek((PAGE - 127) as u64);
    streamed.seek((PAGE - 127) as u64);
    let length = PAGE * 3 + 70;
    let mut main_resident = vec![[0.0; 2]; length];
    let mut tap_resident = main_resident.clone();
    let mut main_streamed = main_resident.clone();
    let mut tap_streamed = main_resident.clone();
    resident
        .process_offline_track_tap(&mut main_resident, 0, &mut tap_resident)
        .unwrap();
    streamed
        .process_offline_track_tap(&mut main_streamed, 0, &mut tap_streamed)
        .unwrap();
    assert_eq!(main_resident, main_streamed);
    assert!(main_streamed.iter().all(|&frame| frame == [0.0; 2]));
    assert!(tap_resident.iter().any(|&frame| frame != [0.0; 2]));
    assert_eq!(tap_resident, tap_streamed);
    assert_eq!(streamed.streaming_stats().rt_underruns, 0);
}

#[test]
fn streamed_warp_cache_matches_resident_input_with_reverse_and_offset() {
    let (_dir, doc, path) = project(2);
    for mode in [3, 5] {
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["bpm"] = json!(120);
        manifest["master"]["automation"] = json!([{"target":6,"points":[
            {"beat":0.0,"value":120.0},{"beat":2.0,"value":99.0}
        ]}]);
        manifest["tracks"][0]["audioClips"][0] = json!({
            "sample": "paged.wav", "startBeat": 0.0, "sourceOffsetFrames": 718.25,
            "lengthFrames": 90_000, "reversed": true, "warpEnabled": 1,
            "warpBeats": 3.0, "warpMode": mode, "warpMarkers": [
                {"src": 718.25, "beat": 0.0},
                {"src": 45_001, "beat": 1.5},
                {"src": 90_718.25, "beat": 3.0}
            ]
        });
        let doc = doc.with_manifest(manifest).unwrap();
        let mut resident = Renderer::prepare(&doc, RATE).unwrap();
        let mut streamed = disk(&doc);
        let frames = resident.duration_frames() as usize;
        let expected = resident.render(frames, 701).unwrap().frames;
        assert!(expected.iter().any(|frame| frame[0].abs() > 0.05));
        assert!(streamed.is_sample_streaming(&path));
        assert_eq!(streamed.render(frames, 523).unwrap().frames, expected);
    }
}

#[test]
fn compact_disk_loops_match_memory_in_varispeed_and_warp_modes() {
    let (_dir, doc, _) = project(2);
    for mode in [None, Some(3), Some(5)] {
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["bpm"] = json!(120);
        manifest["master"]["automation"] = json!([{"target":6,"points":[
            {"beat":0.0,"value":120.0},{"beat":2.0,"value":99.0}
        ]}]);
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["sourceOffsetFrames"] = json!(392.25);
        clip["reversed"] = json!(true);
        clip["pitchSemitones"] = json!(0.7);
        clip["loop"] = json!({"begin": 1.0, "end": 2.45, "duration": 5.75, "offset": 0.625});
        if let Some(mode) = mode {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(mode);
            clip["warpBeats"] = json!(6.0);
        }
        let doc = doc.with_manifest(manifest).unwrap();
        let mut resident = Renderer::prepare(&doc, RATE).unwrap();
        let mut streamed = disk(&doc);
        let frames = resident.duration_frames() as usize;
        let expected = resident.render(frames, 651).unwrap().frames;
        assert!(expected.iter().any(|frame| frame[0].abs() > 0.05));
        let mut actual = vec![[0.0; 2]; frames];
        for block in actual.chunks_mut(257) {
            streamed.process(block);
        }
        assert_eq!(actual, expected, "warp mode {mode:?}");
        assert_eq!(streamed.streaming_stats().rt_underruns, 0);
    }
}

#[test]
fn streamed_session_wrap_reads_its_pinned_head_after_paging_past_the_ring() {
    let (_dir, doc, _) = project(2);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["session"]["launchQuant"] = json!(0);
    let track = &mut manifest["tracks"][0];
    let duration = 6 * 24_000;
    track["audioClips"] = json!([]);
    track["sessionSlots"] = json!([{
        "scene": 0, "loop": true, "lengthBeats": 6.0,
        "audio": {"sample":"paged.wav", "sourceOffsetFrames": 2 * PAGE}
    }]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut resident = Renderer::prepare(&doc, RATE).unwrap();
    let mut streamed = disk(&doc);
    for renderer in [&mut resident, &mut streamed] {
        assert_eq!(
            renderer.queue_slot_with_arrangement(0, 0, false).unwrap(),
            0
        );
    }
    let expected = resident.render(duration - 128, 512).unwrap().frames;
    assert_eq!(
        streamed.render(duration - 128, 512).unwrap().frames,
        expected
    );
    let before = streamed.streaming_stats();
    assert!(before.pages_faulted > 8);
    let mut expected_seam = [[0.0; 2]; 256];
    let mut actual_seam = [[0.0; 2]; 256];
    resident.process(&mut expected_seam);
    streamed.process(&mut actual_seam);
    assert!(
        expected_seam[128..]
            .iter()
            .any(|frame| frame[0].abs() > 0.05)
    );
    assert_eq!(actual_seam, expected_seam);
    let after = streamed.streaming_stats();
    assert_eq!(after.pages_served_sync, before.pages_served_sync);
    assert_eq!(after.rt_underruns, 0);
}
