// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::ops::ControlFlow;
use std::path::Path;
use std::time::{Duration, Instant};

use ndms_media::{Audio, WavEncoding, WavReader};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_FLAC, CODEC_TYPE_MP3, Decoder, DecoderOptions};
use symphonia::core::errors::Error as CodecError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::ImportError;

mod aiff;
use aiff::AiffReader;

/// How often an overview tells what it has read (PreviewPlayer.cs 827).
const OVERVIEW_STEP: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputFormat {
    Wav,
    Aiff,
    Flac,
    Mp3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioMetadata {
    pub format: InputFormat,
    pub sample_rate: u32,
    /// Decoded channels: 1 or 2, or every channel for Chamber.
    pub channels: u16,
    /// Channels in the file. Only Chamber uses more than the first two (SampleBuffer.h:65).
    pub source_channels: u16,
    /// Playable frames after trim. A preview may not know the exact length until decode.
    /// A damaged file being imported can end before this count.
    pub frames: Option<u64>,
    /// Leading frames discarded by the gapless decoder, when declared by the file.
    pub delay_frames: Option<u32>,
    /// Trailing frames discarded by the gapless decoder, when declared by the file.
    pub padding_frames: Option<u32>,
}

#[derive(Debug)]
pub struct DecodedAudio {
    pub audio: Audio,
    pub metadata: AudioMetadata,
    /// Encoding reported by the original WAV header, if the source was a WAV.
    pub wav_encoding: Option<WavEncoding>,
}

/// Chamber's first input pair (LL/LR), plus its right input pair (RL/RR) when present.
pub struct DecodedChamberIr {
    pub audio: Audio,
    pub right_input: Option<Audio>,
    /// The channel and frame counts of the whole file.
    pub metadata: AudioMetadata,
}

/// What to do with a source that holds less than it declares.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// Project audio: every declared frame and a matching checksum.
    Exact,
    /// Windows of project audio: every declared frame in the window.
    Window,
    /// A file the user is importing. Like Nota's import job (AudioImport.cpp 147-192), take the
    /// frames that can be read, skip damaged ones and fail only when none is left.
    Import,
}

/// Decode and cut a Chamber source like Nota's `Chamber::loadFile`.
///
/// Keep the first four, two or one channels in file order, from eight frames before the first
/// sound above -60 dB of the peak, for at most 20 seconds. Channels that are not kept still count
/// toward the peak and the first sound. `max_frames` bounds the stereo frames in the result.
/// A damaged file yields the frames that can be read.
pub fn decode_chamber_ir(
    file: File,
    max_frames: usize,
    cancelled: impl Fn() -> bool,
) -> Result<DecodedChamberIr, ImportError> {
    const LEAD_FRAMES: usize = 8;
    let check = || {
        if cancelled() {
            return Err(ImportError::from(io::Error::from(
                io::ErrorKind::Interrupted,
            )));
        }
        Ok(())
    };

    // The first sound depends on the peak, so read the file once for each.
    let blocks = AudioBlocks::open_channels(file.try_clone()?, true, Reading::Import)?;
    let mut metadata = blocks.metadata();
    let mut peak = 0.0_f32;
    metadata.frames = Some(blocks.read_interleaved(|samples| {
        check()?;
        for sample in samples {
            if !sample.is_finite() {
                return Err(ImportError::InvalidAudio("non-finite sample"));
            }
            peak = peak.max(sample.abs());
        }
        Ok(ControlFlow::Continue(()))
    })?);
    if peak <= 1e-9 {
        return Err(ImportError::InvalidAudio("silent impulse response"));
    }

    let channels = usize::from(metadata.channels);
    let quad = channels >= 4;
    // Four-channel PCM consumes twice as much memory as a stereo source.
    let max_frames = if quad { max_frames / 2 } else { max_frames };
    let length = 20 * metadata.sample_rate as usize;
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut sounding = false;
    AudioBlocks::open_channels(file, true, Reading::Import)?.read_interleaved(|samples| {
        check()?;
        for frame in samples.chunks_exact(channels) {
            if left.len() == length {
                return Ok(ControlFlow::Break(()));
            }
            sounding |= frame.iter().any(|sample| sample.abs() > peak * 1e-3);
            if !sounding && left.len() == LEAD_FRAMES {
                left.remove(0);
                right.drain(..usize::from(quad));
            }
            if left.len() == max_frames || left.try_reserve(1).is_err() {
                return Err(ImportError::TooLarge);
            }
            left.push([frame[0], frame[1.min(channels - 1)]]);
            if quad {
                right.try_reserve(1).map_err(|_| ImportError::TooLarge)?;
                right.push([frame[2], frame[3]]);
            }
        }
        Ok(ControlFlow::Continue(()))
    })?;
    if left.len() < LEAD_FRAMES {
        return Err(ImportError::InvalidAudio(
            "impulse response is shorter than eight frames",
        ));
    }
    let audio = |frames| Audio {
        sample_rate: metadata.sample_rate,
        frames,
    };
    Ok(DecodedChamberIr {
        audio: audio(left),
        right_input: quad.then(|| audio(right)),
        metadata,
    })
}

