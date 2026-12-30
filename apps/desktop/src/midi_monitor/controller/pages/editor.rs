// SPDX-License-Identifier: AGPL-3.0-only
// Page editing follows Nota's DevicePageEditor.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! The window that edits every page a controller's knobs walk on one type of device.

use super::*;
use crate::settings::Translation;

const REQUEST: &str = "controller-page-editor";
const MAX_PAGES: usize = 1024;

/// The device whose type a card's menu asks to edit.
#[derive(Clone)]
pub(in crate::midi_monitor::controller) struct Request {
    name: String,
    knobs: Arc<[DeviceKnob]>,
    type_key: Option<String>,
}

impl Request {
    pub fn new(name: String, knobs: Vec<DeviceKnob>, type_key: Option<String>) -> Self {
        Self {
            name,
            knobs: knobs.into(),
            type_key,
        }
    }
}

/// The entry in a device card's menu.
pub(crate) fn menu(
    ui: &mut Ui,
    label: &str,
    name: impl FnOnce() -> String,
    knobs: Vec<DeviceKnob>,
    type_key: Option<String>,
) {
    if !ui
        .add_enabled(
            !knobs.is_empty() || type_key.is_some(),
            egui::Button::new(label),
        )
        .clicked()
    {
        return;
    }
    let request = Request::new(name(), knobs, type_key);
    ui.data_mut(|data| data.insert_temp(egui::Id::new(REQUEST), Some(request)));
    ui.ctx()
        .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
    ui.close();
}

/// A page while its name is being typed.
struct Draft {
    name: String,
    params: [Option<String>; 8],
}

impl Draft {
    fn new(page: &Page) -> Self {
        let mut params = page.params.iter().cloned();
        Self {
            name: page.name.clone().unwrap_or_default(),
            params: std::array::from_fn(|_| params.next().flatten()),
        }
    }

    fn page(&self) -> Page {
        let name = self.name.trim();
        let used = self.params.iter().rposition(Option::is_some);
        Page {
            name: (!name.is_empty()).then(|| name.to_owned()),
            params: self.params[..used.map_or(0, |last| last + 1)].to_vec(),
        }
    }

    fn title(&self, index: usize, language: &Translation) -> String {
        let number = format!("{} {}", language.text("Page"), index + 1);
        match self.name.trim() {
            "" => number,
            name => format!("{number} — {name}"),
        }
    }
}

pub(in crate::midi_monitor::controller) struct Editor {
    generation: u64,
    device: String,
    key: String,
    params: Vec<(usize, String)>,
    pages: Vec<Draft>,
    page: usize,
    edited: bool,
}

impl Editor {
    pub fn open(request: &Request, session: &ProjectSession, layout: &Layout) -> Option<Self> {
        let key = Focus::of(session, &request.knobs)
            .map(|focus| focus.key)
            .or_else(|| request.type_key.clone())?;
        let params: Vec<_> = request
            .knobs
            .iter()
            .filter_map(DeviceKnob::parameter)
            .map(|(index, name)| (index, name.to_owned()))
            .collect();
        let mut pages = layout.pages(&key, &params);
        // DevicePageEditor.cs:48: start with one empty page when the plug-in is not yet loaded.
        if pages.is_empty() {
            pages.push(Page {
                name: None,
                params: Vec::new(),
            });
        }
        Some(Self {
            generation: session.stamp().generation,
            device: request.name.clone(),
            edited: layout.edited(&key).is_some(),
            key,
            params,
            pages: pages.iter().map(Draft::new).collect(),
            page: 0,
        })
    }

    pub fn save(self) -> Edit {
        Edit {
            key: self.key,
            pages: Some(self.pages.iter().map(Draft::page).collect()),
        }
    }

    /// The parameter that a slot names, unless the device no longer has it.
    fn parameter(&self, reference: &str) -> Option<&(usize, String)> {
        let params = self.params.iter().map(|(index, name)| (*index, &**name));
        let index = find(&self.key, reference, params)?;
        self.params.iter().find(|(known, _)| *known == index)
    }

    #[cfg(test)]
    pub fn names(&self, page: usize) -> Vec<&str> {
        let slots = self.pages[page].params.iter().flatten();
        slots
            .map(|slot| self.parameter(slot).map_or(&**slot, |(_, name)| name))
            .collect()
    }

    #[cfg(test)]
    pub fn bind(&mut self, page: usize, knob: usize, reference: Option<&str>) {
        self.pages[page].params[knob] = reference.map(str::to_owned);
    }

