// SPDX-License-Identifier: AGPL-3.0-only
// PCM16 quantization derived from PcmDitherConverter.h, Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use crate::{Audio, MediaError, OutputFormat, allocate_frames, validate_frame};

/// Sample representation in the WAV container, before conversion to float32.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Pcm8,
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
    Float64,
}

impl Encoding {
    fn bytes(self) -> u16 {
        match self {
            Self::Pcm8 => 1,
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Pcm32 | Self::Float32 => 4,
            Self::Float64 => 8,
        }
    }

    fn decode(self, bytes: &[u8]) -> f32 {
        match self {
            Self::Pcm8 => (f32::from(bytes[0]) - 128.0) / 128.0,
            Self::Pcm16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0,
            Self::Pcm24 => {
                i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]]) as f32 / 2147483648.0
            }
            Self::Pcm32 => i32::from_le_bytes(bytes.try_into().unwrap()) as f32 / 2147483648.0,
            Self::Float32 => f32::from_le_bytes(bytes.try_into().unwrap()),
            Self::Float64 => f64::from_le_bytes(bytes.try_into().unwrap()) as f32,
        }
    }
}

#[derive(Debug)]
struct WaveFormat {
    sample_rate: u32,
    channels: u16,
    encoding: Encoding,
}

impl WaveFormat {
    fn frame_size(&self) -> usize {
        usize::from(self.encoding.bytes() * self.channels)
    }

    fn read(input: &mut impl Read, size: u32, chamber: bool) -> Result<Self, MediaError> {
        if size < 16 || size == 17 {
            return Err(MediaError::InvalidWav("truncated fmt chunk"));
        }
        let fmt = read_bytes::<16>(input)?;
        let mut tag = le_u16(&fmt[0..2]);
        let channels = le_u16(&fmt[2..4]);
        let sample_rate = le_u32(&fmt[4..8]);
        let byte_rate = le_u32(&fmt[8..12]);
        let block_align = le_u16(&fmt[12..14]);
        let bits = le_u16(&fmt[14..16]);

        let (limit, expected) = if chamber {
            (256, "expected 1 to 256 channels")
        } else {
            (2, "expected mono or stereo")
        };
        if !(1..=limit).contains(&channels) {
            return Err(MediaError::UnsupportedWav(expected));
        }
        if sample_rate == 0 {
            return Err(MediaError::InvalidSampleRate(sample_rate));
        }

        if size >= 18 {
            let extra_size = u32::from(u16::from_le_bytes(read_bytes::<2>(input)?));
            if extra_size != size - 18 {
                return Err(MediaError::InvalidWav("inconsistent fmt extension size"));
            }
            if tag == 0xfffe {
                if extra_size < 22 {
                    return Err(MediaError::InvalidWav("truncated extensible fmt"));
                }
                let extension = read_bytes::<22>(input)?;
                let valid_bits = le_u16(&extension[0..2]);
                let channel_mask = le_u32(&extension[2..6]);
                // Speaker positions carry no meaning for an impulse response.
                if !chamber && channel_mask != 0 && channel_mask.count_ones() != u32::from(channels)
                {
                    return Err(MediaError::InvalidWav("inconsistent channel mask"));
                }
                let guid_tail = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
                if extension[8..] != guid_tail {
                    return Err(MediaError::UnsupportedWav("unknown extensible subformat"));
                }
                tag = le_u16(&extension[6..8]);
                if valid_bits == 0 || valid_bits > bits || (tag == 3 && valid_bits != bits) {
                    return Err(MediaError::InvalidWav("inconsistent valid bits per sample"));
                }
            }
        } else if tag == 0xfffe {
            return Err(MediaError::InvalidWav("missing extensible fmt"));
        }

        let encoding = match (tag, bits) {
            (1, 8) => Encoding::Pcm8,
            (1, 16) => Encoding::Pcm16,
            (1, 24) => Encoding::Pcm24,
            (1, 32) => Encoding::Pcm32,
            (3, 32) => Encoding::Float32,
            (3, 64) => Encoding::Float64,
            _ => return Err(MediaError::UnsupportedWav("unknown encoding or bit depth")),
        };
        if block_align != channels * encoding.bytes()
            || sample_rate.checked_mul(u32::from(block_align)) != Some(byte_rate)
        {
            return Err(MediaError::InvalidWav(
                "inconsistent block align or byte rate",
            ));
        }
        Ok(Self {
            sample_rate,
            channels,
            encoding,
        })
    }
}

