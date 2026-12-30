// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::File,
    io::{self, Write},
};

use crate::DiskAudio;

/// Stereo audio too long to keep in memory, written once in order and then read back in pages.
/// Its file has no name, so the system removes it with the last handle.
#[derive(Debug)]
pub struct ScratchAudio {
    file: File,
    bytes: Vec<u8>,
    frames: usize,
}

impl ScratchAudio {
    /// Create a file with room for this many frames.
    pub fn create(frames: u64) -> io::Result<Self> {
        let file = tempfile::tempfile()?;
        // Windows takes the space here. Other systems only refuse impossible sizes.
        file.set_len(frames.checked_mul(8).ok_or(io::ErrorKind::FileTooLarge)?)?;
        Ok(Self {
            file,
            bytes: Vec::new(),
            frames: 0,
        })
    }

    pub fn write(&mut self, frames: &[[f32; 2]]) -> io::Result<()> {
        self.bytes.clear();
        self.bytes
            .extend(frames.iter().flatten().flat_map(|v| v.to_le_bytes()));
        self.file.write_all(&self.bytes)?;
        self.frames += frames.len();
        Ok(())
    }

    pub fn finish(self, sample_rate: u32) -> DiskAudio {
        DiskAudio::raw(self.file, sample_rate, self.frames)
    }
}
