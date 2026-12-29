// SPDX-License-Identifier: AGPL-3.0-only
// Identity Reply fields follow Nota's ProfileMatcher.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! MIDI 1.0 SysEx messages as Universal MIDI Packets.

use super::MidiEvent;
use crate::IoError;

pub(super) fn payload(message: &[u8]) -> Result<&[u8], IoError> {
    match message {
        [0xf0, payload @ .., 0xf7] if payload.iter().all(|&byte| byte < 0x80) => Ok(payload),
        _ => Err(IoError::InvalidMidiEvent),
    }
}

/// The message as two-word packets.
pub(super) fn packets(message: &[u8]) -> Result<impl Iterator<Item = [u32; 2]>, IoError> {
    let payload = payload(message)?;
    let count = payload.len().max(1).div_ceil(6);
    Ok((0..count).map(move |index| {
        let start = index * 6;
        let bytes = &payload[start..(start + 6).min(payload.len())];
        let status = match (index == 0, index + 1 == count) {
            (true, true) => 0,   // complete
            (true, false) => 1,  // start
            (false, false) => 2, // continue
            (false, true) => 3,  // end
        };
        let mut packet = [0; 8];
        packet[0] = 0x30;
        packet[1] = status << 4 | bytes.len() as u8;
        packet[2..2 + bytes.len()].copy_from_slice(bytes);
        let word = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|byte| packet[at + byte]));
        [word(0), word(4)]
    }))
}

/// What a device says about itself in a Universal Identity Reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MidiIdentity {
    manufacturer: [u8; 3],
    extended: bool,
    pub family: [u8; 2],
    pub model: [u8; 2],
    pub version: [u8; 4],
}

impl MidiIdentity {
    /// The Universal Identity Request to any device.
    pub const REQUEST: [u8; 6] = [0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7];

    pub fn parse(message: &[u8]) -> Option<Self> {
        Self::from_payload(payload(message).ok()?)
    }

    fn from_payload(payload: &[u8]) -> Option<Self> {
        let [0x7e, _device, 0x06, 0x02, body @ ..] = payload else {
            return None;
        };
        // A leading zero announces a three-byte manufacturer.
        let extended = *body.first()? == 0;
        let (maker, body) = body.split_at_checked(if extended { 3 } else { 1 })?;
        let &[f0, f1, m0, m1, v0, v1, v2, v3] = body else {
            return None;
        };
        let mut manufacturer = [0; 3];
        manufacturer[..maker.len()].copy_from_slice(maker);
        Some(Self {
            manufacturer,
            extended,
            family: [f0, f1],
            model: [m0, m1],
            version: [v0, v1, v2, v3],
        })
    }

    /// One byte, or three for an extended manufacturer.
    pub fn manufacturer(&self) -> &[u8] {
        &self.manufacturer[..if self.extended { 3 } else { 1 }]
    }
}

/// Joins the packets of an Identity Reply again. Any other message passes unread.
#[derive(Default)]
pub struct MidiIdentityReader {
    payload: [u8; Self::LONGEST],
    len: Option<usize>,
}

impl MidiIdentityReader {
    const LONGEST: usize = 15;

    pub fn read(&mut self, event: &MidiEvent) -> Option<MidiIdentity> {
        let &[first, second] = event.words() else {
            return None;
        };
        let [header, control, a, b] = first.to_be_bytes();
        if header >> 4 != 3 {
            return None;
        }
        let [c, d, e, f] = second.to_be_bytes();
        let (status, count) = (control >> 4, usize::from(control & 15));
        if status < 2 {
            self.len = Some(0);
        }
        let start = self.len.take()?;
        let end = start + count;
        if count > 6 || end > Self::LONGEST {
            return None;
        }
        self.payload[start..end].copy_from_slice(&[a, b, c, d, e, f][..count]);
        if matches!(status, 1 | 2) {
            self.len = Some(end);
            return None;
        }
        MidiIdentity::from_payload(&self.payload[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1055_sysex_encodes_complete_and_segmented_messages() {
        let words = |message: &[u8]| packets(message).unwrap().flatten().collect::<Vec<_>>();
        let short = words(&[0xf0, 0, 0, 0x66, 0x14, 0, 0xf7]);
        assert_eq!(short, [0x3005_0000, 0x6614_0000]);
        let cut = words(&[0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7]);
        assert_eq!(cut, [0x3016_0102, 0x0304_0506, 0x3031_0700, 0]);
        // A display message of a surface is longer than one packet list entry on macOS.
        let mut long = vec![0x55; 700];
        long[0] = 0xf0;
        long[699] = 0xf7;
        let sent = words(&long);
        assert_eq!(sent.len(), 2 * 698_usize.div_ceil(6));
        assert_eq!((sent[0] >> 16, sent[2] >> 16), (0x3016, 0x3026));
        assert_eq!(sent[sent.len() - 2] >> 16, 0x3032);
        assert!(packets(&[0xf0, 0xff, 0xf7]).is_err());
        assert!(packets(&[0xf0, 1]).is_err());
    }

    #[test]
    fn f1055_identity_reader_skips_other_messages_and_recovers_from_a_cut_one() {
        let events = |message: &[u8]| {
            let packet = |words: [u32; 2]| MidiEvent::new(1, &words).unwrap();
            packets(message).unwrap().map(packet).collect::<Vec<_>>()
        };
        let mut reader = MidiIdentityReader::default();
        let long = [&[0xf0][..], &[1; 40], &[0xf7]].concat();
        assert!(
            events(&long)
                .iter()
                .all(|event| reader.read(event).is_none())
        );
        let short = [0xf0, 0x7e, 0, 6, 2, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 0xf7];
        let reply = events(&short);
        assert!(reader.read(&reply[0]).is_none());
        let read: Vec<_> = reply
            .iter()
            .filter_map(|event| reader.read(event))
            .collect();
        assert_eq!(read, [MidiIdentity::parse(&short).unwrap()]);
        assert_eq!(read[0].manufacturer(), [0x42]);
        assert!(MidiIdentity::parse(&short[..14]).is_none());
        assert!(MidiIdentity::parse(&MidiIdentity::REQUEST).is_none());
    }
}