#[derive(Debug)]
struct WaveLayout {
    format: WaveFormat,
    data_offset: u64,
    frames: usize,
    /// Frames named by the data chunk. An import can hold fewer.
    declared: usize,
}

struct Rf64 {
    riff_size: u64,
    data_size: u64,
    frames: u64,
}

impl Rf64 {
    fn read(input: &mut impl Read) -> Result<Self, MediaError> {
        let ds64 = read_bytes::<36>(input)?;
        if &ds64[..4] != b"ds64" || le_u32(&ds64[4..8]) != 28 || le_u32(&ds64[32..]) != 0 {
            return Err(MediaError::UnsupportedWav(
                "expected a single RF64 data extent",
            ));
        }
        Ok(Self {
            riff_size: u64::from_le_bytes(ds64[8..16].try_into().unwrap()),
            data_size: u64::from_le_bytes(ds64[16..24].try_into().unwrap()),
            frames: u64::from_le_bytes(ds64[24..32].try_into().unwrap()),
        })
    }
}

impl WaveLayout {
    fn read(
        input: &mut (impl Read + Seek),
        file_size: u64,
        chamber: bool,
    ) -> Result<Self, MediaError> {
        input.seek(SeekFrom::Start(0))?;
        let header = read_bytes::<12>(input)?;
        let declared = le_u32(&header[4..8]);
        let rf64 = match (&header[..4], &header[8..]) {
            (b"RIFF", b"WAVE") => None,
            (b"RF64", b"WAVE") if declared == u32::MAX => Some(Rf64::read(input)?),
            _ => {
                return Err(MediaError::UnsupportedWav(
                    "expected little-endian RIFF or RF64 WAVE",
                ));
            }
        };
        let riff_end = rf64
            .as_ref()
            .map_or(u64::from(declared), |ds| ds.riff_size)
            .checked_add(8)
            .ok_or(MediaError::TooLarge)?;
        let mut offset = if rf64.is_some() { 48 } else { 12 };
        if riff_end < offset || riff_end != file_size {
            return Err(MediaError::InvalidWav("inconsistent RIFF length"));
        }

        let mut format = None;
        let mut data = None;
        while offset < riff_end {
            if riff_end - offset < 8 {
                return Err(MediaError::InvalidWav("truncated chunk header"));
            }
            let chunk = read_bytes::<8>(input)?;
            let declared = le_u32(&chunk[4..8]);
            let size = match (&rf64, &chunk[..4]) {
                (Some(ds), b"data") if declared == u32::MAX => ds.data_size,
                (Some(_), b"data" | b"ds64") => {
                    return Err(MediaError::InvalidWav("invalid RF64 chunk"));
                }
                _ => u64::from(declared),
            };
            let payload = offset + 8;
            offset = payload.checked_add(size).ok_or(MediaError::TooLarge)?;
            // Nota's mono PCM24 kit writer omits the pad after the last sample.
            if offset != riff_end || &chunk[..4] != b"data" {
                offset = offset.checked_add(size % 2).ok_or(MediaError::TooLarge)?;
            }
            if offset > riff_end {
                return Err(MediaError::InvalidWav("truncated chunk or padding"));
            }
            match &chunk[0..4] {
                b"fmt " if format.is_none() => {
                    format = Some(WaveFormat::read(input, declared, chamber)?)
                }
                b"data" if format.is_some() && data.is_none() => data = Some((payload, size)),
                b"fmt " | b"data" => {
                    return Err(MediaError::InvalidWav("unexpected fmt or data chunk"));
                }
                _ => {}
            }
            input.seek(SeekFrom::Start(offset))?;
        }
        let format = format.ok_or(MediaError::InvalidWav("missing fmt chunk"))?;
        let (data_offset, data_size) = data.ok_or(MediaError::InvalidWav("missing data chunk"))?;
        let bytes = usize::try_from(data_size).map_err(|_| MediaError::TooLarge)?;
        if bytes % format.frame_size() != 0 {
            return Err(MediaError::InvalidWav("data ends in a partial frame"));
        }
        let frames = bytes / format.frame_size();
        if rf64.is_some_and(|ds| ds.frames != 0 && ds.frames != frames as u64) {
            return Err(MediaError::InvalidWav("inconsistent RF64 sample count"));
        }
        Ok(Self {
            frames,
            format,
            data_offset,
            declared: frames,
        })
    }

