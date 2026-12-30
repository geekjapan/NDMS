// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, BufRead, BufReader, Read, Write};

use super::{
    Entry, LibraryDirectory, LibraryFileIdentity, Listing, OsStr, Package, access, changed,
    package, recheck,
};
use crate::custom_devices::bundle::{PACKAGE_SAMPLE_BYTES, SOURCE_LIMIT, WAV_HEADER};

// One JSON file is published atomically. Listing needs only its first line.
const SIZE: &str = ",\"ndmsSamplePcmBytes\":";
const MAP: &str = ",\"sampleData\":\n";
const INLINE: usize = ((16 << 20) + 8 * WAV_HEADER).div_ceil(3) * 4;
const LEGACY_LIMIT: usize = SOURCE_LIMIT * 6 + INLINE + 16_384;
pub(super) const MAX_PAYLOAD: usize = PACKAGE_SAMPLE_BYTES;

// WAVs have already been checked by check_archive() or from_project(). Count each stored WAV once.
fn pcm_bytes(package: &Package) -> Result<usize, String> {
    package
        .sample_data
        .iter()
        .try_fold(0_usize, |sum, (key, encoded)| {
            if !package.samples.contains(key) || key.is_empty() || !encoded.len().is_multiple_of(4)
            {
                return Err("Invalid saved device sample data.".into());
            }
            let padding = encoded.len() - encoded.trim_end_matches('=').len();
            let bytes = (encoded.len() / 4 * 3)
                .checked_sub(padding + WAV_HEADER)
                .ok_or_else(changed)?;
            sum.checked_add(bytes)
                .filter(|n| *n <= PACKAGE_SAMPLE_BYTES)
                .ok_or_else(changed)
        })
}

pub(super) fn index_bytes(text: &str, payload: usize) -> usize {
    if payload == 0 {
        text.len()
    } else {
        // The index replaces the final '}' with two keys, the byte count and a newline.
        text.len() + SIZE.len() + MAP.len() + payload.ilog10() as usize
    }
}

fn validate_size(size: u64) -> Result<(), String> {
    if size > package::PACKAGE_LIMIT as u64 {
        return Err("The device file is too large.".into());
    }
    Ok(())
}

pub(super) fn publish(
    directory: &LibraryDirectory,
    listing: &Listing,
    replacing: Option<&Entry>,
    file: &str,
    package: &mut Package,
) -> Result<(String, usize), String> {
    let large = package.sample_data.values().map(String::len).sum::<usize>() > INLINE;
    let payload = if large { pcm_bytes(package)? } else { 0 };
    let data = large.then(|| std::mem::take(&mut package.sample_data));
    let text = package::serialize(package)?;
    let index_len = index_bytes(&text, payload);
    if index_len > LEGACY_LIMIT {
        return Err("The saved device metadata is too large.".into());
    }
    listing.check_write(replacing, index_len, payload)?;
    let mut size = 0;
    let stage = directory
        .stage_with(|output| {
            let Some(data) = data else {
                return output.write_all(text.as_bytes());
            };
            let header = text
                .strip_suffix('}')
                .ok_or_else(|| io::Error::other("invalid device object"))?;
            write!(output, "{header}{SIZE}{payload}{MAP}")?;
            serde_json::to_writer(&mut *output, &data)?;
            output.write_all(b"}")?;
            size = output.metadata()?.len();
            Ok(())
        })
        .map_err(access)?;
    validate_size(size)?;
    if let Some(entry) = replacing {
        let previous = recheck(directory, entry)?;
        if entry.payload > 0 {
            previous.check_archive(entry.kind)?;
        }
        stage
            .replace_checked(file, entry.file_identity)
            .map_err(access)?;
    } else {
        stage.publish_new(file).map_err(access)?;
    }
    Ok((text, payload))
}

