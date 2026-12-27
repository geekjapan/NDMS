// SPDX-License-Identifier: AGPL-3.0-only
// Palette and tool form workflow adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, Id, Key, Modifiers, Ui};
use ndms_scripts::{ParameterKind, ToolAccess, ToolParameter};
use ndms_session::{ClipId, Stamp};
use serde_json::{Map, Value};

use crate::editor::Editor;
use crate::scripting::PaletteTool;
use crate::{Action, Desktop, Workspace, theme};

pub(crate) struct Palette {
    return_focus: Option<Id>,
    generation: u64,
    target: Option<(Stamp, ClipId)>,
    query: String,
    index: usize,
    focus_search: bool,
    form: Option<Form>,
}

enum ResultItem<'a> {
    Transform {
        name: &'static str,
        description: &'static str,
        target: Option<(Stamp, ClipId)>,
    },
    Tool(&'a PaletteTool),
}

impl ResultItem<'_> {
    fn text(&self) -> (&str, &str, &'static str) {
        match self {
            Self::Transform {
                name, description, ..
            } => (name, description, "Piano roll · Transform"),
            Self::Tool(tool) => (
                &tool.title,
                &tool.declaration.description,
                "Your tools · Script",
            ),
        }
    }

    fn matches(&self, query: &str) -> bool {
        let (name, description, category) = self.text();
        let search = format!("{name} {description} {category}").to_lowercase();
        query.split_whitespace().all(|word| search.contains(word))
    }

    fn enabled(&self) -> bool {
        !matches!(self, Self::Transform { target: None, .. })
    }
}

pub(crate) fn shortcut(ctx: &Context) -> bool {
    let chord = Modifiers::COMMAND | Modifiers::SHIFT;
    ctx.input_mut(|input| {
        if !input.focused {
            return false;
        }
        let pressed = input.events.iter().any(|event| {
            matches!(event,
                egui::Event::Key { key: Key::P, repeat: false, pressed: true, modifiers, .. }
                    if modifiers.matches_exact(chord)
            )
        });
        if pressed {
            input.consume_key(chord, Key::P);
        }
        pressed
    })
}

pub(crate) fn shortcut_label(ctx: &Context) -> String {
    ctx.format_shortcut(&egui::KeyboardShortcut::new(
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::P,
    ))
}

impl Desktop {
    pub(crate) fn palette_available(&self) -> bool {
        self.workspace.is_some()
            && !self.show_welcome
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && !self.recording.busy()
            && !self.exit_approved
    }

    pub(crate) fn toggle_palette(&mut self, ctx: &Context) {
        if let Some(palette) = self.palette.take() {
            palette.restore_focus(ctx);
        } else if self.palette_available()
            && let Some(workspace) = &self.workspace
        {
            self.palette = Some(Palette::new(ctx, workspace));
        }
        ctx.request_repaint();
    }

    pub(crate) fn show_palette(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let available = self.palette_available();
        let Some(palette) = &mut self.palette else {
            return;
        };
        if !available {
            self.toggle_palette(ctx);
            return;
        }
        let workspace = self.workspace.as_ref().expect("palette requires a project");
        if workspace.session.stamp().generation != palette.generation {
            self.toggle_palette(ctx);
            return;
        }
        let tool = self.scripts.palette_tool(&workspace.session);
        let modal = egui::Modal::new(Id::new("command-palette")).show(ctx, |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 36.0).clamp(0.0, 484.0));
            ui.heading("Command palette");
            if let Some(form) = &mut palette.form {
                let outcome = form.show(ui, tool.as_ref(), workspace);
                if matches!(outcome, FormOutcome::Cancel) {
                    palette.form = None;
                    palette.focus_search = true;
                }
                if let FormOutcome::Run(action) = outcome {
                    return Some(Action::RunPaletteTool(action));
                }
                None
            } else {
                palette.search(ui, tool.as_ref(), workspace)
            }
        });
        if let Some(action) = modal.inner {
            self.toggle_palette(ctx);
            actions.push(action);
        } else if modal.backdrop_response.clicked() {
            self.toggle_palette(ctx);
        } else if modal.should_close() {
            if palette.form.take().is_some() {
                palette.focus_search = true;
                ctx.request_repaint();
            } else {
                self.toggle_palette(ctx);
            }
        }
    }

    pub(crate) fn open_palette_transform(
        &mut self,
        stamp: Stamp,
        clip: ClipId,
        name: &'static str,
        ctx: &Context,
    ) {
        if self.palette_available()
            && let Some(workspace) = &mut self.workspace
            && palette_target(workspace) == Some((stamp, clip))
        {
            workspace.editor.queue_palette_transform(stamp, clip, name);
            self.editor_visible = true;
            ctx.request_repaint();
        }
    }
}

fn palette_target(workspace: &Workspace) -> Option<(Stamp, ClipId)> {
    Editor::palette_target(
        &workspace.session,
        &workspace.song,
        workspace.arrangement.selection,
    )
    .map(|clip| (workspace.session.stamp(), clip))
}

