// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota GroundedPrompt, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Answers grounded in the manual. The best sections go to the model numbered `[1]` to `[4]`.
//! In the reply those numbers become links to the sections, and nothing else stays a link.

use crate::{ManualHit, Mode, manual_topic};

mod skills;
pub use skills::{SkillNote, skill_text};

const MAX_SECTIONS: usize = 4;
const MAX_CHARS: usize = 3000;
const SCHEMES: &[&str] = &[
    "https:",
    "http:",
    "nota-manual:",
    "nota:",
    "file:",
    "ftp:",
    "mailto:",
];

/// The manual sections one request may cite, and the skills it works from.
#[derive(Clone, Debug, Default)]
pub struct Grounding {
    sections: Vec<ManualHit>,
    skills: String,
}

impl Grounding {
    /// Take the best hits in order, up to four sections and 3000 characters.
    pub fn new(hits: &[ManualHit]) -> Self {
        let mut sections = Vec::new();
        let mut chars = 0;
        for hit in hits.iter().take(MAX_SECTIONS) {
            let size = hit.excerpt.chars().count();
            if !sections.is_empty() && chars + size > MAX_CHARS {
                break;
            }
            chars += size;
            sections.push(*hit);
        }
        Self {
            sections,
            skills: String::new(),
        }
    }

    /// Put the text of [`skill_text`] into the instructions.
    pub fn attach(&mut self, skills: String) {
        self.skills = skills;
    }

    /// The instructions for one request. `tools` is the chat's mode when tools are offered.
    pub fn instructions(&self, tools: Option<Mode>) -> String {
        let mut text = String::from(
            "You are the Assistant inside NDMS, a music production app (a DAW) based on Nota. ",
        );
        match tools {
            None => {
                text.push_str(
                    "Answer the user's question using only the numbered sections of the Nota user manual ",
                );
                text.push_str(if self.skills.is_empty() {
                    "below. "
                } else {
                    "and the skills below. "
                });
                text.push_str(
                    "Reply in the language of the user's question. Be brief and practical; use Markdown. \
                     Cite the sections you used as [1], [2] right after the sentence they support. \
                     Never invent menus, buttons, settings, shortcuts or features that the sections don't mention, \
                     and don't write links or URLs. ",
                );
                text.push_str(if self.sections.is_empty() && !self.skills.is_empty() {
                    ""
                } else if self.sections.is_empty() {
                    "\n\nNo section of the manual matches this question. Say briefly that the manual doesn't cover it \
                     and suggest rephrasing; don't answer from general knowledge."
                } else {
                    "If the sections don't answer the question, say that the manual doesn't cover it."
                });
            }
            Some(mode) => {
                text.push_str("You can see the user's open project through the tools offered");
                text.push_str(if mode == Mode::Act {
                    " and propose changes to it through them. The user reviews every change. "
                } else {
                    ". "
                });
                text.push_str(
                    "Use them: look before acting (get_overview lists the tracks, devices and clips with their ids), \
                     use the ids the tools return, and call one tool at a time when a call needs an earlier result. \
                     When no offered tool fits, call find_tools with English keywords to find more. ",
                );
                if mode == Mode::Act {
                    text.push_str(
                        "Music (a beat, loop, bassline, melody, chords) is notes in a MIDI clip: put a clip on an \
                         instrument track (add_midi_clip) and write the notes into it (add_notes). ",
                    );
                }
                text.push_str(if self.skills.is_empty() {
                    "Nota has skills: notes on how to make each genre, how to mix and master, and how to set each \
                     device. Before writing music in a style, mixing or shaping a sound, call search_skills with \
                     English words, read the match with get_skill, and work from it. "
                } else {
                    "Work from the skills below: they are Nota's notes for this request. "
                });
                text.push_str("Facts about the project come only from tool results. ");
                text.push_str(if mode == Mode::Ask {
                    "This chat is in Ask mode: you can only read the project. When the user wants a change, explain \
                     step by step how to do it, and say that switching the chat to Act lets you propose it. "
                } else {
                    "When you have done what was asked, say in a sentence or two what changed. If a tool reports an \
                     error, fix the call or explain the problem. "
                });
                text.push_str(
                    "For questions on how the app works, use the numbered manual sections below and cite them as [1], \
                     [2]; never invent menus, buttons, settings, shortcuts or features, and don't write links or URLs. \
                     Reply in the language of the user's message. Be brief; use Markdown.",
                );
            }
        }
        text.push_str(&self.skills);
        if !self.sections.is_empty() {
            text.push_str("\n\n# Manual sections\n");
        }
        for (index, section) in self.sections.iter().enumerate() {
            text.push_str(&format!(
                "\n[{}] {}\n\n{}\n",
                index + 1,
                section.title,
                section.excerpt.trim_end()
            ));
        }
        text
    }

