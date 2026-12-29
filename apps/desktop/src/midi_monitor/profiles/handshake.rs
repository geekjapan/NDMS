// SPDX-License-Identifier: AGPL-3.0-only
// Identity matching and setup messages follow Nota's ProfileMatcher.cs and ControllerProfile.cs
// at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! What a profile knows about the device behind a port, and what it tells that device.

use ndms_io::MidiIdentity;
use serde_json::Value;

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
/// Their number and length have no limit of their own (ControllerProfile.cs:313-326). The size of
/// a profile file bounds both.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::midi_monitor) struct Setup {
    pub init: Vec<Vec<u8>>,
    pub release: Vec<Vec<u8>>,
}

impl Setup {
    pub fn read(root: &Value, warn: &mut impl FnMut(&str)) -> Self {
        let mut messages = |name: &str| {
            let entries = crate::song::array(&root[name]);
            let mut found = Vec::new();
            for entry in entries {
                let bytes = entry.as_str().and_then(hex);
                match bytes.and_then(|bytes| split(&bytes)) {
                    Some(messages) => found.extend(messages),
                    None => warn(&format!("Skipped {name} message {entry}.")),
                }
            }
            found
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
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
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

/// The complete messages in the bytes. One entry can hold several, as MidiOutput::send in Nota's
/// drivers takes them apart.
fn split(mut bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut messages = Vec::new();
    while let Some((status, rest)) = bytes.split_first() {
        let data = match status {
            0xf0 => {
                let end = rest.iter().position(|&byte| byte >= 0x80)?;
                (rest[end] == 0xf7).then_some(end)?
            }
            0x80..=0xbf | 0xe0..=0xef | 0xf2 => 2,
            0xc0..=0xdf | 0xf1 | 0xf3 => 1,
            0xf6 | 0xf8 | 0xfa..=0xfc | 0xfe | 0xff => 0,
            _ => return None,
        };
        if rest.get(..data)?.iter().any(|&byte| byte >= 0x80) {
            return None;
        }
        let len = 1 + data + usize::from(*status == 0xf0);
        let (message, next) = bytes.split_at(len);
        messages.push(message.to_vec());
        bytes = next;
    }
    Some(messages)
}
