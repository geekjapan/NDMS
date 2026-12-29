// SPDX-License-Identifier: AGPL-3.0-only
// Semantic matching adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

mod catalog;

use std::{collections::HashMap, sync::OnceLock};

use ndms_session::DeviceKind;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use catalog::VOCABULARY;

pub(super) type Terms = u128;
const ROLE_ONLY: u8 = 1;
const SOUND_OR_SOURCE: u8 = 2;
const CHARACTER: u8 = 4;
const GENRE: u8 = 8;

struct Vocabulary {
    keys: HashMap<&'static str, Terms>,
    words: HashMap<String, usize>,
    stems: HashMap<&'static str, usize>,
    role_only: Terms,
    uses: Terms,
    character: Terms,
    genre: Terms,
}

impl Vocabulary {
    fn get() -> &'static Self {
        static VOCAB: OnceLock<Vocabulary> = OnceLock::new();
        VOCAB.get_or_init(|| {
            assert!(VOCABULARY.len() <= Terms::BITS as usize);
            let mut vocab = Self {
                keys: HashMap::new(),
                words: HashMap::new(),
                stems: HashMap::new(),
                role_only: 0,
                uses: 0,
                character: 0,
                genre: 0,
            };
            for (index, &(key, _, aliases, flags)) in VOCABULARY.iter().enumerate() {
                let term = 1 << index;
                let parent = key.split_once('.').map_or(0, |(key, _)| vocab.keys[key]);
                vocab.keys.insert(key, term | parent);
                for (flag, mask) in [
                    (ROLE_ONLY, &mut vocab.role_only),
                    (SOUND_OR_SOURCE, &mut vocab.uses),
                    (CHARACTER, &mut vocab.character),
                    (GENRE, &mut vocab.genre),
                ] {
                    if flags & flag != 0 {
                        *mask |= term;
                    }
                }
                for word in aliases.split_whitespace().chain([key]) {
                    vocab.words.entry(compact(word)).or_insert(index);
                    if word.chars().any(is_cyrillic) {
                        vocab.stems.entry(stem(word)).or_insert(index);
                    }
                }
            }
            vocab
        })
    }

    fn keys(&self, text: &str) -> Terms {
        text.split_whitespace()
            .fold(0, |terms, key| terms | self.keys[key])
    }

    fn text(&self, text: &str) -> Terms {
        words(text).fold(0, |terms, word| {
            terms | self.words.get(&compact(word)).map_or(0, |index| 1 << index)
        })
    }

    fn lookup(&self, token: &str) -> Option<usize> {
        let chars = token.chars().count();
        self.words
            .get(token)
            .copied()
            .or_else(|| self.stems.get(stem(token)).copied())
            .or_else(|| {
                (chars >= 4)
                    .then(|| {
                        self.words
                            .iter()
                            .filter(|(word, _)| {
                                word.chars().count() >= 4 && super::devices::one_edit(token, word)
                            })
                            .map(|(_, index)| *index)
                            .min()
                    })
                    .flatten()
            })
            .or_else(|| {
                (chars >= 3)
                    .then(|| {
                        self.words
                            .iter()
                            .filter(|(word, _)| {
                                word.starts_with(token) && word.chars().count() <= chars + 4
                            })
                            .map(|(word, index)| (word.chars().count(), *index))
                            .min()
                            .map(|(_, index)| index)
                    })
                    .flatten()
            })
    }
}

/// The meaning of the user tags on a device: a title counts when it is a word of the vocabulary
/// (Nota PaletteItem.cs 105).
pub(super) fn tag_terms<'a>(titles: impl Iterator<Item = &'a str>) -> Terms {
    let words = &Vocabulary::get().words;
    titles.fold(0, |terms, title| {
        let index = words.get(&compact(&normalize(title)));
        terms | index.map_or(0, |index| 1 << index)
    })
}

pub(super) fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .fold(String::new(), |mut result, ch| {
            match ch {
                'ё' => result.push('е'),
                '\u{00c0}'..='\u{024f}' => result.extend(
                    std::iter::once(ch)
                        .nfd()
                        .filter(|&ch| !is_combining_mark(ch)),
                ),
                _ if is_combining_mark(ch) => {}
                _ => result.push(ch),
            }
            result
        })
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '-')
        .map(|word| word.trim_matches('-'))
        .filter(|word| !word.is_empty())
}

