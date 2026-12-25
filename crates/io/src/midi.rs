// SPDX-License-Identifier: AGPL-3.0-only

use crate::IoError;
use serde::Serialize;

#[cfg(target_os = "macos")]
mod core_midi;
#[cfg(target_os = "macos")]
pub use core_midi::{MidiInput, MidiInputPoll, MidiOutput};

#[derive(Clone, Debug, Serialize)]
pub struct MidiPortInfo {
    pub id: i32,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MidiInventory {
    pub backend: Option<&'static str>,
    pub inputs: Vec<MidiPortInfo>,
    pub outputs: Vec<MidiPortInfo>,
}

#[cfg(target_os = "macos")]
pub(crate) use core_midi::enumerate;

#[cfg(not(target_os = "macos"))]
pub(crate) fn enumerate() -> Result<MidiInventory, IoError> {
    Ok(MidiInventory {
        backend: None,
        inputs: Vec::new(),
        outputs: Vec::new(),
    })
}

/// One complete Universal MIDI Packet, with its original CoreMIDI host-clock timestamp.
/// A zero timestamp sends immediately when passed to an output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MidiEvent {
    pub host_time: u64,
    words: [u32; 4],
    len: u8,
}

impl MidiEvent {
    pub fn new(host_time: u64, words: &[u32]) -> Result<Self, IoError> {
        let first = words.first().ok_or(IoError::InvalidMidiEvent)?;
        if words.len() != word_count(*first) {
            return Err(IoError::InvalidMidiEvent);
        }
        let mut event = Self {
            host_time,
            words: [0; 4],
            len: words.len() as u8,
        };
        event.words[..words.len()].copy_from_slice(words);
        Ok(event)
    }

    pub fn words(&self) -> &[u32] {
        &self.words[..usize::from(self.len)]
    }
}

fn word_count(first_word: u32) -> usize {
    const MESSAGE_WORDS: [usize; 16] = [1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4];
    MESSAGE_WORDS[(first_word >> 28) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_preserves_timestamp_words_and_channel() {
        let event = MidiEvent::new(42, &[0x2397_4050]).unwrap();
        assert_eq!(event.host_time, 42);
        assert_eq!(event.words(), &[0x2397_4050]);
        assert!(MidiEvent::new(42, &[]).is_err());
        assert!(MidiEvent::new(42, &[0x4000_0000]).is_err());
        assert!(MidiEvent::new(42, &[0x2000_0000, 0]).is_err());
    }
}
