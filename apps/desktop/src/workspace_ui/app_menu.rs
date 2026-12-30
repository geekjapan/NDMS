// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;

#[cfg(test)]
mod tests;

use egui::{Event, Id, Modifiers, Popup, PopupCloseBehavior, RawInput, SetOpenCommand};

pub(crate) const PLATFORM_HAS_MENU_KEY: bool =
    cfg!(any(target_os = "linux", target_os = "windows"));

pub(crate) fn enabled(_ctx: &Context) -> bool {
    #[cfg(test)]
    if let Some(enabled) =
        _ctx.data(|data| data.get_temp::<bool>(Id::new("app-menu-test-platform")))
    {
        return enabled;
    }
    PLATFORM_HAS_MENU_KEY
}

#[derive(Clone, Copy, Default)]
enum AltTap {
    #[default]
    Idle,
    Armed,
    Chord,
    Released,
}

impl AltTap {
    fn observe(self, ctx: &Context, input: &RawInput) -> Self {
        let interrupted = ctx.input(|previous| previous.pointer.any_down())
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Key { .. }
                        | Event::PointerButton { .. }
                        | Event::MouseWheel { .. }
                        | Event::Touch { .. }
                        | Event::Text(_)
                ) || crate::holds_ime_input(event)
            });
        match (self, input.modifiers, interrupted) {
            (Self::Chord, modifiers, _) if modifiers.alt => Self::Chord,
            (_, Modifiers::ALT, false) => Self::Armed,
            (Self::Armed, Modifiers::NONE, false) => Self::Released,
            (_, modifiers, _) if modifiers.alt => Self::Chord,
            _ => Self::Idle,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct MenuKey {
    alt: AltTap,
    keyboard: bool,
    previous_focus: Option<Id>,
}

impl MenuKey {
    fn load(ctx: &Context) -> Self {
        ctx.data(|data| {
            data.get_temp(Id::new("app-menu-key-state"))
                .unwrap_or_default()
        })
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Id::new("app-menu-key-state"), self));
    }

    fn popup_id() -> Id {
        Id::new("app-menu-key-popup")
    }
}

