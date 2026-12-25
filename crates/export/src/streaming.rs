// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs::File, path::Path};

use crate::{ExportError, ExportFormat, ExportOptions, codec::Output};

/// A standalone stereo encoder for caller-supplied PCM.
///
/// Opening creates or truncates the destination. Finish finalizes the stream.
/// Dropping an unfinished encoder closes the file and leaves any partial output.
pub struct StreamingEncoder {
    output: Output<File>,
    flac_frames: Option<u64>,
    failed: bool,
}

impl StreamingEncoder {
    pub fn open_flac(
        path: &Path,
        sample_rate: u32,
        bits_per_sample: u16,
        dither: bool,
    ) -> Result<Self, ExportError> {
        let format = match bits_per_sample {
            16 => ExportFormat::Flac16,
            24 => ExportFormat::Flac24,
            _ => return Err(ExportError::Invalid("FLAC requires 16 or 24 bits")),
        };
        Self::open(
            path,
            &ExportOptions {
                format,
                sample_rate,
                dither,
                ..ExportOptions::default()
            },
            Some(0),
        )
    }

    pub fn open_mp3(path: &Path, sample_rate: u32, bitrate_kbps: u16) -> Result<Self, ExportError> {
        Self::open(
            path,
            &ExportOptions {
                format: ExportFormat::Mp3,
                sample_rate,
                mp3_bitrate_kbps: bitrate_kbps,
                ..ExportOptions::default()
            },
            None,
        )
    }

    fn open(
        path: &Path,
        options: &ExportOptions,
        flac_frames: Option<u64>,
    ) -> Result<Self, ExportError> {
        let mut output = Output::new(|| File::create(path), options, 0, 1.0)?;
        if flac_frames.is_some() {
            output.use_nota_flac_quantization(options.dither);
        }
        Ok(Self {
            output,
            flac_frames,
            failed: false,
        })
    }

    /// Write zero or more stereo frames. An encoding failure invalidates the stream.
    pub fn write(&mut self, frames: &[[f32; 2]]) -> Result<(), ExportError> {
        if self.failed {
            return Err(ExportError::Invalid("encoder previously failed"));
        }
        let result = self.write_chunks(frames);
        self.failed = result.is_err();
        result
    }

    fn write_chunks(&mut self, frames: &[[f32; 2]]) -> Result<(), ExportError> {
        if let Some(count) = &mut self.flac_frames {
            *count = count
                .checked_add(frames.len() as u64)
                .filter(|&total| total < (1 << 36))
                .ok_or(ExportError::Invalid("audio exceeds the FLAC length limit"))?;
        }

        for chunk in frames.chunks(8192) {
            if chunk
                .as_flattened()
                .iter()
                .any(|sample| !sample.is_finite())
            {
                return Err(ExportError::Invalid("non-finite encoder sample"));
            }
            self.output.write(chunk)?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(), ExportError> {
        if self.failed {
            return Err(ExportError::Invalid("encoder previously failed"));
        }
        self.output.finish()
    }
}
