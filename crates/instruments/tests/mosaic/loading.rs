// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File, FileTimes};
use std::sync::Arc;

use ndms_instruments::{Instrument, InstrumentError, read_mosaic_program};
use ndms_media::Audio;
use ndms_project::ImportedSoundFont;
use serde_json::json;

use super::fixtures::{RATE, open, sample, track};
use crate::{SOUNDFONT, state};

#[test]
fn waveform_uses_live_pcm_only_until_the_project_file_changes() {
    use ndms_instruments::{MosaicWaveformSource, read_mosaic_zone_sample};
    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("tone.wav");
    sample(&path);
    let doc = open(bundle.path(), &json!({"kind":17}), &[]);
    let text = "file tone.wav\nzone f=0\n";
    let waveform = || {
        read_mosaic_zone_sample(&doc, text, &serde_json::Value::Null, 0)
            .unwrap()
            .unwrap()
            .source
    };
    assert!(matches!(waveform(), MosaicWaveformSource::Wav(_)));
    let live = read_mosaic_program(&doc, text).unwrap();
    assert!(matches!(waveform(), MosaicWaveformSource::Audio(audio)
        if Arc::ptr_eq(&audio, &live.zone(0).unwrap().audio)));
    fs::write(path, b"changed").unwrap();
    assert!(matches!(waveform(), MosaicWaveformSource::Wav(_)));
}

