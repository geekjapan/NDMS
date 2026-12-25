// SPDX-License-Identifier: AGPL-3.0-only

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::io::Read;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::{AssistantError, Cancellation};

const EXCERPTS: &str = include_str!("../manual/nota-features.md");
const MANUAL: &[u8] = include_bytes!("../manual/manual-index.json.gz");
const MAX_QUERY_BYTES: usize = 512;
const MAX_QUERY_TERMS: usize = 32;
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
const MAX_EXCERPT_BYTES: usize = 2048;
const MAX_HITS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ManualHit {
    pub title: &'static str,
    pub source: &'static str,
    pub excerpt: &'static str,
}

struct Entry {
    title: String,
    source: String,
    excerpt: String,
    searchable_title: String,
    keywords: &'static str,
    body: String,
    language: String,
}

#[derive(Deserialize)]
struct Manual {
    format: u32,
    sections: Vec<Section>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    lang: String,
    page: String,
    page_title: String,
    heading: String,
    slug: String,
    markdown: String,
}

static INDEX: OnceLock<Vec<Entry>> = OnceLock::new();

/// Search bundled Nota manuals. No model, project access or network is involved.
pub fn search_manual(
    query: &str,
    limit: usize,
    cancel: &Cancellation,
) -> Result<Vec<ManualHit>, AssistantError> {
    cancel.check()?;
    if query.len() > MAX_QUERY_BYTES || limit > MAX_HITS {
        return Err(AssistantError::Limit("manual query or result count"));
    }
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Err(AssistantError::Empty);
    }
    let words: BTreeSet<_> = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| {
            word.len() >= 2
                && !matches!(
                    *word,
                    "how"
                        | "do"
                        | "to"
                        | "in"
                        | "the"
                        | "a"
                        | "i"
                        | "can"
                        | "my"
                        | "as"
                        | "of"
                        | "is"
                )
        })
        .collect();
    if words.len() > MAX_QUERY_TERMS {
        return Err(AssistantError::Limit("too many manual search terms"));
    }
    let language = if query
        .chars()
        .any(|character| ('\u{0400}'..='\u{04ff}').contains(&character))
    {
        "ru"
    } else {
        "en"
    };
    let mut matches = Vec::new();
    for entry in INDEX.get_or_init(build_index) {
        cancel.check()?;
        let mut score = 0;
        let mut matched = 0;
        for &word in &words {
            let mut weight = if entry.searchable_title.contains(word) {
                5
            } else if entry.body.contains(word) {
                1
            } else {
                0
            };
            if entry
                .keywords
                .split_whitespace()
                .any(|keyword| keyword == word || (!keyword.is_ascii() && word.contains(keyword)))
            {
                weight += 8;
            }
            if weight > 0 {
                score += weight;
                matched += 1;
            }
        }
        let required = if words.len() >= 3 { 2 } else { 1 };
        if matched >= required {
            score += u32::from(entry.language == language) * 2;
            matches.push((score, entry));
        }
    }
    matches.sort_by_key(|entry| Reverse(entry.0));
    matches.truncate(limit);
    Ok(matches
        .into_iter()
        .map(|(_, entry)| ManualHit {
            title: &entry.title,
            source: &entry.source,
            excerpt: &entry.excerpt,
        })
        .collect())
}

fn build_index() -> Vec<Entry> {
    let mut entries: Vec<_> = EXCERPTS
        .split("\n## ")
        .skip(1)
        .map(|block| {
            let mut fields = block.splitn(4, '\n');
            let title = fields.next().unwrap();
            let source = fields.next().unwrap();
            let keywords = fields.next().unwrap();
            let excerpt = fields.next().unwrap();
            entry(
                title.to_owned(),
                source.to_owned(),
                keywords,
                excerpt,
                "en".into(),
            )
        })
        .collect();
    let mut bundled = flate2::read::GzDecoder::new(MANUAL).take(MAX_INDEX_BYTES as u64 + 1);
    let mut bytes = Vec::new();
    if bundled.read_to_end(&mut bytes).is_ok()
        && bytes.len() <= MAX_INDEX_BYTES
        && let Ok(manual) = serde_json::from_slice::<Manual>(&bytes)
        && manual.format == 1
    {
        entries.extend(manual.sections.into_iter().filter_map(|section| {
            if section.markdown.trim().is_empty() {
                return None;
            }
            let locale = if section.lang == "en" {
                String::new()
            } else {
                format!("{}/", section.lang)
            };
            let anchor = if section.slug.is_empty() {
                String::new()
            } else {
                format!("#{}", section.slug)
            };
            let page = section.page.trim_matches('/');
            let slash = if page.is_empty() { "" } else { "/" };
            let source =
                format!("https://nota-daw.github.io/nota-docs/{locale}{page}{slash}{anchor}");
            let title = if section.heading.is_empty() {
                section.page_title
            } else {
                format!("{} · {}", section.page_title, section.heading)
            };
            let keywords = if page == "devices/midi-effects/arp" {
                "arpeggiator arp アルペジエーター"
            } else {
                ""
            };
            Some(entry(
                title,
                source,
                keywords,
                &section.markdown,
                section.lang,
            ))
        }));
    }
    entries
}

fn entry(
    title: String,
    source: String,
    keywords: &'static str,
    markdown: &str,
    language: String,
) -> Entry {
    let markdown = markdown.trim();
    let end = markdown.floor_char_boundary(MAX_EXCERPT_BYTES.min(markdown.len()));
    Entry {
        searchable_title: title.to_lowercase(),
        title,
        source,
        keywords,
        body: markdown.to_lowercase(),
        excerpt: markdown[..end].to_owned(),
        language,
    }
}
