// SPDX-License-Identifier: AGPL-3.0-only

use super::{documentation, project_focus, quiet_button, strong};
use crate::{Action, settings::Translation};
use eframe::egui::{self, Context, Id, Key, Modifiers, Ui, vec2};

mod release_notes;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const RETURN_FOCUS: &str = "help-return-focus";
const AUTHORS: &str = include_str!("../../../../AUTHORS");
const STRETCH_NOTICE: &str =
    include_str!("../../../../crates/clip/vendor/signalsmith-stretch/LICENSE.txt");
const LINEAR_NOTICE: &str =
    include_str!("../../../../crates/clip/vendor/signalsmith-linear/LICENSE.txt");

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    About,
    Authors,
    Notices,
    WhatsNew,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::About => "About NDMS",
            Self::Authors => "Contributors",
            Self::Notices => "Third-party notices",
            Self::WhatsNew => "What's New",
        }
    }
}

pub(crate) struct Dialog {
    page: Page,
    source: Option<Id>,
    releases: release_notes::Range,
    initial_focus: bool,
}

impl Dialog {
    pub(super) fn from_command(about: bool) -> Self {
        Self {
            page: if about { Page::About } else { Page::WhatsNew },
            source: None,
            releases: release_notes::Range::Current,
            initial_focus: true,
        }
    }

    pub(crate) fn startup(seen: Option<&str>) -> Option<Self> {
        release_notes::Range::unseen(seen).map(|releases| Self {
            page: Page::WhatsNew,
            source: None,
            releases,
            initial_focus: true,
        })
    }

    pub(crate) fn acknowledge(&self, seen: &mut Option<String>) {
        if self.page == Page::WhatsNew && release_notes::Range::unseen(seen.as_deref()).is_some() {
            *seen = Some(VERSION.to_owned());
        }
    }

    pub(super) fn show(&mut self, ctx: &Context, language: &Translation, ime: bool) -> bool {
        let tr = |text: &'static str| language.text(text);
        let width = (ctx.content_rect().width() - 40.0).clamp(120.0, 504.0);
        let height = (ctx.content_rect().height() - 130.0).clamp(36.0, 360.0);
        let result = egui::Modal::new(Id::new("help-dialog")).show(ctx, |ui| {
            ui.set_width(width);
            let mut page = self.page;
            ui.heading(tr(if page == Page::WhatsNew {
                page.title()
            } else {
                Page::About.title()
            }));
            if page != Page::WhatsNew {
                ui.horizontal_wrapped(|ui| {
                    for tab in [Page::About, Page::Authors, Page::Notices] {
                        let response = ui.selectable_label(page == tab, tr(tab.title()));
                        if response.clicked() {
                            page = tab;
                            response.request_focus();
                        }
                        project_focus(ui, response);
                    }
                });
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt(page)
                .animated(false)
                .auto_shrink([false, true])
                .max_height(height)
                .show(ui, |ui| {
                    if !ime {
                        let delta = ui.input_mut(|input| {
                            if input.consume_key(Modifiers::NONE, Key::PageDown) {
                                -height
                            } else if input.consume_key(Modifiers::NONE, Key::PageUp) {
                                height
                            } else {
                                0.0
                            }
                        });
                        if delta != 0.0 {
                            ui.scroll_with_delta(vec2(0.0, delta));
                        }
                    }
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    content(ui, page, language, self.releases);
                });
            self.page = page;
            ui.separator();
            let close = ui.add(quiet_button(tr("Close")));
            if std::mem::take(&mut self.initial_focus) {
                close.request_focus();
            }
            project_focus(ui, close).clicked()
        });
        let closed = result.is_top_modal && (result.inner || (!ime && result.should_close()));
        if closed {
            if let Some(source) = self.source {
                ctx.data_mut(|data| data.insert_temp(Id::new(RETURN_FOCUS), source));
            }
            ctx.request_repaint();
        }
        closed
    }
}

pub(super) fn menu(
    ui: &mut Ui,
    language: &Translation,
    prefs: &crate::settings::Preferences,
    actions: &mut Vec<Action>,
    return_focus: Option<Id>,
) -> Id {
    use crate::settings::Shortcut;
    let mut page = None;
    let mut opened_docs = false;
    let menu = ui.menu_button(language.text("Help"), |ui| {
        let button = |ui: &mut Ui, title, id| {
            let button = egui::Button::new(language.text(title));
            let shortcut = prefs.label(ui.ctx(), id);
            ui.add(if shortcut.is_empty() {
                button
            } else {
                button.shortcut_text(shortcut)
            })
        };
        let docs = button(ui, "Documentation", Shortcut::Documentation);
        if project_focus(ui, docs).clicked() {
            documentation::Page::Home.open(ui.ctx());
            opened_docs = true;
            ui.close();
        }
        let update = button(ui, "Check for updates…", Shortcut::CheckUpdates);
        if project_focus(ui, update).clicked() {
            actions.push(Action::OpenUpdates { check: true });
            ui.close();
        }
        for (item, id) in [
            (Page::WhatsNew, Shortcut::WhatsNew),
            (Page::About, Shortcut::About),
        ] {
            let response = button(ui, item.title(), id);
            if project_focus(ui, response).clicked() {
                page = Some(item);
                ui.close();
            }
        }
    });
    if let Some(page) = page {
        actions.push(Action::OpenHelp(Dialog {
            page,
            source: Some(return_focus.unwrap_or(menu.response.id)),
            releases: release_notes::Range::Current,
            initial_focus: true,
        }));
    } else if opened_docs
        || (menu.inner.is_some() && ui.input(|input| input.key_pressed(Key::Escape)))
    {
        menu.response.request_focus();
    }
    opener_focus(ui, menu.response).id
}

pub(super) fn version_button(
    ui: &mut Ui,
    language: &Translation,
    last_seen: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let unseen = release_notes::Range::unseen(last_seen).is_some();
    let tooltip = language.text(Page::WhatsNew.title());
    let caption = if unseen {
        format!("v{VERSION} · {}", language.text("New"))
    } else {
        format!("v{VERSION}")
    };
    let response = ui.small_button(&caption).on_hover_text(tooltip);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            response.enabled(),
            format!("{tooltip} · {caption}"),
        )
    });
    crate::connections::assistant_manual::outline(ui, &response, "ui:status.version");
    open_notes(ui, response, actions);
}

