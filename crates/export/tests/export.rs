// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ndms_engine::{RenderError, Renderer};
use ndms_export::{
    ExportError, ExportFormat, ExportOptions, ExportRenderer, export_mix, export_mix_with_renderer,
    export_stems, export_stems_with_renderer,
};
use ndms_import::{InputFormat, decode, decode_with_metadata};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;
use tempfile::TempDir;

const RATE: u32 = 48_000;
const FRAMES: usize = 6237;

fn impulses(root: &Path, tracks: usize, frames_per_track: usize) -> ProjectDocument {
    project_with_audio(root, tracks, frames_per_track, |track, frame| {
        if frame == frames_per_track - 1 {
            [0.175, -0.125]
        } else if (2048 + track * 3..2050 + track * 3).contains(&frame) {
            [0.35, -0.25]
        } else {
            [0.0; 2]
        }
    })
}

fn tones(root: &Path, tracks: usize, frames: usize) -> ProjectDocument {
    project_with_audio(root, tracks, frames, |track, frame| {
        let t = frame as f32 * std::f32::consts::TAU / RATE as f32;
        [
            0.12 * (t * (431 + track * 101) as f32).sin(),
            0.16 * (t * (887 + track * 137) as f32).sin(),
        ]
    })
}

fn project_with_audio(
    root: &Path,
    tracks: usize,
    frames_per_track: usize,
    sample_at: impl Fn(usize, usize) -> [f32; 2],
) -> ProjectDocument {
    let mut manifest = ProjectDocument::new().manifest().clone();
    for index in 0..tracks {
        let frames = (0..frames_per_track)
            .map(|frame| sample_at(index, frame))
            .collect();
        let sample = format!("test-source-{index}.wav");
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join(&sample))
        .unwrap();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "name": format!("Test source {index}"),
            "type": 0,
            "volume": 0.8,
            "pan": index as f64 * 0.2 - 0.25,
            "audioClips": [{
                "startBeat": 0.0,
                "lengthFrames": frames_per_track,
                "sample": sample,
                "active": true
            }]
        }));
    }
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

#[test]
fn float_export_matches_playback_and_frame_range() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let raw = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 53)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    // A seam inside the range would jump back and fade Main (RenderBlockLoop.cpp 541-556).
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(0.0);
    manifest["transport"]["loopEnd"] = json!(0.01);
    manifest["transport"]["metronomeOn"] = json!(true);
    let doc = doc.with_manifest(manifest).unwrap();
    let out = root.path().join("section.wav");
    let report = export_mix(
        &doc,
        &out,
        &ExportOptions {
            range: Some(123..FRAMES as u64 + 13),
            block_size: 129,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let audio = Audio::read(&out).unwrap();
    assert_eq!(audio.sample_rate, RATE);
    assert_eq!(audio.frames.len() as u64, report.frames);
    assert_eq!(audio.frames[..FRAMES - 123], raw.frames[123..]);
    assert_eq!(audio.frames[FRAMES - 123..], [[0.0; 2]; 13]);
    assert_eq!(doc.manifest()["transport"]["loopOn"], true);
    assert_eq!(doc.manifest()["transport"]["metronomeOn"], true);
}

#[test]
fn chamber_switches_at_the_same_sample_in_serial_and_parallel_exports() {
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 2, 12_000);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":20,"params":[0,1,1,0]}]);
    let fixed = doc.with_manifest(manifest.clone()).unwrap();
    manifest["tracks"][0]["automation"] = json!([{
        "target":2, "deviceIndex":0, "paramIndex":6,
        "points":[{"beat":0,"value":0},{"beat":0.125,"value":0},{"beat":0.125,"value":0.375}]
    }]);
    let single = doc.with_manifest(manifest.clone()).unwrap();
    manifest["tracks"][0]["automation"][0]["points"]
        .as_array_mut()
        .unwrap()
        .extend([
            json!({"beat":0.2,"value":0.375}),
            json!({"beat":0.2,"value":0}),
        ]);
    let switched = doc.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let options = ExportOptions {
        range: Some(0..12_000),
        block_size: 512,
        ..Default::default()
    };
    let serial = root.path().join("serial.wav");
    export_mix(&switched, &serial, &options, &cancel).unwrap();
    let samples = Audio::read(&serial).unwrap().frames;
    let reference = Renderer::prepare(&fixed, RATE)
        .unwrap()
        .render(12_000, 512)
        .unwrap();
    // At 120 BPM beat 0.125 is frame 3000. The compatible IR needs two
    // 1024-frame hops to warm up, then the crossfade starts at zero gain.
    assert_eq!(
        samples
            .iter()
            .zip(&reference.frames)
            .position(|(a, b)| a != b),
        Some(3000 + 2048 + 1)
    );
    // The second edit arrives during the first morph. It must start when
    // that morph ends, even inside a callback.
    let once = Renderer::prepare(&single, RATE)
        .unwrap()
        .render(12_000, 512)
        .unwrap();
    assert_eq!(
        samples.iter().zip(&once.frames).position(|(a, b)| a != b),
        Some(3000 + 2048 + 1536 + 2048 + 1)
    );
    let parallel = root.path().join("parallel.wav");
    export_mix_with_renderer(
        &switched,
        &parallel,
        &ExportOptions {
            block_size: 127,
            ..options
        },
        &cancel,
        |doc, rate| Ok(ndms_engine::ParallelOfflineRenderer::prepare(doc, rate, 2)?),
    )
    .unwrap();
    assert_eq!(fs::read(serial).unwrap(), fs::read(parallel).unwrap());
}

#[test]
fn adjacent_ranges_each_start_from_a_seek_across_block_sizes() {
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 1, FRAMES);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([
        {"builtinKind": 1, "params": [-36, 4, 10, 120, 0, 6, 100, 2]}
    ]);
    let wet = doc.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let plain = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 199)
        .unwrap();
    let write = |name: &str, range, block_size| {
        let output = root.path().join(name);
        export_mix(
            &wet,
            &output,
            &ExportOptions {
                range: Some(range),
                block_size,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        Audio::read(&output).unwrap().frames
    };
    let full = write("full.wav", 0..FRAMES as u64, 127);
    assert_eq!(write("lead.wav", 0..2501, 64), full[..2501]);
    // AudioExporter.cs 173-175 seeks, so the compressor starts at rest.
    let mut fresh = Renderer::prepare(&wet, RATE).unwrap();
    fresh.seek(2501);
    let fresh = fresh.render(FRAMES - 2501, 127).unwrap().frames;
    assert_eq!(write("rest.wav", 2501..FRAMES as u64, 317), fresh);
    assert_ne!(fresh, full[2501..]);
    assert_ne!(full, plain.frames);
}

#[test]
fn exports_and_freezes_default_to_the_native_call_length() {
    use ndms_export::{bounce_range, freeze_track};

    const TOTAL: usize = 20_000;
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 2, TOTAL);
    let mut manifest = doc.manifest().clone();
    let point = |frame: usize, value| json!({"beat":frame as f64 / 24_000.0, "value":value});
    // Each output step falls 25 frames before a multiple of 256.
    for (track, edits) in [(0, [743, 9191]), (1, [1255, 16_359])] {
        manifest["tracks"][track]["devices"] = json!([{"builtinKind":6}]);
        manifest["tracks"][track]["automation"] = json!([
            {"target":2, "deviceIndex":0, "paramIndex":6, "points":[
                point(0, 2), point(edits[0], 2), point(edits[0], 8),
                point(edits[1], 8), point(edits[1], 3)
            ]}
        ]);
    }
    let doc = doc.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let options = |range: Option<std::ops::Range<u64>>, block_size: Option<usize>| {
        let options = ExportOptions {
            range,
            ..Default::default()
        };
        ExportOptions {
            block_size: block_size.unwrap_or(options.block_size),
            ..options
        }
    };
    let output = root.path().join("mix.wav");
    let export = |options: ExportOptions| {
        let _ = fs::remove_file(&output);
        export_mix(&doc, &output, &options, &cancel).unwrap();
        Audio::read(&output).unwrap().frames
    };
    let render = |block| {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let frames = renderer.duration_frames() as usize;
        renderer.render(frames, block).unwrap().frames
    };

    let native = export(options(None, None));
    assert_eq!(native, render(8192));
    // An explicit block size keeps its own result.
    for block in [128, 256] {
        let short = export(options(None, Some(block)));
        assert_eq!(short, render(block));
        let first = short.iter().zip(&native).position(|(a, b)| a != b);
        assert_eq!(first, Some(743), "block {block}");
    }

    // A range starts its own calls after a seek (AudioExporter.cs 173-175), and its last call
    // is short.
    for range in [700..701, 700..900, 8000..20_000] {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        renderer.seek(range.start as u64);
        let expected = renderer.render(range.len(), 8192).unwrap().frames;
        let range = range.start as u64..range.end as u64;
        assert_eq!(
            export(options(Some(range.clone()), None)),
            expected,
            "{range:?}"
        );
    }

    // Stems, a freeze and a bounce make the same calls.
    let stems = root.path().join("stems");
    export_stems(&doc, &stems, &options(None, None), &cancel).unwrap();
    let mut files: Vec<_> = fs::read_dir(&stems)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    assert_eq!(files.len(), 2);
    let taps = [0, 1].map(|track| {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        renderer.prepare_track_capture(track).unwrap();
        let mut tap = vec![[0.0; 2]; TOTAL];
        for tap in tap.chunks_mut(8192) {
            let mut main = vec![[0.0; 2]; tap.len()];
            renderer
                .process_offline_freeze_tap(&mut main, track, tap)
                .unwrap();
        }
        tap
    });
    for (track, (file, tap)) in files.iter().zip(&taps).enumerate() {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][1 - track]["mute"] = json!(true);
        let isolated = doc.with_manifest(manifest).unwrap();
        let mut renderer = Renderer::prepare(&isolated, RATE).unwrap();
        let expected = renderer.render(native.len(), 8192).unwrap().frames;
        assert_eq!(Audio::read(file).unwrap().frames, expected, "stem {track}");

        let frozen = freeze_track(&doc, track, TOTAL as u64, RATE, &cancel).unwrap();
        // The freeze goes on for its tail, so only its whole calls match the shorter capture.
        assert_eq!(
            frozen.audio().frames[..16_384],
            tap[..16_384],
            "freeze {track}"
        );
        let bounced = bounce_range(&doc, track, 0..TOTAL as u64, RATE, &cancel).unwrap();
        assert_eq!(bounced.frames, tap[..], "bounce {track}");
    }
}

