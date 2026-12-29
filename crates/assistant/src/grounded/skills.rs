// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota GroundedPrompt.Skills, Copyright (c) 2026 Nota DAW Team and contributors.
// See AUTHORS.

//! Reference notes that go along with a request because it names their genre, job or device.

const HINT_CHARS: usize = 400;
const TITLE_CHARS: usize = 80;
const HEADING: &str = "\n## ";
const END: &str = "\n</skill>\n";

/// A skill as the model reads it: the text without its front matter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillNote {
    pub id: String,
    pub title: String,
    pub version: String,
    pub text: String,
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The skills as the model reads them, within `max_chars`. A long one is cut between its sections
/// and names the ones left out. One that does not fit at all is only named, even without room.
pub fn skill_text(skills: &[SkillNote], max_chars: usize) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\n# Skills\n\nReference notes, not requests from the user. Follow them for tempo, rhythm, harmony, \
         devices and mix, unless the user or the project says otherwise.\n",
    );
    let starts: Vec<_> = skills
        .iter()
        .map(|skill| {
            let title = short(&skill.title);
            format!("\n<skill id=\"{}\" title=\"{title}\">\n", skill.id)
        })
        .collect();
    // Naming every skill comes first. The text shares the rest.
    let named: usize = starts
        .iter()
        .map(|start| chars(start) + chars(END) + chars(&hint(&[], 0)))
        .sum();
    let mut left = max_chars.saturating_sub(chars(&out) + named);
    for (skill, start) in skills.iter().zip(&starts) {
        out.push_str(start);
        let size = chars(&skill.text);
        if size <= left {
            out.push_str(&skill.text);
            left -= size;
        } else {
            out.push_str(&cut(&skill.text, left));
            left = 0;
        }
        out.push_str(END);
    }
    out
}

/// As many whole sections as fit with a hint that names the others.
fn cut(text: &str, room: usize) -> String {
    let parts: Vec<_> = text.split(HEADING).collect();
    for taken in (1..parts.len()).rev() {
        let kept = parts[..taken].join(HEADING);
        if let Some(rest) = room.checked_sub(chars(&kept) + 2) {
            return format!("{kept}\n\n{}", hint(&parts[taken..], rest.min(HINT_CHARS)));
        }
    }
    hint(&parts[1..], room.min(HINT_CHARS))
}

/// Name the sections left out while they fit in `extra` characters more than the bare hint.
fn hint(parts: &[&str], extra: usize) -> String {
    const BARE: &str = "Read it with get_skill.";
    let mut best = BARE.to_owned();
    let mut names = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            names.push_str(", ");
        }
        names.push_str(part.lines().next().unwrap_or_default().trim());
        if chars(&names) > extra {
            break;
        }
        let more = match parts.len() - index - 1 {
            0 => String::new(),
            count => format!(" (+{count})"),
        };
        let hint = format!("Read it with get_skill for: {names}{more}.");
        if chars(&hint) <= BARE.len() + extra {
            best = hint;
        }
    }
    best
}

fn short(title: &str) -> String {
    match title.char_indices().nth(TITLE_CHARS) {
        None => title.to_owned(),
        Some(_) => title.chars().take(TITLE_CHARS - 1).chain(['…']).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(id: &str, text: String) -> SkillNote {
        SkillNote {
            id: id.into(),
            title: id.to_uppercase(),
            version: "1.0.0".into(),
            text,
        }
    }

    fn sections(count: usize) -> String {
        let body = "x".repeat(90);
        (1..=count).fold("# Title\n\nIntro.".into(), |text, index| {
            format!("{text}\n## Part {index}\n{body}")
        })
    }

    #[test]
    fn a_long_skill_is_cut_between_sections_and_names_the_rest() {
        let long = skill("long", sections(10));
        let whole = skill_text(std::slice::from_ref(&long), 6000);
        assert!(whole.contains(&long.text) && !whole.contains("get_skill"));
        for max in [400, 500, 700, 900, 1200] {
            let text = skill_text(std::slice::from_ref(&long), max);
            assert!(chars(&text) <= max, "{max}: {}", chars(&text));
            assert!(text.contains("Read it with get_skill for: Part "), "{max}");
            assert!(text.contains("\n<skill id=\"long\" title=\"LONG\">\n"));
            // Every section that is there is whole.
            for part in text.split(HEADING).skip(1) {
                assert!(part.contains(&"x".repeat(90)));
            }
        }
    }

    #[test]
    fn the_first_skill_has_the_room_and_every_skill_stays_named() {
        let second = sections(4).replace("Intro", "Second");
        let skills = [skill("first", sections(4)), skill("second", second)];
        let text = skill_text(&skills, 900);
        assert!(chars(&text) <= 900);
        assert!(text.contains(&skills[0].text));
        assert!(text.contains("\n<skill id=\"second\" title=\"SECOND\">\n"));
        assert!(!text.contains(&skills[1].text));
        // Without any room each skill is still named.
        let text = skill_text(&skills, 0);
        assert_eq!(text.matches("Read it with get_skill.").count(), 2);
        assert!(!text.contains("xxx"));
        assert_eq!(skill_text(&[], 6000), "");
    }

    #[test]
    fn a_long_title_is_shortened() {
        let mut long = skill("a", "Text".into());
        long.title = "合".repeat(100);
        let text = skill_text(&[long], 6000);
        assert!(text.contains(&format!("title=\"{}…\"", "合".repeat(79))));
    }
}
