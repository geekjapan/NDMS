// SPDX-License-Identifier: AGPL-3.0-only

use std::{borrow::Cow, fs::File, io::Read};

use ndms_project::ProjectDocument;

mod audio;
mod continuity;
mod grain;
pub mod grouping;
mod hosted;
mod instrument;
mod lanes;
pub mod links;
mod loading_midi;
mod midi;
mod observation;
mod preview;
mod state;

pub use audio::{
    AudioRack, CallClock, MACRO_IDS, SkippedMacro, continue_builtin_effect, control_name,
};
pub use continuity::{RackMap, RackSite, match_rows};
pub use grain::grain_row;
pub use hosted::{
    CustomEffect, HostedEffect, HostedEffectAddress, HostedEffects, HostedInstrument,
    HostedInstrumentAddress, HostedInstruments, HostedTelemetry, RackHosts,
};
pub use instrument::{InstrumentRack, NoteTimelines};
pub use loading_midi::{LoadingMidi, MAX_LOADING_REPLAY_EVENTS};
pub use midi::MidiRack;
pub use observation::{BlockPeak, ChainDevice, RackReadback};
pub use preview::RackControl;

pub use state::{
    Chain, Child, DamagedDevice, DamagedKind, EmbeddedSample, MacroMapping, Payload, RackKind,
    RackState, sampler_parameter_start,
};

/// Everything in a rack except its Strata loops.
const MAX_BLOB_BYTES: usize = ndms_project::MAX_STATE_BYTES;
const MAX_RACK_BYTES: usize = ndms_project::MAX_RACK_STATE_BYTES;

fn valid_processing_rate(rate: f64) -> bool {
    (0.5..=f64::from(u32::MAX)).contains(&rate)
}

#[derive(Debug, thiserror::Error)]
pub enum RackError {
    #[error("invalid rack: {0}")]
    Invalid(&'static str),
    #[error("unsupported rack: {0}")]
    Unsupported(&'static str),
    #[error("rack asset: {0}")]
    Asset(#[from] ndms_project::ProjectError),
    #[error("rack state file: {0}")]
    Io(#[from] std::io::Error),
    #[error("rack instrument: {0}")]
    Instrument(#[from] ndms_instruments::InstrumentError),
    #[error("rack audio effect: {0}")]
    Effect(#[from] ndms_effects::EffectError),
    #[error("rack MIDI effect: {0}")]
    Midi(#[from] ndms_midi_effects::MidiEffectError),
}

pub fn read_state(
    doc: &ProjectDocument,
    kind: RackKind,
    reference: Option<&str>,
) -> Result<RackState, RackError> {
    RackReadBudget::default().read(doc, kind, reference)
}

/// Charge rack state inputs against the same byte limit as one rack, even for invalid states.
pub struct RackReadBudget(usize);

impl Default for RackReadBudget {
    fn default() -> Self {
        Self(MAX_RACK_BYTES)
    }
}

impl RackReadBudget {
    pub fn with_limit(bytes: usize) -> Self {
        Self(bytes.min(MAX_RACK_BYTES))
    }

    fn charge(&mut self, size: u64) -> Result<(), RackError> {
        if size > self.0 as u64 {
            return Err(RackError::Invalid("rack read budget exceeded"));
        }
        self.0 -= size as usize;
        Ok(())
    }

    fn read_payload<'a>(
        &mut self,
        doc: &'a ProjectDocument,
        reference: &str,
    ) -> Result<Cow<'a, [u8]>, RackError> {
        if let Some(bytes) = doc.staged_plugin_bytes(reference) {
            self.charge(bytes.len() as u64)?;
            return Ok(Cow::Borrowed(bytes));
        }
        let file = File::open(doc.resolve_bundle_file(reference)?)?;
        let size = file.metadata()?.len();
        self.charge(size)?;
        let mut bytes = Vec::new();
        file.take(size + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != size {
            return Err(RackError::Invalid("rack state changed during read"));
        }
        Ok(Cow::Owned(bytes))
    }

    pub fn read(
        &mut self,
        doc: &ProjectDocument,
        kind: RackKind,
        reference: Option<&str>,
    ) -> Result<RackState, RackError> {
        let Some(reference) = reference.filter(|path| !path.is_empty()) else {
            return Ok(RackState::empty(kind));
        };
        if !reference.replace('\\', "/").starts_with("plugin-states/") {
            return Err(RackError::Invalid("expected a plugin-states bundle path"));
        }
        RackState::decode_saved(kind, &self.read_payload(doc, reference)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_decodes_spend_the_same_read_budget_as_valid_racks() {
        let kind = RackKind::Audio;
        let bytes = RackState::empty(kind).encode().unwrap();
        let (doc, good) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
        let (doc, bad) = doc.with_plugin_state(b"bad").unwrap();
        let mut budget = RackReadBudget(bytes.len() + 3);
        assert!(budget.read(&doc, kind, Some(&bad)).is_err());
        budget.read(&doc, kind, Some(&good)).unwrap();
        assert_eq!(budget.0, 0);
        assert!(matches!(
            budget.read(&doc, kind, Some(&good)),
            Err(RackError::Invalid("rack read budget exceeded"))
        ));
        budget.read(&doc, kind, None).unwrap();
        read_state(&doc, kind, Some(&good)).unwrap();
    }
}
