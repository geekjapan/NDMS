// SPDX-License-Identifier: AGPL-3.0-only

use super::{Translation, VERSION, project_focus, strong};
use eframe::egui::{OpenUrl, RichText, Ui};
use std::cmp::Reverse;
use ureq::http::Uri;

const CHANGELOG: &str = include_str!("../../../../../CHANGELOG.md");
const CURATED: &[(&str, &str, &str)] = &[(
    "0.1.0",
    include_str!("../../../../../docs/release-notes/0.1.0.en.md"),
    include_str!("../../../../../docs/release-notes/0.1.0.ja.md"),
)];
const SOURCE: &str = "https://github.com/geekjapan/NDMS/blob/main/";

#[derive(Clone, Copy)]
pub(super) enum Range {
    Current,
    Since(Version),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Version([u32; 3]);

impl Version {
    fn parse(version: &str) -> Option<Self> {
        let core = version.trim().split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let result = Self([
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ]);
        parts.next().is_none().then_some(result)
    }
}

impl Range {
    pub(super) fn unseen(seen: Option<&str>) -> Option<Self> {
        if seen == Some(VERSION) {
            return None;
        }
        let current = Version::parse(VERSION);
        match seen.and_then(Version::parse) {
            Some(seen) if current.is_some_and(|current| seen >= current) => None,
            Some(seen) => Some(Self::Since(seen)),
            None => Some(Self::Current),
        }
    }

    fn includes(self, release: Version, current: Version) -> bool {
        release <= current
            && match self {
                Self::Current => release == current,
                Self::Since(seen) => release > seen,
            }
    }
}

fn section_version(heading: &str) -> Option<Version> {
    let token = heading.split_whitespace().next()?;
    Version::parse(token.trim_matches(['[', ']']).trim_start_matches('v'))
}

/// The version and the date of a changelog heading (Changelog.cs 142-150).
fn heading_parts(heading: &str) -> (&str, &str) {
    let heading = heading.trim();
    let (version, date) = match heading.strip_prefix('[') {
        Some(rest) => rest.split_once(']').unwrap_or((rest, "")),
        None => heading
            .split_once(char::is_whitespace)
            .unwrap_or((heading, "")),
    };
    let date = date.trim_start_matches(|c: char| c.is_whitespace() || "—–-".contains(c));
    (version.trim().trim_start_matches('v'), date)
}

fn sections(markdown: &str, range: Range, current: Version) -> Vec<(Version, &str, &str)> {
    let mut sections: Vec<_> = markdown
        .strip_prefix("## ")
        .unwrap_or(markdown)
        .split("\n## ")
        .filter_map(|section| {
            let (heading, body) = section.split_once('\n')?;
            let version = section_version(heading)?;
            let body = body.trim();
            (range.includes(version, current) && !body.is_empty()).then_some((
                version,
                heading.trim_end(),
                body,
            ))
        })
        .collect();

    for &(heading, _, _) in CURATED {
        if let Some(version) = Version::parse(heading)
            && range.includes(version, current)
            && !sections.iter().any(|&(listed, _, _)| listed == version)
        {
            sections.push((version, heading, ""));
        }
    }
    sections.sort_by_key(|(version, _, _)| Reverse(*version));
    sections
}

fn localized_notes(
    version: Version,
    changelog: &str,
    japanese: bool,
) -> (&str, Option<&'static str>) {
    match CURATED
        .iter()
        .find(|(heading, _, _)| Version::parse(heading) == Some(version))
    {
        Some(&(_, _, ja)) if japanese => (ja, None),
        Some(&(_, en, _)) => (en, Some("English")),
        None if japanese => (changelog, Some("変更履歴の原文")),
        None => (changelog, Some("Changelog (Japanese)")),
    }
}

pub(super) fn show(ui: &mut Ui, language: &Translation, range: Range) {
    ui.label(strong(format!("NDMS v{VERSION}"), 17.0));
    let japanese = language.uses_japanese();
    let sections = Version::parse(VERSION)
        .map_or_else(Vec::new, |current| sections(CHANGELOG, range, current));
    if sections.is_empty() {
        ui.label(if japanese {
            "対象のバージョンのリリースノートはありません。"
        } else {
            "No release notes are available for these versions."
        });
    }
    for (version, heading, changelog) in sections {
        let (number, date) = heading_parts(heading);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.label(strong(
                format!(
                    "{} {number}",
                    if japanese {
                        "バージョン"
                    } else {
                        "Version"
                    }
                ),
                14.0,
            ));
            if !date.is_empty() {
                ui.small(date);
            }
        });
        let (notes, source) = localized_notes(version, changelog, japanese);
        if let Some(source) = source {
            ui.small(source);
        }
        let mut show_changes_heading = true;
        for line in notes.lines().map(str::trim) {
            if let Some(comment) = line.strip_prefix("<!--") {
                if let Some(marker) = comment.strip_suffix("-->").map(str::trim) {
                    if marker.eq_ignore_ascii_case("contributors") {
                        show_changes_heading = false;
                    } else if show_changes_heading && marker.eq_ignore_ascii_case("changes") {
                        show_changes_heading = false;
                        ui.separator();
                        ui.label(strong(
                            if japanese {
                                "すべての変更"
                            } else {
                                language.text("All changes")
                            },
                            14.0,
                        ));
                    }
                }
            } else if let Some(heading) = note_heading(line) {
                ui.label(strong(heading, 13.0));
            } else if line.is_empty() {
                ui.add_space(5.0);
            } else if let Some(bullet) = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix('•').map(str::trim_start))
            {
                show_line(ui, &format!("• {bullet}"));
            } else {
                show_line(ui, line);
            }
        }
    }
    let label = language.text("Changelog source");
    let response = ui.link(label);
    if project_focus(ui, response).clicked() {
        ui.ctx()
            .open_url(OpenUrl::same_tab(format!("{SOURCE}CHANGELOG.md")));
    }
}

