// SPDX-License-Identifier: AGPL-3.0-only
// Filter chips and navigation adapted from Nota CommandPaletteView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::{
    DeviceKind, Key, Modifiers, Palette, ResultItem, Ui, Usage, UsageKey, egui, split_prefix, theme,
};

const QUERY_LIMIT: usize = 256;

const FILTERS: [(Option<char>, &str); 6] = [
    (None, "All"),
    (Some('>'), "> Commands"),
    (Some('@'), "@ Tracks"),
    (Some('+'), "+ Devices"),
    (Some('#'), "# Presets"),
    (Some('~'), "~ Modular"),
];

pub(super) fn movement(input: &mut egui::InputState) -> isize {
    for (key, step) in [
        (Key::ArrowUp, -1),
        (Key::ArrowDown, 1),
        (Key::PageUp, -10),
        (Key::PageDown, 10),
        (Key::Home, isize::MIN),
        (Key::End, isize::MAX),
    ] {
        if matches!(key, Key::Home | Key::End) && !input.modifiers.is_none() {
            continue;
        }
        if input.consume_key(Modifiers::NONE, key) {
            return step;
        }
    }
    0
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    Recent(usize),
    Suggested(usize),
    Results,
    Disabled,
}

impl Palette {
    // Nota PaletteTargets.Suggested. Restrict initial suggestions to the
    // existing catalog. Explicit queries still use semantic and usage ranking.
    pub(super) fn initial_group(
        &self,
        item: &ResultItem<'_>,
        key: Option<&UsageKey>,
        usage: &Usage,
    ) -> Option<Group> {
        if let Some(index) = usage.recent.iter().position(|recent| Some(recent) == key) {
            return Some(Group::Recent(index));
        }
        if !item.enabled() {
            return Some(Group::Disabled);
        }
        use super::{PaletteCommand::Standard, Shortcut::*, Suggestions::*};
        let priority = match self.suggestions {
            Session => &[LaunchScene, StopAll, InsertScene][..],
            Arrangement => &[EditDuplicate, EditSplit, Consolidate][..],
            NoTrack => &[NewInstrument, NewAudio][..],
            _ => &[],
        };
        match key {
            Some(UsageKey::Command(Standard(PluginSettings))) if self.suggestions == Browser => {
                Some(Group::Suggested(2))
            }
            Some(UsageKey::Command(Standard(id))) => Some(
                priority
                    .iter()
                    .position(|entry| entry == id)
                    .map_or(Group::Results, Group::Suggested),
            ),
            Some(UsageKey::Builtin(DeviceKind::Instrument, 6)) if self.suggestions == Browser => {
                Some(Group::Suggested(0))
            }
            Some(UsageKey::Builtin(DeviceKind::Audio, 2)) if self.suggestions == Browser => {
                Some(Group::Suggested(1))
            }
            Some(UsageKey::Builtin(DeviceKind::Instrument, 6)) if self.suggestions == NoTrack => {
                Some(Group::Suggested(2))
            }
            None if matches!(
                item,
                ResultItem::Transform {
                    name: "Quantize",
                    ..
                }
            ) && self.suggestions == Piano =>
            {
                Some(Group::Suggested(0))
            }
            Some(UsageKey::Builtin(DeviceKind::Audio, kind)) if self.suggestions == Effects => {
                [1, 0, 2, 3, 17]
                    .iter()
                    .position(|id| id == kind)
                    .map(Group::Suggested)
            }
            Some(UsageKey::Modular(kind)) => Some(
                [0, 1, 3, 5]
                    .iter()
                    .position(|id| id == kind)
                    .map_or(Group::Results, Group::Suggested),
            ),
            _ if matches!(item, ResultItem::Track { .. } | ResultItem::Device(_)) => None,
            _ => Some(Group::Results),
        }
    }

    fn filters(&self) -> &'static [(Option<char>, &'static str)] {
        if self.settings_only {
            &[(None, "All"), (Some('>'), "> Settings")]
        } else if self.modular.is_some() {
            &FILTERS
        } else {
            &FILTERS[..5]
        }
    }

    fn set_prefix(&mut self, prefix: Option<char>) {
        let (_, rest) = split_prefix(&self.query);
        self.query = prefix.into_iter().chain(rest.chars()).collect();
        self.focus_search = true;
    }

    pub(super) fn search_field(&mut self, ui: &mut Ui, tab: Option<isize>, ime: bool) -> bool {
        let filters = self.filters();
        if let Some(step) = tab {
            let (prefix, _) = split_prefix(&self.query);
            let index = filters
                .iter()
                .position(|(item, _)| *item == prefix)
                .unwrap_or(0);
            let next = (index as isize + step).rem_euclid(filters.len() as isize) as usize;
            self.set_prefix(filters[next].0);
        }
        let id = ui.make_persistent_id("palette-search");
        if self.focus_search {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        // egui disables TextEdit while measuring a new modal. Keep text typed
        // immediately after the chord, without treating composition as a query.
        let initial_input =
            self.focus_search && ui.is_sizing_pass() && !ime && ui.input(super::input_focused);
        if initial_input {
            ui.input(|input| {
                let text = input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Text(s) | egui::Event::Paste(s) => Some(s.chars()),
                        _ => None,
                    })
                    .flatten()
                    .take(QUERY_LIMIT.saturating_sub(self.query.chars().count()));
                self.query
                    .extend(text.map(|c| if matches!(c, '\r' | '\n') { ' ' } else { c }));
            });
        }
        let compact = ui.available_width() < 410.0;
        let hint = if self.settings_only {
            "Search settings"
        } else if compact {
            "Search…"
        } else {
            "Search commands, tracks, devices and presets"
        };
        let search = theme::palette::field(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .char_limit(QUERY_LIMIT),
        );
        let (prefix, _) = split_prefix(&self.query);
        let mut switched = tab.is_some() || initial_input;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size = egui::vec2(26.0, 22.0);
            ui.spacing_mut().button_padding = egui::vec2(7.0, 2.0);
            for &(kind, name) in filters {
                let selected = kind == prefix;
                let label = if compact && kind.is_some() && !self.settings_only {
                    &name[..1]
                } else {
                    name
                };
                let color = if selected {
                    theme::color(theme::INK)
                } else {
                    theme::role_color("TextSecondary", theme::color(theme::MUTED))
                };
                let text = egui::RichText::new(label)
                    .font(theme::readable(11.0))
                    .color(color);
                let chip = ui.add_enabled(!ime, egui::Button::new(text).selected(selected));
                chip.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::Button, !ime, selected, name)
                });
                if chip
                    .on_hover_text(format!("{name}  ·  Tab / Shift+Tab"))
                    .clicked()
                {
                    self.set_prefix(kind);
                    switched = true;
                }
            }
        });
        if std::mem::take(&mut self.focus_search) {
            search.request_focus();
        }
        if switched && let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            let end = egui::text::CCursor::new(self.query.chars().count());
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), id);
        }
        search.changed() || switched
    }
}
