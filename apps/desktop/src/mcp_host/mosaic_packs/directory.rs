// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub(super) use unix::{Directory, StagedDirectory};
#[cfg(windows)]
pub(super) use windows::{Directory, StagedDirectory};

pub(super) const SCAN_BUDGET: usize = 4096;
const MAX_DEPTH: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileType {
    Directory,
    RegularFile,
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or oversized Mosaic library",
    )
}

fn temporary_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(".ndms-mosaic-{}-{number}", std::process::id())
}

impl Directory {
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

    pub(super) fn marker(&self, name: &str, max_bytes: u64) -> io::Result<String> {
        debug_assert!(matches!(name, ".nota-pack" | ".nota-mosaic"));
        text(self.regular(name, max_bytes)?, max_bytes)
    }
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

#[cfg(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    windows
))]
#[test]
fn rollback_keeps_a_replacement_file_in_a_published_collection() {
    use std::{io::Write, sync::Arc};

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
