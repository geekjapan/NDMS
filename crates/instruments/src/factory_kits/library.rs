// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// Adapted from KitLibrary.cs and WavWriter.cs at ea4778c2.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_media::Audio;

use super::{Kit, factory_kits};

const RENDERER_VERSION: u32 = 2;
const MAX_WAV: u64 = 8 * 1024 * 1024;

static ACTIVE: OnceLock<KitLibrary> = OnceLock::new();

/// Factory one-shots in the application's data directory. Construction does no I/O.
pub struct KitLibrary {
    root: PathBuf,
    kits: Vec<KitFiles<'static>>,
}

impl KitLibrary {
    pub fn new(state: &Path) -> Self {
        let root = state.join("kits");
        let kits = factory_kits()
            .iter()
            .map(|kit| KitFiles::new(&root, kit))
            .collect();
        Self { root, kits }
    }

    /// Share one data directory with this process's preview and session workers.
    pub fn install(state: &Path) -> io::Result<&'static Self> {
        if state.as_os_str().is_empty() {
            return Err(invalid());
        }
        fs::create_dir_all(state)?;
        let state = state.canonicalize()?;
        let library = ACTIVE.get_or_init(|| Self::new(&state));
        if library.root != state.join("kits") {
            return Err(io::Error::other("factory library already configured"));
        }
        Ok(library)
    }

    pub fn active() -> Option<&'static Self> {
        ACTIVE.get()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Match a published WAV by its exact path without scanning the filesystem.
    pub fn contains_pad(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
            && self.kits.iter().any(|files| {
                Some(files.directory()) == path.parent()
                    && files.ready.get().is_some()
                    && files.paths.iter().any(|pad| pad == path)
            })
    }

    pub fn kit(&self, id: &str) -> Option<&KitFiles<'static>> {
        self.kits.iter().find(|files| files.kit.id == id)
    }

    pub fn kits(&self) -> &[KitFiles<'static>] {
        &self.kits
    }
}

impl Kit {
    /// Only catalog recipes can take audio from the active library.
    pub fn files(&self) -> Option<&'static KitFiles<'static>> {
        KitLibrary::active()?
            .kit(&self.id)
            .filter(|files| std::ptr::eq(files.kit, self))
    }

    /// Load a Drum Rack or Rhythm pad on a worker, preserving PCM24 when synthesizing.
    pub fn load_pcm24_pad(&self, index: usize) -> Option<(Audio, u16)> {
        if let Some(pad) = self.files().and_then(|files| files.read(index)) {
            return Some(pad);
        }
        let (mut audio, channels) = self.render_pad(index)?;
        for sample in audio.frames.iter_mut().flatten() {
            *sample = pcm24(*sample) as f32 / 8_388_608.;
        }
        Some((audio, channels))
    }
}

/// One immutable recipe revision. Readers never wait on the writer's file lock.
pub struct KitFiles<'a> {
    kit: &'a Kit,
    directory: PathBuf,
    paths: Vec<PathBuf>,
    ready: OnceLock<Vec<u64>>,
}

