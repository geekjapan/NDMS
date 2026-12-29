// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MainWindow.Commands.cs and ArrangementView.Sections.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::{Action, Desktop};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArrangementCommand {
    ToggleSections,
    LockEnvelopes,
    ResetName,
    Earlier,
    Later,
    Duplicate,
    Delete,
}

impl ArrangementCommand {
    pub(crate) const ALL: [(Self, &'static str, &'static str); 7] = [
        (Self::ToggleSections, "Toggle sections", "View"),
        (Self::LockEnvelopes, "Lock envelopes", "Edit"),
        (Self::ResetName, "Reset section name", "Edit"),
        (Self::Earlier, "Move section earlier", "Edit"),
        (Self::Later, "Move section later", "Edit"),
        (Self::Duplicate, "Duplicate section with content", "Edit"),
        (Self::Delete, "Delete section with content", "Edit"),
    ];

    pub(crate) fn run(self, desktop: &mut Desktop, ctx: &egui::Context) {
        let Some(workspace) = &mut desktop.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        match self {
            Self::ToggleSections => {
                let visible = !desktop.settings.current.arrangement_show_sections;
                desktop.settings.current.arrangement_show_sections = visible;
                workspace.arrangement.set_sections_visible(visible);
                desktop.status(visibility_note(visible));
                return;
            }
            Self::LockEnvelopes => {
                let command = Command::SetAutomationLock {
                    enabled: !workspace.session.automation_locked(),
                };
                desktop.dispatch(Action::PanelCommands(stamp, vec![command]), ctx);
                return;
            }
            _ => {}
        }

        let Ok(sections) = workspace.session.arrangement_sections() else {
            desktop.status("Invalid section data");
            return;
        };
        let beat = desktop.playback.beat;
        let Some(index) = sections
            .iter()
            .rposition(|s| s.start_beat <= beat && beat < s.end_beat())
        else {
            desktop.status("No section at the playhead.");
            return;
        };
        let section = &sections[index];
        let name = display_name(section, index);
        if self != Self::ResetName && overlaps(&sections, index) {
            desktop.status(overlap_note(section, index));
            return;
        }
        let (command, message) = match self {
            Self::ResetName => {
                let Some(command) = rename::rename_command(section, index, "") else {
                    desktop.status(format!("{name} already has its automatic name."));
                    return;
                };
                (command, format!("{name} is again Section {}.", index + 1))
            }
            Self::Earlier | Self::Later => {
                let later = self == Self::Later;
                if (!later && index == 0) || (later && index + 1 == sections.len()) {
                    let end = if later { "last" } else { "first" };
                    desktop.status(format!("{name} is already the {end} section."));
                    return;
                }
                let direction = if later { "later" } else { "earlier" };
                let to_boundary = if later { index + 2 } else { index - 1 };
                (
                    Command::MoveSectionWithContent { index, to_boundary },
                    format!("{name} moved {direction}."),
                )
            }
            Self::Duplicate => (
                Command::DuplicateSectionWithContent { index },
                format!("{name} duplicated with its content."),
            ),
            Self::Delete => (
                Command::DeleteSectionWithContent { index },
                format!("{name} deleted with its content."),
            ),
            Self::LockEnvelopes | Self::ToggleSections => unreachable!(),
        };
        if self != Self::ResetName {
            workspace.arrangement.sections.pending = Some(stamp);
        }
        desktop.dispatch(Action::PanelCommands(stamp, vec![command]), ctx);
        if let Some(workspace) = &mut desktop.workspace {
            if workspace.session.stamp() != stamp {
                desktop.status(message);
            } else {
                workspace.arrangement.sections.pending = None;
            }
        }
    }
}
