// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, io::Write as _, path::Path};

use ndms_catalog::{Cancellation, Catalog, Error, Key, Kind, Source, Store, sha256};
use serde_json::json;
use tar::EntryType;

fn wav(sample: i16) -> Vec<u8> {
    let mut data = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x02\0\0\0".to_vec();
    data.extend(sample.to_le_bytes());
    data
}

struct Tar(tar::Builder<Vec<u8>>);

impl Tar {
    fn put(mut self, path: &str, kind: EntryType, bytes: &[u8]) -> Self {
        let mut header = tar::Header::new_gnu();
        // Written as it is, so that a test can use a path that the builder refuses.
        header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(kind);
        if !kind.is_file() && !kind.is_dir() {
            header.set_link_name_literal("/etc/hostname").unwrap();
        }
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        self.0.append(&header, bytes).unwrap();
        self
    }

    fn file(self, path: &str, bytes: &[u8]) -> Self {
        self.put(path, EntryType::Regular, bytes)
    }

    fn done(self) -> Vec<u8> {
        self.0.into_inner().unwrap()
    }
}

fn pack() -> Tar {
    Tar(tar::Builder::new(Vec::new()))
        .put("./", EntryType::Directory, b"")
        .put("./kit-1.0/", EntryType::Directory, b"")
        .put("./kit-1.0/Kick/", EntryType::Directory, b"")
        .file("./kit-1.0/Kick/deep.wav", &wav(7))
        .file("./kit-1.0/LICENSE", b"CC0")
        .file("./kit-1.0/._LICENSE", b"finder data")
        .file("./kit-1.0/install.sh", b"never installed")
        .file("./outside.wav", &wav(1))
}

/// The files of `pack()`, compressed by bzip2.
const BZ2: &[u8] = include_bytes!("fixtures/kit.tar.bz2");

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

fn xz(bytes: &[u8]) -> Vec<u8> {
    let options = lzma_rust2::XzOptions::with_preset(1);
    let mut out = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

fn catalog(folder: &Path, file: &str, bytes: &[u8], archive: Option<&str>) -> Catalog {
    fs::write(folder.join(file), bytes).unwrap();
    let mut asset = json!({
        "url": file, "sha256": sha256(bytes), "size": bytes.len(),
        "files": 1, "root": "kit-1.0", "unpackedSize": 64, "formats": ["wav"]
    });
    if let Some(archive) = archive {
        asset["archive"] = archive.into();
    }
    let index = json!({"schema": 1, "packs": [{
        "id": "kit", "name": "Kit", "author": "Test", "license": "CC0-1.0",
        "source": "synthetic", "kind": "one-shots", "description": "Synthetic",
        "versions": [{"version": "1.0", "asset": asset}]
    }]});
    let path = folder.join("index.json");
    fs::write(&path, index.to_string()).unwrap();
    Catalog::load(Source::file(&path).unwrap(), &Cancellation::default()).unwrap()
}

/// The folder of the installed pack, in the Samples folder that the user chose.
fn install(folder: &Path, catalog: &Catalog) -> Result<std::path::PathBuf, Error> {
    let home = folder.join("Samples");
    fs::create_dir_all(&home).unwrap();
    let mut store = Store::new(folder.join("catalog"));
    store.set_sample_folder(Some(&home));
    let key = Key {
        kind: Kind::SamplePack,
        id: "kit".into(),
    };
    let plan = store.plan_desktop_install(catalog, &[key])?;
    let items = store.apply(plan, "INSTALL", &Cancellation::default(), |_| {})?;
    Ok(store.data_path(&items[0]))
}

/// `SampleIndex.ParsePack` and `ArchiveUnpacker.Unpack` in Nota take ZIP and tar packs.
#[test]
fn f2080_tar_packs_install_like_zip_packs() {
    let plain = pack().done();
    for (file, bytes, archive) in [
        ("kit.tar", plain.clone(), Some("tar")),
        ("kit.tar.gz", gz(&plain), Some("tar")),
        ("kit.tgz", gz(&plain), None),
        ("kit.tar.xz", xz(&plain), None),
        ("kit.tar.bz2", BZ2.to_vec(), None),
        ("kit.tar.bz2", BZ2.to_vec(), Some("tar")),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let catalog = catalog(&base, file, &bytes, archive);
        let package = &catalog.packages()[0];
        assert_eq!(package.desktop_unavailable_reason(), None, "{file}");
        let folder = install(&base, &catalog).unwrap_or_else(|error| panic!("{file}: {error}"));
        assert_eq!(folder, base.join("Samples/Downloaded/Kit"));
        assert_eq!(fs::read(folder.join("Kick/deep.wav")).unwrap(), wav(7));
        assert_eq!(fs::read(folder.join("LICENSE")).unwrap(), b"CC0");
        let mut names: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [".nota-pack", "Kick", "LICENSE"], "{file}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(folder.join("Kick/deep.wav")).unwrap();
            assert_eq!(mode.permissions().mode() & 0o111, 0, "not executable");
        }
    }
}

