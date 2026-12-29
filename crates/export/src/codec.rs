// SPDX-License-Identifier: AGPL-3.0-only
// PCM export quantization adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::num::NonZeroU32;

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream, StreamInfo};
use flacenc::config;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};
use mp3lame_encoder::{Bitrate, Builder, Encoder, FlushGap, InterleavedPcm};

use crate::{ExportError, ExportFormat, ExportOptions, Frame};

pub(super) struct Output<W: Write + Seek> {
    writer: Writer<W>,
    gain: f32,
    pcm: Quantizer,
}

enum Writer<W: Write + Seek> {
    Raw(BufWriter<W>),
    Wav(Wav<W>),
    Flac(Box<Flac<W>>),
    Mp3(Mp3Writer<W>),
}

impl<W: Write + Seek> Output<W> {
    pub fn new(
        open: impl FnOnce() -> io::Result<W>,
        options: &ExportOptions,
        frames: u64,
        gain: f32,
    ) -> Result<Self, ExportError> {
        use ExportFormat::*;

        let rate = options.sample_rate;
        let bits = match options.format {
            Wav16 | Flac16 => 16,
            Wav24 | Flac24 => 24,
            F32le | WavF32 => 32,
            Mp3 => 0,
        };
        let writer = match options.format {
            F32le => Writer::Raw(BufWriter::new(open()?)),
            Wav16 | Wav24 | WavF32 => {
                if frames > (u64::from(u32::MAX) - 64) / (u64::from(bits) / 4)
                    || rate.checked_mul(u32::from(bits) / 4).is_none()
                {
                    return Err(ExportError::Invalid("audio exceeds RIFF WAV limits"));
                }
                Writer::Wav(Wav::new(BufWriter::new(open()?), rate, bits)?)
            }
            Flac16 | Flac24 => {
                if frames >= (1 << 36) || !(1..=655_350).contains(&rate) {
                    return Err(ExportError::Invalid(
                        "unsupported FLAC length or sample rate",
                    ));
                }
                Writer::Flac(Box::new(Flac::new(BufWriter::new(open()?), rate, bits)?))
            }
            Mp3 => {
                if !matches!(rate, 44_100 | 48_000) {
                    return Err(ExportError::Invalid("MP3 requires 44100 or 48000 Hz"));
                }
                let bitrate = match options.mp3_bitrate_kbps {
                    128 => Bitrate::Kbps128,
                    192 => Bitrate::Kbps192,
                    256 => Bitrate::Kbps256,
                    320 => Bitrate::Kbps320,
                    _ => return Err(ExportError::Invalid("unsupported MP3 bitrate")),
                };
                Writer::Mp3(Mp3Writer::new(BufWriter::new(open()?), rate, bitrate)?)
            }
        };
        Ok(Self {
            writer,
            gain,
            pcm: Quantizer {
                bits,
                dither: (bits == 16 && options.dither).then_some(NotaDither {
                    random: if options.format == Flac16 {
                        0x6d2b_79f5
                    } else {
                        0x157c_d4a3
                    },
                    previous: 0.0,
                }),
            },
        })
    }

