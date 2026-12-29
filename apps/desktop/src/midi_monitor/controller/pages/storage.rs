// SPDX-License-Identifier: AGPL-3.0-only
// DevicePagesFile format adapted from Nota DAW Team and contributors.

use super::*;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

const FILE: &str = "devicepages.json";
const KEY: &str = "midi-controller-device-pages";
const LIMIT: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: u32,
    types: Layouts,
}

fn valid(layout: &Layouts) -> bool {
    layout.values().all(|pages| {
        !pages.is_empty() && pages.len() <= 1024 && pages.iter().all(|p| p.params.len() <= 8)
    })
}

fn read(root: &Path) -> io::Result<Option<Vec<u8>>> {
    if root.as_os_str().is_empty() {
        return Ok(None);
    }
    if root.canonicalize()? != root {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let path = root.join(FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() => {}
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = File::open(&path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

impl Store {
    pub(in crate::midi_monitor::controller) fn load(
        &mut self,
        storage: Option<&dyn eframe::Storage>,
    ) {
        Arc::make_mut(&mut self.layout).global = storage
            .and_then(|s| eframe::get_value(s, KEY))
            .filter(valid)
            .unwrap_or_default();
    }
    pub(in crate::midi_monitor::controller) fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, KEY, &self.layout.global);
    }
    pub(in crate::midi_monitor::controller) fn open(&mut self, session: Option<&ProjectSession>) {
        let layout = Arc::make_mut(&mut self.layout);
        layout.project.clear();
        self.source = None;
        self.blocked = false;
        let Some(session) = session else { return };
        match read(session.document().root()) {
            Ok(None) => {}
            Ok(Some(bytes)) => {
                if let Ok(doc) = serde_json::from_slice::<Document>(&bytes)
                    && doc.format == 1
                    && valid(&doc.types)
                {
                    self.source = Some(bytes);
                    layout.project = doc.types;
                } else {
                    self.blocked = true;
                }
            }
            Err(_) => self.blocked = true,
        }
    }

    pub(in crate::midi_monitor::controller) fn project_saved(
        &mut self,
        session: &ProjectSession,
    ) -> io::Result<()> {
        let root = session.document().root();
        if root.as_os_str().is_empty() || self.blocked {
            return Ok(());
        }
        let mut types = self.layout.project.clone();
        if !self.layout.global.is_empty() {
            for device in session.device_order() {
                if let Some((_, kind, code)) = session.song_midi_device(device)
                    && let Some(key) = type_key(kind, code)
                    && let Some(layout) = self.layout.global.get(&key)
                {
                    types.entry(key).or_insert_with(|| layout.clone());
                }
            }
        }
        if let Some(source) = &self.source {
            if serde_json::from_slice::<Document>(source)?.types == types {
                return Ok(());
            }
        } else if types.is_empty() {
            return Ok(());
        }
        if read(root)? != self.source {
            return Err(io::Error::other("Device pages changed on disk."));
        }
        if types.is_empty() {
            std::fs::remove_file(root.join(FILE))?;
            self.source = None;
            return Ok(());
        }
        let bytes = serde_json::to_vec(&Document { format: 1, types })?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut temp = tempfile::NamedTempFile::new_in(root)?;
        std::io::Write::write_all(&mut temp, &bytes)?;
        ndms_storage::sync_staged_entry(temp.as_file())?;
        if read(root)? != self.source {
            return Err(io::Error::other("Device pages changed on disk."));
        }
        if self.source.is_some() {
            temp.persist(root.join(FILE))?;
        } else {
            temp.persist_noclobber(root.join(FILE))?;
        }
        self.source = Some(bytes);
        Ok(())
    }
}
