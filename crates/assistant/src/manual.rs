// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod bm25;
mod selector;
pub use selector::{ToolDescriptor, ToolSelector};
mod text;
mod vocabulary;

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::io::Read;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::{AssistantError, Cancellation};

use self::bm25::{Bm25, WordHit};
use self::text::{flip_layout, has_cyrillic};

const EXCERPTS: &str = include_str!("../manual/nota-features.md");
const MANUAL: &[u8] = include_bytes!("../manual/manual-index.json.gz");
const MAX_QUERY_BYTES: usize = 512;
const MAX_QUERY_TERMS: usize = 32;
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;
const MAX_EXCERPT_BYTES: usize = 2048;
const MAX_HITS: usize = 12;
const MIN_COVERAGE: f64 = 0.5;
const MIN_COSINE: f64 = 0.83;
const RRF: f64 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ManualHit {
    pub title: &'static str,
    pub source: &'static str,
    pub excerpt: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct ManualStep {
    pub anchor: String,
    pub text: String,
}

#[derive(Clone, Copy)]
pub struct ManualTopic {
    pub hit: ManualHit,
    /// The section's own name: `language/page#slug`.
    pub reference: &'static str,
    pub markdown: &'static str,
    pub steps: &'static [ManualStep],
}

#[derive(Deserialize)]
struct Manual {
    format: u32,
    sections: Vec<Section>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    id: String,
    lang: String,
    page: String,
    page_title: String,
    heading: String,
    slug: String,
    markdown: String,
    twin: Option<String>,
    #[serde(default)]
    steps: Vec<ManualStep>,
}

struct SearchIndex {
    hits: Vec<(String, String)>,
    languages: Vec<(&'static str, Bm25)>,
}

type VectorInputs<'a> = (&'a [f32; 384], &'a [[f32; 384]]);

static SECTIONS: OnceLock<Vec<Section>> = OnceLock::new();
static INDEX: OnceLock<SearchIndex> = OnceLock::new();
static LOCAL_EXCERPTS: OnceLock<Vec<LocalExcerpt>> = OnceLock::new();

/// Resolve a search source or an internal manual link to bundled content.
pub fn manual_topic(reference: &str) -> Option<ManualTopic> {
    let sections = SECTIONS.get_or_init(load_sections);
    let index = INDEX.get_or_init(|| build_index(sections));
    let ordinal = if let Some(id) = reference.strip_prefix("nota-manual:") {
        let id = match id.split_once('/') {
            Some((lang, _)) if language_code(lang).is_some() => id.to_owned(),
            _ => format!("en/{id}"),
        };
        let (page, fragment) = id.split_once('#').unwrap_or((&id, ""));
        let (lang, page) = page.split_once('/')?;
        sections
            .iter()
            .position(|s| s.lang == lang && s.page == page && s.slug == fragment)
            .or_else(|| {
                sections
                    .iter()
                    .position(|s| s.lang == lang && s.page == page)
            })
            .or_else(|| {
                sections
                    .iter()
                    .position(|s| s.lang == "en" && s.page == page && s.slug == fragment)
                    .or_else(|| {
                        sections
                            .iter()
                            .position(|s| s.lang == "en" && s.page == page)
                    })
            })?
    } else {
        index.hits.iter().position(|(_, url)| url == reference)?
    };
    let section = &sections[ordinal];
    let (title, source) = &index.hits[ordinal];
    Some(ManualTopic {
        hit: ManualHit {
            title,
            source,
            excerpt: excerpt(&section.markdown),
        },
        reference: &section.id,
        markdown: &section.markdown,
        steps: &section.steps,
    })
}

/// The manual home offered when the question has no matching sections.
pub fn manual_home(query: &str, ui_language: &str) -> String {
    let sections = SECTIONS.get_or_init(load_sections);
    let index = INDEX.get_or_init(|| build_index(sections));
    let language = index.answer_language(query, ui_language).unwrap_or("en");
    format!("nota-manual:{language}/")
}

/// Search bundled Nota manuals without a model or an explicit interface language.
pub fn search_manual(
    query: &str,
    limit: usize,
    cancel: &Cancellation,
) -> Result<Vec<ManualHit>, AssistantError> {
    search(query, "", limit, cancel, None)
}

/// Search bundled manuals in the question's script and the requested interface language.
pub fn search_manual_in_language(
    query: &str,
    ui_language: &str,
    limit: usize,
    cancel: &Cancellation,
) -> Result<Vec<ManualHit>, AssistantError> {
    search(query, ui_language, limit, cancel, None)
}

/// The unprefixed model inputs in bundled v1 section order.
pub fn manual_passages() -> Vec<String> {
    SECTIONS
        .get_or_init(load_sections)
        .iter()
        .map(|section| {
            let heading = if section.heading.is_empty() {
                String::new()
            } else {
                format!(" — {}", section.heading)
            };
            format!("{}{heading}. {}", section.page_title, section.markdown)
        })
        .collect()
}

/// Fuse word search with normalized vectors. Each row must follow [manual_passages] order.
pub fn search_manual_with_vectors(
    query: &str,
    limit: usize,
    cancel: &Cancellation,
    question: &[f32; 384],
    sections: &[[f32; 384]],
) -> Result<Vec<ManualHit>, AssistantError> {
    search_manual_with_vectors_in_language(query, "", limit, cancel, question, sections)
}

/// Rank the same language's sections as [search_manual_in_language] with local vectors.
pub fn search_manual_with_vectors_in_language(
    query: &str,
    ui_language: &str,
    limit: usize,
    cancel: &Cancellation,
    question: &[f32; 384],
    sections: &[[f32; 384]],
) -> Result<Vec<ManualHit>, AssistantError> {
    search(
        query,
        ui_language,
        limit,
        cancel,
        Some((question, sections)),
    )
}

/// A UTF-8 prefix that fits the same byte and word limits as [search_manual].
pub fn manual_query_prefix(input: &str) -> &str {
    let prefix = &input[..input.floor_char_boundary(MAX_QUERY_BYTES.min(input.len()))];
    &prefix[..query_term_limit(prefix)]
}

fn legacy_terms(query: &str) -> impl Iterator<Item = (usize, String)> {
    let mut start = 0;
    query
        .match_indices(|c: char| !c.is_alphanumeric())
        .chain(std::iter::once((query.len(), "")))
        .filter_map(move |(end, separator)| {
            let offset = start;
            let word = query[start..end].to_lowercase();
            start = end + separator.len();
            (word.len() >= 2
                && !matches!(
                    word.as_str(),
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
                ))
            .then_some((offset, word))
        })
}

fn query_term_limit(query: &str) -> usize {
    let mut words = BTreeSet::new();
    for (offset, word) in legacy_terms(query) {
        words.insert(word);
        if words.len() > MAX_QUERY_TERMS {
            return offset;
        }
    }
    query.len()
}

fn search(
    query: &str,
    ui_language: &str,
    limit: usize,
    cancel: &Cancellation,
    vectors: Option<VectorInputs<'_>>,
) -> Result<Vec<ManualHit>, AssistantError> {
    cancel.check()?;
    if query.len() > MAX_QUERY_BYTES || limit > MAX_HITS {
        return Err(AssistantError::Limit("manual query or result count"));
    }
    let query = query.trim();
    if query.is_empty() {
        return Err(AssistantError::Empty);
    }
    if query_term_limit(query) < query.len() {
        return Err(AssistantError::Limit("too many manual search terms"));
    }

    let sections = SECTIONS.get_or_init(load_sections);
    cancel.check()?;
    if let Some((question, rows)) = vectors {
        validate_vectors(sections.len(), question, rows, cancel)?;
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let index = INDEX.get_or_init(|| build_index(sections));
    let mut hits = Vec::new();
    let mut language = "en";
    if let Some((lang, mut words)) = index.words(query, ui_language, cancel)? {
        language = lang;
        let ordinals = if let Some((question, rows)) = vectors {
            fuse(
                &words,
                index.language(lang).unwrap(),
                question,
                rows,
                cancel,
            )?
        } else {
            words
                .drain(..)
                .filter(|hit| hit.coverage >= MIN_COVERAGE)
                .map(|hit| hit.ordinal)
                .collect()
        };
        hits.extend(ordinals.into_iter().take(limit).map(|ordinal| {
            let (title, source) = &index.hits[ordinal];
            ManualHit {
                title,
                source,
                excerpt: excerpt(&sections[ordinal].markdown),
            }
        }));
    }

    if language == "en" {
        let local = local_matches(query, hits.is_empty(), cancel)?;
        hits.splice(..0, local);
    }
    hits.truncate(limit);
    cancel.check()?;
    Ok(hits)
}

fn validate_vectors(
    section_count: usize,
    question: &[f32; 384],
    rows: &[[f32; 384]],
    cancel: &Cancellation,
) -> Result<(), AssistantError> {
    if section_count == 0 || rows.len() != section_count || !question.iter().all(|x| x.is_finite())
    {
        return Err(AssistantError::InvalidModelResponse);
    }
    for row in rows {
        cancel.check()?;
        if !row.iter().all(|x| x.is_finite()) {
            return Err(AssistantError::InvalidModelResponse);
        }
    }
    Ok(())
}

fn fuse(
    words: &[WordHit],
    language: &Bm25,
    question: &[f32; 384],
    rows: &[[f32; 384]],
    cancel: &Cancellation,
) -> Result<Vec<usize>, AssistantError> {
    let mut semantic = Vec::with_capacity(language.ordinals.len());
    let mut cosines = vec![0.0; rows.len()];
    for &ordinal in &language.ordinals {
        cancel.check()?;
        let cosine: f64 = question
            .iter()
            .zip(&rows[ordinal])
            .map(|(a, b)| {
                // e5 rows are unit vectors. Use a wider product only if untrusted inputs overflow f32.
                let product = a * b;
                if product.is_finite() {
                    f64::from(product)
                } else {
                    f64::from(*a) * f64::from(*b)
                }
            })
            .sum();
        cosines[ordinal] = cosine;
        semantic.push(ordinal);
    }
    semantic.sort_by(|&a, &b| cosines[b].total_cmp(&cosines[a]));

    let mut fused = Vec::new();
    let mut positions = HashMap::new();
    let reciprocal_rank = |rank: usize| 1.0 / (RRF + rank as f64 + 1.0);
    for (rank, hit) in words.iter().enumerate() {
        positions.insert(hit.ordinal, rank);
        let answer = hit.coverage >= MIN_COVERAGE || cosines[hit.ordinal] >= MIN_COSINE;
        fused.push((hit.ordinal, reciprocal_rank(rank), answer));
    }
    for (rank, ordinal) in semantic.into_iter().take(50).enumerate() {
        let cosine = cosines[ordinal];
        if cosine < MIN_COSINE - 0.08 {
            break;
        }
        if let Some(&position) = positions.get(&ordinal) {
            fused[position].1 += reciprocal_rank(rank);
        } else {
            fused.push((ordinal, reciprocal_rank(rank), cosine >= MIN_COSINE));
        }
    }
    fused.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(fused
        .into_iter()
        .filter_map(|(ordinal, _, answer)| answer.then_some(ordinal))
        .collect())
}

impl SearchIndex {
    fn language(&self, language: &str) -> Option<&Bm25> {
        self.languages
            .iter()
            .find(|&&(lang, _)| lang == language)
            .map(|(_, index)| index)
    }

    fn answer_language(&self, question: &str, ui_language: &str) -> Option<&'static str> {
        let cyrillic = has_cyrillic(question);
        if cyrillic && self.language("ru").is_some() {
            return Some("ru");
        }
        let ui = ui_language
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let ui_cyrillic = matches!(ui.as_str(), "ru" | "uk" | "be" | "bg" | "sr");
        if ui != "en"
            && cyrillic == ui_cyrillic
            && let Some(&(lang, _)) = self.languages.iter().find(|&&(lang, _)| lang == ui)
        {
            return Some(lang);
        }
        if self.language("en").is_some() {
            return Some("en");
        }
        self.languages.first().map(|&(lang, _)| lang)
    }

    fn words(
        &self,
        query: &str,
        ui_language: &str,
        cancel: &Cancellation,
    ) -> Result<Option<(&'static str, Vec<WordHit>)>, AssistantError> {
        let Some(language) = self.answer_language(query, ui_language) else {
            return Ok(None);
        };
        let hits = self.language(language).unwrap().search(query, cancel)?;
        // English and French share a script. Respect explicit UI choices, but allow
        // an unambiguous French match when no interface language was supplied.
        if ui_language.is_empty()
            && language == "en"
            && !hits.iter().any(|hit| hit.coverage >= MIN_COVERAGE)
            && let Some(french) = self.language("fr")
        {
            let alternate = french.search(query, cancel)?;
            if alternate.iter().any(|hit| hit.coverage >= MIN_COVERAGE) {
                return Ok(Some(("fr", alternate)));
            }
        }
        if hits.is_empty() {
            let flipped = flip_layout(query);
            if let Some(other) = self.answer_language(&flipped, ui_language) {
                let alternate = self.language(other).unwrap().search(&flipped, cancel)?;
                if !alternate.is_empty() {
                    return Ok(Some((other, alternate)));
                }
            }
        }
        Ok(Some((language, hits)))
    }
}

fn load_sections() -> Vec<Section> {
    let mut bundled = flate2::read::GzDecoder::new(MANUAL).take(MAX_INDEX_BYTES as u64 + 1);
    let mut bytes = Vec::new();
    if bundled.read_to_end(&mut bytes).is_err() || bytes.len() > MAX_INDEX_BYTES {
        return Vec::new();
    }
    let Ok(manual) = serde_json::from_slice::<Manual>(&bytes) else {
        return Vec::new();
    };
    let sections = manual.sections;
    if manual.format != 1 || !valid_sections(&sections) {
        return Vec::new();
    }
    sections
}

fn valid_sections(sections: &[Section]) -> bool {
    let mut ids = HashSet::new();
    let valid = sections.iter().all(|s| {
        let suffix = if s.slug.is_empty() {
            String::new()
        } else {
            format!("#{}", s.slug)
        };
        language_code(&s.lang).is_some()
            && (s.page.is_empty()
                || s.page.split('/').all(|segment| {
                    !segment.is_empty()
                        && segment
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                }))
            && s.slug.chars().all(|c| c.is_alphanumeric() || c == '-')
            && s.id == format!("{}/{}{suffix}", s.lang, s.page)
            && ids.insert(s.id.as_str())
            && !s.markdown.trim().is_empty()
            && !s.page_title.trim().is_empty()
            && s.page_title.len() + s.heading.len() <= MAX_EXCERPT_BYTES
    });
    valid
        && sections.iter().all(|s| {
            s.lang == "en"
                || s.twin
                    .as_deref()
                    .is_some_and(|twin| twin.starts_with("en/") && ids.contains(twin))
        })
}

fn language_code(language: &str) -> Option<&'static str> {
    match language {
        "en" => Some("en"),
        "fr" => Some("fr"),
        "ru" => Some("ru"),
        _ => None,
    }
}

fn build_index(sections: &[Section]) -> SearchIndex {
    let mut languages: Vec<(&str, Bm25)> = Vec::new();
    let mut hits = Vec::with_capacity(sections.len());
    for (ordinal, s) in sections.iter().enumerate() {
        let language = language_code(&s.lang).unwrap();
        if !languages.iter().any(|&(lang, _)| lang == language) {
            languages.push((language, Bm25::default()));
        }
        let i = languages
            .iter_mut()
            .find(|(lang, _)| *lang == language)
            .unwrap();
        i.1.add(ordinal, &s.page_title, &s.heading, &s.markdown);
        let title = if s.heading.is_empty() {
            s.page_title.clone()
        } else {
            format!("{} › {}", s.page_title, s.heading)
        };
        hits.push((title, section_url(s)));
    }
    for (_, index) in &mut languages {
        index.seal();
    }
    SearchIndex { hits, languages }
}

fn section_url(section: &Section) -> String {
    let mut url = "https://nota-daw.github.io/nota-docs/".to_owned();
    if section.lang != "en" {
        url.push_str(&section.lang);
        url.push('/');
    }
    if !section.page.is_empty() {
        url.push_str(&section.page);
        url.push('/');
    }
    if !section.slug.is_empty() {
        url.push('#');
        for byte in section.slug.bytes() {
            if byte.is_ascii_alphanumeric() || byte == b'-' {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}").unwrap();
            }
        }
    }
    url
}

