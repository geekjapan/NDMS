// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ffi::c_char, fs, io::ErrorKind, path::Path};

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_project::{ProjectDocument, ProjectError};

use super::{INVALID, copy_output, instrument_at, put_state, state, text};
use crate::{NotaEngine, NotaResult, access};

pub(crate) fn read(bytes: &[u8]) -> Result<(&[u8], &str), NotaResult> {
    if bytes.is_empty() {
        return Ok((&[], ""));
    }
    let header = bytes.get(..12).ok_or(INVALID)?;
    if &header[..8] != b"MOSC\x01\x00\x00\x00" {
        return Err(INVALID);
    }
    let count = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    let end = count
        .checked_mul(4)
        .and_then(|size| size.checked_add(12))
        .ok_or(INVALID)?;
    let payload_start = end.checked_add(4).ok_or(INVALID)?;
    let length = u32::from_le_bytes(
        bytes
            .get(end..payload_start)
            .ok_or(INVALID)?
            .try_into()
            .unwrap(),
    ) as usize;
    let text = bytes
        .get(payload_start..)
        .filter(|text| text.len() == length)
        .ok_or(INVALID)?;
    Ok((
        &bytes[12..end],
        std::str::from_utf8(text).map_err(|_| INVALID)?,
    ))
}

pub(crate) fn resolved_program(
    document: &ProjectDocument,
    track: usize,
) -> Result<Option<String>, NotaResult> {
    let instrument = instrument_at(document, track, 17)?;
    let bytes = state(document, instrument)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some(read(&bytes)?.1.to_owned()))
}

pub(crate) fn program_text(document: &ProjectDocument, track: usize) -> Result<String, NotaResult> {
    let instrument = instrument_at(document, track, 17)?;
    let program = resolved_program(document, track)?.unwrap_or_default();
    Ok(instrument["mosaicProgramText"]
        .as_str()
        .map_or(program, str::to_owned))
}

fn rewrite_assets(
    document: &ProjectDocument,
    program: &str,
) -> Result<(ProjectDocument, String), NotaResult> {
    let mut document = document.clone();
    let mut resolved = String::with_capacity(program.len());
    for chunk in program.split_inclusive('\n') {
        let mut parts = chunk.split_ascii_whitespace();
        if parts.next() != Some("file") {
            resolved.push_str(chunk);
            continue;
        }
        let token = parts.next().ok_or(INVALID)?;
        let reference = unescape(token)?;
        let named = reference
            .split_once(':')
            .filter(|(name, _)| matches!(*name, "samples" | "data"));
        let full = if let Some((name, relative)) = named {
            let Some(root) = crate::track_instrument::named_sample_root(name) else {
                resolved.push_str(chunk);
                continue;
            };
            let path = Path::new(relative);
            if !path
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
                || relative.is_empty()
                || relative.contains(['\\', '\0'])
            {
                return Err(INVALID);
            }
            let lookup = ProjectDocument::new()
                .with_asset_roots(std::slice::from_ref(&root))
                .map_err(|_| INVALID)?;
            match lookup.resolve_sample(relative) {
                Ok(full) => {
                    document = document
                        .with_sample_file(&root, &full)
                        .map_err(|_| INVALID)?;
                    full
                }
                Err(ProjectError::MissingSample(_)) => root.join(path),
                Err(_) => return Err(INVALID),
            }
        } else {
            let path = Path::new(&reference);
            if !path.is_absolute() || document.resolve_sample(&reference).is_ok() {
                resolved.push_str(chunk);
                continue;
            }
            match fs::canonicalize(path) {
                Ok(full) => {
                    document = document
                        .with_sample_file(full.parent().ok_or(INVALID)?, &full)
                        .map_err(|_| INVALID)?;
                    full
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    resolved.push_str(chunk);
                    continue;
                }
                Err(_) => return Err(INVALID),
            }
        };
        let token_start = token.as_ptr().addr() - chunk.as_ptr().addr();
        resolved.push_str(&chunk[..token_start]);
        for byte in full.to_str().ok_or(INVALID)?.bytes() {
            if byte.is_ascii_whitespace() || byte == b'%' || !byte.is_ascii() {
                use std::fmt::Write;
                write!(&mut resolved, "%{byte:02X}").map_err(|_| INVALID)?;
            } else {
                resolved.push(char::from(byte));
            }
        }
        resolved.push_str(&chunk[token_start + token.len()..]);
    }
    Ok((document, resolved))
}

