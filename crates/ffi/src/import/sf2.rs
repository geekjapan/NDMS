// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Sf2Reader.cpp and Sf2Inspect.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_project::ImportedSoundFont;
use std::ffi::{CStr, c_char};
use std::fs::{self, File};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, LazyLock, Mutex};

use ndms_instruments::soundfont::{import_sf2_tsv, inspect_sf2};

use crate::guarded;

// A managed project can reopen in a fresh engine. Its opaque state alone cannot grant file access.
static IMPORTS: LazyLock<Mutex<Arc<[ImportedSoundFont]>>> = LazyLock::new(Default::default);

pub(crate) fn forget_imports() {
    if let Ok(mut imports) = IMPORTS.lock() {
        *imports = Arc::default();
    }
}

pub(crate) fn imports() -> Arc<[ImportedSoundFont]> {
    IMPORTS
        .lock()
        .map(|list| Arc::clone(&list))
        .unwrap_or_default()
}

enum PathError {
    Missing,
    Invalid,
}

fn open_path(path: *const c_char) -> Result<(File, PathBuf), PathError> {
    if path.is_null() {
        return Err(PathError::Missing);
    }
    // SAFETY: Only called from FFI functions whose caller supplies a valid C string.
    let path = unsafe { CStr::from_ptr(path) }
        .to_str()
        .map_err(|_| PathError::Invalid)?;
    if !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(PathError::Missing);
    }
    File::open(path)
        .map(|file| (file, PathBuf::from(path)))
        .map_err(|_| PathError::Missing)
}

fn output(text: &str, out: *mut c_char, cap: i32) -> i32 {
    let Ok(len) = i32::try_from(text.len()) else {
        return 0;
    };
    if !out.is_null() && cap > 0 {
        let count = text.floor_char_boundary(text.len().min(cap as usize - 1));
        // SAFETY: The FFI caller supplies the declared writable output capacity.
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), count);
            out.add(count).write(0);
        }
    }
    len
}

/// # Safety
/// `path` must be null or a readable C string. `out` must be null or writable for a positive `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_inspect(path: *const c_char, out: *mut c_char, cap: i32) -> i32 {
    guarded(0, || {
        let text = match open_path(path) {
            Ok((file, _)) => inspect_sf2(file),
            Err(PathError::Missing) => "status 3\t\n".into(),
            Err(PathError::Invalid) => "status 2\t\n".into(),
        };
        output(&text, out, cap)
    })
}

/// # Safety
/// Non-null `data` and `out` must provide their declared readable and writable capacities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_inspect_bytes(
    data: *const u8,
    len: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    guarded(0, || {
        if data.is_null() || len <= 0 {
            return output("status 2\t\n", out, cap);
        }
        // SAFETY: The FFI caller supplies the declared readable input capacity.
        let data = unsafe { std::slice::from_raw_parts(data, len as usize) };
        output(&inspect_sf2(std::io::Cursor::new(data)), out, cap)
    })
}

/// # Safety
/// `path` must be null or a readable C string. `out` must be null or writable for a positive `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_import_preset(
    path: *const c_char,
    bank: i32,
    program: i32,
    index: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    guarded(0, || {
        let generation = crate::data_dir_generation();
        let text = match open_path(path) {
            Ok((file, path)) => {
                let selected = ImportedSoundFont::capture(path, &file);
                let text = import_sf2_tsv(&file, bank, program, index);
                if text.starts_with("meta ")
                    && let Some(source) = selected
                    && let Ok(mut imports) = IMPORTS.lock()
                    && generation == crate::data_dir_generation()
                {
                    let previous = imports.iter().filter(|entry| {
                        entry.spelling().as_os_str() != source.spelling().as_os_str()
                    });
                    *imports = std::iter::once(&source)
                        .chain(previous)
                        .take(256)
                        .cloned()
                        .collect();
                }
                text
            }
            Err(PathError::Missing) if path.is_null() => {
                "error missing\tmissing file path\n".into()
            }
            Err(PathError::Missing) => "error missing\tfile not found\n".into(),
            Err(PathError::Invalid) => "error invalid\tnot an SF2 file\n".into(),
        };
        output(&text, out, cap)
    })
}

