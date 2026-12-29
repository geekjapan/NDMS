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

    /// The bands before the first damaged one, like Nota. Text never changes the sound, so a
    /// song with a damaged record still plays.
    pub fn readable(bytes: Option<&'a [u8]>) -> Self {
        let mut annotations = Self::default();
        let mut bytes = bytes
            .and_then(|bytes| bytes.strip_prefix(SIGNATURE))
            .unwrap_or_default();
        for (label, note) in annotations.labels.iter_mut().zip(&mut annotations.notes) {
            let (Ok(next_label), Ok(next_note)) = (
                read(&mut bytes, Self::LABEL_LIMIT),
                read(&mut bytes, NOTE_LIMIT),
            ) else {
                break;
            };
            (*label, *note) = (next_label, next_note);
        }
        annotations
    }

    pub fn labels(&self) -> [&'a str; BANDS] {
        self.labels
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.labels.into_iter().zip(self.notes)
    }

    /// Replace one label, retaining the other labels and all notes byte-for-byte.
    pub fn with_label(&self, band: usize, label: &str) -> Result<Option<Vec<u8>>, EffectError> {
        self.with_text(band, Some(label), None)
    }

    /// Replace only the supplied fields. Clearing the last annotation removes the state.
    pub fn with_text(
        &self,
        band: usize,
        label: Option<&str>,
        note: Option<&str>,
    ) -> Result<Option<Vec<u8>>, EffectError> {
        if band >= BANDS {
            return Err(EffectError::Invalid(
                "EQ band index is out of bounds".into(),
            ));
        }
        let mut labels = self.labels;
        let mut notes = self.notes;
        if let Some(label) = label {
            if label.len() > 4 * Self::LABEL_LIMIT
                || label.chars().count() > Self::LABEL_LIMIT
                || label.chars().any(char::is_control)
            {
                return Err(EffectError::Invalid(
                    "EQ label must contain up to 24 printable characters".into(),
                ));
            }
            labels[band] = label.trim_matches(' ');
        }
        if let Some(note) = note {
            if note.len() > 4 * NOTE_LIMIT
                || note.chars().count() > NOTE_LIMIT
                || note.contains('\0')
            {
                return Err(EffectError::Invalid("Invalid EQ note".into()));
            }
            notes[band] = note;
        }
        if labels == self.labels && notes == self.notes {
            return Ok(None);
        }
        let text_bytes = labels
            .iter()
            .chain(&notes)
            .map(|text| text.len())
            .sum::<usize>();
        if text_bytes == 0 {
            return Ok(Some(Vec::new()));
        }
        let mut bytes = Vec::with_capacity(SIGNATURE.len() + BANDS * 4 + text_bytes);
        bytes.extend_from_slice(SIGNATURE);
        for (label, note) in labels.into_iter().zip(notes) {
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