impl<'a> KitFiles<'a> {
    fn new(root: &Path, kit: &'a Kit) -> Self {
        let recipe = format!("{}|{}|{}|{:?}", kit.id, kit.swing, kit.humanize, kit.pads);
        let version = format!(
            "v{RENDERER_VERSION}-{:016x}",
            fingerprint(recipe.as_bytes())
        );
        let directory = root.join(&kit.id).join(version);
        let paths = kit
            .pads
            .iter()
            .enumerate()
            .map(|(index, pad)| {
                let name = pad
                    .name
                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "-");
                directory.join(format!("{:02} {name}.wav", index + 1))
            })
            .collect();
        Self {
            kit,
            directory,
            paths,
            ready: OnceLock::new(),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn is_ready(&self) -> bool {
        self.ready.get().is_some()
    }

    /// A path published by a successful ensure, without any filesystem access.
    pub fn path(&self, index: usize) -> Option<&Path> {
        self.ready.get()?;
        self.paths.get(index).map(PathBuf::as_path)
    }

    /// Read a verified factory WAV on a worker. Missing or edited files are cache misses.
    pub fn read(&self, index: usize) -> Option<(Audio, u16)> {
        let path = self.path(index)?;
        self.check_directories().ok()?;
        if self.stamp().ok()? != *self.ready.get()? {
            return None;
        }
        let bytes = read_file(path, MAX_WAV).ok()?;
        if fingerprint(&bytes) != self.ready.get()?[index] {
            return None;
        }
        Audio::read_wav_bytes_with_decoded_limit(&bytes, 2 * MAX_WAV).ok()
    }

    fn directories(&self) -> [&Path; 3] {
        let parent = self.directory.parent().unwrap();
        [parent.parent().unwrap(), parent, &self.directory]
    }

    fn check_directories(&self) -> io::Result<()> {
        for dir in self.directories() {
            if !dir.symlink_metadata()?.is_dir() {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn stamp(&self) -> io::Result<Vec<u64>> {
        let bytes = read_file(&self.directory.join(".kit-stamp"), 4096)?;
        let (revision, hashes): (String, Vec<u64>) = serde_json::from_slice(&bytes)?;
        if self.directory.file_name() != Some(revision.as_ref()) || hashes.len() != self.paths.len()
        {
            return Err(invalid());
        }
        Ok(hashes)
    }

    /// Check the complete on-disk revision, including its WAV contents, on a worker.
    pub fn is_rendered(&self) -> bool {
        self.verified().is_some()
    }

    fn verified(&self) -> Option<Vec<u64>> {
        self.check_directories().ok()?;
        let hashes = self.stamp().ok()?;
        for (path, &expected) in self.paths.iter().zip(&hashes) {
            if fingerprint(&read_file(path, MAX_WAV).ok()?) != expected {
                return None;
            }
        }
        Some(hashes)
    }

    fn writer_lock(&self) -> io::Result<File> {
        for dir in self.directories() {
            fs::create_dir_all(dir)?;
            if !dir.symlink_metadata()?.is_dir() {
                return Err(invalid());
            }
        }
        let lock_path = self.directory.join(".lock");
        if lock_path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(invalid());
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock()?;
        Ok(lock)
    }

    /// Generate missing files on a worker and return the number of WAVs published.
    pub fn ensure(&self) -> io::Result<usize> {
        if let Some(hashes) = self.verified() {
            let _ = self.ready.set(hashes);
            return Ok(0);
        }
        let _lock = self.writer_lock()?;
        let mut rendered = Vec::new();
        let hashes = match self.stamp() {
            Ok(hashes) => hashes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                rendered = (0..self.paths.len()).map(|i| self.render(i)).collect();
                let hashes: Vec<_> = rendered.iter().map(|bytes| fingerprint(bytes)).collect();
                let revision = self.directory.file_name().unwrap().to_str().unwrap();
                let stamp = serde_json::to_vec(&(revision, &hashes))?;
                publish(&self.directory.join(".kit-stamp"), &stamp)?;
                hashes
            }
            Err(error) => return Err(error),
        };
        let mut written = 0;
        for (i, (path, &expected)) in self.paths.iter().zip(&hashes).enumerate() {
            match read_file(path, MAX_WAV) {
                Ok(bytes) if fingerprint(&bytes) == expected => continue,
                Ok(_) => return Err(invalid()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let bytes = rendered
                .get_mut(i)
                .map(std::mem::take)
                .unwrap_or_else(|| self.render(i));
            if fingerprint(&bytes) != expected {
                return Err(invalid());
            }
            publish(path, &bytes)?;
            written += 1;
        }
        let _ = self.ready.set(hashes);
        Ok(written)
    }

    fn render(&self, index: usize) -> Vec<u8> {
        let (audio, channels) = self.kit.render_pad(index).expect("catalog pad");
        let align = channels * 3;
        let size = audio.frames.len() as u32 * u32::from(align);
        let mut bytes = Vec::with_capacity(44 + size as usize);
        bytes.extend(b"RIFF");
        bytes.extend((36 + size).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(audio.sample_rate.to_le_bytes());
        bytes.extend((audio.sample_rate * u32::from(align)).to_le_bytes());
        bytes.extend(align.to_le_bytes());
        bytes.extend(24_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(size.to_le_bytes());
        for frame in audio.frames {
            for &sample in &frame[..usize::from(channels)] {
                bytes.extend_from_slice(&pcm24(sample).to_le_bytes()[..3]);
            }
        }
        bytes
    }
}

fn pcm24(sample: f32) -> i32 {
    (sample.clamp(-1., 1.) * 8_388_607.).round_ties_even() as i32
}

fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unexpected factory kit contents",
    )
}

fn read_file(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(invalid());
    }
    Ok(bytes)
}

fn publish(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".ndms-{}-{seq}.part", std::process::id()));
        match File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = file
        .write_all(bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::hard_link(&temp, path));
    drop(file);
    let _ = fs::remove_file(temp);
    result
}

#[cfg(test)]
mod tests;