#[test]
fn replacing_a_cache_hit_while_the_second_sample_loads_aborts_publication() {
    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("tone.wav");
    sample(&path);
    sample(&bundle.path().join("second.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let text = "file tone.wav\nfile second.wav\nzone f=0\nzone f=1\n";
    let doc = open(bundle.path(), &instrument, &state(&[], text));
    let live = read_mosaic_program(&doc, "file tone.wav\nzone f=0\n").unwrap();
    let loader = ndms_instruments::MosaicLoader::new(Arc::default(), move |_, progress| {
        if progress.files_done == 1 {
            fs::write(&path, b"changed").unwrap();
        }
    });
    assert!(matches!(
        loader.prepare_track(&doc, &track(instrument), 0, RATE.into()),
        Err(InstrumentError::Invalid(_))
    ));
    assert_eq!(live.zone(0).unwrap().audio.frames.len(), 2048);
}

#[test]
fn cached_references_finish_first_and_cancelling_skips_the_unread_file() {
    use ndms_instruments::{MosaicAddress, MosaicLoader};
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let bundle = tempfile::tempdir().unwrap();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let text = "file a.wav\nfile z.wav\nfile z.wav\nzone f=0\nzone f=1\nzone f=2\n";
    let doc = open(bundle.path(), &instrument, &state(&[], text));
    let track = track(instrument);
    sample(&bundle.path().join("z.wav"));
    let live = read_mosaic_program(&doc, "file z.wav\nzone f=0\n").unwrap();
    let path = bundle.path().join("a.wav");
    fs::write(&path, b"not a WAV").unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let loader = MosaicLoader::new(cancelled, move |address, progress| {
        assert_eq!(address, MosaicAddress::Track(2));
        if progress.files_done == 2 {
            assert_eq!(progress.files_total, 3);
            assert_eq!(progress.pcm_bytes, 2 * 2048 * 8);
            stop.store(true, Ordering::Release);
        }
    });
    assert!(matches!(
        loader.prepare_track(&doc, &track, 2, RATE.into()),
        Err(InstrumentError::StateIo(error)) if error.kind() == std::io::ErrorKind::Interrupted
    ));
    fs::remove_file(&path).unwrap();
    sample(&path);
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let output = snapshots.clone();
    let caller = std::thread::current().id();
    let loader = MosaicLoader::new(Arc::default(), move |_, progress| {
        if progress.files_done == 3 {
            assert_ne!(std::thread::current().id(), caller);
        }
        output.lock().unwrap().push(progress);
    });
    let device = loader.prepare_track(&doc, &track, 2, RATE.into()).unwrap();
    let samples = device.mosaic_readback().unwrap();
    assert!(Arc::ptr_eq(
        &samples.zone(1).unwrap().audio,
        &live.zone(0).unwrap().audio
    ));
    let snapshots = snapshots.lock().unwrap();
    let cached = snapshots.iter().find(|s| s.files_done == 2).unwrap();
    assert_eq!(cached.disk_done, live.disk_bytes * 2);
    assert_eq!(cached.disk_total, samples.disk_bytes);
    assert_eq!(cached.fraction(), 2.0 / 3.0);
    assert_eq!(cached.estimated_pcm_bytes(), samples.pcm_bytes);
    let complete = snapshots.last().unwrap();
    assert_eq!(complete.files_done, 3);
    assert_eq!(complete.disk_done, samples.disk_bytes);
    assert_eq!(complete.pcm_bytes, samples.pcm_bytes);
}

#[test]
fn concurrent_programs_publish_the_same_samples_in_reference_order() {
    let bundle = tempfile::tempdir().unwrap();
    let doc = open(bundle.path(), &json!({"kind":17}), &[]);
    let mut text = String::new();
    for i in (0..6).rev() {
        let name = format!("sample{i}.wav");
        Audio {
            sample_rate: 44100,
            frames: vec![[0.125; 2]; 20000 + i],
        }
        .write_wav(&bundle.path().join(&name))
        .unwrap();
        text.push_str(&format!("file {name}\nzone f={}\n", 5 - i));
    }
    let start = std::sync::Barrier::new(3);
    let read = || {
        start.wait();
        read_mosaic_program(&doc, &text).unwrap()
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(read);
        let second = scope.spawn(read);
        let current = read();
        for other in [first.join().unwrap(), second.join().unwrap()] {
            for slot in 0..6 {
                let pcm = &current.zone(slot).unwrap().audio;
                assert_eq!(pcm.frames.len(), 20005 - slot);
                assert!(Arc::ptr_eq(pcm, &other.zone(slot).unwrap().audio));
            }
        }
    });
}

#[test]
fn saved_program_limits_references_and_rejects_oversized_pcm_before_decoding() {
    let bundle = tempfile::tempdir().unwrap();
    let doc = open(bundle.path(), &json!({"kind":17}), &[]);
    let files = "file data:unavailable\n".repeat(4096);
    assert_eq!(read_mosaic_program(&doc, &files).unwrap().missing, 4096);
    assert!(read_mosaic_program(&doc, &(files + "file data:overflow\n")).is_err());

    let path = bundle.path().join("large.wav");
    sample(&path);
    let mut header = fs::read(&path).unwrap();
    header.truncate(44);
    let size = (ndms_instruments::MAX_MOSAIC_PCM_FRAMES as u32 + 1) * 4;
    header[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    header[40..44].copy_from_slice(&size.to_le_bytes());
    fs::write(&path, header).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(u64::from(size) + 44)
        .unwrap();
    assert!(matches!(
        read_mosaic_program(&doc, "file large.wav\nzone f=0\n"),
        Err(InstrumentError::Invalid(_))
    ));
}

#[test]
fn shared_pcm_expires_and_an_overwrite_with_the_same_length_is_a_new_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    sample(&path);
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin",
        "mosaicSamples":[{"sample":"tone.wav"}]});
    let text = "mosaic 1\nfile bundleSample:0\nzone f=0\n";
    let doc = open(dir.path(), &instrument, &state(&[], text));
    let track = track(instrument);
    let prepare = || {
        let device = Instrument::prepare(&doc, &track, RATE).unwrap();
        device
            .mosaic_readback()
            .unwrap()
            .zone(0)
            .unwrap()
            .audio
            .clone()
    };
    let first = prepare();
    let loaded = read_mosaic_program(&doc, "file tone.wav\nzone f=0 pan=1\n").unwrap();
    assert!(Arc::ptr_eq(&first, &loaded.zone(0).unwrap().audio));
    let weak = Arc::downgrade(&first);
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let replacement = dir.path().join("new.wav");
    Audio {
        sample_rate: 32000,
        frames: vec![[0.25; 2]; first.frames.len()],
    }
    .write_pcm16(&replacement)
    .unwrap();
    File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    fs::rename(replacement, &path).unwrap();
    let next = prepare();
    assert_ne!(first.frames[0], next.frames[0]);
    assert!(Arc::ptr_eq(&next, &prepare()));
    drop((first, loaded));
    assert!(weak.upgrade().is_none());
    fs::remove_file(path).unwrap();
    // MosaicProgram.cpp 193-199 counts the file and plays on.
    let device = Instrument::prepare(&doc, &track, RATE).unwrap();
    let assets = device.mosaic_readback().unwrap();
    assert_eq!(assets.missing, 1);
    assert!(assets.zone(0).is_none());
}