fn unescape(reference: &str) -> Result<String, NotaResult> {
    let hex = |value: u8| (value as char).to_digit(16).map(|value| value as u8);
    let mut output = Vec::with_capacity(reference.len());
    let mut bytes = reference.as_bytes();
    while let [first, tail @ ..] = bytes {
        if let [b'%', a, b, rest @ ..] = bytes
            && let Some((a, b)) = hex(*a).zip(hex(*b))
        {
            output.push(a * 16 + b);
            bytes = rest;
        } else {
            output.push(*first);
            bytes = tail;
        }
    }
    String::from_utf8(output).map_err(|_| INVALID)
}

pub(crate) fn restore_state(
    engine: &mut crate::state::Engine,
    track: i32,
    index: usize,
    bytes: &[u8],
) -> Result<(), NotaResult> {
    let rate = engine.sample_rate();
    engine.edit_document(true, |document| {
        let resolved = document.with_imported_soundfonts(crate::import::sf2::imports());
        let mut active = instrument_at(&resolved, index, 17)?.clone();
        active["bypassed"] = false.into();
        Instrument::prepare_with_state(&resolved, &active, Some(bytes), rate)
            .map_err(|_| INVALID)?;
        let edited = put_state(&resolved, index, bytes, |instrument| {
            instrument
                .as_object_mut()
                .expect("Mosaic object")
                .remove("mosaicProgramText");
        })?;
        Ok((edited, ()))
    })?;
    if let Some(owner) = engine.routing_identities.query(track, -1, -1, 0, -1) {
        engine.mosaic_status.invalidate(owner);
    }
    Ok(())
}

pub(crate) fn prepare_program(
    document: &ProjectDocument,
    old: &[u8],
    program: &str,
) -> Result<(ProjectDocument, String, Vec<u8>), NotaResult> {
    if program.len() > 8 * 1024 * 1024 {
        return Err(INVALID);
    }
    let (params, _) = read(old)?;
    let parameters = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 17)
        .ok_or(INVALID)?
        .parameters;
    if params.len() / 4 > parameters.len() {
        return Err(INVALID);
    }
    let mut bytes = b"MOSC\x01\x00\x00\x00".to_vec();
    bytes.extend((parameters.len() as u32).to_le_bytes());
    bytes.extend_from_slice(params);
    for param in &parameters[params.len() / 4..] {
        bytes.extend(param.default.to_le_bytes());
    }
    let (existing, resolved) = rewrite_assets(document, program)?;
    bytes.extend((resolved.len() as u32).to_le_bytes());
    bytes.extend_from_slice(resolved.as_bytes());
    Ok((existing, resolved, bytes))
}

