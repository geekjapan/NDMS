// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use super::*;

fn wait_validation(assets: &mut Assets) -> &Result<u64, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while assets.validation.is_none() {
        assert!(Instant::now() < deadline, "asset validation did not finish");
        assets.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assets.validation.as_ref().unwrap()
}

#[test]
fn saved_mosaic_validation_replaces_progress_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("tone.wav");
    Audio {
        sample_rate: EXPORT_RATE,
        frames: vec![[0.125; 2]; 2048],
    }
    .write_wav(&sample)
    .unwrap();
    let state = ndms_instruments::with_mosaic_program(None, "file tone.wav\nzone f=0\n").unwrap();
    std::fs::create_dir(dir.path().join("plugin-states")).unwrap();
    std::fs::write(dir.path().join("plugin-states/s.bin"), state).unwrap();
    std::fs::write(
        dir.path().join("project.json"),
        serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 17, "state": "plugin-states/s.bin"}}]
        })
        .to_string(),
    )
    .unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    let ctx = Context::default();
    let mut assets = Assets::load(&doc, &ctx);
    let first = assets.mosaic.latest.clone();
    let cancelled = assets.cancelled.clone();
    wait_validation(&mut assets).as_ref().unwrap();
    let (address, progress) = first.lock().unwrap().unwrap();
    assert_eq!(address, MosaicAddress::Track(0));
    assert_eq!((progress.files_done, progress.files_total), (1, 1));
    assert_eq!(progress.pcm_bytes, 2048 * 8);
    assert!(assets.mosaic.active().is_none());
    assets.refresh(&ProjectDocument::new(), &ctx);
    assert!(cancelled.load(Ordering::Acquire));
    assert!(!Arc::ptr_eq(&first, &assets.mosaic.latest));
    wait_validation(&mut assets).as_ref().unwrap();
    assert!(assets.mosaic.active().is_none());
}

#[test]
fn waveform_uses_real_sample_extrema_and_preserves_offsets() {
    let wave = Waveform::from_audio(Audio {
        sample_rate: 48_000,
        frames: vec![[0.0, 0.0], [0.25, -0.5], [0.75, 0.25], [0.0, 0.0]],
    });
    assert_eq!(wave.peaks(1, 2), [-0.5, 0.25]);
    assert_eq!(wave.peaks(1, 3), [-0.5, 0.75]);
    assert_eq!(wave.peaks(4, 8), [0.0, 0.0]);
}

