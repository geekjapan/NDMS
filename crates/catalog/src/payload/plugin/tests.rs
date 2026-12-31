// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

#[test]
fn f1687_folders_copy_only_the_wanted_paths_and_refuse_links() {
    let Some(module) = plugin_module("Test.vst3") else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let volume = root.path().join("volume");
    let bundle = volume.join("Plug-ins/Test.vst3");
    let file = bundle.join(&module);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"module").unwrap();
    fs::write(volume.join("nested.zip"), b"archive").unwrap();
    // Disk images usually carry a shortcut to the system folder beside the bundle.
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Library", volume.join("Install here")).unwrap();
    let declared = |path: &str| {
        Wanted::Bundles(vec![Bundle {
            path: path.into(),
            module: Path::new(path).join(&module),
            name: "Test.vst3".into(),
            bytes: 0,
            complete: false,
        }])
    };
    let cancel = Cancellation::default();
    let read = |name: &str, wanted| {
        let dir = root.path().join(name);
        fs::create_dir(&dir).unwrap();
        let mut tree = Tree::new(&dir, wanted);
        tree.read_folder(&volume, &cancel)?;
        tree.create_links()?;
        Ok::<_, Error>(tree.wanted)
    };
    let Wanted::Bundles(bundles) = read("copied", declared("Plug-ins/Test.vst3")).unwrap() else {
        panic!("expected bundles");
    };
    assert!(bundles[0].complete);
    let copy = root.path().join("copied/Test.vst3").join(&module);
    assert_eq!(fs::read(copy).unwrap(), b"module");
    let nested = Wanted::Archive("nested.zip".into(), None);
    let Wanted::Archive(_, Some(mut nested)) = read("nested", nested).unwrap() else {
        panic!("expected the nested archive");
    };
    nested.rewind().unwrap();
    assert_eq!(io::read_to_string(nested).unwrap(), "archive");
    assert!(read("missing", declared("Other/Test.vst3")).is_err());
    #[cfg(unix)]
    {
        let link = volume.join("Linked");
        std::os::unix::fs::symlink(bundle.parent().unwrap(), link).unwrap();
        assert!(read("through a link", declared("Linked/Test.vst3")).is_err());
        // Frameworks in macOS bundles use relative links.
        let relative = module.strip_prefix("Contents").unwrap();
        let link = bundle.join("Contents/link");
        std::os::unix::fs::symlink(relative, &link).unwrap();
        read("relative link", declared("Plug-ins/Test.vst3")).unwrap();
        let copy = root.path().join("relative link/Test.vst3/Contents/link");
        assert_eq!(fs::read_link(copy).unwrap(), relative);
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&file, link).unwrap();
        assert!(read("link inside", declared("Plug-ins/Test.vst3")).is_err());
    }
}

#[test]
fn f1687_archive_types_follow_the_registry_names() {
    for (name, format) in [
        ("A.ZIP", Some(Format::Zip)),
        ("a.tar", Some(Format::Tar)),
        ("a.tar.gz", Some(Format::Tar)),
        ("a.tgz", Some(Format::Tar)),
        ("a.tar.xz", Some(Format::Tar)),
        ("a.txz", Some(Format::Tar)),
        ("a.deb", Some(Format::Deb)),
        ("a.dmg", Some(Format::DiskImage)),
        ("a.pkg", Some(Format::Installer)),
        ("a.tar.bz2", Some(Format::Tar)),
        ("a.tar.zst", None),
        ("a.exe", None),
        ("zip", None),
    ] {
        assert_eq!(Format::of(name), format, "{name}");
    }
}

/// JUCE's `getDLLFileFromBundle` opens the path itself only on Windows.
#[test]
fn f1687_a_single_file_vst3_is_accepted_only_where_it_can_load() {
    let Some(module) = plugin_module("Test.vst3") else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let archive = |entries: &[(&str, &[u8])]| {
        let mut out = tar::Builder::new(tempfile::tempfile().unwrap());
        for (path, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            out.append_data(&mut header, path, *bytes).unwrap();
        }
        let mut file = out.into_inner().unwrap();
        file.rewind().unwrap();
        file
    };
    let read = |name: &str, single_file, entries: &[(&str, &[u8])]| {
        let dir = root.path().join(name);
        fs::create_dir(&dir).unwrap();
        let wanted = Wanted::Bundles(vec![Bundle {
            path: "release/Test.vst3".into(),
            module: Path::new("release/Test.vst3").join(&module),
            name: "Test.vst3".into(),
            bytes: 0,
            complete: false,
        }]);
        let mut tree = Tree::new(&dir, wanted);
        tree.single_file = single_file;
        tree.read(Format::Tar, archive(entries), &Cancellation::default())?;
        let Wanted::Bundles(bundles) = tree.wanted else {
            unreachable!()
        };
        Ok::<_, Error>((bundles[0].complete, dir.join("Test.vst3")))
    };
    let file = ("release/Test.vst3", &b"module"[..]);
    let (complete, path) = read("windows", true, &[file]).unwrap();
    assert!(complete);
    assert_eq!(fs::read(&path).unwrap(), b"module");
    let digest = |path: &Path| super::super::bundle_sha256(path, &Cancellation::default()).unwrap();
    let before = digest(&path);
    fs::write(&path, b"MODULE").unwrap();
    assert_ne!(digest(&path), before);

    let (complete, _) = read("empty", true, &[("release/Test.vst3", b"")]).unwrap();
    assert!(!complete);
    assert!(read("elsewhere", false, &[file]).is_err());
    let inside = Path::new("release/Test.vst3").join(&module);
    let inside = (inside.to_str().unwrap(), &b"module"[..]);
    assert!(read("both", true, &[file, inside]).is_err());
    assert!(read("both reversed", true, &[inside, file]).is_err());
}

#[test]
fn f1687_a_zip_directory_is_read_within_a_fixed_budget() {
    let budget = super::super::MAX_ZIP_DIRECTORY_BYTES;
    let file = tempfile::tempfile().unwrap();
    file.set_len(budget * 3).unwrap();
    assert!(
        open_zip(file).is_err(),
        "a file without a directory is not a ZIP archive"
    );

    // Each entry is well formed, but the directory that lists them is over the budget.
    let mut zip = zip::ZipWriter::new(tempfile::tempfile().unwrap());
    let name = "n".repeat(60_000);
    for index in 0..=budget / name.len() as u64 {
        zip.start_file(
            format!("{index}{name}"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    }
    let Err(error) = open_zip(zip.finish().unwrap()) else {
        panic!("the directory is over its budget");
    };
    assert!(error.to_string().contains("size limit"), "{error}");
}