    fn list(&mut self, ui: &mut Ui, language: &Translation) {
        egui::ScrollArea::vertical()
            .id_salt("pages")
            .max_height(230.0)
            .show(ui, |ui| {
                for (index, page) in self.pages.iter().enumerate() {
                    let title = page.title(index, language);
                    ui.selectable_value(&mut self.page, index, title);
                }
            });
        ui.horizontal(|ui| {
            let count = self.pages.len();
            let button = |ui: &mut Ui, text: &'static str, name, enabled| {
                let button = egui::Button::new(language.text(text)).small();
                let response = ui.add_enabled(enabled, button);
                let name = language.text(name);
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_label(name));
                response.on_hover_text(name).clicked()
            };
            let [add, remove, up, down] = [
                button(ui, "Add", "Add page", count < MAX_PAGES),
                button(ui, "Remove", "Remove page", count > 1),
                button(ui, "↑", "Move page up", self.page > 0),
                button(ui, "↓", "Move page down", self.page + 1 < count),
            ];
            if add {
                self.page += 1;
                let blank = Draft {
                    name: String::new(),
                    params: Default::default(),
                };
                self.pages.insert(self.page, blank);
            } else if remove {
                self.pages.remove(self.page);
                self.page = self.page.min(count - 2);
            } else if up {
                self.pages.swap(self.page, self.page - 1);
                self.page -= 1;
            } else if down {
                self.pages.swap(self.page, self.page + 1);
                self.page += 1;
            }
        });
    }

    fn knobs(&mut self, ui: &mut Ui, language: &Translation) {
        let name = ui.label(language.text("Page name"));
        let text = &mut self.pages[self.page].name;
        ui.add(egui::TextEdit::singleline(text).char_limit(256))
            .labelled_by(name.id);
        ui.end_row();
        for knob in 0..8 {
            let label = ui.label(format!("{} {}", language.text("Knob"), knob + 1));
            let slot = self.pages[self.page].params[knob].as_deref();
            let current = slot.and_then(|slot| self.parameter(slot));
            let text = match (slot, current) {
                (None, _) => RichText::new(language.text("Empty")).weak(),
                (_, Some((_, name))) => RichText::new(name),
                // A renamed or removed parameter stays until the musician replaces it.
                (Some(slot), None) => RichText::new(slot).weak().strikethrough(),
            };
            let mut picked = None;
            egui::ComboBox::from_id_salt(("page-knob", knob))
                .width(240.0)
                .selected_text(text)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(slot.is_none(), language.text("Empty"))
                        .clicked()
                    {
                        picked = Some(None);
                    }
                    for parameter in &self.params {
                        let chosen = current == Some(parameter);
                        if ui.selectable_label(chosen, &parameter.1).clicked() {
                            picked = Some(Some(reference(&self.key, parameter.0, &parameter.1)));
                        }
                    }
                    if picked.is_some() {
                        ui.close();
                    }
                })
                .response
                .labelled_by(label.id);
            if let Some(picked) = picked {
                self.pages[self.page].params[knob] = picked;
            }
            ui.end_row();
        }
    }
}

impl Controller {
    /// Shows the editor that a device card asked for, as a dialog of the main window
    /// (MainWindow.Controllers.cs:80).
    pub(in crate::midi_monitor) fn show_page_editor(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        language: &Translation,
    ) {
        let request = ctx.data_mut(|data| {
            data.remove_temp::<Option<Request>>(egui::Id::new(REQUEST))
                .flatten()
        });
        if let Some(request) = request {
            self.page_editor =
                session.and_then(|session| Editor::open(&request, session, &self.pages.layout));
        }
        let generation = session.map(|session| session.stamp().generation);
        let Some(mut editor) = self
            .page_editor
            .take()
            .filter(|editor| Some(editor.generation) == generation)
        else {
            return;
        };
        if !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            return;
        }
        let mut save = None;
        let mut cancel = false;
        let title = format!("{} · {}", language.text("Controller pages"), editor.device);
        let dialog = egui::Modal::new(egui::Id::new("controller-pages")).show(ctx, |ui| {
            ui.heading(&title);
            ui.label(secondary(language.text(
                "Pages apply to every device of this type, in every project.",
            )));
            if self.pages.blocked {
                let blocked =
                    "The pages in this project could not be read, so they cannot be changed.";
                ui.label(secondary(language.text(blocked)).color(crate::theme::role("Warning")));
            }
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| editor.list(ui, language));
                ui.add_space(16.0);
                egui::Grid::new("controller-page-knobs")
                    .num_columns(2)
                    .show(ui, |ui| editor.knobs(ui, language));
            });
            ui.separator();
            ui.horizontal(|ui| {
                let change = |ui: &mut Ui, label, enabled| {
                    let button = egui::Button::new(language.text(label));
                    ui.add_enabled(enabled && !self.pages.blocked, button)
                        .clicked()
                };
                if change(ui, "Reset pages", editor.edited) {
                    save = Some(false);
                }
                if change(ui, "Save", true) {
                    save = Some(true);
                }
                cancel = ui.button(language.text("Cancel")).clicked();
            });
        });
        dialog
            .response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Window, true, &title));
        if let Some(save) = save {
            self.apply_page(if save {
                editor.save()
            } else {
                Edit {
                    key: editor.key,
                    pages: None,
                }
            });
            ctx.request_repaint();
        } else if !cancel {
            self.page_editor = Some(editor);
        }
    }
}
