// SPDX-License-Identifier: AGPL-3.0-only
// Port of Nota TextEmbedder.cs at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;

use ort::{
    session::{Session, SessionInputValue},
    value::TensorRef,
};

use crate::{
    AnalysisError, Cancellation, Job, OnnxRuntime,
    assets::{E5_MODEL, E5_TOKENIZER, checked_bytes},
    onnx::run_options,
};

mod tokenizer;

use tokenizer::{PAD, UnigramTokenizer};

const DIM: usize = 384;
const MAX_BATCH: usize = 16;
const MAX_TOKENS: usize = 256;
const MAX_TEXT_BYTES: usize = 64 * 1024;

/// Local multilingual-e5-small encoder. Call from an offline worker.
pub struct TextEmbedder {
    tokenizer: UnigramTokenizer,
    session: Session,
}

impl TextEmbedder {
    /// Open the pinned model and tokenizer in an explicitly selected directory.
    pub fn load(
        runtime_path: &Path,
        model_directory: &Path,
        cancel: &Cancellation,
    ) -> Result<Self, AnalysisError> {
        let mut job = Job {
            cancellation: cancel,
            progress: &mut |_| {},
        };
        let tokenizer = UnigramTokenizer::from_json(
            &checked_bytes(
                &model_directory.join(E5_TOKENIZER.name),
                E5_TOKENIZER,
                true,
                &mut job,
            )?,
            cancel,
        )?;
        let model = checked_bytes(
            &model_directory.join(E5_MODEL.name),
            E5_MODEL,
            true,
            &mut job,
        )?;
        let runtime = OnnxRuntime::load_pinned(runtime_path, &mut job)?;
        let session = runtime.session_from_bytes(&model, 2, cancel)?;
        Ok(Self { tokenizer, session })
    }

    /// Return one unit-length vector per text, in input order. Use `query` for questions.
    /// The batch may have up to 16 texts of at most 64 KiB each. Encoding keeps up to 256 tokens.
    pub fn embed(
        &mut self,
        texts: &[&str],
        query: bool,
        cancel: &Cancellation,
    ) -> Result<Vec<[f32; DIM]>, AnalysisError> {
        cancel.check()?;
        if texts.len() > MAX_BATCH || texts.iter().any(|text| text.len() > MAX_TEXT_BYTES) {
            return Err(AnalysisError::TooLarge);
        }
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = if query { "query: " } else { "passage: " };
        let encoded = texts
            .iter()
            .map(|text| {
                self.tokenizer
                    .encode(&format!("{prefix}{text}"), MAX_TOKENS, cancel)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let batch = encoded.len();
        let tokens = encoded.iter().map(Vec::len).max().unwrap_or_default();
        let shape = [batch, tokens];
        let mut ids = vec![PAD; batch * tokens];
        let mut mask = vec![0_i64; ids.len()];
        for (index, text) in encoded.iter().enumerate() {
            let range = index * tokens..index * tokens + text.len();
            ids[range.clone()].copy_from_slice(text);
            mask[range].fill(1);
        }
        let input = |values| {
            TensorRef::from_array_view((shape, values))
                .map(SessionInputValue::from)
                .map_err(|_| AnalysisError::Backend("text input creation"))
        };
        let mut inputs = vec![
            ("input_ids", input(ids.as_slice())?),
            ("attention_mask", input(mask.as_slice())?),
        ];
        let type_ids;
        if self
            .session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids")
        {
            type_ids = vec![0_i64; ids.len()];
            inputs.push(("token_type_ids", input(type_ids.as_slice())?));
        }

        let options = run_options(cancel)?;
        let outputs = self.session.run_with_options(inputs, &options);
        cancel.check()?;
        let outputs = outputs.map_err(|_| AnalysisError::Backend("text inference"))?;
        let (shape, hidden) = outputs
            .get("last_hidden_state")
            .ok_or(AnalysisError::Tensor("missing E5 hidden state"))?
            .try_extract_tensor::<f32>()
            .map_err(|_| AnalysisError::Tensor("expected f32 E5 hidden state"))?;
        if shape[..] != [batch as i64, tokens as i64, DIM as i64] {
            return Err(AnalysisError::Tensor(
                "unexpected E5 hidden state dimensions",
            ));
        }
        let mut result = Vec::with_capacity(batch);
        for (states, text) in hidden.chunks_exact(tokens * DIM).zip(encoded) {
            cancel.check()?;
            let mut vector = [0.0_f32; DIM];
            for token in states.chunks_exact(DIM).take(text.len()) {
                for (value, sample) in vector.iter_mut().zip(token) {
                    *value += sample;
                }
            }
            for value in &mut vector {
                *value /= text.len() as f32;
            }
            let norm_sq: f64 = vector.iter().map(|v| f64::from(v * v)).sum();
            if !norm_sq.is_finite() || norm_sq <= 0.0 {
                return Err(AnalysisError::Tensor("invalid E5 vector norm"));
            }
            let inv_norm = norm_sq.sqrt().recip() as f32;
            for value in &mut vector {
                *value *= inv_norm;
            }
            result.push(vector);
        }
        cancel.check()?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
