// SPDX-License-Identifier: AGPL-3.0-only
// Streaming encoder ABI adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::{CStr, c_char};
use std::path::Path;
use std::ptr::null_mut;

use ndms_export::{ExportError, StreamingEncoder};

use crate::{NotaResult, guarded};

pub struct NotaEncoder(Option<StreamingEncoder>);

/// # Safety
/// A non-null path must be a readable, NUL-terminated UTF-8 string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_encoder_open_flac(
    path: *const c_char,
    sample_rate: i32,
    bits_per_sample: i32,
    dither: i32,
) -> *mut NotaEncoder {
    let (Ok(rate), Ok(bits)) = (u32::try_from(sample_rate), u16::try_from(bits_per_sample)) else {
        return null_mut();
    };
    unsafe {
        open_encoder(path, |path| {
            StreamingEncoder::open_flac(path, rate, bits, dither != 0)
        })
    }
}

/// # Safety
/// A non-null path must be a readable, NUL-terminated UTF-8 string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_encoder_open_mp3(
    path: *const c_char,
    sample_rate: i32,
    bitrate_kbps: i32,
) -> *mut NotaEncoder {
    let (Ok(rate), Ok(bitrate)) = (u32::try_from(sample_rate), u16::try_from(bitrate_kbps)) else {
        return null_mut();
    };
    unsafe { open_encoder(path, |path| StreamingEncoder::open_mp3(path, rate, bitrate)) }
}

unsafe fn open_encoder(
    path: *const c_char,
    open: impl FnOnce(&Path) -> Result<StreamingEncoder, ExportError>,
) -> *mut NotaEncoder {
    guarded(null_mut(), || {
        if path.is_null() {
            return null_mut();
        }
        let Ok(path) = (unsafe { CStr::from_ptr(path) }).to_str() else {
            return null_mut();
        };
        if path.is_empty() {
            return null_mut();
        }
        match open(Path::new(path)) {
            Ok(encoder) => Box::into_raw(Box::new(NotaEncoder(Some(encoder)))),
            Err(_) => null_mut(),
        }
    })
}

/// # Safety
/// A non-null encoder must be live and exclusively borrowed for the call.
/// When frames is positive, samples must point to that many readable stereo
/// frames with no overlapping access to the encoder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_encoder_write(
    encoder: *mut NotaEncoder,
    samples: *const f32,
    frames: i32,
) -> NotaResult {
    let Ok(count) = usize::try_from(frames) else {
        return NotaResult::InvalidArg;
    };
    if encoder.is_null()
        || samples.is_null()
        || count > (isize::MAX as usize / size_of::<[f32; 2]>())
        || (count > 0 && !samples.is_aligned())
    {
        return NotaResult::InvalidArg;
    }
    let handle = unsafe { &mut *encoder };
    let Some(output) = handle.0.as_mut() else {
        return NotaResult::Unknown;
    };
    let frames = if count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(samples.cast::<[f32; 2]>(), count) }
    };
    match guarded(None, || Some(output.write(frames))) {
        Some(Ok(())) => NotaResult::Ok,
        Some(Err(_)) => NotaResult::Unknown,
        None => {
            handle.0 = None;
            NotaResult::Unknown
        }
    }
}

/// # Safety
/// A non-null encoder must be live and owned by the caller. The call consumes it
/// whether encoding succeeds or fails.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_encoder_close(encoder: *mut NotaEncoder) -> NotaResult {
    if encoder.is_null() {
        return NotaResult::InvalidArg;
    }
    guarded(NotaResult::Unknown, || {
        let NotaEncoder(output) = *unsafe { Box::from_raw(encoder) };
        if output.is_some_and(|output| output.finish().is_ok()) {
            NotaResult::Ok
        } else {
            NotaResult::Unknown
        }
    })
}

