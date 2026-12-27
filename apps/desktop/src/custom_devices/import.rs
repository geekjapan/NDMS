// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_custom::Kind;

use super::bundle::{SOURCE_LIMIT, open_regular, read_bounded};

mod package;
pub(crate) use package::DraftFile;

pub(crate) fn draft(path: &Path, expected: Kind) -> Result<DraftFile, String> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("notadevice"))
    {
        return package::read(path, expected);
    }
    Ok(DraftFile {
        source: source(path)?,
        samples: Vec::new(),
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
    use std::io::Write;

    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
    {
        return Err("Select a WAV sample.".into());
    }
    let file = open_regular(path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let bytes = read_bounded(
        file,
        &path.display().to_string(),
        super::bundle::SAMPLE_BYTES + 44,
    )?;
    let mut input = tempfile::tempfile().map_err(|error| error.to_string())?;
    input.write_all(&bytes).map_err(|error| error.to_string())?;
    let (audio, _) = ndms_media::Audio::read_wav_file(&input).map_err(|error| error.to_string())?;
    let rate = audio.sample_rate;
    if !(8_000..=384_000).contains(&rate)
        || audio.frames.len() < 2
        || audio.frames.len() > rate as usize * 30
        || audio.frames.len() * 4 > super::bundle::SAMPLE_BYTES
    {
        return Err("Samples must be 8–384 kHz, at least two frames, and no more than 30 seconds or 16 MiB after conversion to mono.".into());
    }
    let size = audio.frames.len() as u32 * 4;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([3, 0, 1, 0]);
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 4).to_le_bytes());
    wav.extend([4, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    for [left, right] in audio.frames {
        wav.extend((left * 0.5 + right * 0.5).to_le_bytes());
    }
    Ok(wav)
}