#[test]
fn modulated_flux_arp_matches_playback_in_export_freeze_and_bounce() {
    use ndms_export::{bounce_range, freeze_track};

    let root = TempDir::new().unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([{
        "type": 1,
        "instrument": {"kind": 11},
        "midiClips": [{
            "startBeat": 0,
            "lengthBeats": 0.8,
            "notes": [
                {"pitch": 57, "start": 777.0 / 24000.0, "length": 0.6, "velocity": 0.8},
                {"pitch": 64, "start": 777.0 / 24000.0, "length": 0.6, "velocity": 0.7}
            ]
        }],
        "midiEffects": [{"kind": 0, "params": [5, 1, 8, 0.6]}],
        "devices": [{"builtinKind": 4}],
        "modulators": [{"id": 3, "kind": 0, "waveform": 3, "tempoSync": false, "rateHz": 13.0}],
        "cvLinks": [{"source": 3, "device": 0, "param": 7}],
        "automation": [{"target": 0, "points": [
            {"beat": 0.0, "value": 0.8, "curve": 0.4}, {"beat": 0.5, "value": 0.35}
        ]}]
    }]);
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let range = 4079..15791;
    let play = |start: usize| {
        let mut playback = Renderer::prepare(&doc, RATE).unwrap();
        playback.seek(start as u64);
        let mut main = vec![[0.0; 2]; range.end - start];
        let mut tap = main.clone();
        for (out, pre_fader) in main.chunks_mut(193).zip(tap.chunks_mut(193)) {
            playback.process_track_tap(out, 0, pre_fader).unwrap();
        }
        (main, tap)
    };
    let (main, tap) = play(0);
    // A range export and a bounce seek to their start (AudioExporter.cs 173-175).
    let (range_main, range_tap) = play(range.start);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["notes"] = json!([]);
    let no_notes = doc.with_manifest(manifest).unwrap();
    let no_notes = Renderer::prepare(&no_notes, RATE)
        .unwrap()
        .render(1024, 193)
        .unwrap();
    assert_eq!(
        main.iter().zip(&no_notes.frames).position(|(a, b)| a != b),
        Some(777),
        "the first arpeggiated note changes Flux at its authored sample"
    );
    assert!(tap[range.clone()].iter().any(|f| f[0].abs() > 0.01));

    for control in ["midiEffects", "cvLinks", "automation"] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0][control] = json!([]);
        let dry = doc.with_manifest(manifest).unwrap();
        let dry = Renderer::prepare(&dry, RATE)
            .unwrap()
            .render(range.end, 193)
            .unwrap();
        assert!(
            dry.frames[range.clone()] != main[range.clone()],
            "{control}"
        );
    }

    let cancel = AtomicBool::new(false);
    for block_size in [113, 32_768] {
        let out = root.path().join(format!("modulation-{block_size}.wav"));
        export_mix(
            &doc,
            &out,
            &ExportOptions {
                range: Some(range.start as u64..range.end as u64),
                block_size,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        assert_pcm(
            &Audio::read(&out).unwrap().frames,
            &range_main,
            ExportFormat::WavF32,
            "mix",
        );
    }
    let frozen = freeze_track(&doc, 0, range.end as u64, RATE, &cancel).unwrap();
    assert_pcm(
        &frozen.audio().frames[..range.end],
        &tap,
        ExportFormat::WavF32,
        "freeze",
    );
    let bounce =
        bounce_range(&doc, 0, range.start as u64..range.end as u64, RATE, &cancel).unwrap();
    assert_pcm(&bounce.frames, &range_tap, ExportFormat::WavF32, "bounce");
}

/// One LFO drives a synth control, the pitch of an arpeggio that Hold keeps without an end and
/// Note Length's gate. The song has no length of its own, so the caller chooses the range.
#[test]
fn cables_into_a_synth_and_midi_effects_export_as_they_play_with_a_held_arpeggio() {
    use ndms_export::{bounce_range, freeze_track};

    let root = TempDir::new().unwrap();
    let link = |[kind, device, param]: [i32; 3], base: f32| json!({"source":3,"targetKind":kind,"device":device,"param":param,"base":base,"depth":0.25});
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{
        "type": 1,
        "instrument": {"kind": 6},
        "midiClips": [{"startBeat": 0, "lengthBeats": 0.5, "notes": [
            {"pitch": 57, "start": 0.0, "length": 0.2, "velocity": 0.8},
            {"pitch": 64, "start": 0.0, "length": 0.2, "velocity": 0.7}
        ]}],
        "midiEffects": [{"kind": 0, "params": [5, 1, 8, 0.6, 1, 0, 0, 0, 1]}, {"kind": 3}],
        "modulators": [{"id": 3, "kind": 0, "waveform": 3, "tempoSync": false, "rateHz": 9.0}],
        "cvLinks": [link([1, -1, 42], 0.5), link([2, 0, 10], 0.0), link([2, 1, 1], 1.0)]
    }]);
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut playback = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(playback.duration_frames(), u64::MAX);
    let range = 4079..47_791;
    let mut main = vec![[0.0; 2]; range.end];
    let mut tap = main.clone();
    for (out, pre_fader) in main.chunks_mut(193).zip(tap.chunks_mut(193)) {
        playback.process_track_tap(out, 0, pre_fader).unwrap();
    }
    assert!(
        main[range.end - 6000..].iter().any(|f| f[0].abs() > 0.01),
        "the arpeggio goes on after its keys are up"
    );
    for index in 0..3 {
        let mut manifest = doc.manifest().clone();
        let links = manifest["tracks"][0]["cvLinks"].as_array_mut().unwrap();
        links.remove(index);
        let without = doc.with_manifest(manifest).unwrap();
        let mut without = Renderer::prepare(&without, RATE).unwrap();
        let mut frames = vec![[0.0; 2]; range.end];
        without.process(&mut frames);
        assert!(frames != main, "cable {index}");
    }

    let cancel = AtomicBool::new(false);
    let out = root.path().join("cables.wav");
    let options = ExportOptions {
        range: Some(range.start as u64..range.end as u64),
        ..Default::default()
    };
    export_mix(&doc, &out, &options, &cancel).unwrap();
    let mixed = Audio::read(&out).unwrap().frames;
    // A range export and a bounce seek to their start (AudioExporter.cs 173-175,
    // TrackFreezer.cs 107-112).
    playback.seek(range.start as u64);
    let mut sought = vec![[0.0; 2]; range.len()];
    let mut sought_tap = sought.clone();
    for (out, pre_fader) in sought.chunks_mut(193).zip(sought_tap.chunks_mut(193)) {
        playback.process_track_tap(out, 0, pre_fader).unwrap();
    }
    assert_pcm(&mixed, &sought, ExportFormat::WavF32, "mix");
    let frozen = freeze_track(&doc, 0, range.end as u64, RATE, &cancel).unwrap();
    assert_pcm(
        &frozen.audio().frames[..range.end],
        &tap,
        ExportFormat::WavF32,
        "freeze",
    );
    let bounce =
        bounce_range(&doc, 0, range.start as u64..range.end as u64, RATE, &cancel).unwrap();
    assert_pcm(&bounce.frames, &sought_tap, ExportFormat::WavF32, "bounce");
}

#[test]
fn bounce_renders_streamed_wav_pages_or_reports_a_read_failure() {
    use std::sync::Arc;

    use ndms_export::bounce_range;
    use ndms_media::{DiskAudio, WavReader};

    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 1, 120_000, |_, _| [0.125, -0.25]);
    let path = root
        .path()
        .canonicalize()
        .unwrap()
        .join("test-source-0.wav");
    let reader = WavReader::open(fs::File::open(&path).unwrap()).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!(path);
    let doc = doc
        .with_streamed_sample_file(
            path.parent().unwrap(),
            &path,
            Arc::new(DiskAudio::new(reader)),
        )
        .unwrap()
        .with_manifest(manifest)
        .unwrap();

    let cancel = AtomicBool::new(false);
    let range = 0..100_000;
    let bounce = bounce_range(&doc, 0, range.clone(), RATE, &cancel).unwrap();
    assert_eq!(bounce.frames.len(), range.end as usize);
    let after_fade = RATE as usize * 3 / 1000;
    assert!(
        bounce.frames[after_fade..]
            .iter()
            .all(|&f| f == [0.125, -0.25])
    );

    // Keep the initial pages readable and make a later page fail after the WAV was opened.
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(600_000)
        .unwrap();
    assert!(matches!(
        bounce_range(&doc, 0, range, RATE, &cancel),
        Err(ExportError::Render(RenderError::Streaming(
            "WAV page read failed"
        )))
    ));
}

