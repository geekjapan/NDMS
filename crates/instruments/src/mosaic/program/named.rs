// SPDX-License-Identifier: AGPL-3.0-only
// SamplerModel.DetectRoot reads the name of a zone's file in MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

/// A project holds its samples under a number, so a zone keeps the note that the name of its file
/// gave. The name itself stays out of the project. Nota skips the field (MosaicProgram.cpp 71-116).
const FIELD: &str = "named=";

pub(super) fn read<'a>(mut fields: impl Iterator<Item = &'a str>) -> Option<u8> {
    fields
        .find_map(|field| field.strip_prefix(FIELD)?.parse().ok())
        .filter(|note| *note < 128)
}

/// The note in the last part of a reference (MosaicPaths.FileName). A bundled sample has no name.
pub(super) fn note(reference: &str) -> Option<u8> {
    if reference.starts_with(MOSAIC_SAMPLE_PREFIX) || reference.starts_with("data:") {
        return None;
    }
    // One letter before the colon is a drive. More are a scheme, such as `samples:`.
    let scheme = reference.find(':').filter(|at| *at >= 2);
    let cut = reference.rfind(['/', '\\']).max(scheme);
    crate::detect_root(cut.map_or(reference, |cut| &reference[cut + 1..]))
}

/// Note the root that each zone's file name gives. `names` are the files of the program in order.
pub fn mosaic_program_with_named_roots(text: &str, names: &[impl AsRef<str>]) -> String {
    let notes: Vec<_> = names.iter().map(|name| note(name.as_ref())).collect();
    with_notes(text, &notes)
}

/// Keep the notes of the references that are about to become bundled samples.
pub(super) fn keep(text: &str) -> String {
    let notes: Vec<_> = mosaic_program_lines(text)
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            (fields.next() == Some("file")).then(|| fields.next())?
        })
        .map(|reference| note(&unescape(reference).ok()?))
        .collect();
    with_notes(text, &notes)
}

pub(super) fn with_notes(text: &str, notes: &[Option<u8>]) -> String {
    use std::fmt::Write;
    let mut noted = String::with_capacity(text.len());
    for line in text.lines() {
        noted.push_str(line);
        let mut fields = line.split_ascii_whitespace();
        if fields.next() == Some("zone")
            && read(fields.clone()).is_none()
            && let Some(note) = zone_file(fields).and_then(|file| *notes.get(file)?)
        {
            write!(noted, " {FIELD}{note}").unwrap();
        }
        noted.push('\n');
    }
    noted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_samples_keep_the_note_from_their_file_name() {
        let source = "mosaic 1\nfile samples:Keys/Piano_F#3.wav\nfile samples:Pad.wav\ngroup\n\
            zone f=0 root=60 klo=0 khi=127\nzone f=1 root=60 klo=0 khi=127\n";
        let layout = MosaicLayout::read(source).unwrap();
        assert_eq!(layout.zones[0].named_root, Some(54));
        assert_eq!(layout.zones[1].named_root, None);

        let bundled = mosaic_program_with_samples(source, &[Some(0), Some(1)]);
        let layout = MosaicLayout::read(&bundled).unwrap();
        assert_eq!(layout.zones[0].named_root, Some(54));
        assert_eq!(layout.zones[1].named_root, None);

        let mapped = map_mosaic_files::<InstrumentError>(source, |file| {
            Ok(Some(format!(
                "{MOSAIC_SAMPLE_PREFIX}{}",
                usize::from(file.reference.contains("Pad"))
            )))
        })
        .unwrap();
        let layout = MosaicLayout::read(&mapped).unwrap();
        assert_eq!(layout.zones[0].named_root, Some(54));
        assert_eq!(layout.zones[1].named_root, None);
    }

    #[test]
    fn named_roots_attach_to_already_bundled_zones() {
        let source = "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60 klo=0 khi=127\n";
        let noted = mosaic_program_with_named_roots(source, &["Brass/Horn_Eb5.wav"]);
        let layout = MosaicLayout::read(&noted).unwrap();
        assert_eq!(layout.zones[0].named_root, Some(75));
    }
}