/// Decode content-detected WAV, AIFF, FLAC or MP3 to stereo float frames and the original channel count.
/// Rejects a source that is cut short or fails its checksum.
pub fn decode(path: &Path) -> Result<(Audio, u16), ImportError> {
    decode_file(open_file(path)?)
}

/// Decode an opened regular file from the beginning.
pub fn decode_file(file: File) -> Result<(Audio, u16), ImportError> {
    let decoded = decode_file_with_metadata(file)?;
    Ok((decoded.audio, decoded.metadata.channels))
}

/// Decode an opened file that the user chose, with an in-memory frame budget.
/// A damaged file yields the frames that can be read.
pub fn decode_import(file: File, max_frames: usize) -> Result<(Audio, u16), ImportError> {
    let decoded = decode_blocks(AudioBlocks::open_import(file)?, max_frames, || false)?;
    Ok((decoded.audio, decoded.metadata.channels))
}

/// Decode the first `max_seconds` of mono or stereo WAV, AIFF, FLAC or MP3 as mono float32 WAV.
/// Reject a prefix whose PCM payload exceeds `max_pcm_bytes` (excluding the RIFF header).
/// A damaged file yields the frames that can be read.
pub fn decode_mono_wav_prefix(
    file: File,
    max_seconds: usize,
    max_pcm_bytes: usize,
) -> Result<Vec<u8>, ImportError> {
    const HEADER_BYTES: usize = 44;
    let blocks = AudioBlocks::open_channels(file, true, Reading::Import)?;
    let metadata = blocks.metadata();
    let sample_rate = metadata.sample_rate;
    if !(8_000..=384_000).contains(&sample_rate) {
        return Err(ImportError::Unsupported(
            "expected a sample rate of 8–384 kHz",
        ));
    }
    let max_frames = max_seconds.saturating_mul(sample_rate as usize) as u64;
    if max_frames < 2 {
        return Err(ImportError::InvalidAudio(
            "expected at least two audio frames",
        ));
    }
    let max_pcm_bytes = max_pcm_bytes
        .min((u32::MAX - 36) as usize)
        .min(usize::MAX - HEADER_BYTES);
    let max_output_bytes = HEADER_BYTES + max_pcm_bytes;
    let mut wav = Vec::new();
    if let Some(frames) = metadata.frames {
        let frames = frames.min(max_frames);
        if frames > (max_pcm_bytes / 4) as u64 {
            return Err(ImportError::TooLarge);
        }
        wav.try_reserve_exact(HEADER_BYTES + frames as usize * 4)
            .map_err(|_| ImportError::TooLarge)?;
    }
    Audio {
        sample_rate,
        frames: Vec::new(),
    }
    .write_wav_to(&mut wav, 1)?;

    let frames = blocks.read_mono_up_to(max_frames, |samples| {
        let bytes = samples.len() * 4;
        if bytes > max_output_bytes - wav.len() {
            return Err(ImportError::TooLarge);
        }
        let needed = wav.len() + bytes;
        if needed > wav.capacity() {
            let capacity = wav
                .capacity()
                .saturating_mul(2)
                .min(max_output_bytes)
                .max(needed);
            wav.try_reserve_exact(capacity - wav.len())
                .map_err(|_| ImportError::TooLarge)?;
        }
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        Ok(())
    })?;
    if frames < 2 {
        return Err(ImportError::InvalidAudio(
            "expected at least two audio frames",
        ));
    }
    let data_bytes = (wav.len() - HEADER_BYTES) as u32;
    wav[4..8].copy_from_slice(&(data_bytes + 36).to_le_bytes());
    wav[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    Ok(wav)
}

/// Decode the start of a file to the mean of all its channels, and give its sample rate.
/// `max_frames` gets the sample rate.
pub fn decode_mono(
    path: &Path,
    max_frames: impl FnOnce(u32) -> usize,
) -> Result<(Vec<f32>, u32), ImportError> {
    let blocks = AudioBlocks::open_channels(open_file(path)?, true, Reading::Import)?;
    let sample_rate = blocks.metadata().sample_rate;
    let mut mono = Vec::new();
    blocks.read_mono_up_to(max_frames(sample_rate) as u64, |samples| {
        mono.try_reserve(samples.len())
            .map_err(|_| ImportError::TooLarge)?;
        mono.extend_from_slice(samples);
        Ok(())
    })?;
    Ok((mono, sample_rate))
}

/// Decode a complete input off the audio thread, applying source-signaled gapless trim.
pub fn decode_with_metadata(path: &Path) -> Result<DecodedAudio, ImportError> {
    decode_file_with_metadata(open_file(path)?)
}

fn decode_file_with_metadata(file: File) -> Result<DecodedAudio, ImportError> {
    decode_blocks(AudioBlocks::open(file)?, usize::MAX, || false)
}

/// Decode a file the user chose, with an explicit in-memory frame budget.
/// The owner can cancel a stale selection between decoded blocks.
/// A damaged file yields the frames that can be read.
pub fn decode_preview(
    path: &Path,
    max_frames: usize,
    cancelled: impl Fn() -> bool,
) -> Result<DecodedAudio, ImportError> {
    let blocks = AudioBlocks::open_import(open_file(path)?)?;
    decode_blocks(blocks, max_frames, cancelled)
}

fn decode_blocks(
    blocks: AudioBlocks,
    max_frames: usize,
    cancelled: impl Fn() -> bool,
) -> Result<DecodedAudio, ImportError> {
    let mut metadata = blocks.metadata();
    if metadata
        .frames
        .is_some_and(|count| count > max_frames as u64)
    {
        return Err(ImportError::TooLarge);
    }
    let mut frames = Vec::new();
    let wav_encoding = if let BlockSource::Wav(reader) = &blocks.source {
        frames
            .try_reserve_exact(reader.len())
            .map_err(|_| ImportError::TooLarge)?;
        Some(reader.encoding())
    } else {
        None
    };
    metadata.frames = Some(blocks.read(|block| {
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted).into());
        }
        if block.frames.len() > max_frames - frames.len() {
            return Err(ImportError::TooLarge);
        }
        frames
            .try_reserve(block.frames.len())
            .map_err(|_| ImportError::TooLarge)?;
        frames.extend_from_slice(&block.frames);
        Ok(())
    })?);
    Ok(DecodedAudio {
        audio: Audio {
            sample_rate: metadata.sample_rate,
            frames,
        },
        metadata,
        wav_encoding,
    })
}