#[test]
fn master_and_stem_pcm_match_nota_at_clipping_and_half_step_boundaries() {
    // Inject the same signal as the codec probes, bypassing the mixer's ±1 limiter.
    struct Signal {
        cursor: usize,
        half_step: f32,
    }

    impl ExportRenderer for Signal {
        fn sample_rate(&self) -> f64 {
            f64::from(RATE)
        }
        fn position(&self) -> u64 {
            self.cursor as u64
        }
        fn duration_frames(&self) -> u64 {
            8
        }
        fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
            let samples = [-1.25, 1.25, self.half_step, -self.half_step];
            for frame in output {
                *frame = [samples.get(self.cursor).copied().unwrap_or(0.0), 0.0];
                self.cursor += 1;
            }
            Ok(())
        }
    }

    // WavWriter and PcmDitherConverter use different rounding rules and negative limits.
    for (format, dither, codes) in [
        (
            ExportFormat::Flac16,
            false,
            [-32767, 0, 32767, 0, 3, 0, -3, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            ExportFormat::Flac16,
            true,
            [-32767, 0, 32767, 0, 2, 0, -2, 0, 0, -1, 1, 0, 0, 0, 1, -1],
        ),
        (
            ExportFormat::Flac24,
            true,
            [-8388607, 0, 8388607, 0, 3, 0, -3, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            ExportFormat::Wav16,
            false,
            [-32768, 0, 32767, 0, 2, 0, -2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            ExportFormat::Wav24,
            false,
            [-8388607, 0, 8388607, 0, 2, 0, -2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
    ] {
        let unit = if matches!(format, ExportFormat::Wav16 | ExportFormat::Flac16) {
            32768.0
        } else {
            8388608.0
        };
        let prepare = |_: &ProjectDocument, _: u32| {
            Ok(Signal {
                cursor: 0,
                half_step: 2.5 / (unit - 1.0),
            })
        };
        let root = TempDir::new().unwrap();
        let doc = impulses(root.path(), 1, 8);
        let options = ExportOptions {
            format,
            dither,
            block_size: 3,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mix = root.path().join(format!("mix.{}", format.extension()));
        export_mix_with_renderer(&doc, &mix, &options, &cancel, prepare).unwrap();
        let set = export_stems_with_renderer(
            &doc,
            &root.path().join("stems"),
            &options,
            &cancel,
            prepare,
        )
        .unwrap();
        for file in [&mix, &set.files[0]] {
            let samples = decode(file).unwrap().0.frames;
            let actual: Vec<_> = samples
                .as_flattened()
                .iter()
                .map(|x| (x * unit) as i32)
                .collect();
            assert_eq!(actual, codes, "{format:?} dither={dither} {file:?}");
        }
    }
}

#[test]
fn encoders_round_trip_and_dither_only_affects_sixteen_bits() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let mix = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 52)
        .unwrap();
    let cancel = AtomicBool::new(false);
    for (wav, flac, bits) in [
        (ExportFormat::Wav16, ExportFormat::Flac16, 16),
        (ExportFormat::Wav24, ExportFormat::Flac24, 24),
    ] {
        let wav_path = root.path().join(format!("{bits}.wav"));
        let flac_path = root.path().join(format!("{bits}.flac"));
        let flac_dither = root.path().join(format!("dither-{bits}.flac"));
        let wav_dither = root.path().join(format!("dither-{bits}.wav"));
        for (format, path, dither) in [
            (wav, &wav_path, false),
            (flac, &flac_path, false),
            (wav, &wav_dither, true),
            (flac, &flac_dither, true),
        ] {
            export_mix(
                &doc,
                path,
                &ExportOptions {
                    format,
                    dither,
                    block_size: 113,
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap();
        }
        let (audio, channels) = decode(&flac_path).unwrap();
        let flac_pcm = audio.frames;
        assert_eq!(channels, 2);
        assert_eq!(flac_pcm.len(), FRAMES);
        let wav_pcm = decode(&wav_path).unwrap().0.frames;
        assert_pcm(&wav_pcm, &mix.frames, wav, "WAV");
        assert_pcm(&flac_pcm, &mix.frames, flac, "FLAC");
        for (path, clean) in [(&wav_dither, &wav_pcm), (&flac_dither, &flac_pcm)] {
            let noisy = decode(path).unwrap().0.frames;
            assert_eq!(noisy == *clean, bits != 16);
            for (a, b) in noisy.as_flattened().iter().zip(clean.as_flattened()) {
                assert!((a - b).abs() <= 1.0 / 32768.0);
            }
        }
        let single_frame = root.path().join(format!("one-frame-{bits}.flac"));
        export_mix(
            &doc,
            &single_frame,
            &ExportOptions {
                format: flac,
                range: Some(2048..2049),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(decode(&single_frame).unwrap().0.frames, [flac_pcm[2048]]);
    }

    for format in [ExportFormat::WavF32, ExportFormat::Mp3] {
        let make_output = |dither| {
            let output = root
                .path()
                .join(format!("test-{dither}.{}", format.extension()));
            export_mix(
                &doc,
                &output,
                &ExportOptions {
                    format,
                    dither,
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap();
            fs::read(output).unwrap()
        };
        assert!(make_output(false) == make_output(true), "{format:?}");
    }

    let out = root.path().join("test-false.mp3");
    let decoded = decode_with_metadata(&out).unwrap();
    assert_eq!(decoded.metadata.channels, 2);
    assert!(decoded.metadata.delay_frames.is_some_and(|delay| delay > 0));
    assert!(
        decoded
            .metadata
            .padding_frames
            .is_some_and(|padding| padding > 0)
    );
    let pcm = decoded.audio.frames;
    assert_eq!(pcm.len(), FRAMES);
    for (decoded, original) in pcm[2048].into_iter().zip(mix.frames[2048]) {
        assert!((decoded - original).abs() < 0.08, "{decoded} vs {original}");
    }
}

#[test]
fn warp_export_rebuilds_for_each_format_rate_and_keeps_the_play_window() {
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 1, 9600);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"][0]["audioClips"][0] = json!({
        "sample": "test-source-0.wav",
        "startBeat": 0.125,
        "warpEnabled": 1,
        "warpMode": 3,
        "warpPlayStart": 0.125,
        "warpPlayEnd": 0.625,
        "warpMarkers": [{"src": 0, "beat": 0.0}, {"src": 9600, "beat": 0.75}]
    });
    let doc = doc.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    for rate in [48_000, 96_000, 44_100, 88_200, 48_000] {
        let start = (f64::from(rate) / 16.0).round() as usize;
        let end = (f64::from(rate) * 5.0 / 16.0).round() as usize;
        let mut renderer = Renderer::prepare(&doc, rate).unwrap();
        assert_eq!(renderer.duration_frames(), end as u64, "{rate}");
        let reference = renderer.render(end + 97, 257).unwrap().frames;
        assert!(reference[..start].iter().all(|&f| f == [0.0; 2]));
        let late = &reference[end - rate as usize / 64..end];
        let rms = (late.iter().map(|f| f[0] * f[0]).sum::<f32>() / late.len() as f32).sqrt();
        assert!(rms > 0.01, "{rate}: final warped interval RMS {rms}");
        assert!(reference[end..].iter().all(|&f| f == [0.0; 2]));

        for format in [
            ExportFormat::F32le,
            ExportFormat::Wav16,
            ExportFormat::Wav24,
            ExportFormat::WavF32,
            ExportFormat::Flac16,
            ExportFormat::Flac24,
            ExportFormat::Mp3,
        ] {
            if format == ExportFormat::Mp3 && rate > 48_000 {
                continue;
            }
            let label = format!("{format:?}-{rate}");
            let mut previous = None;
            for block_size in [113, 32_768] {
                let path = root
                    .path()
                    .join(format!("{label}-{block_size}.{}", format.extension()));
                let report = export_mix(
                    &doc,
                    &path,
                    &ExportOptions {
                        format,
                        sample_rate: rate,
                        block_size,
                        ..Default::default()
                    },
                    &cancel,
                )
                .unwrap_or_else(|err| panic!("{label}: {err}"));
                assert_eq!(report.frames, end as u64, "{label}");
                let frames = if format == ExportFormat::F32le {
                    let raw = fs::read(&path).unwrap();
                    assert_eq!(raw.len(), end * 8, "{label}");
                    raw.chunks_exact(8)
                        .map(|f| {
                            [0, 4].map(|offset| {
                                f32::from_le_bytes(f[offset..offset + 4].try_into().unwrap())
                            })
                        })
                        .collect()
                } else {
                    let decoded = decode_with_metadata(&path).unwrap();
                    assert_eq!(decoded.metadata.sample_rate, rate, "{label}");
                    decoded.audio.frames
                };
                assert_pcm(&frames, &reference[..end], format, &label);
                let encoded = fs::read(&path).unwrap();
                if let Some(previous) = previous.as_ref() {
                    assert!(
                        *previous == encoded,
                        "{label}: encoded bytes depend on block size"
                    );
                }
                previous = Some(encoded);
                fs::remove_file(&path).unwrap();
            }
        }
    }
}

#[test]
fn master_encoder_matrix_preserves_container_rate_depth_bitrate_and_range() {
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 1, FRAMES);
    let cancel = AtomicBool::new(false);
    let range = 203..5126;
    for rate in [44_100, 48_000, 88_200, 96_000] {
        let reference = Renderer::prepare(&doc, rate)
            .unwrap()
            .render(range.end, 257)
            .unwrap();
        let expected = &reference.frames[range.clone()];
        for (format, kind, bits, kbps) in [
            (ExportFormat::Wav16, InputFormat::Wav, 16, 0),
            (ExportFormat::Wav24, InputFormat::Wav, 24, 0),
            (ExportFormat::WavF32, InputFormat::Wav, 32, 0),
            (ExportFormat::Flac16, InputFormat::Flac, 16, 0),
            (ExportFormat::Flac24, InputFormat::Flac, 24, 0),
            (ExportFormat::Mp3, InputFormat::Mp3, 0, 128),
            (ExportFormat::Mp3, InputFormat::Mp3, 0, 192),
            (ExportFormat::Mp3, InputFormat::Mp3, 0, 256),
            (ExportFormat::Mp3, InputFormat::Mp3, 0, 320),
        ] {
            if kind == InputFormat::Mp3 && rate > 48_000 {
                continue;
            }
            let label = format!("{format:?}-{rate}-{kbps}");
            let path = root.path().join(format!("{label}.{}", format.extension()));
            let report = export_mix(
                &doc,
                &path,
                &ExportOptions {
                    format,
                    sample_rate: rate,
                    range: Some(range.start as u64..range.end as u64),
                    mp3_bitrate_kbps: kbps,
                    block_size: 113,
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap_or_else(|err| panic!("{label}: {err}"));
            assert_eq!(report.frames, expected.len() as u64, "{label}");
            let decoded =
                decode_with_metadata(&path).unwrap_or_else(|err| panic!("{label}: {err}"));
            assert_eq!(decoded.metadata.format, kind, "{label}");
            assert_eq!(decoded.metadata.sample_rate, rate, "{label}");
            assert_eq!(decoded.metadata.channels, 2, "{label}");
            assert_eq!(decoded.audio.frames.len(), expected.len(), "{label}");
            match kind {
                InputFormat::Wav => {
                    let spec = hound::WavReader::open(&path).unwrap().spec();
                    assert_eq!(spec.bits_per_sample, bits, "{label}");
                    let format = if bits == 32 {
                        hound::SampleFormat::Float
                    } else {
                        hound::SampleFormat::Int
                    };
                    assert_eq!(spec.sample_format, format, "{label}");
                }
                InputFormat::Flac => {
                    let bytes = fs::read(&path).unwrap();
                    assert_eq!(&bytes[..4], b"fLaC", "{label}");
                    let stream_info = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
                    assert_eq!(stream_info >> 44, u64::from(rate), "{label}");
                    assert_eq!((stream_info >> 36 & 31) + 1, u64::from(bits), "{label}");
                    assert_eq!(stream_info & ((1 << 36) - 1), report.frames, "{label}");
                }
                InputFormat::Mp3 => {
                    assert_cbr_mp3(&path, rate, kbps, &label);
                    assert!(
                        decoded.metadata.delay_frames.is_some_and(|n| n > 0),
                        "{label}"
                    );
                    assert!(
                        decoded.metadata.padding_frames.is_some_and(|n| n > 0),
                        "{label}"
                    );
                }
                InputFormat::Aiff => unreachable!(),
            }
            assert_pcm(&decoded.audio.frames, expected, format, &label);
        }
    }
}

fn assert_cbr_mp3(path: &Path, rate: u32, kbps: u16, label: &str) {
    const BITRATES: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    let bytes = fs::read(path).unwrap();
    let mut data = bytes.as_slice();
    let mut frames = 0;
    while !data.is_empty() {
        assert!(data.len() >= 4, "{label}");
        assert_eq!(data[0], 0xff, "{label}");
        assert_eq!(data[1] & 0xfe, 0xfa, "{label}: MPEG-1 Layer III");
        assert_eq!((data[2] >> 2) & 3, u8::from(rate == 48_000), "{label}");
        let bitrate = BITRATES[usize::from(data[2] >> 4)];
        assert_ne!(bitrate, 0, "{label}");
        let size = (144_000 * bitrate / rate + u32::from(data[2] >> 1 & 1)) as usize;
        assert!(size <= data.len(), "{label}: truncated frame");
        if frames == 0 {
            let crc_size = if data[1] & 1 == 0 { 2 } else { 0 };
            let metadata_start = 4 + crc_size + 32;
            assert_eq!(
                &data[metadata_start..metadata_start + 4],
                b"Info",
                "{label}"
            );
        } else {
            assert_eq!(bitrate, u32::from(kbps), "{label}: frame {frames}");
        }
        data = &data[size..];
        frames += 1;
    }
    assert!(frames > 1, "{label}: no audio frames");
}

fn expected_pcm(sample: f32, format: ExportFormat) -> f32 {
    match format {
        ExportFormat::Wav16 => {
            (sample * 32767.0)
                .round_ties_even()
                .clamp(-32768.0, 32767.0)
                / 32768.0
        }
        ExportFormat::Wav24 => (sample.clamp(-1.0, 1.0) * 8388607.0).round_ties_even() / 8388608.0,
        ExportFormat::Flac16 => (sample.clamp(-1.0, 1.0) * 32767.0).round() / 32768.0,
        ExportFormat::Flac24 => (sample.clamp(-1.0, 1.0) * 8388607.0).round() / 8388608.0,
        ExportFormat::WavF32 | ExportFormat::F32le => sample,
        ExportFormat::Mp3 => unreachable!(),
    }
}

fn assert_pcm(actual: &[[f32; 2]], expected: &[[f32; 2]], format: ExportFormat, label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}");
    if format == ExportFormat::Mp3 {
        let (error, signal) = actual
            .as_flattened()
            .iter()
            .zip(expected.as_flattened())
            .fold((0.0_f32, 0.0_f32), |(error, signal), (actual, expected)| {
                (
                    error + (actual - expected).powi(2),
                    signal + expected.powi(2),
                )
            });
        assert!(
            error < 0.04 * signal,
            "{label}: relative squared PCM error {}",
            error / signal
        );
    }
    for (offset, (&actual, &expected)) in actual
        .as_flattened()
        .iter()
        .zip(expected.as_flattened())
        .enumerate()
    {
        if format == ExportFormat::Mp3 {
            assert!(
                (actual - expected).abs() < 0.08,
                "{label} sample {offset}: {actual} vs {expected}"
            );
        } else {
            assert_eq!(
                actual,
                expected_pcm(expected, format),
                "{label} sample {offset}"
            );
        }
    }
}

#[test]
fn stems_match_audio_and_instrument_ids_and_pcm_in_every_container() {
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 1, FRAMES);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["id"] = json!(42);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "id": 17, "type": 1, "volume": 1.0, "pan": 0.8,
        "instrument": {"kind": 0},
        "midiClips": [{"startBeat": 0.02, "lengthBeats": 0.2, "notes": [
            {"pitch": 57, "start": 0, "length": 0.15, "velocity": 0.75}
        ]}]
    }));
    let doc = doc.with_manifest(manifest).unwrap();
    let reference = [1, 0].map(|mute| {
        let mut isolated = doc.manifest().clone();
        isolated["tracks"][mute]["mute"] = json!(true);
        Renderer::prepare(&doc.with_manifest(isolated).unwrap(), RATE)
            .unwrap()
            .render(FRAMES, 257)
            .unwrap()
            .frames
    });
    for (track, stem) in reference.iter().enumerate() {
        let peak = stem
            .as_flattened()
            .iter()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()));
        assert!(peak > 0.05, "track {track} peak {peak}");
    }
    assert_ne!(reference[0], reference[1]);

    for (format, kind) in [
        (ExportFormat::WavF32, InputFormat::Wav),
        (ExportFormat::Flac24, InputFormat::Flac),
        (ExportFormat::Mp3, InputFormat::Mp3),
    ] {
        let directory = root.path().join(format.extension());
        let report = export_stems(
            &doc,
            &directory,
            &ExportOptions {
                format,
                range: Some(0..FRAMES as u64),
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(report.frames, FRAMES as u64);
        let expected_paths = ["01 Audio 42", "02 Inst 17"]
            .map(|name| directory.join(format!("{name}.{}", format.extension())));
        assert_eq!(report.files, expected_paths);
        assert_eq!(
            fs::read_dir(&directory).unwrap().count(),
            expected_paths.len()
        );
        for (path, expected) in expected_paths.iter().zip(&reference) {
            let stem = decode_with_metadata(path).unwrap();
            assert_eq!(stem.metadata.format, kind);
            assert_eq!(stem.metadata.sample_rate, RATE);
            assert_eq!(stem.metadata.channels, 2);
            assert_pcm(
                &stem.audio.frames,
                expected,
                format,
                &path.display().to_string(),
            );
        }
    }
}

#[test]
#[ignore = "Run in release mode to check two-minute WAV, FLAC and MP3 exports"]
fn long_streaming_exports_match_unencoded_render() {
    const START: usize = 4093;
    const END: usize = 120 * RATE as usize + 137;
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 1, END, |_, frame| {
        let t = frame as f64 / f64::from(RATE);
        let edge = frame.abs_diff(START).min(END - 1 - frame).min(512) as f32 / 512.0;
        [
            edge * 0.39 * (std::f64::consts::TAU * t * (431.0 + 17.0 * t)).sin() as f32,
            edge * 0.45 * (std::f64::consts::TAU * t * (6041.0 - 17.0 * t)).sin() as f32,
        ]
    });
    let reference = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(END, 1531)
        .unwrap();
    let reference = &reference.frames[START..];
    let cancel = AtomicBool::new(false);

    for (format, input_format) in [
        (ExportFormat::WavF32, InputFormat::Wav),
        (ExportFormat::Wav16, InputFormat::Wav),
        (ExportFormat::Wav24, InputFormat::Wav),
        (ExportFormat::Flac16, InputFormat::Flac),
        (ExportFormat::Flac24, InputFormat::Flac),
        (ExportFormat::Mp3, InputFormat::Mp3),
    ] {
        for block_size in [257, 10_007] {
            let label = format!("{format:?}/{block_size}");
            let path = root.path().join(format!("output.{}", format.extension()));
            let report = export_mix(
                &doc,
                &path,
                &ExportOptions {
                    format,
                    range: Some(START as u64..END as u64),
                    block_size,
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap_or_else(|error| panic!("{label}: {error}"));
            let decoded =
                decode_with_metadata(&path).unwrap_or_else(|error| panic!("{label}: {error}"));
            fs::remove_file(&path).unwrap();
            assert_eq!(report.frames, reference.len() as u64, "{label}");
            assert_eq!(decoded.metadata.format, input_format, "{label}");
            assert_eq!(decoded.metadata.sample_rate, RATE, "{label}");
            assert_eq!(decoded.metadata.channels, 2, "{label}");
            assert_eq!(decoded.audio.frames.len(), reference.len(), "{label}");

            if format == ExportFormat::Mp3 {
                assert!(
                    decoded.metadata.delay_frames.is_some_and(|delay| delay > 0),
                    "{label}"
                );
                assert!(
                    decoded
                        .metadata
                        .padding_frames
                        .is_some_and(|padding| padding > 0),
                    "{label}"
                );
            }
            for (offset, (actual, original)) in
                decoded.audio.frames.iter().zip(reference).enumerate()
            {
                for channel in 0..2 {
                    let actual = actual[channel];
                    let original = original[channel];
                    if format == ExportFormat::Mp3 {
                        assert!(
                            (actual - original).abs() < 0.08,
                            "{label} at frame {offset}, channel {channel}: {actual} vs {original}"
                        );
                    } else {
                        let expected = expected_pcm(original, format);
                        assert_eq!(
                            actual, expected,
                            "{label} at frame {offset}, channel {channel}"
                        );
                    }
                }
            }
        }
    }
}

/// ExportWindow.cs 217 adds the numerator in quarter beats when there are no markers.
#[test]
fn the_tail_of_an_unmarked_song_is_the_numerator_in_quarter_beats() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    for (numerator, denominator, frames) in [(3, 4, 72_000), (6, 8, 144_000), (7, 8, 168_000)] {
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["bpm"] = json!(120);
        manifest["transport"]["timeSigNumerator"] = json!(numerator);
        manifest["transport"]["timeSigDenominator"] = json!(denominator);
        let doc = doc.with_manifest(manifest).unwrap();
        let options = ExportOptions {
            range: Some(0..480),
            one_bar_tail: true,
            ..Default::default()
        };
        let out = root.path().join(format!("{numerator}-{denominator}.wav"));
        let report = export_mix(&doc, &out, &options, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.frames, 480 + frames, "{numerator}/{denominator}");
    }
}

/// The tail follows the hidden base signature, not the last marker (ExportWindow.cs 48, 217).
#[test]
fn stems_sum_to_normalized_mix_and_tail_uses_the_base_numerator() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 4, FRAMES);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 6, "denominator": 8}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    let options = ExportOptions {
        range: Some(0..96_000),
        one_bar_tail: true,
        normalize: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("mix.wav");
    let stems = root.path().join("stems");
    let single = export_mix(&doc, &mix, &options, &cancel).unwrap();
    let set = export_stems(&doc, &stems, &options, &cancel).unwrap();
    assert_eq!(single.frames, 192_000);
    assert_eq!(single.frames, set.frames);
    assert_eq!(single.gain, set.gain);
    assert_eq!(set.files.len(), 4);
    let mut sum = vec![[0.0_f32; 2]; set.frames as usize];
    for file in set.files {
        let stem = Audio::read(&file).unwrap();
        assert_eq!(stem.frames.len(), sum.len());
        for (left, right) in sum.iter_mut().zip(stem.frames) {
            left[0] += right[0];
            left[1] += right[1];
        }
    }
    for (sum, actual) in sum
        .iter()
        .flatten()
        .zip(Audio::read(&mix).unwrap().frames.iter().flatten())
    {
        assert!((sum - actual).abs() < 1e-6, "{sum} vs {actual}");
    }
}