impl Desktop {
    /// Whether the system's own menu bar holds the menus.
    pub(super) fn in_system_menu_bar(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.mac_menu.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    pub(super) fn collapsed_app_menu(&self, ctx: &Context) -> bool {
        enabled(ctx) && !self.settings.current.show_menu_bar
    }

    fn menu_key_available(&self, ctx: &Context) -> bool {
        self.collapsed_app_menu(ctx)
            && ctx.viewport_id() == ViewportId::ROOT
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && self.palette.is_none()
            && !self.exit_approved
            && ctx.memory(|memory| memory.top_modal_layer().is_none())
    }

    pub(crate) fn observe_app_menu_input(&self, ctx: &Context, input: &RawInput) {
        if !enabled(ctx) {
            return;
        }
        let mut state = MenuKey::load(ctx);
        if !self.menu_key_available(ctx)
            || self.ime_active
            || !input.focused
            || input.events.contains(&Event::WindowFocused(false))
        {
            state.alt = if input.modifiers.alt {
                AltTap::Chord
            } else {
                AltTap::Idle
            };
        } else {
            state.alt = state.alt.observe(ctx, input);
        }
        state.store(ctx);
    }

    pub(crate) fn app_menu_shortcut(&self, ctx: &Context) {
        if !self.menu_key_available(ctx)
            || !ctx.input(|input| {
                input.focused && !input.events.contains(&Event::WindowFocused(false))
            })
        {
            return;
        }
        let mut state = MenuKey::load(ctx);
        let shortcut = self.settings.current.consume_menu_key(ctx);
        if (shortcut || matches!(state.alt, AltTap::Released)) && !Popup::is_any_open(ctx) {
            state.previous_focus = ctx.memory(|memory| memory.focused());
            state.keyboard = true;
            Popup::open_id(ctx, MenuKey::popup_id());
        }
        if matches!(state.alt, AltTap::Released) {
            state.alt = AltTap::Idle;
        }
        state.store(ctx);
    }

    pub(super) fn menu_key(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let ctx = &ui.ctx().clone();
        let translation = self.settings.preview().translation();
        let available = self.menu_key_available(ctx);
        let mut state = MenuKey::load(ctx);
        let before = ctx.memory(|memory| memory.focused());
        let popup_id = MenuKey::popup_id();
        let was_open = Popup::is_id_open(ctx, popup_id);
        let button = ui
            .add_enabled(
                available,
                quiet_button("")
                    .min_size(vec2(38.0, 34.0))
                    .selected(was_open),
            )
            .on_hover_text(
                match self
                    .settings
                    .current
                    .label(ctx, Shortcut::OpenMenu)
                    .as_str()
                {
                    "" => format!("{} · Alt", translation.text("Open menu")),
                    shortcut => format!("{} · Alt / {shortcut}", translation.text("Open menu")),
                },
            );
        button.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                button.enabled(),
                translation.text("Menu"),
            )
        });
        crate::connections::assistant_manual::outline(ui, &button, "ui:transport.menu");
        let center = button.rect.center();
        let foreground = ui.style().interact(&button).fg_stroke.color;
        for offset in [-4.0, 0.0, 4.0] {
            ui.painter().line_segment(
                [center + vec2(-7.0, offset), center + vec2(7.0, offset)],
                Stroke::new(1.5, foreground),
            );
        }
        let button = help::opener_focus(ui, button);

        if button.clicked() && !was_open {
            state.previous_focus = before.filter(|id| *id != button.id);
            state.keyboard =
                before == Some(button.id) && !button.clicked_by(egui::PointerButton::Primary);
        }
        let open = if !available || !ctx.input(|input| input.focused) {
            Some(SetOpenCommand::Bool(false))
        } else {
            button.clicked().then_some(SetOpenCommand::Toggle)
        };
        let return_focus = state.previous_focus.unwrap_or(button.id);
        let shown = Popup::menu(&button)
            .id(popup_id)
            .open_memory(open)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let initial_focus = !ui.is_sizing_pass() && std::mem::take(&mut state.keyboard);
                self.app_menus(ui, actions, initial_focus, Some(button.id));
            });
        if (was_open || shown.is_some()) && !Popup::is_id_open(ctx, popup_id) {
            if ctx.memory(|memory| memory.focused()).is_none_or(|id| {
                id == button.id
                    || ctx
                        .read_response(id)
                        .is_some_and(|response| response.layer_id.order == egui::Order::Foreground)
            }) {
                ctx.memory_mut(|memory| memory.request_focus(return_focus));
            }
            state.previous_focus = None;
            state.keyboard = false;
            ctx.request_repaint();
        }
        state.store(ctx);
    }
}

impl Desktop {
    fn command_menu(
        &self,
        ui: &mut Ui,
        id: Shortcut,
        checked: Option<bool>,
        actions: &mut Vec<Action>,
    ) {
        let (_, name, ..) = id.info().expect("menu command");
        let tr = self.settings.preview().translation();
        let title = tr.text(match id {
            Shortcut::ClipNames => self.settings.current.arrangement_clip_names.label(),
            Shortcut::ToggleSections => "Sections",
            _ => name,
        });
        let key = self.settings.current.label(ui.ctx(), id);
        let action = self.command_action(id, ui.ctx(), ViewportId::ROOT);
        let response = if let Some(mut selected) = checked {
            let label = if key.is_empty() || id == Shortcut::MaximizeClip {
                title.to_owned()
            } else {
                format!("{title}  {key}")
            };
            let response =
                ui.add_enabled(action.is_ok(), egui::Checkbox::new(&mut selected, label));
            if id == Shortcut::MaximizeClip {
                response.on_hover_text(key)
            } else {
                response
            }
        } else {
            ui.add_enabled(action.is_ok(), Button::new(title).shortcut_text(key))
        };
        match action {
            Ok(action) if response.clicked() => {
                actions.push(action);
                ui.close();
            }
            Err(reason) => {
                response.on_disabled_hover_text(tr.text(reason));
            }
            _ => (),
        }
    }