#[test]
fn disk_overview_matches_eager_bins_of_large_sparse_wav() {
    use std::io::{Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large.wav");
    Audio {
        sample_rate: EXPORT_RATE,
        frames: vec![[0.0; 2]],
    }
    .write_wav(&path)
    .unwrap();

    const HEADER: u64 = 44;
    const DATA_BYTES: u32 = 24 * 1024 * 1024 + 24;
    let frames = DATA_BYTES as usize / 8;
    let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(HEADER + u64::from(DATA_BYTES)).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&(DATA_BYTES + 36).to_le_bytes()).unwrap();
    file.seek(SeekFrom::Start(40)).unwrap();
    file.write_all(&DATA_BYTES.to_le_bytes()).unwrap();
    for (position, values) in [
        (8191, [-0.75_f32, 0.125]),
        (8192, [0.25, 0.5]),
        (frames - 1, [-0.625, 0.875]),
    ] {
        file.seek(SeekFrom::Start(HEADER + position as u64 * 8))
            .unwrap();
        for value in values {
            file.write_all(&value.to_le_bytes()).unwrap();
        }
    }
    drop(file);

    let disk = Waveform::from_wav(&path, &AtomicBool::new(false)).unwrap();
    let memory = Waveform::from_audio(Audio::read(&path).unwrap());
    assert_eq!(disk.frames, frames);
    assert_eq!(disk.sample_rate, EXPORT_RATE);
    assert_eq!(disk.bin_frames, memory.bin_frames);
    assert!(disk.peaks.len() <= 8192);
    assert_eq!(disk.peaks, memory.peaks);
    assert_eq!(disk.peaks(8191, 8193), [-0.75, 0.5]);
    assert_eq!(disk.peaks(frames - 1, frames), [-0.625, 0.875]);
    assert!(disk.stereo && memory.stereo);
    // One overview bin holds the frames 8191 and 8192.
    for (channels, samples) in [
        (Channels::Left, [-0.75_f32, 0.25]),
        (Channels::Right, [0.125, 0.5]),
    ] {
        let [low, high, rms] = disk.channel_statistics(channels, 8192, 8193);
        assert_eq!([low, high], [samples[0].min(0.), samples[1]]);
        let squares = samples.map(|sample| sample * sample).iter().sum::<f32>();
        assert!((rms - (squares / disk.bin_frames as f32).sqrt()).abs() < 1e-6);
    }
    let overview = disk.smooth_channel_statistics(Channels::Both, 0.0, frames as f64);
    assert_eq!(
        overview,
        memory.smooth_channel_statistics(Channels::Both, 0.0, frames as f64)
    );
    let expected_rms = (2.046875 / (2 * frames) as f64).sqrt() as f32;
    assert!((overview[2] - expected_rms).abs() < 1e-9);
    assert!(Waveform::from_wav(&path, &AtomicBool::new(true)).is_err());

    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = serde_json::json!([{
        "type": 0,
        "audioClips": [{
            "sample": "large.wav",
            "startBeat": 0.0,
            "sourceOffsetFrames": frames - 512,
            "lengthFrames": 512
        }]
    }]);
    std::fs::write(directory.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(directory.path()).unwrap();
    let mut assets = Assets::load_with_streaming(&doc, &Context::default(), true);
    assert_eq!(*wait_validation(&mut assets).as_ref().unwrap(), 512);
    let wave = assets.waveforms["large.wav"].as_ref().unwrap();
    assert_eq!(wave.peaks(frames - 512, frames), [-0.625, 0.875]);
}

#[test]
fn f0904_long_waveform_seeks_to_the_visible_range_and_reuses_it_on_redraw() {
    use eframe::egui;
    use std::io::{Seek, SeekFrom, Write};

    const TOTAL: usize = 67_108_864;
    const START: usize = 50_331_648;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long-detail.wav");
    let mut file = File::create(&path).unwrap();
    Audio::write_wav_header(&mut file, EXPORT_RATE, TOTAL, 2).unwrap();
    let header = file.stream_position().unwrap();
    file.set_len(header + TOTAL as u64 * 8).unwrap();
    // An invalid frame outside the requested slice would break a full decode.
    file.write_all(&f32::NAN.to_le_bytes()).unwrap();
    let mut overview = Waveform::empty(EXPORT_RATE, TOTAL);
    overview.peaks.fill([[0.; 2]; 2]);
    for (at, level) in [(START + 1000, 1_f32), (START + 7000, 0.75)] {
        file.seek(SeekFrom::Start(header + at as u64 * 8)).unwrap();
        file.write_all(&level.to_le_bytes()).unwrap();
        overview.add_frames(at, &[[level, 0.]]);
    }
    drop(file);
    let overview = Arc::new(overview);
    std::fs::write(
        dir.path().join("project.json"),
        serde_json::json!({
            "formatVersion":39,"tracks":[{"type":0,"audioClips":[{"sample":"long-detail.wav"}]}]
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(dir.path()).unwrap());
    let ctx = Context::default();
    let mut detail = crate::editor::audio_tools::Detail::default();
    let mut draw = || {
        let mut samples = [[0.; 3]; 3];
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200., 120.));
            let painter = ctx
                .layer_painter(egui::LayerId::background())
                .with_clip_rect(area);
            let (wave, base) = detail.visible_source(
                &session,
                "long-detail.wav",
                &overview,
                &painter,
                area,
                |x| START as f64 + f64::from(x) * 1000.,
            );
            samples = [1000, 4000, 7000].map(|offset| {
                let point = (START + offset) as f64 - base;
                assert_eq!(
                    wave.channel_statistics(Channels::Right, point as usize, point as usize + 1),
                    [0.; 3],
                    "the pulses are on the left"
                );
                wave.statistics(point as usize, point as usize + 1)
            });
        });
        samples
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let samples = draw();
        if samples[0][1] == 1. && samples[1][1] == 0. && samples[2][1] == 0.75 {
            assert!((samples[0][2] - (1_f32 / (2. * 147.)).sqrt()).abs() < 1e-6);
            for _ in 0..10 {
                assert_eq!(draw(), samples);
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "independent peaks missing: {samples:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn assets_discards_pending_validation_when_storage_mode_changes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tone.wav");
    Audio {
        sample_rate: EXPORT_RATE,
        frames: vec![[0.125, -0.25]; 4800],
    }
    .write_wav(&path)
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = serde_json::json!([{
        "type": 0,
        "audioClips": [{
            "sample": "tone.wav",
            "startBeat": 0.0,
            "lengthFrames": 4800,
            "warpEnabled": 1,
            "warpMode": 5,
            "warpBeats": 0.25,
            "warpMarkers": [{"src": 0.0, "beat": 0.0}, {"src": 4799.0, "beat": 0.25}]
        }]
    }]);
    std::fs::write(directory.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(directory.path()).unwrap();
    let ctx = Context::default();

    let mut assets = Assets::load_with_streaming(&doc, &ctx, true);
    assert!(assets.streaming());
    assert_eq!(wait_validation(&mut assets), &Ok(6000));
    let wave = Arc::clone(assets.waveforms["tone.wav"].as_ref().unwrap());
    assert_eq!(wave.peaks(0, 4800), [-0.25, 0.125]);

    assets.set_streaming(false, &doc, &ctx);
    assert!(!assets.streaming());
    assert!(assets.validation.is_none());
    assert_eq!(wait_validation(&mut assets), &Ok(6000));
    assert!(Arc::ptr_eq(
        &wave,
        assets.waveforms["tone.wav"].as_ref().unwrap()
    ));

    assets.set_streaming(true, &doc, &ctx);
    let obsolete = Arc::clone(&assets.cancelled);
    assets.set_streaming(false, &doc, &ctx);
    assert!(obsolete.load(Ordering::Relaxed));
    assert_eq!(wait_validation(&mut assets), &Ok(6000));
}

#[test]
fn arrangement_projection_uses_the_played_loop_remainders_and_retained_bounds() {
    use ndms_session::Command;
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let canonical = root.path().canonicalize().unwrap();
    let wav = canonical.join("loop.wav");
    let sample = Audio {
        sample_rate: 8_000,
        frames: vec![[0.; 2]; 32_000],
    };
    sample.write_wav_with_channels(&wav, 1).unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&canonical, &wav)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["tracks"] = json!([
        {"type":0,"audioClips":[{"sample":wav,"startBeat":0,"lengthFrames":32000,
            "active":true,"loop":{"begin":0,"end":2,"offset":0,"duration":8}}]},
        {"type":0,"audioClips":[{"sample":wav,"startBeat":16,"lengthFrames":8000,"active":true,
            "retainedTiming":{"originalStartBeat":16,"flatBpm":120,"startSeconds":5,"endSeconds":6}}]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let spans = |session: &ProjectSession, assets: &Assets| {
        Song::read(session, assets)
            .tracks
            .iter()
            .map(|track| {
                track
                    .clips
                    .iter()
                    .map(|clip| (clip.start, clip.end))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let mut assets = Assets::empty(false);
    assert_eq!(spans(&session, &assets), [vec![(0., 8.)], vec![(10., 12.)]]);
    session
        .apply(
            session.stamp(),
            &[Command::CarveClipRange {
                tracks: vec![track],
                bounds: [2., 6.],
                cut: true,
                manual_tempo: None,
            }],
        )
        .unwrap();
    assert_eq!(
        spans(&session, &assets),
        [vec![(0., 2.), (6., 8.)], vec![(10., 12.)]]
    );
    assets.waveforms.insert(
        wav.to_str().unwrap().into(),
        Ok(Arc::new(Waveform::from_audio(sample))),
    );
    assert_eq!(
        spans(&session, &assets),
        [vec![(0., 2.), (6., 8.)], vec![(10., 12.)]]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(spans(&session, &assets), [vec![(0., 8.)], vec![(10., 12.)]]);
}