/// The pinned engine renders this range after `nota_transport_seek`, as AudioExporter.cs 173-175
/// does: the Delay is empty and the clip starts between two samples.
#[test]
fn a_range_starts_from_a_seek_like_nota() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 1, 98_304, |_, i| {
        let sample = |step, range| ((i * step % range) as f32 - (range / 2) as f32) / 256.0;
        match i {
            300..5000 | 51_000..53_000 | 60_123..60_200 | 75_001..98_304 => {
                [sample(17, 113), sample(13, 97)]
            }
            _ => [0.0; 2],
        }
    });
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(117);
    manifest["mixer"]["panLaw"] = json!("balance");
    manifest["tracks"][0]["volume"] = json!(1);
    manifest["tracks"][0]["pan"] = json!(0);
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":3}]);
    let doc = doc.with_manifest(manifest).unwrap();
    let output = root.path().join("range.wav");
    // Beat 0.1015 at 117 BPM is sample 2498.4615.
    let start = 0.1015 * 60.0 / 117.0 * f64::from(RATE);
    export_mix(
        &doc,
        &output,
        &ExportOptions {
            range: Some(2498..42_498),
            start_phase: start - 2498.0,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let pcm = Audio::read(&output).unwrap().frames;
    for (frame, expected) in [
        (0, [0.082_843_57, 0.065_739_42]),
        (1, [0.014_873_172, 0.004_313_220_3]),
        (2, [-0.069_903_91, -0.071_539_97]),
        (1200, [-0.019_632_587, 0.032_869_71]),
        (2501, [-0.051_014_982, 0.047_891_617]),
        // Playback from the song start still hears an echo here.
        (12_000, [0.0, 0.0]),
        (25_001, [0.008_425_428, 0.001_701_723_8]),
        (26_001, [-0.011055544, 0.002_527_370_4]),
        (39_000, [0.001_170_785_7, 0.002_642_423_8]),
    ] {
        let actual: [f32; 2] = pcm[frame];
        assert!(
            (0..2).all(|c| (actual[c] - expected[c]).abs() <= 2e-6),
            "{frame}: {actual:?} vs {expected:?}"
        );
    }
}

#[test]
fn wav_headers_match_nota_at_every_depth() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    for (format, code, bits) in [
        (ExportFormat::Wav16, 1_u8, 16_u8),
        (ExportFormat::Wav24, 1, 24),
        (ExportFormat::WavF32, 3, 32),
    ] {
        let path = root.path().join(format!("{bits}.wav"));
        let options = ExportOptions {
            format,
            range: Some(0..100),
            ..Default::default()
        };
        export_mix(&doc, &path, &options, &AtomicBool::new(false)).unwrap();
        let file = fs::read(path).unwrap();
        let align = bits / 4;
        let data = 100 * u32::from(align);
        // WavWriter.cs 64-88 and 151-156.
        let mut header = b"RIFF".to_vec();
        header.extend((36 + data).to_le_bytes());
        header.extend(b"WAVEfmt \x10\0\0\0");
        header.extend([code, 0, 2, 0]);
        header.extend(RATE.to_le_bytes());
        header.extend((RATE * u32::from(align)).to_le_bytes());
        header.extend([align, 0, bits, 0]);
        header.extend(b"data");
        header.extend(data.to_le_bytes());
        assert_eq!(file[..44], header, "{bits}");
        assert_eq!(file.len() as u32, 44 + data, "{bits}");
    }
}

#[test]
fn normalization_matches_nota_scanner_through_the_last_frame() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 1, 1024, |_, frame| {
        if (254..256).contains(&frame) {
            [0.1, -0.5]
        } else {
            [0.0; 2]
        }
    });
    let normalized = |end: u64, block_size| {
        let path = root
            .path()
            .join(format!("normalized-{end}-{block_size}.wav"));
        let options = ExportOptions {
            normalize: true,
            range: Some(0..end),
            block_size,
            ..Default::default()
        };
        export_mix(&doc, &path, &options, &AtomicBool::new(false)).unwrap();
        let frames = Audio::read(&path).unwrap().frames;
        assert_eq!(frames.len() as u64, end);
        assert_eq!(frames[254], frames[255]);
        assert!(frames[..254].iter().all(|frame| *frame == [0.0; 2]));
        assert!(frames[255][1].abs() > frames[255][0].abs());
        frames[255][1]
    };
    // A segment counts once the sample after it is known (TruePeakScanner.cs 41-46), and the
    // interpolated peak between two samples of 0.5 is 0.5625.
    for (end, block_size, peak) in [(256, 255, 0.5), (257, 255, 0.5625), (257, 256, 0.5625)] {
        let expected = -0.891_250_9 * 0.5 / peak;
        let actual = normalized(end, block_size);
        assert!(
            (actual - expected).abs() < 1e-6,
            "{end}: {actual} vs {expected}"
        );
    }
}

#[test]
fn mix_and_stems_do_not_publish_into_a_project_bundle() {
    let root = TempDir::new().unwrap();
    let bundle = root.path().join("source.nota");
    let samples = bundle.join("Samples");
    fs::create_dir_all(&samples).unwrap();
    let doc = impulses(&bundle, 1, FRAMES);
    let saved = fs::read(bundle.join("project.json")).unwrap();
    let cancel = AtomicBool::new(false);
    let options = ExportOptions::default();
    assert!(matches!(
        export_mix(&doc, &samples.join("new.wav"), &options, &cancel),
        Err(ExportError::Invalid(_))
    ));
    assert!(matches!(
        export_stems(&doc, &samples.join("new"), &options, &cancel),
        Err(ExportError::Invalid(_))
    ));
    assert_eq!(fs::read_dir(&samples).unwrap().count(), 0);
    assert_eq!(fs::read(bundle.join("project.json")).unwrap(), saved);
}