    /// Find the audio in a file that may be cut short, the way Nota's importer does: skip the RIFF
    /// length, stop at the first data chunk and keep the whole frames that the file still holds.
    fn read_import(
        input: &mut (impl Read + Seek),
        file_size: u64,
        chamber: bool,
    ) -> Result<Self, MediaError> {
        input.seek(SeekFrom::Start(0))?;
        let header = read_bytes::<12>(input)?;
        let declared = le_u32(&header[4..8]);
        let (rf64, mut offset) = match (&header[..4], &header[8..]) {
            // The shortest header a reader can use is 36 bytes.
            (b"RIFF", b"WAVE") if declared >= 36 => (None, 12),
            (b"RF64", b"WAVE") if declared == u32::MAX => (Some(Rf64::read(input)?), 48),
            _ => {
                return Err(MediaError::UnsupportedWav(
                    "expected little-endian RIFF or RF64 WAVE",
                ));
            }
        };
        let mut format = None;
        while offset + 8 <= file_size {
            let chunk = read_bytes::<8>(input)?;
            let declared = le_u32(&chunk[4..8]);
            let payload = offset + 8;
            if &chunk[..4] == b"data" {
                let format: WaveFormat =
                    format.ok_or(MediaError::InvalidWav("missing fmt chunk"))?;
                let available = file_size - payload;
                let size = match &rf64 {
                    Some(ds) if declared == u32::MAX => ds.data_size,
                    // Recorders leave this value when they never come back to the header.
                    None if declared == u32::MAX => available,
                    _ => u64::from(declared),
                };
                let frames = |bytes: u64| {
                    usize::try_from(bytes / format.frame_size() as u64)
                        .map_err(|_| MediaError::TooLarge)
                };
                return Ok(Self {
                    data_offset: payload,
                    frames: frames(size.min(available))?,
                    declared: frames(size)?,
                    format,
                });
            }
            if &chunk[..4] == b"fmt " && format.is_none() {
                format = Some(WaveFormat::read(input, declared, chamber)?);
            }
            offset = payload + u64::from(declared) + u64::from(declared % 2);
            input.seek(SeekFrom::Start(offset))?;
        }
        Err(MediaError::InvalidWav("missing data chunk"))
    }

    fn decode<const N: usize>(
        &self,
        input: &mut (impl Read + Seek),
        start: usize,
        length: usize,
        mut emit: impl FnMut([f32; N]),
    ) -> Result<(), MediaError> {
        let format = &self.format;
        let sample_size = usize::from(format.encoding.bytes());
        let channels = usize::from(format.channels);
        self.read_frames(input, start, length, |index, frame| {
            let samples = std::array::from_fn(|channel| {
                let offset = channel.min(channels - 1) * sample_size;
                format.encoding.decode(&frame[offset..offset + sample_size])
            });
            validate_frame(samples, index)?;
            emit(samples);
            Ok(())
        })
    }

