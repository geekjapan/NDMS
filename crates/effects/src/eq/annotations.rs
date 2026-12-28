// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// State format follows Nota's SlotAnnotationState at ea4778c2.

use crate::EffectError;

const BANDS: usize = 8;
const SIGNATURE: &[u8; 4] = b"NEQ1";
const NOTE_LIMIT: usize = 2_000;

/// Borrowed labels and notes for the built-in EQ-8 and Dynamic EQ-8 devices.
#[derive(Default)]
pub struct EqAnnotations<'a> {
    labels: [&'a str; BANDS],
    notes: [&'a str; BANDS],
}

impl<'a> EqAnnotations<'a> {
    pub const LABEL_LIMIT: usize = 24;
    pub const MAX_BYTES: usize =
        SIGNATURE.len() + BANDS * (4 + 4 * (Self::LABEL_LIMIT + NOTE_LIMIT));

    /// Read a complete NEQ1 record or an absent state. Other encodings are rejected.
    pub fn parse(bytes: Option<&'a [u8]>) -> Result<Self, EffectError> {
        let mut annotations = Self::default();
        let Some(bytes) = bytes.filter(|bytes| !bytes.is_empty()) else {
            return Ok(annotations);
        };
        let mut bytes = bytes
            .strip_prefix(SIGNATURE)
            .ok_or_else(|| EffectError::Unsupported("EQ binary state signature".into()))?;
        for (label, note) in annotations.labels.iter_mut().zip(&mut annotations.notes) {
            *label = read(&mut bytes, Self::LABEL_LIMIT)?;
            *note = read(&mut bytes, NOTE_LIMIT)?;
        }
        if !bytes.is_empty() {
            return Err(EffectError::Invalid("trailing EQ annotation data".into()));
        }
        Ok(annotations)
    }

    pub fn labels(&self) -> [&'a str; BANDS] {
        self.labels
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.labels.into_iter().zip(self.notes)
    }

    /// Replace one label, retaining the other labels and all notes byte-for-byte.
    /// An unchanged label returns None. Clearing the last annotation returns empty bytes.
    pub fn with_label(&self, band: usize, label: &str) -> Result<Option<Vec<u8>>, EffectError> {
        let previous = self
            .labels
            .get(band)
            .ok_or_else(|| EffectError::Invalid("EQ band index is out of bounds".into()))?;
        if label.len() > 4 * Self::LABEL_LIMIT
            || label.chars().count() > Self::LABEL_LIMIT
            || label.chars().any(char::is_control)
        {
            return Err(EffectError::Invalid(
                "EQ label must contain up to 24 printable characters".into(),
            ));
        }
        let label = label.trim_matches(' ');
        if *previous == label {
            return Ok(None);
        }
        let mut labels = self.labels;
        labels[band] = label;
        let text_bytes = labels
            .iter()
            .chain(&self.notes)
            .map(|text| text.len())
            .sum::<usize>();
        if text_bytes == 0 {
            return Ok(Some(Vec::new()));
        }
        let mut bytes = Vec::with_capacity(SIGNATURE.len() + BANDS * 4 + text_bytes);
        bytes.extend_from_slice(SIGNATURE);
        for (label, note) in labels.into_iter().zip(self.notes) {
            for text in [label, note] {
                bytes.extend_from_slice(&(text.len() as u16).to_le_bytes());
                bytes.extend_from_slice(text.as_bytes());
            }
        }
        Ok(Some(bytes))
    }
}

fn read<'a>(bytes: &mut &'a [u8], limit: usize) -> Result<&'a str, EffectError> {
    let Some((length, content)) = bytes.split_first_chunk::<2>() else {
        return Err(EffectError::Invalid(
            "truncated EQ annotation length".into(),
        ));
    };
    let Some((value, remaining)) = content.split_at_checked(u16::from_le_bytes(*length) as usize)
    else {
        return Err(EffectError::Invalid("truncated EQ annotation".into()));
    };
    let text = std::str::from_utf8(value)
        .map_err(|_| EffectError::Invalid("EQ annotation UTF-8".into()))?;
    if text.chars().count() > limit {
        return Err(EffectError::Invalid(
            "EQ annotation exceeds character limit".into(),
        ));
    }
    *bytes = remaining;
    Ok(text)
}
