// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use crate::{AnalysisError, AssetStatus, Job, OnnxRuntime, OnnxSession, Pin, assets};

pub const DECODER_NAMES: [&str; 2] = ["LILT_Vibrato_v1.onnx", "LILT_Expression_v2.onnx"];
pub const MAX_DECODER_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderPair([(u64, String); 2]);

impl DecoderPair {
    pub fn from_provider(specs: [(&str, &str); 2]) -> Option<Self> {
        let parse = |index: usize| {
            let (bytes, hash) = specs[index];
            let pin = decoder_pin(DECODER_NAMES[index], Some(bytes), Some(hash))?;
            Some((pin.bytes, pin.sha256.to_ascii_lowercase()))
        };
        let pair = Self([parse(0)?, parse(1)?]);
        if pair.0[0].1 == pair.0[1].1 || Self::configured().is_some_and(|fixed| fixed != pair) {
            return None;
        }
        Some(pair)
    }

    pub fn configured() -> Option<Self> {
        Some(Self(
            decoder_pins()?.map(|pin| (pin.bytes, pin.sha256.to_ascii_lowercase())),
        ))
    }

    pub fn pins(&self) -> [Pin<'_>; 2] {
        std::array::from_fn(|i| Pin {
            name: DECODER_NAMES[i],
            bytes: self.0[i].0,
            sha256: &self.0[i].1,
        })
    }

    pub fn open(
        &self,
        runtime: &Path,
        paths: [&Path; 2],
        job: &mut Job<'_>,
    ) -> Result<[OnnxSession; 2], AnalysisError> {
        let [vibrato, expression] = decoder_bytes(paths, self.pins(), job)?;
        let runtime = OnnxRuntime::load_pinned(runtime, job)?;
        Ok([
            runtime.open_bytes(&vibrato, 1, job.cancellation)?,
            runtime.open_bytes(&expression, 1, job.cancellation)?,
        ])
    }
}

pub fn decoder_pins() -> Option<[Pin<'static>; 2]> {
    Some([
        decoder_pin(
            DECODER_NAMES[0],
            option_env!("NDMS_LILT_VIBRATO_BYTES"),
            option_env!("NDMS_LILT_VIBRATO_SHA256"),
        )?,
        decoder_pin(
            DECODER_NAMES[1],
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
    ((1..=MAX_DECODER_BYTES).contains(&bytes)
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
    DecoderPair::configured()
        .ok_or(AnalysisError::Asset(AssetStatus::InvalidPin))?
        .open(runtime, paths, job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Cancellation;

    #[test]
    fn provider_pins_bind_both_decoders_before_trying_the_runtime() {
        let vibrato = (
            "3",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        );
        let expression = (
            "5",
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        );
        assert!(DecoderPair::from_provider([vibrato, vibrato]).is_none());
        assert!(DecoderPair::from_provider([vibrato, ("5", "")]).is_none());
        let pair = DecoderPair::from_provider([vibrato, expression]);
        if let Some(fixed) = DecoderPair::configured() {
            assert!(pair.as_ref().is_none_or(|pair| *pair == fixed));
            return;
        }
        let pair = pair.unwrap();
        let root = tempfile::tempdir().unwrap();
        let [v, e] = DECODER_NAMES.map(|name| root.path().join(name));
        std::fs::write(&v, b"abc").unwrap();
        std::fs::write(&e, b"wrong").unwrap();
        let mut job = Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        };
        let result = pair.open(root.path(), [&v, &e], &mut job);
        assert!(matches!(
            result,
            Err(AnalysisError::Asset(AssetStatus::DigestMismatch))
        ));
        std::fs::write(&e, b"hello").unwrap();
        let result = pair.open(root.path(), [&v, &e], &mut job);
        assert!(matches!(
            result,
            Err(AnalysisError::Asset(AssetStatus::NotAFile) | AnalysisError::Runtime)
        ));
    }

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
        let renamed = root.path().join("unrelated.onnx");
        std::fs::copy(&vibrato, &renamed).unwrap();
        assert!(decoder_bytes([&renamed, &expression], pins, &mut job).is_err());
        #[cfg(unix)]
        {
            std::fs::remove_file(&vibrato).unwrap();
            std::os::unix::fs::symlink(&renamed, &vibrato).unwrap();
            assert!(matches!(
                decoder_bytes(paths, pins, &mut job),
                Err(AnalysisError::Asset(AssetStatus::NotAFile))
            ));
            std::fs::remove_file(&vibrato).unwrap();
        }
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
            Some("67108865"),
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
