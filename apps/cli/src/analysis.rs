// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use ndms_analysis::{self as analysis, AssetStatus, Cancellation, Job, Model, OnnxRuntime};
use serde_json::{Value, json};

#[derive(Args)]
pub struct Options {
    /// Folder containing the local ONNX Runtime library and selected models
    #[arg(long)]
    models: PathBuf,
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Check file sizes and hashes without loading any code
    Status,
    /// Write detected notes to a new editable .nota instrument track
    Transcribe {
        input: PathBuf,
        destination: PathBuf,
    },
    /// Write four synchronized audio tracks to a new .nota project
    Separate {
        input: PathBuf,
        destination: PathBuf,
    },
}

impl Options {
    pub fn run(self) -> Result<Value> {
        let cancel = Cancellation::default();
        let mut job = Job {
            cancellation: &cancel,
            progress: &mut |_| {},
        };
        let runtime = analysis::runtime_pin().context("no verified runtime for this platform")?;
        let (model, input, destination) = match self.operation {
            Operation::Status => {
                let mut assets = Vec::new();
                for pin in [
                    runtime.library,
                    Model::BasicPitch.pin(),
                    Model::HtDemucs.pin(),
                ] {
                    let status =
                        analysis::availability(Some(&self.models.join(pin.name)), pin, &mut job)?;
                    assets.push(json!({
                        "name": pin.name, "bytes": pin.bytes,
                        "verified": status == AssetStatus::Verified, "status": status.to_string(),
                    }));
                }
                return Ok(json!({"runtime_version": runtime.version, "assets": assets}));
            }
            Operation::Transcribe { input, destination } => (Model::BasicPitch, input, destination),
            Operation::Separate { input, destination } => (Model::HtDemucs, input, destination),
        };
        ensure!(!destination.try_exists()?, "the destination already exists");
        let backend = OnnxRuntime::load_pinned(&self.models.join(runtime.library.name), &mut job)?;
        let mut session =
            backend.open_pinned(model, &self.models.join(model.pin().name), 0, &mut job)?;
        let audio = ndms_import::decode_preview(&input, usize::MAX, || false)?.audio;
        let document = match model {
            Model::BasicPitch => {
                let notes = analysis::transcribe(&audio, &mut session, &mut job)?;
                ensure!(!notes.is_empty(), "no notes detected, no project created");
                analysis::save_transcription(&notes, &destination, &cancel)?
            }
            Model::HtDemucs => {
                let stems = analysis::separate(&audio, &mut session, &mut job)?;
                analysis::save_stems(&stems, &destination, &cancel)?
            }
        };
        Ok(super::inspect(&document, false))
    }
}
