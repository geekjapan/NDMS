// SPDX-License-Identifier: AGPL-3.0-only

use super::keys::Refusal;
use super::*;

#[path = "shortcuts/keys.rs"]
mod key_caps;
mod reference;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Slot {
    Primary,
    Alternative,
}

impl Slot {
    pub(super) const ALL: [Self; 2] = [Self::Primary, Self::Alternative];

    pub(super) fn default_binding(self, id: Shortcut) -> Option<KeyboardShortcut> {
        if self == Self::Primary {
            if let Some(default) = id.clip_default() {
                return Some(default);
            }
            if let Some(row) = editor_keys::row(id) {
                return Some(row.4);
            }
            return command_bindings()
                .find(|(command, ..)| *command == id)
                .map(|(_, _, binding)| binding);
        }
        if id == EditDelete {
            return Some(KeyboardShortcut::new(Modifiers::NONE, Key::Delete));
        }
        if cfg!(target_os = "macos") {
            return None;
        }
        let key = match id {
            BrowserBack => Key::ArrowLeft,
            BrowserForward => Key::ArrowRight,
            BrowserUp => Key::ArrowUp,
            _ => return None,
        };
        Some(KeyboardShortcut::new(Modifiers::ALT, key))
    }

    fn name(self) -> &'static str {
        match self {
            Self::Primary => "Primary shortcut",
            Self::Alternative => "Alternative shortcut",
        }
    }
}

impl Preferences {
    pub(super) fn slot_binding(&self, id: Shortcut, slot: Slot) -> Option<KeyboardShortcut> {
        match slot {
            Slot::Primary => {
                if self.cleared_shortcuts.contains(&id) {
                    return None;
                }
                self.shortcuts
                    .get(&id)
                    .copied()
                    .or_else(|| slot.default_binding(id))
            }
            Slot::Alternative => self
                .alternate_shortcuts
                .get(&id)
                .copied()
                .unwrap_or_else(|| {
                    // Older remapped browser actions explicitly opted out of the implicit fallback.
                    if id != EditDelete && self.shortcuts.contains_key(&id) {
                        None
                    } else {
                        slot.default_binding(id)
                    }
                }),
        }
    }

    pub(super) fn is_edited(&self, id: Shortcut) -> bool {
        Slot::ALL
            .into_iter()
            .any(|slot| self.slot_binding(id, slot) != slot.default_binding(id))
    }