#[test]
fn same_bundle_slot_in_another_project_and_ungranted_absolute_paths_do_not_hit() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let path = first.path().join("tone.wav");
    sample(&path);
    let instrument = json!({"kind":17,"mosaicSamples":[{"sample":"tone.wav"}]});
    let doc = open(first.path(), &instrument, &[]);
    let other = open(second.path(), &instrument, &[]);
    let text = "file bundleSample:0\nzone f=0\n";
    let bytes = state(&[], text);
    let prepare = |doc| Instrument::prepare_with_state(doc, &instrument, Some(&bytes), RATE);
    let live = prepare(&doc).unwrap();
    let pcm = &live.mosaic_readback().unwrap().zone(0).unwrap().audio;
    let elsewhere = prepare(&other).unwrap();
    let assets = elsewhere.mosaic_readback().unwrap();
    assert_eq!(assets.missing, 1);
    assert!(assets.zone(0).is_none());
    let absolute = format!(
        "file {}\nzone f=0\n",
        path.to_string_lossy().replace(' ', "%20")
    );
    assert_eq!(read_mosaic_program(&other, &absolute).unwrap().missing, 1);
    sample(&second.path().join("tone.wav"));
    let independent = prepare(&other).unwrap();
    assert!(!Arc::ptr_eq(
        pcm,
        &independent
            .mosaic_readback()
            .unwrap()
            .zone(0)
            .unwrap()
            .audio
    ));
}

#[test]
fn soundfont_cache_checks_the_grant_and_the_sample_extent_before_reuse() {
    let bundle = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let path = external.path().join("tone.sf2");
    fs::write(&path, SOUNDFONT).unwrap();
    let font = ImportedSoundFont::capture(path.clone(), &File::open(&path).unwrap()).unwrap();
    let doc = open(bundle.path(), &json!({"kind":17}), &[]);
    let approved = doc.with_imported_soundfonts(Arc::from([font]));
    let name = path.to_string_lossy().replace(' ', "%20");
    let text = format!("file {name} sf2=0\nzone f=0\n");
    let loaded = read_mosaic_program(&approved, &text).unwrap();
    let both = format!("{text}file {name} sf2=0 pre=2 post=3\nzone f=1\n");
    let reused = read_mosaic_program(&approved, &both).unwrap();
    let pcm = &loaded.zone(0).unwrap().audio;
    assert!(Arc::ptr_eq(pcm, &reused.zone(0).unwrap().audio));
    assert_eq!(
        reused.zone(1).unwrap().audio.frames.len(),
        pcm.frames.len() + 5
    );
    assert_eq!(reused.disk_bytes, SOUNDFONT.len() as u64);
    assert_eq!(read_mosaic_program(&doc, &both).unwrap().missing, 2);
    fs::write(&path, b"changed").unwrap();
    assert_eq!(read_mosaic_program(&approved, &text).unwrap().missing, 1);
}