#[test]
fn f2080_tar_packs_keep_the_rules_of_zip_packs() {
    let inside = |path: &str| format!("kit-1.0/{path}");
    let cases: [(&str, Tar); 10] = [
        ("parent", pack().file("../escape.wav", &wav(1))),
        ("absolute", pack().file("/tmp/escape.wav", &wav(1))),
        ("symlink", pack().put(&inside("a"), EntryType::Symlink, b"")),
        ("hard link", pack().put(&inside("a"), EntryType::Link, b"")),
        ("device", pack().put(&inside("a"), EntryType::Char, b"")),
        ("fifo", pack().put(&inside("a"), EntryType::Fifo, b"")),
        ("case", pack().file(&inside("license"), b"other")),
        ("no audio", pack().file(&inside("b.wav"), b"<html>no sound")),
        ("one more", pack().file(&inside("b.wav"), &wav(2))),
        ("too large", pack().file(&inside("notes.txt"), &[b' '; 64])),
    ];
    for (name, tar) in cases {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let catalog = catalog(&base, "kit.tar.gz", &gz(&tar.done()), Some("tar"));
        assert!(install(&base, &catalog).is_err(), "{name}");
        let downloads = base.join("Samples/Downloaded");
        let left = fs::read_dir(&downloads).map_or(0, Iterator::count);
        assert_eq!(left, 0, "{name}: nothing is left behind");
        assert!(!base.join("Samples/escape.wav").exists());
    }

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let whole = gz(&pack().done());
    let cut = catalog(&base, "kit.tar.gz", &whole[..whole.len() / 2], Some("tar"));
    assert!(install(&base, &cut).is_err(), "cut off");
    for (file, archive) in [("kit.7z", None), ("kit.zip", Some("dmg"))] {
        let other = catalog(&base, file, &whole, archive);
        let reason = other.packages()[0].desktop_unavailable_reason();
        assert!(reason.is_some(), "{file}");
    }
}

/// `ArchiveUnpacker.Unzip` in Nota reads the folders of ZIP files made on Windows.
#[test]
fn f2080_zip_packs_with_backslashes_keep_their_folders() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("kit-1.0\\Kick\\deep.wav", wav(7)),
        ("kit-1.0\\LICENSE", b"CC0".to_vec()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&bytes).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let folder = install(&base, &catalog(&base, "kit.zip", &bytes, Some("zip"))).unwrap();
    assert_eq!(fs::read(folder.join("Kick/deep.wav")).unwrap(), wav(7));
}

/// Files and folders below `root`, except the lock of the store.
fn left_in(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.extend(
                left_in(&entry.path())
                    .iter()
                    .map(|item| format!("{name}/{item}")),
            );
            found.push(format!("{name}/"));
        } else if name != ".lock" {
            found.push(name);
        }
    }
    found
}