fn note_heading(line: &str) -> Option<&str> {
    if let Some(title) = line.strip_prefix("### ") {
        return Some(title);
    }
    let title = line.strip_prefix("**")?.strip_suffix("**")?;
    if title.contains("**") || title.is_empty() {
        return None;
    }
    let title = match title.split_once('.') {
        Some((n, title)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => title,
        _ => title,
    };
    Some(title.trim())
}

// The release-note format uses stars for emphasis. Underscores in identifiers
// are literal, and code spans cannot create links.
fn inline(mut line: &str) -> impl Iterator<Item = (RichText, Option<String>)> {
    let (mut bold, mut italic) = (false, false);
    std::iter::from_fn(move || {
        while !line.is_empty() {
            if let Some(body) = line.strip_prefix('`')
                && let Some((code, rest)) = body.split_once('`')
            {
                line = rest;
                return Some((RichText::new(code).monospace(), None));
            }
            if let Some(rest) = line.strip_prefix("**")
                && (bold || rest.contains("**"))
            {
                bold = !bold;
                line = rest;
                continue;
            }
            if !line.starts_with("**")
                && let Some(rest) = line.strip_prefix('*')
                && (italic || rest.contains('*'))
            {
                italic = !italic;
                line = rest;
                continue;
            }
            let (label, url) = if let Some(escaped) = line.strip_prefix('\\')
                && escaped.starts_with(['\\', '`', '*', '_', '[', ']', '(', ')', '#'])
            {
                line = &escaped[1..];
                (&escaped[..1], None)
            } else if let Some(link) = line.strip_prefix('[')
                && let Some((label, destination)) = link.split_once("](")
                && !label.contains(['[', ']'])
                && let Some((url, rest)) = destination.split_once(')')
            {
                line = rest;
                (label, link_url(url.trim()))
            } else {
                let end = line
                    .char_indices()
                    .skip(1)
                    .find(|(_, ch)| matches!(ch, '*' | '`' | '[' | '\\'))
                    .map_or(line.len(), |(i, _)| i);
                let (plain, rest) = line.split_at(end);
                line = rest;
                (plain, None)
            };
            let mut text = RichText::new(label);
            if bold {
                text = text.strong();
            }
            if italic {
                text = text.italics();
            }
            return Some((text, url));
        }
        None
    })
}

fn show_line(ui: &mut Ui, line: &str) {
    if !line.contains(['*', '`', '[', '\\']) {
        ui.label(line);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (label, url) in inline(line) {
            if let Some(url) = url {
                let response = ui.link(label);
                if project_focus(ui, response).clicked() {
                    ui.ctx().open_url(OpenUrl::same_tab(url));
                }
            } else {
                ui.label(label);
            }
        }
    });
}

