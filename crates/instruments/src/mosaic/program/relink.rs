// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Sf2Importer.Relink and MosaicProgram.Escape at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::fmt::Write;

use ndms_project::PreparedAudio;

use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct LinkedFont {
    text: String,
    files: Vec<Option<usize>>,
    samples: Vec<Reference>,
}

impl LinkedFont {
    pub(super) fn read(text: &str, references: Vec<Reference>) -> Option<Self> {
        let mut sources = text.lines().filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            (fields.next() == Some("source")).then_some(fields)
        });
        let mut source = sources.next()?;
        if sources.next().is_some() || source.next()? != "sf2" {
            return None;
        }
        let path = unescape(source.next()?).ok()?;
        if path.is_empty() || path.starts_with(MOSAIC_SAMPLE_PREFIX) {
            return None;
        }
        let mut slots = BTreeMap::new();
        let mut samples = Vec::new();
        let files = references
            .into_iter()
            .map(|file| {
                if file.index < 0 || file.reference != path {
                    return None;
                }
                Some(
                    *slots
                        .entry((file.index, file.pre, file.post))
                        .or_insert_with(|| {
                            let slot = samples.len();
                            samples.push(file);
                            slot
                        }),
                )
            })
            .collect();
        (!samples.is_empty()).then(|| Self {
            text: text.to_owned(),
            files,
            samples,
        })
    }
}

impl MosaicLayout {
    /// The original SoundFont basename, independent of the platform that saved it.
    pub fn soundfont_name(&self) -> Option<&str> {
        let path = &self.soundfont.as_ref()?.samples[0].reference;
        path.rsplit(['/', '\\', ':']).next()
    }

    pub fn soundfont_copied(&self) -> bool {
        self.soundfont
            .as_ref()
            .is_some_and(|font| font.samples.iter().all(|s| s.copy.is_some()))
    }

    /// Stage only the sample ranges named by the saved map, from a user-selected file.
    pub fn copy_soundfont_samples(
        &self,
        path: &Path,
        file: File,
        cancelled: impl Fn() -> bool,
    ) -> Result<Vec<PreparedAudio>, InstrumentError> {
        let source = self
            .soundfont
            .as_ref()
            .ok_or(InstrumentError::Invalid("no linked SoundFont"))?;
        let check = || {
            if cancelled() {
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
            }
            Ok(())
        };
        check()?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(InstrumentError::Invalid("Mosaic SoundFont is not a file"));
        }
        let key = source.samples[0].disk_key(path.to_owned(), &metadata);
        let mut font = SoundFont::read(file)?;
        let mut remaining = MAX_MOSAIC_PCM_FRAMES;
        let mut samples = Vec::with_capacity(source.samples.len());
        for sample in &source.samples {
            check()?;
            let audio = font.sample(
                sample.index as u64,
                sample.pre,
                sample.post,
                |count| {
                    remaining = remaining
                        .checked_sub(count)
                        .ok_or(InstrumentError::Invalid("Mosaic program exceeds PCM limit"))?;
                    Ok(())
                },
                check,
            )?;
            samples.push(PreparedAudio::stage(Arc::new(audio), 1)?);
        }
        key.verify(font.metadata()?)?;
        key.verify(path.symlink_metadata()?)?;
        check()?;
        Ok(samples)
    }

    /// Preserve the native references for Nota. NDMS reads the staged WAV slots.
    pub fn relinked_soundfont(
        &self,
        current: &str,
        path: &Path,
        offset: usize,
    ) -> Result<String, InstrumentError> {
        let source = self
            .soundfont
            .as_ref()
            .filter(|font| font.text == current)
            .ok_or(InstrumentError::Invalid(
                "Mosaic program changed before relink",
            ))?;
        let path = path
            .to_str()
            .filter(|name| external_path(name))
            .ok_or(InstrumentError::Invalid("Mosaic SoundFont path"))?;
        let escaped = mosaic_escape_field(path);
        let mut output = String::with_capacity(current.len());
        let mut files = source.files.iter();
        for line in mosaic_program_lines(current) {
            let mut fields = line.split_ascii_whitespace();
            match fields.next() {
                Some("source") => {
                    write!(output, "source sf2 {escaped}").unwrap();
                    for field in fields.skip(2) {
                        write!(output, " {field}").unwrap();
                    }
                }
                Some("file") => {
                    if let Some(&Some(slot)) = files.next() {
                        let slot = slot
                            .checked_add(offset)
                            .filter(|&s| s < MAX_FILES)
                            .ok_or(InstrumentError::Invalid("Mosaic sample slot"))?;
                        write!(output, "file {escaped}").unwrap();
                        for field in fields.skip(1).filter(|v| !v.starts_with("copy=")) {
                            write!(output, " {field}").unwrap();
                        }
                        write!(output, " copy={MOSAIC_SAMPLE_PREFIX}{slot}").unwrap();
                    } else {
                        output.push_str(line);
                    }
                }
                _ => output.push_str(line),
            }
            output.push('\n');
            if output.len() > 8 * 1024 * 1024 {
                return Err(InstrumentError::Invalid("Mosaic program is too large"));
            }
        }
        Ok(output)
    }

    /// Replace matched file records with bundled sample slots, keeping all zone settings and
    /// preserving detected root notes from the original references.
    pub fn relinked_files(
        &self,
        current: &str,
        slots: &[Option<usize>],
        offset: usize,
    ) -> Result<String, InstrumentError> {
        if slots.len() != self.file_references.len() {
            return Err(InstrumentError::Invalid(
                "Mosaic program changed before folder relink",
            ));
        }
        let mut iter = slots.iter();
        let output = map_mosaic_files::<InstrumentError>(current, |_| {
            let Some(&entry) = iter.next() else {
                return Err(InstrumentError::Invalid(
                    "Mosaic program changed before folder relink",
                ));
            };
            entry
                .map(|slot| {
                    let slot = slot
                        .checked_add(offset)
                        .filter(|&s| s < MAX_FILES)
                        .ok_or(InstrumentError::Invalid("Mosaic sample slot"))?;
                    Ok(format!("{MOSAIC_SAMPLE_PREFIX}{slot}"))
                })
                .transpose()
        })?;
        if iter.next().is_some() {
            return Err(InstrumentError::Invalid(
                "Mosaic program changed before folder relink",
            ));
        }
        if output.len() > 8 * 1024 * 1024 {
            return Err(InstrumentError::Invalid("Mosaic program is too large"));
        }
        Ok(output)
    }
}