pub(crate) struct AudioBlocks {
    source: BlockSource,
    metadata: AudioMetadata,
}

enum BlockSource {
    Wav(WavReader),
    Aiff(AiffReader),
    Compressed(PacketStream),
}

impl AudioBlocks {
    pub(crate) fn open(file: File) -> Result<Self, ImportError> {
        Self::open_channels(file, false, Reading::Exact)
    }

    pub(crate) fn open_import(file: File) -> Result<Self, ImportError> {
        Self::open_channels(file, false, Reading::Import)
    }

    fn open_channels(file: File, chamber: bool, reading: Reading) -> Result<Self, ImportError> {
        let (file, header) = probe_source(file, reading)?;
        let (source, mut metadata) = match header {
            SourceHeader::Wav => {
                let reader = if reading == Reading::Import {
                    WavReader::open_import(file)?
                } else {
                    WavReader::open(file)?
                };
                if reader.is_empty() {
                    return Err(ImportError::InvalidAudio("no audio frames"));
                }
                let metadata = AudioMetadata {
                    format: InputFormat::Wav,
                    sample_rate: reader.sample_rate(),
                    channels: reader.channels(),
                    source_channels: reader.source_channels(),
                    frames: Some(reader.len() as u64),
                    delay_frames: None,
                    padding_frames: None,
                };
                (BlockSource::Wav(reader), metadata)
            }
            SourceHeader::Aiff => {
                let reader = AiffReader::open(file)?;
                let metadata = reader.metadata();
                (BlockSource::Aiff(reader), metadata)
            }
            SourceHeader::Other => {
                let stream = PacketStream::open(file, reading)?;
                let metadata = stream.metadata;
                (BlockSource::Compressed(stream), metadata)
            }
        };
        if chamber {
            metadata.channels = metadata.source_channels;
        }
        Ok(Self { source, metadata })
    }

