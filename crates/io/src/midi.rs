// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod external;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use external::{ExternalMidiPort, ExternalMidiSink};

use crate::IoError;
use serde::Serialize;

#[cfg(target_os = "macos")]
mod core_midi;
#[cfg(target_os = "macos")]
pub use core_midi::{MidiInput, MidiOutput, midi_host_delta_frames, midi_host_time};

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
    pub error: Option<String>,
}

#[cfg(target_os = "macos")]
pub(crate) use core_midi::enumerate;

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod midir_backend;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(crate) use midir_backend::enumerate;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use midir_backend::{MidiInput, MidiOutput, midi_host_delta_frames, midi_host_time};

/// List MIDI input and output ports without opening a connection.
pub fn inventory() -> Result<MidiInventory, IoError> {
    enumerate()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(crate) fn enumerate() -> Result<MidiInventory, IoError> {
    Ok(MidiInventory {
        backend: None,
        inputs: Vec::new(),
        outputs: Vec::new(),
        error: None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MidiInputPoll {
    Event(MidiEvent),
    Empty,
    /// Drop held input notes when continuity can no longer be guaranteed.
    Overrun,
    /// Drop held input notes and explicitly reopen the source after it returns.
    Disconnected,
}

/// One complete Universal MIDI Packet with a CoreMIDI host-clock timestamp.
/// Untimed input is stamped at receipt. A zero output timestamp sends immediately.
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

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
fn sysex_payload(message: &[u8]) -> Result<&[u8], IoError> {
    match message {
        [0xf0, payload @ .., 0xf7]
            if payload.len() <= 62 && payload.iter().all(|&byte| byte < 0x80) =>
        {
            Ok(payload)
        }
        _ => Err(IoError::InvalidMidiEvent),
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
