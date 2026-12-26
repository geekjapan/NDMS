// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs::File, io::Read};

use ndms_project::ProjectDocument;

mod audio;
pub mod grouping;
mod hosted;
mod instrument;
pub mod links;
mod midi;
mod observation;
mod state;

pub use audio::{AudioRack, continue_builtin_effect};
pub use hosted::{
    HostedEffect, HostedEffectAddress, HostedEffects, HostedInstrument, HostedInstrumentAddress,
    HostedInstruments, HostedTelemetry, RackHosts,
};
pub use instrument::InstrumentRack;
pub use midi::MidiRack;
pub use observation::RackReadback;

pub use state::{
    Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState,
    sampler_parameter_start,
};

const MAX_BLOB_BYTES: usize = 128 * 1024 * 1024;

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
    let Some(reference) = reference.filter(|path| !path.is_empty()) else {
        return Ok(RackState::empty(kind));
    };
    if !reference.replace('\\', "/").starts_with("plugin-states/") {
        return Err(RackError::Invalid("expected a plugin-states bundle path"));
    }
    let mut bytes = Vec::new();
    File::open(doc.resolve_bundle_file(reference)?)?
        .take(MAX_BLOB_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    RackState::decode(kind, &bytes)
}