    fn set_slot(&mut self, id: Shortcut, slot: Slot, binding: Option<KeyboardShortcut>) {
        match slot {
            Slot::Primary => {
                let alternative = self.slot_binding(id, Slot::Alternative);
                self.shortcuts.remove(&id);
                self.cleared_shortcuts.remove(&id);
                if let Some(binding) = binding {
                    if Some(binding) != slot.default_binding(id) {
                        self.shortcuts.insert(id, binding);
                    }
                } else if slot.default_binding(id).is_some() {
                    self.cleared_shortcuts.insert(id);
                }
                self.set_slot(id, Slot::Alternative, alternative);
            }
            Slot::Alternative => {
                self.alternate_shortcuts.remove(&id);
                if self.slot_binding(id, slot) != binding {
                    self.alternate_shortcuts.insert(id, binding);
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_shortcut(&mut self, id: Shortcut, binding: KeyboardShortcut) {
        self.set_slot(id, Slot::Primary, Some(binding));
    }

    #[cfg(test)]
    pub(crate) fn clear_test_shortcut(&mut self, id: Shortcut) {
        self.set_slot(id, Slot::Primary, None);
    }

    #[cfg(test)]
    pub(crate) fn set_test_tool_shortcut(&mut self, id: [u8; 16], binding: KeyboardShortcut) {
        self.set_slot(UserTool(id), Slot::Primary, Some(binding));
    }

    /// Editor gestures share the Escape event. Where Cancel has another key, this takes it and
    /// tells whether it was pressed. Ask only inside an active editing view, after text fields,
    /// modal windows and the command palette have claimed their keys.
    pub(crate) fn take_cancel(&self, ctx: &Context) -> Option<bool> {
        self.is_edited(EditCancel)
            .then(|| ctx.input_mut(|input| self.consume(input, EditCancel)))
    }

    /// Shows the editing views an Escape for the key that `take_cancel` took, and no other. Call
    /// it once the commands have had their keys: one of them can have Escape itself.
    pub(crate) fn finish_cancel(ctx: &Context, cancel: Option<bool>) {
        let Some(pressed) = cancel else {
            return;
        };
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    }
                )
            });
            if pressed {
                input.events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
        });
    }

    pub(crate) fn envelope_bindings(&self) -> Vec<(EnvelopeCommand, KeyboardShortcut)> {
        EnvelopeCommand::ALL
            .into_iter()
            .flat_map(|(command, ..)| {
                Slot::ALL.into_iter().filter_map(move |slot| {
                    let id = Shortcut::envelope(command);
                    let binding = self.slot_binding(id, slot)?;
                    (valid_capture(id, slot, binding)
                        && self.conflicts_for(id, slot, binding).is_empty())
                    .then_some((command, binding))
                })
            })
            .collect()
    }

    fn reset_shortcut(&mut self, id: Shortcut) {
        self.shortcuts.remove(&id);
        self.cleared_shortcuts.remove(&id);
        self.alternate_shortcuts.remove(&id);
    }

    fn reset_shortcuts(&mut self) {
        for (id, _) in shortcut_commands() {
            self.reset_shortcut(id);
        }
        self.shortcuts.retain(|id, _| !matches!(id, UserTool(_)));
        self.alternate_shortcuts
            .retain(|id, _| !matches!(id, UserTool(_)));
        self.cleared_shortcuts
            .retain(|id| !matches!(id, UserTool(_)));
    }

    fn tool_ids(&self) -> impl Iterator<Item = Shortcut> + '_ {
        self.shortcuts
            .keys()
            .chain(self.alternate_shortcuts.keys())
            .copied()
            .filter(|id| matches!(id, UserTool(_)))
            .collect::<BTreeSet<_>>()
            .into_iter()
    }

    pub(crate) fn has_tool_shortcuts(&self) -> bool {
        self.shortcuts
            .keys()
            .chain(self.alternate_shortcuts.keys())
            .any(|id| matches!(id, UserTool(_)))
    }

    pub(crate) fn consume_tool_shortcut(
        &self,
        input: &mut InputState,
        tools: &[PaletteTool],
    ) -> Option<usize> {
        if !input.focused
            || input.viewport().minimized == Some(true)
            || input.events.contains(&Event::WindowFocused(false))
        {
            return None;
        }
        let (event_index, tool_index) =
            input.events.iter().enumerate().find_map(|(index, event)| {
                if !matches!(
                    event,
                    Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                ) {
                    return None;
                }
                tools
                    .iter()
                    .position(|tool| self.keyboard_match(event, tool))
                    .map(|tool| (index, tool))
            })?;
        input.events.remove(event_index);
        // The key's own text must not reach a field that the tool opens.
        if matches!(input.events.get(event_index), Some(Event::Text(_))) {
            input.events.remove(event_index);
        }
        Some(tool_index)
    }

    fn keyboard_match(&self, event: &Event, tool: &PaletteTool) -> bool {
        let Some(id) = tool.stable_id.map(UserTool) else {
            return false;
        };
        Slot::ALL.into_iter().any(|slot| {
            self.slot_binding(id, slot).is_some_and(|binding| {
                matches!(event, Event::Key { key, modifiers, .. } if is_pressed(binding, *key, *modifiers))
                    && valid_capture(id, slot, binding)
                    && self.conflicts_for(id, slot, binding).is_empty()
            })
        })
    }

    pub(super) fn conflicts_for(
        &self,
        id: Shortcut,
        slot: Slot,
        binding: KeyboardShortcut,
    ) -> Vec<(Shortcut, Slot)> {
        shortcut_commands()
            .map(|(other, _)| other)
            .chain(self.tool_ids())
            .flat_map(|other| Slot::ALL.map(|other_slot| (other, other_slot)))
            .filter(|&(other, other_slot)| {
                (id, slot) != (other, other_slot)
                    && self.slot_binding(other, other_slot) == Some(binding)
                    && !keys::separate_views(id, other, binding)
                    && !editor_keys::distinct_scopes(id, other)
                    && !clip_keys::separate(id, other)
                    && !(shares_loop_binding(id, other, binding)
                        && slot.default_binding(id) == Some(binding)
                        && other_slot.default_binding(other) == Some(binding))
            })
            .collect()
    }

    fn reset_conflicts(&self, id: Shortcut) -> Vec<(Shortcut, Slot)> {
        Slot::ALL
            .into_iter()
            .filter_map(|slot| {
                let binding = slot.default_binding(id)?;
                (self.slot_binding(id, slot) != Some(binding)).then_some((slot, binding))
            })
            .flat_map(|(slot, binding)| self.conflicts_for(id, slot, binding))
            .filter(|&(other, _)| id != other)
            .collect()
    }

    fn matches_search(&self, ctx: &Context, id: Shortcut, name: &str, filter: &str) -> bool {
        if let Some(binding) = parse_chord(filter) {
            return Slot::ALL
                .into_iter()
                .any(|slot| self.slot_binding(id, slot) == Some(binding));
        }
        let mut text = self.translation().text(name).to_owned();
        text.push(' ');
        text.push_str(name);
        if let Some(code) = editor_keys::row(id)
            .map(|row| row.2)
            .or_else(|| CONTEXT_KEYS.iter().find(|row| row.0 == id).map(|row| row.2))
        {
            text.push_str(&format!(" {code}"));
        }
        if let Some((_, _, _, code, aliases)) = id.info() {
            text.push_str(&format!(" {code} {aliases}"));
        }
        for slot in Slot::ALL {
            if let Some(binding) = self.slot_binding(id, slot) {
                text.push(' ');
                text.push_str(&ctx.format_shortcut(&binding));
                text.push(' ');
                text.push_str(binding.logical_key.name());
                if binding.modifiers.command {
                    text.push_str(if cfg!(target_os = "macos") {
                        " command cmd"
                    } else {
                        " ctrl control"
                    });
                }
                if binding.modifiers.shift {
                    text.push_str(" shift");
                }
                if binding.modifiers.alt {
                    text.push_str(" alt option opt");
                }
            }
        }
        matches_search(&text, filter)
    }
}

