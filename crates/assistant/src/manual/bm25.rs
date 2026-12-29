// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{HashMap, HashSet};

use crate::{AssistantError, Cancellation};

use super::text::{
    has_cyrillic, is_term, normalize, stem, synonyms, terms, within_one_edit, words,
};

const QUESTION_WORDS: &str = "how what where why when which do does can could i is are it this that me you your there way make get use want need nota
    как что где почему когда какой какая какие можно ли я это мне сделать нужно надо хочу есть чтобы чем нота";
const FORM_WEIGHT: f64 = 0.9;
const TYPO_WEIGHT: f64 = 0.7;
const SYNONYM_WEIGHT: f64 = 0.5;
const K1: f64 = 1.2;
const B: f64 = 0.75;
const HEAD_BONUS: f64 = 1.5;

struct Posting {
    doc: usize,
    frequency: f64,
    in_heading: bool,
}

#[derive(Default)]
pub(super) struct Bm25 {
    pub(super) ordinals: Vec<usize>,
    lengths: Vec<f64>,
    postings: HashMap<String, Vec<Posting>>,
    vocabulary: Vec<String>,
    average_length: f64,
}

#[derive(Default)]
struct Accumulator {
    score: f64,
    full_matches: HashSet<usize>,
    partial_matches: usize,
}

pub(super) struct WordHit {
    pub(super) ordinal: usize,
    pub(super) coverage: f64,
    score: f64,
    pub(super) full_matches: HashSet<usize>,
}

fn prefix(word: &str, length: usize) -> Option<&str> {
    let end = word.char_indices().nth(length - 1)?.0;
    Some(&word[..end + word[end..].chars().next()?.len_utf8()])
}

fn put(query: &mut Vec<(String, f64)>, term: String, weight: f64) {
    if let Some((_, current)) = query.iter_mut().find(|(t, _)| *t == term) {
        *current = current.max(weight);
    } else {
        query.push((term, weight));
    }
}

impl Bm25 {
    pub(super) fn add(&mut self, ordinal: usize, title: &str, heading: &str, body: &str) {
        self.add_fields(
            ordinal,
            &[(title, 3.0, true), (heading, 2.0, true), (body, 1.0, false)],
        );
    }

    pub(super) fn add_fields(&mut self, ordinal: usize, fields: &[(&str, f64, bool)]) {
        let doc = self.ordinals.len();
        self.ordinals.push(ordinal);
        let mut length = 0.0;
        for &(field, weight, in_heading) in fields {
            for term in terms(field) {
                length += weight;
                let postings = self.postings.entry(term).or_insert_with_key(|term| {
                    if term.chars().take(3).count() == 3 {
                        self.vocabulary.push(term.clone());
                    }
                    Vec::new()
                });
                if let Some(posting) = postings.last_mut().filter(|p| p.doc == doc) {
                    posting.frequency += weight;
                    posting.in_heading |= in_heading;
                } else {
                    postings.push(Posting {
                        doc,
                        frequency: weight,
                        in_heading,
                    });
                }
            }
        }
        self.lengths.push(length);
    }

    pub(super) fn seal(&mut self) {
        self.average_length =
            (self.lengths.iter().sum::<f64>() / self.lengths.len() as f64).max(1.0);
    }

    pub(super) fn named_by(&self, doc: usize, term: &str) -> bool {
        self.postings
            .get(term)
            .is_some_and(|hits| hits.iter().any(|hit| hit.doc == doc && hit.in_heading))
    }