    pub(super) fn app_menus(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        initial_focus: bool,
        return_focus: Option<egui::Id>,
    ) {
        let ctx = &ui.ctx().clone();
        let mut grid = self
            .grid_target(ctx, ctx.viewport_id())
            .map(|(target, _)| (target, *self.settings.current.grid_mut(target)));
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let before = actions.len();
        let file = ui.menu_button(tr("File"), |ui| self.file_menu(ui, actions));
        if !self.collapsed_app_menu(ctx) {
            crate::connections::assistant_manual::outline(ui, &file.response, "ui:transport.menu");
        }
        if initial_focus {
            file.response.request_focus();
        }
        if file.inner.is_some()
            && ctx.input(|input| {
                input.key_pressed(Key::Escape)
                    || (actions.len() != before
                        && (input.key_pressed(Key::Enter) || input.key_pressed(Key::Space)))
            })
        {
            file.response.request_focus();
        }
        let file = project_focus(ui, file.response);
        let view = ui.menu_button(tr("View"), |ui| {
            use Shortcut::*;
            if self.workspace.is_some() && !self.show_welcome {
                let mixer = self.show_mixer && (self.detached || !self.clip_maximized);
                let routes = mixer
                    && ctx.data_mut(|data| {
                        data.get_persisted::<bool>(crate::mixer::routes_id())
                            .unwrap_or_default()
                    });
                for (id, shown) in [
                    (ShowArrangement, self.view == View::Arrangement),
                    (ShowSession, self.view == View::Session),
                    (ShowModular, self.view == View::Modular),
                    (ShowMixer, mixer),
                    (FloatMixer, self.detached),
                    (MidiRoutes, routes),
                    (ToggleBrowser, self.browser_visible && !self.clip_maximized),
                ] {
                    self.command_menu(ui, id, Some(shown), actions);
                }
                self.command_menu(ui, ConnectPhone, None, actions);
                ui.separator();
            }
            if enabled(ctx) {
                self.command_menu(
                    ui,
                    MenuBar,
                    Some(self.settings.current.show_menu_bar),
                    actions,
                );
            }
            if let Some(workspace) = self.workspace.as_ref().filter(|_| !self.show_welcome) {
                let mut following = workspace.arrangement.follow;
                let suspended = workspace.arrangement.follow_suspended();
                let label = if suspended { "Follow paused" } else { "Follow" };
                if ui
                    .checkbox(&mut following, tr(label))
                    .on_hover_text(self.settings.current.label(ctx, Follow))
                    .changed()
                {
                    actions.push(Action::ToggleFollowPlayhead);
                    ui.close();
                }
            }
            menu(
                ui,
                tr("Show playhead"),
                &self.settings.current.label(ctx, Shortcut::ShowPlayhead),
                self.arrangement_visible() && self.workspace.is_some(),
                Action::ShowPlayhead,
                actions,
            );
            menu(
                ui,
                tr("Toggle full screen"),
                &self.settings.current.label(ctx, Shortcut::Fullscreen),
                self.can_toggle_fullscreen(ctx),
                Action::ToggleFullscreen,
                actions,
            );
            use super::dock::TrackHeadersSide;
            self.command_menu(
                ui,
                HeadersRight,
                Some(self.settings.current.dock_placement.track_headers == TrackHeadersSide::Right),
                actions,
            );
            self.command_menu(ui, MaximizeClip, Some(self.clip_maximized), actions);
            if self.workspace.is_some() && !self.show_welcome {
                self.command_menu(ui, ToggleDetail, Some(self.detail_docked()), actions);
                self.command_menu(ui, ShowDevices, None, actions);
                self.command_menu(ui, PopOutDetail, None, actions);
                self.command_menu(
                    ui,
                    ToggleOverview,
                    Some(self.settings.current.arrangement_show_overview),
                    actions,
                );
                self.command_menu(ui, ClipNames, None, actions);
                self.command_menu(
                    ui,
                    ToggleSections,
                    Some(self.settings.current.arrangement_show_sections),
                    actions,
                );
                self.command_menu(
                    ui,
                    ToggleMeterTrack,
                    Some(self.settings.current.arrangement_show_meter_track),
                    actions,
                );
            }
            let mut assistant = self.assistant_visible();
            if ui
                .checkbox(&mut assistant, tr("Assistant"))
                .on_hover_text(self.settings.current.label(ctx, Shortcut::ToggleAssistant))
                .changed()
            {
                actions.push(Action::ToggleAssistant);
                ui.close();
            }
            let mut scripts = self.scripts_visible;
            if ui
                .add_enabled(
                    self.workspace.is_some() && !self.show_welcome,
                    egui::Checkbox::new(&mut scripts, tr("Scripts")),
                )
                .on_hover_text(self.settings.current.label(ctx, Shortcut::ShowScripts))
                .changed()
            {
                self.toggle_scripts_dock(ctx);
                ui.close();
            }
            if !self.show_welcome && self.workspace.is_some() {
                self.command_menu(ui, ArticulationMaps, None, actions);
            }
        });
        let tools = ui.menu_button(tr("Tools"), |ui| {
            menu(
                ui,
                tr("Command palette…"),
                &self.settings.current.label(ctx, Shortcut::CommandPalette),
                self.palette_available(),
                Action::TogglePalette,
                actions,
            );
            if ui
                .add(
                    Button::new(tr("Settings…"))
                        .shortcut_text(self.settings.current.label(ctx, Shortcut::SettingsOpen)),
                )
                .clicked()
            {
                self.settings.open();
                ui.close();
            }
            ui.separator();
            ui.add_enabled_ui(self.workspace.is_some() && !self.show_welcome, |ui| {
                let mut visible = self.browser_visible && !self.clip_maximized;
                let response = ui.checkbox(&mut visible, tr("Sample browser"));
                if response.changed() {
                    self.browser_visible = visible;
                    self.clip_maximized = false;
                }
                response
            });
            if ui.button(tr("Audio analysis…")).clicked() {
                self.analysis_visible = true;
                ui.close();
            }
            if ui
                .add(
                    Button::new(tr("Downloads…"))
                        .shortcut_text(self.settings.current.label(ctx, Shortcut::Downloads)),
                )
                .clicked()
            {
                self.downloads_visible = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    self.playback.has_remembered_custom_approvals(),
                    egui::Button::new(loc("Forget all remembered Custom DSP approvals")),
                )
                .on_hover_text(concat!(
                    "Remove approvals saved on this computer and deactivate ",
                    "all matching Custom DSP in the open project.",
                ))
                .clicked()
            {
                actions.push(Action::ForgetCustomApprovals);
                ui.close();
            }
            let label = if self.mcp.server.is_some() {
                "Local MCP · Running"
            } else {
                "Local MCP…"
            };
            menu(ui, tr(label), "", true, Action::OpenMcp, actions);
            if self.mcp.server.is_some() {
                menu(ui, tr("Stop local MCP"), "", true, Action::StopMcp, actions);
            }
            let label = if self.remote.running() {
                "Remote Control · Running"
            } else {
                "Remote Control…"
            };
            menu(ui, tr(label), "", true, Action::OpenRemote, actions);
            menu(
                ui,
                tr("Assistant…"),
                "",
                true,
                Action::OpenAssistant,
                actions,
            );
        });
        let help = help::menu(
            ui,
            &translation,
            &self.settings.current,
            actions,
            return_focus,
        );
        let mut categories = [
            file.id,
            view.response.id,
            tools.response.id,
            help,
            help,
            help,
        ];
        let mut category_count = 4;
        if return_focus.is_none()
            && self.view == View::Arrangement
            && self.workspace.is_some()
            && !self.show_welcome
        {
            ui.toggle_value(
                &mut self.settings.current.arrangement_show_meter_track,
                tr("Meter"),
            )
            .on_hover_text(tr("Time signature track"));
        }
        let writing = self.uncommitted_moves();
        if let Some(workspace) = &self.workspace
            && !self.show_welcome
        {
            let transport = ui.menu_button(tr("Transport"), |ui| {
                use Shortcut::*;
                let state = &workspace.session.document().manifest()["transport"];
                for (id, checked) in [
                    (Play, Some(self.playback.playing)),
                    (PlayPause, None),
                    (Stop, None),
                    (Record, Some(self.recording.capturing())),
                    (ArmOnSelect, Some(self.settings.current.arm_on_select)),
                    (Loop, Some(state["loopOn"] == true)),
                    (Metronome, Some(state["metronomeOn"] == true)),
                ] {
                    self.command_menu(ui, id, checked, actions);
                }
                menu(
                    ui,
                    tr("Discard and retry take"),
                    &self.settings.current.label(ctx, Shortcut::RetryTake),
                    self.recording.can_retry_take(),
                    Action::Recording(crate::record::RecordingAction::RetryTake),
                    actions,
                );
                menu(
                    ui,
                    tr("Switch MIDI loop recording mode"),
                    &self.settings.current.label(ctx, Shortcut::LoopRecordMode),
                    true,
                    Action::Recording(crate::record::RecordingAction::SetLoopMode {
                        replace: !self.recording.loop_record_replace(),
                    }),
                    actions,
                );
            });
            let edit = ui.menu_button(tr("Edit"), |ui| {
                use Shortcut::*;
                menu(
                    ui,
                    tr("Undo"),
                    &self.settings.current.label(ctx, Shortcut::Undo),
                    writing || workspace.session.can_undo(),
                    Action::Undo,
                    actions,
                );
                menu(
                    ui,
                    tr("Redo"),
                    &self.settings.current.label(ctx, Shortcut::Redo),
                    !writing && workspace.session.can_redo(),
                    Action::Redo,
                    actions,
                );
                ui.separator();
                // Every view shows the whole menu and greys what it cannot do
                // (MainWindow.axaml:43 to 76).
                for id in [
                    EditDuplicate,
                    InsertScene,
                    EditSplit,
                    Consolidate,
                    EditDuplicateTime,
                    EditInsertSilence,
                ] {
                    self.command_menu(ui, id, None, actions);
                }
                ui.separator();
                self.command_menu(
                    ui,
                    LockEnvelopes,
                    Some(workspace.session.automation_locked()),
                    actions,
                );
                ui.separator();
                for id in [
                    EditCut,
                    EditCopy,
                    EditPaste,
                    PasteBounced,
                    EditPasteLinked,
                    EditCopyAcross,
                    EditDelete,
                    EditSelectAll,
                    EditToggleActive,
                ] {
                    self.command_menu(ui, id, None, actions);
                }
                ui.separator();
                if let Some((target, grid)) = &mut grid {
                    ui.menu_button(tr("Grid"), |ui| {
                        for id in crate::edit_grid::GRID_KEYS {
                            self.command_menu(ui, id, grid.checked(id), actions);
                        }
                        ui.separator();
                        grid.menu_steps(ui, *target == GridTarget::Clip);
                    });
                }
                menu(
                    ui,
                    tr("Rename track…"),
                    &self.settings.current.label(ctx, Shortcut::Rename),
                    workspace.arrangement.selection.is_some(),
                    Action::Rename,
                    actions,
                );
            });
            if let Some((target, grid)) = grid {
                *self.settings.current.grid_mut(target) = grid;
            }
            categories[4] = transport.response.id;
            categories[5] = edit.response.id;
            category_count = 6;
        }

        for action in actions.extract_if(before.., |action| {
            matches!(action, Action::WindowCommand(_))
        }) {
            self.dispatch(action, ctx);
        }

        if return_focus.is_some()
            && let Some(index) = ctx.memory(|memory| memory.focused()).and_then(|focused| {
                categories[..category_count]
                    .iter()
                    .position(|&id| id == focused)
            })
        {
            let next = ctx.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    Some((index + 1) % category_count)
                } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    Some((index + category_count - 1) % category_count)
                } else {
                    None
                }
            });
            if let Some(next) = next {
                ctx.memory_mut(|memory| {
                    memory.move_focus(egui::FocusDirection::None);
                    memory.request_focus(categories[next]);
                });
                ctx.request_repaint();
            }
        }
    }
}

