// SPDX-License-Identifier: AGPL-3.0-only

//! Paired devices kept in the settings folder, in files only the user can open.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

use ndms_remote::{RemoteHub, TrustedDevice, trust};
use ndms_storage::private;

const FOLDER: &str = "remote";
const LIST: &str = "devices.json";
const KEY: &str = "devices.key";
const MAX_LIST: u64 = 256 * 1024;

#[derive(Default)]
pub(super) struct Trust {
    root: Option<PathBuf>,
    store: Option<Store>,
    revision: u64,
    note: Option<String>,
}

impl Trust {
    pub(super) fn new(root: Option<&Path>) -> Self {
        Self {
            root: root.map(Path::to_owned),
            ..Self::default()
        }
    }

    pub(super) fn remembers(&self) -> bool {
        self.store.is_some()
    }

    /// Why devices are not kept, or what happened to the ones that were.
    pub(super) fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Give the saved devices to a stopped hub. Files are only made when `create` is set.
    /// Returns whether to go on, which is false while another NDMS holds the files.
    pub(super) fn open(&mut self, hub: &RemoteHub, create: bool) -> bool {
        let Some(root) = self.root.as_ref().filter(|_| self.store.is_none()) else {
            return true;
        };
        match Store::open(root, create) {
            Ok(None) => {}
            Ok(Some((store, verified))) => {
                self.note = (!verified).then(|| {
                    "The saved clients could not be verified and were not loaded. Pair them again."
                        .into()
                });
                self.store = Some(store);
                self.attach(hub);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.note = Some(
                    "Another NDMS is using the saved clients. Clients paired here are \
                     forgotten when this one closes."
                        .into(),
                );
                return false;
            }
            Err(error) => {
                self.note = Some(format!(
                    "Clients are forgotten when NDMS closes, because its settings folder is not \
                     usable for them · {}.",
                    error.kind()
                ));
            }
        }
        true
    }

    /// Continue with the same devices on a new hub.
    pub(super) fn attach(&mut self, hub: &RemoteHub) {
        if let Some(store) = &self.store {
            self.revision = hub.trust_revision();
            hub.remember(store.saved.clone());
        }
    }

    pub(super) fn save(&mut self, hub: &RemoteHub) {
        let Some(store) = &mut self.store else {
            return;
        };
        let revision = hub.trust_revision();
        if self.revision == revision {
            return;
        }
        self.revision = revision;
        self.note = store.save(hub.trusted()).err().map(|error| {
            format!(
                "Could not save the paired clients. Changes last until NDMS closes · {}.",
                error.kind()
            )
        });
    }
}

pub(super) struct Store {
    folder: PathBuf,
    /// Locked while open, so a second NDMS cannot write back a device this one revoked.
    key_file: File,
    key: trust::Key,
    pub(super) saved: Vec<TrustedDevice>,
}

impl Store {
    /// `None` when nothing was saved here before. The flag is false for a list that this
    /// folder's key did not sign.
    pub(super) fn open(root: &Path, create: bool) -> io::Result<Option<(Self, bool)>> {
        let folder = root.join(FOLDER);
        if !folder.try_exists()? {
            if !create {
                return Ok(None);
            }
            fs::create_dir_all(root)?;
            private::create_dir(&folder)?;
        }
        private::verify_directory(&folder)?;
        let folder = fs::canonicalize(folder)?;

        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        let mut key_file = open_private(&mut options, &folder.join(KEY))?;
        key_file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
            TryLockError::Error(error) => error,
        })?;
        let mut bytes = Vec::new();
        (&mut key_file).take(64).read_to_end(&mut bytes)?;
        let known = trust::Key::from_bytes(&bytes);
        let mut store = Self {
            folder,
            key_file,
            key: known.map_or_else(trust::Key::generate, Ok)?,
            saved: Vec::new(),
        };
        if store.key.as_bytes() != bytes {
            store.write_key()?;
        }
        let list = store.read_list()?;
        let verified = list.is_some();
        store.saved = list.unwrap_or_default();
        Ok(Some((store, verified)))
    }

    fn read_list(&self) -> io::Result<Option<Vec<TrustedDevice>>> {
        let path = self.folder.join(LIST);
        let file = match open_private(OpenOptions::new().read(true), &path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(Vec::new())),
            Err(_) => return Ok(None),
        };
        let mut bytes = Vec::new();
        file.take(MAX_LIST).read_to_end(&mut bytes)?;
        Ok(trust::read(&bytes, &self.key, &self.name()))
    }

    pub(super) fn save(&mut self, devices: Vec<TrustedDevice>) -> io::Result<()> {
        let removed = |old: &TrustedDevice| !devices.iter().any(|new| new.same_token(old));
        if self.saved.iter().any(removed) {
            // The new key goes first. An older copy of the list cannot bring the device back,
            // and stopping between the two writes forgets every device instead of keeping it.
            self.key = trust::Key::generate()?;
            self.write_key()?;
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.folder)?;
        private::verify(file.as_file())?;
        file.write_all(&trust::write(&devices, &self.key, &self.name())?)?;
        file.as_file().sync_all()?;
        file.persist(self.folder.join(LIST))?;
        self.saved = devices;
        Ok(())
    }

    fn write_key(&mut self) -> io::Result<()> {
        self.key_file.rewind()?;
        self.key_file.write_all(self.key.as_bytes())?;
        self.key_file.set_len(self.key.as_bytes().len() as u64)?;
        self.key_file.sync_all()
    }

    fn name(&self) -> String {
        self.folder.to_string_lossy().into_owned()
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // A child process can hold a copy of the file for a moment. The lock ends here anyway.
        let _ = self.key_file.unlock();
    }
}

/// Open a file that is not a link and that other users cannot open.
fn open_private(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        options.mode(0o600).custom_flags(flags.bits() as i32);
    }
    let file = options.open(path)?;
    private::verify(&file)?;
    Ok(file)
}