#[test]
fn existing_stem_folder_retains_unrelated_files_and_rejects_late_conflicts() {
    use ndms_export::{ExportProgress, StemDestination, export_stems_with_progress};

    let source = TempDir::new().unwrap();
    let doc = impulses(source.path(), 2, FRAMES);
    let out = TempDir::new().unwrap();
    let options = ExportOptions {
        stem_destination: StemDestination::ExistingFolder,
        format: ExportFormat::Flac24,
        ..Default::default()
    };
    let first = out.path().join("01 Audio 0.flac");
    let last = out.path().join("02 Audio 1.flac");
    let other = out.path().join("notes.txt");
    fs::write(&other, b"keep").unwrap();
    let cancel = AtomicBool::new(false);
    for conflict in [false, true] {
        let error = export_stems_with_progress(
            &doc,
            out.path(),
            &options,
            &cancel,
            |doc, rate| Ok(Renderer::prepare(doc, rate)?),
            |progress| {
                if progress == ExportProgress::Publishing {
                    assert!(!first.exists() && !last.exists());
                    if conflict {
                        fs::write(&last, b"late file").unwrap();
                    } else {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            },
        )
        .unwrap_err();
        assert!(!first.exists());
        if conflict {
            assert!(matches!(error, ExportError::DestinationExists(path) if path == last));
            assert_eq!(fs::read(&last).unwrap(), b"late file");
            fs::remove_file(&last).unwrap();
        } else {
            assert!(matches!(error, ExportError::Cancelled));
            cancel.store(false, Ordering::Relaxed);
        }
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
    }
    let report = export_stems(&doc, out.path(), &options, &cancel).unwrap();
    assert_eq!(report.files, [first.clone(), last.clone()]);
    assert!(decode(&first).unwrap().0.frames[2048][0] > 0.1);
    assert!(decode(&last).unwrap().0.frames[2051][0] > 0.1);
    let saved = fs::read(&first).unwrap();
    assert!(matches!(
        export_stems(&doc, out.path(), &options, &cancel),
        Err(ExportError::DestinationExists(path)) if path == first
    ));
    assert_eq!(fs::read(&first).unwrap(), saved);
    assert_eq!(fs::read(&other).unwrap(), b"keep");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 3);
    assert!(matches!(
        export_stems(&doc, source.path(), &options, &cancel),
        Err(ExportError::Invalid(_))
    ));
}

#[cfg(unix)]
#[test]
fn existing_stem_folder_never_follows_a_destination_symlink() {
    use std::os::unix::fs::symlink;
    let source = TempDir::new().unwrap();
    let doc = impulses(source.path(), 1, FRAMES);
    let out = TempDir::new().unwrap();
    let folder = out.path().join("stems");
    let alias = out.path().join("alias");
    fs::create_dir(&folder).unwrap();
    symlink(&folder, &alias).unwrap();
    let options = ExportOptions {
        stem_destination: ndms_export::StemDestination::ExistingFolder,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    assert!(matches!(
        export_stems(&doc, &alias, &options, &cancel),
        Err(ExportError::Invalid(_))
    ));
    let link = folder.join("01 Audio 0.wav");
    let victim = out.path().join("missing.wav");
    symlink(&victim, &link).unwrap();
    assert!(
        matches!(export_stems(&doc, &folder, &options, &cancel), Err(ExportError::DestinationExists(path)) if path == link)
    );
    assert_eq!(fs::read_link(&link).unwrap(), victim);
    assert!(!victim.exists());
}

#[test]
fn publishes_only_complete_outputs_and_keeps_existing_destinations() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let existing = root.path().join("already.wav");
    fs::write(&existing, b"unchanged").unwrap();
    let options = ExportOptions {
        block_size: 256,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    assert!(matches!(
        export_mix(&doc, &existing, &options, &cancel),
        Err(ExportError::DestinationExists(_))
    ));
    assert_eq!(fs::read(&existing).unwrap(), b"unchanged");

    let stems = root.path().join("stems");
    fs::create_dir(&stems).unwrap();
    assert!(matches!(
        export_stems(&doc, &stems, &options, &cancel),
        Err(ExportError::DestinationExists(_))
    ));

    struct CancelAfterBlock<'a> {
        inner: Renderer,
        cancel: &'a AtomicBool,
        destination: &'a Path,
    }

    impl ExportRenderer for CancelAfterBlock<'_> {
        fn sample_rate(&self) -> f64 {
            self.inner.sample_rate()
        }

        fn position(&self) -> u64 {
            self.inner.position()
        }

        fn duration_frames(&self) -> u64 {
            self.inner.duration_frames()
        }

        fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
            self.inner.process_offline(output)?;
            if self.position() == 4096 {
                fs::write(self.destination, b"created during export").unwrap();
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    let mut playback = Renderer::prepare(&doc, RATE).unwrap();
    let mut before_cancel = [[0.0; 2]; 2048];
    playback.process(&mut before_cancel);
    let before = fs::read_dir(root.path()).unwrap().count();
    for format in [
        ExportFormat::WavF32,
        ExportFormat::Flac24,
        ExportFormat::Mp3,
    ] {
        let out = root
            .path()
            .join(format!("cancelled.{}", format.extension()));
        let options = ExportOptions {
            format,
            ..options.clone()
        };
        let result = export_mix_with_renderer(&doc, &out, &options, &cancel, |doc, rate| {
            Ok(CancelAfterBlock {
                inner: Renderer::prepare(doc, rate)?,
                cancel: &cancel,
                destination: &out,
            })
        });
        assert!(matches!(result, Err(ExportError::Cancelled)), "{format:?}");
        assert_eq!(
            fs::read(&out).unwrap(),
            b"created during export",
            "{format:?}"
        );
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            before + 1,
            "{format:?}"
        );
        fs::remove_file(out).unwrap();
        cancel.store(false, Ordering::Relaxed);
    }
    assert_eq!(playback.position(), 2048);
    let mut continued = [[0.0; 2]; 64];
    playback.process(&mut continued);
    let expected = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(2048 + 64, 257)
        .unwrap();
    assert_eq!(continued, expected.frames[2048..]);
    assert!(continued[0][0] > 0.0);
    assert!(!playback.faulted());
    let fail = ExportOptions {
        format: ExportFormat::Mp3,
        sample_rate: 7_000,
        ..options
    };
    assert!(export_stems(&doc, &root.path().join("invalid"), &fail, &cancel).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), before);
    assert_eq!(fs::read(&existing).unwrap(), b"unchanged");
}

#[test]
#[ignore = "Run in release mode to measure the P16 ten-second export budget"]
fn four_track_wav_export_budget() {
    const TEN_SECONDS: usize = RATE as usize * 10;
    let root = TempDir::new().unwrap();
    let doc = tones(root.path(), 4, TEN_SECONDS);
    let expected = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(TEN_SECONDS, 256)
        .unwrap();
    let cancel = AtomicBool::new(false);
    let mut measures = Vec::new();
    for draw in 0..5 {
        let path = root.path().join(format!("timed-{draw}.wav"));
        let start = Instant::now();
        let report = export_mix(&doc, &path, &ExportOptions::default(), &cancel).unwrap();
        let conversion = start.elapsed();
        let output = Audio::read(&path).unwrap();
        let reopened = start.elapsed();
        assert_eq!(report.frames, TEN_SECONDS as u64);
        assert_eq!(output.frames, expected.frames);
        assert!(conversion < Duration::from_secs(2), "{conversion:?}");
        assert!(reopened < Duration::from_secs(4), "{reopened:?}");
        measures.push((conversion, reopened));
    }
    println!("{measures:?}");
}

#[test]
fn freeze_captures_a_solo_suppressed_track_and_cancels_before_publication() {
    use ndms_export::freeze_track_with_progress;
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let mut second_solo = doc.manifest().clone();
    second_solo["tracks"][1]["solo"] = json!(true);
    let solo = doc.with_manifest(second_solo).unwrap();
    let render = |doc: &ProjectDocument| {
        Renderer::prepare(doc, RATE)
            .unwrap()
            .render(FRAMES, 113)
            .unwrap()
            .frames
    };
    let original = render(&doc);
    assert_ne!(render(&solo), original);
    let cancel = AtomicBool::new(false);
    let prepare = |doc: &ProjectDocument, rate| Ok(Renderer::prepare(doc, rate)?);
    let mut progress = Vec::new();
    let state = freeze_track_with_progress(
        &solo,
        0,
        FRAMES as u64,
        RATE,
        &cancel,
        prepare,
        |done, total| progress.push((done, total)),
    )
    .unwrap()
    .into_state()
    .unwrap();
    let end = FRAMES as u64 + 2 * u64::from(RATE);
    assert_eq!(progress.first(), Some(&(0, end)));
    assert_eq!(progress.last(), Some(&(end, end)));
    assert!(
        progress
            .windows(2)
            .all(|p| p[0].0 <= p[1].0 && p[1].1 == end)
    );
    let (printed, reference) = doc.with_plugin_state(state.bytes()).unwrap();
    let mut saved = printed.manifest().clone();
    saved["tracks"][0]["frozenState"] = json!(reference);
    let printed = printed.with_manifest(saved).unwrap();
    assert_eq!(render(&printed), original);
    assert!(matches!(
        freeze_track_with_progress(
            &printed,
            0,
            FRAMES as u64,
            RATE,
            &cancel,
            prepare,
            |_, _| {}
        ),
        Err(ExportError::Invalid(_))
    ));
    let result =
        freeze_track_with_progress(&doc, 0, FRAMES as u64, RATE, &cancel, prepare, |done, _| {
            if done != 0 {
                cancel.store(true, Ordering::Release);
            }
        });
    assert!(matches!(result, Err(ExportError::Cancelled)));
    assert_eq!(render(&doc), original);
}

#[test]
fn bounce_captures_pre_fader_and_freeze_preserves_playback_and_edit_state() {
    use ndms_export::{bounce_range, freeze_track};

    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let original = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 113)
        .unwrap();
    let cancel = AtomicBool::new(false);
    let bounce = bounce_range(&doc, 0, 2045..2052, RATE, &cancel).unwrap();
    assert_eq!(bounce.frames.len(), 7);
    assert_eq!(bounce.frames[3], [0.35, -0.25]);
    assert_ne!(bounce.frames[3], original.frames[2048]);

    let frozen = freeze_track(&doc, 0, FRAMES as u64, RATE, &cancel).unwrap();
    assert_eq!(frozen.audio().frames.len(), FRAMES + 2 * RATE as usize);
    let playback = frozen.prepare(RATE).unwrap().render(FRAMES, 123).unwrap();
    assert_eq!(playback.frames, original.frames);
    let restored = frozen.unfreeze();
    assert_eq!(restored.manifest(), doc.manifest());
    assert_eq!(
        Renderer::prepare(&restored, RATE)
            .unwrap()
            .render(FRAMES, 177)
            .unwrap()
            .frames,
        original.frames
    );

    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        freeze_track(&doc, 0, FRAMES as u64, RATE, &cancel),
        Err(ExportError::Cancelled)
    ));
}

#[test]
fn stems_unmute_each_target_clear_other_solos_and_leave_the_master_alone() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 2, FRAMES, |track, frame| {
        if frame == 2100 {
            let x = if track == 0 { 0.25 } else { -0.25 };
            [x, -x]
        } else {
            [0.0; 2]
        }
    });
    let cancel = AtomicBool::new(false);
    for (case, mute, solo) in [
        ("opposite", false, false),
        ("muted", true, false),
        ("solo", true, true),
    ] {
        let mut manifest = doc.manifest().clone();
        for track in manifest["tracks"].as_array_mut().unwrap() {
            track["pan"] = json!(0);
            track["sends"] = json!([0.5]);
        }
        manifest["tracks"][0]["mute"] = json!(mute);
        manifest["tracks"][1]["solo"] = json!(solo);
        manifest["tracks"][1]["muteBeforeSolo"] = json!(solo);
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type":2, "returnIndex":0, "volume":0.5
        }));
        let doc = doc.with_manifest(manifest).unwrap();
        let original = doc.manifest().clone();
        let options = ExportOptions {
            normalize: true,
            ..Default::default()
        };
        let mix = root.path().join(format!("{case}.wav"));
        let master = export_mix(&doc, &mix, &options, &cancel).unwrap();
        let report = export_stems(&doc, &root.path().join(case), &options, &cancel).unwrap();
        assert_eq!(doc.manifest(), &original);
        assert_eq!(report.gain, master.gain);
        assert_eq!(report.files.len(), 2);
        let a = Audio::read(&report.files[0]).unwrap().frames;
        let b = Audio::read(&report.files[1]).unwrap().frames;
        let master = Audio::read(&mix).unwrap().frames;
        assert!(
            a[2100][0] > 0.1 && b[2100][0] < -0.1,
            "{case}: {:?} {:?}",
            a[2100],
            b[2100]
        );
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert_eq!(x.map(|v| -v), *y, "{case} frame {i}");
            assert_eq!(
                master[i],
                if mute { *y } else { [0.0; 2] },
                "{case} frame {i}"
            );
        }
        if !mute {
            assert_eq!(report.gain, 1.0);
        }
    }
}

#[test]
fn nota_stems_include_group_but_mute_both_parent_and_child_in_separate_passes() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["id"] = json!(46);
    tracks[0]["groupId"] = json!(2);
    tracks[1]["id"] = json!(51);
    tracks[1]["sends"] = json!([0.5]);
    tracks.push(json!({"id":67, "type":3, "solo":true}));
    tracks.push(json!({"id":21, "type":2, "returnIndex":0, "volume":0.5}));
    let doc = doc.with_manifest(manifest).unwrap();
    let options = ExportOptions::default();
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("master.wav");
    export_mix(&doc, &mix, &options, &cancel).unwrap();
    let master = Audio::read(&mix).unwrap().frames;
    assert!(master[2048][0] > 0.1);
    assert_eq!(master[2051], [0.0; 2]);
    let folder = root.path().join("stems");
    let stems = export_stems(&doc, &folder, &options, &cancel).unwrap();
    assert_eq!(
        stems.files,
        ["01 Audio 46.wav", "02 Audio 51.wav", "03 Audio 67.wav"].map(|name| folder.join(name))
    );
    for index in [0, 2] {
        let frames = Audio::read(&stems.files[index]).unwrap().frames;
        assert_eq!(frames.len(), FRAMES);
        assert!(frames.iter().all(|f| *f == [0.0; 2]));
    }
    let frames = Audio::read(&stems.files[1]).unwrap().frames;
    assert_eq!(frames[2048], [0.0; 2]);
    assert!(frames[2051][0] > 0.1);
}