// A query can contain both correctly typed terms and a word entered on the wrong keyboard.
pub(super) fn alternate_terms(text: &str) -> Option<String> {
    let vocab = Vocabulary::get();
    let mut corrected = String::new();
    let mut changed = false;
    for word in text.split_whitespace() {
        if !corrected.is_empty() {
            corrected.push(' ');
        }
        if vocab.lookup(&compact(word)).is_none() {
            let alternate = super::alternate_layout(word);
            let key = compact(&alternate);
            if (word.chars().any(is_cyrillic) && vocab.lookup(&key).is_some())
                || (word.is_ascii() && word.len() >= 3 && vocab.words.contains_key(&key))
            {
                corrected.push_str(&alternate);
                changed = true;
                continue;
            }
        }
        corrected.push_str(word);
    }
    changed.then_some(corrected)
}

fn compact(text: &str) -> String {
    text.chars().filter(|&ch| ch != '-').collect()
}

fn is_cyrillic(ch: char) -> bool {
    matches!(ch, 'а'..='я' | 'ё')
}

fn stem(word: &str) -> &str {
    const ENDINGS: &[&str] = &[
        "ами", "ями", "ого", "его", "ому", "ему", "ыми", "ими", "ая", "яя", "ое", "ее", "ые", "ие",
        "ый", "ий", "ой", "ов", "ев", "ам", "ям", "ах", "ях", "ом", "ем", "ую", "юю", "ы", "и",
        "а", "я", "о", "е", "у", "ю", "ь", "й",
    ];
    if word.chars().count() >= 5 && word.chars().all(is_cyrillic) {
        ENDINGS
            .iter()
            .find_map(|ending| {
                word.strip_suffix(ending)
                    .filter(|base| base.chars().count() >= 3)
            })
            .unwrap_or(word)
    } else {
        word
    }
}

pub(super) struct Query {
    pub(super) text: String,
    pub(super) lexical: String,
    terms: Vec<usize>,
    mask: Terms,
}

impl Query {
    pub(super) fn new(text: &str) -> Self {
        const STOP: &[&str] = &[
            "for", "on", "the", "a", "an", "to", "in", "with", "of", "and", "my", "some", "на",
            "для", "в", "во", "под", "с", "со", "и", "к", "по", "мне",
        ];
        let text = normalize(text);
        let vocab = Vocabulary::get();
        let mut tokens = words(&text).filter(|word| !STOP.contains(word)).peekable();
        let mut leftover = Vec::new();
        let mut terms = Vec::new();
        let mut mask = 0;
        while let Some(word) = tokens.next() {
            let token = compact(word);
            let phrase = tokens
                .peek()
                .and_then(|next| vocab.words.get(&(token.clone() + &compact(next))));
            let term = if let Some(&term) = phrase {
                tokens.next();
                Some(term)
            } else {
                vocab.lookup(&token)
            };
            if let Some(term) = term {
                let bit = 1 << term;
                if mask & bit == 0 {
                    terms.push(term);
                    mask |= bit;
                }
            } else {
                leftover.push(word);
            }
        }
        let lexical = leftover.join(" ");
        drop(tokens);
        Self {
            text,
            lexical,
            terms,
            mask,
        }
    }

