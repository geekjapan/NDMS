// SPDX-License-Identifier: AGPL-3.0-only
#![cfg(unix)]

use ndms_plugins::{BinaryFormat, StagedBinary};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;

#[test]
fn file_snapshot_binds_source_bytes_and_survives_until_last_permission_drops() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("合成.so");
    fs::write(&file, b"abc").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();

    let staged = StagedBinary::stage(BinaryFormat::Vst2, &file).unwrap();
    assert_eq!(staged.source_path(), file.canonicalize().unwrap());
    assert_eq!(staged.format(), BinaryFormat::Vst2);
    assert_eq!(
        StagedBinary::source_digest(staged.format(), staged.source_path()).unwrap(),
        staged.digest()
    );
    assert!(StagedBinary::source_digest(BinaryFormat::Vst3, staged.source_path()).is_err());
    assert_eq!(
        staged.digest().map(|b| format!("{b:02x}")).concat(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let approval = staged.approve();
    let copy = approval.validate_for_launch().unwrap().to_owned();
    assert_eq!(fs::read(&copy).unwrap(), b"abc");
    assert_ne!(copy, file);
    assert_eq!(
        fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o500
    );
    let private_dir = copy.parent().unwrap().to_owned();
    assert_eq!(
        fs::metadata(&private_dir).unwrap().permissions().mode() & 0o077,
        0
    );

    let worker_lease = approval.clone();
    assert!(approval.same_approval(&worker_lease));
    let separately_confirmed = StagedBinary::stage(BinaryFormat::Vst2, &file)
        .unwrap()
        .approve();
    assert!(approval.same_source(&separately_confirmed));
    assert!(!approval.same_approval(&separately_confirmed));
    drop(approval);
    assert!(copy.exists());
    drop(worker_lease);
    assert!(!private_dir.exists());
}

#[test]
fn same_bytes_at_a_replaced_path_cannot_launch_with_an_old_permission() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("one.dylib");
    fs::write(&file, b"synthetic binary").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &file)
        .unwrap()
        .approve();
    let copy = approval.validate_for_launch().unwrap().to_owned();

    fs::rename(&file, fixture.path().join("previous")).unwrap();
    fs::write(&file, b"synthetic binary").unwrap();
    assert!(approval.validate_for_launch().is_err());
    assert_eq!(fs::read(&copy).unwrap(), b"synthetic binary");
}

#[test]
fn bundle_snapshot_is_complete_and_does_not_depend_on_traversal_order() {
    let fixture = tempfile::tempdir().unwrap();
    let first = fixture.path().join("first.vst3");
    let second = fixture.path().join("second.vst3");
    for (bundle, files) in [
        (&first, ["Contents/bin", "Contents/設定"]),
        (&second, ["Contents/設定", "Contents/bin"]),
    ] {
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        for path in files {
            fs::write(bundle.join(path), path.as_bytes()).unwrap();
        }
    }
    let first = StagedBinary::stage(BinaryFormat::Vst3, &first)
        .unwrap()
        .approve();
    let second = StagedBinary::stage(BinaryFormat::Vst3, &second).unwrap();
    assert_eq!(first.digest(), second.digest());
    let current_digest =
        || StagedBinary::source_digest(BinaryFormat::Vst3, first.source_path()).unwrap();
    assert_eq!(current_digest(), first.digest());
    let copy = first.validate_for_launch().unwrap().to_owned();
    let private = copy.parent().unwrap().to_owned();
    assert_eq!(
        fs::read(copy.join("Contents/設定")).unwrap(),
        "Contents/設定".as_bytes()
    );
    assert_eq!(
        fs::metadata(copy.join("Contents"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o500
    );

    fs::write(first.source_path().join("Contents/bin"), b"changed content").unwrap();
    assert_ne!(current_digest(), first.digest());
    assert!(first.validate_for_launch().is_err());
    drop(first);
    assert!(!private.exists());
}

#[test]
fn source_symlinks_and_special_files_are_rejected() {
    let fixture = tempfile::tempdir().unwrap();
    let outside = fixture.path().join("outside.so");
    fs::write(&outside, b"unselected fixture").unwrap();
    let alias = fixture.path().join("alias.so");
    symlink(&outside, &alias).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst2, &alias).is_err());
    assert!(StagedBinary::source_digest(BinaryFormat::Vst2, &alias).is_err());

    let socket = fixture.path().join("socket.so");
    let _listener = UnixListener::bind(&socket).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst2, &socket).is_err());

    let bundle = fixture.path().join("bundle.vst3");
    fs::create_dir(&bundle).unwrap();
    symlink("../outside.so", bundle.join("escape")).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &bundle).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"unselected fixture");
}

