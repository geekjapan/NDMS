// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use ndms_media::Audio;
use sha2::{Digest, Sha256};

use crate::codec::{AudioBlocks, open_file};
use crate::waveform::WaveformBuilder;
use crate::{AudioMetadata, ImportError, InputFormat, PEAK_BLOCK_FRAMES, Peak, Preview, Waveform};

#[derive(Debug)]
pub struct StagedImport {
    pub wav_path: PathBuf,
    /// Metadata from the source before it was converted to canonical WAV, with the frames read.
    pub source: AudioMetadata,
    pub waveform: Waveform,
    pub waveform_cache_hit: bool,
    /// Tempo inferred from the decoded source, absent for silence or a weak pulse.
    pub tempo_bpm: Option<f64>,
    /// Filename and audio evidence for loop warping and key matching.
    pub facts: crate::SampleFacts,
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
/// A source that is cut short or damaged yields the frames that can be read.
pub fn stage_import(source: &Path, staging_root: &Path) -> Result<StagedImport, ImportError> {
    stage_import_with_progress(source, staging_root, |_, _| Ok(()))
}

/// Report decode progress. A callback error interrupts staging.
pub fn stage_import_with_progress(
    source: &Path,
    staging_root: &Path,
    mut report: impl FnMut(AudioMetadata, u64) -> Result<(), ImportError>,
) -> Result<StagedImport, ImportError> {
    stage_blocks(source, staging_root, None, |source, decoded, _| {
        report(source, decoded)
    })
}

/// A decoded prefix of the mono mix. Peak i covers source frames starting at
/// floor(i * frames_per_peak). The last pair may still be filling in.
pub struct ImportProgress<'a> {
    pub source: AudioMetadata,
    pub decoded: u64,
    pub frames_per_peak: f64,
    pub peaks: &'a [[f32; 2]],
}

