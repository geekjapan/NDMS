// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from the weak sample cache in MosaicProgram.h at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::fs::Metadata;
use std::sync::{Mutex, Weak};

use super::*;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Identity {
    Staged([u8; 32]),
    #[cfg(unix)]
    File(u64, u64, i64, i64),
    #[cfg(not(unix))]
    File(Option<SystemTime>),
}

impl Identity {
    pub(super) fn disk(meta: &Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self::File(meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
        }
        #[cfg(not(unix))]
        Self::File(meta.created().ok())
    }
}

type Sample = (Arc<Audio>, u16);

struct Entry {
    audio: Weak<Audio>,
    channels: u16,
    frames: usize,
}

struct Cache {
    entries: BTreeMap<MosaicSourceKey, Entry>,
    frames: usize,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    entries: BTreeMap::new(),
    frames: 0,
});

impl Cache {
    fn get(&mut self, key: &MosaicSourceKey) -> Option<Sample> {
        let entry = self.entries.get(key)?;
        if let Some(audio) = entry.audio.upgrade() {
            return Some((audio, entry.channels));
        }
        self.frames -= entry.frames;
        self.entries.remove(key);
        None
    }

    fn remember(&mut self, key: &MosaicSourceKey, sample: Sample) -> Sample {
        if let Some(live) = self.get(key) {
            return live;
        }
        let frames = sample.0.frames.len();
        if self.entries.len() == MAX_FILES || self.frames + frames > MAX_MOSAIC_PCM_FRAMES {
            self.entries.retain(|_, entry| {
                if entry.audio.strong_count() == 0 {
                    self.frames -= entry.frames;
                    return false;
                }
                true
            });
        }
        if self.entries.len() < MAX_FILES && self.frames + frames <= MAX_MOSAIC_PCM_FRAMES {
            self.frames += frames;
            self.entries.insert(
                key.clone(),
                Entry {
                    audio: Arc::downgrade(&sample.0),
                    channels: sample.1,
                    frames,
                },
            );
        }
        sample
    }
}

impl MosaicSourceKey {
    pub(super) fn verify(&self, meta: Metadata) -> Result<(), InstrumentError> {
        if meta.len() != self.disk_bytes
            || meta.modified().ok() != self.modified
            || Identity::disk(&meta) != self.identity
        {
            return Err(InstrumentError::Invalid(
                "Mosaic source changed during loading",
            ));
        }
        Ok(())
    }

    pub(super) fn cached(&self) -> Option<Sample> {
        self.modified?;
        CACHE.lock().unwrap().get(self)
    }

    pub(super) fn remember(&self, sample: Sample) -> Sample {
        if self.modified.is_none() {
            return sample;
        }
        CACHE.lock().unwrap().remember(self, sample)
    }
}