#[test]
fn stems_fold_in_returns_and_distinguish_legacy_and_explicit_solo_routes() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let cancel = AtomicBool::new(false);
    let options = ExportOptions::default();
    let mut amplitudes = vec![];
    for (name, muted, solo, explicit) in [
        ("wet", false, false, false),
        ("dry", true, false, false),
        ("legacy-solo", false, true, false),
        ("main-solo", false, true, true),
    ] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["sends"] = json!([0.5]);
        if explicit {
            manifest["tracks"][0]["mainOutput"] = json!(-2);
        }
        manifest["tracks"].as_array_mut().unwrap().insert(
            0,
            json!({
                "id": 14, "type": 2, "returnIndex": 0, "volume": 0.75,
                "mute": muted, "solo": solo
            }),
        );
        let doc = doc.with_manifest(manifest).unwrap();
        let mix = root.path().join(format!("{name}.wav"));
        export_mix(&doc, &mix, &options, &cancel).unwrap();
        let stems = export_stems(&doc, &root.path().join(name), &options, &cancel).unwrap();
        assert_eq!(stems.files.len(), 1);
        let stem = Audio::read(&stems.files[0]).unwrap().frames;
        assert_eq!(stem, Audio::read(&mix).unwrap().frames);
        let playback = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(FRAMES, 53)
            .unwrap();
        assert_eq!(playback.frames[2048], stem[2048], "{name}");
        assert!(playback.frames == stem, "{name}");
        amplitudes.push(stem[2048][0]);
    }
    let [wet, dry, legacy_solo, main_solo] = amplitudes[..] else {
        unreachable!()
    };
    assert!(wet > dry && dry > 0.1, "{amplitudes:?}");
    assert_eq!(legacy_solo, 0.0, "{amplitudes:?}");
    assert_eq!(main_solo, wet, "{amplitudes:?}");
}

#[test]
fn return_solo_keeps_the_post_fader_key_for_the_master_but_stems_mute_other_tracks() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 2, FRAMES, |track, frame| {
        let amplitude = match track {
            0 => 0.05,
            _ if (777..2800).contains(&frame) => 0.8,
            _ => 0.0,
        };
        [amplitude; 2]
    });
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["solo"] = json!(true);
    manifest["tracks"][0]["devices"] = json!([{
        "builtinKind":1, "params":[-35,8,0.1,20,0,0,100,1], "sidechainSource":1
    }]);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":2, "returnIndex":0, "solo":true
    }));
    let doc = doc.with_manifest(manifest).unwrap();
    let options = ExportOptions::default();
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("keyed.wav");
    export_mix(&doc, &mix, &options, &cancel).unwrap();
    let stems = export_stems(&doc, &root.path().join("stems"), &options, &cancel).unwrap();
    let isolated = Audio::read(&stems.files[0]).unwrap().frames;
    let master = Audio::read(&mix).unwrap().frames;
    let playback = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(master.len(), 53)
        .unwrap();
    assert!(isolated[1024][0] > 0.02);
    assert!(playback.frames[1024][0] > 0.0);
    assert!(playback.frames[1024][0] < isolated[1024][0] / 10.0);
    assert_eq!(master[1024], playback.frames[1024]);
    assert!(master == playback.frames);
    assert_eq!(master[..777], isolated[..777]);
}

fn with_print(
    doc: &ProjectDocument,
    track: usize,
    pulse: usize,
    latency: Option<usize>,
) -> ProjectDocument {
    use ndms_engine::freeze_blob::{Frozen, FrozenState};

    let mut frames = vec![[0.0; 2]; pulse + 256];
    frames[pulse] = [0.125, 0.0];
    let audio = Audio {
        sample_rate: RATE,
        frames,
    };
    let state = FrozenState::capture(doc.manifest(), audio, latency.unwrap_or(0)).unwrap();
    let (doc, reference) = if latency.is_none() {
        let mut legacy = Frozen::decode(state.bytes(), RATE.into()).unwrap();
        legacy.routing = None;
        doc.with_plugin_state(&legacy.encoded().unwrap()).unwrap()
    } else {
        doc.with_plugin_state(state.bytes()).unwrap()
    };
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][track]["frozenState"] = json!(reference);
    doc.with_manifest(manifest).unwrap()
}

fn assert_print_output(doc: &ProjectDocument, rate: u32, delay: usize, expected: &[[f32; 2]]) {
    let root = TempDir::new().unwrap();
    let cancel = AtomicBool::new(false);
    let options = ExportOptions {
        sample_rate: rate,
        range: Some(0..expected.len() as u64),
        ..Default::default()
    };
    let mut renderer = Renderer::prepare(doc, rate).unwrap();
    assert_eq!(renderer.main_latency(), delay);
    let playback = renderer.render(expected.len(), 53).unwrap();
    let mix = root.path().join("mix.wav");
    export_mix(doc, &mix, &options, &cancel).unwrap();
    let stems = export_stems(doc, &root.path().join("stems"), &options, &cancel).unwrap();
    let master = Audio::read(&mix).unwrap();
    let stem = Audio::read(&stems.files[0]).unwrap();
    for (label, audio) in [("playback", playback), ("master", master), ("stem", stem)] {
        assert_pcm(&audio.frames, expected, ExportFormat::WavF32, label);
    }
}

fn ordinary_sends_project(root: &Path, pulse: usize) -> ProjectDocument {
    let doc = project_with_audio(root, 1, 512, |_, frame| {
        if frame == pulse {
            [0.125, 0.0]
        } else {
            [0.0; 2]
        }
    });
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["volume"] = json!(1);
    tracks[0]["pan"] = json!(-1);
    tracks[0]["sends"] = json!([0.5]);
    tracks.push(json!({"type":0,"devices":[
        {"builtinKind":4,"params":[0,0,100,0,120,0,0,0,0,0,0,0,0,-14,0,1,-1]}
    ]}));
    tracks.push(json!({"type":2,"returnIndex":0,"pan":-1}));
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn ordinary_sends_reach_the_return_after_the_direct_pulse_unless_main_aligns_them() {
    let root = TempDir::new().unwrap();
    let doc = ordinary_sends_project(root.path(), 257);
    let mut manifest = doc.manifest().clone();
    for explicit in [false, true] {
        if explicit {
            manifest["tracks"][1]["mainOutput"] = json!(-2);
        }
        let live = doc.with_manifest(manifest.clone()).unwrap();
        let mut aligned = [[0.0; 2]; 512];
        aligned[273] = [0.1875, 0.0];
        let mut ordinary = [[0.0; 2]; 512];
        ordinary[273] = [0.125, 0.0];
        ordinary[289] = [0.0625, 0.0];
        let mut legacy = [[0.0; 2]; 512];
        legacy[257] = [0.125, 0.0];
        legacy[273] = [0.0625, 0.0];
        for (doc, expected) in [
            (live.clone(), &ordinary),
            (with_print(&live, 0, 273, Some(16)), &ordinary),
            (with_print(&live, 0, 257, None), &legacy),
            (with_print(&live, 0, 257, Some(0)), &aligned),
        ] {
            assert_print_output(&doc, RATE, 16, if explicit { &aligned } else { expected });
        }

        let frozen =
            ndms_export::freeze_track(&live, 0, 512, RATE, &AtomicBool::new(false)).unwrap();
        let pulse = if explicit { 257 } else { 273 };
        assert_eq!(frozen.audio().frames[pulse], [0.125, 0.0]);
        let mut replay = frozen.prepare(RATE).unwrap();
        assert_eq!(replay.track_tap_latency(0), Some(pulse - 257));
        assert_eq!(
            replay.render(512, 17).unwrap().frames,
            if explicit { aligned } else { ordinary }
        );
    }
}

#[test]
fn a_legacy_print_uses_its_retained_insert_latency_without_processing_the_print() {
    let root = TempDir::new().unwrap();
    let doc = ordinary_sends_project(root.path(), 257);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = manifest["tracks"][1]["devices"].take();
    manifest["tracks"][1]["devices"] = json!([]);
    // The printed samples must still work with a missing plug-in and a bypassed insert.
    let devices = manifest["tracks"][0]["devices"].as_array_mut().unwrap();
    let mut bypassed = devices[0].clone();
    bypassed["bypassed"] = json!(true);
    devices.push(bypassed);
    devices.push(json!({"builtinKind":-1, "pluginId":"unavailable"}));
    for explicit in [false, true] {
        if explicit {
            manifest["tracks"][1]["mainOutput"] = json!(-2);
        }
        let doc = doc.with_manifest(manifest.clone()).unwrap();
        for (footer, latency) in [(None, 16), (Some(0), 0), (Some(16), 16)] {
            let print = with_print(&doc, 0, 257, footer);
            let mut expected = [[0.0; 2]; 512];
            expected[257] = [0.125, 0.0];
            expected[257 + if explicit { 0 } else { latency }][0] += 0.0625;
            assert_print_output(&print, RATE, latency, &expected);
        }
    }

    // A shorter legacy delay alone cannot move the graph into Main mode.
    manifest["tracks"][1]
        .as_object_mut()
        .unwrap()
        .remove("mainOutput");
    let insert = &manifest["tracks"][0]["devices"][0];
    manifest["tracks"][1]["devices"] = json!([insert, insert]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut expected = [[0.0; 2]; 512];
    expected[257] = [0.125, 0.0];
    expected[289] = [0.0625, 0.0];
    assert_print_output(&with_print(&doc, 0, 257, None), RATE, 32, &expected);
    let mut aligned = [[0.0; 2]; 512];
    aligned[273] = [0.1875, 0.0];
    assert_print_output(&with_print(&doc, 0, 257, Some(16)), RATE, 32, &aligned);
}

#[test]
fn unsaved_freeze_uses_the_same_routing_delay_as_its_saved_print_at_a_new_rate() {
    let root = TempDir::new().unwrap();
    let doc = ordinary_sends_project(root.path(), 257);
    let print = ndms_export::freeze_track(&doc, 0, 512, RATE, &AtomicBool::new(false)).unwrap();
    let mut replay = print.prepare(96_000).unwrap();
    let (saved, state) = doc
        .with_plugin_state(print.into_state().unwrap().bytes())
        .unwrap();
    let mut manifest = saved.manifest().clone();
    manifest["tracks"][0]["frozenState"] = json!(state);
    let mut saved = Renderer::prepare(&saved.with_manifest(manifest).unwrap(), 96_000).unwrap();
    let mut expected = [[0.0; 2]; 768];
    for (at, gain) in [(546, 0.125), (578, 0.0625)] {
        expected[at - 1..=at + 1].copy_from_slice(&[
            [gain / 2.0, 0.0],
            [gain, 0.0],
            [gain / 2.0, 0.0],
        ]);
    }
    for renderer in [&mut saved, &mut replay] {
        let pcm = renderer.render(768, 53).unwrap().frames;
        assert_pcm(&pcm, &expected, ExportFormat::WavF32, "double rate");
        assert_eq!(renderer.track_tap_latency(0), Some(32));
    }
}

#[test]
fn whole_mix_keeps_the_last_sample_through_two_ordinary_groups_and_a_return() {
    let root = TempDir::new().unwrap();
    let doc = ordinary_sends_project(root.path(), 511);
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[1]["mute"] = json!(true);
    tracks[0]["groupId"] = json!(3);
    tracks.push(json!({"type":3,"groupId":4}));
    tracks.push(json!({"type":3}));
    let doc = doc.with_manifest(manifest).unwrap();
    let path = root.path().join("whole.wav");
    let report = export_mix(
        &doc,
        &path,
        &ExportOptions::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let mut expected = vec![[0.0; 2]; 560];
    // The clip's 3 ms edge fade leaves 1/144 of the pulse at its final frame.
    expected[543] = [0.0625 / 144.0, 0.0];
    expected[559] = [0.125 / 144.0, 0.0];
    assert_eq!(report.frames, 560);
    assert_eq!(Audio::read(&path).unwrap().frames, expected);
}

#[test]
fn return_solo_uses_the_printed_delay_once_and_distinguishes_legacy_audio() {
    let delayed = json!({"builtinKind":4,"params":[0,0,100,0,120,0,0,0,0,0,0,0,0,-14,0,1,-1]});
    for (latency, live_fx, audible) in [
        (None, true, false),
        (Some(0), false, false),
        (Some(0), true, true),
        (Some(15), true, true),
        (Some(16), true, false),
        (Some(65_535), true, false),
        (Some(65_536), true, true),
    ] {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([
            {"type":0,"pan":-1,"sends":[0.5]},
            {"type":0,"mute":true},
            {"type":2,"returnIndex":0,"solo":true,"pan":-1}
        ]);
        if live_fx {
            manifest["tracks"][1]["devices"] = json!([delayed]);
        }
        let doc = doc.with_manifest(manifest).unwrap();
        let printed = latency.unwrap_or(0);
        let doc = with_print(&doc, 0, 257 + printed, latency);
        let arrival = printed.max(if live_fx { 16 } else { 0 });
        let length = arrival + 512;
        let mut expected = vec![[0.0; 2]; length];
        if audible {
            expected[257 + arrival] = [0.1875, 0.0];
        }
        assert_print_output(&doc, RATE, arrival, &expected);
    }
}

#[test]
fn return_solo_uses_the_export_rate_for_the_printed_latency_limit() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"pan":-1,"sends":[0.5]},
        {"type":2,"returnIndex":0,"solo":true,"pan":-1}
    ]);
    let delay = 32_768;
    let doc = with_print(
        &doc.with_manifest(manifest).unwrap(),
        0,
        257 + delay,
        Some(delay),
    );
    for scale in [1, 2] {
        let rate = RATE * scale as u32;
        let peak = (257 + delay) * scale;
        let mut expected = vec![[0.0; 2]; peak + 256];
        if scale == 2 {
            expected[peak - 1..=peak + 1].copy_from_slice(&[
                [0.09375, 0.0],
                [0.1875, 0.0],
                [0.09375, 0.0],
            ]);
        }
        assert_print_output(&doc, rate, delay * scale, &expected);
    }
}