/// # Safety
/// Program points to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_mosaic_set_program(
    handle: *mut NotaEngine,
    id: i32,
    program: *const c_char,
    checkpoint: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        if program.is_null() {
            return 0;
        }
        let Ok(program) = (unsafe { text(program) }) else {
            return 0;
        };
        if program.len() > 8 * 1024 * 1024 {
            return 0;
        }
        let Some(index) = engine.track_index(id) else {
            return 0;
        };
        let rate = engine.sample_rate();
        let committed = engine
            .edit_document(checkpoint != 0, |existing| {
                let instrument = instrument_at(existing, index, 17)?;
                let old = state(existing, instrument)?;
                let (existing, resolved, bytes) = prepare_program(existing, &old, program)?;
                let instrument = instrument_at(&existing, index, 17)?;
                Instrument::prepare_with_state(&existing, instrument, Some(&bytes), rate)
                    .map_err(|_| INVALID)?;
                Ok((
                    put_state(&existing, index, &bytes, |instrument| {
                        if resolved == program {
                            instrument
                                .as_object_mut()
                                .expect("Mosaic object")
                                .remove("mosaicProgramText");
                        } else {
                            instrument["mosaicProgramText"] =
                                serde_json::Value::String(program.to_owned());
                        }
                    })?,
                    (),
                ))
            })
            .is_ok();
        if committed && let Some(owner) = engine.routing_identities.query(id, -1, -1, 0, -1) {
            engine.mosaic_status.invalidate(owner);
        }
        i32::from(committed)
    })
}

/// # Safety
/// A non-null output is writable for cap bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_mosaic_program(
    handle: *const NotaEngine,
    id: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(index) = engine.track_index(id) else {
            return 0;
        };
        let Ok(text) = program_text(engine.document(), index) else {
            return 0;
        };
        unsafe {
            copy_output(
                text.as_bytes(),
                out.cast(),
                usize::try_from(cap).unwrap_or(0),
            )
        };
        text.len() as i32
    })
}

#[cfg(test)]
mod tests {
    use super::program_text;
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, MosaicEdit, ProjectSession};
    use serde_json::json;

    #[test]
    fn mosaic_card_init_clears_legacy_program_and_keeps_opaque_values() {
        const NATIVE: &str = "mosaic 1\nname Native\n";
        const LEGACY: &str = "mosaic 1\nname Legacy\n";
        let folder = tempfile::tempdir().unwrap();
        let state = ndms_instruments::with_mosaic_program(None, NATIVE).unwrap();
        let (document, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();

        for (index, value) in [json!(LEGACY), json!({"vendorData": 1}), json!([1, 2])]
            .into_iter()
            .enumerate()
        {
            let mut manifest = document.manifest().clone();
            manifest["tracks"] = json!([{
                "type": 1,
                "instrument": {"kind": 17, "state": reference, "mosaicProgramText": value}
            }]);
            let original = folder.path().join(format!("Original {index}.nota"));
            ndms_storage::save_as(&document.with_manifest(manifest).unwrap(), &original).unwrap();

            let source = ProjectDocument::open(&original).unwrap();
            let mut session = ProjectSession::new(source.clone());
            let track = session.track_id(0).unwrap();
            let before = value.as_str().unwrap_or(NATIVE);
            assert_eq!(program_text(session.document(), 0).unwrap(), before);
            session
                .apply(
                    session.stamp(),
                    &[Command::EditMosaic {
                        track,
                        edit: MosaicEdit::ResetCard,
                    }],
                )
                .unwrap();
            assert_eq!(program_text(session.document(), 0).unwrap(), "");

            let reset = folder.path().join(format!("Reset {index}.nota"));
            ndms_storage::save_as(session.document(), &reset).unwrap();
            let reopened = ProjectDocument::open(&reset).unwrap();
            assert_eq!(program_text(&reopened, 0).unwrap(), "");
            let saved = reopened.manifest()["tracks"][0]["instrument"].get("mosaicProgramText");
            if value.is_string() {
                assert_eq!(saved, None);
            } else {
                assert_eq!(saved, Some(&value));
                let mut edited = source.manifest().clone();
                edited["tracks"][0]["instrument"]
                    .as_object_mut()
                    .unwrap()
                    .remove("mosaicProgramText");
                assert!(matches!(
                    ndms_storage::save_as(&source.with_manifest(edited).unwrap(), &folder.path().join(format!("Lost {index}.nota"))),
                    Err(ndms_storage::SaveError::Metadata(path)) if path.ends_with("/mosaicProgramText")
                ));
            }

            session.undo(session.stamp()).unwrap();
            assert_eq!(program_text(session.document(), 0).unwrap(), before);
        }
    }
}