#[cfg(all(test, unix))]
#[path = "../../../mcp/tests/support/synthetic_sf2.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn mosaic_state_reopens_only_a_previously_imported_unchanged_soundfont() {
        use crate::track_instrument::{
            mosaic::nota_track_mosaic_status, nota_engine_add_mosaic_track,
        };
        use crate::{
            nota_engine_create, nota_engine_destroy, plugin_host::device::nota_plugin_set_state,
        };
        use std::{ffi::CString, mem::MaybeUninit};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap().join("Tone.sf2");
        let data = fixture::synthetic_sf2();
        fs::write(&path, &data).unwrap();
        let program = format!(
            "mosaic 1\nfile {} sf2=0\nzone f=0 root=60\n",
            path.to_str()
                .unwrap()
                .replace('%', "%25")
                .replace(' ', "%20")
        );
        let bytes = ndms_instruments::with_mosaic_program(None, &program).unwrap();
        let handle = nota_engine_create();
        let id = nota_engine_add_mosaic_track(handle);
        let missing = |bytes: &[u8]| {
            let mut status = MaybeUninit::uninit();
            unsafe {
                assert_eq!(
                    nota_plugin_set_state(handle, id, -1, bytes.as_ptr(), bytes.len() as i32),
                    crate::NotaResult::Ok
                );
                assert_eq!(nota_track_mosaic_status(handle, id, status.as_mut_ptr()), 1);
                status.assume_init().missing
            }
        };
        assert_eq!(missing(&bytes), 1);
        let alias = path.with_file_name("Alias.sf2");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        let file = CString::new(alias.to_str().unwrap()).unwrap();
        let mut result = [0; 128];
        unsafe {
            nota_sf2_import_preset(file.as_ptr(), 0, 5, -1, result.as_mut_ptr(), 128);
        }
        let alias_state =
            ndms_instruments::with_mosaic_program(None, &program.replace("Tone.sf2", "Alias.sf2"))
                .unwrap();
        let audio =
            ndms_instruments::with_mosaic_program(None, &program.replace("sf2=0", "sf2=-1 sf2=0"))
                .unwrap();
        assert_eq!(missing(&alias_state), 0);
        let other = path.with_file_name("Other.sf2");
        std::os::unix::fs::symlink(&path, &other).unwrap();
        let unselected =
            ndms_instruments::with_mosaic_program(None, &program.replace("Tone.sf2", "Other.sf2"))
                .unwrap();
        assert_eq!(missing(&unselected), 1);
        let canonical = CString::new(path.to_str().unwrap()).unwrap();
        unsafe {
            nota_sf2_import_preset(canonical.as_ptr(), 0, 5, -1, result.as_mut_ptr(), 128);
        }
        assert_eq!(missing(&alias_state), 0);
        assert_eq!(missing(&audio), 1);
        assert_eq!(missing(&bytes), 0);
        fs::rename(&path, directory.path().join("old.sf2")).unwrap();
        fs::write(&path, data).unwrap();
        assert_eq!(missing(&bytes), 1);
        assert_eq!(missing(&alias_state), 1);
        nota_engine_destroy(handle);
    }
    use super::*;

    #[test]
    fn sf2_ffi_error_text_and_buffer_length_are_preserved() {
        let bytes = b"RIFF\x2c\x00\x00\x00sfbk";
        let mut output = [0; 64];
        let capacity = output.len() as i32;
        // SAFETY: The input and output arrays provide their full declared capacities.
        unsafe {
            let len = nota_sf2_inspect_bytes(bytes.as_ptr(), 12, ptr::null_mut(), 0);
            assert_eq!(len, 10);
            assert_eq!(
                nota_sf2_inspect_bytes(bytes.as_ptr(), 12, output.as_mut_ptr(), 5),
                len
            );
            assert_eq!(CStr::from_ptr(output.as_ptr()).to_bytes(), b"stat");
            assert_eq!(
                nota_sf2_inspect_bytes(bytes.as_ptr(), 12, output.as_mut_ptr(), capacity),
                len
            );
            assert_eq!(CStr::from_ptr(output.as_ptr()).to_bytes(), b"status 2\t\n");
            nota_sf2_import_preset(ptr::null(), -1, -1, -1, output.as_mut_ptr(), capacity);
            assert_eq!(
                CStr::from_ptr(output.as_ptr()).to_bytes(),
                b"error missing\tmissing file path\n"
            );
        }
    }
}