pub(super) fn welcome_notes(ui: &mut Ui, language: &Translation, actions: &mut Vec<Action>) {
    let response = ui.link(format!(
        "{} (v{VERSION})",
        language.text(Page::WhatsNew.title())
    ));
    open_notes(ui, response, actions);
}

fn open_notes(ui: &Ui, response: egui::Response, actions: &mut Vec<Action>) {
    let response = opener_focus(ui, response);
    if response.clicked() {
        actions.push(Action::OpenHelp(Dialog {
            page: Page::WhatsNew,
            source: Some(response.id),
            releases: release_notes::Range::Current,
            initial_focus: true,
        }));
    }
}

pub(super) fn opener_focus(ui: &Ui, response: egui::Response) -> egui::Response {
    let pending = Id::new(RETURN_FOCUS);
    if ui.data(|data| data.get_temp::<Id>(pending)) == Some(response.id) {
        // egui still blocks the underlying layer on the frame after dismissal.
        if ui.memory(|memory| memory.allows_interaction(ui.layer_id())) {
            response.request_focus();
            ui.data_mut(|data| data.remove::<Id>(pending));
        } else {
            ui.ctx().request_repaint();
        }
    }
    project_focus(ui, response)
}

fn content(ui: &mut Ui, page: Page, language: &Translation, releases: release_notes::Range) {
    let tr = |text: &'static str| language.text(text);
    match page {
        Page::About => {
            ui.label(strong("NDMS", 19.0));
            ui.label(format!("{}  {VERSION}", tr("Desktop version")));
            // Both ndms-desktop and ndms-engine inherit workspace.package.version.
            ui.label(format!("{}  {VERSION}", tr("NDMS Rust engine")));
            ui.label(tr("Rust port of Nota."));
            ui.label(tr("Original Nota © 2026 Nota DAW Team and contributors."));
            ui.label("AGPL-3.0-only");
        }
        Page::Authors => {
            for line in AUTHORS.lines().filter(|line| !line.starts_with('#')) {
                if line.is_empty() {
                    ui.add_space(5.0);
                } else {
                    ui.label(tr(line.trim()));
                }
            }
        }
        Page::Notices => {
            ui.label(tr("Cargo dependency notices in the NDMS source tree"));
            ui.label(egui::RichText::new("packaging/cargo-notices/").monospace());
            ui.label(strong("Signalsmith Stretch", 14.0));
            ui.label(STRETCH_NOTICE.trim());
            ui.label(strong("Signalsmith Linear", 14.0));
            ui.label(LINEAR_NOTICE.trim());
        }
        Page::WhatsNew => release_notes::show(ui, language, releases),
    }
}

#[cfg(test)]
mod tests;
