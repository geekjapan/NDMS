// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SampleNameHints at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::{Component, Path, is_separator};

use super::{SampleKey, SampleKeyMode, SampleKind};

pub(super) struct NameHints {
    pub kind: SampleKind,
    pub folder_kind: SampleKind,
    pub bpm: f64,
    pub bpm_explicit: bool,
    pub key: Option<SampleKey>,
    pub drum_word: bool,
}

pub(super) fn hints(path: &Path, root: Option<&Path>) -> NameHints {
    let text = path.as_os_str().to_string_lossy();
    let text = match path.components().next() {
        Some(Component::Prefix(prefix)) => &text[prefix.as_os_str().to_string_lossy().len()..],
        _ => &text,
    };
    let (dir, basename) = text.rsplit_once(is_separator).unwrap_or(("", text));
    let folder = dir
        .trim_end_matches(is_separator)
        .rsplit(is_separator)
        .next()
        .unwrap_or("");
    let stem = basename.rsplit_once('.').map_or(basename, |(stem, _)| stem);
    let words = tokens(stem);
    let tempo = explicit_bpm(stem);
    let (bpm, bpm_token) = if let Some(bpm) = tempo {
        (
            bpm,
            words.iter().enumerate().position(|(i, word)| {
                word.to_ascii_lowercase().contains("bpm")
                    || words
                        .get(i + 1)
                        .is_some_and(|word| word.eq_ignore_ascii_case("bpm"))
            }),
        )
    } else {
        words
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, word)| {
                if !(2..=3).contains(&word.len()) || !word.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let n: u8 = word.parse().ok()?;
                (60..=200).contains(&n).then_some((f64::from(n), Some(i)))
            })
            .unwrap_or((0.0, None))
    };
    let key = key_of(&words, bpm_token, bpm > 0.0);
    let (kind, name_drum) = kind_of(&words);
    let mut folder_kind = SampleKind::Unknown;
    let mut folder_drum = false;
    let relative = root
        .and_then(|root| path.parent()?.strip_prefix(root).ok())
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.starts_with(".."));
    if let Some(dir) = relative {
        for segment in dir {
            let (kind, drum) = kind_of(&tokens(&segment.to_string_lossy()));
            if kind != SampleKind::Unknown {
                folder_kind = kind;
            }
            folder_drum |= drum;
        }
    } else {
        (folder_kind, folder_drum) = kind_of(&tokens(folder));
    }
    NameHints {
        kind,
        folder_kind,
        bpm,
        bpm_explicit: tempo.is_some(),
        key,
        drum_word: name_drum || folder_drum,
    }
}

fn tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| c.is_whitespace() || "_-.,()[]{}+&=~".contains(c))
        .filter(|word| !word.is_empty())
        .collect()
}

fn kind_of(tokens: &[&str]) -> (SampleKind, bool) {
    let mut kind = SampleKind::Unknown;
    let mut drum = false;
    for (i, word) in tokens.iter().enumerate() {
        match word.to_ascii_lowercase().as_str() {
            "loop" | "loops" | "looped" | "groove" | "grooves" => return (SampleKind::Loop, drum),
            "oneshot" | "oneshots" | "shot" | "shots" | "hit" | "hits" | "stab" | "stabs" => {
                kind = SampleKind::OneShot;
            }
            "one"
                if tokens
                    .get(i + 1)
                    .and_then(|next| next.get(..4))
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("shot")) =>
            {
                kind = SampleKind::OneShot;
            }
            "kick" | "kicks" | "bd" | "snare" | "snares" | "sd" | "clap" | "claps" | "hat"
            | "hats" | "hihat" | "hihats" | "hh" | "perc" | "percs" | "rim" | "rimshot" | "tom"
            | "toms" | "cymbal" | "cymbals" | "crash" | "ride" | "shaker" | "snap" | "snaps" => {
                drum = true;
            }
            _ => {}
        }
    }
    (kind, drum)
}

