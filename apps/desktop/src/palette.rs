// SPDX-License-Identifier: AGPL-3.0-only
// Palette and tool form workflow adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, Id, Key, Modifiers, Ui};
use ndms_scripts::{ParameterKind, ToolAccess, ToolParameter};
use ndms_session::{ClipId, Stamp};
use serde_json::{Map, Value};

use crate::editor::Editor;
use crate::record::RecordingAction;
use crate::scripting::PaletteTool;
use crate::settings::Shortcut;
use crate::{Action, Desktop, Workspace, theme};

mod devices;
pub(crate) use devices::{Insert, UndoNotice};

pub(crate) struct Palette {
    generation: u64,
    target: Option<(Stamp, ClipId)>,
    query: String,
    index: usize,
    selected_tool: Option<PaletteTool>,
    selected_device: Option<devices::ItemId>,
    device_target: devices::Target,
    device_notice: Option<String>,
    focus_search: bool,
    form: Option<Form>,
}

#[derive(Clone, Copy)]
enum PaletteCommand {
    TapTempo,
    RetryTake,
    ToggleAutomationMode,
    ToggleClipTrackMode,
    EditSelectedClips,
    FadeAtSplits,
    ShowScripts,
    ImportCustomDevice,
}

enum ResultItem<'a> {
    Command {
        command: PaletteCommand,
        name: &'static str,
        category: &'static str,
        aliases: &'static str,
        enabled: bool,
        shortcut: String,
    },
    Transform {
        name: &'static str,
        description: &'static str,
        target: Option<(Stamp, ClipId)>,
    },
    Tool(&'a PaletteTool),
    Device(&'a devices::Entry),
}

impl ResultItem<'_> {
    fn text(&self) -> (&str, &str, &'static str) {
        match self {
            Self::Command {
                name,
                aliases,
                category,
                ..
            } => (name, aliases, category),
            Self::Transform {
                name, description, ..
            } => (name, description, "Piano roll · Transform"),
            Self::Device(device) => (&device.name, "", device.category()),
            Self::Tool(tool) => (
                &tool.title,
                &tool.declaration.description,
                "Your tools · Script",
            ),
        }
    }

    fn matches(&self, query: &str) -> bool {
        let (name, description, category) = self.text();
        let search = match self {
            Self::Tool(tool) => format!(
                "{name} {description} {category} {} {}",
                tool.declaration.name,
                tool.declaration.mcp_name(),
            ),
            _ => format!("{name} {description} {category}"),
        }
        .to_lowercase();
        query.split_whitespace().all(|word| search.contains(word))
    }

    fn enabled(&self) -> bool {
        !matches!(
            self,
            Self::Transform { target: None, .. } | Self::Command { enabled: false, .. }
        )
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
            && !self.strata_busy()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && (!self.recording.busy() || self.recording.can_retry_take())
            && !self.exit_approved
    }

    pub(crate) fn toggle_palette(&mut self, ctx: &Context) {
        if self.palette.take().is_some() {
            if let Some(id) = self.palette_return_focus {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
        } else if self.palette_available()
            && let Some(workspace) = &self.workspace
        {
            self.palette_return_focus = ctx.memory(|memory| memory.focused());
            let target = devices::Target::snapshot(self, ctx, workspace);
            self.palette = Some(Palette::new(workspace, target));
        }
        ctx.request_repaint();
    }

    pub(crate) fn show_palette(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if self.palette.is_none() {
            // The previous modal layer can still reject widget focus during this frame's layout.
            if let Some(id) = self.palette_return_focus.take()
                && self.palette_available()
                && ctx
                    .read_response(id)
                    .is_some_and(|response| response.enabled())
            {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
            return;
        }
        if !self.palette_available() {
            self.toggle_palette(ctx);
            return;
        }
        let can_edit = !self.recording.busy();
        let can_insert =
            can_edit && !self.device_editing_blocked() && !self.ime_active && !self.ime_input;
        let user_presets = if can_insert {
            devices::user_presets(&self.browser)
        } else {
            Vec::new()
        };
        let language = self.settings.preview().language;
        let workspace = self.workspace.as_ref().expect("palette requires a project");
        let arrangement = self.view == crate::View::Arrangement;
        let midi_selection = Editor::palette_target(
            &workspace.session,
            &workspace.song,
            workspace.arrangement.selection,
        )
        .is_some();
        let commands = [
            ResultItem::Command {
                command: PaletteCommand::TapTempo,
                category: "Transport",
                name: language.text("Tap tempo"),
                aliases: "Tap tempo bpm beat tap",
                enabled: self.can_tap_tempo(),
                shortcut: String::new(),
            },
            ResultItem::Command {
                command: PaletteCommand::RetryTake,
                category: "Transport",
                name: language.text("Discard and retry take"),
                aliases: "Discard and retry take undo restart retry discard take again redo record over punch retake",
                enabled: self.recording.can_retry_take() && !self.ime_active && !self.ime_input,
                shortcut: self.settings.current.label(ctx, Shortcut::RetryTake),
            },
            ResultItem::Command {
                command: PaletteCommand::ToggleAutomationMode,
                name: language.text("Toggle automation mode"),
                category: "View",
                aliases: "Toggle automation mode envelopes lanes",
                enabled: true,
                shortcut: self.settings.current.label(ctx, Shortcut::AutomationMode),
            },
            ResultItem::Command {
                command: PaletteCommand::ToggleClipTrackMode,
                name: language.text("Toggle clip editor track mode"),
                category: "Piano roll",
                aliases: "Track mode whole track all clips every clip piano roll",
                enabled: arrangement,
                shortcut: String::new(),
            },
            ResultItem::Command {
                command: PaletteCommand::EditSelectedClips,
                name: language.text("Edit selected clips together"),
                category: "Piano roll",
                aliases: "Multi clip editing arrangement selected MIDI clips",
                enabled: arrangement
                    && midi_selection
                    && !workspace
                        .arrangement
                        .additional_midi_selections(&workspace.session, &workspace.song)
                        .is_empty(),
                shortcut: String::new(),
            },
            ResultItem::Command {
                command: PaletteCommand::FadeAtSplits,
                category: "Arrangement",
                name: "Fade at splits",
                aliases: "fade crossfade declick",
                enabled: arrangement
                    && can_edit
                    && !workspace
                        .arrangement
                        .fade_selected_splits(&workspace.session, &workspace.song)
                        .is_empty(),
                shortcut: String::new(),
            },
            ResultItem::Command {
                command: PaletteCommand::ImportCustomDevice,
                category: "Devices",
                name: "Import custom device…",
                aliases: "Import custom DSP notadevice patch saved device library",
                enabled: can_insert && self.browser.saved_devices.available(),
                shortcut: String::new(),
            },
            ResultItem::Command {
                command: PaletteCommand::ShowScripts,
                category: "View",
                name: language.text("Show scripts"),
                aliases: "Show scripts scripting panel dock",
                enabled: true,
                shortcut: String::new(),
            },
        ];
        let palette = self.palette.as_mut().expect("checked open palette");
        if workspace.session.stamp().generation != palette.generation {
            self.toggle_palette(ctx);
            return;
        }
        let tools = if can_edit {
            self.scripts.palette_tools(&workspace.session)
        } else {
            Vec::new()
        };
        if !can_edit && palette.form.take().is_some() {
            palette.focus_search = true;
        }
        let modal = egui::Modal::new(Id::new("command-palette")).show(ctx, |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 36.0).clamp(0.0, 484.0));
            ui.heading("Command palette");
            if let Some(form) = &mut palette.form {
                let current = tools.iter().find(|tool| **tool == form.tool);
                let outcome = form.show(ui, current, workspace);
                if matches!(outcome, FormOutcome::Cancel) {
                    palette.form = None;
                    palette.focus_search = true;
                }
                if let FormOutcome::Run(action) = outcome {
                    return Some(Action::RunPaletteTool(*action));
                }
                None
            } else {
                palette.search(
                    ui,
                    &tools,
                    can_edit.then_some(workspace),
                    can_insert.then_some(user_presets.as_slice()),
                    commands,
                )
            }
        });
        if let Some(action) = modal.inner {
            if !matches!(action, Action::InsertPaletteItem(_)) {
                self.toggle_palette(ctx);
            }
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
            && !self.recording.busy()
            && let Some(workspace) = &mut self.workspace
            && palette_target(workspace) == Some((stamp, clip))
        {
            workspace.editor.queue_palette_transform(stamp, clip, name);
            self.show_selection_detail(crate::arrangement::SelectionDetail::Open, ctx);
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
    fn new(workspace: &Workspace, device_target: devices::Target) -> Self {
        Self {
            generation: workspace.session.stamp().generation,
            target: palette_target(workspace),
            query: String::new(),
            index: 0,
            selected_tool: None,
            selected_device: None,
            device_target,
            device_notice: None,
            focus_search: true,
            form: None,
        }
    }

    fn search<const N: usize>(
        &mut self,
        ui: &mut Ui,
        tools: &[PaletteTool],
        workspace: Option<&Workspace>,
        user_presets: Option<&[devices::Entry]>,
        commands: [ResultItem<'_>; N],
    ) -> Option<Action> {
        let (up, down, enter, enter_press, apply_mode, mode) = ui.input_mut(|input| {
            let enter_modifiers = input.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !modifiers.ctrl || modifiers.command => Some(*modifiers),
                _ => None,
            });
            if let Some(modifiers) = enter_modifiers.filter(|modifiers| !modifiers.is_none()) {
                input.consume_key(modifiers, Key::Enter);
            }
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::Enter),
                enter_modifiers == Some(Modifiers::NONE),
                enter_modifiers.map(devices::Mode::from),
                devices::Mode::from(enter_modifiers.unwrap_or(input.modifiers)),
            )
        });
        let search = theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search commands, devices and presets")
                .desired_width(f32::INFINITY)
                .char_limit(256),
        );
        if std::mem::take(&mut self.focus_search) {
            search.request_focus();
        }
        if search.changed() {
            self.index = 0;
            self.selected_tool = None;
            self.selected_device = None;
            self.device_notice = None;
        }
        if let Some(notice) = &self.device_notice {
            ui.label(notice);
        }
        let query = self.query.trim_start().to_lowercase();
        let prefix = query
            .chars()
            .next()
            .filter(|ch| matches!(ch, '+' | '#' | '>'));
        if query.is_empty() {
            ui.label("+ Devices · # Presets");
        }
        let query = if prefix.is_some() {
            query[1..].trim()
        } else {
            query.trim()
        };
        let target = self
            .target
            .filter(|target| Some(*target) == workspace.and_then(palette_target));
        let device_results = if prefix != Some('>') {
            user_presets.map_or_else(Vec::new, |user| devices::search(query, prefix, user))
        } else {
            Vec::new()
        };
        let results: Vec<_> = tools
            .iter()
            .map(ResultItem::Tool)
            .chain(
                workspace
                    .into_iter()
                    .flat_map(|_| Editor::palette_transforms())
                    .map(|(name, description)| ResultItem::Transform {
                        name,
                        description,
                        target,
                    }),
            )
            .chain(
                commands
                    .into_iter()
                    .filter(|item| workspace.is_some() || item.enabled()),
            )
            .filter(|item| !matches!(prefix, Some('+' | '#')) && item.matches(query))
            .chain(device_results.into_iter().map(ResultItem::Device))
            .collect();

        if results.is_empty() {
            self.selected_tool = None;
            self.selected_device = None;
            ui.label("No matching results");
            return None;
        }
        if let Some(selected) = &self.selected_tool
            && let Some(index) = results
                .iter()
                .position(|item| matches!(item, ResultItem::Tool(tool) if *tool == selected))
        {
            self.index = index;
        }
        let mut device_disappeared = false;
        if let Some(selected) = &self.selected_device {
            if let Some(index) = results.iter().position(
                |item| matches!(item, ResultItem::Device(entry) if entry.id() == *selected),
            ) {
                self.index = index;
            } else {
                device_disappeared = true;
            }
        }
        self.index = self
            .index
            .saturating_sub(usize::from(up))
            .saturating_add(usize::from(down))
            .min(results.len() - 1);
        let selected_tool = match results[self.index] {
            ResultItem::Tool(tool) => Some(tool),
            _ => None,
        };
        let changed = self.selected_tool.as_ref() != selected_tool;
        self.selected_tool = selected_tool.cloned();
        self.selected_device = match results[self.index] {
            ResultItem::Device(entry) => Some(entry.id()),
            _ => None,
        };
        let mut picked = if self.selected_device.is_some() {
            (apply_mode.is_some() && (!device_disappeared || up || down)).then_some(self.index)
        } else {
            (enter
                && (!device_disappeared || up || down)
                && (!changed || search.changed() || up || down)
                && (enter_press || !matches!(results[self.index], ResultItem::Command { .. })))
            .then_some(self.index)
        };
        if let (ResultItem::Device(entry), Some(workspace)) = (&results[self.index], workspace) {
            let target = self
                .device_target
                .destination(entry, mode, workspace)
                .map(|destination| destination.label(entry, workspace))
                .unwrap_or_else(str::to_owned);
            ui.label(target);
            let new_track = ui
                .ctx()
                .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter));
            ui.label(if entry.stage == ndms_session::DeviceKind::Instrument {
                format!("{new_track} New track · Shift+Enter Keep open")
            } else {
                "Alt+Enter Replace · Shift+Enter Keep open".into()
            });
        }
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 170.0).clamp(48.0, 260.0))
            .show(ui, |ui| {
                for (index, item) in results.iter().enumerate() {
                    let (name, description, category) = item.text();
                    let mut button = egui::Button::selectable(
                        index == self.index,
                        format!("{name}   ·   {category}"),
                    )
                    .truncate();
                    if let ResultItem::Command { shortcut, .. } = item
                        && !shortcut.is_empty()
                    {
                        button = button.shortcut_text(shortcut.as_str());
                    }
                    let destination = match (item, workspace) {
                        (ResultItem::Device(entry), Some(workspace)) => {
                            Some(self.device_target.destination(entry, mode, workspace))
                        }
                        _ => None,
                    };
                    let mut row = ui.add_enabled(
                        item.enabled() && !matches!(destination, Some(Err(_))),
                        button,
                    );
                    if let Some(Err(reason)) = destination {
                        row = row.on_disabled_hover_text(reason);
                    }
                    if matches!(item, ResultItem::Transform { .. }) {
                        row = row
                            .on_hover_text(description)
                            .on_disabled_hover_text("Select a MIDI clip");
                    }
                    if (search.changed() || up || down) && index == self.index {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        picked = Some(index);
                    }
                }
            });
        let item = results.get(picked?)?;
        if !item.enabled() {
            return None;
        }
        match item {
            ResultItem::Command { command, .. }
                if ui.input(|input| input.focused) && !egui::Popup::is_any_open(ui.ctx()) =>
            {
                Some(match command {
                    PaletteCommand::TapTempo => Action::TapTempo(ui.input(|input| input.time)),
                    PaletteCommand::RetryTake => Action::Recording(RecordingAction::RetryTake),
                    PaletteCommand::ToggleAutomationMode => Action::ToggleAutomationMode,
                    PaletteCommand::ToggleClipTrackMode => Action::ToggleClipTrackMode,
                    PaletteCommand::ShowScripts => Action::OpenScripts,
                    PaletteCommand::ImportCustomDevice => Action::ImportCustomDevice,
                    PaletteCommand::FadeAtSplits => {
                        let workspace = workspace?;
                        let commands = workspace
                            .arrangement
                            .fade_selected_splits(&workspace.session, &workspace.song);
                        Action::PanelCommands(workspace.session.stamp(), commands)
                    }
                    PaletteCommand::EditSelectedClips => Action::ShowSelectionDetail(
                        crate::arrangement::SelectionDetail::OpenSelectedMidi,
                    ),
                })
            }
            ResultItem::Command { .. } => None,
            ResultItem::Device(entry) => {
                let workspace = workspace?;
                if !ui.input(|input| input.focused) || egui::Popup::is_any_open(ui.ctx()) {
                    return None;
                }
                self.device_target
                    .destination(entry, mode, workspace)
                    .ok()?;
                Some(Action::InsertPaletteItem(Insert::new(
                    workspace.session.stamp(),
                    self.device_target,
                    entry,
                    mode,
                )))
            }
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
    Run(Box<crate::scripting::ScriptAction>),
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
                return FormOutcome::Run(Box::new(self.tool.clone().run(arguments)));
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
