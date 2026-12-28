// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use crate::{AnalysisError, AssetStatus, Job, OnnxRuntime, OnnxSession, Pin, assets};

pub fn decoder_pins() -> Option<[Pin<'static>; 2]> {
    Some([
        decoder_pin(
            "LILT_Vibrato_v1.onnx",
            option_env!("NDMS_LILT_VIBRATO_BYTES"),
            option_env!("NDMS_LILT_VIBRATO_SHA256"),
        )?,
        decoder_pin(
            "LILT_Expression_v2.onnx",
            option_env!("NDMS_LILT_EXPRESSION_BYTES"),
            option_env!("NDMS_LILT_EXPRESSION_SHA256"),
        )?,
    ])
}

fn decoder_pin<'a>(name: &'a str, bytes: Option<&str>, sha256: Option<&'a str>) -> Option<Pin<'a>> {
    let bytes = bytes?;
    if !bytes.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let bytes: u64 = bytes.parse().ok()?;
    let sha256 = sha256?;
    (bytes > 0
        && usize::try_from(bytes).is_ok()
        && sha256.len() == 64
        && sha256.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then_some(Pin {
        name,
        bytes,
        sha256,
    })
}

fn decoder_bytes(
    paths: [&Path; 2],
    pins: [Pin<'_>; 2],
    job: &mut Job<'_>,
) -> Result<[Vec<u8>; 2], AnalysisError> {
    Ok([
        assets::checked_bytes(paths[0], pins[0], true, job)?,
        assets::checked_bytes(paths[1], pins[1], true, job)?,
    ])
}

pub fn open_decoders(
    runtime: &Path,
    paths: [&Path; 2],
    job: &mut Job<'_>,
) -> Result<[OnnxSession; 2], AnalysisError> {
    let pins = decoder_pins().ok_or(AnalysisError::Asset(AssetStatus::InvalidPin))?;
    let [vibrato, expression] = decoder_bytes(paths, pins, job)?;
    let runtime = OnnxRuntime::load_pinned(runtime, job)?;
    Ok([
        runtime.open_bytes(&vibrato, 1, job.cancellation)?,
        runtime.open_bytes(&expression, 1, job.cancellation)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cancellation;

    #[test]
    fn lilt_local_decoder_pair_verifies_both_exact_byte_sequences() {
        let root = tempfile::tempdir().unwrap();
        let vibrato = root.path().join("LILT_Vibrato_v1.onnx");
        let expression = root.path().join("LILT_Expression_v2.onnx");
        let pins = [
            decoder_pin(
                "LILT_Vibrato_v1.onnx",
                Some("3"),
                Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
            )
            .unwrap(),
            decoder_pin(
                "LILT_Expression_v2.onnx",
                Some("5"),
                Some("2CF24DBA5FB0A30E26E83B2AC5B9E29E1B161E5C1FA7425E73043362938B9824"),
            )
            .unwrap(),
        ];
        let cancellation = Cancellation::default();
        let mut job = Job {
            cancellation: &cancellation,
            progress: &mut |_| {},
        };
        let paths = [vibrato.as_path(), expression.as_path()];
        std::fs::write(&vibrato, b"abc").unwrap();
        assert!(matches!(
            decoder_bytes(paths, pins, &mut job),
            Err(AnalysisError::Asset(AssetStatus::Missing))
        ));
        std::fs::write(&expression, b"other").unwrap();
        assert!(matches!(
            decoder_bytes(paths, pins, &mut job),
            Err(AnalysisError::Asset(AssetStatus::DigestMismatch))
        ));
        std::fs::write(&expression, b"hello").unwrap();
        assert_eq!(
            decoder_bytes(paths, pins, &mut job).unwrap(),
            [b"abc".to_vec(), b"hello".to_vec()]
        );
        std::fs::write(&vibrato, b"ab").unwrap();
        assert!(matches!(
            decoder_bytes(paths, pins, &mut job),
            Err(AnalysisError::Asset(AssetStatus::LengthMismatch {
                expected: 3,
                actual: 2
            }))
        ));
        cancellation.cancel();
        assert!(matches!(
            decoder_bytes(paths, pins, &mut job),
            Err(AnalysisError::Cancelled)
        ));
        for bytes in [
            None,
            Some(""),
            Some("0"),
            Some("+3"),
            Some(" 3"),
            Some("18446744073709551616"),
        ] {
            assert!(decoder_pin(pins[0].name, bytes, Some(pins[0].sha256)).is_none());
        }
        for sha256 in [
            None,
            Some("abc"),
            Some("gggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg"),
        ] {
            assert!(decoder_pin(pins[0].name, Some("3"), sha256).is_none());
        }
    }
}
