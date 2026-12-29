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
            complete: false,
        }])
    };
    let cancel = Cancellation::default();
    let read = |name: &str, wanted| {
        let dir = root.path().join(name);
        fs::create_dir(&dir).unwrap();
        let mut tree = Tree::new(&dir, wanted);
        tree.read_folder(&volume, &cancel).map(|()| tree.wanted)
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
        std::os::unix::fs::symlink(&file, bundle.join("Contents/link")).unwrap();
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
        ("a.tar.bz2", None),
        ("a.exe", None),
        ("zip", None),
    ] {
        assert_eq!(Format::of(name), format, "{name}");
    }
}