fn link_url(target: &str) -> Option<String> {
    if let Some(rest) = target.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next()?;
        if authority.is_empty()
            || authority.contains(['@', '%'])
            || target.contains('\\')
            || target.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let uri: Uri = target.parse().ok()?;
        uri.host()
            .is_some_and(|host| !host.is_empty())
            .then(|| target.to_owned())
    } else if target.starts_with("docs/")
        && target.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        Some(format!("{SOURCE}{target}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1958_release_range_shows_current_or_unseen_and_never_future_versions() {
        let changelog = "# Changelog\n\n## Unreleased\nfuture\n## [0.3.0]\nfuture release\n## [0.2.0] - 2026-12-28\ncurrent\n## 0.1.1\nprevious\n## 0.1.0\nold";
        let current = Version([0, 2, 0]);
        let notes = |range| {
            sections(changelog, range, current)
                .into_iter()
                .map(|(_, _, body)| body)
                .collect::<Vec<_>>()
        };
        assert_eq!(notes(Range::Current), ["current"]);
        assert_eq!(
            sections(changelog, Range::Current, current)[0].1,
            "[0.2.0] - 2026-12-28"
        );
        assert_eq!(
            notes(Range::Since(Version([0, 1, 0]))),
            ["current", "previous"]
        );
        assert_eq!(
            notes(Range::Since(Version([0, 0, 0]))),
            ["current", "previous", "old"]
        );

        let unreleased = "# Changelog\n\n## Unreleased\ndevelopment";
        assert!(sections(unreleased, Range::Current, current).is_empty());
        assert!(
            sections(
                unreleased,
                Range::Since(Version([0, 0, 0])),
                Version([0, 0, 9])
            )
            .is_empty()
        );
        let history = sections(unreleased, Range::Since(Version([0, 0, 0])), current);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].1, "0.1.0");
        assert!(matches!(Range::unseen(Some("bad")), Some(Range::Current)));
        assert!(Range::unseen(Some(VERSION)).is_none());
        assert!(Range::unseen(Some(&format!("{VERSION}+build"))).is_none());
        assert_eq!(note_heading("**2. Editing**"), Some("Editing"));
        assert_eq!(note_heading("**More** and **less**"), None);
        let first = "## [0.2.0] - 2026-12-28\r\n### Fixed\r\n- First";
        assert_eq!(
            sections(first, Range::Current, current)[0].2,
            "### Fixed\r\n- First"
        );
    }

    #[test]
    fn f1958_a_heading_shows_the_version_and_its_date_apart() {
        for (heading, parts) in [
            ("[0.2.0] - 2026-12-28", ("0.2.0", "2026-12-28")),
            ("[0.2.0] — 2026-12-28", ("0.2.0", "2026-12-28")),
            ("0.1.0", ("0.1.0", "")),
            ("v0.1.1", ("0.1.1", "")),
        ] {
            assert_eq!(heading_parts(heading), parts);
        }
    }

    #[test]
    fn f1958_notes_use_curated_locale_or_identify_changelog_fallback() {
        let current = Version::parse(VERSION).unwrap();
        let entries = sections(CHANGELOG, Range::Current, current);
        assert_eq!(entries.len(), 1);
        let (version, heading, body) = entries[0];
        assert!(section_version(heading) == Some(current));
        let (japanese, source) = localized_notes(version, body, true);
        assert!(japanese.contains("### 録音と編集"));
        assert_eq!(source, None);
        let (english, source) = localized_notes(version, body, false);
        assert!(english.contains("### Recording and editing"));
        assert_eq!(source, Some("English"));

        let history = "前のバージョンの変更点";
        assert_eq!(
            localized_notes(Version([0, 0, 9]), history, false),
            (history, Some("Changelog (Japanese)"))
        );
        assert_eq!(
            localized_notes(Version([0, 0, 9]), history, true),
            (history, Some("変更履歴の原文"))
        );
    }

    #[test]
    fn f1958_inline_formatting_preserves_identifiers_literal_code_and_escaped_links() {
        let input = r"演奏 **Play** *now* `[code](https://example.invalid) get_rhythm_macros` \[plain](docs/a.md) [change](docs/a.md) *";
        let spans = inline(input).collect::<Vec<_>>();
        assert!(spans.contains(&(RichText::new("Play").strong(), None)));
        assert!(spans.contains(&(RichText::new("now").italics(), None)));
        assert!(spans.contains(&(
            RichText::new("[code](https://example.invalid) get_rhythm_macros").monospace(),
            None
        )));
        assert_eq!(spans.iter().filter(|(_, url)| url.is_some()).count(), 1);
        assert!(spans.contains(&(RichText::new("change"), link_url("docs/a.md"))));
        let text = spans.iter().map(|(run, _)| run.text()).collect::<String>();
        assert_eq!(
            text,
            "演奏 Play now [code](https://example.invalid) get_rhythm_macros [plain](docs/a.md) change *"
        );
    }

    #[test]
    fn f1958_release_note_links_accept_https_and_repository_documentation() {
        assert_eq!(
            link_url("docs/workspace.md").as_deref(),
            Some("https://github.com/geekjapan/NDMS/blob/main/docs/workspace.md")
        );
        let https = "https://github.com/geekjapan/NDMS";
        assert_eq!(link_url(https).as_deref(), Some(https));
        for target in [
            "docs/../private.txt",
            "docs/%2e%2e/private.txt",
            "file:///tmp/private",
            "javascript:alert(1)",
            "//example.invalid/path",
            "https:///example.invalid",
            "https://",
            "https://example.invalid\t/path",
            "https://user@example.invalid",
            "https://@example.invalid",
            "https://example.invalid%2f",
            r"https://example.invalid\path",
        ] {
            assert!(link_url(target).is_none(), "{target}");
        }
    }
}