fn split_index(line: &str) -> Option<(&str, usize)> {
    let (header, size) = line.strip_suffix(MAP)?.rsplit_once(SIZE)?;
    let bytes: usize = size.parse().ok()?;
    (bytes > 0 && size.len() == 1 + bytes.ilog10() as usize && line.len() <= LEGACY_LIMIT)
        .then_some((header, bytes))
}

pub(super) fn read_index(
    directory: &LibraryDirectory,
    name: &OsStr,
) -> Result<(String, LibraryFileIdentity, usize), String> {
    let (file, identity) = directory.open_file_with_identity(name).map_err(access)?;
    let size = file.metadata().map_err(access)?.len();
    validate_size(size)?;
    let mut input = BufReader::new(file.take(LEGACY_LIMIT as u64 + 1));
    let mut text = String::new();
    input.read_line(&mut text).map_err(access)?;
    if let Some((header, payload)) = split_index(&text) {
        let body = (size as usize)
            .checked_sub(text.len())
            .ok_or_else(changed)?;
        if !(1..=PACKAGE_SAMPLE_BYTES).contains(&payload)
            || body < payload.div_ceil(3) * 4
            || body > (payload + 8 * WAV_HEADER).div_ceil(3) * 4 + 1024
        {
            return Err(changed());
        }
        return Ok((format!("{header}}}"), identity, payload));
    }
    input.read_to_string(&mut text).map_err(access)?;
    if text.len() > LEGACY_LIMIT {
        return Err("The saved device metadata is too large.".into());
    }
    Ok((text, identity, 0))
}

pub(super) fn checked_header(
    text: &str,
    entry: &Entry,
    package: &Package,
) -> Result<String, String> {
    let line = text.split_inclusive('\n').next().ok_or_else(changed)?;
    let (header, payload) = split_index(line).ok_or_else(changed)?;
    if payload != entry.payload || line.len() != entry.bytes || pcm_bytes(package)? != payload {
        return Err(changed());
    }
    Ok(format!("{header}}}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_maps_charge_only_pcm_and_respect_the_whole_file_limit() {
        let size = package::PACKAGE_LIMIT as u64;
        validate_size(size).unwrap();
        assert!(validate_size(size + 1).is_err());
        let listing = Listing {
            payload: PACKAGE_SAMPLE_BYTES / 2,
            ..Listing::default()
        };
        listing
            .check_write(None, 4096, PACKAGE_SAMPLE_BYTES / 2)
            .unwrap();
        assert!(
            listing
                .check_write(None, 4096, PACKAGE_SAMPLE_BYTES / 2 + 1)
                .is_err()
        );
        assert!(split_index("{\"name\":\"A\",\"sampleData\":\n").is_none());
    }

    #[test]
    fn the_complete_first_line_counts_towards_both_index_limits() {
        let text = r#"{"name":"A"}"#;
        assert_eq!(index_bytes(text, 0), text.len());
        for payload in [1, 100, PACKAGE_SAMPLE_BYTES] {
            let header = text.strip_suffix('}').unwrap();
            let line = format!("{header}{SIZE}{payload}{MAP}");
            assert_eq!(index_bytes(text, payload), line.len());
            assert_eq!(split_index(&line), Some((header, payload)));
            assert!(split_index(&format!("{header}{SIZE}0{payload}{MAP}")).is_none());
        }
    }

    #[test]
    fn an_ordinary_multiline_file_can_put_metadata_after_the_sample_map() {
        let root = tempfile::tempdir().unwrap();
        let directory =
            LibraryDirectory::open(&root.path().canonicalize().unwrap(), false).unwrap();
        let text = "{\"format\":\"nota.device\",\"sampleData\":\n{},\"source\":\"after the map\"}";
        let file = "a.notadevice";
        std::fs::write(directory.path().join(file), text).unwrap();
        let (index, _, payload) = read_index(&directory, OsStr::new(file)).unwrap();
        assert_eq!(index, text);
        assert_eq!(payload, 0);
    }
}
