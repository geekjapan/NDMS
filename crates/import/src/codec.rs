// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::Path;

use ndms_media::Audio;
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
    let (source, wav) = probe_source(file)?;
    if wav {
        let (audio, channels) = Audio::read_wav_file(&source)?;
        if audio.frames.is_empty() {
            return Err(ImportError::InvalidAudio("no audio frames"));
        }
        return Ok(DecodedAudio {
            metadata: AudioMetadata {
                format: InputFormat::Wav,
                sample_rate: audio.sample_rate,
                channels,
                frames: Some(audio.frames.len() as u64),
                delay_frames: None,
                padding_frames: None,
            },
            audio,
        });
    }

    let mut stream = PacketStream::open(source, false, true)?;
    let mut metadata = stream.metadata;
    let mut frames = Vec::new();
    while let Some((timestamp, samples)) = stream.next_samples()? {
        if timestamp != (frames.len() as u64) {
            return Err(ImportError::InvalidAudio("discontinuous packet timestamps"));
        }
        append_frames(samples, metadata.channels, &mut frames)?;
        if metadata
            .frames
            .is_some_and(|count| (frames.len() as u64) > count)
        {
            return Err(ImportError::InvalidAudio(
                "decoded frame count exceeds source length",
            ));
        }
    }
    if frames.is_empty()
        || metadata
            .frames
            .is_some_and(|count| count != frames.len() as u64)
    {
        return Err(ImportError::InvalidAudio(
            "missing or incomplete audio frames",
        ));
    }
    if stream.decoder.finalize().verify_ok == Some(false) {
        return Err(ImportError::InvalidAudio("audio checksum mismatch"));
    }
    metadata.frames = Some(frames.len() as u64);
    Ok(DecodedAudio {
        audio: Audio {
            sample_rate: metadata.sample_rate,
            frames,
        },
        metadata,
    })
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