    pub fn write(&mut self, frames: &[Frame]) -> Result<(), ExportError> {
        let samples = frames
            .as_flattened()
            .iter()
            .map(|&sample| sample * self.gain);
        match &mut self.writer {
            Writer::Raw(raw) => {
                for value in samples {
                    raw.write_all(&value.to_le_bytes())?;
                }
            }
            Writer::Wav(wav) if self.pcm.bits == 32 => {
                for value in samples {
                    wav.write(&value.to_le_bytes())?;
                }
            }
            Writer::Wav(wav) => {
                let bytes = usize::from(self.pcm.bits / 8);
                for value in samples {
                    wav.write(&self.pcm.wav(value).to_le_bytes()[..bytes])?;
                }
            }
            Writer::Flac(flac) => {
                for value in samples {
                    flac.pending.push(self.pcm.flac(value));
                    if flac.pending.len() == 2 * Flac::<W>::BLOCK {
                        flac.write_frame()?;
                    }
                }
            }
            Writer::Mp3(mp3) => mp3.write(samples)?,
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(), ExportError> {
        match self.writer {
            Writer::Raw(mut raw) => Ok(raw.flush()?),
            Writer::Wav(wav) => wav.finish(),
            Writer::Flac(flac) => flac.finish(),
            Writer::Mp3(mp3) => mp3.finish(),
        }
    }
}

struct Quantizer {
    bits: u16,
    dither: Option<NotaDither>,
}

struct NotaDither {
    random: u32,
    previous: f32,
}

impl Quantizer {
    fn dithered(&mut self, sample: f32) -> f32 {
        let Some(state) = &mut self.dither else {
            return sample;
        };
        let current = uniform(&mut state.random);
        let noise = current - state.previous;
        state.previous = current;
        sample + noise / 32767.0
    }

    // WavWriter rounds ties to even and clips signed 16-bit codes after rounding.
    fn wav(&mut self, sample: f32) -> i32 {
        if self.bits == 16 {
            (self.dithered(sample) * 32767.0)
                .round_ties_even()
                .clamp(-32768.0, 32767.0) as i32
        } else {
            (sample.clamp(-1.0, 1.0) * 8388607.0).round_ties_even() as i32
        }
    }

    // Nota's native PcmDitherConverter clips before dither and uses std::lround.
    fn flac(&mut self, sample: f32) -> i32 {
        let scale = if self.bits == 16 { 32767.0 } else { 8388607.0 };
        let sample = self.dithered(sample.clamp(-1.0, 1.0));
        (sample.clamp(-1.0, 1.0) * scale).round() as i32
    }
}

fn uniform(state: &mut u32) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    (*state >> 8) as f32 / 16_777_216.0
}

/// Nota writes the plain 44-byte header at every depth (WavWriter.cs 64-88).
struct Wav<W: Write + Seek> {
    writer: BufWriter<W>,
    bytes: u32,
}

impl<W: Write + Seek> Wav<W> {
    fn new(mut writer: BufWriter<W>, rate: u32, bits: u16) -> io::Result<Self> {
        const CHANNELS: u16 = 2;
        const PCM: u16 = 1;
        const FLOAT: u16 = 3;

        let format = if bits == 32 { FLOAT } else { PCM };
        let align = CHANNELS * bits / 8;
        writer.write_all(b"RIFF\0\0\0\0WAVEfmt ")?;
        writer.write_all(&16_u32.to_le_bytes())?;
        writer.write_all(&format.to_le_bytes())?;
        writer.write_all(&CHANNELS.to_le_bytes())?;
        writer.write_all(&rate.to_le_bytes())?;
        writer.write_all(&(rate * u32::from(align)).to_le_bytes())?;
        writer.write_all(&align.to_le_bytes())?;
        writer.write_all(&bits.to_le_bytes())?;
        writer.write_all(b"data\0\0\0\0")?;
        Ok(Self { writer, bytes: 0 })
    }

    fn write(&mut self, sample: &[u8]) -> Result<(), ExportError> {
        self.bytes = self
            .bytes
            .checked_add(sample.len() as u32)
            .ok_or(ExportError::Invalid("audio exceeds RIFF WAV limits"))?;
        Ok(self.writer.write_all(sample)?)
    }

    fn finish(mut self) -> Result<(), ExportError> {
        self.writer.seek(SeekFrom::Start(4))?;
        self.writer.write_all(&(36 + self.bytes).to_le_bytes())?;
        self.writer.seek(SeekFrom::Start(40))?;
        self.writer.write_all(&self.bytes.to_le_bytes())?;
        Ok(self.writer.flush()?)
    }
}

struct Flac<W: Write + Seek> {
    writer: BufWriter<W>,
    config: Verified<config::Encoder>,
    info: StreamInfo,
    digest: Context,
    buffer: FrameBuf,
    bitstream: ByteSink,
    pending: Vec<i32>,
    frame_number: usize,
}

impl<W: Write + Seek> Flac<W> {
    const BLOCK: usize = 4096;

