// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ffi::c_char, ptr, slice};

use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change};

use super::{BAD, external_midi::EXTERNAL_KIND, optional_text, text};

const ROLE_FIELDS: [&str; 4] = ["id", "name", "outputUid", "outputName"];

unsafe fn read_column<'a>(
    data: *const *const c_char,
    length: usize,
    nullable: bool,
) -> Result<Option<&'a [*const c_char]>, NotaResult> {
    if data.is_null() {
        return if nullable || length == 0 {
            Ok(None)
        } else {
            Err(BAD)
        };
    }
    if !data.is_aligned() {
        return Err(BAD);
    }
    // SAFETY: The caller guarantees a pointer array of the requested length.
    Ok(Some(unsafe { slice::from_raw_parts(data, length) }))
}

pub(super) unsafe fn copy_text(text: &str, output: *mut c_char, capacity: i32) -> i32 {
    let Ok(length) = i32::try_from(text.len()) else {
        return -1;
    };
    if !output.is_null() && capacity > 0 {
        let count = text.len().min((capacity - 1) as usize);
        // SAFETY: Destination has capacity bytes, and input text is engine-owned.
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr().cast(), output, count);
            ptr::write(output.add(count), 0);
        }
    }
    length
}

/// # Safety
/// Pointer arrays, if present, have count readable entries. Non-null entries are readable,
/// NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_roles_set(
    handle: *mut NotaEngine,
    ids: *const *const c_char,
    names: *const *const c_char,
    output_uids: *const *const c_char,
    output_names: *const *const c_char,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        let count = usize::from(u16::try_from(count).map_err(|_| BAD)?);
        // SAFETY: FFI callers provide the pointer arrays and strings described in the contract.
        let (ids, names, uids, output_names) = unsafe {
            (
                read_column(ids, count, false)?,
                read_column(names, count, false)?,
                read_column(output_uids, count, true)?,
                read_column(output_names, count, true)?,
            )
        };
        let mut roles = Vec::with_capacity(count);
        for index in 0..count {
            let column =
                |data: Option<&[*const c_char]>| data.map_or(ptr::null(), |values| values[index]);
            // SAFETY: All non-null entries are NUL-terminated according to the caller contract.
            let (id, name, uid, output_name) = unsafe {
                (
                    text(column(ids))?,
                    optional_text(column(names))?,
                    optional_text(column(uids))?,
                    optional_text(column(output_names))?,
                )
            };
            if id.is_empty() {
                return Err(BAD);
            }
            roles.push(json!({"id":id, "name":name, "outputUid":uid, "outputName":output_name}));
        }
        engine.edit_manifest(|manifest| {
            manifest["midiOutputRoles"] = Value::Array(roles);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_role_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.document().manifest()["midiOutputRoles"]
            .as_array()
            .map_or(0, |roles| roles.len() as i32)
    })
}

/// # Safety
/// Non-null output has at least capacity writable bytes when capacity is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_role_text(
    handle: *const NotaEngine,
    index: i32,
    field: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let (Ok(index), Ok(field)) = (usize::try_from(index), usize::try_from(field)) else {
            return -1;
        };
        let Some(field) = ROLE_FIELDS.get(field) else {
            return -1;
        };
        let Some(role) = engine.document().manifest()["midiOutputRoles"].get(index) else {
            return -1;
        };
        // SAFETY: The caller provides a writable buffer of the given capacity.
        unsafe { copy_text(role[*field].as_str().unwrap_or(""), output, capacity) }
    })
}

/// # Safety
/// Non-null strings must point to readable, NUL-terminated input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_role_rebind(
    handle: *mut NotaEngine,
    role_id: *const c_char,
    output_uid: *const c_char,
    output_name: *const c_char,
) -> NotaResult {
    change(handle, |engine| {
        if engine.playing() {
            return Err(BAD);
        }
        // SAFETY: FFI callers provide NUL-terminated strings for non-null pointers.
        let (id, uid, name) = unsafe {
            (
                text(role_id)?,
                optional_text(output_uid)?,
                optional_text(output_name)?,
            )
        };
        engine.edit_manifest(|manifest| {
            let role = manifest["midiOutputRoles"]
                .as_array_mut()
                .and_then(|roles| {
                    roles
                        .iter_mut()
                        .find(|role| role["id"].as_str() == Some(id))
                })
                .ok_or(BAD)?;
            role["outputUid"] = json!(uid);
            role["outputName"] = json!(name);
            for track in manifest["tracks"].as_array_mut().ok_or(BAD)? {
                let instrument = &mut track["instrument"];
                if instrument["kind"].as_i64() == Some(i64::from(EXTERNAL_KIND))
                    && instrument["externalMidi"]["roleId"].as_str() == Some(id)
                {
                    instrument["externalMidi"]["outputUid"] = json!(uid);
                    instrument["externalMidi"]["outputName"] = json!(name);
                }
            }
            Ok(())
        })
    })
}