    /// Pass the index and the encoded bytes of each frame to `emit`.
    fn read_frames(
        &self,
        input: &mut (impl Read + Seek),
        start: usize,
        length: usize,
        mut emit: impl FnMut(usize, &[u8]) -> Result<(), MediaError>,
    ) -> Result<(), MediaError> {
        let frame_size = self.format.frame_size();
        input.seek(SeekFrom::Start(
            self.data_offset + (start * frame_size) as u64,
        ))?;
        let mut remaining = length * frame_size;
        let mut index = start;
        let mut buffer = [0; 8192];
        let block = buffer.len() / frame_size * frame_size;
        while remaining != 0 {
            let count = remaining.min(block);
            input.read_exact(&mut buffer[..count])?;
            for frame in buffer[..count].chunks_exact(frame_size) {
                emit(index, frame)?;
                index += 1;
            }
            remaining -= count;
        }
        Ok(())
    }
}

/// Seekable WAV decoder for control-side range reads without a full-file PCM allocation.
#[derive(Debug)]
pub struct WavReader {
    input: BufReader<File>,
    layout: WaveLayout,
}

impl WavReader {
    pub fn open(file: File) -> Result<Self, MediaError> {
        Self::open_bounded(file, u64::MAX)
    }

    pub fn open_bounded(file: File, max_bytes: u64) -> Result<Self, MediaError> {
        Self::open_channels(file, max_bytes, false)
    }

    /// Open an impulse-response WAV with any channel count. Read it with `read_interleaved`.
    pub fn open_chamber(file: File) -> Result<Self, MediaError> {
        Self::open_channels(file, u64::MAX, true)
    }

    fn open_channels(file: File, max_bytes: u64, chamber: bool) -> Result<Self, MediaError> {
        let file_size = file.metadata()?.len();
        if file_size > max_bytes {
            return Err(MediaError::TooLarge);
        }
        let mut input = BufReader::new(file);
        let layout = WaveLayout::read(&mut input, file_size, chamber)?;
        Ok(Self { input, layout })
    }

    /// Open a file the user is importing. A cut or mislabelled file yields the whole frames before
    /// its end. Project assets require an exact extent, so they use the other constructors.
    pub fn open_import(file: File, chamber: bool) -> Result<Self, MediaError> {
        let file_size = file.metadata()?.len();
        let mut input = BufReader::new(file);
        let layout = WaveLayout::read_import(&mut input, file_size, chamber)?;
        Ok(Self { input, layout })
    }

    /// Frames named by the header. Only [`Self::open_import`] can return fewer.
    pub fn declared_len(&self) -> usize {
        self.layout.declared
    }

    pub fn sample_rate(&self) -> u32 {
        self.layout.format.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.layout.format.channels
    }

    pub fn encoding(&self) -> Encoding {
        self.layout.format.encoding
    }

    pub fn len(&self) -> usize {
        self.layout.frames
    }

    pub fn is_empty(&self) -> bool {
        self.layout.frames == 0
    }

    /// Check the entire stream, including non-finite samples, without retaining the PCM.
    pub fn validate_samples(&mut self) -> Result<(), MediaError> {
        self.layout
            .decode::<4>(&mut self.input, 0, self.layout.frames, |_| {})
    }

    /// Decode at most `out.len()` frames, leaving any tail after EOF untouched.
    pub fn read_frames(&mut self, start: usize, out: &mut [[f32; 2]]) -> Result<usize, MediaError> {
        if self.channels() > 2 {
            return Err(MediaError::UnsupportedWav("expected mono or stereo"));
        }
        let length = self.layout.frames.saturating_sub(start).min(out.len());
        if length != 0 {
            let mut frames = out.iter_mut();
            self.layout
                .decode(&mut self.input, start, length, |value| {
                    *frames.next().expect("frame within requested output") = value;
                })?;
        }
        Ok(length)
    }

