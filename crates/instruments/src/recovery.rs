// SPDX-License-Identifier: AGPL-3.0-only
//! What a damaged saved state still says. Nota's `setState` reads the values that it can and
//! leaves the others at their defaults, so one damaged device never stops a song. The strict
//! readers of this crate refuse such bytes. These functions rewrite them into the valid state
//! that means the same. States from presets and other programs keep the strict readers.

use crate::{Parameter, aurora, mosaic, rhythm, sampler, twin};

/// The readable part of a damaged state, or `None` when `bytes` is intact.
/// An empty result means that nothing is readable: the device keeps its defaults.
pub fn recover_state(kind: i32, bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() || kind == sampler::REGISTRATION.kind {
        // Sampler already ignores a damaged program as a whole, as SamplerState.cpp 133-196 does.
        return None;
    }
    if kind == aurora::REGISTRATION.kind {
        aurora::recover_state(bytes)
    } else if kind == rhythm::REGISTRATION.kind {
        rhythm::recover_state(bytes)
    } else if kind == mosaic::REGISTRATION.kind {
        mosaic::recover_state(bytes)
    } else if kind == twin::REGISTRATION.kind {
        twin::recover_state(bytes)
    } else {
        let parameters = crate::float_state_registration(kind).ok()?.parameters;
        (!intact(bytes, parameters)).then(|| recover_parameters(bytes, parameters))
    }
}

/// Whether a song's device cannot use all of its saved state.
pub fn state_is_damaged(kind: i32, bytes: &[u8]) -> bool {
    if kind == sampler::REGISTRATION.kind {
        !bytes.is_empty() && crate::SamplerProgram::validate_state(bytes).is_err()
    } else {
        recover_state(kind, bytes).is_some()
    }
}

/// Replace damaged bytes read from a song. The flag tells whether they were damaged.
pub(crate) fn recovered(kind: i32, bytes: Vec<u8>) -> (Vec<u8>, bool) {
    match recover_state(kind, &bytes) {
        Some(readable) => (readable, true),
        None => {
            let damaged = kind == sampler::REGISTRATION.kind && state_is_damaged(kind, &bytes);
            (bytes, damaged)
        }
    }
}

pub(crate) fn intact(bytes: &[u8], parameters: &[Parameter]) -> bool {
    bytes.len().is_multiple_of(4)
        && bytes.len() / 4 <= parameters.len()
        && bytes
            .chunks_exact(4)
            .all(|value| f32::from_le_bytes(value.try_into().unwrap()).is_finite())
}

/// The floats that fit. A value that is not finite keeps its default (Synth.cpp 87-96).
pub(crate) fn recover_parameters(bytes: &[u8], parameters: &[Parameter]) -> Vec<u8> {
    bytes
        .chunks_exact(4)
        .zip(parameters)
        .flat_map(|(bytes, parameter)| {
            readable(f32::from_le_bytes(bytes.try_into().unwrap()), parameter).to_le_bytes()
        })
        .collect()
}

pub(crate) fn readable(value: f32, parameter: &Parameter) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        parameter.default
    }
}

/// A reader that stops at the first missing byte.
pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        self.0.split_off(..size)
    }

    pub fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn f32(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits)
    }
}

/// The rewritten bytes must pass the strict reader. Nothing damaged may reach a device.
pub(crate) fn checked(
    candidates: impl IntoIterator<Item = Vec<u8>>,
    is_valid: impl Fn(&[u8]) -> bool,
) -> Vec<u8> {
    candidates
        .into_iter()
        .find(|bytes| is_valid(bytes))
        .unwrap_or_default()
}