fn explicit_bpm(stem: &str) -> Option<f64> {
    let lower = stem.to_ascii_lowercase();
    let before = lower.match_indices("bpm").find_map(|(i, _)| {
        let (prefix, suffix) = lower.split_at(i);
        if suffix[3..].starts_with(regex_letter) {
            return None;
        }

        let prefix = prefix.trim_end();
        let number_end = prefix.strip_suffix('-').map_or(prefix, str::trim_end);
        let mut integer_end = number_end;
        let left = number_end.trim_end_matches(decimal_digit);
        if let Some(integer) = left.strip_suffix('.') {
            if !(1..=2).contains(&number_end[left.len()..].chars().count()) {
                return None;
            }
            integer_end = integer;
        }
        let left = integer_end.trim_end_matches(decimal_digit);
        let digits = integer_end[left.len()..].chars().count();
        (matches!(digits, 2 | 3) && !left.ends_with('.')).then(|| &number_end[left.len()..])
    });
    let lexical = before.or_else(|| {
        lower.match_indices("bpm").find_map(|(i, _)| {
            let (prefix, suffix) = lower.split_at(i);
            if prefix.ends_with(regex_letter) {
                return None;
            }
            let suffix = suffix[3..].trim_start();
            let start = suffix
                .strip_prefix(['-', '_'])
                .map_or(suffix, str::trim_start);
            let rest = start.trim_start_matches(decimal_digit);
            let digits = start[..start.len() - rest.len()].chars().count();
            if !matches!(digits, 2 | 3) {
                return None;
            }
            if let Some(fraction) = rest.strip_prefix('.') {
                let end = fraction.trim_start_matches(decimal_digit);
                let digits = fraction[..fraction.len() - end.len()].chars().count();
                if matches!(digits, 1 | 2) {
                    return Some(&start[..start.len() - end.len()]);
                }
            }
            Some(&start[..start.len() - rest.len()])
        })
    });
    lexical?
        .parse::<f64>()
        .ok()
        .filter(|bpm| (40.0..=250.0).contains(bpm))
}

// The invariant case-insensitive regex range also matches the Kelvin sign.
fn regex_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == 'K'
}

// .NET regex matches decimal digits as UTF-16 code units, whereas invariant numeric
// parsing only accepts ASCII digits. Preserve both behaviors at token boundaries.
fn decimal_digit(c: char) -> bool {
    const ZEROES: [u16; 37] = [
        0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66,
        0x0ce6, 0x0d66, 0x0de6, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946,
        0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0,
        0xa9f0, 0xaa50, 0xabf0, 0xff10,
    ];
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    let value = u32::from(c);
    ZEROES
        .into_iter()
        .any(|zero| (u32::from(zero)..=u32::from(zero) + 9).contains(&value))
}

fn key_of(tokens: &[&str], bpm_token: Option<usize>, has_bpm: bool) -> Option<SampleKey> {
    let mut strong = None;
    let mut weak = None;
    for (i, token) in tokens.iter().enumerate() {
        let Some(&first) = token.as_bytes().first() else {
            continue;
        };
        let tonic: i8 = match first.to_ascii_uppercase() {
            b'C' => 0,
            b'D' => 2,
            b'E' => 4,
            b'F' => 5,
            b'G' => 7,
            b'A' => 9,
            b'B' => 11,
            _ => continue,
        };
        let upper = first.is_ascii_uppercase();
        let tail = &token[1..];
        let (acc, tail) = strip_word(tail, &["#", "♯", "♭", "b", "sharp", "flat"]);
        if acc == "b" && !upper {
            continue;
        }
        let semitones = match acc {
            "#" | "♯" | "sharp" => 1,
            "b" | "♭" | "flat" => -1,
            _ => 0,
        };
        let tonic = (tonic + semitones).rem_euclid(12) as u8;
        let (mode, tail) = strip_word(tail, &["major", "maj", "minor", "min", "m"]);
        let suffix_digits = tail.chars().count();
        if suffix_digits > 2 || !tail.chars().all(decimal_digit) {
            continue;
        }

        use SampleKeyMode::*;
        let next = tokens.get(i + 1).copied().unwrap_or("");
        let separate_mode =
            if mode.is_empty() && tail.is_empty() && matches!(next.encode_utf16().count(), 3 | 5) {
                match next.get(..3).map(str::to_ascii_lowercase).as_deref() {
                    Some("min") => Some(Minor),
                    Some("maj") => Some(Major),
                    _ => None,
                }
            } else {
                None
            };
        if let Some(mode) = separate_mode {
            strong = Some(SampleKey { tonic, mode });
        } else if mode.len() > 1 || (mode == "m" && upper) {
            let mode = if mode.starts_with("min") || mode == "m" {
                Minor
            } else {
                Major
            };
            strong = Some(SampleKey { tonic, mode });
        } else if mode.is_empty() {
            if suffix_digits == 1 {
                strong = Some(SampleKey { tonic, mode: Note });
            } else if tail.is_empty() && upper {
                if !acc.is_empty() {
                    strong = Some(SampleKey { tonic, mode: Major });
                } else if bpm_token.is_some_and(|j| i.abs_diff(j) == 1)
                    || (i > 0 && tokens[i - 1].eq_ignore_ascii_case("key"))
                    || (has_bpm && i + 1 == tokens.len())
                {
                    weak = Some(SampleKey { tonic, mode: Major });
                }
            }
        }
    }
    strong.or(weak)
}

fn strip_word<'a, 'b>(token: &'a str, choices: &[&'b str]) -> (&'b str, &'a str) {
    choices
        .iter()
        .find_map(|&word| token.strip_prefix(word).map(|rest| (word, rest)))
        .unwrap_or(("", token))
}