fn parse_chord(filter: &str) -> Option<KeyboardShortcut> {
    let mut rest = filter.trim();
    let mut modifiers = Modifiers::NONE;
    while let Some(character) = rest.chars().next() {
        let modifier = match character {
            '⌘' => Modifiers::COMMAND,
            '⌥' => Modifiers::ALT,
            '⇧' => Modifiers::SHIFT,
            '⌃' => Modifiers::CTRL,
            _ => break,
        };
        modifiers |= modifier;
        rest = &rest[character.len_utf8()..];
    }
    let mut parts = rest
        .split(|character: char| character.is_whitespace() || character == '+')
        .filter(|word| !word.is_empty());
    let key = parts.next_back()?;
    for part in parts {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "command" | "cmd" => Modifiers::COMMAND,
            "control" | "ctrl" if cfg!(target_os = "macos") => Modifiers::CTRL,
            "control" | "ctrl" => Modifiers::COMMAND,
            "option" | "opt" | "alt" => Modifiers::ALT,
            "shift" => Modifiers::SHIFT,
            _ => return None,
        };
    }
    if modifiers == Modifiers::NONE {
        return None;
    }
    let key = Key::ALL
        .iter()
        .copied()
        .find(|candidate| candidate.name().eq_ignore_ascii_case(key))
        .or_else(|| Key::from_name(key))?;
    Some(KeyboardShortcut::new(modifiers, key))
}

fn matches_search(text: &str, filter: &str) -> bool {
    let text = text.to_lowercase();
    filter
        .split(|character: char| character.is_whitespace() || character == '+')
        .filter(|word| !word.is_empty())
        .all(|word| text.contains(&word.to_lowercase()))
}

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Capture(Shortcut, Slot, Option<KeyboardShortcut>),
    Reset(Shortcut),
    ResetAll,
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) edit: Option<Edit>,
    capture_row: Option<egui::Rect>,
    filter: String,
    edited_only: bool,
}

impl Editor {
    pub(super) fn editing(&self) -> bool {
        self.edit.is_some()
    }

