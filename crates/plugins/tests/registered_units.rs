// SPDX-License-Identifier: AGPL-3.0-only
#![cfg(unix)]

//! Audio Units that macOS lists, served by a worker with a synthetic list.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use ndms_plugins::{
    BinaryFormat, PluginDescriptor, PluginError, PluginHost, PluginId, RegisteredUnit,
    SidechainInput, StagedBinary, UnitSource, probe_binary, registered_units, scan_binary,
};

const TIMEOUT: Duration = Duration::from_secs(20);

fn unit(id: &str, version: u32, source: UnitSource) -> RegisteredUnit {
    RegisteredUnit {
        descriptor: PluginDescriptor {
            sidechain: None,
            instrument: false,
            id: id.parse().unwrap(),
            name: "Echo".into(),
            vendor: Some("Demo".into()),
            category: Some("Effect".into()),
            version,
        },
        source,
    }
}

fn worker(root: &Path, listed: &[RegisteredUnit]) -> PathBuf {
    let worker = root.join("worker");
    fs::write(&worker, include_bytes!("fixtures/au_effect.py")).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    list(root, listed);
    worker
}

fn list(root: &Path, listed: &[RegisteredUnit]) {
    let text = serde_json::to_string(listed).unwrap();
    fs::write(root.join("registry.json"), text).unwrap();
}

#[test]
fn f0033_the_whole_macos_list_arrives_without_opening_any_unit() {
    let root = tempfile::tempdir().unwrap();
    let units: Vec<_> = (0..600)
        .map(|index| {
            let source = match index % 4 {
                0 => UnitSource::System,
                1 => UnitSource::Extension,
                2 => UnitSource::Bundle(format!("/Library/{}.component", "x".repeat(200)).into()),
                _ => UnitSource::Unknown,
            };
            unit(&format!("au:aufx:{index:04}:Demo"), index, source)
        })
        .collect();
    let worker = worker(root.path(), &units);
    assert_eq!(registered_units(&worker, TIMEOUT).unwrap(), units);
    assert!(!root.path().join("opened").exists());
}

#[test]
fn f0033_only_an_approved_entry_opens_and_its_sidechain_reaches_it() {
    let root = tempfile::tempdir().unwrap();
    let id: PluginId = "au:aufx:ECHO:Demo".parse().unwrap();
    let listed = [
        unit("au:aufx:ECHO:Demo", 3, UnitSource::Extension),
        unit("au:aufx:ELSE:Demo", 3, UnitSource::System),
    ];
    let worker = worker(root.path(), &listed);
    let opened = || fs::read_to_string(root.path().join("opened")).unwrap_or_default();

    // A listed entry alone gives no right to run it.
    assert!(matches!(
        PluginHost::open(&worker, id, 48_000, TIMEOUT),
        Err(PluginError::InvalidRequest(_))
    ));
    for source in [
        UnitSource::Bundle("/Library/Echo.component".into()),
        UnitSource::Unknown,
    ] {
        let unit = unit("au:aufx:ECHO:Demo", 3, source);
        assert!(!unit.can_approve());
        assert!(StagedBinary::registered(unit).is_err());
    }
    assert!(StagedBinary::registered(unit("vst2:00000001", 1, UnitSource::System)).is_err());

    let staged = StagedBinary::registered(listed[0].clone()).unwrap();
    assert_eq!(staged.unit(), Some(&listed[0]));
    assert_eq!(staged.format(), BinaryFormat::Au);
    assert_eq!(opened(), "", "selecting an entry does not open it");
    let digest = staged.digest();
    let approval = staged.approve();
    assert_eq!(approval.digest(), digest);

    let catalog = scan_binary(&worker, &approval, TIMEOUT).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, id);
    assert_eq!(catalog[0].sidechain, Some(SidechainInput::Stereo));
    let info = probe_binary(&worker, id, &approval, TIMEOUT).unwrap();
    assert_eq!(info.descriptor, catalog[0]);
    let before = opened();
    let other = listed[1].descriptor.id;
    assert!(matches!(
        PluginHost::open_binary(&worker, other, &approval, 48_000, TIMEOUT),
        Err(PluginError::InvalidRequest(_))
    ));
    assert_eq!(opened(), before, "the approval covers one unit");

    let mut host = PluginHost::open_binary(&worker, id, &approval, 48_000, TIMEOUT).unwrap();
    let key = [[0.25, -0.5]; 64];
    let output = host
        .process_block_with_sidechain(&[[0.5, 1.0]; 64], Some(&key), &[], &[], None)
        .unwrap();
    assert_eq!(output, [[0.5, 0.0]; 64]);
    host.close().unwrap();

    // An update changes the entry, so it needs a new approval.
    list(
        root.path(),
        &[unit("au:aufx:ECHO:Demo", 4, UnitSource::Extension)],
    );
    assert!(matches!(
        PluginHost::open_binary(&worker, id, &approval, 48_000, TIMEOUT),
        Err(PluginError::Rejected(_))
    ));
}

#[test]
fn approvals_of_listed_units_compare_by_entry_and_by_session() {
    let approve = |unit: RegisteredUnit| StagedBinary::registered(unit).unwrap().approve();
    let first = approve(unit("au:aufx:ECHO:Demo", 3, UnitSource::Extension));
    let again = approve(unit("au:aufx:ECHO:Demo", 3, UnitSource::Extension));
    let updated = approve(unit("au:aufx:ECHO:Demo", 4, UnitSource::Extension));
    assert!(first.same_source(&again) && !first.same_source(&updated));
    assert!(first.same_approval(&first.clone()) && !first.same_approval(&again));
    assert_eq!(first.digest(), again.digest());
    assert_ne!(first.digest(), updated.digest());
    assert_eq!(
        first.source_path(),
        Path::new("Audio Units/au:aufx:ECHO:Demo")
    );
    let slash = approve(unit("au:aufx:a/b :/../", 1, UnitSource::System));
    assert_eq!(
        slash.source_path().file_name().unwrap(),
        "au:aufx:a_b :_.._"
    );
}