#[test]
fn a_frozen_receiver_passes_return_solo_upstream_without_mixing_its_input_twice() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 1, FRAMES, |_, f| {
        if f == 257 { [0.25, 0.0] } else { [0.0; 2] }
    });
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["mainOutput"] = json!(1);
    tracks[0]["sends"] = json!([0, 0.5]);
    tracks[0]["volume"] = json!(1);
    tracks[0]["pan"] = json!(-1);
    tracks.push(json!({"type":0,"pan":-1,"sends":[0.5]}));
    tracks.push(json!({"type":2,"returnIndex":0,"solo":true,"pan":-1}));
    tracks.push(json!({"type":2,"returnIndex":1,"pan":-1}));
    let doc = with_print(&doc.with_manifest(manifest).unwrap(), 1, 257, Some(0));
    let cancel = AtomicBool::new(false);
    let options = ExportOptions::default();
    let path = root.path().join("master.wav");
    export_mix(&doc, &path, &options, &cancel).unwrap();
    let stems = export_stems(&doc, &root.path().join("stems"), &options, &cancel).unwrap();
    let master = Audio::read(&path).unwrap().frames;
    let playback = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 53)
        .unwrap();
    assert_eq!(playback.frames[257], [0.3125, 0.0]);
    assert!(master == playback.frames);
    assert_eq!(
        Audio::read(&stems.files[0]).unwrap().frames[257],
        [0.125, 0.0]
    );
    assert_eq!(
        Audio::read(&stems.files[1]).unwrap().frames[257],
        [0.1875, 0.0]
    );
}

#[test]
fn only_the_first_stem_can_retain_its_solo_against_a_soloed_return() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    for track in tracks.iter_mut() {
        track["sends"] = json!([0.5]);
        track["solo"] = json!(true);
    }
    tracks.insert(0, json!({"type":2, "returnIndex":0, "solo":true}));
    let doc = doc.with_manifest(manifest).unwrap();
    let options = ExportOptions::default();
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("master.wav");
    export_mix(&doc, &mix, &options, &cancel).unwrap();
    let master = Audio::read(&mix).unwrap().frames;
    assert!(master[2048][0] > 0.1 && master[2051][0] > 0.1);
    let report = export_stems(&doc, &root.path().join("solo"), &options, &cancel).unwrap();
    let first = Audio::read(&report.files[0]).unwrap().frames;
    let second = Audio::read(&report.files[1]).unwrap().frames;
    assert_eq!(first[2048], master[2048]);
    assert_eq!(first[2051], [0.0; 2]);
    assert!(second.iter().all(|f| *f == [0.0; 2]));
}

#[test]
fn stems_preserve_group_and_return_paths() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 4, FRAMES);
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    for track in tracks.iter_mut() {
        track["groupId"] = json!(4);
        track["sends"] = json!([0.25]);
    }
    tracks.push(json!({"type": 3, "name": "Group", "volume": 0.65}));
    tracks.push(json!({"type": 2, "name": "Return", "returnIndex": 0, "volume": 0.75}));
    let doc = doc.with_manifest(manifest).unwrap();

    let cancel = AtomicBool::new(false);
    let options = ExportOptions {
        stem_routing: ndms_export::StemRouting::GroupMix,
        ..Default::default()
    };
    let mix_path = root.path().join("mix.wav");
    export_mix(&doc, &mix_path, &options, &cancel).unwrap();
    let stem_root = root.path().join("stems");
    let report = export_stems(&doc, &stem_root, &options, &cancel).unwrap();
    assert_eq!(report.files.len(), 5);
    let mix = Audio::read(&mix_path).unwrap();
    let mut sum = vec![[0.0; 2]; mix.frames.len()];
    assert_eq!(Audio::read(&report.files[4]).unwrap().frames, mix.frames);
    for path in &report.files[..4] {
        let stem = Audio::read(path).unwrap();
        assert_eq!(stem.frames.len(), sum.len());
        for (sum, value) in sum
            .as_flattened_mut()
            .iter_mut()
            .zip(stem.frames.as_flattened())
        {
            *sum += value;
        }
    }
    for (sum, mix) in sum.as_flattened().iter().zip(mix.frames.as_flattened()) {
        assert!((sum - mix).abs() < 1e-6, "stem sum {sum} vs mix {mix}");
    }
}

#[test]
fn injected_renderer_fault_discards_mix_and_every_stem() {
    struct FailsAfter {
        inner: Renderer,
        fail_at: u64,
    }

    impl ExportRenderer for FailsAfter {
        fn sample_rate(&self) -> f64 {
            self.inner.sample_rate()
        }

        fn position(&self) -> u64 {
            self.inner.position()
        }

        fn duration_frames(&self) -> u64 {
            self.inner.duration_frames()
        }

        fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
            if self.position() >= self.fail_at {
                return Err(RenderError::InvalidSetting("test worker exited".into()));
            }
            self.inner.render_block(output)
        }
    }

    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let cancel = AtomicBool::new(false);
    let count = fs::read_dir(root.path()).unwrap().count();
    let options = ExportOptions {
        block_size: 256,
        ..Default::default()
    };
    let path = root.path().join("mix.wav");
    for normalize in [false, true] {
        let result = export_mix_with_renderer(
            &doc,
            &path,
            &ExportOptions {
                normalize,
                ..options.clone()
            },
            &cancel,
            |doc, rate| {
                Ok(FailsAfter {
                    inner: Renderer::prepare(doc, rate)?,
                    fail_at: 4096,
                })
            },
        );
        assert!(matches!(
            result,
            Err(ExportError::Render(RenderError::InvalidSetting(_)))
        ));
        assert!(!path.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), count);
    }

    let stem_dir = root.path().join("stems");
    let mut prepares = 0;
    let result = export_stems_with_renderer(&doc, &stem_dir, &options, &cancel, |doc, rate| {
        prepares += 1;
        Ok(FailsAfter {
            inner: Renderer::prepare(doc, rate)?,
            fail_at: if prepares == 3 { 4096 } else { u64::MAX },
        })
    });
    assert!(matches!(
        result,
        Err(ExportError::Render(RenderError::InvalidSetting(_)))
    ));
    assert_eq!(prepares, 3);
    assert!(!stem_dir.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), count);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires NDMS_TEST_PLUGIN_HOST pointing to the built approved stock-AU worker"]
