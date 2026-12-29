// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const FILE: OFlags = OFlags::CLOEXEC
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::NOFOLLOW);
const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 16;

pub(super) struct Directory(File, PathBuf);

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or oversized Mosaic library",
    )
}

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let mut parts = path.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(invalid());
        }
        let mut dir = Self(
            fs::open("/", DIR, Mode::empty())?.into(),
            PathBuf::from("/"),
        );
        for (depth, part) in parts.enumerate() {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            if depth >= 64 {
                return Err(invalid());
            }
            dir = Self(
                fs::openat(&dir.0, name, DIR, Mode::empty())?.into(),
                dir.1.join(name),
            );
        }
        // The filesystem root is not a Mosaic library.
        if path == Path::new("/") {
            return Err(invalid());
        }
        Ok(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.1
    }

    fn same(&self, other: &Self) -> bool {
        self.0
            .metadata()
            .ok()
            .zip(other.0.metadata().ok())
            .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
    }

    pub(super) fn child(&self, name: &str) -> io::Result<Self> {
        Ok(Self(
            fs::openat(&self.0, name, DIR, Mode::empty())?.into(),
            self.1.join(name),
        ))
    }

    pub(super) fn ensure_child(&self, name: &str) -> io::Result<Self> {
        match fs::mkdirat(&self.0, name, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => self.child(name),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn entries(&self, budget: &mut usize) -> io::Result<Vec<(String, FileType)>> {
        let mut names = Vec::new();
        for binding in Dir::read_from(&self.0)? {
            let entry = binding?;
            let name = match entry.file_name().to_str() {
                Ok("." | "..") => continue,
                Ok(name) => name,
                Err(_) => {
                    *budget = budget.checked_sub(1).ok_or_else(invalid)?;
                    continue;
                }
            };
            *budget = budget.checked_sub(1).ok_or_else(invalid)?;
            if !ndms_mcp::valid_mosaic_sample_path(name) {
                continue;
            }
            let stat = fs::statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            if kind == FileType::Directory || (kind == FileType::RegularFile && stat.st_nlink == 1)
            {
                names.push((name.to_owned(), kind));
            }
        }
        names.sort_by_cached_key(|(name, _)| (name.to_lowercase(), name.clone()));
        Ok(names)
    }

    pub(super) fn files(
        &self,
        cancelled: &impl Fn() -> bool,
        budget: &mut usize,
    ) -> io::Result<Vec<String>> {
        let mut files = Vec::new();
        self.walk("", 0, &mut files, cancelled, budget)?;
        Ok(files)
    }

    fn walk(
        &self,
        prefix: &str,
        depth: usize,
        files: &mut Vec<String>,
        cancelled: &impl Fn() -> bool,
        budget: &mut usize,
    ) -> io::Result<()> {
        if depth >= MAX_DEPTH || cancelled() {
            return Err(invalid());
        }
        for (name, kind) in self.entries(budget)? {
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if kind == FileType::Directory {
                self.child(&name)?
                    .walk(&path, depth + 1, files, cancelled, budget)?;
            } else if ndms_mcp::valid_mosaic_sample_path(&path) {
                files.push(path);
            }
        }
        Ok(())
    }

    pub(super) fn file(&self, relative: &str, max_bytes: u64) -> io::Result<File> {
        if !ndms_mcp::valid_mosaic_sample_path(relative) {
            return Err(invalid());
        }
        let mut parts = relative.split('/').peekable();
        let mut directory = self.0.try_clone()?;
        while let Some(name) = parts.next() {
            if parts.peek().is_some() {
                directory = fs::openat(&directory, name, DIR, Mode::empty())?.into();
                continue;
            }
            return regular_file(&directory, name, max_bytes);
        }
        Err(invalid())
    }

    pub(super) fn marker(&self, name: &str, max_bytes: u64) -> io::Result<String> {
        debug_assert!(matches!(name, ".nota-pack" | ".nota-mosaic"));
        text(regular_file(&self.0, name, max_bytes)?, max_bytes)
    }

    pub(super) fn put_new(&self, name: &str, bytes: &[u8]) -> io::Result<bool> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temp = format!(
            ".ndms-mosaic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut file = File::from(fs::openat(
            &self.0,
            &temp,
            FILE | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?);
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            match fs::linkat(&self.0, &temp, &self.0, name, AtFlags::empty()) {
                Ok(()) => Ok(true),
                Err(rustix::io::Errno::EXIST) => Ok(false),
                Err(error) => Err(error.into()),
            }
        })();
        let _ = fs::unlinkat(&self.0, &temp, AtFlags::empty());
        result
    }
}

pub(super) struct StagedDirectory {
    parent: Arc<Directory>,
    directory: Directory,
    name: String,
    final_name: String,
    files: Vec<(String, std::fs::Metadata)>,
    keep: bool,
}

impl StagedDirectory {
    pub(super) fn create(parent: Arc<Directory>, final_name: String) -> io::Result<Self> {
        if !ndms_mcp::valid_mosaic_label(&final_name) {
            return Err(invalid());
        }
        let name = format!(".ndms-mosaic-{final_name}");
        fs::mkdirat(&parent.0, &name, Mode::from_raw_mode(0o700))?;
        let directory = parent.child(&name)?;
        Ok(Self {
            parent,
            directory,
            name,
            final_name,
            files: Vec::new(),
            keep: false,
        })
    }