    pub(crate) fn metadata(&self) -> AudioMetadata {
        self.metadata
    }

    pub(crate) fn read(
        self,
        emit: impl FnMut(&Audio) -> Result<(), ImportError>,
    ) -> Result<u64, ImportError> {
        self.read_up_to(u64::MAX, emit)
    }

    fn read_up_to(
        self,
        max_frames: u64,
        mut emit: impl FnMut(&Audio) -> Result<(), ImportError>,
    ) -> Result<u64, ImportError> {
        let mut block = Audio {
            sample_rate: self.metadata.sample_rate,
            frames: Vec::new(),
        };
        let frames = match self.source {
            BlockSource::Wav(mut reader) => {
                read_pcm_blocks(&mut block, max_frames, &mut emit, |start, out| {
                    Ok(reader.read_frames(start as usize, out)?)
                })?
            }
            BlockSource::Aiff(mut reader) => {
                read_pcm_blocks(&mut block, max_frames, &mut emit, |start, out| {
                    reader.read_frames(start, out)
                })?
            }
            BlockSource::Compressed(stream) => {
                return stream.read_samples_up_to(max_frames, |samples| {
                    block.frames.clear();
                    append_frames(samples, self.metadata.source_channels, &mut block.frames)?;
                    emit(&block).map(ControlFlow::Continue)
                });
            }
        };
        if frames == 0
            || self
                .metadata
                .frames
                .is_some_and(|count| count.min(max_frames) != frames)
        {
            return Err(ImportError::InvalidAudio(
                "missing or incomplete audio frames",
            ));
        }
        Ok(frames)
    }
}

impl AudioBlocks {
    /// Read the mean of every channel (nota_engine_import.cpp:154).
    fn read_mono_up_to(
        self,
        max_frames: u64,
        mut emit: impl FnMut(&[f32]) -> Result<(), ImportError>,
    ) -> Result<u64, ImportError> {
        let channels = usize::from(self.metadata.channels);
        let mut mono = Vec::new();
        self.read_interleaved_up_to(max_frames, |samples| {
            mono.clear();
            mono.extend(samples.chunks_exact(channels).map(mean));
            emit(&mono).map(ControlFlow::Continue)
        })
    }

    /// Like `read`. The second block holds the mean of every channel for measurements
    /// (SampleAnalysis.cpp:40), or the same frames when there are at most two.
    pub(crate) fn read_measured(
        mut self,
        mut emit: impl FnMut(&Audio, &Audio) -> Result<(), ImportError>,
    ) -> Result<u64, ImportError> {
        let channels = self.metadata.source_channels;
        if channels <= 2 {
            return self.read(|block| emit(block, block));
        }
        self.metadata.channels = channels;
        let empty = || Audio {
            sample_rate: self.metadata.sample_rate,
            frames: Vec::new(),
        };
        let (mut block, mut measured) = (empty(), empty());
        self.read_interleaved(|samples| {
            block.frames.clear();
            append_frames(samples, channels, &mut block.frames)?;
            measured.frames.clear();
            let frames = samples.chunks_exact(channels.into());
            measured.frames.extend(frames.map(|frame| [mean(frame); 2]));
            emit(&block, &measured).map(ControlFlow::Continue)
        })
    }

    /// Read every channel in file order until `emit` breaks. Returns the number of frames read.
    fn read_interleaved(
        self,
        emit: impl FnMut(&[f32]) -> Result<ControlFlow<()>, ImportError>,
    ) -> Result<u64, ImportError> {
        self.read_interleaved_up_to(u64::MAX, emit)
    }

    fn read_interleaved_up_to(
        self,
        max_frames: u64,
        mut emit: impl FnMut(&[f32]) -> Result<ControlFlow<()>, ImportError>,
    ) -> Result<u64, ImportError> {
        const BLOCK_SAMPLES: usize = 32_768;
        let channels = usize::from(self.metadata.channels);
        let mut samples = vec![0.0; BLOCK_SAMPLES / channels * channels];
        type Read = Box<dyn FnMut(u64, &mut [f32]) -> Result<usize, ImportError>>;
        let mut read: Read = match self.source {
            BlockSource::Compressed(stream) => return stream.read_samples_up_to(max_frames, emit),
            BlockSource::Wav(mut reader) => {
                Box::new(move |start, out| Ok(reader.read_interleaved(start as usize, out)?))
            }
            BlockSource::Aiff(mut reader) => {
                Box::new(move |start, out| reader.read_interleaved(start, out))
            }
        };
        let mut frames = 0;
        loop {
            let wanted = (max_frames - frames).min((samples.len() / channels) as u64) as usize;
            let count = read(frames, &mut samples[..wanted * channels])?;
            if count == 0 {
                break;
            }
            frames += count as u64;
            if emit(&samples[..count * channels])?.is_break() {
                return Ok(frames);
            }
        }
        let total = self.metadata.frames.map(|total| total.min(max_frames));
        if frames == 0 || total.is_some_and(|total| total != frames) {
            return Err(ImportError::InvalidAudio(
                "missing or incomplete audio frames",
            ));
        }
        Ok(frames)
    }
}

