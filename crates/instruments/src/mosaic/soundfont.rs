// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from Sf2Samples.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use ndms_media::Audio;

use crate::InstrumentError;
use crate::soundfont::{MAX_SAMPLE_FRAMES, decode_sample};

const INVALID: InstrumentError = InstrumentError::Invalid("Mosaic SoundFont sample data");
const HEADER_SIZE: u64 = 46;

pub(super) struct SoundFont {
    file: File,
    samples: Range<u64>,
    low_bytes: Option<Range<u64>>,
    headers: Range<u64>,
}

impl SoundFont {
    pub fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.file.metadata()
    }

    pub fn read(mut file: File) -> Result<Self, InstrumentError> {
        let mut header = [0; 12];
        file.read_exact(&mut header)?;
        if &header[..4] != b"RIFF" || &header[8..] != b"sfbk" {
            return Err(INVALID);
        }
        let end = 8 + u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
        if end < 12 || end > file.metadata()?.len() {
            return Err(INVALID);
        }
        let mut samples = None;
        let mut low_bytes = None;
        let mut headers = None;
        let mut position = 12;
        while position < end {
            let (kind, content) = chunk(&mut file, &mut position, end)?;
            if &kind != b"LIST" {
                continue;
            }
            if content.end - content.start < 4 {
                return Err(INVALID);
            }
            let mut list = [0; 4];
            file.read_exact(&mut list)?;
            if &list != b"sdta" && &list != b"pdta" {
                continue;
            }
            let mut inner = content.start + 4;
            while inner < content.end {
                let (kind, data) = chunk(&mut file, &mut inner, content.end)?;
                match (&list, &kind) {
                    (b"sdta", b"smpl") if samples.is_none() => samples = Some(data),
                    (b"sdta", b"sm24") if low_bytes.is_none() => low_bytes = Some(data),
                    (b"pdta", b"shdr") if headers.is_none() => headers = Some(data),
                    _ => {}
                }
            }
        }
        let samples = samples.ok_or(INVALID)?;
        let headers = headers.ok_or(INVALID)?;
        let bytes = samples.end - samples.start;
        if !bytes.is_multiple_of(2) || !(headers.end - headers.start).is_multiple_of(HEADER_SIZE) {
            return Err(INVALID);
        }
        let low_bytes = low_bytes.filter(|low| low.end - low.start == bytes / 2);
        Ok(Self {
            file,
            samples,
            low_bytes,
            headers,
        })
    }

    pub fn sample(
        &mut self,
        index: u64,
        pre: u64,
        post: u64,
        reserve: impl FnOnce(usize) -> Result<(), InstrumentError>,
        check: impl Fn() -> Result<(), InstrumentError>,
    ) -> Result<Audio, InstrumentError> {
        let count = (self.headers.end - self.headers.start) / HEADER_SIZE;
        if index.saturating_add(1) >= count {
            return Err(INVALID);
        }
        let mut header = [0; HEADER_SIZE as usize];
        self.file
            .seek(SeekFrom::Start(self.headers.start + index * HEADER_SIZE))?;
        self.file.read_exact(&mut header)?;
        let field =
            |offset: usize| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        let start = u64::from(field(20));
        let end = u64::from(field(24));
        let rate = field(36);
        let sample_type = u16::from_le_bytes([header[44], header[45]]);
        if sample_type & 0x8000 != 0 {
            return Err(InstrumentError::Unsupported("Mosaic ROM SoundFont sample"));
        }
        if sample_type & 0x10 != 0 {
            return Err(InstrumentError::Unsupported(
                "Mosaic compressed SoundFont sample",
            ));
        }
        let first = start.checked_sub(pre).ok_or(INVALID)?;
        let last = end.checked_add(post).ok_or(INVALID)?;
        if end <= start || last > (self.samples.end - self.samples.start) / 2 || rate == 0 {
            return Err(INVALID);
        }
        let count = last - first;
        if count > MAX_SAMPLE_FRAMES {
            return Err(InstrumentError::Invalid(
                "Mosaic SoundFont sample exceeds frame limit",
            ));
        }
        reserve(count as usize)?;
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count as usize)
            .map_err(|_| ndms_media::MediaError::TooLarge)?;
        while frames.len() < count as usize {
            check()?;
            let offset = first + frames.len() as u64;
            let chunk = decode_sample(
                &mut self.file,
                self.samples.start + offset * 2,
                self.low_bytes.as_ref().map(|bytes| bytes.start + offset),
                (last - offset).min(65536) as usize,
                rate,
            )?;
            frames.extend(chunk.frames);
        }
        Ok(Audio {
            sample_rate: rate,
            frames,
        })
    }
}

fn chunk(
    file: &mut File,
    position: &mut u64,
    end: u64,
) -> Result<([u8; 4], Range<u64>), InstrumentError> {
    if end - *position < 8 {
        return Err(INVALID);
    }
    file.seek(SeekFrom::Start(*position))?;
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let size = u64::from(u32::from_le_bytes(header[4..].try_into().unwrap()));
    let start = *position + 8;
    *position = start + size + size % 2;
    if *position > end {
        return Err(INVALID);
    }
    Ok((header[..4].try_into().unwrap(), start..start + size))
}