impl Palette {
    fn new(ctx: &Context, workspace: &Workspace) -> Self {
        Self {
            return_focus: ctx.memory(|memory| memory.focused()),
            generation: workspace.session.stamp().generation,
            target: palette_target(workspace),
            query: String::new(),
            index: 0,
            focus_search: true,
            form: None,
        }
    }

    fn restore_focus(&self, ctx: &Context) {
        if let Some(id) = self.return_focus {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
    }

    fn search(
        &mut self,
        ui: &mut Ui,
        tool: Option<&PaletteTool>,
        workspace: &Workspace,
    ) -> Option<Action> {
        let (up, down, enter) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::Enter),
            )
        });
        let search = theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search commands")
                .desired_width(f32::INFINITY)
                .char_limit(256),
        );
        if std::mem::take(&mut self.focus_search) {
            search.request_focus();
        }
        if search.changed() {
            self.index = 0;
        }
        let query = self.query.to_lowercase();
        let target = self
            .target
            .filter(|target| Some(*target) == palette_target(workspace));
        let results: Vec<_> = tool
            .into_iter()
            .map(ResultItem::Tool)
            .chain(
                Editor::palette_transforms().map(|(name, description)| ResultItem::Transform {
                    name,
                    description,
                    target,
                }),
            )
            .filter(|item| item.matches(&query))
            .collect();

        if results.is_empty() {
            ui.label("No matching commands");
            return None;
        }
        self.index = self
            .index
            .saturating_sub(usize::from(up))
            .saturating_add(usize::from(down))
            .min(results.len() - 1);
        let mut picked = enter.then_some(self.index);
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for (index, item) in results.iter().enumerate() {
                    let (name, description, category) = item.text();
                    let row = ui
                        .add_enabled(
                            item.enabled(),
                            egui::Button::selectable(
                                index == self.index,
                                format!("{name}   ·   {category}"),
                            ),
                        )
                        .on_hover_text(description)
                        .on_disabled_hover_text("Select a MIDI clip");
                    if (search.changed() || up || down) && index == self.index {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        picked = Some(index);
                    }
                }
            });
        match results.get(picked?)? {
            ResultItem::Transform {
                name,
                target: Some((stamp, clip)),
                ..
            } => Some(Action::OpenPaletteTransform(*stamp, *clip, name)),
            ResultItem::Tool(tool) if tool.declaration.params.is_empty() => {
                Some(Action::RunPaletteTool((*tool).clone().run(Map::new())))
            }
            ResultItem::Tool(tool) => {
                self.form = Some(Form::new((*tool).clone()));
                ui.ctx().request_repaint();
                None
            }
            ResultItem::Transform { target: None, .. } => None,
        }
    }
}

struct Form {
    tool: PaletteTool,
    fields: Vec<Field>,
    focus_first: bool,
}

enum FormOutcome {
    Wait,
    Cancel,
    Run(crate::scripting::ScriptAction),
}

impl Form {
    fn new(tool: PaletteTool) -> Self {
        let fields = tool.declaration.params.values().map(Field::new).collect();
        Self {
            tool,
            fields,
            focus_first: true,
        }
    }

    fn arguments(&self) -> Result<Map<String, Value>, String> {
        let values = self
            .tool
            .declaration
            .params
            .iter()
            .zip(&self.fields)
            .try_fold(
                Map::new(),
                |mut values, ((name, parameter), field)| -> Result<_, String> {
                    if let Some(value) = field
                        .value(parameter.kind)
                        .map_err(|error| format!("{name}: {error}"))?
                    {
                        values.insert(name.clone(), value);
                    }
                    Ok(values)
                },
            )?;
        self.tool.declaration.validate_arguments(&values)?;
        Ok(values)
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        current: Option<&PaletteTool>,
        workspace: &Workspace,
    ) -> FormOutcome {
        ui.label(&self.tool.title);
        ui.label(match self.tool.declaration.can {
            ToolAccess::Read => "Reads the project",
            ToolAccess::Change => "Changes the project",
            ToolAccess::Destroy => {
                "Can delete project content. Destructive edits require confirmation."
            }
        });
        let current = current == Some(&self.tool);
        let enter = !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        egui::ScrollArea::vertical()
            .max_height(270.0)
            .show(ui, |ui| {
                ui.add_enabled_ui(current, |ui| {
                    for (index, ((name, parameter), field)) in self
                        .tool
                        .declaration
                        .params
                        .iter()
                        .zip(&mut self.fields)
                        .enumerate()
                    {
                        ui.push_id(name, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let label = ui.label(name);
                                let field =
                                    field.show(ui, parameter, workspace).labelled_by(label.id);
                                if index == 0 && self.focus_first {
                                    field.request_focus();
                                }
                                if let Some(unit) = &parameter.unit {
                                    ui.label(unit);
                                }
                            });
                        });
                    }
                });
            });
        self.focus_first = false;
        let arguments = if current {
            self.arguments()
        } else {
            Err("The reviewed tool changed or its approval ended.".into())
        };
        if let Err(error) = &arguments {
            ui.colored_label(theme::DANGER, error);
        }
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                return FormOutcome::Cancel;
            }
            let run = ui
                .add_enabled(arguments.is_ok(), theme::primary_button("Run"))
                .clicked();
            if (run || enter)
                && let Ok(arguments) = arguments
            {
                return FormOutcome::Run(self.tool.clone().run(arguments));
            }
            FormOutcome::Wait
        })
        .inner
    }
}

