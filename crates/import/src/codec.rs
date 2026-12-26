// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::Path;

use ndms_media::{Audio, WavReader};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_FLAC, CODEC_TYPE_MP3, CODEC_TYPE_PCM_F32LE, CODEC_TYPE_PCM_S16LE,
    CODEC_TYPE_PCM_S24LE, CODEC_TYPE_PCM_S32LE, Decoder, DecoderOptions,
};
use symphonia::core::errors::Error as CodecError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::ImportError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputFormat {
    Wav,
    Flac,
    Mp3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioMetadata {
    pub format: InputFormat,
    pub sample_rate: u32,
    pub channels: u16,
    /// Playable frames after trim. A preview may not know the exact length until decode.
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
}

/// Decode a content-detected WAV, FLAC or MP3 to stereo float frames and the original channel count.
pub fn decode(path: &Path) -> Result<(Audio, u16), ImportError> {
    decode_file(open_file(path)?)
}

/// Decode an opened regular file from the beginning.
pub fn decode_file(file: File) -> Result<(Audio, u16), ImportError> {
    let decoded = decode_file_with_metadata(file)?;
    Ok((decoded.audio, decoded.metadata.channels))
}

/// Decode a complete input off the audio thread, applying source-signaled gapless trim.
pub fn decode_with_metadata(path: &Path) -> Result<DecodedAudio, ImportError> {
    decode_file_with_metadata(open_file(path)?)
}

fn decode_file_with_metadata(file: File) -> Result<DecodedAudio, ImportError> {
    let blocks = AudioBlocks::open(file)?;
    let mut metadata = blocks.metadata();
    let mut frames = Vec::new();
    if metadata.format == InputFormat::Wav {
        frames
            .try_reserve_exact(metadata.frames.unwrap() as usize)
            .map_err(|_| ImportError::TooLarge)?;
    }
    metadata.frames = Some(blocks.read(|block| {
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
    })
}

pub(crate) struct AudioBlocks {
    source: BlockSource,
    metadata: AudioMetadata,
}

enum BlockSource {
    Wav(WavReader),
    Compressed(PacketStream),
}

impl AudioBlocks {
    pub(crate) fn open(file: File) -> Result<Self, ImportError> {
        let (file, wav) = probe_source(file)?;
        let (source, metadata) = if wav {
            let reader = WavReader::open(file)?;
            if reader.is_empty() {
                return Err(ImportError::InvalidAudio("no audio frames"));
            }
            let metadata = AudioMetadata {
                format: InputFormat::Wav,
                sample_rate: reader.sample_rate(),
                channels: reader.channels(),
                frames: Some(reader.len() as u64),
                delay_frames: None,
                padding_frames: None,
            };
            (BlockSource::Wav(reader), metadata)
        } else {
            let stream = PacketStream::open(file, false, true)?;
            let metadata = stream.metadata;
            (BlockSource::Compressed(stream), metadata)
        };
        Ok(Self { source, metadata })
    }

    pub(crate) fn metadata(&self) -> AudioMetadata {
        self.metadata
    }

    pub(crate) fn read(
        self,
        mut emit: impl FnMut(&Audio) -> Result<(), ImportError>,
    ) -> Result<u64, ImportError> {
        let mut frames = 0;
        let mut block = Audio {
            sample_rate: self.metadata.sample_rate,
            frames: Vec::new(),
        };
        match self.source {
            BlockSource::Wav(mut reader) => {
                block.frames.resize(8192, [0.0; 2]);
                while frames < reader.len() as u64 {
                    let count = reader.read_frames(frames as usize, &mut block.frames)?;
                    block.frames.truncate(count);
                    emit(&block)?;
                    frames += count as u64;
                }
            }
            BlockSource::Compressed(mut stream) => {
                while let Some((timestamp, samples)) = stream.next_samples()? {
                    if timestamp != frames {
                        return Err(ImportError::InvalidAudio("discontinuous packet timestamps"));
                    }
                    block.frames.clear();
                    append_frames(samples, self.metadata.channels, &mut block.frames)?;
                    frames = frames
                        .checked_add(block.frames.len() as u64)
                        .ok_or(ImportError::TooLarge)?;
                    if self.metadata.frames.is_some_and(|count| frames > count) {
                        return Err(ImportError::InvalidAudio(
                            "decoded frame count exceeds source length",
                        ));
                    }
                    emit(&block)?;
                }
                if stream.decoder.finalize().verify_ok == Some(false) {
                    return Err(ImportError::InvalidAudio("audio checksum mismatch"));
                }
            }
        }
        if frames == 0 || self.metadata.frames.is_some_and(|count| count != frames) {
            return Err(ImportError::InvalidAudio(
                "missing or incomplete audio frames",
            ));
        }
        Ok(frames)
    }
}

/// Blocking, bounded-memory preview. Read windows from a worker, not an audio callback.
/// Staged WAV files support direct seeking. MP3 accurate seeks may scan compressed packets.
pub struct Preview {
    stream: PacketStream,
}

impl Preview {
    pub fn open(path: &Path) -> Result<Self, ImportError> {
        let (source, wav) = probe_source(open_file(path)?)?;
        Ok(Self {
            stream: PacketStream::open(source, wav, false)?,
        })
    }

    pub fn metadata(&self) -> AudioMetadata {
        self.stream.metadata
    }

    /// Return up to `count` stereo frames starting at the gapless sample position `start`.
    pub fn read_frames(&mut self, start: u64, count: usize) -> Result<Vec<[f32; 2]>, ImportError> {
        let metadata = self.stream.metadata;
        let mut frames = Vec::new();
        if count == 0 || metadata.frames.is_some_and(|total| start >= total) {
            return Ok(frames);
        }
        let count = metadata.frames.map_or(count, |total| {
            count.min(usize::try_from(total - start).unwrap_or(usize::MAX))
        });
        // Prime MP3's synthesis filter after reset, in addition to the decoder's bit reservoir.
        let seek_frame = if metadata.format == InputFormat::Mp3 {
            start.saturating_sub(4 * 1152)
        } else {
            start
        };
        let ts = self
            .stream
            .start_ts
            .checked_add(seek_frame)
            .ok_or(ImportError::TooLarge)?;
        self.stream.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts,
                track_id: self.stream.track,
            },
        )?;
        self.stream.decoder.reset();
        let channels = usize::from(metadata.channels);
        let mut next = start;
        while let Some((timestamp, samples)) = self.stream.next_samples()? {
            let packet_frames = samples.len() / channels;
            let skip = usize::try_from(next.saturating_sub(timestamp)).unwrap_or(usize::MAX);
            if skip >= packet_frames {
                continue;
            }
            if timestamp > next {
                return Err(ImportError::InvalidAudio("seek skipped requested frames"));
            }
            let take = (packet_frames - skip).min(count - frames.len());
            append_frames(
                &samples[skip * channels..(skip + take) * channels],
                metadata.channels,
                &mut frames,
            )?;
            if frames.len() == count {
                break;
            }
            next = next.checked_add(take as u64).ok_or(ImportError::TooLarge)?;
        }
        if metadata.frames.is_some() && frames.len() != count {
            return Err(ImportError::InvalidAudio("incomplete preview window"));
        }
        Ok(frames)
    }
}

