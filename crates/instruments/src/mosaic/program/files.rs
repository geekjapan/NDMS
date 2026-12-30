// SPDX-License-Identifier: AGPL-3.0-only
// File records follow MosaicModel.cs and SoundFontRelink.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::fs::File;

use super::*;

/// The frames of one SoundFont sample, with the neighbouring data that zones may reach.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MosaicFontRange {
    pub sample: u64,
    pub pre: u64,
    pub post: u64,
}

/// One decoded `file` record of a program.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MosaicFile {
    pub reference: String,
    pub font: Option<MosaicFontRange>,
    /// The bundled sample that plays, if the program has one for this record.
    pub slot: Option<usize>,
}

/// Rewrite the `file` records of a program. `None` keeps a record as it is.
/// The other lines and their order stay the same.
pub fn map_mosaic_files<E: From<InstrumentError>>(
    text: &str,
    mut map: impl FnMut(&MosaicFile) -> Result<Option<String>, E>,
) -> Result<String, E> {
    let (_, references) = Program::parse(text)?;
    let mut references = references.into_iter();
    let mut mapped = String::with_capacity(text.len());
    let mut notes = Vec::new();
    for line in text.lines() {
        // A `file` line without a path is no record (MosaicProgram.cpp:59-63).
        let mut fields = line.split_ascii_whitespace();
        let record = (fields.next() == Some("file") && fields.next().is_some())
            .then(|| references.next())
            .flatten();
        let target = match record {
            Some(source) => {
                let note = named::note(&source.reference);
                let slot = match source.copy {
                    Some(slot) => Some(slot),
                    None => bundle_sample_index(&source.reference)?,
                };
                let target = map(&MosaicFile {
                    font: u64::try_from(source.index)
                        .ok()
                        .map(|sample| MosaicFontRange {
                            sample,
                            pre: source.pre,
                            post: source.post,
                        }),
                    reference: source.reference,
                    slot,
                })?;
                // A bundled sample no longer tells its name.
                let bundled = |target: &String| target.starts_with(MOSAIC_SAMPLE_PREFIX);
                notes.push(note.filter(|_| target.as_ref().is_some_and(bundled)));
                target
            }
            None => None,
        };
        match target {
            Some(target) => {
                mapped.push_str("file ");
                mapped.push_str(&target);
            }
            None => mapped.push_str(line),
        }
        mapped.push('\n');
    }
    if notes.iter().any(Option::is_some) {
        mapped = named::with_notes(&mapped, &notes);
    }
    Ok(mapped)
}

/// Encode one text field of a program, as `MosaicProgram.Escape` does.
pub fn mosaic_escape_field(text: &str) -> String {
    use std::fmt::Write;
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch <= ' ' || matches!(ch, '%' | '=') {
            write!(escaped, "%{:02X}", ch as u8).unwrap();
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

/// An opened SoundFont. It decodes only the samples that a program names.
pub struct MosaicSoundFont(SoundFont);

impl MosaicSoundFont {
    pub fn open(file: File) -> Result<Self, InstrumentError> {
        if !file.metadata()?.is_file() {
            return Err(InstrumentError::Invalid("Mosaic SoundFont is not a file"));
        }
        SoundFont::read(file).map(Self)
    }

    /// Decode one mono sample of at most `limit` frames.
    pub fn sample(
        &mut self,
        range: MosaicFontRange,
        limit: usize,
    ) -> Result<Audio, InstrumentError> {
        self.0.sample(
            range.sample,
            range.pre,
            range.post,
            |count| {
                (count <= limit)
                    .then_some(())
                    .ok_or(InstrumentError::Invalid("Mosaic program exceeds PCM limit"))
            },
            || Ok(()),
        )
    }
}

impl MosaicReadback {
    /// The loaded audio of a `file` record, or nothing for a missing sample.
    pub fn file(&self, index: usize) -> Option<&MosaicZoneAsset> {
        self.files.get(index)?.as_ref()
    }
}