enum Field {
    Text(String),
    Number(String),
    Range { value: f64, min: f64, max: f64 },
    Toggle(bool),
    Choice(String),
    Track(Option<u32>),
}

impl Field {
    fn new(parameter: &ToolParameter) -> Self {
        let default = parameter.default.as_ref();
        match parameter.kind {
            ParameterKind::Text => Self::Text(
                default
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            ),
            ParameterKind::Bool => {
                Self::Toggle(default.and_then(Value::as_bool).unwrap_or_default())
            }
            ParameterKind::Choice => Self::Choice(
                default
                    .and_then(Value::as_str)
                    .or_else(|| parameter.options.as_ref()?.first().map(String::as_str))
                    .unwrap_or_default()
                    .to_owned(),
            ),
            ParameterKind::Track => Self::Track(
                default
                    .and_then(Value::as_f64)
                    .filter(|id| (1.0..=f64::from(u32::MAX)).contains(id))
                    .map(|id| id as u32),
            ),
            kind => {
                if matches!(kind, ParameterKind::Number | ParameterKind::Int)
                    && let Some((mut min, mut max)) = parameter.min.zip(parameter.max)
                {
                    if kind == ParameterKind::Int {
                        min = min.ceil().max(-9_007_199_254_740_991.0);
                        max = max.floor().min(9_007_199_254_740_991.0);
                    }
                    if min.is_finite() && max.is_finite() && (max - min).is_finite() && min < max {
                        return Self::Range {
                            value: default.and_then(Value::as_f64).unwrap_or(min),
                            min,
                            max,
                        };
                    }
                }
                Self::Number(default.map(Value::to_string).unwrap_or_default())
            }
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        parameter: &ToolParameter,
        workspace: &Workspace,
    ) -> egui::Response {
        let response = match self {
            Self::Text(text) => theme::text_edit(
                ui,
                egui::TextEdit::singleline(text)
                    .char_limit(1024)
                    .desired_width(200.0),
            ),
            Self::Number(number) => theme::text_edit(
                ui,
                egui::TextEdit::singleline(number)
                    .char_limit(32)
                    .desired_width(80.0)
                    .hint_text("Default"),
            ),
            Self::Range { value, min, max } => {
                let slider = egui::Slider::new(value, *min..=*max);
                ui.add(if parameter.kind == ParameterKind::Int {
                    slider.integer()
                } else {
                    slider
                })
            }
            Self::Toggle(value) => ui.checkbox(value, "Yes"),
            Self::Choice(value) => {
                egui::ComboBox::from_id_salt("choice")
                    .selected_text(value.as_str())
                    .show_ui(ui, |ui| {
                        for option in parameter.options.iter().flatten() {
                            ui.selectable_value(value, option.clone(), option);
                        }
                    })
                    .response
            }
            Self::Track(value) => {
                let tracks = workspace.song.tracks.iter().filter_map(|track| {
                    u32::try_from(u64::from(track.id))
                        .ok()
                        .map(|id| (id, track.title.as_str()))
                });
                if value.is_some_and(|id| !tracks.clone().any(|(track, _)| track == id)) {
                    *value = None;
                }
                let label = tracks
                    .clone()
                    .find_map(|(id, name)| (*value == Some(id)).then_some(name))
                    .unwrap_or("Selected track");
                egui::ComboBox::from_id_salt("track")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(value, None, "Selected track");
                        for (id, name) in tracks {
                            ui.selectable_value(value, Some(id), name);
                        }
                    })
                    .response
            }
        };
        response.on_hover_text(parameter.description.as_deref().unwrap_or_default())
    }

    fn value(&self, kind: ParameterKind) -> Result<Option<Value>, &'static str> {
        let value = match self {
            Self::Text(text) | Self::Choice(text) => Value::from(text.as_str()),
            Self::Toggle(value) => Value::from(*value),
            Self::Track(track) => return Ok(track.map(Value::from)),
            Self::Range { value, .. } if kind == ParameterKind::Int => Value::from(*value as i64),
            Self::Range { value, .. } => Value::from(*value),
            Self::Number(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return Ok(None);
                }
                let value = text.parse::<f64>().map_err(|_| "enter a number")?;
                if !value.is_finite() {
                    return Err("enter a finite number");
                }
                if kind == ParameterKind::Number {
                    Value::from(value)
                } else {
                    if value.fract() != 0.0 || value.abs() > 9_007_199_254_740_991.0 {
                        return Err("enter an integer");
                    }
                    Value::from(value as i64)
                }
            }
        };
        Ok(Some(value))
    }
}

#[cfg(test)]
mod tests;