fn hosted_offline_mix_and_stems_are_wet_and_deterministic() {
    use ndms_engine::{
        HostedInsertError, HostedNode, HostedOfflineRenderer, PreparedHostedInsert,
        PreparedOfflineHostedInsert,
    };
    use ndms_plugins::{PlaybackConfig, PluginEvent, PluginHost, PluginId, start_playback};
    use std::sync::{Arc, Mutex};
    use std::thread;

    let worker: std::path::PathBuf = std::env::var_os("NDMS_TEST_PLUGIN_HOST")
        .expect("NDMS_TEST_PLUGIN_HOST must be set")
        .into();
    let root = TempDir::new().unwrap();
    let dry = impulses(root.path(), 2, FRAMES);
    let mut manifest = dry.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([
        {"builtinKind": -1, "pluginId": "au:aufx:lpas:appl", "bypassed": false}
    ]);
    let wet_doc = dry.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let options = ExportOptions {
        range: Some(2040..FRAMES as u64),
        block_size: 113,
        normalize: true,
        ..ExportOptions::default()
    };
    let prepare = |doc: &ProjectDocument, rate| -> Result<HostedOfflineRenderer, ExportError> {
        let mut host = PluginHost::open(
            &worker,
            PluginId::AppleLowPass,
            rate,
            Duration::from_secs(5),
        )
        .map_err(HostedInsertError::from)
        .map_err(RenderError::from)?;
        host.set_parameter(0, 350.0)
            .map_err(HostedInsertError::from)
            .map_err(RenderError::from)?;
        let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host)
            .map_err(RenderError::from)?;
        Ok(HostedOfflineRenderer::prepare(doc, rate, vec![insert])?)
    };

    let mix_path = root.path().join("wet.wav");
    let mix = export_mix_with_renderer(&wet_doc, &mix_path, &options, &cancel, prepare).unwrap();
    let actual = Audio::read(&mix_path).unwrap();
    assert!(
        actual
            .frames
            .as_flattened()
            .iter()
            .any(|value| value.abs() > 0.01)
    );

    // The impulse response continues after either source could produce delayed dry PCM.
    assert!(
        actual.frames[100..150]
            .as_flattened()
            .iter()
            .any(|sample| sample.abs() > 1e-4)
    );

    let dry_path = root.path().join("dry.wav");
    export_mix(&dry, &dry_path, &options, &cancel).unwrap();
    assert_ne!(Audio::read(&dry_path).unwrap().frames, actual.frames);

    let again = root.path().join("wet_again.wav");
    let different_blocks = ExportOptions {
        block_size: 191,
        ..options.clone()
    };
    export_mix_with_renderer(&wet_doc, &again, &different_blocks, &cancel, prepare).unwrap();
    assert_eq!(Audio::read(&again).unwrap().frames, actual.frames);

    let stem_root = root.path().join("hosted_stems");
    let stems =
        export_stems_with_renderer(&wet_doc, &stem_root, &options, &cancel, prepare).unwrap();
    assert_eq!(stems.gain, mix.gain);
    assert_eq!(stems.frames, mix.frames);
    assert_eq!(stems.files.len(), 2);
    let first = Audio::read(&stems.files[0]).unwrap();
    let second = Audio::read(&stems.files[1]).unwrap();
    for ((first, second), actual) in first
        .frames
        .as_flattened()
        .iter()
        .zip(second.frames.as_flattened())
        .zip(actual.frames.as_flattened())
    {
        assert!((first + second - actual).abs() < 1e-6);
    }

    let would_be_dry = root.path().join("realtime.wav");
    let result =
        export_mix_with_renderer(&wet_doc, &would_be_dry, &options, &cancel, |doc, rate| {
            let (mut control, endpoint) = start_playback(PlaybackConfig {
                worker: worker.clone(),
                id: PluginId::AppleLowPass,
                sample_rate: rate,
                initial_state: None,
                timeout: Duration::from_secs(5),
            })
            .map_err(HostedInsertError::from)
            .map_err(RenderError::from)?;
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(event) = control.poll_event() {
                    assert!(matches!(event, PluginEvent::Ready(_)));
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            let insert = PreparedHostedInsert::new(
                HostedNode::Track(0),
                0,
                endpoint,
                Arc::new(Mutex::new(control)),
            )
            .map_err(RenderError::from)?;
            Ok(Renderer::prepare_with_hosted_inserts(
                doc,
                rate,
                vec![insert],
            )?)
        });
    assert!(matches!(
        result,
        Err(ExportError::Render(RenderError::Unsupported { .. }))
    ));
    assert!(!would_be_dry.exists());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires NDMS_TEST_PLUGIN_HOST pointing to the built approved stock-AU worker"]
fn combined_custom_and_hosted_exports_use_isolated_grants_and_publish_atomically() {
    use std::sync::Arc;

    use ndms_custom::{Approval, Program, ProgramDigest, compiler::compile};
    use ndms_engine::{
        HostedInsertError, HostedNode, HostedOfflineRenderer, PreparedOfflineHostedInsert,
        custom::{CustomPrograms, CustomTelemetry},
    };
    use ndms_plugins::{PluginHost, PluginId};

    let worker: std::path::PathBuf = std::env::var_os("NDMS_TEST_PLUGIN_HOST")
        .expect("NDMS_TEST_PLUGIN_HOST must be set")
        .into();
    let root = TempDir::new().unwrap();
    let document = impulses(root.path(), 1, FRAMES);
    let mut manifest = document.manifest().clone();
    manifest["transport"]["metronomeOn"] = json!(true);
    manifest["transport"]["loopOn"] = json!(true);
    let plugin = json!({"builtinKind": -1, "pluginId": PluginId::AppleLowPass.to_string()});
    manifest["tracks"][0]["devices"] = json!([plugin.clone()]);
    let hosted = document.with_manifest(manifest.clone()).unwrap();

    let bytes =
        compile(r#"export default device({ process(l, r) { return [l * 0.25, r * 0.25]; } });"#)
            .unwrap();
    let digest = ProgramDigest::of(&bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let mut programs = CustomPrograms::default();
    programs
        .register(
            1,
            program,
            Default::default(),
            Arc::new(CustomTelemetry::default()),
        )
        .unwrap();
    manifest["tracks"][0]["devices"] = json!([
        {"builtinKind":28,"ndmsCustomInstance":1,"ndmsCustomProgram":digest.to_string()},
        plugin
    ]);
    let combined = document.with_manifest(manifest).unwrap();
    let cancel = AtomicBool::new(false);
    let options = ExportOptions {
        range: Some(0..FRAMES as u64),
        block_size: 113,
        ..ExportOptions::default()
    };
    let insert = |document: &ProjectDocument, rate, slot| -> Result<_, ExportError> {
        assert_eq!(document.manifest()["transport"]["loopOn"], false);
        assert_eq!(document.manifest()["transport"]["metronomeOn"], false);
        let mut host = PluginHost::open(
            &worker,
            PluginId::AppleLowPass,
            rate,
            Duration::from_secs(5),
        )
        .map_err(HostedInsertError::from)
        .map_err(RenderError::from)?;
        host.set_parameter(0, 350.0)
            .map_err(HostedInsertError::from)
            .map_err(RenderError::from)?;
        Ok(
            PreparedOfflineHostedInsert::new(HostedNode::Track(0), slot, host)
                .map_err(RenderError::from)?,
        )
    };
    let prepare = |document: &ProjectDocument, rate| -> Result<_, ExportError> {
        let insert = insert(document, rate, 1)?;
        Ok(HostedOfflineRenderer::prepare_with_custom(
            document,
            rate,
            vec![insert],
            &programs,
        )?)
    };
    let hosted_path = root.path().join("hosted.wav");
    export_mix_with_renderer(
        &hosted,
        &hosted_path,
        &options,
        &cancel,
        |document, rate| {
            Ok(HostedOfflineRenderer::prepare(
                document,
                rate,
                vec![insert(document, rate, 0)?],
            )?)
        },
    )
    .unwrap();
    let mix = root.path().join("combined.wav");
    export_mix_with_renderer(&combined, &mix, &options, &cancel, prepare).unwrap();
    let expected = Audio::read(&hosted_path).unwrap();
    let actual = Audio::read(&mix).unwrap();
    assert_ne!(actual.frames, expected.frames);
    assert_eq!(actual.frames[1], [0.0; 2]);
    assert!(
        actual
            .frames
            .as_flattened()
            .iter()
            .zip(expected.frames.as_flattened())
            .all(|(actual, expected)| (actual - expected * 0.25).abs() <= 1e-6)
    );
    let stem = export_stems_with_renderer(
        &combined,
        &root.path().join("combined-stems"),
        &options,
        &cancel,
        prepare,
    )
    .unwrap();
    assert_eq!(stem.files.len(), 1);
    assert_eq!(Audio::read(&stem.files[0]).unwrap().frames, actual.frames);

    let rejected = root.path().join("revoked.wav");
    let files_before = fs::read_dir(root.path()).unwrap().count();
    assert!(matches!(
        export_mix_with_renderer(&combined, &rejected, &options, &cancel, |document, rate| {
            let render = prepare(document, rate)?;
            approval.revoke();
            Ok(render)
        }),
        Err(ExportError::Render(RenderError::CustomFault))
    ));
    assert!(!rejected.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), files_before);
}

#[test]
fn custom_only_export_reports_revoked_approval_and_removes_staging() {
    use std::sync::Arc;

    use ndms_custom::{Approval, Program, ProgramDigest, compiler::compile};
    use ndms_engine::custom::{CustomPrograms, CustomTelemetry};

    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let bytes =
        compile(r#"export default device({ process(l, r) { return [l * 0.25, r * 0.25]; } });"#)
            .unwrap();
    let digest = ProgramDigest::of(&bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let mut programs = CustomPrograms::default();
    programs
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
    let doc = doc.with_manifest(manifest).unwrap();
    let output = root.path().join("revoked.wav");
    let files_before = fs::read_dir(root.path()).unwrap().count();
    assert!(matches!(
        export_mix_with_renderer(
            &doc,
            &output,
            &ExportOptions::default(),
            &AtomicBool::new(false),
            |doc, rate| {
                let renderer = Renderer::prepare_with_custom(doc, rate, &programs.for_offline())?;
                approval.revoke();
                Ok(renderer)
            },
        ),
        Err(ExportError::Render(RenderError::CustomFault))
    ));
    assert!(!output.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), files_before);
}

#[test]
fn export_progress_counts_rendered_and_encoded_frames_and_stops_on_cancel() {
    use ndms_export::{ExportProgress::*, export_mix_with_progress, export_stems_with_progress};
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let options = ExportOptions {
        range: Some(320..2_440),
        normalize: true,
        block_size: 128,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("observed.wav");
    let prepare = |doc: &ProjectDocument, rate| Ok(Renderer::prepare(doc, rate)?);
    let mut progress = Vec::new();
    let report = export_mix_with_progress(&doc, &mix, &options, &cancel, prepare, |update| {
        assert!(!mix.exists());
        progress.push(update);
    })
    .unwrap();
    assert_eq!(report.frames, 2_120);
    assert_eq!(progress[0], Preparing);
    assert!(progress.contains(&Rendering {
        completed: 128,
        total: 2_120
    }));
    assert!(progress.contains(&Rendering {
        completed: 2_120,
        total: 2_120
    }));
    assert!(progress.contains(&Encoding {
        completed: 128,
        total: 2_120
    }));
    assert_eq!(
        progress[progress.len() - 2],
        Encoding {
            completed: 2_120,
            total: 2_120
        }
    );
    assert_eq!(progress.last(), Some(&Publishing));
    assert!(mix.is_file());

    // One bar covers the whole export: the render of a normalized mix takes 70 % of it, and the
    // peak of normalized stems 15 % (AudioExporter.cs 47-48, 97-114).
    let bar = |progress: &[ndms_export::ExportProgress], normalize| {
        let bar: Vec<_> = progress
            .iter()
            .filter_map(|update| update.overall(normalize))
            .collect();
        assert_eq!((bar[0], bar[bar.len() - 1]), (0.0, 1.0));
        assert!(bar.is_sorted());
        bar
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-12;
    let half = |total: u64| (total / 2, total);
    bar(&progress, true);
    let (completed, total) = half(2_120);
    assert!(near(
        Rendering { completed, total }.overall(true).unwrap(),
        0.35
    ));
    assert!(near(
        Rendering { completed, total }.overall(false).unwrap(),
        0.5
    ));
    assert!(near(
        Encoding { completed, total }.overall(true).unwrap(),
        0.85
    ));
    assert_eq!(Preparing.overall(true), None);
    for normalize in [false, true] {
        let folder = root.path().join(format!("stems-{normalize}"));
        let mut progress = Vec::new();
        let options = ExportOptions {
            normalize,
            ..options.clone()
        };
        export_stems_with_progress(&doc, &folder, &options, &cancel, prepare, |update| {
            progress.push(update);
        })
        .unwrap();
        let bar = bar(&progress, normalize);
        let base = if normalize { 0.15 } else { 0.0 };
        assert!(
            bar.iter()
                .any(|&value| near(value, base + (1.0 - base) / 2.0))
        );
    }

    let stems = root.path().join("observed-stems");
    let error = export_stems_with_progress(&doc, &stems, &options, &cancel, prepare, |update| {
        if let Stem {
            number: 2,
            count: 2,
            completed: 128,
            total: 2_120,
        } = update
        {
            cancel.store(true, Ordering::Release);
        }
    })
    .unwrap_err();
    assert!(matches!(error, ExportError::Cancelled));
    assert!(!stems.exists());
    assert!(fs::read_dir(root.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".ndms-stems-")
    }));
}

#[test]
fn auto_shift_follow_scale_matches_explicit_pentatonic_playback_and_both_wav_exports() {
    let root = TempDir::new().unwrap();
    let doc = project_with_audio(root.path(), 2, 8192, |track, i| {
        let phase = std::f64::consts::TAU * 447.1 * i as f64 / RATE as f64;
        [(0.17 * (phase + 0.1 * track as f64).sin()) as f32; 2]
    });
    let mut manifest = doc.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[0,8]}]
    }));
    manifest["master"]["devices"] =
        json!([{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]}]);
    let followed = doc.with_manifest(manifest.clone()).unwrap();
    let playback = |m| {
        Renderer::prepare(&doc.with_manifest(m).unwrap(), RATE)
            .unwrap()
            .render(8192, 128)
            .unwrap()
            .frames
    };
    manifest["master"]["devices"][0]["params"][9] = json!(0);
    let off = playback(manifest.clone());
    manifest["master"]["devices"][0]["params"][1] = json!(1);
    let expected = playback(manifest);
    assert!(
        off.iter()
            .zip(&expected)
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.05)
    );
    let options = ExportOptions {
        range: Some(0..8192),
        block_size: 512,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let serial = root.path().join("serial.wav");
    export_mix(&followed, &serial, &options, &cancel).unwrap();
    assert!(Audio::read(&serial).unwrap().frames == expected);
    let parallel = root.path().join("parallel.wav");
    export_mix_with_renderer(
        &followed,
        &parallel,
        &ExportOptions {
            block_size: 127,
            ..options
        },
        &cancel,
        |doc, rate| Ok(ndms_engine::ParallelOfflineRenderer::prepare(doc, rate, 2)?),
    )
    .unwrap();
    assert!(fs::read(serial).unwrap() == fs::read(parallel).unwrap());
}

#[test]
fn f1858_bounce_selection_uses_an_isolated_pre_fader_tap_without_tail() {
    use ndms_export::bounce_range_with_progress;

    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let mut manifest = doc.manifest().clone();
    manifest["transport"] =
        json!({"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1,"metronomeOn":true});
    manifest["tracks"][0]["volume"] = json!(0.);
    manifest["tracks"][1]["solo"] = json!(true);
    let doc = doc.with_manifest(manifest).unwrap();
    let before = doc.manifest().clone();
    let cancel = AtomicBool::new(false);
    let prepare = |snapshot: &ProjectDocument, rate| {
        assert_eq!(snapshot.manifest()["transport"]["loopOn"], false);
        assert_eq!(snapshot.manifest()["transport"]["metronomeOn"], false);
        Ok(Renderer::prepare(snapshot, rate)?)
    };
    let mut progress = Vec::new();
    let audio = bounce_range_with_progress(
        &doc,
        0,
        2045..2558,
        RATE,
        &cancel,
        prepare,
        |done, total| progress.push((done, total)),
    )
    .unwrap();
    let mut expected = vec![[0.; 2]; 513];
    expected[3..5].fill([0.35, -0.25]);
    assert_eq!(audio.frames, expected);
    assert_eq!(progress.first(), Some(&(0, 513)));
    assert_eq!(progress.last(), Some(&(513, 513)));
    assert!(
        progress
            .windows(2)
            .all(|pair| pair[0].0 <= pair[1].0 && pair[1].1 == 513)
    );
    assert!(matches!(
        bounce_range_with_progress(&doc, 0, 2045..2558, RATE, &cancel, prepare, |done, _| {
            if done > 0 {
                cancel.store(true, Ordering::Release);
            }
        }),
        Err(ExportError::Cancelled)
    ));
    assert_eq!(doc.manifest(), &before);
}
