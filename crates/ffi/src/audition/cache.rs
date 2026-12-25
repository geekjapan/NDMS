// SPDX-License-Identifier: AGPL-3.0-only
// Preset audition LRU and scope ABI follow AudioSessionManager.cpp at Nota ea4778c2.

use std::{
    collections::VecDeque,
    ffi::{CStr, c_char},
    sync::Arc,
};

use ndms_media::Audio;

use crate::{NotaEngine, NotaResult, access, guarded};

use super::{NotaAudition, lookup};

const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 96 * 1024 * 1024;
const SCOPE_FRAMES: usize = 4096;

#[derive(Default)]
pub(crate) struct AuditionCache {
    entries: VecDeque<(Box<[u8]>, Arc<Audio>)>,
}

impl AuditionCache {
    fn store(&mut self, key: &[u8], audio: Arc<Audio>) {
        if key.is_empty() || audio.frames.is_empty() {
            return;
        }
        if let Some(index) = self.index(key) {
            self.entries.remove(index);
        }
        self.entries.push_front((key.into(), audio));
        let mut bytes = 0;
        let keep = self
            .entries
            .iter()
            .take(MAX_ENTRIES)
            .enumerate()
            .take_while(|(index, (_, audio))| {
                bytes += audio.frames.len() * size_of::<[f32; 2]>();
                *index == 0 || bytes <= MAX_BYTES
            })
            .count();
        self.entries.truncate(keep);
    }

    fn index(&self, key: &[u8]) -> Option<usize> {
        self.entries
            .iter()
            .position(|(name, _)| name.as_ref() == key)
    }

    fn refresh(&mut self, key: &[u8]) -> Option<Arc<Audio>> {
        let entry = self.entries.remove(self.index(key)?)?;
        let audio = Arc::clone(&entry.1);
        self.entries.push_front(entry);
        Some(audio)
    }
}

/// # Safety
/// A non-null key must point to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audition_store(
    engine: *mut NotaEngine,
    rig: *const NotaAudition,
    key: *const c_char,
) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        if key.is_null() {
            return NotaResult::InvalidArg;
        }
        let Some(handle) = lookup(rig) else {
            return NotaResult::InvalidArg;
        };
        let Ok(rig) = handle.rig.lock() else {
            return NotaResult::Unknown;
        };
        let audio = rig.rendered.clone();
        drop(rig);
        let key = unsafe { CStr::from_ptr(key) }.to_bytes();
        access(
            engine,
            NotaResult::InvalidArg,
            NotaResult::Unknown,
            |engine| {
                if let Some(audio) = audio {
                    engine.audition_cache.store(key, audio);
                }
                NotaResult::Ok
            },
        )
    })
}

/// # Safety
/// A non-null key must point to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_audition_cached(
    engine: *const NotaEngine,
    key: *const c_char,
) -> i32 {
    if key.is_null() {
        return 0;
    }
    let key = unsafe { CStr::from_ptr(key) }.to_bytes();
    access(engine, 0, 0, |engine| {
        i32::from(engine.audition_cache.index(key).is_some())
    })
}

/// # Safety
/// A non-null key must point to a readable NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_cached_at(
    engine: *mut NotaEngine,
    key: *const c_char,
    start_seconds: f64,
) -> i32 {
    if key.is_null() || !start_seconds.is_finite() {
        return 0;
    }
    let key = unsafe { CStr::from_ptr(key) }.to_bytes();
    access(engine, 0, 0, |engine| {
        let Some(audio) = engine.audition_cache.refresh(key) else {
            return 0;
        };
        i32::from(
            engine
                .runtime
                .play_cached_audio(audio, start_seconds.max(0.0)),
        )
    })
}

/// # Safety
/// A non-null output must point to at least min(n, 4096) writable, aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_preview_scope(
    engine: *const NotaEngine,
    out: *mut f32,
    n: i32,
) -> i32 {
    let count = n.max(0) as usize;
    let count = count.min(SCOPE_FRAMES);
    if count == 0 || out.is_null() || !out.is_aligned() {
        return 0;
    }
    access(engine, 0, 0, |engine| {
        let mut samples = [0.0; SCOPE_FRAMES];
        let written = engine.runtime.preview_scope(&mut samples[..count]);
        unsafe { out.copy_from_nonoverlapping(samples.as_ptr(), written) };
        written as i32
    })
}