    pub(super) fn query_terms(
        &self,
        question: &str,
        filler: &str,
        cancel: &Cancellation,
    ) -> Result<Vec<(String, f64)>, AssistantError> {
        let mut query = Vec::new();
        for word in words(question).map(normalize).filter(|word| is_term(word)) {
            cancel.check()?;
            if filler.split_whitespace().any(|ignored| ignored == word) {
                continue;
            }
            let term = stem(&word);
            let length = term.chars().count();
            put(&mut query, term.clone(), 1.0);
            if length >= 4 {
                let needed = if has_cyrillic(&term) {
                    (length - 2).max(4)
                } else {
                    (length - 1).max(5)
                };
                if let Some(head) = prefix(&term, needed) {
                    for form in self.vocabulary.iter().filter(|form| {
                        form.starts_with(head)
                            && **form != term
                            && form.chars().count() <= length + 3
                    }) {
                        put(&mut query, form.clone(), FORM_WEIGHT);
                    }
                }
                if !self.postings.contains_key(&term) {
                    for near in self.vocabulary.iter().filter(|near| {
                        length.abs_diff(near.chars().count()) <= 1 && within_one_edit(near, &term)
                    }) {
                        put(&mut query, near.clone(), TYPO_WEIGHT);
                    }
                }
            }
            if let Some(synonyms) = synonyms(&word) {
                for alternative in terms(synonyms) {
                    if alternative != term {
                        put(&mut query, alternative, SYNONYM_WEIGHT);
                    }
                }
            }
        }
        Ok(query)
    }

    pub(super) fn search(
        &self,
        question: &str,
        cancel: &Cancellation,
    ) -> Result<Vec<WordHit>, AssistantError> {
        let query = self.query_terms(question, QUESTION_WORDS, cancel)?;
        self.score_words(&query, cancel)
    }

    pub(super) fn score_words(
        &self,
        query: &[(String, f64)],
        cancel: &Cancellation,
    ) -> Result<Vec<WordHit>, AssistantError> {
        let mut found = Vec::new();
        let mut scores: Vec<_> = (0..self.ordinals.len())
            .map(|_| Accumulator::default())
            .collect();
        let full: Vec<_> = query
            .iter()
            .enumerate()
            .filter(|(_, (_, weight))| *weight >= 1.0)
            .map(|(index, (term, _))| {
                let floor = term.chars().count().saturating_sub(2).max(4);
                (index, term, prefix(term, floor))
            })
            .collect();
        let count = full.len().max(1) as f64;
        let docs = self.ordinals.len() as f64;
        for (index, (term, weight)) in query.iter().enumerate() {
            cancel.check()?;
            let Some(postings) = self.postings.get(term) else {
                continue;
            };
            let hits = postings.len() as f64;
            let idf = (1.0 + (docs - hits + 0.5) / (hits + 0.5)).ln();
            let root = if *weight >= FORM_WEIGHT {
                Some(
                    full.iter()
                        .find(|&&(_, full_term, head)| {
                            full_term == term || head.is_some_and(|head| term.starts_with(head))
                        })
                        .map_or(index, |&(index, _, _)| index),
                )
            } else {
                None
            };
            for posting in postings {
                let score = &mut scores[posting.doc];
                if score.score == 0.0 {
                    found.push(posting.doc);
                }
                let frequency = posting.frequency;
                let length = self.lengths[posting.doc];
                let norm = frequency * (K1 + 1.0)
                    / (frequency + K1 * (1.0 - B + B * length / self.average_length));
                let head = if posting.in_heading { HEAD_BONUS } else { 0.0 };
                score.score += weight * idf * (norm + head);
                if let Some(root) = root {
                    score.full_matches.insert(root);
                } else {
                    score.partial_matches += 1;
                }
            }
        }
        let mut ranked: Vec<_> = found
            .into_iter()
            .map(|doc| {
                let score = &mut scores[doc];
                WordHit {
                    ordinal: self.ordinals[doc],
                    coverage: ((score.full_matches.len() as f64
                        + 0.6 * score.partial_matches as f64)
                        / count)
                        .min(1.0),
                    score: score.score,
                    full_matches: std::mem::take(&mut score.full_matches),
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            (b.score * (0.5 + b.coverage)).total_cmp(&(a.score * (0.5 + a.coverage)))
        });
        Ok(ranked)
    }
}
