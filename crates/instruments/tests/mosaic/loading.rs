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
    assert!(matches!(
        Instrument::prepare(&doc, &track, RATE),
        Err(InstrumentError::Asset(_))
    ));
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
    assert!(matches!(prepare(&other), Err(InstrumentError::Asset(_))));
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
