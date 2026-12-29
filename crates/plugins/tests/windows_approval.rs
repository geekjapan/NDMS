// SPDX-License-Identifier: AGPL-3.0-only
#![cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]

use ndms_plugins::{BinaryFormat, StagedBinary};
use std::{fs, path::Path};

#[test]
fn exact_bytes_need_consent_and_source_path_identity_is_retained() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("合成.dll");
    fs::write(&source, b"abc").unwrap();
    let staged = StagedBinary::stage(BinaryFormat::Vst2, &source).unwrap();
    assert_eq!(
        staged.digest().map(|byte| format!("{byte:02x}")).concat(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        StagedBinary::source_digest(staged.format(), staged.source_path()).unwrap(),
        staged.digest()
    );
    let approved = staged.approve();
    let snapshot = approved.validate_for_launch().unwrap().to_owned();
    assert_eq!(fs::read(&snapshot).unwrap(), b"abc");
    assert!(fs::metadata(snapshot).unwrap().permissions().readonly());
    fs::rename(&source, root.path().join("previous.dll")).unwrap();
    fs::write(&source, b"abc").unwrap();
    assert!(approved.validate_for_launch().is_err());
}

#[test]
fn rejects_hardlink_routes_and_snapshot_tampering() {
    fn assert_rejected(file: &Path) {
        assert!(StagedBinary::stage(BinaryFormat::Vst2, file).is_err());
    }
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("synth.dll");
    let alias = root.path().join("alias.dll");
    fs::write(&source, b"synthetic").unwrap();
    fs::hard_link(&source, &alias).unwrap();
    assert_rejected(&source);
    assert_rejected(&alias);
    fs::remove_file(alias).unwrap();
    let approved = StagedBinary::stage(BinaryFormat::Vst2, &source)
        .unwrap()
        .approve();
    let staged = approved.validate_for_launch().unwrap().to_owned();
    let mut permissions = fs::metadata(&staged).unwrap().permissions();
    permissions.set_readonly(false);
    fs::set_permissions(&staged, permissions).unwrap();
    fs::write(&staged, b"tampered!").unwrap();
    assert!(approved.validate_for_launch().is_err());
}

#[test]
fn approved_bundle_names_a_bounded_windows_module() {
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("synth.vst3");
    let (folder, other) = if cfg!(target_arch = "aarch64") {
        ("arm64-win", "x86_64-win")
    } else {
        ("x86_64-win", "arm64-win")
    };
    let architecture = bundle.join("Contents").join(folder);
    fs::create_dir_all(&architecture).unwrap();
    let wrong = bundle.join("Contents").join(other);
    fs::create_dir_all(&wrong).unwrap();
    fs::write(wrong.join("synth.vst3"), b"other architecture").unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &bundle).is_err());
    fs::write(architecture.join("synth.vst3"), b"synthetic").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &bundle)
        .unwrap()
        .approve();
    assert_eq!(
        fs::read(
            approval
                .validate_for_launch()
                .unwrap()
                .join("Contents")
                .join(folder)
                .join("synth.vst3")
        )
        .unwrap(),
        b"synthetic"
    );
    let current_digest =
        || StagedBinary::source_digest(BinaryFormat::Vst3, approval.source_path()).unwrap();
    assert_eq!(current_digest(), approval.digest());
    fs::write(architecture.join("unapproved.dll"), b"new").unwrap();
    assert_ne!(current_digest(), approval.digest());
    assert!(approval.validate_for_launch().is_err());
}

#[test]
fn single_file_vst3_gets_the_checks_of_a_vst2_dll() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("synth.vst3");
    fs::write(&source, b"abc").unwrap();
    let staged = StagedBinary::stage(BinaryFormat::Vst3, &source).unwrap();
    assert_eq!(
        staged.digest().map(|byte| format!("{byte:02x}")).concat(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let approved = staged.approve();
    let snapshot = approved.validate_for_launch().unwrap().to_owned();
    assert_eq!(snapshot.extension().unwrap(), "vst3");
    assert_eq!(fs::read(&snapshot).unwrap(), b"abc");
    // A bundle cannot take the place of an approved file.
    fs::remove_file(&source).unwrap();
    fs::create_dir(&source).unwrap();
    assert!(approved.validate_for_launch().is_err());
    fs::remove_dir(&source).unwrap();

    let alias = root.path().join("alias.vst3");
    fs::write(&source, b"abc").unwrap();
    fs::hard_link(&source, &alias).unwrap();
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &source).is_err());
    assert!(StagedBinary::stage(BinaryFormat::Vst3, &alias).is_err());
}

#[test]
fn external_reparse_ancestor_is_rejected_if_the_platform_supports_fixtures() {
    let root = tempfile::tempdir().unwrap();
    let existing = root.path().join("original");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("synth.dll"), b"synthetic").unwrap();
    let alias = root.path().join("alias");
    if let Err(error) = std::os::windows::fs::symlink_dir(&existing, &alias) {
        eprintln!("SKIP: test host cannot create a directory link: {error}");
        return;
    }
    assert!(StagedBinary::stage(BinaryFormat::Vst2, &alias.join("synth.dll")).is_err());
}

#[test]
fn named_streams_are_rejected_if_the_filesystem_supports_fixtures() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("synth.dll");
    fs::write(&source, b"synthetic").unwrap();
    if let Err(error) = fs::write(
        root.path().join("synth.dll:Zone.Identifier"),
        b"[ZoneTransfer]\r\nZoneId=3\r\n",
    ) {
        eprintln!("SKIP: test host cannot create an alternate data stream: {error}");
        return;
    }
    assert!(StagedBinary::stage(BinaryFormat::Vst2, &source).is_err());
}