impl Desktop {
    pub(crate) fn window_command(&mut self, id: Shortcut, ctx: &Context) {
        use super::dock::TrackHeadersSide;
        use Shortcut::*;
        let docked = self.detail_docked();
        let reopens_clip = self.detail_reopens_clip && self.clip_tab_available();
        let prefs = &mut self.settings.current;
        match id {
            MidiLearn => {
                crate::midi_monitor::card_learn::toggle(ctx);
                self.browser.reveal_manual_tab("ui:browser.tab.midi-map");
                self.browser.set_folded(false, true);
                self.browser_visible = true;
                self.clip_maximized = false;
            }
            PopOutDetail => {
                if let Some(ws) = &mut self.workspace {
                    ws.editor.toggle_floating(ctx);
                    self.clip_maximized = false;
                    if !ws.editor.is_floating() {
                        self.dock_detail();
                    }
                }
            }
            ShowScripts => self.toggle_scripts_dock(ctx),
            Loop | LoopRecordMode => {
                if let Ok(action) = self.command_action(id, ctx, ctx.viewport_id()) {
                    self.dispatch(action, ctx);
                }
            }
            FocusNext | FocusPrevious => {
                self.step_device(ctx, if id == FocusNext { 1 } else { -1 })
            }
            ShowMixer => {
                self.show_mixer = !self.show_mixer || !self.detached && self.clip_maximized;
                if self.show_mixer && !self.detached {
                    self.clip_maximized = false;
                }
            }
            FloatMixer => {
                self.detached = !self.detached;
                self.show_mixer = true;
                if !self.detached {
                    self.clip_maximized = false;
                }
            }
            MidiRoutes => {
                let routes = crate::mixer::routes_id();
                let visible = self.show_mixer && (self.detached || !self.clip_maximized);
                ctx.data_mut(|data| {
                    let showing = visible && data.get_persisted::<bool>(routes).unwrap_or_default();
                    data.insert_persisted(routes, !showing);
                });
                self.show_mixer = true;
                if !self.detached {
                    self.clip_maximized = false;
                }
            }
            ArticulationMaps => {
                if let Some(workspace) = &self.workspace {
                    self.articulation
                        .open(&workspace.session, workspace.selected_track());
                }
            }
            ToggleBrowser => {
                self.browser_visible = !self.browser_visible || self.clip_maximized;
                self.clip_maximized = false;
            }
            ToggleDetail if docked => self.close_detail_dock(ctx),
            ToggleDetail
                if self
                    .workspace
                    .as_ref()
                    .is_some_and(|ws| ws.editor.is_floating()) =>
            {
                self.show_selection_detail(crate::arrangement::SelectionDetail::Open, ctx);
                if !self.editor_visible && !self.devices_detail_visible {
                    self.show_devices_detail();
                }
            }
            // The panel comes back on the tab it was closed on, if that still has a clip
            // (MainWindow.Menu.cs 245-257).
            ToggleDetail if reopens_clip => {
                self.editor_visible = true;
                self.devices_detail_visible = false;
            }
            ToggleDetail => self.show_devices_detail(),
            ShowDevices => self.show_devices_detail(),
            ToggleMeterTrack => {
                prefs.arrangement_show_meter_track = !prefs.arrangement_show_meter_track
            }
            ToggleOverview => prefs.arrangement_show_overview = !prefs.arrangement_show_overview,
            ClipNames => prefs.arrangement_clip_names = prefs.arrangement_clip_names.next(),
            MenuBar => prefs.show_menu_bar = !prefs.show_menu_bar,
            HeadersRight => {
                prefs.dock_placement.track_headers = match prefs.dock_placement.track_headers {
                    TrackHeadersSide::Right => TrackHeadersSide::Left,
                    TrackHeadersSide::Left => TrackHeadersSide::Right,
                }
            }
            ArmOnSelect => prefs.arm_on_select = !prefs.arm_on_select,
            SettingsOpen => self.settings.open(),
            Downloads => self.downloads_visible = true,
            Documentation => super::documentation::Page::Home.open(ctx),
            About | WhatsNew => self.dispatch(
                Action::OpenHelp(help::Dialog::from_command(id == About)),
                ctx,
            ),
            _ => return,
        }
        ctx.request_repaint();
    }
}