#[test]
fn f2080_cut_off_or_damaged_zip_packs_install_nothing() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    // Stored, so that a changed byte of a file is a changed byte of the archive.
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in [
        ("kit-1.0/Kick/deep.wav", wav(7)),
        ("kit-1.0/LICENSE", b"CC0".to_vec()),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(&bytes).unwrap();
    }
    let whole = zip.finish().unwrap().into_inner();
    let find = |mark: &[u8]| whole.windows(mark.len()).position(|w| w == mark).unwrap();
    let damaged = |at: usize| {
        let mut copy = whole.clone();
        copy[at] ^= 0xff;
        copy
    };
    let directory = find(b"PK\x01\x02");
    for (case, bytes) in [
        ("not a ZIP archive", b"not an archive".repeat(8)),
        ("cut in half", whole[..whole.len() / 2].to_vec()),
        ("cut in the directory", whole[..directory + 8].to_vec()),
        (
            "cut before its last byte",
            whole[..whole.len() - 1].to_vec(),
        ),
        ("damaged local header", damaged(0)),
        ("damaged directory header", damaged(directory)),
        ("damaged end record", damaged(find(b"PK\x05\x06"))),
        // Past the audio header, so only the checksum can tell.
        ("damaged file data", damaged(find(b"WAVEfmt ") + 16)),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let catalog = catalog(&base, "kit.zip", &bytes, Some("zip"));
        let error = install(&base, &catalog).expect_err(case);
        assert!(
            matches!(error, Error::Zip(_) | Error::Io(_)),
            "{case}: {error}"
        );
        // The empty download folder may stay. No file and no staging folder may.
        let samples = left_in(&base.join("Samples"));
        assert!(
            samples.iter().all(|item| item == "Downloaded/"),
            "{case}: {samples:?}"
        );
        assert_eq!(left_in(&base.join("catalog")), [""; 0], "{case}");
    }
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let folder = install(&base, &catalog(&base, "kit.zip", &whole, Some("zip"))).unwrap();
    assert_eq!(fs::read(folder.join("Kick/deep.wav")).unwrap(), wav(7));
}

fn refused(tar: Tar) -> String {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let catalog = catalog(&base, "kit.tar.gz", &gz(&tar.done()), Some("tar"));
    install(&base, &catalog).unwrap_err().to_string()
}

/// The tar crate reads the long name of the next file into memory before NDMS sees it.
#[test]
fn f2080_the_names_in_a_tar_pack_cannot_fill_the_memory() {
    let zeros = vec![0; 2 << 20];
    let kinds = [
        EntryType::GNULongName,
        EntryType::GNULongLink,
        EntryType::XHeader,
    ];
    for kind in kinds {
        for tar in [
            Tar(tar::Builder::new(Vec::new())),
            pack(),
            // What was skipped before does not count for the names after it.
            pack().file("./skipped.bin", &zeros),
            pack().put("./folder/", EntryType::Directory, &zeros),
        ] {
            let error = refused(tar.put("name", kind, &zeros).file("./kit-1.0/b", b""));
            assert!(
                error.contains("An archive header exceeds its size limit"),
                "{error}"
            );
        }
    }

    let name = "long ".repeat(25) + "name.txt";
    let long = format!("./kit-1.0/{name}");
    let tar = pack()
        .file("./skipped.bin", &zeros)
        .put("name", EntryType::GNULongName, long.as_bytes())
        .file("short", b"long name");
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let catalog = catalog(&base, "kit.tar.gz", &gz(&tar.done()), Some("tar"));
    let folder = install(&base, &catalog).unwrap();
    assert_eq!(fs::read(folder.join(name)).unwrap(), b"long name");
}

/// The free space was compared with the declared size, so no more than that is written.
#[test]
fn f2080_a_pack_stops_at_its_declared_size() {
    let error = refused(pack().file("./kit-1.0/notes.txt", &[b' '; 64]).put(
        "./kit-1.0/later",
        EntryType::Symlink,
        b"",
    ));
    assert!(error.contains("expanded size does not match"), "{error}");
}
