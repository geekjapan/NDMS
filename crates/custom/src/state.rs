// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/devices/CustomDeviceCore.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{
    Error,
    format::{MAX_PARAMETERS, MAX_SAMPLES, Reader},
};

/// A Nota NCDS record stores normalized values by stable parameter ID and a source fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedState {
    source_fingerprint: [u8; 32],
    values: Vec<(u32, f32)>,
    sample_fingerprints: Option<[[u8; 32]; MAX_SAMPLES]>,
}

impl SavedState {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(bytes);
        if &reader.array::<4>()? != b"NCDS" || reader.u16()? != 1 {
            return Err(Error::Format("expected NCDS version 1"));
        }
        let source_fingerprint = reader.array()?;
        let count = usize::from(reader.u16()?);
        let values = reader.list(count, 8, MAX_PARAMETERS, |r| {
            Ok((r.u32()?, r.f32()?.clamp(0.0, 1.0)))
        })?;
        let sample_fingerprints = if reader.is_empty() {
            None
        } else {
            if &reader.array::<4>()? != b"SMPL" {
                return Err(Error::Format("unknown state extension"));
            }
            let mut slots = [[0; 32]; MAX_SAMPLES];
            for slot in &mut slots {
                *slot = reader.array()?;
            }
            Some(slots)
        };
        reader.done()?;
        for (i, (id, _)) in values.iter().enumerate() {
            if values[..i].iter().any(|(candidate, _)| candidate == id) {
                return Err(Error::Format("duplicate saved parameter ID"));
            }
        }
        Ok(Self {
            source_fingerprint,
            values,
            sample_fingerprints,
        })
    }

    pub(crate) fn new(
        source_fingerprint: [u8; 32],
        values: Vec<(u32, f32)>,
        sample_fingerprints: Option<[[u8; 32]; MAX_SAMPLES]>,
    ) -> Self {
        Self {
            source_fingerprint,
            values,
            sample_fingerprints,
        }
    }

    pub fn from_parts(
        source_fingerprint: [u8; 32],
        values: Vec<(u32, f32)>,
        sample_fingerprints: Option<[[u8; 32]; MAX_SAMPLES]>,
    ) -> Result<Self, Error> {
        if values.len() > MAX_PARAMETERS {
            return Err(Error::Limit("saved parameter count"));
        }
        if values.iter().enumerate().any(|(i, (id, value))| {
            !value.is_finite() || values[..i].iter().any(|(old, _)| old == id)
        }) {
            return Err(Error::Format("invalid saved parameter values"));
        }
        let values = values
            .into_iter()
            .map(|(id, value)| (id, value.clamp(0.0, 1.0)))
            .collect();
        Ok(Self::new(source_fingerprint, values, sample_fingerprints))
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(40 + 8 * self.values.len());
        bytes.extend_from_slice(b"NCDS");
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&self.source_fingerprint);
        bytes.extend_from_slice(&(self.values.len() as u16).to_le_bytes());
        for (id, value) in &self.values {
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        if let Some(slots) = self.sample_fingerprints {
            bytes.extend_from_slice(b"SMPL");
            for slot in slots {
                bytes.extend_from_slice(&slot);
            }
        }
        bytes
    }

    pub fn source_fingerprint(&self) -> &[u8; 32] {
        &self.source_fingerprint
    }

    pub fn sample_fingerprints(&self) -> Option<&[[u8; 32]; MAX_SAMPLES]> {
        self.sample_fingerprints.as_ref()
    }

    pub fn values(&self) -> &[(u32, f32)] {
        &self.values
    }
}
