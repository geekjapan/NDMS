// SPDX-License-Identifier: AGPL-3.0-only
// Port of Nota UnigramTokenizer.cs at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashMap;

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::{AnalysisError, Cancellation};

const BOS: i64 = 0;
pub(super) const PAD: i64 = 1;
const EOS: i64 = 2;
const UNK: i64 = 3;
const META: char = '▁';
const SPECIALS: [&str; 5] = ["<s>", "<pad>", "</s>", "<unk>", "<mask>"];

#[derive(Clone, Copy)]
struct Piece {
    id: i64,
    score: f32,
}

pub(super) struct UnigramTokenizer {
    pieces: HashMap<String, Piece>,
    max_piece_bytes: usize,
    unknown: Piece,
}

impl UnigramTokenizer {
    pub(super) fn from_json(bytes: &[u8], cancel: &Cancellation) -> Result<Self, AnalysisError> {
        let invalid = || AnalysisError::Tensor("invalid E5 Unigram tokenizer");
        let doc: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        cancel.check()?;
        let model = &doc["model"];
        if model["type"].as_str() != Some("Unigram") || model["unk_id"].as_i64() != Some(UNK) {
            return Err(invalid());
        }
        let vocab = model["vocab"].as_array().ok_or_else(invalid)?;
        for (entry, special) in vocab.iter().zip(SPECIALS).take(4) {
            if entry[0].as_str() != Some(special) {
                return Err(invalid());
            }
        }
        let mut pieces = HashMap::new();
        let mut max_piece_bytes = 0;
        let mut min_score = f32::INFINITY;
        for (id, entry) in vocab.iter().enumerate() {
            if id % 4096 == 0 {
                cancel.check()?;
            }
            let text = entry[0]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            let score = entry[1].as_f64().ok_or_else(invalid)? as f32;
            if !score.is_finite() {
                return Err(invalid());
            }
            if SPECIALS.contains(&text) {
                continue;
            }
            min_score = min_score.min(score);
            max_piece_bytes = max_piece_bytes.max(text.len());
            pieces.entry(text.to_owned()).or_insert(Piece {
                id: id as i64,
                score,
            });
        }
        if !pieces.contains_key("▁") {
            return Err(invalid());
        }
        cancel.check()?;
        Ok(Self {
            pieces,
            max_piece_bytes,
            unknown: Piece {
                id: UNK,
                score: min_score - 10.0,
            },
        })
    }

    pub(super) fn encode(
        &self,
        text: &str,
        max_tokens: usize,
        cancel: &Cancellation,
    ) -> Result<Vec<i64>, AnalysisError> {
        cancel.check()?;
        // As in Nota, NFKC approximates SentencePiece's precompiled normalization map.
        let mut normalized = String::with_capacity(text.len());
        let mut space = false;
        for c in text.nfkc() {
            if c.is_whitespace() || c.is_control() {
                space = true;
                continue;
            }
            if space && !normalized.is_empty() {
                normalized.push(' ');
            }
            space = false;
            normalized.push(c);
        }

        let mut ids = vec![BOS];
        let mut prefixed = String::new();
        for word in normalized.split_ascii_whitespace() {
            prefixed.clear();
            prefixed.push(META);
            prefixed.push_str(word);
            self.segment(&prefixed, &mut ids, cancel)?;
            if ids.len() >= max_tokens - 1 {
                break;
            }
        }
        if space && !normalized.is_empty() && ids.len() < max_tokens - 1 {
            ids.push(self.pieces["▁"].id);
        }
        ids.truncate(max_tokens - 1);
        ids.push(EOS);
        cancel.check()?;
        Ok(ids)
    }

    fn segment(
        &self,
        word: &str,
        ids: &mut Vec<i64>,
        cancel: &Cancellation,
    ) -> Result<(), AnalysisError> {
        cancel.check()?;
        let mut best = vec![(f32::NEG_INFINITY, 0, UNK); word.len() + 1];
        best[0].0 = 0.0;
        // Viterbi over UTF-8 scalar boundaries, so a supplementary character is one unknown.
        for (index, (start, first)) in word.char_indices().enumerate() {
            if index % 256 == 0 {
                cancel.check()?;
            }
            let score = best[start].0;
            let first_end = start + first.len_utf8();
            let mut single_piece = false;
            for (offset, c) in word[start..].char_indices() {
                let end = start + offset + c.len_utf8();
                if end - start > self.max_piece_bytes {
                    break;
                }
                if let Some(piece) = self.pieces.get(&word[start..end]) {
                    single_piece |= end == first_end;
                    let candidate = score + piece.score;
                    if candidate > best[end].0 {
                        best[end] = (candidate, start, piece.id);
                    }
                }
            }
            if !single_piece {
                let candidate = score + self.unknown.score;
                if candidate > best[first_end].0 {
                    best[first_end] = (candidate, start, UNK);
                }
            }
        }

        let start = ids.len();
        let mut end = word.len();
        while end > 0 {
            let (_, previous, id) = best[end];
            if id != UNK || ids.len() == start || ids.last() != Some(&UNK) {
                ids.push(id);
            }
            end = previous;
        }
        ids[start..].reverse();
        Ok(())
    }
}