#[test]
fn missing_nota_sources_leave_other_zones_playable_and_waveforms_available() {
    use ndms_instruments::read_mosaic_zone_sample;

    let bundle = tempfile::tempdir().unwrap();
    sample(&bundle.path().join("tone.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    for (kind, path, fields) in [
        ("sf2", r"C:\My%20Fonts\Brass.sf2", "sf2=5 pre=1 post=4"),
        ("sf2", r"\\studio\packs\Brass.sf2", "sf2=5"),
        ("sf2", "samples:Brass.sf2", "sf2=5"),
        ("sf2", "Brass.sf2", "sf2=5"),
        ("sfz", r"D:\Kit\Tone.wav", ""),
        ("sfz", "samples:Kit/Tone.wav", ""),
    ] {
        let text = format!(
            "mosaic 1\nsource {kind} {path}\nfile {path} {fields}\nfile tone.wav\nzone f=0\nzone f=1\n"
        );
        let doc = open(bundle.path(), &instrument, &state(&[], &text));
        let mut device = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
        let assets = device.mosaic_readback().unwrap();
        assert_eq!(assets.missing, 1, "{path}");
        assert!(assets.zone(0).is_none());
        assert!(assets.zone(1).is_some());
        for index in 0..2 {
            let sample = read_mosaic_zone_sample(&doc, &text, &json!(null), index).unwrap();
            assert_eq!(sample.is_some(), index == 1);
        }
        let mut audio = [[0.0; 2]; 128];
        device.process(&mut audio, &[super::fixtures::note_on(60)]);
        assert!(audio.iter().flatten().any(|v| v.abs() > 0.001));
    }
    for path in [
        r"C:\..\bad.sf2",
        r"\\share\..\bad.sf2",
        "samples:../bad.sf2",
        "C:bad.sf2",
        "bad%00.sf2",
    ] {
        let text = format!("mosaic 1\nfile {path} sf2=0\nzone f=0\n");
        let doc = open(bundle.path(), &instrument, &state(&[], &text));
        assert!(
            matches!(
                read_mosaic_program(&doc, &text),
                Err(InstrumentError::Asset(_))
            ),
            "{path}"
        );
    }
}

#[test]
fn relinked_soundfont_plays_the_saved_copy_even_with_an_approved_original() {
    use ndms_instruments::{MosaicWaveformSource, read_mosaic_zone_sample};

    let bundle = tempfile::tempdir().unwrap();
    sample(&bundle.path().join("copy.wav"));
    fs::write(bundle.path().join("tone.sf2"), SOUNDFONT).unwrap();
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin",
        "mosaicSamples":[{"sample":"copy.wav"}]});
    let text = "mosaic 1\nsource sf2 tone.sf2 0:5\npidx 0\n\
                file tone.sf2 sf2=0 pre=2 post=3 copy=bundleSample:0\nzone f=0 s=2\n";
    let doc = open(bundle.path(), &instrument, &state(&[], text));
    for _ in 0..2 {
        let device = Instrument::prepare(&doc, &track(instrument.clone()), RATE).unwrap();
        let asset = device.mosaic_readback().unwrap().zone(0).unwrap();
        assert_eq!(asset.audio.frames.len(), 2048);
        let wave = read_mosaic_zone_sample(&doc, text, &instrument["mosaicSamples"], 0)
            .unwrap()
            .unwrap();
        assert_eq!(wave.markers[0], 2.);
        assert!(
            matches!(wave.source, MosaicWaveformSource::Audio(a) if Arc::ptr_eq(&a, &asset.audio))
        );
        fs::write(bundle.path().join("tone.sf2"), b"changed").unwrap();
    }
    for invalid in ["tone.sf2", "bundleSample:1", "bundleSample:xyz"] {
        let invalid = text.replace("bundleSample:0", invalid);
        let state = state(&[], &invalid);
        assert!(Instrument::prepare_with_state(&doc, &instrument, Some(&state), RATE).is_err());
    }
}