    /// The reply as shown: `[k]` links to section k, a last line names the cited sections, and
    /// links, images and HTML the model wrote show as plain text.
    pub fn cite(&self, reply: &str) -> String {
        let mut cited = Vec::new();
        let mut text = String::with_capacity(reply.len());
        let mut fence: Option<&str> = None;
        for line in reply.lines() {
            let start = line.trim_start();
            match fence {
                Some(open) => {
                    if start.starts_with(open) {
                        fence = None;
                    }
                    text.push_str(line);
                }
                None => {
                    fence = ["```", "~~~"]
                        .into_iter()
                        .find(|mark| start.starts_with(mark));
                    if fence.is_some() {
                        text.push_str(line);
                    } else {
                        self.line(line, &mut text, &mut cited);
                    }
                }
            }
            text.push('\n');
        }
        text.truncate(text.trim_end().len());
        if !cited.is_empty() {
            if fence.is_some() {
                text.push_str("\n```");
            }
            text.push_str("\n\nSources: ");
            for (position, &index) in cited.iter().enumerate() {
                let section = &self.sections[index];
                let title = section.title.replace(['[', ']'], "");
                text.push_str(if position == 0 { "" } else { " · " });
                text.push_str(&format!("[{title}]({})", section.source));
            }
        }
        text
    }

    /// The sections whose steps the app can point at, for a reply as [`Self::cite`] shows it. A
    /// reply that cites nothing offers every section it could have used, unless it is about the
    /// project.
    pub fn guides(&self, shown: &str, only_cited: bool) -> Vec<String> {
        let sections = self.sections.iter().map(|section| section.source);
        let (cited, rest): (Vec<_>, Vec<_>) =
            sections.partition(|source| shown.contains(&format!("]({source})")));
        let offered = if cited.is_empty() && !only_cited {
            rest
        } else {
            cited
        };
        let steps =
            |source: &&str| manual_topic(source).is_some_and(|topic| !topic.steps.is_empty());
        offered
            .into_iter()
            .filter(steps)
            .map(str::to_owned)
            .collect()
    }

    fn line(&self, line: &str, out: &mut String, cited: &mut Vec<usize>) {
        if definition(line) {
            out.push('\\');
            out.push_str(line.trim_start());
            return;
        }
        let mut rest = line;
        let mut before = ' ';
        while let Some(next) = rest.chars().next() {
            let taken = match next {
                '`' => code_span(rest).inspect(|&length| out.push_str(&rest[..length])),
                '\\' => {
                    let length = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                    out.push_str(&rest[..length]);
                    Some(length)
                }
                '!' if rest[1..].starts_with('[') => labelled(&rest[1..]).map(|(label, length)| {
                    plain(label, out);
                    1 + length
                }),
                '[' => self.citation(rest, out, cited).or_else(|| {
                    labelled(rest).map(|(label, length)| {
                        plain(label, out);
                        length
                    })
                }),
                '<' => autolink(rest)
                    .inspect(|&length| {
                        out.push_str(&format!("`{}`", &rest[1..length - 1]));
                    })
                    .or_else(|| {
                        let tag = rest[1..].starts_with(|c: char| {
                            c.is_ascii_alphabetic() || matches!(c, '/' | '!')
                        });
                        tag.then(|| {
                            out.push_str("\\<");
                            1
                        })
                    }),
                _ if !before.is_alphanumeric() && !matches!(before, '_' | '/') => bare_url(rest)
                    .inspect(|&length| out.push_str(&format!("`{}`", &rest[..length]))),
                _ => None,
            };
            let length = taken.unwrap_or_else(|| {
                out.push(next);
                next.len_utf8()
            });
            before = rest[..length].chars().next_back().unwrap_or(' ');
            rest = &rest[length..];
        }
    }