    /// Decode every channel in file order. `out` holds whole frames, and any tail after EOF is
    /// left untouched. Returns the number of frames.
    pub fn read_interleaved(&mut self, start: usize, out: &mut [f32]) -> Result<usize, MediaError> {
        let WaveFormat {
            channels, encoding, ..
        } = self.layout.format;
        let mut frames = out.chunks_exact_mut(usize::from(channels));
        let length = self.layout.frames.saturating_sub(start).min(frames.len());
        if length != 0 {
            self.layout
                .read_frames(&mut self.input, start, length, |frame, bytes| {
                    let out = frames.next().expect("frame within requested output");
                    let samples = bytes.chunks_exact(usize::from(encoding.bytes()));
                    for (channel, (sample, bytes)) in out.iter_mut().zip(samples).enumerate() {
                        *sample = encoding.decode(bytes);
                        if !sample.is_finite() {
                            return Err(MediaError::NonFiniteSample { frame, channel });
                        }
                    }
                    Ok(())
                })?;
        }
        Ok(length)
    }
}

/// An open WAV capability shared by control-side readers and background workers.
#[derive(Debug)]
pub struct DiskAudio {
    reader: Mutex<WavReader>,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: usize,
}

impl DiskAudio {
    pub fn new(reader: WavReader) -> Self {
        Self {
            sample_rate: reader.sample_rate(),
            channels: reader.channels(),
            frames: reader.len(),
            reader: Mutex::new(reader),
        }
    }

    /// Headerless stereo float frames that fill the file.
    pub(crate) fn raw(file: File, sample_rate: u32, frames: usize) -> Self {
        Self::new(WavReader {
            input: BufReader::new(file),
            layout: WaveLayout {
                format: WaveFormat {
                    sample_rate,
                    channels: 2,
                    encoding: Encoding::Float32,
                },
                data_offset: 0,
                frames,
                declared: frames,
            },
        })
    }

    pub fn read_frames(&self, start: usize, out: &mut [[f32; 2]]) -> Result<usize, MediaError> {
        self.reader
            .lock()
            .map_err(|_| io::Error::other("WAV reader lock poisoned"))?
            .read_frames(start, out)
    }
}

impl Audio {
    /// Read a little-endian WAV with 8/16/24/32-bit PCM or 32/64-bit IEEE float samples.
    pub fn read(path: &Path) -> Result<Self, MediaError> {
        Self::read_with_channels(path).map(|(audio, _)| audio)
    }

    /// Read WAV audio and report the original channel count before duplicating mono.
    pub fn read_with_channels(path: &Path) -> Result<(Self, u16), MediaError> {
        Self::read_wav_file(&File::open(path)?)
    }

    /// Read the WAV from the beginning of an already opened input file.
    pub fn read_wav_file(file: &File) -> Result<(Self, u16), MediaError> {
        Self::read_wav_file_with_decoded_limit(file, None)
    }

    /// Reject a source exceeding the optional float32 byte budget before allocating PCM.
    pub fn read_wav_file_with_decoded_limit(
        file: &File,
        limit: Option<u64>,
    ) -> Result<(Self, u16), MediaError> {
        let file_size = file.metadata()?.len();
        Self::read_wav_input(BufReader::new(file), file_size, limit)
    }

    /// Decode a portable WAV payload without opening a path.
    pub fn read_wav_bytes_with_decoded_limit(
        bytes: &[u8],
        limit: u64,
    ) -> Result<(Self, u16), MediaError> {
        Self::read_wav_input(Cursor::new(bytes), bytes.len() as u64, Some(limit))
    }

    fn read_wav_input(
        mut input: impl Read + Seek,
        size: u64,
        limit: Option<u64>,
    ) -> Result<(Self, u16), MediaError> {
        let layout = WaveLayout::read(&mut input, size, false)?;
        let channels = layout.format.channels;
        let decoded_bytes = (layout.frames as u64)
            .checked_mul(u64::from(channels) * size_of::<f32>() as u64)
            .ok_or(MediaError::TooLarge)?;
        if limit.is_some_and(|limit| decoded_bytes > limit) {
            return Err(MediaError::TooLarge);
        }
        let mut frames = allocate_frames(layout.frames)?;
        layout.decode(&mut input, 0, layout.frames, |frame| frames.push(frame))?;
        Ok((
            Self {
                sample_rate: layout.format.sample_rate,
                frames,
            },
            channels,
        ))
    }