/// Scaling first keeps loud float samples from overflowing.
fn mean(frame: &[f32]) -> f32 {
    let scale = 1.0 / frame.len() as f32;
    frame.iter().map(|sample| sample * scale).sum()
}

fn read_pcm_blocks(
    block: &mut Audio,
    max_frames: u64,
    mut emit: impl FnMut(&Audio) -> Result<(), ImportError>,
    mut read: impl FnMut(u64, &mut [[f32; 2]]) -> Result<usize, ImportError>,
) -> Result<u64, ImportError> {
    let mut frames = 0;
    while frames < max_frames {
        let requested = (max_frames - frames).min(8192) as usize;
        block.frames.resize(requested, [0.0; 2]);
        let count = read(frames, &mut block.frames)?;
        if count == 0 {
            break;
        }
        block.frames.truncate(count);
        emit(block)?;
        frames += count as u64;
        if count < requested {
            break;
        }
    }
    Ok(frames)
}

/// Blocking, bounded-memory preview. Read windows from a worker, not an audio callback.
/// WAV and AIFF support direct seeking. MP3 accurate seeks may scan compressed packets.
pub struct Preview {
    blocks: AudioBlocks,
}

impl Preview {
    pub fn open(path: &Path) -> Result<Self, ImportError> {
        let blocks = AudioBlocks::open_channels(open_file(path)?, false, Reading::Window)?;
        Ok(Self { blocks })
    }

    /// Preview a file the user chose. A damaged file yields the frames that can be read, so a
    /// window can come back short.
    pub fn open_import(path: &Path) -> Result<Self, ImportError> {
        let blocks = AudioBlocks::open_import(open_file(path)?)?;
        Ok(Self { blocks })
    }

    pub fn metadata(&self) -> AudioMetadata {
        self.blocks.metadata()
    }

    /// Scan the entire file for display and keep only a bounded prefix for playback.
    /// Publish the prefix once when the playable length is known and the file is longer
    /// than the prefix. A player can then start while the remaining peaks are computed.
    /// `progress` then gets the peaks so far from time to time (PreviewPlayer.cs 826-833).
    pub fn overview(
        self,
        prefix_frames: usize,
        cancelled: impl Fn() -> bool,
        prefix_ready: impl FnOnce(&Audio, u64, Option<WavEncoding>),
        mut progress: impl FnMut(crate::Waveform),
    ) -> Result<(Audio, crate::Waveform, Option<WavEncoding>), ImportError> {
        let encoding = match &self.blocks.source {
            BlockSource::Wav(reader) => Some(reader.encoding()),
            _ => None,
        };
        let mut prefix = Audio {
            sample_rate: self.metadata().sample_rate,
            frames: Vec::new(),
        };
        let mut ready = self
            .metadata()
            .frames
            .filter(|total| *total > prefix_frames as u64 && prefix_frames != 0)
            .map(|total| (prefix_ready, total));
        let mut peaks = crate::waveform::WaveformBuilder::preview();
        let mut growing = None;
        self.blocks.read(|block| {
            if cancelled() {
                return Err(io::Error::from(io::ErrorKind::Interrupted).into());
            }
            let take = block.frames.len().min(prefix_frames - prefix.frames.len());
            prefix
                .frames
                .try_reserve(take)
                .map_err(|_| ImportError::TooLarge)?;
            prefix.frames.extend_from_slice(&block.frames[..take]);
            if prefix.frames.len() == prefix_frames
                && let Some((callback, total)) = ready.take()
            {
                callback(&prefix, total, encoding);
                growing = Some((total, Instant::now()));
            }
            peaks.push(&block.frames)?;
            if let Some((total, shown)) = &mut growing
                && shown.elapsed() >= OVERVIEW_STEP
            {
                progress(peaks.so_far(*total));
                *shown = Instant::now();
            }
            Ok(())
        })?;
        Ok((prefix, peaks.finish(), encoding))
    }

