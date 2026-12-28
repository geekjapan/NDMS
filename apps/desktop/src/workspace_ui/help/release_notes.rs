// SPDX-License-Identifier: AGPL-3.0-only

use super::{Translation, VERSION, project_focus, strong};
use eframe::egui::{OpenUrl, Ui};

const CHANGELOG: &str = include_str!("../../../../../CHANGELOG.md");
const SOURCE: &str = "https://github.com/geekjapan/NDMS/blob/main/";

#[derive(Clone, Copy)]
pub(super) enum Range {
    History,
    Current,
    Since(Version),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Version([u32; 3]);

impl Version {
    fn parse(version: &str) -> Option<Self> {
        let mut parts = version.split('.');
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
                Self::History => true,
                Self::Current => release == current,
                Self::Since(seen) => release > seen,
            }
    }
}

fn section_version(heading: &str) -> Option<Version> {
    let token = heading.split_whitespace().next()?;
    Version::parse(token.trim_matches(['[', ']']).trim_start_matches('v'))
}

fn sections(markdown: &str, range: Range, current: Version) -> impl Iterator<Item = (&str, &str)> {
    let headings = markdown.split("\n## ").skip(1);
    let named_current = headings
        .clone()
        .any(|section| section.lines().next().and_then(section_version) == Some(current));
    headings.filter_map(move |section| {
        let (title, body) = section.split_once('\n')?;
        let included = match section_version(title) {
            Some(version) => range.includes(version, current),
            None => {
                title.trim_matches(['[', ']']) == "Unreleased"
                    && !named_current
                    && range.includes(current, current)
            }
        };
        included.then_some((title, body.trim()))
    })
}

pub(super) fn show(ui: &mut Ui, language: &Translation, range: Range) {
    ui.label(strong(format!("NDMS v{VERSION}"), 17.0));
    if let Some(current) = Version::parse(VERSION) {
        for (heading, notes) in sections(CHANGELOG, range, current) {
            ui.label(strong(language.text(heading), 14.0));
            let version = section_version(heading).unwrap_or(current);
            let notes = if !language.uses_japanese() && version == Version([0, 1, 0]) {
                include_str!("../../../../../docs/release-notes/0.1.0.en.md")
            } else {
                notes
            };
            for line in notes.lines() {
                if let Some(heading) = line.strip_prefix("### ") {
                    ui.label(strong(language.text(heading), 13.0));
                } else if line.is_empty() {
                    ui.add_space(5.0);
                } else if let Some(bullet) = line.strip_prefix("- ") {
                    show_line(ui, &format!("• {bullet}"));
                } else {
                    show_line(ui, line);
                }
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

fn show_line(ui: &mut Ui, mut line: &str) {
    if !line.contains("](") {
        ui.label(line);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        while let Some((prefix, link)) = line.split_once('[') {
            let Some((label, destination)) = link.split_once("](") else {
                break;
            };
            let Some((target, rest)) = destination.split_once(')') else {
                break;
            };
            if !prefix.is_empty() {
                ui.label(prefix);
            }
            if let Some(url) = link_url(target) {
                let response = ui.link(label);
                if project_focus(ui, response).clicked() {
                    ui.ctx().open_url(OpenUrl::same_tab(url));
                }
            } else {
                ui.label(label);
            }
            line = rest;
        }
        if !line.is_empty() {
            ui.label(line);
        }
    });
}

fn link_url(target: &str) -> Option<String> {
    if target.starts_with("https://") {
        Some(target.to_owned())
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
                .map(|(_, body)| body)
                .collect::<Vec<_>>()
        };
        assert_eq!(notes(Range::Current), ["current"]);
        assert_eq!(
            notes(Range::Since(Version([0, 1, 0]))),
            ["current", "previous"]
        );
        assert_eq!(notes(Range::History), ["current", "previous", "old"]);
        assert_eq!(
            sections(
                "# Changelog\n\n## Unreleased\ndevelopment",
                Range::Current,
                current
            )
            .collect::<Vec<_>>(),
            [("Unreleased", "development")]
        );
        assert_eq!(
            link_url("docs/workspace.md").as_deref(),
            Some("https://github.com/geekjapan/NDMS/blob/main/docs/workspace.md")
        );
        assert!(link_url("docs/../private.txt").is_none());
        assert!(link_url("file:///tmp/private").is_none());
    }
}
