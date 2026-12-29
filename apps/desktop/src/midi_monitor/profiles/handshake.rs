// SPDX-License-Identifier: AGPL-3.0-only
// Identity matching and setup messages follow Nota's ProfileMatcher.cs and ControllerProfile.cs
// at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! What a profile knows about the device behind a port, and what it tells that device.

use ndms_io::MidiIdentity;
use serde_json::Value;

const MAX_MESSAGES: usize = 64;
/// The longest SysEx message that an output accepts, with its two framing bytes.
const MAX_BYTES: usize = 64;

/// The fields of an Identity Reply that a profile names.
#[derive(Clone)]
pub(super) struct IdentityMatch {
    manufacturer: Vec<u8>,
    family: Option<[u8; 2]>,
    model: Option<[u8; 2]>,
}

impl IdentityMatch {
    pub fn read(value: &Value) -> Result<Self, &'static str> {
        let field = |name: &str| match &value[name] {
            Value::Null => Ok(None),
            text => text
                .as_str()
                .and_then(hex)
                .and_then(|bytes| bytes.try_into().ok())
                .map(Some)
                .ok_or("Ignored MIDI identity. Family and model need two bytes in hex."),
        };
        Ok(Self {
            manufacturer: value["manufacturer"]
                .as_str()
                .and_then(hex)
                .filter(|bytes| matches!(bytes.len(), 1 | 3))
                .ok_or(
                    "Ignored MIDI identity. The manufacturer needs one or three bytes in hex.",
                )?,
            family: field("family")?,
            model: field("model")?,
        })
    }

    pub fn matches(&self, reply: &MidiIdentity) -> bool {
        self.manufacturer == reply.manufacturer()
            && self.family.is_none_or(|family| family == reply.family)
            && self.model.is_none_or(|model| model == reply.model)
    }

    pub fn specificity(&self) -> u8 {
        1 + u8::from(self.family.is_some()) + u8::from(self.model.is_some())
    }
}

/// Messages that put a controller in the mode its profile describes, and take it out again.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Setup {
    pub init: Vec<Vec<u8>>,
    pub release: Vec<Vec<u8>>,
}

impl Setup {
    pub fn read(root: &Value, warn: &mut impl FnMut(&str)) -> Self {
        let mut messages = |name: &str| {
            let entries = crate::song::array(&root[name]);
            if entries.len() > MAX_MESSAGES {
                warn(&format!(
                    "Only the first {MAX_MESSAGES} {name} messages are used."
                ));
            }
            entries
                .iter()
                .take(MAX_MESSAGES)
                .filter_map(|entry| {
                    let message = entry.as_str().and_then(hex).filter(|bytes| sendable(bytes));
                    if message.is_none() {
                        warn(&format!("Skipped {name} message {entry}."));
                    }
                    message
                })
                .collect()
        };
        Self {
            init: messages("init"),
            release: messages("release"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.init.is_empty() && self.release.is_empty()
    }
}

/// Bytes written as hex pairs. Spaces and commas may separate them.
fn hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| !matches!(byte, b' ' | b','))
        .collect();
    if digits.is_empty() || !digits.len().is_multiple_of(2) || digits.len() > 2 * MAX_BYTES {
        return None;
    }
    digits
        .chunks_exact(2)
        .map(|pair| {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8)
        })
        .collect()
}

fn sendable(message: &[u8]) -> bool {
    let (count, data) = match message {
        [0xf0, payload @ .., 0xf7] => (payload.len(), payload),
        [0xc0..=0xdf, data @ ..] => (1, data),
        [0x80..=0xef, data @ ..] => (2, data),
        _ => return false,
    };
    data.len() == count && data.iter().all(|&byte| byte < 0x80)
}
