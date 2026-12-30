// SPDX-License-Identifier: AGPL-3.0-only

//! Nota refuses a pack before its download when the disk cannot hold it (SampleStore.cs 149).

use std::path::Path;

use crate::{Error, Package};

/// The archive is unpacked beside itself. Its contents get 5 % headroom.
pub(super) fn check(package: &Package, folder: &Path) -> Result<(), Error> {
    let asset = package.asset.as_ref().ok_or(Error::Unavailable)?;
    let contents = asset.unpacked_size + asset.unpacked_size / 20;
    let needed = asset.size.saturating_add(contents);
    match free_bytes(folder) {
        Some(free) if free < needed => Err(Error::Space {
            name: package.name.clone(),
            needed,
            free,
        }),
        // A disk that does not tell is not refused.
        _ => Ok(()),
    }
}

/// As Nota writes a size: whole megabytes, and gigabytes with one digit.
pub fn readable_size(bytes: u64) -> String {
    const MEGABYTE: f64 = (1u64 << 20) as f64;
    let megabytes = bytes as f64 / MEGABYTE;
    if bytes >= 1 << 30 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else {
        format!("{megabytes:.0} MB")
    }
}

fn free_bytes(folder: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(free) = tests::FREE.get() {
        return Some(free);
    }
    free_space(folder)
}

/// The free bytes of the disk of a folder. None where the system does not tell.
#[cfg(unix)]
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt as _};
    let path = CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut disk = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is a C string, and the call fills the structure when it returns zero.
    let disk = unsafe {
        if libc::statvfs(path.as_ptr(), disk.as_mut_ptr()) != 0 {
            return None;
        }
        disk.assume_init()
    };
    if disk.f_blocks == 0 {
        // Some file systems answer without knowing.
        return None;
    }
    // The widths of these counts differ between Unix systems.
    #[allow(clippy::unnecessary_cast)]
    Some((disk.f_bavail as u64).saturating_mul(disk.f_frsize as u64))
}

/// The free bytes of the disk of a folder. None where the system does not tell.
#[cfg(windows)]
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::{os::windows::ffi::OsStrExt as _, ptr::null_mut};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            folder: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends with zero, the count outlives the call, and null counts are allowed.
    let known = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) };
    (known != 0).then_some(free)
}

/// Not known on this system.
#[cfg(not(any(unix, windows)))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, fs};

    use serde_json::json;

    use super::*;
    use crate::{Cancellation, Catalog, Key, Kind, Source, Store, sha256};

    thread_local! {
        pub(super) static FREE: Cell<Option<u64>> = const { Cell::new(None) };
    }

    const UNPACKED: u64 = 4000;

    #[test]
    fn f2080_a_pack_that_does_not_fit_is_refused_before_its_download() {
        let folder = tempfile::tempdir().unwrap();
        let mut archive = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(44);
        header.set_mode(0o644);
        let sound = [
            b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".as_slice(),
            b"\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\0\0\0\0",
        ]
        .concat();
        archive
            .append_data(&mut header, "kick.wav", sound.as_slice())
            .unwrap();
        let archive = archive.into_inner().unwrap();
        let file = folder.path().join("kit.tar");
        fs::write(&file, &archive).unwrap();
        let index = json!({"schema": 1, "packs": [{
            "id": "kit", "name": "Kit", "author": "Test", "license": "CC0-1.0",
            "source": "synthetic", "kind": "one-shots", "description": "Synthetic",
            "versions": [{"version": "1.0", "asset": {
                "url": "kit.tar", "sha256": sha256(&archive), "size": archive.len(), "files": 1,
                "unpackedSize": UNPACKED, "formats": ["wav"], "archive": "tar"
            }}]
        }]});
        let path = folder.path().join("index.json");
        fs::write(&path, index.to_string()).unwrap();
        let catalog = Source::file(&path).unwrap();
        let catalog = Catalog::load(catalog, &Cancellation::default()).unwrap();
        let samples = folder.path().join("Samples");
        fs::create_dir(&samples).unwrap();
        let mut store = Store::new(folder.path().join("catalog"));
        store.set_sample_folder(Some(&samples));
        let install = |store: &Store| {
            let key = Key {
                kind: Kind::SamplePack,
                id: "kit".into(),
            };
            let plan = store.plan_desktop_install(&catalog, &[key]).unwrap();
            let typed = plan.confirmation();
            let mut started = false;
            let done = store.apply(plan, typed, &Cancellation::default(), |_| started = true);
            (done, started)
        };
        let needed = archive.len() as u64 + UNPACKED + UNPACKED / 20;
        FREE.set(Some(needed - 1));
        let (refused, started) = install(&store);
        let Err(error @ Error::Space { .. }) = refused else {
            panic!("{refused:?}");
        };
        assert!(!started);
        assert_eq!(
            error.to_string(),
            "Kit needs 0 MB of free space in your Samples folder, which has 0 MB."
        );
        assert!(store.installed().unwrap().is_empty());
        let left = fs::read_dir(&samples).unwrap().flatten();
        let left = left.flat_map(|entry| fs::read_dir(entry.path()).unwrap());
        assert_eq!(left.count(), 0);

        // Without a Samples folder the pack goes to the catalog, on a disk like any other.
        let plain = Store::new(folder.path().join("plain"));
        assert!(matches!(install(&plain), (Err(Error::Space { .. }), false)));

        FREE.set(Some(needed));
        assert_eq!(install(&plain).0.unwrap().len(), 1);
        assert_eq!(install(&store).0.unwrap().len(), 1);
        FREE.set(None);
        assert!(free_space(&samples).is_some_and(|free| free > 0));
        assert!(free_space(&samples.join("missing")).is_none());
        assert_eq!(readable_size(1536 << 20), "1.5 GB");
        assert_eq!(readable_size(700 << 20), "700 MB");
    }
}