    fn new(mut writer: BufWriter<W>, rate: u32, bits: u16) -> Result<Self, ExportError> {
        let bits = usize::from(bits);
        let info = StreamInfo::new(rate as usize, 2, bits).map_err(encoding)?;
        let mut bitstream = ByteSink::new();
        Stream::with_stream_info(info.clone())
            .write(&mut bitstream)
            .map_err(encoding)?;
        writer.write_all(bitstream.as_slice())?;
        let config = config::Encoder::default()
            .into_verified()
            .map_err(|(_config, error)| encoding(error))?;
        Ok(Self {
            writer,
            config,
            info,
            digest: Context::new(bits, 2),
            buffer: FrameBuf::with_size(2, Self::BLOCK).map_err(encoding)?,
            bitstream,
            pending: Vec::with_capacity(Self::BLOCK * 2),
            frame_number: 0,
        })
    }

    fn write_frame(&mut self) -> Result<(), ExportError> {
        self.buffer
            .fill_interleaved(&self.pending)
            .map_err(encoding)?;
        self.digest
            .fill_interleaved(&self.pending)
            .map_err(encoding)?;
        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &self.buffer,
            self.frame_number,
            &self.info,
        )
        .map_err(encoding)?;
        self.frame_number += 1;
        self.info.update_frame_info(&frame);
        self.pending.clear();
        self.bitstream.clear();
        frame.write(&mut self.bitstream).map_err(encoding)?;
        self.writer.write_all(self.bitstream.as_slice())?;
        Ok(())
    }

    fn finish(mut self) -> Result<(), ExportError> {
        if !self.pending.is_empty() {
            self.write_frame()?;
        }
        // In a fixed-block stream the final short frame does not set the block size.
        self.info
            .set_block_sizes(Self::BLOCK, Self::BLOCK)
            .map_err(encoding)?;
        self.info.set_md5_digest(&self.digest.md5_digest());
        self.bitstream.clear();
        Stream::with_stream_info(self.info)
            .write(&mut self.bitstream)
            .map_err(encoding)?;
        self.writer.seek(SeekFrom::Start(0))?;
        self.writer.write_all(self.bitstream.as_slice())?;
        self.writer.flush()?;
        Ok(())
    }
}

struct Mp3Writer<W: Write + Seek> {
    writer: BufWriter<W>,
    encoder: Encoder,
    output: Vec<u8>,
    samples: Vec<f32>,
}

impl<W: Write + Seek> Mp3Writer<W> {
    fn new(writer: BufWriter<W>, rate: u32, bitrate: Bitrate) -> Result<Self, ExportError> {
        let encoder = Builder::new()
            .ok_or(ExportError::Invalid("could not allocate an MP3 encoder"))?
            .with_num_channels(2)
            .and_then(|builder| builder.with_sample_rate(rate))
            .and_then(|builder| builder.with_output_sample_rate(NonZeroU32::new(rate)))
            .and_then(|builder| builder.with_brate(bitrate))
            .and_then(|builder| builder.with_to_write_vbr_tag(true))
            .and_then(Builder::build)
            .map_err(encoding)?;
        Ok(Self {
            writer,
            encoder,
            output: Vec::new(),
            samples: Vec::new(),
        })
    }

    fn write(&mut self, samples: impl Iterator<Item = f32>) -> Result<(), ExportError> {
        self.samples.clear();
        self.samples.extend(samples);
        self.output.clear();
        self.output
            .reserve(mp3lame_encoder::max_required_buffer_size(
                self.samples.len() / 2,
            ));
        self.encoder
            .encode_to_vec(InterleavedPcm(&self.samples), &mut self.output)
            .map_err(encoding)?;
        self.writer.write_all(&self.output)?;
        Ok(())
    }

    fn finish(mut self) -> Result<(), ExportError> {
        self.output.clear();
        self.output
            .reserve(mp3lame_encoder::max_required_buffer_size(0));
        self.encoder
            .flush_to_vec::<FlushGap>(&mut self.output)
            .map_err(encoding)?;
        self.writer.write_all(&self.output)?;
        self.output.clear();
        self.output.reserve(self.encoder.lame_tag_size());
        self.encoder
            .lame_tag_encode_to_vec(&mut self.output)
            .ok_or(ExportError::Invalid("could not write MP3 gapless metadata"))?;
        self.writer
            .seek(SeekFrom::Start(self.encoder.id3v2_tag_size() as u64))?;
        self.writer.write_all(&self.output)?;
        self.writer.flush()?;
        Ok(())
    }
}

fn encoding(error: impl std::fmt::Display) -> ExportError {
    ExportError::Encoding(error.to_string())
}