#[test]
fn unexpected_snapshot_mutation_revokes_permission() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("one.so");
    fs::write(&file, b"before").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &file)
        .unwrap()
        .approve();
    let copy = approval.validate_for_launch().unwrap().to_owned();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&copy, b"changed").unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(approval.validate_for_launch().is_err());
}

#[test]
fn oversized_and_deep_snapshots_fail_before_approval() {
    let fixture = tempfile::tempdir().unwrap();
    let large = fixture.path().join("large.so");
    fs::File::create(&large)
        .unwrap()
        .set_len(513 * 1024 * 1024)
        .unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst2, &large).is_err());
    let bundle = fixture.path().join("deep.vst3");
    fs::create_dir_all(bundle.join("nested/".repeat(25))).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &bundle).is_err());
}

#[test]
fn relative_links_remain_inside_the_snapshot() {
    let fixture = tempfile::tempdir().unwrap();
    let bundle = fixture.path().join("framework.vst3");
    fs::create_dir_all(bundle.join("Contents/Frameworks/Versions/A")).unwrap();
    fs::write(
        bundle.join("Contents/Frameworks/Versions/A/Module"),
        b"fixture",
    )
    .unwrap();
    symlink("A", bundle.join("Contents/Frameworks/Versions/Current")).unwrap();
    symlink(
        "Versions/Current/Module",
        bundle.join("Contents/Frameworks/Module"),
    )
    .unwrap();
    symlink(
        "../Frameworks/Module",
        bundle.join("Contents/Frameworks/alias"),
    )
    .unwrap();
    let approved = StagedBinary::stage(BinaryFormat::Vst3, &bundle)
        .unwrap()
        .approve();
    let staged = approved.validate_for_launch().unwrap().to_owned();
    assert_eq!(
        fs::read(staged.join("Contents/Frameworks/alias")).unwrap(),
        b"fixture"
    );
    assert_eq!(
        fs::read_link(staged.join("Contents/Frameworks/Module")).unwrap(),
        std::path::Path::new("Versions/Current/Module")
    );
    let dir = staged.parent().unwrap().to_owned();
    drop(approved);
    assert!(!dir.exists());
}

#[test]
fn link_chains_cannot_change_the_meaning_of_a_parent_component_or_cycle() {
    let fixture = tempfile::tempdir().unwrap();
    let bundle = fixture.path().join("nested.vst3");
    fs::create_dir_all(bundle.join("sub")).unwrap();
    fs::write(fixture.path().join("outside"), b"unselected").unwrap();
    symlink("..", bundle.join("sub/to-root")).unwrap();
    symlink("sub/to-root/../outside", bundle.join("escape")).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &bundle).is_err());
    fs::remove_file(bundle.join("escape")).unwrap();
    symlink("b", bundle.join("a")).unwrap();
    symlink("a", bundle.join("b")).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &bundle).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn snapshot_preserves_macos_quarantine_metadata() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("quarantine.so");
    fs::write(&path, b"synthetic object").unwrap();
    let file = fs::File::open(&path).unwrap();
    let flag = b"0081;00000000;NDMS fixture;";
    rustix::fs::fsetxattr(
        &file,
        "com.apple.quarantine",
        flag,
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let snapshot = fs::File::open(approval.validate_for_launch().unwrap()).unwrap();
    let mut data = [0_u8; 256];
    let read = rustix::fs::fgetxattr(&snapshot, "com.apple.quarantine", &mut data[..]).unwrap();
    assert_eq!(&data[..read], flag);
}

#[cfg(target_os = "macos")]
#[test]
fn mac_native_bundles_reject_cross_format_and_withdraw_changed_source_approval() {
    let scratch = tempfile::tempdir().unwrap();
    for (format, wrong_format, extension) in [
        (BinaryFormat::Au, BinaryFormat::Vst2, "component"),
        (BinaryFormat::Vst2, BinaryFormat::Au, "vst"),
    ] {
        let bundle = scratch.path().join("Fixture").with_extension(extension);
        let executable = bundle.join("Contents/MacOS/Instrument");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, b"synthetic binary").unwrap();
        assert!(StagedBinary::stage(wrong_format, &bundle).is_err());
        let approval = StagedBinary::stage(format, &bundle).unwrap().approve();
        let approved_path = approval.validate_for_launch().unwrap().to_owned();
        assert_eq!(
            fs::read(approved_path.join("Contents/MacOS/Instrument")).unwrap(),
            b"synthetic binary"
        );
        fs::write(&executable, b"modified binary").unwrap();
        assert!(approval.validate_for_launch().is_err());
    }
}