    /// Return up to `count` stereo frames starting at the gapless sample position `start`.
    pub fn read_frames(&mut self, start: u64, count: usize) -> Result<Vec<[f32; 2]>, ImportError> {
        let metadata = self.metadata();
        let mut frames = Vec::new();
        if count == 0 || metadata.frames.is_some_and(|total| start >= total) {
            return Ok(frames);
        }
        let count = metadata.frames.map_or(count, |total| {
            count.min(usize::try_from(total - start).unwrap_or(usize::MAX))
        });
        let pcm = || {
            let mut frames = Vec::new();
            frames
                .try_reserve_exact(count)
                .map_err(|_| ImportError::TooLarge)?;
            frames.resize(count, [0.0; 2]);
            Ok::<_, ImportError>(frames)
        };
        let stream = match &mut self.blocks.source {
            BlockSource::Wav(reader) => {
                let mut frames = pcm()?;
                reader.read_frames(
                    usize::try_from(start).map_err(|_| ImportError::TooLarge)?,
                    &mut frames,
                )?;
                return Ok(frames);
            }
            BlockSource::Aiff(reader) => {
                let mut frames = pcm()?;
                reader.read_frames(start, &mut frames)?;
                return Ok(frames);
            }
            BlockSource::Compressed(stream) => stream,
        };
        // Prime MP3's synthesis filter after reset, in addition to the decoder's bit reservoir.
        let seek_frame = if metadata.format == InputFormat::Mp3 {
            start.saturating_sub(4 * 1152)
        } else {
            start
        };
        let ts = stream
            .start_ts
            .checked_add(seek_frame)
            .ok_or(ImportError::TooLarge)?;
        let import = stream.import;
        match stream.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts,
                track_id: stream.track,
            },
        ) {
            // The window starts after the last frame that can be read.
            Err(error) if import && !is_io_failure(&error) => return Ok(frames),
            result => result?,
        };
        stream.decoder.reset();
        let channels = usize::from(metadata.source_channels);
        let mut next = start;
        while let Some((timestamp, samples)) = stream.next_samples()? {
            let packet_frames = samples.len() / channels;
            let skip = usize::try_from(next.saturating_sub(timestamp)).unwrap_or(usize::MAX);
            if skip >= packet_frames {
                continue;
            }
            if timestamp > next {
                if !import {
                    return Err(ImportError::InvalidAudio("seek skipped requested frames"));
                }
                next = timestamp;
            }
            let take = (packet_frames - skip).min(count - frames.len());
            append_frames(
                &samples[skip * channels..(skip + take) * channels],
                metadata.source_channels,
                &mut frames,
            )?;
            if frames.len() == count {
                break;
            }
            next = next.checked_add(take as u64).ok_or(ImportError::TooLarge)?;
        }
        if !import && metadata.frames.is_some() && frames.len() != count {
            return Err(ImportError::InvalidAudio("incomplete preview window"));
        }
        Ok(frames)
    }
}

/// Reads a damaged or whole import once, from its first readable frame to its last.
pub struct ImportReader {
    blocks: AudioBlocks,
    position: usize,
    pending: Vec<[f32; 2]>,
}

impl ImportReader {
    pub fn open(path: &Path) -> Result<Self, ImportError> {
        Self::open_file(open_file(path)?)
    }

    /// Read a file that the caller has already opened under its own rules.
    pub fn open_file(file: File) -> Result<Self, ImportError> {
        let mut blocks = AudioBlocks::open_import(file)?;
        if let BlockSource::Wav(reader) = &blocks.source {
            blocks.metadata.frames = Some(reader.declared_len() as u64);
        }
        Ok(Self {
            blocks,
            position: 0,
            pending: Vec::new(),
        })
    }

    /// The source as its header describes it, whatever can be read of it.
    pub fn metadata(&self) -> AudioMetadata {
        self.blocks.metadata()
    }

