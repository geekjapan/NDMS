// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::vocabulary::SYNONYMS;

pub(super) fn words(text: &str) -> impl Iterator<Item = &str> {
    // shortcut: ASCII digits cover the bundled languages, extend for a manual using other decimal scripts.
    text.split(|c: char| !(c.is_alphabetic() || c.is_ascii_digit() || c == '-'))
        .map(|word| word.trim_matches('-'))
        .filter(|word| !word.is_empty())
        .flat_map(|word| {
            std::iter::once(word).chain(
                word.split('-')
                    .filter(move |part| !part.is_empty() && *part != word),
            )
        })
}

pub(super) fn has_cyrillic(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё'))
}

pub(super) fn normalize(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|&c| c != '\u{307}') // The extra dot Rust emits when lowercasing İ.
        .map(|c| match c {
            'ё' => 'е',
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ' | 'ȁ'
            | 'ȃ' | 'ȧ' => 'a',
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' => {
                'e'
            }
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' | 'ȉ' | 'ȋ' => 'i',
            'ñ' | 'ń' | 'ņ' | 'ň' | 'ǹ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' | 'ǫ' | 'ǭ' | 'ȍ' | 'ȏ'
            | 'ȫ' | 'ȭ' | 'ȯ' | 'ȱ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ǔ' | 'ǖ' | 'ǘ'
            | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' => 'u',
            'ý' | 'ÿ' | 'ŷ' | 'ȳ' => 'y',
            'ď' => 'd',
            'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǧ' | 'ǵ' => 'g',
            'ĥ' | 'ȟ' => 'h',
            'ĵ' | 'ǰ' => 'j',
            'ķ' | 'ǩ' => 'k',
            'ĺ' | 'ļ' | 'ľ' => 'l',
            'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
            'ţ' | 'ť' | 'ț' => 't',
            'ŵ' => 'w',
            'ź' | 'ż' | 'ž' => 'z',
            'ǣ' | 'ǽ' => 'æ',
            'ǯ' => 'ʒ',
            'ǿ' => 'ø',
            _ => c,
        })
        .collect()
}

pub(super) fn flip_layout(question: &str) -> String {
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
    let (from, to) = if has_cyrillic(question) {
        (RU, EN)
    } else {
        (EN, RU)
    };
    normalize(question)
        .chars()
        .map(|c| match from.chars().position(|key| key == c) {
            Some(index) => match to.chars().nth(index) {
                Some('ё') => 'е',
                Some(mapped) => mapped,
                None => c,
            },
            None => c,
        })
        .collect()
}

pub(super) fn within_one_edit(a: &str, b: &str) -> bool {
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    while let (Some(&x), Some(&y)) = (a.peek(), b.peek()) {
        if x != y {
            a.next();
            b.next();
            return a.clone().eq(b.clone())
                || std::iter::once(x).chain(a.clone()).eq(b.clone())
                || a.clone().eq(std::iter::once(y).chain(b.clone()))
                || (a.next() == Some(y) && b.next() == Some(x) && a.eq(b));
        }
        a.next();
        b.next();
    }
    a.take(2).count() + b.take(2).count() <= 1
}

fn ru_stem(word: &str) -> &str {
    const ENDINGS: &[&str] = &[
        "ами", "ями", "ого", "его", "ому", "ему", "ыми", "ими", "ая", "яя", "ое", "ее", "ые", "ие",
        "ый", "ий", "ой", "ов", "ев", "ам", "ям", "ах", "ях", "ом", "ем", "ую", "юю", "ы", "и",
        "а", "я", "о", "е", "у", "ю", "ь", "й",
    ];
    if word.chars().count() >= 5 {
        for suffix in ENDINGS {
            if let Some(stem) = word.strip_suffix(suffix)
                && stem.chars().take(3).count() == 3
            {
                return stem;
            }
        }
    }
    word
}

fn undouble(word: &str) -> &str {
    let bytes = word.as_bytes();
    let n = bytes.len();
    if n >= 3 && bytes[n - 1] == bytes[n - 2] && !b"lszaeiou".contains(&bytes[n - 1]) {
        &word[..n - 1]
    } else {
        word
    }
}