    pub(super) fn drop_unavailable_tool(&mut self, tools: &[PaletteTool]) {
        if let Some(Edit::Capture(UserTool(id), ..) | Edit::Reset(UserTool(id))) = self.edit
            && !tools.iter().any(|tool| tool.stable_id == Some(id))
        {
            self.edit = None;
        }
    }

    pub(super) fn capture(&mut self, ctx: &Context, prefs: &mut Preferences) {
        let Some(edit) = self.edit else {
            return;
        };
        let Edit::Capture(id, slot, proposed) = edit else {
            if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
                self.edit = None;
            }
            return;
        };
        if self.filter_focused(ctx)
            || ctx.input(|input| {
                !input.focused
                    || input.events.iter().any(|event| match event {
                        Event::WindowFocused(false) => true,
                        Event::PointerButton {
                            pos, pressed: true, ..
                        } => self.capture_row.is_some_and(|row| !row.contains(*pos)),
                        _ => false,
                    })
            })
        {
            self.edit = None;
            return;
        }
        let ctx_has_focus = ctx.memory(|memory| memory.focused().is_some());
        keys::restore_clipboard_keys(ctx, |_| true);
        let next = ctx.input_mut(|input| {
            let mut next = None;
            input.events.retain(|event| match event {
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } => {
                    if proposed.is_some()
                        && ((*key == Key::Tab
                            && !modifiers.command
                            && !modifiers.alt
                            && !modifiers.ctrl)
                            || (*key == Key::Enter
                                && *modifiers == Modifiers::NONE
                                && ctx_has_focus))
                    {
                        return true;
                    }
                    next.get_or_insert((*key, *modifiers));
                    false
                }
                Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::Copy
                | Event::Cut
                | Event::Paste(_) => false,
                _ => true,
            });
            next
        });
        if let Some((key, modifiers)) = next {
            if key == Key::Escape && modifiers == Modifiers::NONE {
                self.edit = None;
                return;
            }
            if key == Key::Enter
                && modifiers == Modifiers::NONE
                && let Some(binding) = proposed
                && binding.logical_key != Key::Enter
            {
                if valid_capture(id, slot, binding)
                    && prefs.conflicts_for(id, slot, binding).is_empty()
                {
                    self.confirm(prefs);
                }
                return;
            }
            self.edit = Some(Edit::Capture(
                id,
                slot,
                Some(KeyboardShortcut::new(keys::held(modifiers), key)),
            ));
        }
    }

    pub(super) fn confirm(&mut self, prefs: &mut Preferences) {
        match self.edit {
            Some(Edit::Capture(id, slot, Some(binding))) if valid_capture(id, slot, binding) => {
                let conflicts = prefs.conflicts_for(id, slot, binding);
                if conflicts
                    .iter()
                    .any(|&(other, _)| other.is_fixed() || other == id)
                {
                    return;
                }
                for (other, occupied) in conflicts {
                    prefs.set_slot(other, occupied, None);
                }
                prefs.set_slot(id, slot, Some(binding));
            }
            Some(Edit::Reset(id)) if !id.is_fixed() => {
                let conflicts = prefs.reset_conflicts(id);
                if conflicts.iter().any(|&(other, _)| other.is_fixed()) {
                    return;
                }
                for (other, occupied) in conflicts {
                    prefs.set_slot(other, occupied, None);
                }
                prefs.reset_shortcut(id);
            }
            Some(Edit::ResetAll) => prefs.reset_shortcuts(),
            _ => return,
        }
        self.edit = None;
    }

    fn clear(&mut self, prefs: &mut Preferences) {
        if let Some(Edit::Capture(id, slot, _)) = self.edit
            && !id.is_fixed()
        {
            prefs.set_slot(id, slot, None);
            self.edit = None;
        }
    }

    fn filter_focused(&self, ctx: &Context) -> bool {
        ctx.memory(|memory| memory.has_focus(egui::Id::new("ndms.shortcut-filter")))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        prefs: &mut Preferences,
        tools: &[PaletteTool],
    ) {
        let translation = prefs.translation();
        let tr = |s| translation.text(s);
        ui.strong(tr("Keyboard shortcuts"));
        ui.horizontal_wrapped(|ui| {
            let filter = tr("Filter names or keys");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .id(egui::Id::new("ndms.shortcut-filter"))
                    .hint_text(filter)
                    .desired_width(145.0),
            )
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, filter));
            if self.filter_focused(ui.ctx()) && matches!(self.edit, Some(Edit::Capture(..))) {
                self.edit = None;
            }
            super::settings_switch(ui, &mut self.edited_only, tr("Edited only"));
            if ui
                .add_enabled(
                    shortcut_commands().any(|(id, _)| prefs.is_edited(id))
                        || prefs.has_tool_shortcuts(),
                    egui::Button::new(tr("Reset all shortcuts…")),
                )
                .clicked()
            {
                self.edit = Some(Edit::ResetAll);
            }
        });
        if matches!(self.edit, Some(Edit::ResetAll)) {
            ui.horizontal(|ui| {
                ui.label(tr("Reset all shortcuts?"));
                if ui.button(tr("Reset")).clicked() {
                    self.confirm(prefs);
                    ui.ctx().request_repaint();
                }
                if ui.button(tr("Cancel")).clicked() {
                    self.edit = None;
                }
            });
        }
        self.capture_row = None;
        egui::ScrollArea::vertical().max_height(275.0).show(ui, |ui| {
            let mut shown = false;
            let mut shown_tools = false;
            for (id, name) in shortcut_commands().chain(
                tools.iter().filter_map(|tool| Some((UserTool(tool.stable_id?), tool.title.as_str()))),
            ) {
                let editing = matches!(self.edit, Some(Edit::Capture(current, ..) | Edit::Reset(current)) if current == id);
                let edited = prefs.is_edited(id);
                if !editing && ((self.edited_only && !edited) || !prefs.matches_search(ui.ctx(), id, name, &self.filter)) {
                    continue;
                }
                let is_tool = matches!(id, UserTool(_));
                if is_tool && !shown_tools {
                    ui.strong(tr("Your tools"));
                    shown_tools = true;
                }
                let name = if is_tool { name } else { tr(name) };
                shown = true;
                let top = ui.cursor().top();
                ui.horizontal_wrapped(|ui| {
                    let label = ui.label(name);
                    for slot in Slot::ALL {
                        let binding = prefs.slot_binding(id, slot);
                        let caption = binding
                            .map_or_else(|| "—".to_owned(), |binding| ui.ctx().format_shortcut(&binding));
                        if id.is_fixed() {
                            if slot == Slot::Primary {
                                key_caps::show(ui, binding, "—", egui::Sense::hover())
                                    .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, caption.as_str()));
                            }
                            continue;
                        }
                        let accessible = format!("{name} · {} · {caption}", tr(slot.name()));
                        let empty = if slot == Slot::Primary { "—" } else { "+" };
                        let button = key_caps::show(ui, binding, empty, egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .labelled_by(label.id)
                            .on_hover_text(tr(slot.name()));
                        button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, accessible.as_str()));
                        if button.clicked() {
                            ui.memory_mut(|memory| {
                                if let Some(id) = memory.focused() {
                                    memory.surrender_focus(id);
                                }
                            });
                            self.edit = Some(Edit::Capture(id, slot, None));
                        }
                    }
                    if edited {
                        let defaults = Slot::ALL.into_iter().filter_map(|slot| slot.default_binding(id))
                            .map(|binding| ui.ctx().format_shortcut(&binding)).collect::<Vec<_>>().join(" / ");
                        if !is_tool {
                            ui.colored_label(
                                theme::role("TextTertiary"),
                                format!("• {} {defaults}", tr("Default")),
                            );
                        }
                        if !id.is_fixed() && ui.button(tr("Reset")).clicked() {
                            self.edit = Some(Edit::Reset(id));
                            if prefs.reset_conflicts(id).is_empty() {
                                self.confirm(prefs);
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                });
                self.show_edit(ui, prefs, id, tools);
                if matches!(self.edit, Some(Edit::Capture(current, ..)) if current == id) {
                    let mut row = ui.clip_rect();
                    row.min.y = row.min.y.max(top);
                    row.max.y = row.max.y.min(ui.min_rect().bottom());
                    self.capture_row = Some(row);
                }
            }
            if !self.edited_only {
                shown |= reference::show(ui, &translation, &self.filter);
            }
            if !shown {
                ui.label(tr("No matching shortcuts."));
            }
        });
    }

    fn show_edit(
        &mut self,
        ui: &mut egui::Ui,
        prefs: &mut Preferences,
        id: Shortcut,
        tools: &[PaletteTool],
    ) {
        let translation = prefs.translation();
        let tr = |s| translation.text(s);
        let (conflicts, button, allowed, clear) = match self.edit {
            Some(Edit::Capture(current, slot, binding)) if current == id => {
                let valid = binding.is_some_and(|binding| valid_capture(id, slot, binding));
                // A refused key has nothing to replace.
                let conflicts = binding
                    .filter(|_| valid)
                    .map_or_else(Vec::new, |binding| prefs.conflicts_for(id, slot, binding));
                let self_conflict = conflicts.iter().any(|&(other, _)| other == id);
                match binding {
                    Some(binding) => {
                        let text = ui.ctx().format_shortcut(&binding);
                        ui.horizontal(|ui| {
                            ui.label(format!("{} ·", tr(slot.name())));
                            key_caps::show(ui, Some(binding), "", egui::Sense::hover())
                                .widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &text)
                                });
                        });
                    }
                    None => {
                        ui.label(tr("Press keys…"));
                    }
                }
                if let Some(binding) = binding
                    && !valid
                {
                    let reason = match keys::refusal(id, binding) {
                        Some(Refusal::Navigation) => {
                            tr("This key moves the selection here").to_owned()
                        }
                        Some(Refusal::Reserved(system)) => {
                            format!("{} · {system}", tr("Reserved shortcut"))
                        }
                        _ => tr("Reserved shortcut").to_owned(),
                    };
                    ui.colored_label(theme::role("DangerBright"), reason);
                } else if self_conflict {
                    ui.colored_label(
                        theme::role("Warning"),
                        tr("The same action already uses this key"),
                    );
                }
                let button = if conflicts.is_empty() {
                    "Confirm"
                } else {
                    "Replace"
                };
                let allowed = valid && !self_conflict;
                (
                    conflicts,
                    button,
                    allowed,
                    prefs.slot_binding(id, slot).is_some(),
                )
            }
            Some(Edit::Reset(current)) if current == id => {
                let conflicts = prefs.reset_conflicts(id);
                let button = if conflicts.is_empty() {
                    "Reset"
                } else {
                    "Replace"
                };
                (conflicts, button, true, false)
            }
            _ => return,
        };
        for &(other, slot) in &conflicts {
            let name = match other {
                UserTool(id) => Some(
                    tools
                        .iter()
                        .find(|tool| tool.stable_id == Some(id))
                        .map_or_else(|| tr("Your tools"), |tool| tool.title.as_str()),
                ),
                _ => shortcut_commands()
                    .find(|(command, _)| *command == other)
                    .map(|(_, name)| tr(name)),
            };
            if let Some(name) = name {
                let key = prefs
                    .slot_binding(other, slot)
                    .map_or_else(String::new, |binding| ui.ctx().format_shortcut(&binding));
                ui.colored_label(
                    theme::role("Warning"),
                    format!("{} · {name} ({key})", tr("Already assigned to")),
                );
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    allowed && conflicts.iter().all(|&(other, _)| !other.is_fixed()),
                    egui::Button::new(tr(button)),
                )
                .clicked()
            {
                self.confirm(prefs);
                ui.ctx().request_repaint();
            }
            if ui.button(tr("Cancel")).clicked() {
                self.edit = None;
            }
            if clear && ui.button(tr("Clear")).clicked() {
                self.clear(prefs);
                ui.ctx().request_repaint();
            }
            // Escape itself ends the capture.
            if let Some(Edit::Capture(id, slot, _)) = self.edit
                && ui.button(tr("Assign Esc")).clicked()
            {
                let escape = KeyboardShortcut::new(Modifiers::NONE, Key::Escape);
                self.edit = Some(Edit::Capture(id, slot, Some(escape)));
            }
        });
    }
}

pub(super) fn valid_capture(id: Shortcut, slot: Slot, binding: KeyboardShortcut) -> bool {
    !id.is_fixed()
        && (slot.default_binding(id) == Some(binding) || keys::refusal(id, binding).is_none())
}

#[cfg(test)]
mod tests;