    pub(super) fn reason(&self, hit: Match) -> String {
        self.terms
            .iter()
            .filter(|&&index| hit.matched & (1 << index) != 0)
            .map(|&index| VOCABULARY[index].1)
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Match {
    pub(super) rank: u8,
    matched: Terms,
}

impl Match {
    pub(super) fn lexical(score: u8) -> Self {
        Self {
            rank: score * 10,
            matched: 0,
        }
    }
}

#[derive(Default)]
pub(super) struct Descriptor {
    terms: Terms,
    own: Terms,
}

impl Descriptor {
    pub(super) fn builtin(stage: DeviceKind, kind: i32) -> (Self, &'static str) {
        let vocab = Vocabulary::get();
        let (role, uses, character, task, genre, aliases) = catalog::builtin(stage, kind);
        let mut terms = vocab.keys(role)
            | vocab.keys(uses)
            | vocab.keys(character)
            | vocab.keys(task)
            | vocab.keys(genre)
            | vocab.text(aliases);
        if terms == 0 && stage == DeviceKind::Instrument {
            terms = vocab.keys("synth");
        }
        (Self { terms, own: 0 }, aliases)
    }

    pub(super) fn preset(stage: DeviceKind, kind: i32, name: &str, folder: &str) -> Self {
        let vocab = Vocabulary::get();
        let (role, uses, character, _, genre, _) = catalog::builtin(stage, kind);
        let own = vocab.keys(catalog::folder(folder))
            | ((vocab.text(name) | vocab.text(folder)) & !vocab.role_only);
        let mut terms = own | vocab.keys(role) | vocab.keys(character);
        if own & vocab.uses == 0 {
            terms |= vocab.keys(uses);
        }
        if own & vocab.genre == 0 {
            terms |= vocab.keys(genre);
        }
        if terms & vocab.character == 0 {
            terms |= vocab.keys(match role {
                "random" | "arp" => "evolving",
                "rack" | "chord" => "lush",
                _ => "clean",
            });
        }
        Self { terms, own }
    }

    pub(super) fn plugin(
        name: &str,
        vendor: &str,
        category: &str,
        stage: DeviceKind,
    ) -> (Self, &'static str) {
        let name = normalize(name);
        let vendor = normalize(vendor);
        let compact_name: String = name.chars().filter(|ch| ch.is_alphanumeric()).collect();
        let vocab = Vocabulary::get();
        for &(maker, names, terms, aliases) in catalog::KNOWN_PLUGINS {
            if vendor.contains(maker)
                && names.split('|').any(|pattern| {
                    if let Some(prefix) = pattern.strip_prefix('^') {
                        compact_name.starts_with(prefix)
                    } else if let Some(word) = pattern.strip_prefix('=') {
                        words(&name).any(|part| part == word)
                    } else {
                        compact_name.contains(pattern)
                    }
                })
            {
                return (
                    Self {
                        terms: vocab.keys(terms) | vocab.text(aliases),
                        own: 0,
                    },
                    aliases,
                );
            }
        }
        let mut role = "";
        let mut terms = vocab.text(&name) & !vocab.role_only;
        for part in category.to_lowercase().split(['/', '|']).map(str::trim) {
            let (category_role, extra) = match part {
                "distortion" => ("saturation", ""),
                "dynamics" => ("compressor", ""),
                "pitch shift" => ("pitch", ""),
                "modulation" => ("chorus", "modulation"),
                "restoration" => ("", "repair"),
                "spatial" => ("", "widen"),
                "mastering" => ("", "master"),
                "tools" => ("utility", ""),
                "piano" => ("", "keys"),
                "generator" => ("synth", ""),
                "reverb" | "delay" | "eq" | "filter" | "analyzer" | "drum" | "sampler"
                | "synth" => (part, ""),
                _ => continue,
            };
            terms |= vocab.keys(extra);
            if role.is_empty() {
                role = vocab
                    .keys
                    .get_key_value(category_role)
                    .map_or("", |(key, _)| *key);
            }
        }
        if matches!(role, "" | "synth" | "utility") {
            const NAME_RULES: &[(&[&str], &str)] = &[
                (&["verb", "hall", "plate", "room", "space"], "reverb"),
                (&["delay", "echo"], "delay"),
                (
                    &["deess", "comp", "1176", "la2a", "leveler", "leveller"],
                    "compressor",
                ),
                (&["limit", "maximiz", "maximis"], "limiter"),
                (&["equaliz", "equalis"], "eq"),
                (
                    &["satur", "drive", "dist", "fuzz", "tube", "tape", "crush"],
                    "saturation",
                ),
                (&["chorus", "ensemble"], "chorus"),
                (&["flang"], "flanger"),
                (&["phas"], "phaser"),
                (&["filter", "wah"], "filter"),
                (&["gate"], "gate"),
                (&["tune", "pitch"], "pitch"),
                (&["glitch", "stutter"], "glitch"),
                (&["synth", "osc"], "synth"),
                (&["sampler", "sample"], "sampler"),
                (&["drum", "808", "909", "kit"], "drum"),
                (&["analyz", "analys", "scope", "meter"], "analyzer"),
            ];
            if let Some((_, name_role)) = NAME_RULES.iter().find(|(fragments, _)| {
                fragments
                    .iter()
                    .any(|fragment| compact_name.contains(fragment))
            }) {
                role = name_role;
            } else if let Some(index) = words(&name).find_map(|word| {
                vocab
                    .words
                    .get(word)
                    .filter(|&&index| (1 << index) & vocab.role_only != 0)
            }) {
                role = VOCABULARY[*index].0;
            }
        }
        if role.is_empty() && stage == DeviceKind::Instrument {
            role = "synth";
        }
        (
            Self {
                terms: terms | vocab.keys(role),
                own: 0,
            },
            "",
        )
    }

    pub(super) fn score(&self, query: &Query, tags: Terms, leftover: Option<u8>) -> Option<Match> {
        let matched = (self.terms | tags) & query.mask;
        if matched == 0 {
            return None;
        }
        let missing = (query.mask & !matched).count_ones();
        let inherited = (matched & !self.own).count_ones().min(3);
        let rank = if missing == 0 {
            12 + inherited
        } else {
            32 + (missing * 12 / query.mask.count_ones()) + inherited
        };
        Some(Match {
            rank: rank as u8 + leftover? * 3,
            matched,
        })
    }
}