fn strip_english(word: &str) -> String {
    let n = word.len();
    if n < 4 || !word.bytes().all(|c| c.is_ascii_lowercase()) {
        return word.to_owned();
    }
    if let Some(base) = word.strip_suffix("ies")
        && n > 4
    {
        return format!("{base}y");
    }
    if let Some(base) = word.strip_suffix("ing")
        && n > 5
    {
        return undouble(base).to_owned();
    }
    if word.ends_with("eed") {
        return word.to_owned();
    }
    if let Some(base) = word.strip_suffix("ed")
        && n > 4
    {
        return undouble(base).to_owned();
    }
    if (word.ends_with("ly") && n > 5)
        || ["sses", "ches", "shes", "xes"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
    {
        return word[..n - 2].to_owned();
    }
    if word.ends_with('s')
        && !["ss", "us", "is"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
    {
        return word[..n - 1].to_owned();
    }
    word.to_owned()
}

pub(super) fn stem(word: &str) -> String {
    if has_cyrillic(word) {
        return ru_stem(word).to_owned();
    }
    let mut stem = strip_english(word);
    if stem.ends_with('e') && !stem.ends_with("ee") && stem.chars().take(4).count() == 4 {
        stem.pop();
    }
    stem
}

pub(super) fn is_term(word: &str) -> bool {
    (word.chars().take(2).count() == 2 || word.chars().next().is_some_and(|c| c.is_ascii_digit()))
        && !matches!(
            word,
            "for"
                | "on"
                | "the"
                | "a"
                | "an"
                | "to"
                | "in"
                | "with"
                | "of"
                | "and"
                | "my"
                | "some"
                | "на"
                | "для"
                | "в"
                | "во"
                | "под"
                | "с"
                | "со"
                | "и"
                | "к"
                | "по"
                | "мне"
        )
}

pub(super) fn terms(text: &str) -> impl Iterator<Item = String> {
    words(text)
        .map(normalize)
        .filter(|word| is_term(word))
        .map(|word| stem(&word))
}

struct Vocabulary {
    words: HashMap<&'static str, &'static str>,
    ordered: Vec<(&'static str, &'static str)>,
    russian: HashMap<&'static str, &'static str>,
}

static VOCABULARY: OnceLock<Vocabulary> = OnceLock::new();

fn vocabulary() -> Vocabulary {
    let mut index = Vocabulary {
        words: HashMap::new(),
        ordered: Vec::new(),
        russian: HashMap::new(),
    };
    for &(key, words) in SYNONYMS {
        for word in words.split_whitespace().chain(std::iter::once(key)) {
            if let std::collections::hash_map::Entry::Vacant(entry) = index.words.entry(word) {
                entry.insert(words);
                index.ordered.push((word, words));
            }
        }
        for word in words.split_whitespace().filter(|word| has_cyrillic(word)) {
            index.russian.entry(ru_stem(word)).or_insert(words);
        }
    }
    index
}

pub(super) fn synonyms(token: &str) -> Option<&'static str> {
    let vocabulary = VOCABULARY.get_or_init(vocabulary);
    let key = token.replace('-', "");
    let len = key.chars().count();
    vocabulary
        .words
        .get(key.as_str())
        .copied()
        .or_else(|| vocabulary.russian.get(ru_stem(&key)).copied())
        .or_else(|| {
            vocabulary
                .ordered
                .iter()
                .find(|(word, _)| {
                    len >= 4 && word.chars().take(4).count() == 4 && within_one_edit(&key, word)
                })
                .map(|&(_, synonyms)| synonyms)
        })
        .or_else(|| {
            vocabulary
                .ordered
                .iter()
                .filter(|(word, _)| {
                    len >= 3
                        && word.starts_with(&key)
                        && (1..=4).contains(&(word.chars().count() - len))
                })
                .min_by_key(|(word, _)| word.chars().count())
                .map(|&(_, synonyms)| synonyms)
        })
}
