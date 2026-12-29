// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ToolSelector, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashSet;

use super::{bm25::Bm25, text::words};
use crate::{Cancellation, Mode};
use serde_json::Value;

const FILLER: &str =
    "please can could would you me my i want need let make do it this that the a an
    пожалуйста можешь можно мне мой моя мои я хочу нужно надо сделай сделать это этот эту";

#[derive(Clone, Debug)]
pub struct ToolDescriptor {
    pub name: String,
    pub group: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
}

impl ToolDescriptor {
    pub fn allowed(&self, mode: Mode) -> bool {
        !matches!(self.name.as_str(), "undo" | "redo" | "switch_version")
            && (self.read_only || mode == Mode::Act)
    }
}

pub struct ToolSelector {
    tools: Vec<ToolDescriptor>,
    index: Bm25,
}

fn name_words(name: &str) -> String {
    name.split('_')
        .flat_map(|word| {
            let root = word.strip_prefix("re").filter(|_| word.len() > 5);
            std::iter::once(word).chain(root)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn expand(query: &str) -> String {
    let lower = query.to_lowercase();
    let mut query = lower.clone();
    for word in words(&lower) {
        let extra = match word {
            "delete" | "erase" | "drop" | "удали" | "удалить" | "убери" | "убрать" => {
                "remove"
            }
            "create" | "make" | "write" | "compose" | "new" | "insert" | "put" | "добавь"
            | "добавить" | "создай" | "создать" | "сделай" | "сделать" | "напиши" => {
                "add"
            }
            "call" | "title" | "label" | "назови" => "name",
            "louder" | "quieter" | "loudness" | "level" | "gain" | "громкость" | "громче"
            | "тише" => "volume",
            "silence" | "заглуши" | "выключи" | "замьють" => "mute",
            "bpm" | "speed" | "темп" => "tempo",
            "copy" | "clone" => "duplicate",
            "start" | "begin" | "играй" => "play",
            "halt" | "стоп" => "stop",
            "colour" => "color",
            "loop" | "beat" | "groove" | "melody" | "bassline" | "riff" | "chord" | "chords"
            | "progression" | "луп" | "бит" | "грув" | "мелодию" | "басовую" | "аккорды" => {
                "midi clip notes"
            }
            "новую" => "add new",
            "переименуй" | "переименовать" => "rename",
            "дорожку" | "дорожка" | "дорожки" | "трек" => "track",
            "аудиодорожку" => "audio track",
            "эффект" => "effect device",
            "ревербер" => "reverb",
            "панораму" => "pan",
            "паттерн" => "pattern midi clip notes",
            "соло" => "solo",
            "клип" => "clip",
            "ноты" => "notes",
            "запись" => "record",
            _ => continue,
        };
        query.push(' ');
        query.push_str(extra);
    }
    if lower.contains("get rid") {
        query.push_str(" remove");
    }
    query
}

impl ToolSelector {
    pub fn new(tools: Vec<ToolDescriptor>) -> Self {
        let mut index = Bm25::default();
        for (i, tool) in tools.iter().enumerate() {
            let mut body = tool.description.clone();
            if let Some(properties) = tool.schema["properties"].as_object() {
                for (name, param) in properties {
                    body.push(' ');
                    body.push_str(name);
                    if let Some(description) = param["description"].as_str() {
                        body.push(' ');
                        body.push_str(description);
                    }
                }
            }
            index.add_fields(
                i,
                &[
                    (&name_words(&tool.name), 3., true),
                    (&tool.group, 2., false),
                    (&body, 1., false),
                ],
            );
        }
        index.seal();
        Self { tools, index }
    }

    /// Whether this is one of the built-in tools.
    pub fn contains(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name == name)
    }

    /// The owner supplies a fresh list of approved publications for each request.
    pub fn rank<'a>(
        &'a self,
        query: &str,
        mode: Mode,
        take: usize,
        user: &'a [ToolDescriptor],
    ) -> Vec<&'a ToolDescriptor> {
        if take == 0 {
            return Vec::new();
        }
        let query = expand(query);
        let cancel = Cancellation::default();
        let terms = self
            .index
            .query_terms(&query, FILLER, &cancel)
            .expect("uncancelled search");
        let mut hits = self
            .index
            .score_words(&terms, &cancel)
            .expect("uncancelled search");
        hits.retain(|hit| self.tools[hit.ordinal].allowed(mode));
        let mut picked = HashSet::new();
        for (index, (term, weight)) in terms.iter().enumerate() {
            if picked.len() >= take.div_ceil(2) {
                break;
            }
            if *weight < 1. {
                continue;
            }
            let mut matches = hits
                .iter()
                .filter(|hit| hit.full_matches.contains(&index) && !picked.contains(&hit.ordinal));
            let best = matches
                .clone()
                .find(|hit| self.index.named_by(hit.ordinal, term))
                .or_else(|| matches.next());
            if let Some(best) = best {
                picked.insert(best.ordinal);
            }
        }
        for hit in &hits {
            if picked.len() >= take {
                break;
            }
            picked.insert(hit.ordinal);
        }
        let mut result = rank_user(&query, mode, (take / 3).max(1), user);
        result.extend(
            hits.into_iter()
                .filter(|hit| picked.contains(&hit.ordinal))
                .map(|hit| &self.tools[hit.ordinal]),
        );
        result
    }

    pub fn pick<'a>(
        &'a self,
        request: &str,
        previous: Option<&str>,
        mode: Mode,
        pinned: &[&str],
        user: &'a [ToolDescriptor],
    ) -> Vec<&'a ToolDescriptor> {
        let query = format!("{request}\n{}", previous.unwrap_or_default());
        let fixed = ["get_overview", "search_skills", "get_skill"]
            .into_iter()
            .chain(pinned.iter().copied())
            .filter_map(|name| {
                self.tools
                    .iter()
                    .chain(user)
                    .find(|tool| tool.name == name && tool.allowed(mode))
            });
        let mut seen = HashSet::new();
        fixed
            .chain(self.rank(&query, mode, 12, user))
            .filter(|tool| seen.insert(tool.name.as_str()))
            .collect()
    }
}

fn rank_user<'a>(
    query: &str,
    mode: Mode,
    take: usize,
    user: &'a [ToolDescriptor],
) -> Vec<&'a ToolDescriptor> {
    let terms: HashSet<_> = words(query)
        .filter(|w| w.chars().count() > 2 && !FILLER.split_whitespace().any(|f| f == *w))
        .collect();
    let mut ranked = Vec::new();
    for tool in user.iter().filter(|t| t.allowed(mode)) {
        let name = name_words(&tool.name).to_lowercase();
        let description = tool.description.to_lowercase();
        let unique: HashSet<_> = words(&description).collect();
        let score = 2 * words(&name).filter(|w| terms.contains(w)).count()
            + unique.intersection(&terms).count();
        if score > 0 {
            ranked.push((score, tool));
        }
    }
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    ranked
        .into_iter()
        .take(take)
        .map(|(_, tool)| tool)
        .collect()
}