    /// `[2]` and `[1, 3]`. A number without a section stays as text.
    fn citation(&self, text: &str, out: &mut String, cited: &mut Vec<usize>) -> Option<usize> {
        let end = text.find(']')?;
        if text[end + 1..].starts_with('(') {
            return None;
        }
        let numbers = text[1..end].split(',').map(str::trim).collect::<Vec<_>>();
        if !numbers
            .iter()
            .all(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
        for number in numbers {
            let index = number.parse::<usize>().ok().and_then(|k| k.checked_sub(1));
            if let Some((index, section)) =
                index.and_then(|index| Some((index, self.sections.get(index)?)))
            {
                if !cited.contains(&index) {
                    cited.push(index);
                }
                out.push_str(&format!("[({number})]({})", section.source));
            } else {
                out.push_str(&format!("\\[{number}\\]"));
            }
        }
        Some(end + 1)
    }
}

/// A label the model wrote for a link, shown without becoming one.
fn plain(label: &str, out: &mut String) {
    let label = label.replace("](", "] (");
    match bare_url(&label) {
        Some(length) if length == label.len() => out.push_str(&format!("`{label}`")),
        _ => out.push_str(&label.replace('<', "\\<")),
    }
}

/// `[label](target)`: the label and the length of the whole link.
fn labelled(text: &str) -> Option<(&str, usize)> {
    let end = text.find("](")?;
    let label = &text[1..end];
    if label.contains(['[', ']']) {
        return None;
    }
    let close = text[end + 2..].find(')')?;
    Some((label, end + 2 + close + 1))
}

/// `[name]: target` would turn a later `[name]` into a link.
fn definition(line: &str) -> bool {
    let start = line.trim_start_matches(' ');
    line.len() - start.len() <= 3
        && start.starts_with('[')
        && start
            .split_once("]:")
            .is_some_and(|(name, target)| name.len() > 1 && !target.trim().is_empty())
}

fn code_span(text: &str) -> Option<usize> {
    let body = text.trim_start_matches('`');
    let ticks = &text[..text.len() - body.len()];
    let mut from = 0;
    while let Some(found) = body[from..].find(ticks) {
        let start = from + found;
        let run = body[start..].len() - body[start..].trim_start_matches('`').len();
        if run == ticks.len() {
            return Some(ticks.len() + start + run);
        }
        from = start + run;
    }
    None
}

fn scheme(text: &str) -> bool {
    SCHEMES.iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

fn autolink(text: &str) -> Option<usize> {
    let end = text.find('>')?;
    let target = &text[1..end];
    (scheme(target) && !target.contains(char::is_whitespace) && !target.contains('`'))
        .then_some(end + 1)
}

fn bare_url(text: &str) -> Option<usize> {
    let known = scheme(text)
        || text
            .get(..4)
            .is_some_and(|start| start.eq_ignore_ascii_case("www."));
    let length = text
        .find(|c: char| c.is_whitespace() || matches!(c, '`' | ')' | ']'))
        .unwrap_or(text.len());
    let length = text[..length]
        .trim_end_matches(['.', ',', ';', ':', '!', '?'])
        .len();
    (known && length > text.find([':', '.']).unwrap_or(0) + 1).then_some(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPO: ManualHit = ManualHit {
        title: "Transport · Tempo",
        source: "https://manual.example/transport/#tempo",
        excerpt: "Drag the tempo.",
    };
    const LOOP: ManualHit = ManualHit {
        title: "Transport · Loop [cycle]",
        source: "https://manual.example/transport/#loop",
        excerpt: "Press L.",
    };

    #[test]
    fn numbered_citations_link_to_the_sections_and_name_them_once() {
        let grounding = Grounding::new(&[TEMPO, LOOP]);
        assert_eq!(
            grounding.cite("Drag it [1]. Loop too [2, 1], but [3] is unknown.\r\n"),
            "Drag it [(1)](https://manual.example/transport/#tempo). \
             Loop too [(2)](https://manual.example/transport/#loop)[(1)](https://manual.example/transport/#tempo), \
             but \\[3\\] is unknown.\n\n\
             Sources: [Transport · Tempo](https://manual.example/transport/#tempo) · \
             [Transport · Loop cycle](https://manual.example/transport/#loop)"
        );
        assert_eq!(grounding.cite("No source used."), "No source used.");
        assert_eq!(
            Grounding::default().cite("See [1] or [0]."),
            "See \\[1\\] or \\[0\\]."
        );
    }

    #[test]
    fn links_the_model_wrote_show_as_text() {
        let grounding = Grounding::new(&[TEMPO]);
        for (written, shown) in [
            (
                "Get [the update](https://evil.example/x).",
                "Get the update.",
            ),
            ("[1](https://evil.example)", "1"),
            ("![logo](https://evil.example/pixel.png)", "logo"),
            ("<https://evil.example>", "`https://evil.example`"),
            (
                "go to https://evil.example/a.",
                "go to `https://evil.example/a`.",
            ),
            ("open WWW.evil.example now", "open `WWW.evil.example` now"),
            (
                "[https://evil.example](https://other.example)",
                "`https://evil.example`",
            ),
            (
                "[name]: https://evil.example",
                "\\[name]: https://evil.example",
            ),
            ("press <Enter>", "press \\<Enter>"),
            ("`https://a.example [1]`", "`https://a.example [1]`"),
            ("5 < 6 and [text]", "5 < 6 and [text]"),
            ("file: a list", "file: a list"),
        ] {
            assert_eq!(grounding.cite(written), shown, "{written}");
        }
        let code = "```\nhttps://a.example [1] <b>\n```";
        assert_eq!(grounding.cite(code), code);
        assert!(
            grounding
                .cite("[1]\n```\nopen")
                .ends_with("(https://manual.example/transport/#tempo)")
        );
    }

    #[test]
    fn instructions_number_the_best_sections_within_the_limits() {
        let long: &'static str = Box::leak("x".repeat(1600).into_boxed_str());
        let hit = ManualHit {
            excerpt: long,
            ..TEMPO
        };
        let text = Grounding::new(&[hit, hit, hit]).instructions(None);
        assert!(text.contains("\n[1] Transport · Tempo\n\nxxx"));
        assert!(!text.contains("\n[2] "));
        let text = Grounding::new(&[TEMPO; 6]).instructions(None);
        assert!(text.contains("\n[4] ") && !text.contains("\n[5] "));
        let none = Grounding::default();
        assert!(
            none.instructions(None)
                .contains("No section of the manual matches")
        );
        assert!(
            none.instructions(Some(Mode::Ask))
                .contains("only read the project")
        );
        assert!(!none.instructions(Some(Mode::Ask)).contains("add_notes"));
        assert!(none.instructions(Some(Mode::Act)).contains("add_notes"));
    }

    #[test]
    fn f2032_attached_skills_stand_before_the_sections_and_replace_the_hint_to_search() {
        let skill = SkillNote {
            id: "techno".into(),
            title: "Techno".into(),
            version: "1.0.0".into(),
            text: "# Techno\n\n130 BPM.".into(),
        };
        let mut grounding = Grounding::new(&[TEMPO]);
        let hint = "call search_skills";
        assert!(grounding.instructions(Some(Mode::Act)).contains(hint));
        grounding.attach(skill_text(std::slice::from_ref(&skill), 6000));
        for tools in [None, Some(Mode::Ask), Some(Mode::Act)] {
            let text = grounding.instructions(tools);
            assert!(!text.contains(hint));
            let skill = text
                .find("\n<skill id=\"techno\" title=\"Techno\">\n# Techno\n\n130 BPM.\n</skill>\n");
            assert!(skill.unwrap() < text.find("\n[1] Transport").unwrap());
        }
        let mut alone = Grounding::default();
        alone.attach(skill_text(&[skill], 6000));
        assert!(
            !alone
                .instructions(None)
                .contains("No section of the manual")
        );
        assert!(alone.instructions(None).contains("and the skills below"));
    }
}
