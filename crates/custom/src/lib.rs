// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#![forbid(unsafe_code)]

pub mod compiler;
mod format;
mod instance;
pub mod intrinsics;
mod midi;
pub mod sample_wav;
mod state;
mod verify;
mod vm;

use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use thiserror::Error;

pub use format::{Curve, Kind, MAX_PARAMETERS, Parameter, SourceLocation};
pub use instance::{Instance, MAX_MIDI_NOTES_PER_BLOCK, ProcessContext};
pub use midi::PassedNotes;
pub use state::SavedState;

pub type Frame = [f32; 2];

/// Nota stores instrument lanes by exact name, or by slot when the name was unavailable.
pub fn instrument_parameter_slot(parameters: &[Parameter], id: &str) -> Option<usize> {
    let parameter = parameters.iter().find(|p| p.name == id).or_else(|| {
        let slot = id.strip_prefix("slot")?.parse::<u8>().ok()?;
        parameters.iter().find(|p| p.slot == slot)
    })?;
    Some(usize::from(parameter.slot))
}

/// Maximum duration of a host-verified instrument sample (Nota CustomInstrument.cpp:104).
pub const MAX_SAMPLE_SECONDS: usize = 660;
/// A loaded audio file keeps its first ten minutes (Nota CustomDeviceService MaxSampleSeconds).
pub const LOADED_SAMPLE_SECONDS: usize = 600;
/// Decoded mono PCM of the longest sample at 384 kHz. Each slot has this limit for itself.
pub const MAX_SAMPLE_PCM_BYTES: usize = MAX_SAMPLE_SECONDS * 384_000 * size_of::<f32>();

/// The digest of all program bytes, independent of the source fingerprint carried in META.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProgramDigest([u8; 32]);

impl ProgramDigest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for ProgramDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// An in-process capability issued by the host after the user reviews this exact program.
/// Published instances observe revocation on their next call.
#[derive(Clone)]
pub struct Approval {
    digest: ProgramDigest,
    state: Arc<AtomicU8>,
}

impl Approval {
    const ACTIVE: u8 = 0;
    const OUTGOING: u8 = 1;
    const RETIRING: u8 = 2;
    const REVOKED: u8 = 3;

    pub fn for_reviewed_digest(digest: ProgramDigest) -> Self {
        Self {
            digest,
            state: Arc::new(AtomicU8::new(Self::ACTIVE)),
        }
    }

    pub fn revoke(&self) {
        self.state.store(Self::REVOKED, Ordering::Release);
    }

    /// After the replacement is attached, only its outgoing audio tail may finish.
    /// This never restores a revoked approval or authorizes another instance.
    pub fn retire_for_fade(&self) -> bool {
        self.state.fetch_max(Self::RETIRING, Ordering::AcqRel) < Self::RETIRING
    }

    fn active(&self) -> bool {
        self.state.load(Ordering::Acquire) < Self::RETIRING
    }

    fn may_process(&self, outgoing: bool) -> bool {
        let state = self.state.load(Ordering::Acquire);
        state < Self::RETIRING || (state == Self::RETIRING && outgoing)
    }

    fn release_tail(&self) {
        // A staged graph can be discarded before its host commits the replacement.
        let _ = self.state.compare_exchange(
            Self::OUTGOING,
            Self::ACTIVE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    fn claim_tail(&self) -> bool {
        self.state
            .compare_exchange(
                Self::ACTIVE,
                Self::OUTGOING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error("custom DSP program requires approval for its exact byte digest")]
    Unapproved,
    #[error("invalid custom DSP data: {0}")]
    Format(&'static str),
    #[error("custom DSP resource limit exceeded: {0}")]
    Limit(&'static str),
    #[error("custom DSP instruction {instruction}: {reason}")]
    Instruction {
        instruction: usize,
        reason: &'static str,
    },
    #[error("custom DSP intrinsic {0} is unsupported")]
    Intrinsic(u16),
    #[error("custom DSP saved state belongs to a different source")]
    DifferentSource,
    #[error("custom DSP instance kind does not match this operation")]
    WrongKind,
    #[error("custom DSP runtime fault: {0}")]
    Fault(&'static str),
}

/// A validated immutable program. Control-side preparation supplies all mutable VM storage.
#[derive(Clone)]
pub struct Program {
    image: Arc<format::Image>,
    approval: Approval,
}

impl Program {
    pub fn load(bytes: &[u8], approval: Option<Approval>) -> Result<Self, Error> {
        if bytes.len() > format::MAX_PROGRAM_BYTES {
            return Err(Error::Limit("program bytes"));
        }
        let approval = approval
            .filter(|approval| approval.active())
            .ok_or(Error::Unapproved)?;
        if ProgramDigest::of(bytes) != approval.digest {
            return Err(Error::Unapproved);
        }
        let image = checked_image(bytes)?;
        Ok(Self {
            image: Arc::new(image),
            approval,
        })
    }

    pub fn kind(&self) -> Kind {
        self.image.kind
    }

    pub fn digest(&self) -> ProgramDigest {
        self.approval.digest
    }

    pub fn source_fingerprint(&self) -> &[u8; 32] {
        &self.image.fingerprint
    }

    pub fn compiler_version(&self) -> u32 {
        self.image.compiler_version
    }

    pub fn latency_frames(&self) -> u32 {
        self.image.latency
    }

    pub fn parameters(&self) -> &[Parameter] {
        &self.image.params
    }

    pub fn source_location(&self, instruction: usize) -> Option<SourceLocation> {
        self.image
            .lines
            .iter()
            .rev()
            .find(|line| line.instruction as usize <= instruction)
            .copied()
    }

    pub fn prepare(
        &self,
        sample_rate: impl Into<f64>,
        max_block: usize,
    ) -> Result<Instance, Error> {
        if !self.approval.active() {
            return Err(Error::Unapproved);
        }
        Instance::new(self.clone(), sample_rate.into(), max_block)
    }
}

/// Checks the wire format and bytecode without authorizing an instance.
pub fn validate_bytes(bytes: &[u8]) -> Result<(), Error> {
    checked_image(bytes).map(drop)
}

fn checked_image(bytes: &[u8]) -> Result<format::Image, Error> {
    if bytes.len() > format::MAX_PROGRAM_BYTES {
        return Err(Error::Limit("program bytes"));
    }
    let mut image = format::parse(bytes)?;
    verify::verify(&mut image)?;
    Ok(image)
}

/// Control-side metadata for an independently validated program. It is not an execution grant.
pub struct ProgramDescription {
    pub kind: Kind,
    pub voices: usize,
    pub digest: ProgramDigest,
    pub source_fingerprint: [u8; 32],
    pub parameters: Vec<Parameter>,
}

/// Validates bytes and exposes metadata without granting permission to execute them.
pub fn inspect_bytes(bytes: &[u8]) -> Result<ProgramDescription, Error> {
    let image = checked_image(bytes)?;
    Ok(ProgramDescription {
        kind: image.kind,
        voices: image.voices,
        digest: ProgramDigest::of(bytes),
        source_fingerprint: image.fingerprint,
        parameters: image.params,
    })
}