    pub(super) fn write_new(
        &mut self,
        name: String,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        if !ndms_mcp::valid_mosaic_sample_path(&name) || name.contains('/') {
            return Err(invalid());
        }
        let mut file = File::from(fs::openat(
            &self.directory.0,
            &name,
            FILE | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?);
        self.files.push((name, file.metadata()?));
        write(&mut file)?;
        file.sync_all()?;
        self.files.last_mut().unwrap().1 = file.metadata()?;
        Ok(())
    }

    pub(super) fn publish(&mut self) -> io::Result<()> {
        if !Directory::open(self.parent.path())?.same(&self.parent)
            || !self.parent.child(&self.name)?.same(&self.directory)
        {
            return Err(invalid());
        }
        // A script can wait for owner confirmation after the files have been written.
        let mut remaining = self.files.len();
        if self.directory.entries(&mut remaining)?.len() != self.files.len() {
            return Err(invalid());
        }
        for (name, written) in &self.files {
            let current = regular_file(&self.directory.0, name, written.len())?.metadata()?;
            if current.dev() != written.dev()
                || current.ino() != written.ino()
                || current.len() != written.len()
                || current.mtime() != written.mtime()
                || current.mtime_nsec() != written.mtime_nsec()
                || current.ctime() != written.ctime()
                || current.ctime_nsec() != written.ctime_nsec()
            {
                return Err(invalid());
            }
        }
        self.directory.0.sync_all()?;
        #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
        {
            fs::renameat_with(
                &self.parent.0,
                &self.name,
                &self.parent.0,
                &self.final_name,
                fs::RenameFlags::NOREPLACE,
            )?;
            self.name.clone_from(&self.final_name);
            self.parent.0.sync_all()
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Exclusive directory publication is unavailable",
        ))
    }

    pub(super) fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for StagedDirectory {
    fn drop(&mut self) {
        if self.keep
            || !self
                .parent
                .child(&self.name)
                .is_ok_and(|candidate| candidate.same(&self.directory))
        {
            return;
        }
        for (file, original) in &self.files {
            // Rollback must not require read permission or exclusive access to the inode.
            #[allow(
                clippy::unnecessary_cast,
                reason = "dev_t and ino_t widths vary by platform"
            )]
            if fs::statat(&self.directory.0, file, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                stat.st_dev as u64 == original.dev() && stat.st_ino as u64 == original.ino()
            }) {
                let _ = fs::unlinkat(&self.directory.0, file, AtFlags::empty());
            }
        }
        let _ = fs::unlinkat(&self.parent.0, &self.name, AtFlags::REMOVEDIR);
    }
}

fn regular_file(directory: &File, name: &str, max_bytes: u64) -> io::Result<File> {
    let stat = fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(invalid());
    }
    let file = File::from(fs::openat(
        directory,
        name,
        FILE | OFlags::RDONLY,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > max_bytes {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn text(file: File, max_bytes: u64) -> io::Result<String> {
    String::from_utf8(bytes(file, max_bytes)?).map_err(|_| invalid())
}

pub(super) fn bytes(file: File, max_bytes: u64) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut content)?;
    if content.len() as u64 > max_bytes {
        return Err(invalid());
    }
    Ok(content)
}

pub(super) const SCAN_BUDGET: usize = MAX_ENTRIES;

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
#[test]
fn rollback_keeps_a_replacement_file_in_a_published_collection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let parent = Arc::new(Directory::open(&root).unwrap());
    let mut staged = StagedDirectory::create(parent, "Keys".to_owned()).unwrap();
    for name in ["C.wav", "D.wav"] {
        staged
            .write_new(name.to_owned(), |f| f.write_all(b"original"))
            .unwrap();
    }
    staged.publish().unwrap();
    let replacement = root.join("replacement");
    std::fs::write(&replacement, b"owner").unwrap();
    std::fs::rename(&replacement, root.join("Keys/C.wav")).unwrap();
    drop(staged);
    assert_eq!(std::fs::read(root.join("Keys/C.wav")).unwrap(), b"owner");
    assert!(!root.join("Keys/D.wav").exists());
}

#[test]
fn rollback_removes_only_our_links_even_if_read_permissions_change() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let parent = Arc::new(Directory::open(&root).unwrap());
    let mut staged = StagedDirectory::create(parent, "Keys".to_owned()).unwrap();
    let dir = root.join(&staged.name);
    for name in ["C.wav", "D.wav"] {
        staged
            .write_new(name.to_owned(), |f| f.write_all(b"original"))
            .unwrap();
    }
    std::fs::set_permissions(dir.join("C.wav"), std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::hard_link(dir.join("D.wav"), root.join("keep.wav")).unwrap();
    assert!(staged.publish().is_err());
    drop(staged);
    assert!(!dir.exists());
    assert_eq!(std::fs::read(root.join("keep.wav")).unwrap(), b"original");
}