    /// Write stereo IEEE float32 WAV with the same sample bits and no clipping.
    pub fn write_wav(&self, path: &Path) -> Result<(), MediaError> {
        self.write(path, OutputFormat::Wav)
    }

    /// Write IEEE float32 WAV. Mono writes the left sample of each frame.
    pub fn write_wav_with_channels(&self, path: &Path, channels: u16) -> Result<(), MediaError> {
        if !matches!(channels, 1 | 2) {
            return Err(MediaError::UnsupportedWav("expected mono or stereo"));
        }
        write_new(path, |output| self.write_wav_to(output, channels))
    }

    /// The exact interleaved stereo float samples on a little-endian host.
    #[cfg(target_endian = "little")]
    pub fn stereo_pcm_le(&self) -> &[u8] {
        let samples = self.frames.as_flattened();
        // A slice of initialized f32 samples is contiguous, and each byte is readable.
        unsafe {
            std::slice::from_raw_parts(samples.as_ptr().cast(), std::mem::size_of_val(samples))
        }
    }

    /// Write canonical IEEE float32 WAV to an open writer. The caller owns publication and sync.
    pub fn write_wav_to(&self, mut output: impl Write, channels: u16) -> Result<(), MediaError> {
        Self::write_wav_header(&mut output, self.sample_rate, self.frames.len(), channels)?;
        self.write_wav_pcm(output, channels)
    }

    /// Begin a float WAV whose PCM is supplied in blocks.
    pub fn write_wav_header(
        mut output: impl Write,
        rate: u32,
        frames: usize,
        channels: u16,
    ) -> Result<(), MediaError> {
        if !matches!(channels, 1 | 2) {
            return Err(MediaError::UnsupportedWav("expected mono or stereo"));
        }
        if rate == 0 {
            return Err(MediaError::InvalidSampleRate(rate));
        }
        output.write_all(&wav_header(rate, frames, channels, Encoding::Float32)?)?;
        Ok(())
    }

    /// Append one block of validated little-endian float PCM without a header.
    pub fn write_wav_pcm(&self, mut output: impl Write, channels: u16) -> Result<(), MediaError> {
        if !matches!(channels, 1 | 2) {
            return Err(MediaError::UnsupportedWav("expected mono or stereo"));
        }
        #[cfg(target_endian = "little")]
        if channels == 2 {
            self.validate()?;
            output.write_all(self.stereo_pcm_le())?;
            return Ok(());
        }

        let channels = usize::from(channels);
        let mut bytes = [0_u8; 64 * 1024];
        let block_size = bytes.len() / (4 * channels);
        for (block, frames) in self.frames.chunks(block_size).enumerate() {
            for (index, frame) in frames.iter().copied().enumerate() {
                validate_frame(frame, block * block_size + index)?;
            }
            for (sample, destination) in frames
                .iter()
                .flat_map(|frame| &frame[..channels])
                .zip(bytes.chunks_exact_mut(4))
            {
                destination.copy_from_slice(&sample.to_le_bytes());
            }
            output.write_all(&bytes[..frames.len() * channels * 4])?;
        }
        Ok(())
    }

    /// Write headerless, interleaved little-endian float32 samples.
    pub fn write_f32le(&self, path: &Path) -> Result<(), MediaError> {
        self.write(path, OutputFormat::F32le)
    }

    /// Write stereo PCM16 WAV using Nota's deterministic no-dither quantization.
    pub fn write_pcm16(&self, path: &Path) -> Result<(), MediaError> {
        self.write(path, OutputFormat::Pcm16)
    }

