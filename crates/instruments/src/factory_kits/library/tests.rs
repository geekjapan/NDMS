// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_media::{WavEncoding, WavReader};

fn pair() -> Kit {
    let mut kit = factory_kits()[0].clone();
    kit.pads = vec![kit.pads[1].clone(), kit.pads[2].clone()];
    kit
}

#[test]
fn writes_pinned_pcm24_and_reuses_the_files_on_reopen() {
    let temp = tempfile::tempdir().unwrap();
    for (kit, index, name, channels, frames, frame, codes) in [
        (
            &factory_kits()[0],
            1,
            "01 Rim.wav",
            1,
            3519,
            47,
            [-624550, -624550],
        ),
        (
            &factory_kits()[3],
            2,
            "01 Snare.wav",
            2,
            27531,
            5039,
            [-573231, -431680],
        ),
    ] {
        let mut kit = kit.clone();
        kit.pads = vec![kit.pads[index].clone()];
        let files = KitFiles::new(temp.path(), &kit);
        assert!(!files.is_rendered());
        assert_eq!(files.ensure().unwrap(), 1);
        let path = files.path(0).unwrap();
        assert_eq!(path.file_name().unwrap(), name);
        let reader = WavReader::open(File::open(path).unwrap()).unwrap();
        assert_eq!(reader.encoding(), WavEncoding::Pcm24);
        assert_eq!(reader.sample_rate(), 48_000);
        assert_eq!(reader.channels(), channels);
        assert_eq!(reader.len(), frames);
        let before = fs::read(path).unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        let reopened = KitFiles::new(temp.path(), &kit);
        assert!(reopened.is_rendered());
        assert_eq!(reopened.ensure().unwrap(), 0);
        assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
        assert_eq!(fs::read(path).unwrap(), before);
        let (audio, layout) = reopened.read(0).unwrap();
        assert_eq!(layout, channels);
        assert_eq!(audio.frames[frame], codes.map(|v| v as f32 / 8_388_608.));
        assert!(reopened.read(1).is_none());
    }
}

#[test]
fn concurrent_launches_repair_only_missing_pads_and_keep_unrelated_files() {
    let temp = tempfile::tempdir().unwrap();
    let kit = pair();
    let open = || KitFiles::new(temp.path(), &kit);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| open().ensure().unwrap());
        let written = open().ensure().unwrap();
        assert_eq!(written + other.join().unwrap(), 2);
    });
    let files = open();
    assert_eq!(files.ensure().unwrap(), 0);
    let first = files.path(0).unwrap();
    let modified = first.metadata().unwrap().modified().unwrap();
    let next = files.path(1).unwrap();
    let missing = fs::read(next).unwrap();
    let unrelated = next.with_extension("wav.part");
    fs::write(&unrelated, b"my take").unwrap();
    fs::remove_file(next).unwrap();
    assert!(!files.is_rendered());
    assert!(files.read(1).is_none());
    assert_eq!(open().ensure().unwrap(), 1);
    assert_eq!(fs::read(&unrelated).unwrap(), b"my take");
    assert_eq!(fs::read(next).unwrap(), missing);
    assert_eq!(first.metadata().unwrap().modified().unwrap(), modified);
}

#[test]
fn recipe_changes_do_not_replace_or_adopt_user_audio() {
    let temp = tempfile::tempdir().unwrap();
    let kit = pair();
    let first = KitFiles::new(temp.path(), &kit);
    first.ensure().unwrap();
    let path = first.path(0).unwrap();
    let other = first.path(1).unwrap();
    fs::copy(other, path).unwrap();
    assert!(first.read(0).is_none());
    assert!(first.ensure().is_err());
    let mut next = kit.clone();
    next.pads[0].room_damp += 0.1;
    let updated = KitFiles::new(temp.path(), &next);
    assert!(!updated.is_rendered());
    assert_eq!(updated.ensure().unwrap(), 2);
    assert_ne!(updated.path(0).unwrap(), path);
    assert_eq!(fs::read(path).unwrap(), fs::read(other).unwrap());
    assert_eq!(updated.ensure().unwrap(), 0);
}

#[test]
fn rejects_unknown_ids_and_conflicting_managed_files() {
    let temp = tempfile::tempdir().unwrap();
    let library = KitLibrary::new(temp.path());
    assert!(library.kit("../samples").is_none());
    let kit = pair();
    let files = KitFiles::new(temp.path(), &kit);
    fs::create_dir_all(files.directory()).unwrap();
    let path = files.directory().join("01 Rim.wav");
    fs::write(&path, b"keep this").unwrap();
    assert!(files.ensure().is_err());
    assert!(files.read(0).is_none());
    assert_eq!(fs::read(path).unwrap(), b"keep this");
}

#[cfg(unix)]
#[test]
fn refuses_links_at_the_kit_directory_and_pad() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let kit = pair();
    let files = KitFiles::new(temp.path(), &kit);
    let dir = files.directory();
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    symlink(user.path(), dir).unwrap();
    assert!(files.ensure().is_err());
    assert_eq!(user.path().read_dir().unwrap().count(), 0);
    fs::remove_file(dir).unwrap();
    files.ensure().unwrap();
    let path = files.path(0).unwrap();
    let outside = user.path().join("user.wav");
    fs::rename(path, &outside).unwrap();
    symlink(&outside, path).unwrap();
    assert!(files.read(0).is_none());
    assert!(files.ensure().is_err());
    assert!(outside.is_file());
}

#[test]
fn a_missing_stamp_is_reconstructed_but_an_edited_stamp_is_preserved() {
    let temp = tempfile::tempdir().unwrap();
    let kit = pair();
    let files = KitFiles::new(temp.path(), &kit);
    assert_eq!(files.ensure().unwrap(), 2);
    let stamp = files.directory().join(".kit-stamp");
    fs::remove_file(&stamp).unwrap();
    assert!(files.read(0).is_none());
    assert_eq!(files.ensure().unwrap(), 0);
    assert!(files.read(0).is_some());
    fs::write(&stamp, b"other application").unwrap();
    assert!(files.ensure().is_err());
    assert!(files.read(1).is_none());
    assert_eq!(fs::read(stamp).unwrap(), b"other application");
}
