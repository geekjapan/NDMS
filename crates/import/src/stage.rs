// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use ndms_media::{Audio, MediaError};
use sha2::{Digest, Sha256};

use crate::{
    AudioMetadata, ImportError, PEAK_BLOCK_FRAMES, Peak, Preview, Waveform, decode_with_metadata,
};

#[derive(Debug)]
pub struct StagedImport {
    pub wav_path: PathBuf,
    /// Metadata from the source before it was converted to canonical WAV.
    pub source: AudioMetadata,
    pub waveform: Waveform,
    pub waveform_cache_hit: bool,
}

impl StagedImport {
    pub fn open_preview(&self) -> Result<Preview, ImportError> {
        Preview::open(&self.wav_path)
    }
}

/// A blocking decoder/analysis worker, intended to be polled and joined by the calling application.
/// Dropping the handle detaches the worker. Completed staged assets stay in the supplied directory.
pub struct ImportJob(JoinHandle<Result<StagedImport, ImportError>>);

impl ImportJob {
    /// Stage validated float32 WAV and its waveform cache under an existing explicit directory.
    pub fn start(source: &Path, staging_root: &Path) -> Result<Self, ImportError> {
        let source = fs::canonicalize(source)?;
        let root = staging_directory(staging_root)?;
        let handle = thread::Builder::new()
            .name("ndms-audio-import".into())
            .spawn(move || stage_import(&source, &root))?;
        Ok(Self(handle))
    }

    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    pub fn join(self) -> Result<StagedImport, ImportError> {
        self.0.join().map_err(|_| ImportError::WorkerPanicked)?
    }
}

/// Stage audio synchronously. Reuses a verified canonical file for identical decoded content.
pub fn stage_import(source: &Path, staging_root: &Path) -> Result<StagedImport, ImportError> {
    let root = staging_directory(staging_root)?;
    let decoded = decode_with_metadata(source)?;
    let channels = decoded.metadata.channels;
    let digest = content_digest(&decoded.audio, channels);
    let name = format!("ndms-v1-{digest:x}");
    let wav_path = root.join(format!("{name}.wav"));
    let cache_path = root.join(format!("{name}.peaks"));
    let frames = decoded.audio.frames.len() as u64;
    let cached = read_cache(&cache_path, &digest, frames).ok();
    let waveform_cache_hit = cached.is_some();
    let waveform = match cached {
        Some(waveform) => waveform,
        None => Waveform::analyze(&decoded.audio)?,
    };
    ensure_staged(&wav_path, &decoded.audio, channels, &digest)?;
    if !waveform_cache_hit {
        // Cache failures leave the validated WAV and calculated analysis usable.
        let _ = write_cache(&cache_path, &digest, &waveform);
    }
    Ok(StagedImport {
        wav_path,
        source: decoded.metadata,
        waveform,
        waveform_cache_hit,
    })
}

fn ensure_staged(
    path: &Path,
    audio: &Audio,
    channels: u16,
    digest: &[u8],
) -> Result<(), ImportError> {
    match fs::symlink_metadata(path) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match audio.write_wav_with_channels(path, channels) {
                Ok(()) => return Ok(()),
                Err(MediaError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(ImportError::InvalidAudio(
            "staged WAV is not a regular file",
        ));
    }
    let (actual, actual_channels) = Audio::read_with_channels(path)?;
    if actual_channels != channels || content_digest(&actual, actual_channels).as_slice() != digest
    {
        return Err(ImportError::InvalidAudio("staged WAV has unexpected audio"));
    }
    Ok(())
}

fn staging_directory(root: &Path) -> io::Result<PathBuf> {
    let root = fs::canonicalize(root)?;
    if !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "staging root must be a directory",
        ));
    }
    Ok(root)
}

fn content_digest(audio: &Audio, channels: u16) -> sha2::digest::Output<Sha256> {
    let mut digest = Sha256::new();
    digest.update(audio.sample_rate.to_le_bytes());
    digest.update(channels.to_le_bytes());
    for block in audio.frames.chunks(1024) {
        let mut bytes = [0; 8192];
        let samples = block
            .iter()
            .flat_map(|frame| &frame[..usize::from(channels)]);
        for (dest, sample) in bytes.chunks_exact_mut(4).zip(samples) {
            dest.copy_from_slice(&sample.to_le_bytes());
        }
        digest.update(&bytes[..block.len() * usize::from(channels) * 4]);
    }
    digest.finalize()
}

const CACHE_MAGIC: &[u8] = b"NDMSPK01";

fn read_cache(path: &Path, digest: &[u8], frames: u64) -> io::Result<Waveform> {
    let count = frames.div_ceil(PEAK_BLOCK_FRAMES as u64);
    let expected_bytes = count * 16 + 72;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() != expected_bytes {
        return Err(invalid_cache());
    }
    let mut file = BufReader::new(fs::File::open(path)?);
    let mut tag = [0; 8];
    let mut key = [0; 32];
    file.read_exact(&mut tag)?;
    file.read_exact(&mut key)?;
    if tag != CACHE_MAGIC || key != digest {
        return Err(invalid_cache());
    }
    let mut peaks = Vec::new();
    peaks
        .try_reserve_exact(count as usize)
        .map_err(|_| invalid_cache())?;
    let mut checksum = Sha256::new();
    for _ in 0..count {
        let mut bytes = [0; 16];
        file.read_exact(&mut bytes)?;
        checksum.update(bytes);
        let [min_l, min_r, max_l, max_r] = std::array::from_fn(|index| {
            let at = index * 4;
            f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
        });
        if [min_l, min_r, max_l, max_r]
            .iter()
            .any(|sample| !sample.is_finite())
            || min_l > max_l
            || min_r > max_r
        {
            return Err(invalid_cache());
        }
        peaks.push(Peak {
            min: [min_l, min_r],
            max: [max_l, max_r],
        });
    }
    file.read_exact(&mut key)?;
    let actual: [u8; 32] = checksum.finalize().into();
    if key != actual {
        return Err(invalid_cache());
    }
    Ok(Waveform::from_base(frames, peaks))
}

fn write_cache(path: &Path, digest: &[u8], waveform: &Waveform) -> io::Result<()> {
    let temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    {
        let mut file = BufWriter::new(temp.as_file());
        file.write_all(CACHE_MAGIC)?;
        file.write_all(digest)?;
        let mut checksum = Sha256::new();
        for peak in &waveform.levels[0].peaks {
            for sample in [peak.min, peak.max].into_iter().flatten() {
                let bytes = sample.to_le_bytes();
                checksum.update(bytes);
                file.write_all(&bytes)?;
            }
        }
        file.write_all(&checksum.finalize())?;
        file.flush()?;
    }
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

fn invalid_cache() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid waveform cache")
}