struct PacketStream {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    buffer: Option<SampleBuffer<f32>>,
    track: u32,
    start_ts: u64,
    metadata: AudioMetadata,
}

impl PacketStream {
    fn open(file: File, wav: bool, verify: bool) -> Result<Self, ImportError> {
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
            CODEC_TYPE_FLAC if !wav => InputFormat::Flac,
            CODEC_TYPE_MP3 if !wav => InputFormat::Mp3,
            CODEC_TYPE_PCM_S16LE | CODEC_TYPE_PCM_S24LE | CODEC_TYPE_PCM_S32LE
            | CODEC_TYPE_PCM_F32LE
                if wav =>
            {
                InputFormat::Wav
            }
            _ => return Err(ImportError::Unsupported("expected WAV, FLAC or MP3")),
        };
        let sample_rate = params
            .sample_rate
            .filter(|&rate| rate != 0)
            .ok_or(ImportError::InvalidAudio("missing sample rate"))?;
        let channels = match params.channels.map(|channels| channels.count()) {
            Some(1) => 1,
            Some(2) => 2,
            _ => return Err(ImportError::Unsupported("expected mono or stereo")),
        };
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
            channels,
            frames,
            delay_frames: params.delay,
            padding_frames: params.padding,
        };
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
        })
    }

    fn next_samples(&mut self) -> Result<Option<(u64, &[f32])>, ImportError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(CodecError::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = self.decoder.decode(&packet)?;
            let spec = *decoded.spec();
            let channels = usize::from(self.metadata.channels);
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

fn probe_source(mut file: File) -> Result<(File, bool), ImportError> {
    if !file.metadata()?.is_file() {
        return Err(ImportError::InvalidAudio("input must be a regular file"));
    }
    file.rewind()?;
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    let wav = &header[0..4] == b"RIFF" && &header[8..] == b"WAVE";
    if wav {
        let declared_size = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if u64::from(declared_size) + 8 != file.metadata()?.len() {
            return Err(ImportError::InvalidAudio("inconsistent RIFF length"));
        }
    }
    file.rewind()?;
    Ok((file, wav))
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
        let right = frame[channels - 1];
        if !left.is_finite() || !right.is_finite() {
            return Err(ImportError::InvalidAudio("non-finite sample"));
        }
        frames.push([left, right]);
    }
    Ok(())
}
