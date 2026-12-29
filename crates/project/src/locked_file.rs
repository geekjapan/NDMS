// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{File, TryLockError};
use std::ops::Deref;

/// An open file whose advisory lock ends when this value drops.
///
/// Closing the file alone isn't enough. A process launched meanwhile shares the open file until
/// exec, and the lock would stay with that copy.
#[derive(Debug)]
pub struct LockedFile(File);

impl LockedFile {
    /// Lock the file exclusively, or fail at once if another holder has it.
    pub fn try_exclusive(file: File) -> Result<Self, TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }

    /// Share the lock with other readers, or fail at once if a writer has it.
    pub fn try_shared(file: File) -> Result<Self, TryLockError> {
        file.try_lock_shared()?;
        Ok(Self(file))
    }
}

impl Deref for LockedFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_lock_releases_it_while_another_process_inherits_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("lock");
        File::create(&path).unwrap();
        let open = || File::open(&path).unwrap();
        for lock in [LockedFile::try_exclusive, LockedFile::try_shared] {
            let held = lock(open()).unwrap();
            // A duplicate models the open file that a forked child shares until exec.
            let inherited = held.try_clone().unwrap();
            assert!(matches!(
                LockedFile::try_exclusive(open()),
                Err(TryLockError::WouldBlock)
            ));
            drop(held);
            LockedFile::try_exclusive(open()).unwrap();
            drop(inherited);
        }
    }
}
