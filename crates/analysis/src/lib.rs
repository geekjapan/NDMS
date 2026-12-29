// SPDX-License-Identifier: AGPL-3.0-only

//! Offline note detection, model pipelines and sample similarity. Owned output is returned only after success.
//! The optional ONNX adapter loads explicitly configured local assets.

mod assets;
mod dsp;
pub mod lilt;
mod notes;
#[cfg(feature = "onnx")]
mod onnx;
mod onsets;
mod output;
mod pitch;
mod similarity;
mod stems;
#[cfg(feature = "onnx")]
pub mod text;

use std::sync::atomic::{AtomicBool, Ordering};

pub use assets::{AssetStatus, Model, Pin, RuntimePin, availability, runtime_pin};
#[cfg(feature = "onnx")]
pub use assets::{E5_MODEL, E5_TOKENIZER, RUNTIME_NOTICES, verified_asset};
pub use notes::{detect_harmony, detect_melody};
#[cfg(feature = "onnx")]
pub use onnx::{OnnxRuntime, OnnxSession};
pub use onsets::detect_onsets;
pub use output::{
    OutputError, fit_stem, save_stems, save_streamed_stems, save_transcription, separate_wav,
};
pub use pitch::{Note, PitchControls, transcribe, transcribe_wav, transcribe_with};
pub use similarity::{Candidate, Match, SampleKind, Timbre, rank_similar, timbre};
pub use stems::{Stem, Stems, separate};

pub const ONNX_ENABLED: bool = cfg!(feature = "onnx");

#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    #[error("analysis was cancelled")]
    Cancelled,
    #[error("invalid audio: {0}")]
    Audio(&'static str),
    #[error("analysis exceeds memory limits")]
    TooLarge,
    #[error("model tensor contract: {0}")]
    Tensor(&'static str),
    #[error("invalid analysis controls: {0}")]
    Controls(&'static str),
    #[error("asset unavailable: {0}")]
    Asset(AssetStatus),
    #[error("ONNX Runtime cannot be initialized on this platform")]
    Runtime,
    #[error("ONNX Runtime is already owned by another configuration")]
    RuntimeConflict,
    #[error("ONNX backend failed during {0}")]
    Backend(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Download,
    Verify,
    PrepareAudio,
    Inference,
    Decode,
    Similarity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub stage: Stage,
    pub completed: u64,
    pub total: u64,
}

/// A one-shot token that can be shared with a controller or other worker.
#[derive(Default)]
pub struct Cancellation {
    cancelled: AtomicBool,
    #[cfg(feature = "onnx")]
    runs: onnx::ActiveRuns,
}

impl Cancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        #[cfg(feature = "onnx")]
        self.runs.terminate();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<(), AnalysisError> {
        if self.is_cancelled() {
            Err(AnalysisError::Cancelled)
        } else {
            Ok(())
        }
    }
}

pub struct Job<'a> {
    pub cancellation: &'a Cancellation,
    pub progress: &'a mut dyn FnMut(Progress),
}

impl Job<'_> {
    fn report(
        &mut self,
        stage: Stage,
        completed: usize,
        total: usize,
    ) -> Result<(), AnalysisError> {
        self.cancellation.check()?;
        (self.progress)(Progress {
            stage,
            completed: completed as u64,
            total: total as u64,
        });
        self.cancellation.check()
    }
}

pub struct Input<'a> {
    pub name: &'a str,
    pub shape: &'a [usize],
    pub data: &'a [f32],
}

pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

impl Tensor {
    fn validate(&self, shape: &[usize]) -> Result<&[f32], AnalysisError> {
        if self.shape != shape || element_count(shape) != Some(self.data.len()) {
            return Err(AnalysisError::Tensor("unexpected output dimensions"));
        }
        if self.data.iter().any(|sample| !sample.is_finite()) {
            return Err(AnalysisError::Tensor("non-finite output"));
        }
        Ok(&self.data)
    }
}

fn element_count(shape: &[usize]) -> Option<usize> {
    shape
        .iter()
        .try_fold(1_usize, |size, &axis| size.checked_mul(axis))
}

/// Runs one model. Output order must follow the requested names.
pub trait TensorRunner {
    fn first_input_name(&self) -> Option<&str>;
    fn run(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
        cancellation: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError>;
}

fn zeros<T: Clone + Default>(len: usize) -> Result<Vec<T>, AnalysisError> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(len)
        .map_err(|_| AnalysisError::TooLarge)?;
    values.resize(len, T::default());
    Ok(values)
}
