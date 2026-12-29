// SPDX-License-Identifier: AGPL-3.0-only
//! One menu with the scripts of the project and of this PC's library. It stays beside an open
//! editor, and picking a script saves the text of the one that it leaves
//! (Nota.App/Scripting/ScriptsPanel.cs 290-395).

use eframe::egui::{self, Button, ScrollArea, Ui};
use ndms_session::ProjectSession;

use super::{Entry, Intent, ScriptPanel, display_source, entries, library};
use crate::settings::{Translation, loc};
use crate::theme;

#[derive(Default)]
pub(super) struct ItemMenu {
    open: bool,
    search: String,
    library: Vec<library::Entry>,
    unavailable: Option<String>,
}

#[derive(Clone)]
pub(super) enum Item {
    Project(usize),
    Library(library::Entry),
}

fn row(ui: &mut Ui, name: &str, state: &str, enabled: bool) -> bool {
    let name = display_source(name);
    let button = Button::new(&name).right_text(state);
    let response = ui.add_enabled(enabled, button);
    response.widget_info(|| {
        let label = if state.is_empty() {
            name.clone()
        } else {
            format!("{name} · {state}")
        };
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
    });
    response.clicked()
}

impl ScriptPanel {
    pub(super) fn show_item_menu(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        busy: bool,
    ) -> Option<Intent> {
        let mut menu = std::mem::take(&mut self.item_menu);
        let mut picked = None;
        let current = match (&self.draft, &self.review) {
            (Some(draft), _) => Some(draft.name()),
            (None, Some(review)) => Some(review.bundle.name()),
            (None, None) => None,
        };
        let text = Translation::shared(ui.ctx());
        let label = current.map_or_else(
            || loc("Open a script").to_owned(),
            |name| text.format("Script: {0}", &[&display_source(name)]),
        );
        let shown = ui
            .add_enabled_ui(!busy, |ui| {
                ui.menu_button(label, |ui| {
                    if !menu.open {
                        menu.search.clear();
                        (menu.library, menu.unavailable) = match self.library.names() {
                            Ok(entries) => (entries, None),
                            Err(error) => (Vec::new(), Some(error)),
                        };
                    }
                    picked = self.show_items(ui, session, &mut menu);
                })
            })
            .inner;
        menu.open = shown.inner.is_some();
        self.item_menu = menu;
        picked.map(Intent::Open)
    }

    fn show_items(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        menu: &mut ItemMenu,
    ) -> Option<Item> {
        ui.set_min_width(240.);
        ui.add(
            egui::TextEdit::singleline(&mut menu.search)
                .hint_text(loc("Find in all scripts"))
                .desired_width(f32::INFINITY),
        );
        let query = menu.search.trim().to_lowercase();
        let mut project: Vec<_> = entries(session.document())
            .iter()
            .enumerate()
            .map(|(index, item)| (index, Entry(item)))
            .filter(|(_, entry)| entry.label().to_lowercase().contains(&query))
            .collect();
        project.sort_by_cached_key(|(_, entry)| entry.label().to_lowercase());
        let library: Vec<_> = menu
            .library
            .iter()
            .filter(|entry| entry.name().to_lowercase().contains(&query))
            .collect();
        if project.is_empty() && library.is_empty() {
            ui.label(theme::secondary(if query.is_empty() {
                loc("No scripts yet")
            } else {
                loc("Nothing found")
            }));
        }
        let mut picked = None;
        ScrollArea::vertical().max_height(320.).show(ui, |ui| {
            if !project.is_empty() {
                ui.label(theme::secondary(loc("In this project")));
            }
            for (index, entry) in project {
                let state = match entry.0["id"].as_str() {
                    Some(id) if self.has_mcp_draft(id) => loc("Draft"),
                    _ => loc(self.row_status(entry, index)),
                };
                if row(ui, entry.label(), state, entry.kind().is_ok()) {
                    picked = Some(Item::Project(index));
                }
            }
            if !library.is_empty() {
                ui.label(theme::secondary(loc("Library")));
            }
            for entry in library {
                if row(ui, entry.name(), loc(entry.state()), true) {
                    picked = Some(Item::Library(entry.clone()));
                }
            }
        });
        if let Some(error) = &menu.unavailable {
            ui.colored_label(theme::DANGER, error);
        }
        if picked.is_some() {
            ui.close();
        }
        picked
    }

    /// Save the text of the open editor, or set its draft aside, and close it. An editor whose
    /// text the project cannot take stays open.
    pub(super) fn leave_editor(&mut self, session: &mut ProjectSession) -> Result<(), String> {
        let Some(draft) = &self.draft else {
            return Ok(());
        };
        if draft.reviews_proposal() {
            return self.hold_review();
        }
        self.keep_typed_text(session)?;
        if self.reviewing_editor() {
            self.close_review();
        }
        self.close_editor();
        Ok(())
    }
}
