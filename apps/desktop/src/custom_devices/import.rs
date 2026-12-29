// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_custom::Kind;

use super::bundle::{SOURCE_LIMIT, open_regular, read_bounded};

use super::package;
pub(crate) use package::DraftFile;

pub(crate) fn draft(path: &Path, expected: Kind) -> Result<DraftFile, String> {
    if package::has_extension(path) {
        return package::read(path, expected);
    }
    Ok(DraftFile {
        source: source(path)?,
        samples: None,
    })
}

pub(crate) fn source(path: &Path) -> Result<String, String> {
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
    {
        return Err("Select a JavaScript (.js) source file.".into());
    }
    let file = open_regular(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let bytes = read_bounded(file, &path.display().to_string(), SOURCE_LIMIT)?;
    String::from_utf8(bytes).map_err(|_| "Custom source must be UTF-8.".into())
}

pub(crate) fn sample(path: &Path) -> Result<Vec<u8>, String> {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            crate::browser::AUDIO_EXTENSIONS
                .iter()
                .any(|kind| ext.eq_ignore_ascii_case(kind))
        })
    {
        return Err("Select a WAV, AIFF, FLAC or MP3 sample.".into());
    }
    let file = open_regular(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    // Bound the encoded stereo file separately from the mono PCM kept by the instrument.
    let limit = ndms_custom::MAX_SAMPLE_PCM_BYTES * 2 + ndms_custom::sample_wav::HEADER;
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() <= limit as u64)
    {
        return Err("Select a regular audio file of at most 256 MiB plus its WAV header.".into());
    }
    ndms_import::decode_mono_wav_prefix(
        file,
        ndms_custom::MAX_SAMPLE_SECONDS,
        ndms_custom::MAX_SAMPLE_PCM_BYTES,
    )
    .map_err(|error| match error {
        ndms_import::ImportError::TooLarge => format!(
            "Could not fit the sample in memory. All slots share {} MiB of mono PCM. Shorten the sample or lower its sample rate.",
            ndms_custom::MAX_SAMPLE_PCM_BYTES / (1024 * 1024)
        ),
        other => other.to_string(),
    })
}