    fn write(&self, path: &Path, format: OutputFormat) -> Result<(), MediaError> {
        Self::write_frames(
            path,
            self.sample_rate,
            self.frames.len(),
            format,
            self.frames.iter().copied(),
        )
    }

    /// Write a known number of stereo float32 frames without buffering them in memory.
    /// The destination is created only after the iterator has yielded exactly `frame_count` frames.
    pub fn write_wav_frames(
        path: &Path,
        sample_rate: u32,
        frame_count: usize,
        frames: impl IntoIterator<Item = [f32; 2]>,
    ) -> Result<(), MediaError> {
        Self::write_frames(path, sample_rate, frame_count, OutputFormat::Wav, frames)
    }

    /// Stream stereo audio to a new file, validating every frame and the declared count.
    /// An existing destination is preserved. A new destination appears only after the write completes.
    pub fn write_frames(
        path: &Path,
        sample_rate: u32,
        frame_count: usize,
        format: OutputFormat,
        frames: impl IntoIterator<Item = [f32; 2]>,
    ) -> Result<(), MediaError> {
        Self::write_frames_with_channels(path, sample_rate, frame_count, format, 2, frames)
    }

    fn write_frames_with_channels(
        path: &Path,
        sample_rate: u32,
        frame_count: usize,
        format: OutputFormat,
        channels: u16,
        frames: impl IntoIterator<Item = [f32; 2]>,
    ) -> Result<(), MediaError> {
        if sample_rate == 0 {
            return Err(MediaError::InvalidSampleRate(sample_rate));
        }
        let header = match format {
            OutputFormat::Wav => Some(wav_header(
                sample_rate,
                frame_count,
                channels,
                Encoding::Float32,
            )?),
            OutputFormat::Pcm16 => Some(wav_header(
                sample_rate,
                frame_count,
                channels,
                Encoding::Pcm16,
            )?),
            OutputFormat::F32le => None,
        };
        write_new(path, |output| {
            if let Some(header) = header {
                output.write_all(&header)?;
            }
            let mut frames = frames.into_iter();
            for index in 0..frame_count {
                let frame = frames.next().ok_or(MediaError::FrameCountMismatch)?;
                validate_frame(frame, index)?;
                for &sample in &frame[..usize::from(channels)] {
                    match format {
                        OutputFormat::Pcm16 => {
                            let pcm = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                            output.write_all(&pcm.to_le_bytes())?;
                        }
                        OutputFormat::Wav | OutputFormat::F32le => {
                            output.write_all(&sample.to_le_bytes())?;
                        }
                    }
                }
            }
            if frames.next().is_some() {
                return Err(MediaError::FrameCountMismatch);
            }
            Ok(())
        })
    }
}

fn wav_header(
    sample_rate: u32,
    frames: usize,
    channels: u16,
    encoding: Encoding,
) -> Result<[u8; 44], MediaError> {
    let block_align = channels * encoding.bytes();
    let byte_rate = sample_rate
        .checked_mul(u32::from(block_align))
        .ok_or(MediaError::InvalidSampleRate(sample_rate))?;
    let data_size = u32::try_from(frames)
        .ok()
        .and_then(|count| count.checked_mul(u32::from(block_align)))
        .ok_or(MediaError::TooLarge)?;
    let riff_size = data_size.checked_add(36).ok_or(MediaError::TooLarge)?;
    let tag: u16 = if matches!(encoding, Encoding::Float32) {
        3
    } else {
        1
    };
    let mut header = [0; 44];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16_u32.to_le_bytes());
    header[20..22].copy_from_slice(&tag.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&(encoding.bytes() * 8).to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_size.to_le_bytes());
    Ok(header)
}

fn read_bytes<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

fn write_new(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<&File>) -> Result<(), MediaError>,
) -> Result<(), MediaError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut output = BufWriter::new(temp.as_file());
        write(&mut output)?;
        output.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}