    /// Up to `count` of the next stereo frames. A short result is the end of the audio.
    pub fn read(&mut self, count: usize) -> Result<Vec<[f32; 2]>, ImportError> {
        let total = self.metadata().frames.map_or(usize::MAX, |total| {
            usize::try_from(total).unwrap_or(usize::MAX)
        });
        let count = count.min(total - self.position);
        let pcm = |available: usize| {
            let count = count.min(available.saturating_sub(self.position));
            let mut frames = Vec::new();
            frames
                .try_reserve_exact(count)
                .map_err(|_| ImportError::TooLarge)?;
            frames.resize(count, [0.0; 2]);
            Ok::<_, ImportError>(frames)
        };
        let frames = match &mut self.blocks.source {
            BlockSource::Wav(reader) => {
                let mut frames = pcm(reader.len())?;
                reader.read_frames(self.position, &mut frames)?;
                frames
            }
            BlockSource::Aiff(reader) => {
                let mut frames = pcm(total)?;
                reader.read_frames(self.position as u64, &mut frames)?;
                frames
            }
            BlockSource::Compressed(stream) => {
                let channels = stream.metadata.source_channels;
                while self.pending.len() < count {
                    let Some((_, samples)) = stream.next_samples()? else {
                        break;
                    };
                    append_frames(samples, channels, &mut self.pending)?;
                }
                let rest = self.pending.split_off(count.min(self.pending.len()));
                std::mem::replace(&mut self.pending, rest)
            }
        };
        self.position += frames.len();
        Ok(frames)
    }
}

/// A read that failed, as opposed to a file that ended or holds damaged audio.
fn is_io_failure(error: &CodecError) -> bool {
    matches!(error, CodecError::IoError(error) if error.kind() != io::ErrorKind::UnexpectedEof)
}

struct PacketStream {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    buffer: Option<SampleBuffer<f32>>,
    track: u32,
    start_ts: u64,
    metadata: AudioMetadata,
    import: bool,
}

impl PacketStream {
    fn open(file: File, reading: Reading) -> Result<Self, ImportError> {
        let source = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
        let format = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                source,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )?
            .format;
        let track = format
            .default_track()
            .ok_or(ImportError::InvalidAudio("no audio track"))?;
        let params = &track.codec_params;
        let kind = match params.codec {
            CODEC_TYPE_FLAC => InputFormat::Flac,
            CODEC_TYPE_MP3 => InputFormat::Mp3,
            _ => return Err(ImportError::Unsupported("expected WAV, AIFF, FLAC or MP3")),
        };
        let sample_rate = params
            .sample_rate
            .filter(|&rate| rate != 0)
            .ok_or(ImportError::InvalidAudio("missing sample rate"))?;
        let channels = params
            .channels
            .map(|channels| channels.count() as u16)
            .filter(|channels| (1..=8).contains(channels))
            .ok_or(ImportError::Unsupported("expected 1 to 8 channels"))?;
        // Validate MP3 trim counts before subtracting them from the encoded length.
        let delay = u64::from(params.delay.unwrap_or(0));
        let padding = u64::from(params.padding.unwrap_or(0));
        let frames = if kind == InputFormat::Mp3 {
            if params.delay.is_some() || params.padding.is_some() {
                params
                    .n_frames
                    .map(|encoded| {
                        encoded
                            .checked_sub(delay + padding)
                            .filter(|&frames| frames != 0)
                            .ok_or(ImportError::InvalidAudio(
                                "gapless trim exceeds encoded audio length",
                            ))
                    })
                    .transpose()?
            } else {
                // MP3 without gapless metadata can report an estimated stream length.
                None
            }
        } else {
            params.n_frames
        };
        let metadata = AudioMetadata {
            format: kind,
            sample_rate,
            channels: channels.min(2),
            source_channels: channels,
            frames,
            delay_frames: params.delay,
            padding_frames: params.padding,
        };
        let verify = reading == Reading::Exact;
        let decoder = symphonia::default::get_codecs().make(params, &DecoderOptions { verify })?;
        Ok(Self {
            track: track.id,
            start_ts: params
                .start_ts
                .checked_add(delay)
                .ok_or(ImportError::TooLarge)?,
            format,
            decoder,
            buffer: None,
            metadata,
            import: reading == Reading::Import,
        })
    }

    fn read_samples_up_to(
        mut self,
        max_frames: u64,
        mut emit: impl FnMut(&[f32]) -> Result<ControlFlow<()>, ImportError>,
    ) -> Result<u64, ImportError> {
        let channels = usize::from(self.metadata.source_channels);
        let expected = self.metadata.frames;
        let import = self.import;
        // An import that has everything it was promised has no use for the rest.
        let max_frames = max_frames.min(expected.filter(|_| import).unwrap_or(u64::MAX));
        let mut frames = 0;
        while let Some((timestamp, samples)) = self.next_samples()? {
            if !import && timestamp != frames {
                return Err(ImportError::InvalidAudio("discontinuous packet timestamps"));
            }
            let next = frames
                .checked_add((samples.len() / channels) as u64)
                .ok_or(ImportError::TooLarge)?;
            if !import && expected.is_some_and(|count| next > count) {
                return Err(ImportError::InvalidAudio(
                    "decoded frame count exceeds source length",
                ));
            }
            let end = next.min(max_frames);
            let flow = emit(&samples[..(end - frames) as usize * channels])?;
            frames = end;
            if flow.is_break()
                || frames == max_frames && (import || expected.is_none_or(|len| len > frames))
            {
                return Ok(frames);
            }
        }
        if self.decoder.finalize().verify_ok == Some(false) {
            return Err(ImportError::InvalidAudio("audio checksum mismatch"));
        }
        if frames == 0 || !import && expected.is_some_and(|count| count.min(max_frames) != frames) {
            return Err(ImportError::InvalidAudio(
                "missing or incomplete audio frames",
            ));
        }
        Ok(frames)
    }

    fn next_samples(&mut self) -> Result<Option<(u64, &[f32])>, ImportError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(CodecError::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) if self.import && !is_io_failure(&error) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                // The packet is in memory, so any error is damage. Like Nota's decoders, an MP3
                // goes on with its next frame and a FLAC ends. The FLAC packets that fail their
                // CRC never get here.
                Err(_) if self.import && self.metadata.format == InputFormat::Mp3 => continue,
                Err(_) if self.import => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let spec = *decoded.spec();
            let channels = usize::from(self.metadata.source_channels);
            if spec.rate != self.metadata.sample_rate || spec.channels.count() != channels {
                return Err(ImportError::Unsupported(
                    "sample rate or channel count changes midstream",
                ));
            }
            if decoded.frames() == 0 {
                continue;
            }
            let timestamp = packet.ts().saturating_sub(self.start_ts);
            let skip =
                usize::try_from(self.start_ts.saturating_sub(packet.ts())).unwrap_or(usize::MAX);
            let mut count = decoded.frames().saturating_sub(skip);
            if self.metadata.format == InputFormat::Mp3
                && let Some(total) = self.metadata.frames
            {
                count = count
                    .min(usize::try_from(total.saturating_sub(timestamp)).unwrap_or(usize::MAX));
            }
            if count == 0 {
                continue;
            }
            if self
                .buffer
                .as_ref()
                .is_none_or(|buffer| buffer.capacity() < decoded.capacity() * channels)
            {
                self.buffer = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
            }
            let buffer = self.buffer.as_mut().unwrap();
            buffer.copy_interleaved_ref(decoded);
            return Ok(Some((
                timestamp,
                &buffer.samples()[skip * channels..(skip + count) * channels],
            )));
        }
    }
}

pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "input must be a regular file",
        ));
    }
    File::open(path)
}

#[derive(PartialEq, Eq)]
enum SourceHeader {
    Wav,
    Aiff,
    Other,
}

fn probe_source(mut file: File, reading: Reading) -> Result<(File, SourceHeader), ImportError> {
    if !file.metadata()?.is_file() {
        return Err(ImportError::InvalidAudio("input must be a regular file"));
    }
    file.rewind()?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    let kind = match (&header[..4], &header[8..]) {
        (b"RIFF" | b"RF64", b"WAVE") => SourceHeader::Wav,
        (b"FORM", b"AIFF") => SourceHeader::Aiff,
        _ => SourceHeader::Other,
    };
    if reading != Reading::Import && kind == SourceHeader::Wav && &header[..4] == b"RIFF" {
        let declared_size = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if u64::from(declared_size) + 8 != file.metadata()?.len() {
            return Err(ImportError::InvalidAudio("inconsistent RIFF length"));
        }
    }
    file.rewind()?;
    Ok((file, kind))
}

fn append_frames(
    samples: &[f32],
    channels: u16,
    frames: &mut Vec<[f32; 2]>,
) -> Result<(), ImportError> {
    let channels = usize::from(channels);
    frames
        .try_reserve(samples.len() / channels)
        .map_err(|_| ImportError::TooLarge)?;
    for frame in samples.chunks_exact(channels) {
        let left = frame[0];
        let right = frame[1.min(channels - 1)];
        if !left.is_finite() || !right.is_finite() {
            return Err(ImportError::InvalidAudio("non-finite sample"));
        }
        frames.push([left, right]);
    }
    Ok(())
}