/// Report up to 2048 signed min/max pairs without retaining decoded PCM.
/// Returning an error cancels staging before publication.
pub fn stage_import_with_peaks(
    source: &Path,
    staging_root: &Path,
    report: impl FnMut(ImportProgress<'_>) -> Result<(), ImportError>,
) -> Result<StagedImport, ImportError> {
    stage_library_sample(source, staging_root, None, report)
}

/// Stage with the same folder hints used by the browser index, even during a scan.
pub fn stage_library_sample(
    source: &Path,
    staging_root: &Path,
    library_root: Option<&Path>,
    mut report: impl FnMut(ImportProgress<'_>) -> Result<(), ImportError>,
) -> Result<StagedImport, ImportError> {
    const BUCKETS: u64 = 2048;
    let mut peaks: Vec<[f32; 2]> = Vec::with_capacity(BUCKETS as usize);
    let mut span = BUCKETS;
    stage_blocks(
        source,
        staging_root,
        library_root,
        |source, decoded, mut block| {
            if decoded == 0 {
                span = source.frames.unwrap_or(BUCKETS).max(1);
            }
            let count = span.min(BUCKETS);
            let mut at = decoded - block.len() as u64;
            while !block.is_empty() {
                if at == span {
                    // Lengthless streams double the time per bucket as they grow.
                    for i in 0..peaks.len() / 2 {
                        let [lo, hi] = peaks[2 * i];
                        let [l, h] = peaks[2 * i + 1];
                        peaks[i] = [lo.min(l), hi.max(h)];
                    }
                    peaks.truncate(peaks.len() / 2);
                    span *= 2;
                }
                let i = ((at + 1) * count - 1) / span;
                let end = ((i + 1) * span / count).min(decoded);
                if i as usize == peaks.len() {
                    peaks.push([f32::INFINITY, f32::NEG_INFINITY]);
                }
                let [low, high] = &mut peaks[i as usize];
                let (chunk, rest) = block.split_at((end - at) as usize);
                for &[left, right] in chunk {
                    let mix = left * 0.5 + right * 0.5;
                    *low = low.min(mix);
                    *high = high.max(mix);
                }
                at = end;
                block = rest;
            }
            report(ImportProgress {
                source,
                decoded,
                frames_per_peak: span as f64 / count as f64,
                peaks: &peaks,
            })
        },
    )
}

fn stage_blocks(
    source: &Path,
    staging_root: &Path,
    library_root: Option<&Path>,
    mut report: impl FnMut(AudioMetadata, u64, &[[f32; 2]]) -> Result<(), ImportError>,
) -> Result<StagedImport, ImportError> {
    let root = staging_directory(staging_root)?;
    let path = source;
    let blocks = AudioBlocks::open_import(open_file(path)?)?;
    let mut source = blocks.metadata();
    let channels = source.channels;
    report(source, 0, &[])?;

    let temp = tempfile::NamedTempFile::new_in(&root)?;
    let mut digest = content_digest(source.sample_rate, channels);
    let mut analysis = WaveformBuilder::default();
    let mut probe = crate::measure::SampleProbe::new(source.sample_rate);
    let mut wav = WavWriter::new(temp.as_file(), source)?;
    blocks.read_measured(|block, measured| {
        wav.write(block, |bytes| digest.update(bytes))?;
        probe.push(measured)?;
        analysis.push(&block.frames)?;
        report(source, wav.frames, &block.frames)
    })?;
    let frames = wav.finish()?;
    source.frames = Some(frames);
    report(source, frames, &[])?;
    let digest = digest.finalize();
    let mut name = String::from("ndms-v1-");
    for byte in digest {
        write!(name, "{byte:02x}").expect("writing to a String cannot fail");
    }
    let wav_path = root.join(format!("{name}.wav"));
    let cache_path = root.join(format!("{name}.peaks"));
    publish_staged(temp, &wav_path, channels, &digest)?;
    let cached = read_cache(&cache_path, &digest, frames).ok();
    let waveform_cache_hit = cached.is_some();
    let waveform = match cached {
        Some(waveform) => waveform,
        None => {
            let waveform = analysis.finish();
            // Cache failures leave the validated WAV and calculated analysis usable.
            let _ = write_cache(&cache_path, &digest, &waveform);
            waveform
        }
    };
    let summary = probe.finish(frames)?;
    let bpm = summary.bpm;
    let facts = crate::SampleFacts::classify_in(path, library_root, summary);
    Ok(StagedImport {
        facts,
        tempo_bpm: (bpm > 0.0).then_some(bpm),
        wav_path,
        source,
        waveform,
        waveform_cache_hit,
    })
}

/// Copy the readable part of a chosen audio file to a float32 WAV with one block in memory.
/// Returns the source metadata with the frames written.
pub fn convert_to_wav(
    source: fs::File,
    out: &mut fs::File,
    max_frames: usize,
    cancelled: impl Fn() -> bool,
) -> Result<AudioMetadata, ImportError> {
    let blocks = AudioBlocks::open_import(source)?;
    let mut metadata = blocks.metadata();
    let mut wav = WavWriter::new(out, metadata)?;
    blocks.read(|block| {
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        wav.write(block, |_| ())?;
        if wav.frames > max_frames as u64 {
            return Err(ImportError::TooLarge);
        }
        Ok(())
    })?;
    metadata.frames = Some(wav.finish()?);
    Ok(metadata)
}

/// Writes a canonical WAV whose length is known only at the end, as for an MP3 without one.
struct WavWriter<'a> {
    file: BufWriter<&'a fs::File>,
    channels: u16,
    frames: u64,
    header: Vec<u8>,
    /// The most bytes that 32-bit sizes hold.
    limit: u64,
}

impl<'a> WavWriter<'a> {
    fn new(file: &'a fs::File, source: AudioMetadata) -> Result<Self, ImportError> {
        Self::with_limit(file, source, u32::MAX.into())
    }

    fn with_limit(
        file: &'a fs::File,
        source: AudioMetadata,
        limit: u64,
    ) -> Result<Self, ImportError> {
        let mut header = Vec::new();
        Audio::write_wav_header(&mut header, source.sample_rate, 0, source.channels)?;
        let mut wav = Self {
            file: BufWriter::with_capacity(64 * 1024, file),
            channels: source.channels,
            frames: source.frames.unwrap_or(u64::MAX),
            header,
            limit,
        };
        if wav.sizes().is_none_or(|[riff, _]| riff > limit) {
            // Room for the 64-bit sizes of RF64, which a shorter file leaves unused.
            let room = b"JUNK\x1c\0\0\0".iter().copied().chain([0; 28]);
            wav.header.splice(12..12, room);
        }
        wav.frames = 0;
        wav.file.write_all(&wav.header)?;
        Ok(wav)
    }

    fn write(&mut self, block: &Audio, mut written: impl FnMut(&[u8])) -> Result<(), ImportError> {
        self.frames += block.frames.len() as u64;
        for_pcm_bytes(block, self.channels, |bytes| {
            written(bytes);
            self.file.write_all(bytes)
        })?;
        Ok(())
    }

    /// Bytes after the RIFF size, and of the samples.
    fn sizes(&self) -> Option<[u64; 2]> {
        let data = self.frames.checked_mul(u64::from(self.channels) * 4)?;
        Some([data.checked_add(self.header.len() as u64 - 8)?, data])
    }

    fn finish(mut self) -> Result<u64, ImportError> {
        let [riff, data] = self.sizes().ok_or(ImportError::TooLarge)?;
        let mut header = std::mem::take(&mut self.header);
        let size = header.len() - 4;
        if riff <= self.limit {
            header[4..8].copy_from_slice(&(riff as u32).to_le_bytes());
            header[size..].copy_from_slice(&(data as u32).to_le_bytes());
        } else if header[12..16] == *b"JUNK" {
            header[..4].copy_from_slice(b"RF64");
            header[4..8].fill(0xff);
            header[12..16].copy_from_slice(b"ds64");
            for (at, value) in [(20, riff), (28, data), (36, self.frames)] {
                header[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
            header[size..].fill(0xff);
        } else {
            // The file held more than it declared.
            return Err(ImportError::TooLarge);
        }
        self.file.rewind()?;
        self.file.write_all(&header)?;
        self.file.flush()?;
        Ok(self.frames)
    }
}

fn publish_staged(
    temp: tempfile::NamedTempFile,
    path: &Path,
    channels: u16,
    expected: &[u8],
) -> Result<(), ImportError> {
    match fs::symlink_metadata(path) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            temp.as_file().sync_all()?;
            match temp.persist_noclobber(path) {
                Ok(_) => return Ok(()),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.error.into()),
            }
        }
        Err(error) => return Err(error.into()),
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(ImportError::InvalidAudio(
            "staged WAV is not a regular file",
        ));
    }
    let blocks = AudioBlocks::open(fs::File::open(path)?)?;
    let metadata = blocks.metadata();
    if metadata.format != InputFormat::Wav || metadata.channels != channels {
        return Err(ImportError::InvalidAudio("staged WAV has unexpected audio"));
    }
    let mut digest = content_digest(metadata.sample_rate, channels);
    blocks.read(|block| {
        for_pcm_bytes(block, channels, |bytes| {
            digest.update(bytes);
            Ok(())
        })?;
        Ok(())
    })?;
    if digest.finalize().as_slice() != expected {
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

fn content_digest(sample_rate: u32, channels: u16) -> Sha256 {
    let mut digest = Sha256::new();
    digest.update(sample_rate.to_le_bytes());
    digest.update(channels.to_le_bytes());
    digest
}

fn for_pcm_bytes(
    audio: &Audio,
    channels: u16,
    mut emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(target_endian = "little")]
    if channels == 2 {
        return emit(audio.stereo_pcm_le());
    }

    let channels = usize::from(channels);
    let mut bytes = [0; 8192];
    for block in audio.frames.chunks(bytes.len() / (channels * 4)) {
        let samples = block.iter().flat_map(|frame| &frame[..channels]);
        for (dest, sample) in bytes.chunks_exact_mut(4).zip(samples) {
            dest.copy_from_slice(&sample.to_le_bytes());
        }
        emit(&bytes[..block.len() * channels * 4])?;
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Nota streams a file of any size (AudioImport.cpp:147).
    #[test]
    fn f0903_audio_past_the_riff_limit_is_written_as_rf64() {
        let block = Audio {
            sample_rate: 48_000,
            frames: (0..100).map(|i| [i as f32 / 100.0, -0.5]).collect(),
        };
        let source = |frames| AudioMetadata {
            format: InputFormat::Wav,
            sample_rate: 48_000,
            channels: 2,
            source_channels: 2,
            frames,
            delay_frames: None,
            padding_frames: None,
        };
        // 800 bytes of samples after a RIFF header of 36, or 72 with room for the long sizes.
        let riff: &[u8] = b"RIFF";
        for (declared, limit, form, header) in [
            (Some(100), 836, riff, 44),
            (Some(100), 835, b"RF64", 80),
            (None, 872, riff, 80),
            (None, 871, b"RF64", 80),
        ] {
            let mut file = tempfile::tempfile().unwrap();
            let mut wav = WavWriter::with_limit(&file, source(declared), limit).unwrap();
            wav.write(&block, |_| ()).unwrap();
            assert_eq!(wav.finish().unwrap(), 100);
            let mut bytes = Vec::new();
            file.rewind().unwrap();
            file.read_to_end(&mut bytes).unwrap();
            assert_eq!((&bytes[..4], bytes.len()), (form, header + 800));
            let (read, channels) = Audio::read_wav_file(&file).unwrap();
            assert_eq!((read.frames, channels), (block.frames.clone(), 2));
        }
        // A file that holds more than it declared has no room for the long sizes.
        let file = tempfile::tempfile().unwrap();
        let mut wav = WavWriter::with_limit(&file, source(Some(50)), 500).unwrap();
        wav.write(&block, |_| ()).unwrap();
        assert!(matches!(wav.finish(), Err(ImportError::TooLarge)));
    }
}