fn excerpt(markdown: &str) -> &str {
    let markdown = markdown.trim();
    &markdown[..markdown.floor_char_boundary(MAX_EXCERPT_BYTES.min(markdown.len()))]
}

struct LocalExcerpt {
    hit: ManualHit,
    keywords: &'static str,
    title: String,
    body: String,
}

fn local_excerpts() -> Vec<LocalExcerpt> {
    EXCERPTS
        .split("\n## ")
        .skip(1)
        .filter_map(|block| {
            let mut fields = block.splitn(4, '\n');
            let (title, source, keywords, body) = (
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            );
            Some(LocalExcerpt {
                hit: ManualHit {
                    title,
                    source,
                    excerpt: excerpt(body),
                },
                keywords,
                title: title.to_lowercase(),
                body: body.to_lowercase(),
            })
        })
        .collect()
}

fn local_matches(
    query: &str,
    fallback: bool,
    cancel: &Cancellation,
) -> Result<Vec<ManualHit>, AssistantError> {
    let words: BTreeSet<_> = legacy_terms(query).map(|(_, word)| word).collect();
    let required = if fallback {
        if words.len() >= 3 { 2 } else { 1 }
    } else {
        words.len()
    };
    let mut hits = Vec::new();
    for local in LOCAL_EXCERPTS.get_or_init(local_excerpts) {
        cancel.check()?;
        let mut score = 0;
        let mut matched = 0;
        let mut named = false;
        for word in &words {
            let keyword = local
                .keywords
                .split_whitespace()
                .any(|keyword| word == keyword || (!keyword.is_ascii() && word.contains(keyword)));
            let weight = if local.title.contains(word) {
                5
            } else if local.body.contains(word) {
                1
            } else {
                0
            } + if keyword { 8 } else { 0 };
            named |= keyword;
            if weight > 0 {
                score += weight;
                matched += 1;
            }
        }
        if score > 0 && (fallback || named) && matched >= required {
            hits.push((score, local.hit));
        }
    }
    hits.sort_by_key(|(score, _)| Reverse(*score));
    Ok(hits.into_iter().map(|(_, hit)| hit).collect())
}

#[cfg(test)]
mod tests;