/// # Safety
/// A non-null encoder must be live and owned by the caller. The call consumes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_encoder_discard(encoder: *mut NotaEncoder) {
    if !encoder.is_null() {
        guarded((), || drop(unsafe { Box::from_raw(encoder) }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::ptr::null;

    use ndms_import::decode_with_metadata;

    fn c_path(path: &Path) -> CString {
        CString::new(path.to_str().unwrap()).unwrap()
    }

    #[test]
    fn streaming_abi_finalizes_real_flac_and_gapless_mp3() {
        let root = tempfile::tempdir().unwrap();
        let mut signal = [[0.0_f32; 2]; 6201];
        signal[1] = [0.5 / 8_388_607.0, -0.5 / 8_388_607.0];
        signal[2048] = [0.35, -0.25];
        signal[2049] = [0.35, -0.25];
        signal[6200] = [0.175, -0.125];
        for extension in ["flac", "mp3"] {
            let path = root.path().join(format!("基準.{extension}"));
            let path_c = c_path(&path);
            unsafe {
                let encoder = if extension == "flac" {
                    nota_encoder_open_flac(path_c.as_ptr(), 48_000, 24, 1)
                } else {
                    nota_encoder_open_mp3(path_c.as_ptr(), 48_000, 320)
                };
                assert!(!encoder.is_null());
                assert!(matches!(
                    nota_encoder_write(encoder, null(), 1),
                    NotaResult::InvalidArg
                ));
                assert!(matches!(
                    nota_encoder_write(encoder, signal.as_flattened().as_ptr(), 0),
                    NotaResult::Ok
                ));
                for chunk in signal.chunks(1297) {
                    assert!(matches!(
                        nota_encoder_write(
                            encoder,
                            chunk.as_flattened().as_ptr(),
                            chunk.len() as i32
                        ),
                        NotaResult::Ok
                    ));
                }
                assert!(matches!(nota_encoder_close(encoder), NotaResult::Ok));
            }
            let decoded = decode_with_metadata(&path).unwrap();
            assert_eq!(decoded.metadata.channels, 2);
            assert_eq!(decoded.metadata.sample_rate, 48_000);
            assert_eq!(decoded.audio.frames.len(), signal.len());
            if extension == "flac" {
                for (actual, input) in decoded
                    .audio
                    .frames
                    .as_flattened()
                    .iter()
                    .zip(signal.as_flattened())
                {
                    assert_eq!(*actual, (input * 8_388_607.0).round() / 8_388_608.0);
                }
            } else {
                assert!(decoded.metadata.delay_frames.is_some_and(|delay| delay > 0));
                assert!(
                    decoded
                        .metadata
                        .padding_frames
                        .is_some_and(|padding| padding > 0)
                );
                for (actual, input) in decoded.audio.frames[2048].into_iter().zip(signal[2048]) {
                    assert!((actual - input).abs() < 0.08);
                }
            }
        }
    }

    #[test]
    fn streaming_flac_matches_nota_dither_across_writes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("dither.flac");
        let path_c = c_path(&path);
        let silence = [0.0; 40];
        unsafe {
            let encoder = nota_encoder_open_flac(path_c.as_ptr(), 48_000, 16, 1);
            assert!(!encoder.is_null());
            assert_eq!(nota_encoder_write(encoder, silence.as_ptr(), 7) as i32, 0);
            assert_eq!(
                nota_encoder_write(encoder, silence[14..].as_ptr(), 13) as i32,
                0
            );
            assert_eq!(nota_encoder_close(encoder) as i32, 0);
        }
        let expected = [
            0, 0, 0, 0, 0, 0, 1, 0, 0, -1, 1, 0, 0, 0, 1, -1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, -1, 0, 0, 1, 0,
        ];
        let decoded = decode_with_metadata(&path).unwrap();
        assert_eq!(
            decoded.audio.frames.as_flattened(),
            &expected.map(|code| code as f32 / 32768.0)
        );
    }

    #[test]
    fn streaming_abi_checks_arguments_latches_failure_and_leaves_discard_for_caller() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("partial.flac");
        std::fs::write(&path, b"existing").unwrap();
        let path_c = c_path(&path);
        unsafe {
            assert!(nota_encoder_open_flac(path_c.as_ptr(), 0, 16, 0).is_null());
            assert!(nota_encoder_open_flac(path_c.as_ptr(), 48_000, 32, 0).is_null());
            assert!(nota_encoder_open_mp3(path_c.as_ptr(), 96_000, 320).is_null());
            assert!(nota_encoder_open_mp3(path_c.as_ptr(), 48_000, 17).is_null());
            assert!(matches!(
                nota_encoder_close(null_mut()),
                NotaResult::InvalidArg
            ));
            nota_encoder_discard(null_mut());
            assert_eq!(std::fs::read(&path).unwrap(), b"existing");

            let failed = nota_encoder_open_flac(path_c.as_ptr(), 48_000, 16, 0);
            assert!(!failed.is_null());
            assert!(matches!(
                nota_encoder_write(failed, [f32::NAN, 0.0].as_ptr(), 1),
                NotaResult::Unknown
            ));
            assert!(matches!(
                nota_encoder_write(failed, [0.0, 0.0].as_ptr(), 0),
                NotaResult::Unknown
            ));
            assert!(matches!(nota_encoder_close(failed), NotaResult::Unknown));
            assert_eq!(&std::fs::read(&path).unwrap()[..4], b"fLaC");

            let partial = nota_encoder_open_flac(path_c.as_ptr(), 48_000, 16, 0);
            assert!(!partial.is_null());
            assert!(matches!(
                nota_encoder_write(partial, [0.25, -0.125].as_ptr(), 1),
                NotaResult::Ok
            ));
            nota_encoder_discard(partial);
            assert_eq!(&std::fs::read(&path).unwrap()[..4], b"fLaC");
            assert!(decode_with_metadata(&path).is_err());
        }
    }
}
