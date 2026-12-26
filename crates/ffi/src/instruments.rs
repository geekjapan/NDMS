// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub(crate) mod aurora;
pub(crate) mod rhythm;

pub(crate) mod mosaic;

use std::{
    ffi::{CStr, c_char},
    fs::File,
    io::Read,
    ptr,
};

use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::NotaResult;

const INVALID: NotaResult = NotaResult::InvalidArg;

fn instrument_at(
    document: &ProjectDocument,
    track: usize,
    kind: i32,
) -> Result<&Value, NotaResult> {
    let instrument = &document.manifest()["tracks"][track]["instrument"];
    if instrument["kind"].as_i64() != Some(i64::from(kind)) {
        return Err(INVALID);
    }
    Ok(instrument)
}

pub(crate) fn state(document: &ProjectDocument, instrument: &Value) -> Result<Vec<u8>, NotaResult> {
    let Some(reference) = instrument["state"].as_str().filter(|path| !path.is_empty()) else {
        return Ok(Vec::new());
    };
    let path = document
        .resolve_bundle_file(reference)
        .map_err(|_| INVALID)?;
    let mut bytes = Vec::new();
    const LIMIT: u64 = 128 * 1024 * 1024;
    File::open(path)
        .map_err(|_| INVALID)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > LIMIT {
        return Err(INVALID);
    }
    Ok(bytes)
}

fn put_state(
    document: &ProjectDocument,
    track: usize,
    bytes: &[u8],
    edit: impl FnOnce(&mut Value),
) -> Result<ProjectDocument, NotaResult> {
    let (document, reference) = document.with_plugin_state(bytes).map_err(|_| INVALID)?;
    let mut manifest = document.manifest().clone();
    let instrument = &mut manifest["tracks"][track]["instrument"];
    instrument["state"] = Value::String(reference);
    edit(instrument);
    document.with_manifest(manifest).map_err(|_| INVALID)
}

unsafe fn text<'a>(value: *const c_char) -> Result<&'a str, NotaResult> {
    if value.is_null() {
        return Ok("");
    }
    unsafe { CStr::from_ptr(value) }
        .to_str()
        .map_err(|_| INVALID)
}

unsafe fn copy_output<T: Copy>(source: &[T], output: *mut T, capacity: usize) -> usize {
    let count = source.len().min(capacity);
    if output.is_null() || !output.is_aligned() || count == 0 {
        return 0;
    }
    unsafe { ptr::copy_nonoverlapping(source.as_ptr(), output, count) };
    count
}
