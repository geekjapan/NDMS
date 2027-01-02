// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{
    self, Align, Button, Context, Key, Layout, Rect, RichText, Sense, Stroke, Ui, ViewportBuilder,
    ViewportClass, ViewportId, pos2, vec2,
};
use ndms_session::{Command, TrackId};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use crate::custom_devices::export::Confirmation;
use crate::edit_grid::{GridScale, GridTarget};
use crate::midi_monitor::cue_learn::{Transport, transport_menu};
use crate::palette::DetachedOrigin;
use crate::record::{input_setup::SharedInputs, live_midi::MidiTake};
use crate::settings::{
    ConnectionPage, Language, Page, Preferences, SessionGridOrientation, Shortcut, Translation,
};
use crate::song::ClipContent;
use crate::theme::*;
use crate::{
    Action, Desktop, Inspector, Modal, Transition, View, Workspace, control_automation, files,
    mixer, settings,
};

pub(super) mod app_menu;
#[cfg(test)]
mod automation_override_tests;
#[cfg(test)]
mod clip_maximized_tests;
mod command_keys;
pub(crate) mod detached_keys;
mod detail;
pub(crate) use detail::{LEAST_WINDOW as LEAST_DETAIL_WINDOW, WINDOW as DETAIL_WINDOW};
pub(crate) mod dock;
pub(crate) mod documentation;
mod export;
pub(crate) use export::ExportForm;
pub(crate) mod help;
pub(crate) mod history;
#[cfg(test)]
mod mcp_config_tests;
pub(crate) mod metronome;
#[cfg(test)]
mod project_bar_tests;
mod project_key;
#[cfg(test)]
mod quit_dialog_tests;
mod recent_projects;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod system_menu;
pub(crate) use recent_projects::RecentProjects;
mod right_dock;
pub(crate) use right_dock::review_custom_source;
#[cfg(test)]
mod settings_pages_tests;
#[cfg(test)]
mod tap_tempo_tests;
pub(crate) mod time_ruler;
#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod transport_learn_tests;
pub(super) mod transport_overflow;
pub(crate) mod transport_readouts;
#[cfg(test)]
mod transport_readouts_tests;

#[path = "theme/offscreen.rs"]
mod theme_offscreen;
pub(crate) use theme_offscreen::{Canvas, PreviewScene, ScriptPreviews, render_theme};

const INITIAL_SCENE_ROWS: usize = 8;
const MENU_ROW: f32 = 28.0;

pub(crate) const PLAYING_BEAT_ID: &str = "playing-beat";

enum QuitChoice {
    Save,
    Discard,
    Cancel,
}

const CLIP_KEY_FOCUS: &str = "arrangement-clip-key-focus";
const CLIP_DOCK_ID: &str = "clip-editor-dock";
const CLIP_WINDOW_ID: &str = "detached-clip-editor";
const MIXER_WINDOW_ID: &str = "detached-mixer";

/// What the docked panel shows.
struct Detail {
    tab: detail::Tab,
    /// The clip holds notes.
    midi: bool,
    /// A take that is being recorded.
    live_midi: bool,
    /// A track heading keeps the clip without selecting it.
    held: bool,
    shown: Option<crate::arrangement::Selection>,
    session_slot: Option<(ndms_session::TrackId, usize)>,
}

impl Desktop {
    pub(super) fn arrangement_visible(&self) -> bool {
        self.view == View::Arrangement && !self.clip_maximized && !self.show_welcome
    }

    // egui clears focus on Escape before the app can translate a custom Cancel.
    // Only restore it if that exact clip widget owned focus on the last frame.
    pub(super) fn retain_clip_focus_on_escape(&self, ctx: &Context) {
        if self.arrangement_visible()
            && ctx.input(|i| i.key_pressed(Key::Escape) && !i.pointer.any_down())
            && let Some(ws) = &self.workspace
            && let Some((stamp, id)) = ctx.data(|d| {
                d.get_temp::<(ndms_session::Stamp, egui::Id)>(egui::Id::new(CLIP_KEY_FOCUS))
            })
            && stamp == ws.session.stamp()
        {
            ctx.memory_mut(|m| {
                if m.focused().is_none() && m.had_focus_last_frame(id) {
                    m.request_focus(id);
                }
            });
        }
    }

    pub(super) fn show_workspace_view(&mut self, view: View, ctx: &Context) {
        self.clip_maximized = false;
        self.view = view;
        self.cancel_hidden_automation();
        self.browser.set_modular_context(view == View::Modular);
        if view == View::Modular {
            self.studio.focus_detached_modular();
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn cancel_hidden_automation(&mut self) {
        if !self.arrangement_visible()
            && let Some(workspace) = &mut self.workspace
        {
            workspace.arrangement.cancel_automation_gestures();
        }
    }

    pub(super) fn detail_has_focus(&self, ctx: &Context) -> bool {
        if !self.detail_docked() {
            return false;
        }
        let Some(panel) = egui::panel::PanelState::load(ctx, egui::Id::new(CLIP_DOCK_ID)) else {
            return false;
        };
        let active = egui::Id::new("last-detail-focus");
        if let Some(pos) = ctx.input(|i| {
            i.pointer
                .any_pressed()
                .then(|| i.pointer.interact_pos())
                .flatten()
        }) {
            ctx.data_mut(|data| data.insert_temp(active, panel.rect.contains(pos)));
        }
        ctx.memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id))
            .map_or_else(
                || ctx.data(|d| d.get_temp::<bool>(active).unwrap_or(false)),
                |r| {
                    r.layer_id == egui::LayerId::background()
                        && panel.rect.contains_rect(r.interact_rect)
                },
            )
    }

    fn detail_docked(&self) -> bool {
        (self.devices_detail_visible || self.editor_visible)
            && self
                .workspace
                .as_ref()
                .is_some_and(|workspace| !workspace.editor.is_floating())
    }

    fn mixer_fits(ctx: &Context, detail: Option<f32>, height: f32) -> bool {
        // If the native window is already smaller than both panels, keep a short
        // scrollable mixer while its toolbar and a few control rows still fit.
        let short = dock::MIXER_HEADER
            + 3. * (ctx.style().spacing.interact_size.y + ctx.style().spacing.item_spacing.y);
        detail.is_none_or(|detail| {
            height
                >= dock::beside_mixer(detail)
                    + dock::mixer_grip(ctx) as f32
                    + dock::mixer_heights(ctx).minimum.min(short)
        })
    }

    pub(crate) fn can_maximize_clip(&self) -> bool {
        let Some(ws) = &self.workspace else {
            return false;
        };
        if !self.editor_visible
            || self.devices_detail_visible
            || self.show_welcome
            || ws.editor.is_floating()
        {
            return false;
        }
        match self.view {
            View::Session => self.studio.selected_clip_slot(&ws.session).is_some(),
            View::Arrangement | View::Modular => self
                .docked_clip()
                .and_then(|selection| {
                    let track = ws.song.track(selection.track)?;
                    crate::arrangement::clip_id(&ws.session, track, selection.clip?)
                })
                .is_some(),
        }
    }

    pub(super) fn can_toggle_clip_maximized(&self, ctx: &Context) -> bool {
        ctx.viewport_id() == ViewportId::ROOT
            && ctx.input(|input| input.focused)
            && self.can_maximize_clip()
            && !self.exit_approved
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && self.palette.is_none()
            && ctx.memory(|memory| memory.top_modal_layer().is_none())
    }

    pub(super) fn toggle_clip_maximized(&mut self, ctx: &Context) {
        if self.can_toggle_clip_maximized(ctx) {
            self.clip_maximized = !self.clip_maximized;
            self.cancel_hidden_automation();
            let focus = ctx
                .memory(|memory| memory.focused())
                .and_then(|id| ctx.read_response(id));
            let dock = egui::panel::PanelState::load(ctx, egui::Id::new(CLIP_DOCK_ID));
            self.focus_clip_toggle = !focus.zip(dock).is_some_and(|(focus, dock)| {
                focus.layer_id == egui::LayerId::background()
                    && dock.rect.contains_rect(focus.interact_rect)
            });
            ctx.request_repaint();
        }
    }

    pub(super) fn grid_target(
        &self,
        ctx: &Context,
        host: ViewportId,
    ) -> Option<(GridTarget, GridScale)> {
        let workspace = self.workspace.as_ref()?;
        let clip_active = if workspace.editor.is_floating() {
            host == ViewportId::from_hash_of(CLIP_WINDOW_ID)
        } else {
            self.editor_visible
                && !self.devices_detail_visible
                && (self.clip_maximized || GridTarget::last(ctx) == GridTarget::Clip)
        };
        if let Some(scale) = workspace.editor.grid_scale.filter(|_| clip_active) {
            return Some((GridTarget::Clip, scale));
        }
        Some((
            GridTarget::Arrangement,
            workspace.arrangement.edit_grid(&workspace.song).scale(),
        ))
    }

    pub(super) fn step_grid(&mut self, ctx: &Context, host: ViewportId, id: Shortcut) {
        let Some((target, scale)) = self.grid_target(ctx, host) else {
            return;
        };
        let tr = self.settings.current.translation();
        let grid = self.settings.current.grid_mut(target);
        grid.apply(id);
        let label = if grid.snap {
            grid.resolution_label(scale, &tr)
        } else {
            tr.text("Snap off").to_owned()
        };
        let name = tr.text(match target {
            GridTarget::Clip => "Clip editor grid",
            GridTarget::Arrangement => "Arrangement grid",
        });
        self.status(format!("{name} · {label}"));
        ctx.request_repaint_of(host);
    }

    /// Escape ends a guide before the window with the keyboard reacts to it.
    fn end_guide_on_escape(&mut self, ctx: &Context) {
        if self.assistant.manual_anchor().is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.assistant.end_manual_walk();
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    pub fn draw(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.device_editor.playhead = self.playback.beat;
        crate::devices_editor::TrackDrop::cancel_interrupted_drag(ctx);
        crate::settings::editor_keys::install(ctx, &self.settings.current);
        let translation = self.settings.preview().translation();
        documentation::set_language(ctx, &translation);
        translation.share(ctx);
        if !self.assistant_visible() {
            self.assistant.end_manual_walk();
        }
        self.end_guide_on_escape(ctx);
        ctx.data_mut(|data| {
            let id = egui::Id::new("manual-anchor");
            if let Some(anchor) = self.assistant.manual_highlight() {
                data.insert_temp(id, anchor);
            } else {
                data.remove::<&'static str>(id);
            }
        });
        if self.clip_maximized && !self.can_maximize_clip() {
            self.clip_maximized = false;
            self.focus_clip_toggle = false;
        }
        self.publish_recording_arms(ctx);
        self.live_midi_takes = self.workspace.as_ref().map_or_else(Vec::new, |workspace| {
            self.studio.follow_clip_revision(&workspace.session);
            self.recording.midi_takes(&workspace.session)
        });
        if let Some(workspace) = &mut self.workspace {
            workspace
                .arrangement
                .observe_playback(self.playback.playing);
        }
        self.assistant
            .set_installed_search(self.analysis.installed_search_folder());
        self.top(ctx, actions);
        self.footer(ctx, actions);
        let mut mixer_visible = false;
        self.device_editor.rack_plugin_visibility = self.settings.current.plugin_visibility.clone();
        ctx.data_mut(|data| {
            let id = egui::Id::new(PLAYING_BEAT_ID);
            if self.playback.playing {
                data.insert_temp(id, self.playback.beat);
            } else {
                data.remove::<f64>(id);
            }
        });
        self.device_editor
            .prepare_twin(ctx, self.playback.beat, || self.browser.twin_part_presets());
        self.device_editor.device_meters = self
            .workspace
            .as_ref()
            .filter(|_| !self.show_welcome)
            .and_then(|workspace| self.playback.device_meters(&workspace.session));
        if let Some(workspace) = &mut self.workspace
            && !self.show_welcome
        {
            self.device_editor.sync_midi_outputs(
                &workspace.session,
                &mut self.playback,
                self.settings.midi_inventory(),
                self.recording.busy(),
            );
            let progress = self
                .playback
                .mosaic_progress(&workspace.session)
                .or_else(|| workspace.assets.mosaic.active());
            self.device_editor
                .set_mosaic_progress(&workspace.session, progress);
            if self.device_editor.lists_mosaic_sounds() {
                self.device_editor
                    .set_mosaic_packs(self.browser.pack_presets(ctx));
            }
            workspace
                .editor
                .set_lilt_models(self.analysis.lilt_models());
            workspace.editor.language = self.settings.preview().ui_language();
            workspace.editor.single_click_adds_note =
                self.settings.current.piano_roll_single_click_adds_note;
            workspace.editor.label_all_notes = self.settings.current.piano_roll_label_all_notes;
            workspace.editor.set_velocity_wheel_reversed(
                self.settings.current.piano_roll_velocity_wheel_reversed,
            );
            self.transport(ctx, actions);
            if let Some(workspace) = &mut self.workspace {
                transport_readouts::follow_dragged_meter(ctx, workspace);
            }
            let detail_docked = self.detail_docked();
            self.cancel_hidden_automation();
            let full_width_docks =
                self.settings.preview().dock_placement.detail == dock::DetailPlacement::Bottom;
            let maximized = self.clip_maximized;
            let mixer_requested = self.show_mixer && !self.detached && !maximized;
            let detail = detail_docked.then(|| self.detail_least_height());
            dock::fit_main_window(ctx, mixer_requested, detail);
            let mixer_docked =
                mixer_requested && Self::mixer_fits(ctx, detail, ctx.available_rect().height());
            if maximized {
                // The filled editor keeps the Assistant beside it, so it claims its side first.
                self.right_dock(ctx, actions);
            }
            if maximized || full_width_docks && detail_docked {
                self.detail_dock(ctx, actions, mixer_docked);
            }
            if full_width_docks && mixer_docked {
                self.mixer_dock(ctx, actions);
                mixer_visible = true;
            }
            if !maximized {
                self.right_dock(ctx, actions);
            }
            if self.browser_visible && !maximized {
                let interactive = self.browser_project_controls_available();
                self.browser
                    .set_known_projects(self.recent.paths(), interactive);
                self.browser_panel(ctx, actions);
                if let Some(action) = self.browser.take_project_action() {
                    actions.push(Action::BrowserProject(action));
                }
                if let Some(path) = self.browser.take_project_open() {
                    actions.push(Action::OpenBrowserProject(path));
                }
            }
            if !full_width_docks && !maximized {
                if detail_docked {
                    self.detail_dock(ctx, actions, mixer_docked);
                }
                if mixer_docked {
                    self.mixer_dock(ctx, actions);
                    mixer_visible = true;
                }
            }
            if !maximized {
                if self.show_inspector {
                    self.inspect(ctx, actions);
                }
                self.timeline(ctx, actions);
            }
            if self.view != View::Session
                && let Some(workspace) = &self.workspace
                && let Some(action) = self.studio.release_hidden_session(&workspace.session)
            {
                actions.push(Action::Studio(action));
            }
            self.floating_clip_editor(ctx, actions);
            self.floating_device_editor(ctx, actions);
            let blocked = self.panels_blocked() || self.pending_project_save.is_some();
            if let Some(workspace) = &self.workspace {
                self.articulation.show(
                    ctx,
                    &workspace.session,
                    workspace.selected_track(),
                    blocked,
                    actions,
                );
            }
            if self.show_mixer && self.detached {
                mixer_visible |= self.mixer_window(ctx, actions);
            }
        } else {
            dock::fit_main_window(ctx, false, None);
            self.device_editor.close_windows();
            self.right_dock(ctx, actions);
            self.welcome(ctx, actions);
            self.welcome_edges(ctx, actions);
        }
        let focus = self
            .workspace
            .as_ref()
            .filter(|ws| self.arrangement_visible() && ws.arrangement.clip_edit_focused(ctx))
            .and_then(|ws| {
                ctx.memory(|m| m.focused())
                    .map(|id| (ws.session.stamp(), id))
            });
        ctx.data_mut(|d| {
            let key = egui::Id::new(CLIP_KEY_FOCUS);
            if let Some(focus) = focus {
                d.insert_temp(key, focus);
            } else {
                d.remove::<(ndms_session::Stamp, egui::Id)>(key);
            }
        });
        if let Some(drop) = crate::browser::device_drop::Request::take(ctx)
            && !self.device_editing_blocked()
            && self.pending_project_save.is_none()
        {
            actions.push(Action::BrowserDeviceDrop(drop, false));
        }
        if let Some(drop) = crate::devices_editor::TrackDrop::take(ctx)
            && !self.device_editing_blocked()
            && self.pending_project_save.is_none()
            && let Some(workspace) = &self.workspace
        {
            let stamp = workspace.session.stamp();
            match self
                .device_editor
                .transfer_to_track(&workspace.session, drop)
            {
                Ok(commands) if !commands.is_empty() => {
                    actions.push(Action::PanelCommands(stamp, commands));
                }
                Ok(_) => ctx.request_repaint(),
                Err(error) => self.status(error),
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let surface_meters = self.midi_monitor.hardware_surface_meters();
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let surface_meters = false;
        self.playback.show_mixer_meters(
            mixer_visible
                || surface_meters
                || self.view != View::Modular
                || self.studio.shows_track_headers(),
        );
        self.playback
            .show_stereo_meter(mixer_visible && mixer::map_selected(ctx));
        if !mixer_visible {
            mixer::cancel_map_gesture(ctx);
        }
        if self.modal.is_none()
            && !self.operation_modal_active()
            && let Some(action) = self.devices.show(
                ctx,
                &self.playback,
                self.workspace.as_ref().map(|ws| &ws.session),
                self.workspace.as_ref().and_then(Workspace::selected_track),
                &mut self.midi_monitor,
                self.recording.capturing(),
            )
        {
            actions.push(action);
        }
        if self.modal.is_none()
            && self.export.is_none()
            && self.freeze.is_none()
            && let Some(path) = self.analysis.show(
                ctx,
                &mut self.analysis_visible,
                self.settings.preview().ui_language(),
            )
        {
            actions.push(Action::Transition(Transition::Open(path)));
        }
        if self.modal.is_none() && !self.operation_modal_active() {
            if let Some(pack_id) = crate::devices_editor::take_mosaic_pack_install(ctx) {
                self.downloads_visible = true;
                self.downloads.open_sample_pack(&pack_id);
                ctx.request_repaint();
            }
            self.downloads
                .set_sample_folder(self.browser.sample_pack_folder().map(PathBuf::as_path));
            if self.show_downloads(ctx) {
                self.downloads_visible = false;
                self.analysis_visible = true;
                self.analysis.show_model_manager();
                ctx.request_repaint();
            }
            if self.downloads.sync_sample_roots(ctx, &mut self.browser) {
                self.settings.refresh_catalog_themes(ctx);
            }
            self.mcp_window(ctx, actions);
            self.browser.set_extra_mosaic_packs_folder(
                self.mcp.host.mosaic_packs_folder().map(Path::to_path_buf),
            );
            if self.mcp.host.take_mosaic_packs_changed() {
                self.browser.rescan_packs();
            }
            if let Err(error) = self.sync_mcp_grants() {
                self.stop_mcp();
                self.mcp.error = Some(error.to_string());
            }
            if let Some(source) = crate::browser::mosaic::Instrument::take(ctx)
                && self.pending_project_save.is_none()
                && !self.recording.busy()
                && (!source.from_library || self.browser.in_approved_folder(&source.path))
                && self
                    .workspace
                    .as_ref()
                    .is_some_and(|w| w.session.stamp() == source.stamp)
            {
                self.browser.stop_sample_player();
                let (stamp, path, library) = (source.stamp, source.path, source.from_library);
                match source.target {
                    Some(target) => self.mosaic_import.place_local(stamp, path, library, target),
                    None => self.mosaic_import.open_local(stamp, path, library),
                }
            }
            if self.pending_project_save.is_none()
                && !self.settings.is_open()
                && !self.multisample_window(ctx)
                && !self.mosaic_import_window(ctx)
            {
                self.mcp_reviews(ctx);
            }
            self.remote_window(ctx, actions);
            let can_switch = !self.playback.playing
                && !self.playback.preparing
                && !self.recording.busy()
                && self.export.is_none()
                && self.freeze.is_none();
            let previous = self.settings.current.stream_wav;
            self.settings_window(ctx, can_switch, actions);
            self.playback.set_render_workers(
                self.settings.current.render_workers,
                self.settings.current.lookahead,
            );
            let enabled = self.settings.current.stream_wav;
            if previous != enabled {
                self.playback.set_streaming(enabled);
                if let Some(ws) = &mut self.workspace {
                    ws.assets.set_streaming(enabled, ws.session.document(), ctx);
                }
            }
        }
        if !self.settings.showing_audio_tests()
            || self.modal.is_some()
            || self.operation_modal_active()
            || self.recording.busy()
        {
            self.playback.stop_audio_tests();
        }
        if self.modal.is_none()
            && !self.operation_modal_active()
            && self
                .playback
                .show_dsp_monitor(ctx, self.settings.preview().ui_language())
        {
            actions.push(Action::DeviceWindow);
        }
        let host = self.palette_host;
        let closed = if host == ViewportId::from_hash_of(CLIP_WINDOW_ID) {
            !self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.editor.is_floating() && !self.show_welcome)
        } else if host == ViewportId::from_hash_of(MIXER_WINDOW_ID) {
            !(self.detached && self.show_mixer && self.workspace.is_some() && !self.show_welcome)
        } else {
            host != ViewportId::ROOT && self.device_editor.window_track(host).is_none()
        };
        if closed {
            self.forget_palette_host();
        }
        self.show_palette(ctx, actions);
        self.show_palette_undo(ctx, actions);
        if let Some((stamp, request)) = control_automation::take(ctx) {
            actions.push(Action::ControlAutomation(stamp, request));
        }
        self.dialog(ctx, actions);
        self.show_help_window(ctx);
        if self.device_editor.take_find_effect() {
            self.browser_visible = true;
            self.browser.find_audio_effect();
            ctx.request_repaint();
        }
        if self.device_editor.take_find_instrument() {
            self.browser_visible = true;
            self.browser.find_instrument();
            ctx.request_repaint();
        }
        if let Some(focus) = self.device_editor.take_hosted_focus()
            && let Some(workspace) = &mut self.workspace
            && workspace
                .arrangement
                .follow_hosted_control(&workspace.session, focus)
        {
            ctx.request_repaint();
        }
        if let Some(workspace) = &mut self.workspace
            && let Some(problem) =
                workspace
                    .arrangement
                    .follow_learn(ctx, &workspace.session, &mut self.device_editor)
        {
            self.error("Learn could not start", problem);
        }
    }

    fn show_help_window(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.help_window.take() else {
            return;
        };
        let translation = self.settings.preview().translation();
        let language = self.settings.preview().ui_language();
        if !self.exit_approved && dialog.show_window(ctx, &translation, language) {
            self.help_window = Some(dialog);
        }
    }

    fn file_menu(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let ctx = &ui.ctx().clone();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        menu(
            ui,
            tr("New project"),
            &self.settings.current.label(ctx, Shortcut::New),
            true,
            Action::Transition(Transition::New),
            actions,
        );
        menu(
            ui,
            tr("Open project…"),
            &self.settings.current.label(ctx, Shortcut::Open),
            true,
            Action::OpenPicker,
            actions,
        );
        let recent = ui.menu_button(tr("Open recent"), |ui| {
            let layer = ui.layer_id();
            if !ctx.memory(|memory| memory.areas().visible_last_frame(&layer)) {
                self.recent.refresh();
            }
            self.recent.poll(ctx);
            if self.recent.available().next().is_none() {
                ui.add_enabled(false, Button::new(tr("No recent projects")));
            }
            for project in self.recent.available() {
                let row = egui::UiBuilder::new().id(("open-recent-project", &project.path));
                let response = ui
                    .scope_builder(row, |ui| ui.button(&project.title))
                    .inner
                    .on_hover_text(project.path.to_string_lossy());
                if project_focus(ui, response).clicked() {
                    actions.push(Action::Transition(Transition::Open(project.path.clone())));
                    ui.close();
                }
            }
        });
        project_focus(ui, recent.response);
        menu(
            ui,
            tr("Import audio…"),
            &self.settings.current.label(ctx, Shortcut::ImportAudio),
            self.workspace.is_some() && !self.show_welcome,
            Action::ImportAudio,
            actions,
        );
        if cfg!(any(unix, windows)) {
            menu(
                ui,
                tr("Import SF2 or SFZ instrument…"),
                "",
                self.workspace.is_some() && !self.show_welcome && !self.recording.busy(),
                Action::ImportMosaic,
                actions,
            );
        }
        menu(
            ui,
            tr("Save"),
            &self.settings.current.label(ctx, Shortcut::Save),
            self.workspace.is_some() && !self.show_welcome,
            Action::Save,
            actions,
        );
        menu(
            ui,
            tr("Save as…"),
            &self.settings.current.label(ctx, Shortcut::SaveAs),
            self.workspace.is_some() && !self.show_welcome,
            Action::SaveAs { version: false },
            actions,
        );
        menu(
            ui,
            tr("Save version with note…"),
            &self
                .settings
                .current
                .label(ctx, Shortcut::SaveVersionWithNote),
            self.workspace.is_some() && !self.show_welcome,
            Action::SaveVersionWithNote,
            actions,
        );
        menu(
            ui,
            tr("Save version as…"),
            &self.settings.current.label(ctx, Shortcut::SaveVersion),
            self.workspace.is_some()
                && !self.show_welcome
                && self.settings.current.record_version_history,
            Action::SaveAs { version: true },
            actions,
        );
        menu(
            ui,
            tr("Version history…"),
            &self.settings.current.label(ctx, Shortcut::History),
            self.path().is_some(),
            Action::History,
            actions,
        );
        ui.separator();
        menu(
            ui,
            tr("Export audio…"),
            &self.settings.current.label(ctx, Shortcut::Export),
            self.export_ready(),
            Action::Export,
            actions,
        );
        menu(
            ui,
            tr("Crash recovery…"),
            "",
            self.recovery_offer.is_some(),
            Action::Recovery,
            actions,
        );
        menu(
            ui,
            tr("Quit NDMS"),
            &self.settings.current.label(ctx, Shortcut::Quit),
            true,
            Action::Transition(Transition::Quit),
            actions,
        );
    }

    fn top(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        if let Some(workspace) = &self.workspace
            && !self.show_welcome
            && ctx.input(|input| input.viewport().fullscreen == Some(true))
        {
            // The transport is the top edge of a full screen (MainWindow.axaml.cs:149-156).
            // Only a menu bar that is shown stays above it (MainWindow.MenuButton.cs:118-119).
            self.recording.show_window(
                ctx,
                Some(workspace),
                &self.playback,
                &self.settings,
                actions,
            );
            if !self.collapsed_app_menu(ctx) {
                egui::TopBottomPanel::top("menu-row")
                    .frame(panel(
                        worn_surface(PANEL, self.settings.preview().classic),
                        16,
                        2,
                    ))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| self.app_menus(ui, actions, false, None))
                    });
            }
            return;
        }
        let shows_menus = !self.in_system_menu_bar() && !self.collapsed_app_menu(ctx);
        let frame = panel(worn_surface(PANEL, self.settings.preview().classic), 16, 0);
        // Nota keeps its menus on a row of their own (MainWindow.axaml 162). They join this bar
        // only where they leave room for its controls.
        let widths_id = egui::Id::new("project-bar-widths");
        let room = ctx.available_rect().width() - frame.total_margin().sum().x;
        let needs_row = |[menus, rest]: [f32; 2]| shows_menus && menus + rest > room;
        let known = ctx.data(|data| data.get_temp(widths_id).unwrap_or_default());
        let menu_row = needs_row(known);
        let [mut menus, mut rest] = [0.0; 2];
        egui::TopBottomPanel::top("project-bar")
            .exact_height(if menu_row { 60.0 + MENU_ROW } else { 60.0 })
            .frame(frame)
            .show(ctx, |ui| {
                if menu_row {
                    let row = vec2(room, MENU_ROW - ui.spacing().item_spacing.y);
                    ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                        let left = ui.cursor().left();
                        self.app_menus(ui, actions, false, None);
                        menus = ui.cursor().left() - left;
                    });
                }
                ui.horizontal_centered(|ui| {
                    let bar_left = ui.cursor().left();
                    let compact_title = ui.available_width() < 1000.0;
                    mark(ui, 29.0);
                    ui.label(strong(crate::settings::loc("NDMS"), 17.0));
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(3.0);
                    if self.in_system_menu_bar() {
                        // Nota draws no menus in the window there (MainWindow.MenuKeys.cs:47).
                    } else if menu_row {
                        // Drawn above.
                    } else if shows_menus {
                        let left = ui.cursor().left();
                        self.app_menus(ui, actions, false, None);
                        menus = ui.cursor().left() - left;
                    } else if self.show_welcome || self.workspace.is_none() {
                        self.menu_key(ui, actions);
                    }
                    if let Some(workspace) = &self.workspace
                        && !self.show_welcome
                    {
                        ui.add_space(9.0);
                        ui.separator();
                        ui.add_space(7.0);
                        ui.add_sized(
                            [if compact_title { 116.0 } else { 180.0 }, 27.0],
                            egui::Label::new(
                                strong(workspace.title(), 17.0)
                                    .color(role_color("TextHeading", color(INK))),
                            )
                            .truncate()
                            .halign(Align::Min),
                        )
                        .on_hover_text(
                            workspace
                                .path()
                                .map_or(tr("Untitled").into(), |path| path.to_string_lossy()),
                        );
                        if self.dirty() {
                            ui.label(RichText::new(tr("Unsaved")).size(11.0).color(color(AMBER)));
                        }
                    }
                    if let Some(workspace) = &self.workspace
                        && !self.show_welcome
                    {
                        self.recording.show(
                            ui,
                            Some(workspace),
                            &self.playback,
                            &self.settings,
                            actions,
                        );
                    }
                    rest = ui.cursor().left() - bar_left - if menu_row { 0.0 } else { menus };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.workspace.is_some() && !self.show_welcome {
                            let mut dock_key = |icon: &str, label: &str, selected| {
                                let button = ui.add(Button::selectable(selected, icon));
                                button.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        button.enabled(),
                                        selected,
                                        label,
                                    )
                                });
                                button
                            };
                            let assistant = tr("Assistant");
                            let assistant_button =
                                dock_key("💬", assistant, self.assistant_visible());
                            if assistant_button
                                .clone()
                                .on_hover_text(format!(
                                    "{assistant}  ·  {}",
                                    self.settings.current.label(ctx, Shortcut::ToggleAssistant)
                                ))
                                .clicked()
                            {
                                actions.push(Action::ToggleAssistant);
                            }
                            let scripts = tr("Scripts");
                            let scripts_button = dock_key("🔑", scripts, self.scripts_visible);
                            crate::connections::assistant_manual::outline(
                                ui,
                                &assistant_button,
                                "ui:transport.assistant",
                            );
                            if scripts_button.on_hover_text(scripts).clicked() {
                                self.toggle_scripts_dock(ctx);
                            }
                        }
                        let ports = tr("Audio output and MIDI ports");
                        let devices = ui.add(quiet_button(tr("Devices"))).on_hover_text(ports);
                        devices.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                devices.enabled(),
                                ports,
                            )
                        });
                        if devices.clicked() {
                            actions.push(Action::DeviceWindow);
                        }
                        if self.workspace.is_some() && !self.show_welcome {
                            if ui
                                .add_enabled(self.export_ready(), quiet_button(tr("Export audio…")))
                                .on_disabled_hover_text(tr(self.render_block_reason()))
                                .clicked()
                            {
                                actions.push(Action::Export);
                            }
                            let save_as =
                                ui.add(primary_button(tr("Save as…")))
                                    .on_hover_text(format!(
                                        "{}  ·  {}",
                                        tr("Save a new .nota bundle"),
                                        self.settings.current.label(ctx, Shortcut::SaveAs)
                                    ));
                            if project_focus(ui, save_as).clicked() {
                                actions.push(Action::SaveAs { version: false });
                            }
                        } else {
                            let open = ui.add(quiet_button(tr("Open…"))).on_hover_text(format!(
                                "{}  ·  {}",
                                tr("Open a .nota bundle"),
                                self.settings.current.label(ctx, Shortcut::Open)
                            ));
                            if project_focus(ui, open).clicked() {
                                actions.push(Action::OpenPicker);
                            }
                        }
                        rest += ui.min_rect().width();
                    });
                });
                let rect = ui.max_rect();
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 0.5,
                    Stroke::new(1.0, color(LINE)),
                );
            });
        let measured = [menus, rest];
        ctx.data_mut(|data| data.insert_temp(widths_id, measured));
        if needs_row(measured) != menu_row {
            ctx.request_discard("the menus moved to or from their own row");
        }
    }

    #[cfg(test)]
    pub(crate) fn draw_arrangement_numeric_test_transport(
        &mut self,
        ctx: &Context,
        actions: &mut Vec<Action>,
    ) {
        self.transport(ctx, actions);
    }

    #[cfg(test)]
    pub(crate) fn draw_test_transport(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.transport(ctx, actions);
    }

    fn transport(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.metronome
            .poll_sounds(ctx, &mut self.settings.current, &mut self.playback);
        // The recording setup changes the count-in as well.
        self.settings.current.count_in_bars = self.recording.count_in_bars();
        let Some(workspace) = &self.workspace else {
            return;
        };
        let clock = transport_readouts::Clock::read(workspace, &self.playback);
        let collapsed = self.collapsed_app_menu(ctx);
        let overrides = workspace.session.automation_override_count();
        let dialog =
            self.settings.is_open() || self.modal.is_some() || self.pending_project_save.is_some();
        let transport_blocked = self.recording.busy() || dialog;
        let blocked = self.recording_locks_panels() || dialog;
        let tempo_blocked = transport_blocked && (dialog || !self.take_follows_tempo());
        let detail = self.detail_docked().then(|| self.detail_least_height());
        let available = ctx.available_rect();
        let frame = panel(worn_surface(BASE, self.settings.preview().classic), 15, 0);
        let now = ctx.input(|input| input.time);
        let remaining = self.tap_tempo_until - now;
        if remaining > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        }
        let mut transport = transport_overflow::Bar {
            app: self,
            clock,
            blocked,
            transport_blocked,
            tempo_blocked,
            collapsed,
            overrides,
            now,
            mixer_fits: false,
            reveal_mixer: false,
            readout: crate::midi_monitor::marks::readout(ctx),
        };
        let fit = transport.fit(ctx, available.width() - frame.total_margin().sum().x);
        transport.mixer_fits = Self::mixer_fits(ctx, detail, available.height() - fit.height());
        egui::TopBottomPanel::top("transport")
            .exact_height(fit.height())
            .frame(frame)
            .show(ctx, |ui| transport.show(ui, fit, actions));
        if transport.reveal_mixer {
            self.close_detail_dock(ctx);
        }
    }

    fn transport_primary(
        &self,
        ui: &mut Ui,
        clock: &transport_readouts::Clock,
        show_time: &mut bool,
        actions: &mut Vec<Action>,
    ) {
        let ctx = &ui.ctx().clone();
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let playing = self.playback.playing;
        let play_ready = ui.is_visible() && self.play_ready();
        let workspace = self.workspace.as_ref().unwrap();
        let rewind = ui
            .add_sized([38.0, 34.0], quiet_button("|<"))
            .on_hover_text(format!(
                "{}  ·  {}",
                tr("Return to the start"),
                self.settings.current.label(ctx, Shortcut::Home)
            ));
        rewind.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tr("Return to start"))
        });
        if rewind.clicked() {
            actions.push(Action::Seek(0.0));
        }
        let play = if playing { tr("Pause") } else { tr("Play") };
        let button = if playing {
            primary_button(play)
        } else {
            quiet_button(play)
        };
        let play_button = ui
            .add_enabled_ui(play_ready || playing, |ui| {
                ui.add_sized([64.0, 34.0], button)
            })
            .inner
            .on_hover_text(format!(
                "{}  ·  {}",
                if playing {
                    tr("Play / Pause")
                } else {
                    tr("Playback")
                },
                self.settings.current.label(
                    ctx,
                    if playing {
                        Shortcut::PlayPause
                    } else {
                        Shortcut::Play
                    },
                )
            ))
            .on_disabled_hover_text(tr("Play needs a supported audio arrangement"));
        crate::connections::assistant_manual::outline(ui, &play_button, "ui:transport.play");
        transport_menu(ui, &play_button, Transport::Play);
        if play_button.clicked() {
            actions.push(if playing {
                Action::PlayPause
            } else {
                Action::PlayStop
            });
        }
        let stop_button = ui
            .add_sized([52.0, 34.0], quiet_button(tr("Stop")))
            .on_hover_text(format!(
                "{}  ·  {}",
                tr("Stop and rewind"),
                self.settings.current.label(ctx, Shortcut::Stop)
            ));
        crate::connections::assistant_manual::outline(ui, &stop_button, "ui:transport.stop");
        transport_menu(ui, &stop_button, Transport::Stop);
        if stop_button.clicked() {
            actions.push(Action::Stop);
        }
        ui.add_space(6.0);
        transport_readouts::position(ui, &workspace.song, clock, show_time, language);
    }

    fn transport_secondary(
        &self,
        ui: &mut Ui,
        clock: &transport_readouts::Clock,
        tempo_blocked: bool,
        actions: &mut Vec<Action>,
    ) {
        let ctx = &ui.ctx().clone();
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let workspace = self.workspace.as_ref().unwrap();
        let stamp = workspace.session.stamp();
        let active = self.record_button_active();
        let record = ui
            .add_sized([28.0, 34.0], quiet_button("●").selected(active))
            .on_hover_text(format!(
                "{} · {}",
                tr("Record"),
                self.settings.current.label(ctx, Shortcut::Record)
            ));
        project_focus(ui, record.clone()).widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Button,
                record.enabled(),
                active,
                tr("Record"),
            )
        });
        transport_menu(ui, &record, Transport::Record);
        crate::connections::assistant_manual::outline(ui, &record, "ui:transport.record");
        if record.clicked() {
            actions.push(Action::Recording(crate::record::RecordingAction::Toggle));
        }
        well(ui, |ui| {
            ui.label(secondary(tr("Tempo")));
            let field =
                transport_readouts::tempo(ui, self, clock.bpm, stamp, language, tempo_blocked);
            crate::connections::assistant_manual::outline(
                ui,
                &field.response,
                "ui:transport.tempo",
            );
            match field.inner {
                Some(action) => actions.push(action),
                None if self.tempo_recording.in_progress() => {
                    actions.push(Action::TempoGesture(stamp, None));
                }
                None => {}
            }
            ui.label(secondary(loc("BPM")));
        });
    }

    pub(crate) fn timeline(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.browser.prepare_locate_menu(ctx);
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let modular_shortcuts = self.detached_keys_available();
        let session_can_start =
            self.view == View::Session && !self.playback.playing && self.play_ready();
        let freeze_availability = self.freeze_availability();
        let kit_drops_allowed =
            !self.device_editing_blocked() && self.pending_project_save.is_none();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let stamp = workspace.session.stamp();
        let recent = crate::arrangement::add_track::visible(
            &self.settings.current.recent_instruments,
            |id| {
                self.settings
                    .current
                    .plugin_visibility
                    .enabled(id)
                    .then(|| {
                        self.device_editor
                            .approved_instrument_name(stamp.generation, id)
                    })
                    .flatten()
            },
        );
        if SharedInputs::share(
            ctx,
            self.recording
                .input_layout(self.playback.asio_input(), &self.settings.current),
        ) {
            actions.push(Action::OpenPaletteSettings(
                Page::Connection(ConnectionPage::Inputs),
                egui::ViewportId::ROOT,
            ));
        }
        let track_menu = crate::arrangement::add_track::TrackMenu {
            language,
            recent: &recent,
        };
        workspace.arrangement.track_menu_shortcuts = [
            Shortcut::Rename,
            Shortcut::GroupTracks,
            Shortcut::UngroupTracks,
        ]
        .map(|shortcut| self.settings.current.label(ctx, shortcut));
        workspace.arrangement.players = self.remote.players();
        let mut modular_palette = None;
        let mut view_area = Rect::NOTHING;
        egui::CentralPanel::default()
            .frame(panel(
                worn_surface(CANVAS, self.settings.preview().classic),
                0,
                0,
            ))
            .show(ctx, |ui| {
                panel(worn_surface(BASE, self.settings.preview().classic), 11, 3).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let arrangement_tab = ui.selectable_value(
                            &mut self.view,
                            View::Arrangement,
                            tr("Arrangement"),
                        );
                        crate::connections::assistant_manual::outline(
                            ui,
                            &arrangement_tab,
                            "ui:view.arrangement",
                        );
                        let session_tab =
                            ui.selectable_value(&mut self.view, View::Session, tr("Session"));
                        if self.view == View::Arrangement
                            && kit_drops_allowed
                            && peek_session_tab(&session_tab, stamp)
                        {
                            self.view = View::Session;
                        }
                        let modular_tab =
                            ui.selectable_value(&mut self.view, View::Modular, tr("Modular"));
                        crate::connections::assistant_manual::outline(
                            ui,
                            &session_tab,
                            "ui:view.session",
                        );
                        crate::connections::assistant_manual::outline(
                            ui,
                            &modular_tab,
                            "ui:view.modular",
                        );
                        self.browser.set_modular_context(self.view == View::Modular);
                    });
                });
                view_area = ui.available_rect_before_wrap();
                if self.view != View::Arrangement {
                    let input = if self.view == View::Session {
                        let mut runtime = self.playback.studio_runtime(
                            &workspace.session,
                            self.recording.session_capture()
                                || self.recording.slot_take_in_progress(),
                        );
                        if let Ok(launch) = &mut runtime.launch {
                            launch.recording_slots = self.recording.slot_indicators().collect();
                            launch.recording_midi = self
                                .live_midi_takes
                                .iter()
                                .filter(|take| take.scene.is_some())
                                .cloned()
                                .collect();
                            if !launch.recording_slots.is_empty() {
                                launch.joinable_tracks = (0..crate::song::array(
                                    &workspace.session.document().manifest()["tracks"],
                                )
                                .len())
                                    .filter_map(|index| workspace.session.track_id(index))
                                    .filter(|track| self.recording.can_join_slot(*track))
                                    .collect();
                            }
                        }
                        runtime.connectable &= session_can_start;
                        self.studio.show_session_with_layout(
                            ui,
                            &workspace.session,
                            &runtime,
                            track_menu,
                            crate::studio::SessionLayout {
                                clipboard: Some(&workspace.arrangement.clipboard),
                                orientation: self.settings.current.session_grid,
                                inspector: self.settings.current.session_inspector,
                                track_headers: self.settings.preview().dock_placement.track_headers,
                                assets: Some(&workspace.assets),
                                mix: Some(crate::studio::SessionMix {
                                    song: &workspace.song,
                                    levels: mixer::compact::Readout::of(
                                        &self.playback,
                                        &workspace.session,
                                    ),
                                    beat: self.playback.beat,
                                    playing: self.playback.playing,
                                }),
                            },
                            &mixer::CueOutput::read(&self.playback),
                        )
                    } else {
                        workspace.arrangement.track_headers =
                            self.settings.preview().dock_placement.track_headers;
                        workspace.arrangement.freeze_availability = freeze_availability;
                        self.studio.show_modular(
                            ui,
                            &workspace.session,
                            workspace.modular_track(),
                            self.playback.cue_output().as_deref(),
                            language,
                            crate::studio::ModularCards {
                                headers: Some(crate::arrangement::ModularHeaders {
                                    arrangement: &mut workspace.arrangement,
                                    song: &workspace.song,
                                    menu: track_menu,
                                    show_cue: mixer::CueOutput::read(&self.playback)
                                        .show_track_keys(crate::song::array(
                                            &workspace.session.document().manifest()["tracks"],
                                        )),
                                    processing: self
                                        .browser
                                        .arrangement_audio_imports(&workspace.session)
                                        .processing_tracks,
                                    mixer: mixer::compact::Readout::of(
                                        &self.playback,
                                        &workspace.session,
                                    ),
                                    playing: self.playback.playing,
                                }),
                                shortcuts: modular_shortcuts.then_some(&self.settings.current),
                                activity: self.playback.routing_activity(&workspace.session),
                                editor: &mut self.device_editor,
                                editable: kit_drops_allowed,
                                cv_readback: self
                                    .playback
                                    .cv_readback(&workspace.session, &workspace.song.tempo),
                            },
                        )
                    };
                    modular_palette = input.modular_palette;
                    actions.extend(input.window_actions);
                    if kit_drops_allowed && let Some(drop) = input.kit_drop {
                        drop.enqueue(ctx, &workspace.session);
                    }
                    if let Some(orientation) = input.session_grid {
                        self.settings.current.session_grid = orientation;
                        ctx.request_repaint();
                    }
                    if let Some(visible) = input.session_inspector {
                        self.settings.current.session_inspector = visible;
                        ctx.request_repaint();
                    }
                    if input.open_mixer {
                        self.show_mixer = true;
                    }
                    if let Some(detail) = input.clip_detail
                        && (detail == crate::studio::SessionClipDetail::Open
                            || self.settings.current.open_detail_on_select
                                && !self.editor_visible
                                && !self.devices_detail_visible)
                    {
                        self.editor_visible = true;
                        self.devices_detail_visible = false;
                        workspace.editor.select_detail_tab(false);
                        ctx.request_repaint();
                    }
                    if let Some((drop, track, scene)) = input.midi_drop {
                        actions.push(Action::ImportMidi(
                            stamp,
                            ndms_session::MidiImportTarget::Session { track, scene },
                            drop,
                        ));
                    }
                    if let Some((drop, track, scene)) = input.audio_drop {
                        actions.push(Action::ImportAt {
                            drop,
                            stamp,
                            target: ndms_session::AudioImportTarget::Session {
                                track,
                                scene,
                                beat: self.playback.beat,
                            },
                        });
                    }
                    if let Some(add) = input.add_track {
                        actions.push(Action::AddTrack(stamp, add));
                    }
                    if let Some((track, action)) = input.track_navigation {
                        track_header_navigation(
                            &mut self.view,
                            &mut self.studio,
                            track,
                            action,
                            actions,
                        );
                    }
                    if let Some(track) = input.delete_track {
                        actions.push(Action::TrackEdit(
                            stamp,
                            crate::arrangement::TrackEdit::Delete,
                            vec![track],
                        ));
                    }
                    if input.select_master {
                        actions.push(Action::SelectMixerMaster(stamp.generation));
                    } else if let Some(track) = input.select_track {
                        actions.push(Action::SelectTrack(track));
                    }
                    if input.open_devices {
                        actions.push(Action::ShowSelectionDetail(
                            crate::arrangement::SelectionDetail::Open,
                        ));
                    }
                    if !input.commands.is_empty() {
                        actions.push(Action::PanelCommands(
                            workspace.session.stamp(),
                            input.commands,
                        ));
                    }
                    if let Some(location) = input.clip_location {
                        actions.push(Action::LocateClip(stamp, location));
                    }
                    if let Some(action) = input.playback {
                        actions.push(Action::Studio(action));
                    }
                    if let Some((track, scene)) = input.record_slot {
                        actions.push(Action::Recording(
                            crate::record::RecordingAction::RecordSlot { track, scene },
                        ));
                    }
                    if let Some(track) = input.stop_slot_recording {
                        actions.push(Action::Recording(crate::record::RecordingAction::StopSlot(
                            track,
                        )));
                    }
                    if input.open_session_recording {
                        actions.push(Action::Recording(
                            crate::record::RecordingAction::ShowSession,
                        ));
                    }
                    if input.stop_session_recording {
                        actions.push(Action::Recording(
                            crate::record::RecordingAction::ShowSession,
                        ));
                        actions.push(Action::Recording(crate::record::RecordingAction::Stop));
                    }
                    if input.start_playback {
                        actions.push(Action::PlayStop);
                    }
                    return;
                }
                let compact = ui.available_width() < 580.0;
                panel(worn_surface(PANEL, self.settings.preview().classic), 13, 8).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(strong(tr("Tracks"), 15.0));
                        ui.add_space(8.0);
                        let mut add = None;
                        if compact {
                            track_menu.button(ui, None, &mut add);
                        } else {
                            for (kind, _, label) in crate::arrangement::add_track::KINDS {
                                if ui.add(quiet_button(tr(label))).clicked() {
                                    add = Some(crate::arrangement::add_track::AddTrack {
                                        kind,
                                        after: None,
                                    });
                                }
                            }
                        }
                        if let Some(add) = add {
                            actions.push(Action::AddTrack(stamp, add));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let suspended = workspace.arrangement.follow_suspended();
                            let mut following = workspace.arrangement.follow && !suspended;
                            let label = if suspended { "Follow paused" } else { "Follow" };
                            let response = ui.toggle_value(&mut following, tr(label));
                            let response = if suspended {
                                response.on_hover_text(tr("Resume following the playhead"))
                            } else {
                                response
                            };
                            if response.changed() {
                                actions.push(Action::ToggleFollowPlayhead);
                            }
                            if ui
                                .add(quiet_button(tr("Fit")))
                                .on_hover_text(tr("Fit project to timeline"))
                                .clicked()
                            {
                                let width =
                                    workspace.arrangement.timeline_width(ui.max_rect().width());
                                workspace.arrangement.suspend_follow();
                                workspace.arrangement.fit(workspace.song.end_beat, width);
                            }
                            if ui
                                .add_sized([28.0, 27.0], quiet_button("+"))
                                .on_hover_text(format!("{}  ·  =", tr("Zoom in")))
                                .clicked()
                            {
                                workspace.arrangement.zoom_at(1.25, 0.0);
                            }
                            ui.label(
                                digits(
                                    format!("{:.0} px/beat", workspace.arrangement.pixels_per_beat),
                                    10.0,
                                )
                                .color(color(MUTED)),
                            );
                            if ui
                                .add_sized([28.0, 27.0], quiet_button("−"))
                                .on_hover_text(format!("{}  ·  −", tr("Zoom out")))
                                .clicked()
                            {
                                workspace.arrangement.zoom_at(0.8, 0.0);
                            }
                        });
                    });
                });
                let timeline_bounds = ui.available_rect_before_wrap();
                workspace
                    .arrangement
                    .show_meter_track(self.settings.current.arrangement_show_meter_track, language);
                workspace
                    .arrangement
                    .set_sections_visible(self.settings.current.arrangement_show_sections);
                workspace.arrangement.show_overview =
                    self.settings.current.arrangement_show_overview;
                workspace.arrangement.clip_names = self.settings.current.arrangement_clip_names;
                workspace.arrangement.grid_settings = self.settings.current.arrangement_grid;
                workspace.arrangement.phrase_bars = self.settings.preview().phrase_bars;
                workspace.arrangement.track_headers =
                    self.settings.preview().dock_placement.track_headers;
                workspace.arrangement.show_time = self.settings.current.transport_show_time;
                workspace.arrangement.freeze_availability = freeze_availability;
                workspace.arrangement.can_transcribe = self.analysis.can_transcribe();
                let session_recording = self.recording.session_clips(&workspace.session);
                let audio_takes = self.recording.audio_takes(&workspace.session);
                let audio_imports = self.browser.arrangement_audio_imports(&workspace.session);
                let audio_track_pending = audio_imports.placeholder.is_some();
                workspace.arrangement.prepare_hosted_automation(
                    &workspace.session,
                    &self.playback,
                    &self.device_editor,
                );
                let input = workspace.arrangement.show(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &workspace.assets,
                    crate::arrangement::ArrangementTransport {
                        beat: self.playback.beat,
                        playing: self.playback.playing,
                        recording: &self.live_midi_takes,
                        audio_recording: &audio_takes,
                        session_recording: &session_recording,
                        pending_audio_track: Some(audio_imports),
                        mixer: mixer::compact::Readout::of(&self.playback, &workspace.session),
                    },
                    track_menu,
                    &mixer::CueOutput::read(&self.playback),
                );
                self.settings.current.arrangement_show_sections =
                    workspace.arrangement.sections_visible();
                self.settings.current.arrangement_grid = workspace.arrangement.grid_settings;
                if kit_drops_allowed && let Some(drop) = input.kit_drop {
                    drop.enqueue(ctx, &workspace.session);
                }
                if let Some(add) = input.add_track {
                    actions.push(Action::AddTrack(stamp, add));
                }
                if let Some(track) = input.sample_peek {
                    actions.push(Action::OpenMixerDevices(stamp.generation, track, None));
                }
                if let Some(detail) = input.selection_detail {
                    actions.push(Action::ShowSelectionDetail(detail));
                }
                if let Some(beat) = input.seek {
                    actions.push(Action::Seek(beat));
                }
                if !input.commands.is_empty() {
                    actions.push(Action::PanelCommands(
                        workspace.session.stamp(),
                        input.commands,
                    ));
                }
                if let Some(message) = input.notice {
                    actions.push(Action::ArrangementNotice(message));
                }
                if let Some((track, action)) = input.track_navigation {
                    track_header_navigation(
                        &mut self.view,
                        &mut self.studio,
                        track,
                        action,
                        actions,
                    );
                }
                if let Some((edit, tracks)) = input.track_edit {
                    actions.push(Action::TrackEdit(stamp, edit, tracks));
                }
                if let Some((edit, tracks)) = input.track_freeze {
                    actions.push(Action::TrackFreeze(stamp, edit, tracks));
                }
                if let Some(location) = input.clip_location {
                    actions.push(Action::LocateClip(stamp, location));
                }
                if let Some(at) = input.paste_bounced {
                    actions.push(Action::PasteBounced(stamp, Some(at)));
                }
                if input.consolidate {
                    actions.push(Action::ConsolidateClips);
                }
                if let Some((track, index, kind)) = input.clip_analysis {
                    actions.push(Action::AnalyzeAudioClip(stamp, track, index, kind));
                }
                if input.setup_transcription {
                    self.analysis.show_transcription_setup();
                    self.analysis_visible = true;
                    ctx.request_repaint();
                }
                if let Some((drop, track, beat)) = input.midi_drop {
                    actions.push(Action::ImportMidi(
                        stamp,
                        ndms_session::MidiImportTarget::Arrangement { track, beat },
                        drop,
                    ));
                }
                if let Some((drop, track, beat)) = input.audio_drop {
                    actions.push(Action::ImportAt {
                        drop,
                        stamp,
                        target: match track {
                            Some(track) => {
                                ndms_session::AudioImportTarget::Arrangement { track, beat }
                            }
                            None => ndms_session::AudioImportTarget::NewArrangementTrack { beat },
                        },
                    });
                }
                if workspace.song.tracks.is_empty() && !audio_track_pending {
                    let canvas = workspace.arrangement.timeline_rect(timeline_bounds);
                    let rect = Rect::from_min_max(
                        canvas.min + vec2(31.0, 92.0),
                        canvas.max - vec2(28.0, 28.0),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        ui.label(strong(tr("No tracks in this project"), 21.0));
                        ui.add_space(6.0);
                        if ui.add(primary_button(tr("Add audio track"))).clicked() {
                            actions.push(Action::AddTrack(
                                stamp,
                                crate::arrangement::add_track::AddTrack {
                                    kind: crate::arrangement::add_track::NewTrack::Audio,
                                    after: None,
                                },
                            ));
                        }
                    });
                }
            });
        crate::connections::assistant_manual::outline_panel(
            ctx,
            view_area,
            right_dock::view_anchor(self.view),
        );
        if let Some(target) = modular_palette
            && self.detached_palette_available()
        {
            self.toggle_palette_modular_window(ctx, target);
        }
    }

    fn browser_panel(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.browser.set_modular_context(self.view == View::Modular);
        let history = self.history_dock_controls();
        let blocked = self.device_editing_blocked();
        let freeze = self.freeze_availability();
        let can_edit = !blocked && self.pending_project_save.is_none();
        let workspace = self.workspace.as_mut().expect("browser requires a project");
        let session = &workspace.session;
        let audio = match self.view {
            View::Arrangement => workspace
                .arrangement
                .selected_audio(session, &workspace.song),
            View::Session => match self.studio.session_selection(session) {
                Some(crate::studio::SessionSelection::Slot { track, scene }) => {
                    crate::studio::slot_audio(session, track, scene)
                }
                _ => None,
            },
            View::Modular => None,
        };
        self.browser.mark_clip_source(audio.and_then(|clip| {
            crate::file_reveal::source(session.document(), clip, |reference| {
                self.browser.origin_paths().resolve(reference)
            })
            .map(|(_, path)| path)
        }));
        let stamp = workspace.session.stamp();
        let plugins = self.device_editor.browser_plugin_catalog(stamp.generation);
        self.browser
            .list_unreviewed(self.settings.unreviewed_plugins(ctx, &plugins));
        let side = self.settings.preview().dock_placement.browser;
        self.browser.side = side;
        let edge = dock::Edge::Browser(side);
        let area = ctx.available_rect();
        let inspector_width = if self.show_inspector { 254.0 } else { 0.0 };
        let folded = self.browser.folded();
        let width = if folded {
            crate::browser::FOLDED_WIDTH
        } else {
            edge.size(
                ctx,
                &mut self.settings.current.dock_sizes.browser,
                (area.width() - inspector_width - 360.0).max(area.width().min(dock::LEAST_BROWSER)),
            )
        };
        let browser_panel = match side {
            dock::BrowserSide::Left => egui::SidePanel::left("sample-browser"),
            dock::BrowserSide::Right => egui::SidePanel::right("sample-browser"),
        };
        let commands = browser_panel
            .exact_width(width)
            .resizable(false)
            .frame(panel(
                worn_surface(PANEL, self.settings.preview().classic),
                4,
                7,
            ))
            .show(ctx, |ui| {
                let mut content = ui.new_child(egui::UiBuilder::new());
                let commands = self.browser.show_with_controls(
                    &mut content,
                    crate::browser::BrowserTarget {
                        session: &workspace.session,
                        selected_track: workspace.selected_track(),
                        plugins: &plugins,
                        plugin_visibility: &self.settings.current.plugin_visibility,
                        master_selected: workspace.arrangement.master_selected,
                        blocked,
                    },
                    self.playback.beat,
                    crate::browser::Controls {
                        inspector: Some(crate::browser::TrackInspectorControls {
                            arrangement: &mut workspace.arrangement,
                            articulation: &mut self.articulation,
                            actions,
                            freeze,
                            language: self.settings.preview().ui_language(),
                            can_edit,
                            cue_output: mixer::CueOutput::read(&self.playback),
                            input_layout: self
                                .recording
                                .input_layout(self.playback.asio_input(), &self.settings.current),
                        }),
                        monitor: Some(&mut self.midi_monitor),
                        history,
                    },
                );
                crate::connections::assistant_manual::outline(
                    ui,
                    &content.response(),
                    "ui:browser",
                );
                if !folded {
                    edge.show(
                        ui,
                        area,
                        width,
                        self.settings
                            .preview()
                            .ui_language()
                            .text("Reset browser width"),
                    );
                }
                commands
            })
            .inner;
        if !commands.is_empty() {
            actions.push(Action::PanelCommands(stamp, commands));
        }
        if let Some(id) = self.browser.take_plugin_review()
            && let Some(format) = id.binary_format()
            && let Some(path) = self.settings.unreviewed_file(id)
        {
            self.device_editor.select_discovered_plugin(
                &workspace.session,
                format,
                path.to_owned(),
            );
            self.settings.open_plugins();
        }
        if let Some(insert) = self.browser.modular.insert.take() {
            actions.push(Action::AddBrowserModulator(insert));
        }
        if let Some(choice) = self.browser.history.choice.take() {
            actions.push(Action::BrowserHistory(choice));
        }
        if let Some(path) = self.browser.take_midi_open() {
            actions.push(Action::ImportMidi(
                workspace.session.stamp(),
                ndms_session::MidiImportTarget::Arrangement {
                    track: None,
                    beat: 0.0,
                },
                crate::midi_drop::MidiDrop::Library(path),
            ));
        }
    }

    fn read_clip_presses(&mut self, ctx: &Context) {
        let shown = self.docked_clip();
        let workspace = self
            .workspace
            .as_mut()
            .expect("clip editor requires a project");
        let track = if self.view == View::Session {
            self.studio
                .selected_clip_slot(&workspace.session)
                .map(|(track, _)| track)
        } else {
            shown
                .filter(|selection| selection.clip.is_some())
                .map(|selection| selection.track)
        };
        let pitches =
            track.and_then(|track| self.playback.pressed_pitches(&workspace.session, track));
        // The keys of the player light up regardless of routing and without an audio graph.
        workspace.editor.pressed_pitches = self.playback.input_pitches() | pitches.unwrap_or(0);
        if pitches.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(25));
        }
    }

    /// Whether the Clip and Pattern tabs have a clip to open: the selected one, or the take
    /// that is being recorded.
    fn clip_tab_available(&self) -> bool {
        let Some(workspace) = &self.workspace else {
            return false;
        };
        let selection = workspace.arrangement.selection;
        let clip = if self.view == View::Session {
            self.studio.selected_clip_slot(&workspace.session).is_some()
        } else {
            selection.is_some_and(|selection| selection.clip.is_some())
        };
        clip || self.live_midi_target(workspace).is_some()
    }

    fn live_midi_target<'a>(&'a self, workspace: &Workspace) -> Option<&'a MidiTake> {
        MidiTake::editor_target(
            &self.live_midi_takes,
            (self.view == View::Session)
                .then(|| self.studio.session_selection(&workspace.session))
                .flatten(),
            (self.view == View::Arrangement)
                .then_some(workspace.arrangement.selection)
                .flatten(),
        )
    }

    /// The arrangement clip in the docked editor.
    pub(crate) fn docked_clip(&self) -> Option<crate::arrangement::Selection> {
        let workspace = self.workspace.as_ref()?;
        workspace.editor.docked_selection(
            &workspace.session,
            &workspace.song,
            &workspace.arrangement,
            self.settings.current.clip_panel.track_mode,
        )
    }

    fn close_detail_dock(&mut self, ctx: &Context) {
        if self.detail_docked() {
            self.detail_reopens_clip = !self.devices_detail_visible;
        }
        if !self.devices_detail_visible
            && let Some(workspace) = &mut self.workspace
        {
            self.editor_visible = false;
            workspace.editor.cancel_gestures();
        }
        self.studio.close_clip_detail();
        self.devices_detail_visible = false;
        self.clip_maximized = false;
        self.focus_clip_toggle = false;
        ctx.request_repaint();
    }

    fn detail(&self, workspace: &Workspace) -> Detail {
        use detail::Tab;
        let session_view = self.view == View::Session;
        let session_slot = session_view
            .then(|| self.studio.selected_clip_slot(&workspace.session))
            .flatten();
        let shown = (!session_view).then(|| self.docked_clip()).flatten();
        let clip = shown.and_then(|selection| {
            workspace
                .song
                .track(selection.track)?
                .clips
                .get(selection.clip?)
        });
        let held = clip.is_some()
            && workspace
                .arrangement
                .selection
                .is_none_or(|selection| selection.clip.is_none());
        let live_midi = self.live_midi_target(workspace).is_some();
        let midi = live_midi
            || clip.is_some_and(|clip| matches!(clip.content, ClipContent::Midi(_)))
            || session_slot.is_some_and(|(track, scene)| {
                crate::studio::slot_audio(&workspace.session, track, scene).is_none()
            });
        // Audio, an empty editor and the first clip of another track open on the Clip tab.
        let pattern = !live_midi
            && midi
            && workspace.editor.pattern_is_active()
            && (!held
                || workspace
                    .editor
                    .shows(&workspace.session, &workspace.song, shown));
        Detail {
            tab: if self.devices_detail_visible {
                Tab::Devices
            } else if pattern {
                Tab::Pattern
            } else {
                Tab::Clip
            },
            midi,
            live_midi,
            held,
            shown,
            session_slot,
        }
    }

    /// The least height of the docked panel.
    fn detail_least_height(&self) -> f32 {
        self.workspace.as_ref().map_or(0., |workspace| {
            let detail = self.detail(workspace);
            detail.tab.least_height(detail.midi)
        })
    }

    fn detail_dock(&mut self, ctx: &Context, actions: &mut Vec<Action>, mixer_docked: bool) {
        use detail::Tab;
        if !self.devices_detail_visible {
            self.read_clip_presses(ctx);
        }
        let language = self.settings.preview().ui_language();
        let text_tabs = self.settings.preview().detail_tab_text;
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let can_toggle = self.can_toggle_clip_maximized(ctx);
        let show_toggle = self.can_maximize_clip();
        let maximized = self.clip_maximized;
        let blocked = self.panels_blocked();
        let window_blocked = self.device_window_blocked();
        let toggle_shortcut = self.settings.current.label(ctx, Shortcut::MaximizeClip);
        let workspace = self
            .workspace
            .as_ref()
            .expect("a dock requires a workspace");
        let session_view = self.view == View::Session;
        let Detail {
            tab,
            midi,
            live_midi,
            held,
            shown,
            session_slot,
        } = self.detail(workspace);
        let clip_available = self.clip_tab_available() && !workspace.editor.is_floating();
        let devices_track = workspace
            .arrangement
            .clip_sample_devices_track(ctx)
            .or_else(|| workspace.selected_track());
        let cycle = ctx
            .data_mut(|data| data.remove_temp::<bool>(egui::Id::new("cycle-detail-tab")))
            .unwrap_or(false)
            && !blocked
            && clip_available
            && !live_midi;
        let drum = midi
            && devices_track
                .and_then(|track| workspace.session.track_index(track))
                .is_some_and(|row| {
                    workspace.session.document().manifest()["tracks"][row]["instrument"]["kind"]
                        == 4
                });
        let devices_owner = if workspace.arrangement.master_selected {
            Some(ndms_session::TrackId::MASTER)
        } else {
            devices_track
        };
        let devices_xl = tab == Tab::Devices
            && self
                .device_editor
                .has_docked_xl(&workspace.session, devices_owner);
        let area = ctx.available_rect();
        let edge = dock::Edge::Clip(tab, midi);
        let mixer_space = if mixer_docked {
            dock::mixer_grip(ctx) as f32 + dock::mixer_heights(ctx).minimum
        } else {
            0.0
        };
        let available = area.height() - mixer_space;
        let main = if mixer_docked {
            dock::DETAIL_MAIN_HEIGHT
        } else {
            dock::MAIN_HEIGHT
        };
        let cap = (available - main)
            .max((available - dock::LEAST_MAIN_HEIGHT).min(dock::SHORT_DETAIL))
            .max(available.min(tab.least_height(midi)))
            .max(0.0);
        let height = if maximized {
            area.height().max(0.0)
        } else if devices_xl {
            dock::Edge::DevicesXl.size(ctx, &mut self.settings.current.dock_sizes.devices_xl, cap)
        } else if tab == Tab::Devices {
            tab.default_height().min(cap)
        } else {
            edge.size(ctx, &mut self.settings.current.dock_sizes.clip, cap)
        };
        let mut contents = Rect::NOTHING;
        egui::TopBottomPanel::bottom(CLIP_DOCK_ID)
            .resizable(false)
            .exact_height(height)
            .frame(panel(
                worn_surface(BASE, self.settings.preview().classic),
                13,
                5,
            ))
            .show(ctx, |panel| {
                contents = panel.max_rect();
                let ui = &mut panel.new_child(egui::UiBuilder::new());
                let mut next = tab;
                let mut close = false;
                ui.horizontal(|ui| {
                    let width = ui.available_width();
                    let compact = width < 410.0;
                    if !compact {
                        let title = if tab == Tab::Devices {
                            "Detail panel"
                        } else {
                            "Clip editor"
                        };
                        ui.label(strong(tr(title), 16.0));
                    }
                    next = ui
                        .push_id("detail-tabs", |ui| {
                            tab.show(
                                ui,
                                &translation,
                                text_tabs && width >= 250.0,
                                midi && !live_midi,
                                clip_available,
                            )
                        })
                        .inner;
                    if tab == Tab::Devices
                        && width >= 690.
                        && let Some(track) = devices_track
                    {
                        use crate::freeze::Edit;
                        let session = &self.workspace.as_ref().unwrap().session;
                        let availability = self.freeze_availability();
                        for (edit, anchor) in [
                            (Edit::Freeze, "ui:detail.freeze"),
                            (Edit::LiveFreeze, "ui:detail.live-freeze"),
                        ] {
                            if !Edit::entries(session, track).contains(&edit) {
                                continue;
                            }
                            let reason = availability.blocked_for(edit, session, track);
                            let button = ui
                                .add_enabled_ui(!blocked, |ui| {
                                    edit.control(ui, 1, language, reason)
                                })
                                .inner;
                            crate::connections::assistant_manual::outline(ui, &button, anchor);
                            if button.clicked() {
                                actions.push(Action::TrackFreeze(
                                    session.stamp(),
                                    edit,
                                    vec![track],
                                ));
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close_label = tr("Close dock");
                        let button = ui
                            .add(
                                Button::new(if compact { "×" } else { close_label })
                                    .min_size(vec2(28.0, 24.0)),
                            )
                            .on_hover_text(close_label);
                        button.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                button.enabled(),
                                close_label,
                            )
                        });
                        close = button.clicked();
                        let label = tr("Open detail in its own window");
                        let pop = ui
                            .add_enabled(!window_blocked, Button::new("⧉").small())
                            .on_hover_text(label);
                        pop.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                pop.enabled(),
                                label,
                            )
                        });
                        if pop.clicked() {
                            actions.push(Action::WindowCommand(Shortcut::PopOutDetail));
                        }
                        if show_toggle {
                            let label = tr(if maximized {
                                "Restore split view"
                            } else {
                                "Clip editor fills the window"
                            });
                            let toggle = ui
                                .add_enabled(
                                    can_toggle,
                                    Button::new(if maximized { "↙" } else { "↗" }).small(),
                                )
                                .on_hover_text(format!("{label}  ·  {toggle_shortcut}"));
                            toggle.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    toggle.enabled(),
                                    label,
                                )
                            });
                            if std::mem::take(&mut self.focus_clip_toggle) && can_toggle {
                                toggle.request_focus();
                            }
                            if toggle.clicked() {
                                actions.push(Action::ToggleClipMaximized);
                            }
                        }
                    });
                });
                if close {
                    self.close_detail_dock(ctx);
                    return;
                }
                if cycle {
                    ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                    next = match tab {
                        Tab::Devices if drum => Tab::Pattern,
                        Tab::Devices | Tab::Pattern => Tab::Clip,
                        Tab::Clip => Tab::Devices,
                    };
                }
                if next != tab {
                    if next == Tab::Devices {
                        self.show_devices_detail();
                    } else {
                        self.devices_detail_visible = false;
                        self.editor_visible = true;
                        self.workspace
                            .as_mut()
                            .unwrap()
                            .editor
                            .select_detail_tab(next == Tab::Pattern);
                    }
                    ctx.request_repaint();
                }
                if next != tab && !maximized {
                    // The next frame allocates the row for the newly selected tab.
                    return;
                }
                let workspace = self
                    .workspace
                    .as_mut()
                    .expect("a dock requires a workspace");
                if next == Tab::Devices {
                    let mut commands = Vec::new();
                    ui.add_enabled_ui(!blocked, |ui| {
                        self.device_editor.show_dock(
                            ui,
                            &workspace.session,
                            devices_owner,
                            language,
                            &mut commands,
                        );
                    });
                    if !commands.is_empty() {
                        actions.push(Action::PanelCommands(workspace.session.stamp(), commands));
                    }
                    if devices_xl && !maximized {
                        dock::Edge::DevicesXl.show(
                            panel,
                            area,
                            height,
                            tr("Reset XL editor height"),
                        );
                    }
                    return;
                }
                if session_view && !live_midi {
                    let slot_options = session_slot.map(|slot| {
                        let id = ui.id().with((
                            "slot-options",
                            workspace.session.stamp().generation,
                            slot,
                        ));
                        let mut open = ui
                            .data(|data| data.get_temp::<bool>(id))
                            .unwrap_or_default();
                        if next == Tab::Clip
                            && ui.toggle_value(&mut open, tr("Slot settings")).changed()
                        {
                            workspace.editor.cancel_gestures();
                            ui.data_mut(|data| data.insert_temp(id, open));
                        }
                        open && next == Tab::Clip
                    });
                    if slot_options != Some(false) {
                        workspace.editor.grid_scale = None;
                        let commands =
                            self.studio
                                .show_clip_detail(ui, &workspace.session, blocked, language);
                        if !commands.is_empty() {
                            actions
                                .push(Action::PanelCommands(workspace.session.stamp(), commands));
                        }
                        if !maximized {
                            edge.show(panel, area, height, tr("Reset clip editor height"));
                        }
                        return;
                    }
                }
                if tab == Tab::Clip && !live_midi && next == tab {
                    workspace.editor.select_detail_tab(false);
                }
                workspace.editor.dock_tabs = true;
                workspace.editor.set_envelope_shortcuts(
                    (!blocked
                        && self.palette.is_none()
                        && !self.settings.is_open()
                        && !self.ime_active
                        && !self.ime_input)
                        .then_some(&self.settings.current),
                );
                workspace.editor.show_time = self.settings.current.transport_show_time;
                workspace.editor.playhead = self.playback.beat;
                workspace.editor.set_pattern_playing(self.playback.playing);
                workspace.editor.grid_settings = self.settings.current.clip_grid;
                workspace
                    .editor
                    .controller_lanes
                    .clone_from(&self.settings.current.controller_lanes);
                workspace.editor.clip_panel_side =
                    self.settings.preview().dock_placement.clip_panel;
                workspace.editor.clip_panel = self.settings.current.clip_panel;
                workspace
                    .editor
                    .set_tool_options(self.settings.current.clip_tools);
                if !held {
                    workspace.editor.set_arrangement_references(
                        workspace
                            .arrangement
                            .additional_midi_selections(&workspace.session, &workspace.song),
                    );
                }
                let session_recording = (self.view == View::Session)
                    .then(|| {
                        MidiTake::editor_target(
                            &self.live_midi_takes,
                            self.studio.session_selection(&workspace.session),
                            None,
                        )
                    })
                    .flatten();
                let commands = if session_view
                    && let Some((track, scene)) = session_slot
                    && let Some((clip, row)) =
                        self.studio
                            .clip_detail_data(&workspace.session, track, scene)
                {
                    ui.add_enabled_ui(!blocked, |ui| {
                        workspace.editor.show_session_slot_with_recording(
                            ui,
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            (track, scene, clip, row),
                            (
                                self.playback.pattern_slot_position(
                                    &workspace.session,
                                    track,
                                    scene,
                                ),
                                session_recording,
                            ),
                        )
                    })
                    .inner
                } else {
                    workspace.editor.show(
                        ui,
                        &workspace.session,
                        &workspace.song,
                        &workspace.assets,
                        shown,
                        crate::editor::EditorTransport {
                            beat: self.playback.beat,
                            recording: MidiTake::editor_target(
                                &self.live_midi_takes,
                                (self.view == View::Session)
                                    .then(|| self.studio.session_selection(&workspace.session))
                                    .flatten(),
                                (self.view == View::Arrangement)
                                    .then_some(workspace.arrangement.selection)
                                    .flatten(),
                            ),
                            arrangement: Some(&mut workspace.arrangement),
                        },
                    )
                };
                self.settings.current.clip_grid = workspace.editor.grid_settings;
                self.settings.current.clip_panel = workspace.editor.clip_panel;
                self.settings.current.clip_tools = workspace.editor.tool_options();
                self.settings.current.piano_roll_label_all_notes = workspace.editor.label_all_notes;
                self.settings
                    .current
                    .controller_lanes
                    .clone_from(&workspace.editor.controller_lanes);
                if let Some(beat) = workspace.editor.take_seek() {
                    actions.push(Action::Seek(beat));
                }
                if !commands.is_empty() {
                    actions.push(Action::PanelCommands(workspace.session.stamp(), commands));
                }
                if maximized && workspace.editor.is_floating() {
                    self.clip_maximized = false;
                    ctx.request_repaint();
                }
                if !maximized {
                    edge.show(panel, area, height, tr("Reset clip editor height"));
                }
            });
        let outline =
            |anchor| crate::connections::assistant_manual::outline_panel(ctx, contents, anchor);
        outline("ui:detail");
        if clip_available && tab != Tab::Devices {
            outline(if tab == Tab::Pattern {
                "ui:pattern-editor"
            } else if midi {
                "ui:clip-editor"
            } else {
                "ui:audio-editor"
            });
        }
    }

    fn floating_clip_editor(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if self.exit_approved
            || !self
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.editor.is_floating())
        {
            return;
        }
        self.read_clip_presses(ctx);
        crate::window_chrome::MAIN_CHROME.secondary(
            ctx,
            ViewportId::from_hash_of(CLIP_WINDOW_ID),
            ViewportBuilder::default()
                .with_title("NDMS Clip Editor")
                .with_inner_size(detail::WINDOW)
                .with_min_inner_size(detail::LEAST_WINDOW),
            self.settings.preview().ui_language(),
            |ctx, class| self.floating_clip_editor_contents(ctx, class, actions),
        );
    }

    fn floating_clip_editor_contents(
        &mut self,
        ctx: &Context,
        class: ViewportClass,
        actions: &mut Vec<Action>,
    ) {
        let floating = class == ViewportClass::Immediate
            && !ctx.input(|input| input.viewport().close_requested());
        let ime = floating && detached_keys::ime_for_frame(ctx);
        if floating && !ime {
            self.end_guide_on_escape(ctx);
        }
        let toggle_palette = floating && self.detached_palette_shortcut(ctx, ime);
        let preview = self.settings.preview();
        let clip_panel_side = preview.dock_placement.clip_panel;
        let mut show_devices = preview.detached_clip_show_devices;
        let language = preview.ui_language();
        let translation = preview.translation();
        let can_toggle_devices = !self.settings.is_open();
        let device_blocked = self.panels_blocked() || self.pending_project_save.is_some();
        let shortcuts = self
            .detached_keys_available()
            .then_some(&self.settings.current);
        let editing = !self.recording.capturing() || self.take_allows_edits();
        let window_shortcuts = shortcuts.filter(|_| floating && !ime && !toggle_palette);
        let mut window_actions = Vec::new();
        if let Some(prefs) = window_shortcuts
            && crate::focused_text(ctx).is_none()
            && !egui::Popup::is_any_open(ctx)
            && crate::palette::device_chain_has_focus(ctx, None)
        {
            self.device_editor.capture_group_shortcut(ctx, prefs);
        }
        detached_keys::transport(ctx, window_shortcuts, true, &mut window_actions);
        let workspace = self
            .workspace
            .as_mut()
            .expect("clip editor requires a project");
        workspace
            .editor
            .set_envelope_shortcuts(shortcuts.filter(|_| editing && !ime && !toggle_palette));
        workspace.editor.show_time = self.settings.current.transport_show_time;
        workspace.editor.set_pattern_playing(self.playback.playing);
        workspace.editor.grid_settings = self.settings.current.clip_grid;
        workspace
            .editor
            .controller_lanes
            .clone_from(&self.settings.current.controller_lanes);
        workspace.editor.clip_panel_side = clip_panel_side;
        workspace.editor.clip_panel = self.settings.current.clip_panel;
        workspace
            .editor
            .set_tool_options(self.settings.current.clip_tools);
        workspace.editor.label_all_notes = self.settings.current.piano_roll_label_all_notes;
        workspace
            .editor
            .set_velocity_wheel_reversed(self.settings.current.piano_roll_velocity_wheel_reversed);
        workspace.editor.set_arrangement_references(
            workspace
                .arrangement
                .additional_midi_selections(&workspace.session, &workspace.song),
        );
        let selected_track = workspace.selected_track();
        let master = workspace.arrangement.master_selected;
        let chain_height = if self
            .device_editor
            .has_docked_xl(&workspace.session, selected_track)
        {
            let docked = self.settings.current.dock_sizes.devices_xl;
            docked.unwrap_or(crate::devices_editor::DeviceEditor::XL_DOCK_HEIGHT)
                - detail::DEVICES_HEADER
        } else {
            detail::CHAIN_HEIGHT
        };
        let mut chain = None;
        let recording = MidiTake::editor_target(
            &self.live_midi_takes,
            (self.view == View::Session)
                .then(|| self.studio.session_selection(&workspace.session))
                .flatten(),
            (self.view == View::Arrangement)
                .then_some(workspace.arrangement.selection)
                .flatten(),
        );
        let selection = if self.view == View::Session && recording.is_none() {
            let slot =
                self.studio
                    .selected_clip_slot(&workspace.session)
                    .and_then(|(track, scene)| {
                        let (clip, row) =
                            self.studio
                                .clip_detail_data(&workspace.session, track, scene)?;
                        Some((
                            (track, scene, clip, row),
                            self.playback
                                .pattern_slot_position(&workspace.session, track, scene),
                        ))
                    });
            crate::editor::DetachedClip::Session(slot)
        } else {
            crate::editor::DetachedClip::Arrangement(workspace.arrangement.selection)
        };
        let (commands, displayed_track) = workspace.editor.detached(
            ctx,
            class,
            &workspace.session,
            &workspace.song,
            &workspace.assets,
            selection,
            crate::editor::EditorTransport {
                beat: self.playback.beat,
                recording,
                arrangement: Some(&mut workspace.arrangement),
            },
            crate::editor::DetachedDevices {
                shown: &mut show_devices,
                label: translation.text("Devices"),
                can_toggle: can_toggle_devices,
                height: chain_height,
            },
            |ui, clip_track, commands| {
                let track = clip_track.or(selected_track);
                chain = Some((ui.clip_rect(), track));
                ui.add_enabled_ui(!device_blocked, |ui| {
                    if master {
                        self.device_editor.show_master_chain(
                            ui,
                            &workspace.session,
                            language,
                            commands,
                        );
                        return;
                    }
                    self.device_editor.show_clip_chain(
                        ui,
                        &workspace.session,
                        track,
                        language,
                        commands,
                    );
                });
            },
        );
        let docked = !workspace.editor.is_floating();
        let active = !docked && floating;
        if active {
            detached_keys::grid(ctx, window_shortcuts, &mut window_actions);
            detached_keys::edits(ctx, window_shortcuts, &mut window_actions);
        }
        if can_toggle_devices {
            self.settings.current.detached_clip_show_devices = show_devices;
        }
        self.settings.current.clip_grid = workspace.editor.grid_settings;
        self.settings.current.clip_panel = workspace.editor.clip_panel;
        self.settings.current.clip_tools = workspace.editor.tool_options();
        self.settings.current.piano_roll_label_all_notes = workspace.editor.label_all_notes;
        self.settings
            .current
            .controller_lanes
            .clone_from(&workspace.editor.controller_lanes);
        if let Some(beat) = workspace.editor.take_seek() {
            actions.push(Action::Seek(beat));
        }
        if !commands.is_empty() {
            actions.push(Action::PanelCommands(workspace.session.stamp(), commands));
        }
        if active {
            actions.extend(window_actions);
            if toggle_palette {
                let focused_chain = chain.filter(|(bounds, _)| {
                    crate::palette::device_chain_has_focus(ctx, Some(*bounds))
                });
                let track = focused_chain.map_or(displayed_track, |(_, track)| track);
                let origin = if focused_chain.is_some() {
                    DetachedOrigin::Chain
                } else {
                    DetachedOrigin::Clip
                };
                self.toggle_palette_detached(ctx, track, origin);
            }
            self.show_palette_with_ime(ctx, actions, ime);
            self.show_palette_undo(ctx, actions);
        }
        if docked {
            self.dock_detail();
        }
    }

    /// The panel comes back from its window on the Devices tab
    /// (MainWindow.DetailWindow.cs 91-103).
    fn dock_detail(&mut self) {
        let selected = self.workspace.as_ref().is_some_and(|workspace| {
            workspace.arrangement.master_selected || workspace.selected_track().is_some()
        });
        self.editor_visible = false;
        self.devices_detail_visible = false;
        if selected {
            self.show_devices_detail();
        }
    }

    fn mixer_dock(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let detail_docked = self.detail_docked();
        let workspace = self
            .workspace
            .as_mut()
            .expect("a dock requires a workspace");
        let area = ctx.available_rect();
        let grip = dock::mixer_grip(ctx);
        let available = area.height() - grip as f32;
        let heights = dock::mixer_heights(ctx);
        let mut fitted = heights;
        let main_height = if detail_docked {
            dock::DETAIL_MAIN_HEIGHT
        } else {
            let spacing = &ctx.style().spacing;
            let row = spacing.interact_size.y + spacing.item_spacing.y;
            let browser = self.browser_visible
                && self.settings.preview().dock_placement.detail == dock::DetailPlacement::Bottom;
            let scenes = self.view == View::Session
                && self.settings.current.session_grid == SessionGridOrientation::Down;
            let mut main = dock::MAIN_HEIGHT;
            if browser {
                main = main.max(10. * row);
            }
            if self.show_inspector {
                main = main.max(dock::MAIN_HEIGHT + 10. * row);
            }
            if scenes {
                let rows =
                    crate::studio::scene_count(&workspace.session).min(INITIAL_SCENE_ROWS) as f32;
                main = main.max(dock::MAIN_HEIGHT + (2. + rows) * row);
            }
            let space = available - main;
            if browser || scenes {
                let short = if browser {
                    dock::MIXER_HEADER + spacing.item_spacing.y + 2. * row
                } else {
                    dock::MIXER_HEADER + 4. * row - spacing.item_spacing.y
                };
                fitted.minimum = heights.minimum.min(space.max(short));
            }
            fitted.natural = heights.natural.min(space).max(fitted.minimum);
            dock::MAIN_HEIGHT
        };
        let edge = dock::Edge::Mixer(fitted);
        let mut cap = available - main_height;
        if !detail_docked {
            cap = cap.max(fitted.minimum.min(available - dock::LEAST_MAIN_HEIGHT));
        }
        let height = edge.size(ctx, &mut self.settings.current.dock_sizes.mixer, cap);
        egui::TopBottomPanel::bottom("mixer-dock")
            .resizable(false)
            .exact_height(height + grip as f32)
            .frame(
                panel(worn_surface(BASE, self.settings.preview().classic), 13, 5).inner_margin(
                    egui::Margin {
                        top: 1 + grip,
                        ..egui::Margin::symmetric(13, 5)
                    },
                ),
            )
            .show(ctx, |panel| {
                let ui = &mut panel.new_child(egui::UiBuilder::new());
                let rect = ui.max_rect();
                ui.painter()
                    .hline(rect.x_range(), rect.top(), Stroke::new(1.0, color(LINE)));
                mixer_toolbar(
                    ui,
                    dock::MIXER_HEADER,
                    |ui| {
                        let close = tr("Hide mixer");
                        let hide = ui
                            .add(Button::new("×").min_size(vec2(26., 22.)))
                            .on_hover_text(close);
                        hide.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                hide.enabled(),
                                close,
                            )
                        });
                        if hide.clicked() {
                            self.show_mixer = false;
                            mixer::cancel_map_gesture(ctx);
                            ctx.request_repaint();
                        }
                        if ui
                            .small_button(tr("Pop out"))
                            .on_hover_text(tr("Open mixer in a separate window"))
                            .clicked()
                        {
                            mixer::cancel_map_gesture(ctx);
                            self.detached = true;
                        }
                    },
                    |ui| {
                        if ui.available_width() >= 215. {
                            ui.label(strong(tr("Mixer"), 16.0));
                        }
                        mixer::view_selector(ui);
                        self.playback.show_master_hosted(
                            ui,
                            &self.device_editor,
                            &workspace.session,
                            actions,
                        );
                    },
                );
                if !self.show_mixer || self.detached {
                    return;
                }
                let selected = mixer_selection(workspace);
                let result = mixer::show_with_stereo(
                    ui,
                    &workspace.song,
                    &workspace.session,
                    selected,
                    self.playback.mixer_meters(&workspace.session),
                    self.playback.playing,
                    self.playback.mixer_stereo(&workspace.session),
                    Some(mixer::Readback {
                        folded_groups: &workspace.arrangement.folded_groups,
                        beat: self.playback.beat,
                        master: self.playback.mixer_master_controls(&workspace.session),
                        cue: self.playback.cue_monitor(&workspace.session),
                        main: self.playback.main_output(),
                    }),
                    mixer::CueOutput::read(&self.playback),
                );
                take_mixer(result, workspace, actions);
                if heights != dock::mixer_heights(ctx)
                    && ctx.current_pass_index() == 0
                    && ctx.input(|input| input.events.is_empty())
                {
                    ctx.request_discard("fit the mixer to the measured controls");
                }
                crate::connections::assistant_manual::outline_rect(
                    panel,
                    panel.max_rect(),
                    "ui:mixer",
                );
                edge.show(panel, area, height, tr("Reset mixer height"));
            });
    }

    fn mixer_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) -> bool {
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let dock = std::cell::Cell::new(false);
        let id = ViewportId::from_hash_of(MIXER_WINDOW_ID);
        let heights = mixer::heights(ctx, id);
        let chrome = dock::WINDOW_HEADER + 20. + ctx.style().spacing.item_spacing.y;
        let mut window_actions = Vec::new();
        let (close_requested, minimized) = crate::window_chrome::MAIN_CHROME.secondary(
            ctx,
            id,
            ViewportBuilder::default()
                .with_title(tr("Mixer · NDMS"))
                .with_inner_size([
                    mixer::window_width(ctx, id),
                    (heights.natural + chrome).max(460.),
                ])
                .with_min_inner_size([mixer::MIN_WINDOW_WIDTH, heights.minimum + chrome]),
            self.settings.preview().ui_language(),
            |ctx, class| {
                let floating = class == ViewportClass::Immediate
                    && !ctx.input(|input| input.viewport().close_requested());
                let ime = floating && detached_keys::ime_for_frame(ctx);
                if floating && !ime {
                    self.end_guide_on_escape(ctx);
                }
                let toggle_palette = floating && self.detached_palette_shortcut(ctx, ime);
                let shortcuts =
                    (floating && !ime && !toggle_palette && self.detached_keys_available())
                        .then_some(&self.settings.current);
                let workspace = self
                    .workspace
                    .as_mut()
                    .expect("a mixer requires a workspace");
                let selected = mixer_selection(workspace);
                let track = workspace.selected_track_or_master();
                let mut content = |ui: &mut Ui| {
                    mixer_toolbar(
                        ui,
                        dock::WINDOW_HEADER,
                        |ui| {
                            dock.set(ui.add(quiet_button(tr("Dock mixer"))).clicked());
                        },
                        |ui| {
                            if ui.available_width() >= 330. {
                                ui.add_sized(
                                    [112., ui.spacing().interact_size.y],
                                    egui::Label::new(strong(workspace.title(), 16.0)).truncate(),
                                )
                                .on_hover_text(workspace.title());
                            }
                            mixer::view_selector(ui);
                            self.playback.show_master_hosted(
                                ui,
                                &self.device_editor,
                                &workspace.session,
                                actions,
                            );
                            if ui.available_width() >= 72. {
                                ui.label(
                                    digits(format!("{:.2} beat", self.playback.beat + 1.0), 11.0)
                                        .color(role("TextMuted")),
                                );
                            }
                        },
                    );
                    if dock.get() {
                        return;
                    }
                    take_mixer(
                        mixer::show_with_stereo(
                            ui,
                            &workspace.song,
                            &workspace.session,
                            selected,
                            self.playback.mixer_meters(&workspace.session),
                            self.playback.playing,
                            self.playback.mixer_stereo(&workspace.session),
                            Some(mixer::Readback {
                                folded_groups: &workspace.arrangement.folded_groups,
                                beat: self.playback.beat,
                                master: self.playback.mixer_master_controls(&workspace.session),
                                cue: self.playback.cue_monitor(&workspace.session),
                                main: self.playback.main_output(),
                            }),
                            mixer::CueOutput::read(&self.playback),
                        ),
                        workspace,
                        actions,
                    );
                    crate::connections::assistant_manual::outline_rect(
                        ui,
                        ui.max_rect(),
                        "ui:mixer",
                    );
                };
                if class == ViewportClass::Embedded {
                    // Embedded windows are measured on the parent viewport.
                    let heights = mixer::heights(ctx, ctx.viewport_id());
                    let chrome = dock::WINDOW_HEADER + ctx.style().spacing.item_spacing.y;
                    let mut open = true;
                    egui::Window::new(tr("Mixer"))
                        .id(egui::Id::new("Mixer"))
                        .min_height(heights.minimum + chrome)
                        .default_height(heights.natural + chrome)
                        .open(&mut open)
                        .show(ctx, &mut content);
                    return (!open, false);
                }
                let (close_requested, minimized) = ctx.input(|input| {
                    (
                        input.viewport().close_requested(),
                        input.viewport().minimized == Some(true),
                    )
                });
                let close_requested = close_requested
                    || (shortcuts.is_some()
                        && !minimized
                        && crate::focused_text(ctx).is_none()
                        && !egui::Popup::is_any_open(ctx)
                        && !ctx.is_using_pointer()
                        && ctx.memory(|memory| memory.top_modal_layer().is_none())
                        && ctx.input_mut(|i| {
                            i.focused && i.consume_key(egui::Modifiers::NONE, Key::Escape)
                        }));
                if !close_requested {
                    detached_keys::transport(ctx, shortcuts, false, &mut window_actions);
                    egui::CentralPanel::default()
                        .frame(panel(
                            worn_surface(BASE, self.settings.preview().classic),
                            13,
                            10,
                        ))
                        .show(ctx, &mut content);
                    if !dock.get() {
                        detached_keys::edits(ctx, shortcuts, &mut window_actions);
                    }
                }
                if floating && !close_requested && !dock.get() {
                    if toggle_palette {
                        self.toggle_palette_detached(ctx, track, DetachedOrigin::Mixer);
                    }
                    self.show_palette_with_ime(ctx, actions, ime);
                    self.show_palette_undo(ctx, actions);
                }
                (close_requested, minimized)
            },
        );
        if dock.get() || close_requested {
            mixer::cancel_map_gesture(ctx);
            if dock.get() {
                self.detached = false;
                self.clip_maximized = false;
            } else if !self.exit_approved && !ctx.input(|input| input.viewport().close_requested())
            {
                self.show_mixer = false;
            }
            ctx.request_repaint();
        } else {
            actions.extend(window_actions);
        }
        let visible = self.show_mixer && self.detached && !minimized;
        if visible
            && (self.playback.playing
                || (mixer::map_selected(ctx)
                    && self.workspace.as_ref().is_some_and(|workspace| {
                        self.playback.mixer_stereo(&workspace.session).is_some()
                    })))
        {
            ctx.request_repaint_after_for(std::time::Duration::from_millis(32), id);
        }
        visible
    }

    fn detached_palette_shortcut(&self, ctx: &Context, ime: bool) -> bool {
        !ime && self.detached_palette_available()
            && crate::palette::shortcut(
                ctx,
                self.settings.current.bindings(Shortcut::CommandPalette),
            )
    }

    fn detached_palette_available(&self) -> bool {
        self.after_export.is_none() && self.palette_available()
    }

    fn detached_keys_available(&self) -> bool {
        self.palette.is_none()
            && self.modal.is_none()
            && !self.operation_modal_active()
            && self.pending_project_save.is_none()
            && !self.settings.is_open()
            && self.after_export.is_none()
            && !self.exit_approved
    }

    pub(super) fn device_editing_blocked(&self) -> bool {
        self.recording.capturing() || self.device_window_blocked()
    }

    /// Like `device_editing_blocked`, for panels whose edits a running take follows.
    pub(super) fn panels_blocked(&self) -> bool {
        self.recording.capturing() && !self.take_allows_edits() || self.device_window_blocked()
    }

    pub(super) fn device_window_blocked(&self) -> bool {
        self.modal.is_some()
            || self.operation_modal_active()
            || self.settings.is_open()
            || self.after_export.is_some()
            || self.exit_approved
    }

    fn floating_device_editor(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if self.exit_approved {
            self.device_editor.close_windows();
            return;
        }
        if self.workspace.is_none() {
            return;
        }
        let palette_available = self.detached_palette_available();
        let host = self.palette_host;
        let hosting = self.device_editor.window_track(host).is_some();
        let hosts_palette = hosting && palette_available && self.palette.is_some();
        if hosts_palette {
            self.browser.pack_presets(ctx);
        }
        let blocked = self.panels_blocked();
        let shortcuts = self
            .detached_keys_available()
            .then_some(&self.settings.current);
        let mut commands = Vec::new();
        let mut window_actions = Vec::new();
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let contents = hosts_palette.then(|| self.palette_contents(ctx, &translation));
        let Some(workspace) = &self.workspace else {
            return;
        };
        let mut toggle = None;
        let mut ime = false;
        let mut palette_action = None;
        self.device_editor.show_window(
            ctx,
            &workspace.session,
            language,
            blocked,
            &mut commands,
            |ctx, before_contents| {
                if before_contents {
                    ime = detached_keys::ime_for_frame(ctx);
                    if !ime
                        && palette_available
                        && crate::palette::shortcut(
                            ctx,
                            self.settings.current.bindings(Shortcut::CommandPalette),
                        )
                    {
                        toggle = Some((ctx.viewport_id(), ctx.memory(|memory| memory.focused())));
                    }
                    detached_keys::transport(
                        ctx,
                        shortcuts.filter(|_| !ime && toggle.is_none()),
                        false,
                        &mut window_actions,
                    );
                } else if toggle.is_none() {
                    detached_keys::grid(ctx, shortcuts, &mut window_actions);
                    detached_keys::edits(ctx, shortcuts, &mut window_actions);
                    let hosting = hosting && ctx.viewport_id() == host;
                    if let Some(contents) = contents.as_ref().filter(|_| hosting) {
                        palette_action = contents.show(
                            ctx,
                            workspace,
                            self.palette.as_mut().unwrap(),
                            &mut self.palette_usage,
                            ime,
                        );
                    } else if palette_available && self.palette.is_none() {
                        if hosting {
                            crate::palette::restore_focus(
                                ctx,
                                self.palette_return_focus.take(),
                                true,
                            );
                        }
                        if !blocked {
                            crate::palette::UndoNotice::show(
                                &mut self.palette_undo,
                                ctx,
                                &mut window_actions,
                                workspace.session.stamp(),
                                language,
                            );
                        }
                    }
                }
            },
        );
        if !commands.is_empty() {
            actions.push(Action::PanelCommands(workspace.session.stamp(), commands));
        }
        actions.extend(window_actions);
        if hosting && (!palette_available || self.device_editor.window_track(host).is_none()) {
            self.forget_palette_host();
        } else if let Some((window, focus)) = toggle
            && let Some(track) = self.device_editor.window_track(window)
        {
            self.toggle_device_palette(ctx, window, track, focus);
        } else if let Some(action) = palette_action {
            self.finish_palette_action(ctx, action, actions);
        }
    }

    fn inspect(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let blocked = self.panels_blocked();
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let workspace = self
            .workspace
            .as_ref()
            .expect("the inspector requires a workspace");
        egui::SidePanel::right("inspector")
            .exact_width(254.0)
            .resizable(false)
            .frame(panel(
                worn_surface(PANEL, self.settings.preview().classic),
                14,
                11,
            ))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().vline(
                    rect.left() - 0.5,
                    rect.y_range(),
                    Stroke::new(1.0, color(LINE)),
                );
                ui.label(strong(tr("Inspector"), 16.0));
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.inspector, Inspector::Selection, tr("Selection"));
                    ui.selectable_value(&mut self.inspector, Inspector::Project, tr("Project"));
                    ui.selectable_value(&mut self.inspector, Inspector::Devices, tr("Devices"));
                    let issues = workspace.issue_count();
                    let label = if issues == 0 {
                        tr("Issues").into()
                    } else {
                        format!("{} ({issues})", tr("Issues"))
                    };
                    ui.selectable_value(&mut self.inspector, Inspector::Issues, label);
                });
                ui.separator();
                if self.inspector == Inspector::Devices {
                    if workspace.editor.is_floating() || self.devices_detail_visible {
                        ui.label(secondary(tr("Devices are open in the detail panel.")));
                        return;
                    }
                    let mut commands = Vec::new();
                    ui.add_enabled_ui(!blocked, |ui| {
                        if workspace.arrangement.master_selected {
                            self.device_editor.show_master_chain(
                                ui,
                                &workspace.session,
                                language,
                                &mut commands,
                            );
                        } else {
                            self.device_editor.show_dock(
                                ui,
                                &workspace.session,
                                workspace.selected_track(),
                                language,
                                &mut commands,
                            );
                        }
                    });
                    if !commands.is_empty() {
                        actions.push(Action::PanelCommands(workspace.session.stamp(), commands));
                    }
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt("inspector-scroll")
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match self.inspector {
                            Inspector::Selection => {
                                inspect_selection(
                                    ui,
                                    workspace,
                                    actions,
                                    &self.settings.current,
                                    &translation,
                                );
                                if let Some(track) = workspace.selected_track() {
                                    ui.add_enabled_ui(
                                        !blocked && self.pending_project_save.is_none(),
                                        |ui| {
                                            self.articulation.inspector(
                                                ui,
                                                &workspace.session,
                                                track,
                                                actions,
                                            );
                                        },
                                    );
                                }
                            }
                            Inspector::Project => {
                                ui.label(strong(workspace.title(), 20.0));
                                let document = workspace.session.document();
                                property(
                                    ui,
                                    tr("Project format"),
                                    &format!("v{}", document.original_version()),
                                );
                                property(
                                    ui,
                                    tr("Tracks"),
                                    &workspace.song.tracks.len().to_string(),
                                );
                                property(
                                    ui,
                                    tr("Arrangement clips"),
                                    &workspace
                                        .song
                                        .tracks
                                        .iter()
                                        .map(|track| track.clips.len())
                                        .sum::<usize>()
                                        .to_string(),
                                );
                                if let Some(path) = workspace.path() {
                                    ui.separator();
                                    ui.label(secondary(tr("Bundle")));
                                    ui.label(
                                        RichText::new(path.to_string_lossy())
                                            .size(11.0)
                                            .color(role("TextMuted")),
                                    );
                                    if ui.add(quiet_button(tr("Version history…"))).clicked() {
                                        actions.push(Action::History);
                                    }
                                }
                            }
                            Inspector::Devices => {}
                            Inspector::Issues => inspect_issues(
                                ui,
                                workspace,
                                self.playback.hosted_graph_ready(&workspace.session),
                                language,
                            ),
                        }
                    });
            });
    }

    fn footer(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        egui::TopBottomPanel::bottom("status")
            .exact_height(31.0)
            .frame(panel(
                worn_surface(PANEL, self.settings.preview().classic),
                13,
                0,
            ))
            .show(ctx, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    help::version_button(
                        ui,
                        &translation,
                        self.settings.current.last_seen_version.as_deref(),
                        actions,
                    );
                    if !self.settings.is_open() {
                        self.settings.updates.notice(ui, &translation, actions);
                        self.settings.language_notice(ui, &translation, actions);
                    }
                    if let Some(fps) = self.settings.graphics_fps_label()
                        && ui.available_width() >= 100.0
                    {
                        ui.small(fps);
                    }
                    let audio = self.playback.audio_status();
                    if let Some(message) = self.playback.dropout_notice(&audio, language) {
                        self.report_dropout(message);
                    }
                    if let Some(action) = audio.controls(ui, language, self.recording.busy()) {
                        actions.push(action);
                    }
                    let issue_count = self.workspace.as_ref().map_or(0, Workspace::issue_count);
                    if issue_count > 0
                        && ui.available_width() >= 100.0
                        && ui
                            .small_button(match language {
                                Language::English => format!("{issue_count} issues"),
                                Language::Japanese => format!("確認項目 {issue_count} 件"),
                            })
                            .clicked()
                    {
                        self.inspector = Inspector::Issues;
                        self.show_inspector = true;
                    }
                    let device_width = (ui.available_width() - 75.0).clamp(0.0, 230.0);
                    if device_width >= 40.0 {
                        let end = self.playback.summary();
                        if ui
                            .add_sized(
                                [device_width, 20.0],
                                Button::new(
                                    RichText::new(&end).size(11.0).color(role("TextSecondary")),
                                )
                                .frame(false)
                                .truncate(),
                            )
                            .on_hover_text(tr("View audio output and MIDI ports"))
                            .clicked()
                        {
                            actions.push(Action::DeviceWindow);
                        }
                    }
                    let unsupported = self.workspace.as_ref().is_some_and(|ws| {
                        matches!(ws.assets.validation, Some(Err(_)))
                            && !self.playback.hosted_graph_ready(&ws.session)
                            && !self
                                .playback
                                .hosted_plan(&ws.session)
                                .is_ok_and(|plan| plan.is_active())
                    });
                    let failed = self.notice.as_ref().is_some_and(|n| n.error)
                        || self.playback.status_error().is_some();
                    // MainWindow.axaml:460, NotaTheme.axaml:1248,1252
                    let mut ink = "TextSecondary";
                    let status: String = if let Some(n) = &self.notice
                        && n.error
                    {
                        n.message.clone()
                    } else if let Some(error) = self.playback.status_error() {
                        error.to_owned()
                    } else if unsupported {
                        tr("Playback unavailable for this project").into()
                    } else if self.playback.preparing {
                        tr("Preparing the audio graph…").into()
                    } else if let Some(n) = &self.notice
                        && n.dropout
                    {
                        ink = "DangerBright";
                        n.message.clone()
                    } else if let Some(message) = self.playback.silent_clips() {
                        ink = "Warning";
                        message
                    } else if self.playback.playing
                        && self.workspace.as_ref().is_some_and(|workspace| {
                            self.playback.hosted_graph_ready(&workspace.session)
                        })
                    {
                        tr("Playing with approved plug-ins").into()
                    } else if let Some(n) = &self.notice {
                        n.message.clone()
                    } else if let Some(playing) = self.playback.keyboard_status() {
                        playing
                    } else if let Some(ws) = &self.workspace
                        && !self.show_welcome
                    {
                        match &ws.assets.validation {
                            None => tr("Checking project media…").into(),
                            Some(Err(_)) => tr("Playback unavailable for this project").into(),
                            Some(Ok(_)) if self.playback.preparing => {
                                tr("Updating playback…").into()
                            }
                            Some(Ok(_)) if self.dirty() => tr("Unsaved changes").into(),
                            Some(Ok(_)) if self.playback.playing => tr("Playing").into(),
                            Some(Ok(_)) => tr("Ready").into(),
                        }
                    } else {
                        tr("No project open").into()
                    };
                    let width = ui.available_width();
                    if width > 0.0 {
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            if !failed && self.show_audio_import_progress(ui, width) {
                                return;
                            }
                            let text = egui::Label::new(
                                RichText::new(&status).size(11.0).color(role(ink)),
                            )
                            .truncate();
                            ui.add_sized([width, 20.0], text).on_hover_text(&status);
                        });
                    }
                });
                let rect = ui.max_rect();
                ui.painter().hline(
                    rect.x_range(),
                    rect.top() + 0.5,
                    Stroke::new(1.0, color(LINE)),
                );
            });
    }

    fn welcome(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.recent.poll(ctx);
        let opening = self.recent.poll_opening(ctx);
        if let Some(path) = &opening {
            actions.push(Action::Transition(Transition::Open(path.clone())));
        }
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        egui::CentralPanel::default()
            .frame(panel(
                worn_surface(CANVAS, self.settings.preview().classic),
                0,
                0,
            ))
            .show(ctx, |ui| {
                let frame = ui.available_rect_before_wrap();
                let width = frame.width().min(1000.0);
                let offset = (frame.width() - width) * 0.5;
                let body = frame.shrink2(vec2(offset + 28.0, 0.0));
                let top = frame.top() + (frame.height() * 0.24).clamp(55.0, 190.0);
                let left_width = body.width() * 0.57;
                let left = Rect::from_min_max(
                    pos2(body.left(), top),
                    pos2(body.left() + left_width - 25.0, body.bottom()),
                );
                let left = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                        mark(ui, 49.0);
                        if !self.settings.is_open() {
                            self.settings.updates.notice(ui, &translation, actions);
                        }
                        ui.add_space(17.0);
                        ui.label(strong(tr("Open a project"), 48.0));
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(
                                "Choose a Nota project bundle to view its arrangement and mix.",
                            ))
                            .size(16.0)
                            .color(role("TextMuted")),
                        );
                        ui.add_space(24.0);
                        ui.horizontal(|ui| {
                            let open = ui
                                .add(primary_button(tr("Open project…")))
                                .on_hover_text(self.settings.current.label(ctx, Shortcut::Open));
                            if project_focus(ui, open).clicked() {
                                actions.push(Action::OpenPicker);
                            }
                            if ui
                                .add(quiet_button(tr("New project")))
                                .on_hover_text(self.settings.current.label(ctx, Shortcut::New))
                                .clicked()
                            {
                                actions.push(Action::Transition(Transition::New));
                            }
                            if self.show_welcome {
                                let close = ui.add(quiet_button(tr("Close")));
                                if project_focus(ui, close).clicked() {
                                    actions.push(Action::DismissWelcome);
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.visuals_mut().hyperlink_color = role("TextSecondary");
                            let docs = ui.link(tr("Documentation"));
                            if project_focus(ui, docs).clicked() {
                                documentation::Page::FirstTrack.open(ctx);
                            }
                            let settings = ui.link(tr("Settings"));
                            if project_focus(ui, settings).clicked() {
                                self.settings.open();
                            }
                            help::welcome_notes(ui, &translation, actions);
                        });
                        ui.add_space(6.0);
                        settings::settings_switch(
                            ui,
                            &mut self.settings.current.show_welcome_on_startup,
                            tr("Show on startup"),
                        );
                    })
                    .response
                    .rect;
                let right =
                    Rect::from_min_max(pos2(body.left() + left_width + 13.0, top + 3.0), body.max);
                ui.painter().vline(
                    right.left() - 19.0,
                    right.y_range(),
                    Stroke::new(1.0, role("Rule")),
                );
                let list = ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                    let count = self.recent.available().count();
                    ui.horizontal(|ui| {
                        ui.label(strong(tr("Recent projects"), 19.0));
                        ui.label(secondary(count.to_string()).monospace());
                    });
                    ui.add_space(12.0);
                    if count == 0 {
                        ui.label(secondary(tr("No recent projects")));
                        return;
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("recent-projects")
                        .animated(false)
                        .max_height((right.height() - 54.0).max(64.0))
                        .show(ui, |ui| {
                            self.welcome_recent_projects(ui, tr("Opening…"), opening.as_deref());
                        });
                });
                let content = left.union(list.response.rect);
                if self.show_welcome
                    && self.modal.is_none()
                    && self.palette.is_none()
                    && !self.settings.is_open()
                    && !self.operation_modal_active()
                    && !egui::Popup::is_any_open(ctx)
                    && ui.rect_contains_pointer(frame)
                    && ui.input(|input| {
                        input.pointer.any_pressed()
                            && input
                                .pointer
                                .interact_pos()
                                .is_some_and(|pos| !content.expand(12.0).contains(pos))
                    })
                {
                    actions.push(Action::DismissWelcome);
                }
            });
    }

    /// A press on the bars around the welcome screen closes it and does nothing else (Nota
    /// MainWindow.Welcome.cs 66-80).
    fn welcome_edges(&self, ctx: &Context, actions: &mut Vec<Action>) {
        if !self.show_welcome
            || self.modal.is_some()
            || self.palette.is_some()
            || self.settings.is_open()
            || self.operation_modal_active()
            || egui::Popup::is_any_open(ctx)
        {
            return;
        }
        let (screen, middle) = (ctx.content_rect(), ctx.available_rect());
        let edges = [
            Rect::from_min_max(screen.min, pos2(screen.right(), middle.top())),
            Rect::from_min_max(pos2(screen.left(), middle.bottom()), screen.max),
            Rect::from_x_y_ranges(screen.left()..=middle.left(), middle.y_range()),
            Rect::from_x_y_ranges(middle.right()..=screen.right(), middle.y_range()),
        ];
        for (side, edge) in edges.into_iter().enumerate() {
            if !edge.is_positive() {
                continue;
            }
            let shade = egui::Area::new(egui::Id::new(("welcome-edge", side)))
                .fixed_pos(edge.min)
                .show(ctx, |ui| {
                    ui.allocate_response(edge.size(), Sense::click_and_drag())
                });
            if shade.inner.contains_pointer() && ctx.input(|input| input.pointer.any_pressed()) {
                actions.push(Action::DismissWelcome);
            }
        }
    }

    /// `opening` is the project that this frame opens. The list takes no input from the choice on.
    fn welcome_recent_projects(
        &mut self,
        ui: &mut Ui,
        opening_label: &str,
        opening: Option<&Path>,
    ) {
        let ctx = ui.ctx();
        let opening = opening.or(self.recent.opening()).map(Path::to_path_buf);
        let interactive = opening.is_none()
            && self.modal.is_none()
            && !self.settings.is_open()
            && !egui::Popup::is_any_open(ctx);
        let projects: Vec<_> = self.recent.available().collect();
        let row_id =
            |index: usize| egui::Id::new(("welcome-recent-project", &projects[index].path));
        let previous_selection = projects
            .iter()
            .position(|project| self.recent.is_selected(project));
        let mut chosen = None;
        let focused = ui.memory(|memory| memory.focused());
        let list_has_focus = (0..projects.len()).any(|index| focused == Some(row_id(index)));
        let mut open = None;
        if interactive && (focused.is_none() || list_has_focus) {
            let direction = ui.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                    1
                } else if input.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            });
            if direction != 0 {
                let index = previous_selection.map_or(0, |index| {
                    index
                        .saturating_add_signed(direction)
                        .min(projects.len() - 1)
                });
                chosen = Some(index);
                ui.memory_mut(|memory| {
                    memory.move_focus(egui::FocusDirection::None);
                    memory.request_focus(row_id(index));
                });
            }
            if focused.is_none()
                && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter))
            {
                chosen = chosen.or(previous_selection);
                open = chosen;
            }
        }

        let rows: Vec<_> = projects
            .iter()
            .enumerate()
            .map(|(index, project)| {
                let state = if opening.as_ref() == Some(&project.path) {
                    RichText::new(opening_label)
                        .color(role_color("AccentHover", color(AMBER)))
                        .monospace()
                } else {
                    secondary(project.modified()).monospace()
                };
                egui::AtomLayout::new((strong(&project.title, 14.0), egui::Atom::grow(), state))
                    .id(row_id(index))
                    .sense(Sense::click())
                    .wrap_mode(egui::TextWrapMode::Truncate)
                    .min_size(vec2(ui.available_width(), 28.0))
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 0)))
                    .allocate(ui)
            })
            .collect();
        if interactive {
            for (index, row) in rows.iter().enumerate() {
                let response = &row.response;
                if response.clicked_by(egui::PointerButton::Primary) {
                    if response.double_clicked() && previous_selection == Some(index) {
                        open = Some(index);
                    }
                    response.request_focus();
                } else if response.clicked() {
                    open = Some(index);
                }
                if response.has_focus() {
                    chosen = Some(index);
                }
                if response.gained_focus() {
                    response.scroll_to_me(None);
                }
            }
        }
        let selection = chosen.or(previous_selection);
        for (index, (project, mut row)) in projects.iter().zip(rows).enumerate() {
            let full = project.path.to_string_lossy();
            let date = project.modified();
            let response = row.response.clone().on_hover_text(full.as_ref());
            let selected = selection == Some(index);
            let visuals = ui.style().interact_selectable(&response, selected);
            row.frame = row.frame.fill(visuals.weak_bg_fill).corner_radius(4.0);
            row.paint(ui);
            if selected {
                let left = response.rect.left() + 2.0;
                ui.painter().vline(
                    left,
                    response.rect.shrink(6.0).y_range(),
                    Stroke::new(2.0, role("Accent")),
                );
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    interactive,
                    selected,
                    &project.title,
                )
            });
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_description(if date.is_empty() {
                    full.into_owned()
                } else {
                    format!("{date} · {full}")
                });
            });
            project_focus(ui, response);
        }

        let open = open.map(|index| projects[index].path.clone());
        let chosen = chosen.map(|index| projects[index].path.clone());
        if let Some(path) = open {
            self.recent.begin_opening(path);
            ui.ctx().request_repaint();
        }
        if let Some(path) = chosen {
            self.recent.select(path);
        }
    }

    fn remote_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.midi_monitor
            .show_page_editor(ctx, session, &self.settings.preview().translation());
        let saved = self.settings.current.remote_listener;
        if self.remote_visible {
            egui::Window::new(loc("Remote Control"))
                .open(&mut self.remote_visible)
                .default_size([530.0, 360.0])
                .vscroll(true)
                .show(ctx, |ui| {
                    if let Some(action) = self.remote.show(ui, session, saved) {
                        actions.push(Action::Remote(action));
                    }
                });
        }
    }

    pub(crate) fn settings_window(
        &mut self,
        ctx: &Context,
        can_switch: bool,
        actions: &mut Vec<Action>,
    ) {
        self.browser
            .set_folders_in_settings(self.settings.showing_library());
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        if !self.settings.is_open() {
            return;
        }
        let catalog = session
            .map(|session| {
                self.device_editor
                    .browser_plugin_catalog(session.stamp().generation)
            })
            .unwrap_or_default();
        let plugin_target = session
            .filter(|_| !self.recording.capturing())
            .map(|session| (&mut self.device_editor, session));
        let tools = session
            .filter(|_| self.settings.showing_shortcuts())
            .map_or_else(Vec::new, |session| self.scripts.keyboard_tools(session));
        let was_recording_versions = self.settings.current.record_version_history;
        let remote_listener = self.settings.current.remote_listener;
        let [mcp_kept, _] = self.settings.current.kept_listeners();
        self.settings.downloads_available = self.downloads.installable_plugins().unwrap_or(0);
        let mut open_downloads = false;
        self.settings.show(
            ctx,
            can_switch,
            &catalog,
            &tools,
            plugin_target,
            |page, ui, draft| match page {
                page @ (ConnectionPage::Audio | ConnectionPage::Outputs) => {
                    if let Some(action) = self.devices.audio_panel(
                        ui,
                        &self.playback,
                        session.is_some(),
                        self.recording.busy(),
                        Some(page),
                        draft.ui_language(),
                    ) {
                        actions.push(action);
                    }
                    self.playback
                        .audio_tests(ui, page, self.recording.busy(), draft.ui_language());
                }
                ConnectionPage::Inputs => {
                    #[cfg(all(windows, target_pointer_width = "64"))]
                    if let Some(action) =
                        self.devices
                            .driver_inputs(ui, &self.playback, self.recording.busy())
                    {
                        actions.push(action);
                    }
                    self.recording
                        .show_input_setup(ui, self.playback.asio_input(), draft, actions)
                }
                ConnectionPage::Gamepads => self.playback.show_gamepads(ui, draft.ui_language()),
                ConnectionPage::Remote => {
                    if let Some(action) = self.remote.show(ui, session, remote_listener) {
                        actions.push(Action::Remote(action));
                    }
                }
                ConnectionPage::Mcp => self.mcp.show(
                    ui,
                    session.is_some(),
                    mcp_kept.is_some(),
                    draft.ui_language(),
                    actions,
                ),
                ConnectionPage::Folders => self.browser.show_library_folders(ui),
                ConnectionPage::Controllers => {
                    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                    if let Some(inventory) = draft.midi_devices().cloned() {
                        self.midi_monitor.show_settings(
                            ui,
                            &inventory,
                            self.workspace.as_ref().map(|workspace| &workspace.session),
                            self.recording.capturing(),
                        );
                    }
                }
                ConnectionPage::Assistant => self.assistant.show_model_settings(
                    ui,
                    self.recording.capturing(),
                    draft.ui_language(),
                ),
                ConnectionPage::Downloads => {
                    open_downloads = self.downloads.show_settings_page(
                        ui,
                        self.downloads_visible,
                        draft.ui_language(),
                    );
                }
            },
        );
        if open_downloads {
            self.downloads_visible = true;
            self.settings.close_unchanged(ctx);
        }
        if let Some(settings) = self.settings.take_settings_restart() {
            actions.push(Action::Transition(Transition::RestartSettings(settings)));
        } else if was_recording_versions && !self.settings.current.record_version_history {
            self.offer_history_cleanup();
        }
    }

    pub(crate) fn mcp_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let mut visible = self.mcp.visible;
        if !visible {
            return;
        }
        let language = self.settings.preview().ui_language();
        let [kept, _] = self.settings.current.kept_listeners();
        egui::Window::new(loc("Local MCP"))
            .open(&mut visible)
            .default_width(445.0)
            .vscroll(true)
            .resizable(false)
            .show(ctx, |ui| {
                let can_start = self.workspace.is_some();
                self.mcp
                    .show(ui, can_start, kept.is_some(), language, actions);
                if let Some(server) = self.mcp.server.as_mut() {
                    ui.separator();
                    ui.strong(loc("Optional access for this connection"));
                    self.mcp.host.show(
                        ui,
                        server,
                        &self.recording,
                        &self.playback,
                        &self.settings.current,
                    );
                    if server.has_toolset("instruments") {
                        self.mosaic_import.grant_controls(
                            ui,
                            self.workspace.as_ref().map(|ws| ws.session.stamp()),
                        );
                    }
                    self.analysis.mcp_sharing(ui, server, &mut self.browser);
                    if server.has_toolset("instruments")
                        && let Some(workspace) = &self.workspace
                    {
                        self.mcp.host.sample_sharing(ui, server, &workspace.session);
                    }
                    self.downloads.mcp_sharing(ui, server);
                }
            });
        self.mcp.visible = visible;
    }

    fn quit_dialog(&self, ctx: &Context, now: Instant, saving: bool) -> Option<QuitChoice> {
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        let age = self.dirty_since.map_or(0, |since| {
            now.saturating_duration_since(since).as_secs() / 60
        });
        let (question, detail, discard, saving_label) = match language {
            Language::English => (
                "Do you really want to quit without saving your changes?",
                format!(
                    "unsaved changes · {}",
                    match age {
                        0 => "just now".into(),
                        1..=59 => format!("{age}\u{2009}min"),
                        _ => format!("{}\u{2009}h {}\u{2009}min", age / 60, age % 60),
                    }
                ),
                "Don't save",
                "Saving…",
            ),
            Language::Japanese => (
                "変更を保存せずに終了しますか？",
                format!(
                    "未保存の変更 · {}",
                    match age {
                        0 => "たった今".into(),
                        1..=59 => format!("{age}分"),
                        _ => format!("{}時間{}分", age / 60, age % 60),
                    }
                ),
                "保存しない",
                "保存中…",
            ),
        };
        let title = self
            .path()
            .map_or_else(|| tr("Untitled").to_owned(), files::title);
        let id = egui::Id::new("quit-unsaved-changes");
        let layer = egui::Modal::default_area(id).layer();
        let initial_focus = ctx
            .memory(|memory| memory.top_modal_layer() != Some(layer) || memory.focused().is_none());
        // Return always saves, even when focus is on the discard control.
        let mut enter = false;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                {
                    enter |= !repeat && *modifiers == egui::Modifiers::NONE;
                    false
                } else {
                    true
                }
            })
        });
        let result = egui::Modal::new(id).show(ctx, |ui| {
            ui.set_width(386.0);
            let close = ui
                .horizontal(|ui| {
                    ui.label(strong(tr("Unsaved changes"), 15.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let close = ui.add_enabled(!saving, quiet_button("×"));
                        close.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                !saving,
                                tr("Close"),
                            )
                        });
                        project_focus(ui, close).clicked()
                    })
                    .inner
                })
                .inner;
            ui.label(strong(question, 17.0));
            ui.horizontal(|ui| {
                ui.scope(|ui| {
                    ui.set_max_width(208.0);
                    ui.add(egui::Label::new(strong(title, 13.0)).truncate());
                });
                ui.label(secondary(detail).monospace());
            });
            if self.device_editor.has_plugin_editor() {
                ui.label(secondary(
                    language.text("The open plug-in editor may have unsaved settings."),
                ));
            }
            ui.add_space(9.0);
            ui.separator();
            ui.horizontal(|ui| {
                let discard = ui.add_enabled(!saving, quiet_button(discard));
                let discard = project_focus(ui, discard).clicked();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let save = ui.add_enabled(
                        !saving,
                        primary_button(if saving { saving_label } else { tr("Save") }),
                    );
                    if !saving && initial_focus {
                        save.request_focus();
                    }
                    let save = project_focus(ui, save).clicked();
                    let cancel = ui.add_enabled(!saving, quiet_button(tr("Cancel")));
                    let cancel = project_focus(ui, cancel).clicked();
                    if close || cancel {
                        Some(QuitChoice::Cancel)
                    } else if save {
                        Some(QuitChoice::Save)
                    } else if discard {
                        Some(QuitChoice::Discard)
                    } else {
                        None
                    }
                })
                .inner
            })
            .inner
        });
        if saving || !result.is_top_modal {
            return None;
        }
        let choice = if !result.any_popup_open
            && !self.ime_active
            && !self.ime_input
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            Some(QuitChoice::Cancel)
        } else if enter && !result.any_popup_open && !self.ime_active && !self.ime_input {
            Some(QuitChoice::Save)
        } else {
            result.inner
        };
        if choice.is_some() {
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
        choice
    }

    pub(super) fn dialog(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        self.dialog_at(ctx, actions, Instant::now());
    }

    fn dialog_at(&mut self, ctx: &Context, actions: &mut Vec<Action>, now: Instant) {
        if self.pending_project_save.as_ref().is_some_and(|save| {
            matches!(
                save.transition,
                Some(Transition::Quit | Transition::RestartSettings(_))
            ) && matches!(save.destination, crate::SaveDestination::WorkingCopy)
        }) {
            self.quit_dialog(ctx, now, true);
            return;
        }
        if let Some(save) = &mut self.pending_project_save {
            let translation = self.settings.preview().translation();
            let result = egui::Modal::new("saving-project".into()).show(ctx, |ui| {
                ui.spinner();
                let label = if save.cancelled {
                    "Cancelling project save…"
                } else {
                    "Waiting for plug-in settings before saving…"
                };
                ui.label(translation.text(label));
                ui.add_enabled(!save.cancelled, quiet_button(translation.text("Cancel")))
                    .clicked()
            });
            if result.inner || result.should_close() {
                save.cancelled = true;
            }
            return;
        }
        let Some(modal) = self.modal.take() else {
            self.show_export_progress(ctx, actions);
            self.show_freeze_progress(ctx, actions);
            return;
        };
        let language = self.settings.preview().ui_language();
        let translation = self.settings.preview().translation();
        let tr = |s: &'static str| translation.text(s);
        match modal {
            Modal::TrashBrowserProject(target) => {
                let result = egui::Modal::new("trash-browser-project".into()).show(ctx, |ui| {
                    ui.set_width(386.0);
                    ui.label(strong(tr("Move project to Trash?"), 21.0));
                    ui.label(target.path.display().to_string());
                    ui.label(tr(
                        "You can restore the project from Project Trash in the Projects tab.",
                    ));
                    ui.horizontal_wrapped(|ui| {
                        let cancel = ui.add(quiet_button(tr("Cancel")));
                        if ui.memory(|memory| memory.top_modal_layer() != Some(ui.layer_id())) {
                            cancel.request_focus();
                        }
                        let cancel = project_focus(ui, cancel);
                        let confirm = ui.button(tr("Move to Trash"));
                        let confirm = project_focus(ui, confirm);
                        if cancel.clicked() {
                            Some(false)
                        } else if confirm.clicked() {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => actions.push(Action::TrashBrowserProject(target)),
                    Some(false) => {}
                    None if !result.should_close() => {
                        self.modal = Some(Modal::TrashBrowserProject(target));
                    }
                    None => {}
                }
            }
            Modal::BrowserDeviceDrop { request, question } => {
                let result = egui::Modal::new("replace-browser-device".into()).show(ctx, |ui| {
                    ui.label(question);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            Some(false)
                        } else if ui.button(tr("Replace")).clicked() {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => actions.push(Action::BrowserDeviceDrop(request, true)),
                    Some(false) => {}
                    None if !result.should_close() => {
                        self.modal = Some(Modal::BrowserDeviceDrop { request, question });
                    }
                    None => {}
                }
            }
            Modal::LegacyFreeze(confirmation) => {
                let result = confirmation.show(ctx, self.settings.preview().ui_language());
                match result.inner {
                    Some(true) => actions.push(Action::ConfirmLegacyFreeze(confirmation)),
                    Some(false) => {}
                    None if !result.should_close() => {
                        self.modal = Some(Modal::LegacyFreeze(confirmation));
                    }
                    None => {}
                }
            }
            Modal::FlattenTrack(stamp, track) => {
                let result = egui::Modal::new("flatten-track".into()).show(ctx, |ui| {
                    ui.label(crate::theme::strong(tr("Flatten track"), 21.0));
                    ui.label(tr("Flatten keeps the rendered audio and removes the original source. You can undo this edit."));
                    ui.horizontal(|ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            Some(false)
                        } else if ui.button(tr("Confirm flatten")).clicked() {
                            Some(true)
                        } else {
                            None
                        }
                    }).inner
                });
                match result.inner {
                    Some(true) => actions.push(Action::ConfirmFlatten(stamp, track)),
                    Some(false) => {}
                    None if !result.should_close() => {
                        self.modal = Some(Modal::FlattenTrack(stamp, track))
                    }
                    None => {}
                }
            }
            Modal::Help(mut dialog) => {
                if dialog.show(ctx, &translation, self.ime_active || self.ime_input) {
                    dialog.acknowledge(&mut self.settings.current.last_seen_version);
                } else {
                    self.modal = Some(Modal::Help(dialog));
                }
            }
            Modal::Export(mut form) => {
                let mut destination = None;
                let result = egui::Modal::new("export-audio".into()).show(ctx, |ui| {
                    let choice = form.show(ui, &translation);
                    destination = Confirmation::show(&mut form.replacement, ui);
                    choice
                });
                if result.inner == Some(true)
                    && let Some(path) = self.choose_export(&form.draft, None)
                {
                    destination = match form.draft.mode {
                        // The dialog can confirm another name than the one with the extension,
                        // and some portals do not ask at all.
                        files::ExportMode::Mix => {
                            Confirmation::select(&mut form.replacement, path, ())
                        }
                        files::ExportMode::Stems => Some((path.into(), ())),
                    };
                }
                if let Some((destination, ())) = destination {
                    match self.start_export(&form.draft, destination, ctx, None) {
                        Ok(true) => self.export_form = Some(form),
                        Ok(false) => self.modal = Some(Modal::Export(form)),
                        Err(error) => {
                            self.error("Could not start export", error);
                            self.modal = Some(Modal::Export(form));
                        }
                    }
                } else if result.inner != Some(false) && !result.should_close() {
                    self.modal = Some(Modal::Export(form));
                }
            }
            Modal::ExportFailed { form, error } => {
                let result = egui::Modal::new("export-failed".into()).show(ctx, |ui| {
                    ui.set_width(415.0);
                    ui.label(strong(tr("Could not export audio"), 21.0));
                    ui.colored_label(role("Danger"), &error);
                    ui.horizontal(|ui| {
                        if ui.add(quiet_button(tr("Close"))).clicked() {
                            Some(false)
                        } else if ui.add(primary_button(tr("Retry"))).clicked() {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => self.modal = Some(Modal::Export(form)),
                    Some(false) => {}
                    None if result.should_close() => {}
                    None => self.modal = Some(Modal::ExportFailed { form, error }),
                }
            }
            Modal::ExportBeforeTransition(transition) => {
                if self.export.is_none() {
                    self.request_transition(transition, ctx);
                    return;
                }
                let result = egui::Modal::new("export-before-transition".into()).show(ctx, |ui| {
                    ui.set_width(415.0);
                    ui.label(strong(tr("Audio export is in progress"), 21.0));
                    ui.label(secondary(tr(
                        "Cancel the export before leaving this project.",
                    )));
                    ui.horizontal(|ui| {
                        if ui.add(quiet_button(tr("Keep exporting"))).clicked() {
                            Some(false)
                        } else if ui
                            .add(primary_button(tr("Cancel export and continue")))
                            .clicked()
                        {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => self.cancel_export(Some(transition)),
                    Some(false) => {}
                    None if result.should_close() => {}
                    None => self.modal = Some(Modal::ExportBeforeTransition(transition)),
                }
            }
            Modal::Changes(transition @ (Transition::Quit | Transition::RestartSettings(_))) => {
                match self.quit_dialog(ctx, now, false) {
                    Some(QuitChoice::Save) => {
                        self.save_project(ctx, Some(transition), None);
                    }
                    Some(QuitChoice::Discard) => self.perform(transition, ctx),
                    Some(QuitChoice::Cancel) => {}
                    None => self.modal = Some(Modal::Changes(transition)),
                }
            }
            Modal::Changes(transition) => {
                enum Decision {
                    Save,
                    Discard,
                    Cancel,
                }
                let result = egui::Modal::new("unsaved-changes".into()).show(ctx, |ui| {
                    ui.set_width(386.0);
                    ui.label(strong(tr("Save your changes?"), 21.0));
                    if self.dirty() {
                        ui.label(secondary(match language {
                            Language::English => format!("{} has unsaved changes.", self.title()),
                            Language::Japanese => {
                                format!("{} に未保存の変更があります。", self.title())
                            }
                        }));
                    }
                    if self.device_editor.has_plugin_editor() {
                        ui.label(secondary(
                            language.text("The open plug-in editor may have unsaved settings."),
                        ));
                    }
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        let cancel = ui.add(quiet_button(tr("Cancel")));
                        if ui.memory(|memory| memory.top_modal_layer() != Some(ui.layer_id())) {
                            cancel.request_focus();
                        }
                        let cancel = project_focus(ui, cancel);
                        let discard = ui.add(quiet_button(tr("Discard changes")));
                        let discard = project_focus(ui, discard);
                        let save = ui.add(primary_button(tr(if self.saves_in_place() {
                            "Save"
                        } else {
                            "Save as…"
                        })));
                        let save = project_focus(ui, save);
                        if cancel.clicked() {
                            Some(Decision::Cancel)
                        } else if discard.clicked() {
                            Some(Decision::Discard)
                        } else if save.clicked() {
                            Some(Decision::Save)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(Decision::Save) => {
                        self.save_project(ctx, Some(transition), None);
                    }
                    Some(Decision::Discard) => self.perform(transition, ctx),
                    Some(Decision::Cancel) => {}
                    None if result.should_close() => {}
                    None => self.modal = Some(Modal::Changes(transition)),
                }
            }
            Modal::ReplaceProject {
                project,
                version,
                transition,
                note,
            } => {
                let result = egui::Modal::new("replace-project".into()).show(ctx, |ui| {
                    ui.set_width(415.0);
                    ui.label(strong(tr("Replace this project?"), 21.0));
                    ui.label(project.root().display().to_string());
                    ui.label(secondary(tr("Another project is here. It will stay complete in a copy beside the new one.")));
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        let cancel = ui.add(quiet_button(tr("Cancel")));
                        if ui.memory(|memory| memory.top_modal_layer() != Some(ui.layer_id())) {
                            cancel.request_focus();
                        }
                        let cancel = project_focus(ui, cancel);
                        let replace = ui.add(primary_button(tr("Replace")));
                        let replace = project_focus(ui, replace);
                        if cancel.clicked() {
                            Some(false)
                        } else {
                            replace.clicked().then_some(true)
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => {
                        let destination = crate::SaveDestination::Replace { project, version };
                        self.begin_project_save(ctx, destination, transition, note);
                    }
                    None if !result.should_close() => {
                        self.modal = Some(Modal::ReplaceProject {
                            project,
                            version,
                            transition,
                            note,
                        });
                    }
                    _ => {
                        if let Some(transition) = transition {
                            self.finish_save_transition(transition, false, ctx);
                        }
                    }
                }
            }
            Modal::UnfinishedSaves(saves) => {
                use crate::startup::unfinished::{self, Reply};

                let reply = unfinished::show(ctx, &self.settings.preview().translation(), &saves);
                if let Some(Reply::Reveal(folder)) = &reply
                    && let Err(error) = crate::file_reveal::reveal_project(folder)
                {
                    self.error("Could not show the folder", error);
                }
                if !matches!(reply, Some(Reply::Close)) {
                    self.modal = Some(Modal::UnfinishedSaves(saves));
                }
            }
            Modal::Rename {
                track,
                mut value,
                initial_focus,
            } => {
                let result = egui::Modal::new("rename-track-modal".into()).show(ctx, |ui| {
                    ui.set_width(355.0);
                    ui.label(strong(tr("Rename track"), 21.0));
                    let label = ui.label(secondary(tr("Track name")));
                    let edit = crate::theme::text_edit(
                        ui,
                        egui::TextEdit::singleline(&mut value).desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id);
                    if initial_focus {
                        edit.request_focus();
                    }
                    let valid = !value.trim().is_empty();
                    let enter = !self.ime_active
                        && !self.ime_input
                        && edit.lost_focus()
                        && ui.input(|input| input.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.add(quiet_button(tr("Cancel"))).clicked() {
                            Some(false)
                        } else if ui
                            .add_enabled(valid, primary_button(tr("Rename")))
                            .clicked()
                            || (valid && enter)
                        {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) => actions.push(Action::Commands(vec![Command::RenameTrack {
                        track,
                        name: value,
                    }])),
                    Some(false) => {}
                    None if result.should_close() => {}
                    None => {
                        self.modal = Some(Modal::Rename {
                            track,
                            value,
                            initial_focus: false,
                        })
                    }
                }
            }
            Modal::Recovery => {
                let Some(offer) = &self.recovery_offer else {
                    return;
                };
                enum Decision {
                    Restore,
                    Discard,
                    Later,
                }
                let result = egui::Modal::new("project-recovery".into()).show(ctx, |ui| {
                    ui.set_width(395.0);
                    ui.label(strong(tr("Recover an unsaved project"), 21.0));
                    ui.label(secondary(tr(
                        "NDMS saved a recovery copy before the last session ended.",
                    )));
                    if let Some(path) = &offer.original_path {
                        ui.label(
                            RichText::new(path.to_string_lossy())
                                .size(12.0)
                                .color(role("TextMuted")),
                        );
                    }
                    ui.label(digits(&offer.saved_at, 10.0).color(role("TextMuted")));
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        if ui.add(quiet_button(tr("Later"))).clicked() {
                            Some(Decision::Later)
                        } else if ui.add(quiet_button(tr("Dismiss snapshot"))).clicked() {
                            Some(Decision::Discard)
                        } else if ui.add(primary_button(tr("Recover as…"))).clicked() {
                            Some(Decision::Restore)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(Decision::Restore) => {
                        let name = offer
                            .original_path
                            .as_deref()
                            .map_or_else(|| "Untitled".into(), files::title);
                        if let Some(path) = files::choose_destination(
                            tr("Save recovered project"),
                            &format!("{name} recovered"),
                            "nota",
                            offer
                                .original_path
                                .as_deref()
                                .and_then(std::path::Path::parent),
                        ) {
                            actions.push(Action::Transition(Transition::Restore(path)));
                        } else {
                            self.modal = Some(Modal::Recovery);
                        }
                    }
                    Some(Decision::Discard) => {
                        if !self.dismiss_offer() {
                            self.modal = Some(Modal::Recovery);
                        }
                    }
                    Some(Decision::Later) => {}
                    None if result.should_close() => {}
                    None => self.modal = Some(Modal::Recovery),
                }
            }
            Modal::VersionNote {
                stamp,
                mut value,
                initial_focus,
            } => {
                let ime = self.ime_active || self.ime_input;
                let result = egui::Modal::new("save-version-note".into()).show(ctx, |ui| {
                    ui.set_width(355.0);
                    ui.label(strong(tr("Save version"), 21.0));
                    let prompt = ui.label(secondary(tr("What changed in this version?")));
                    let edit = text_edit(
                        ui,
                        egui::TextEdit::singleline(&mut value).desired_width(f32::INFINITY),
                    )
                    .labelled_by(prompt.id);
                    if initial_focus {
                        edit.request_focus();
                    }
                    let enter =
                        !ime && edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.horizontal(|ui| {
                        if ui.add(quiet_button(tr("Cancel"))).clicked() {
                            Some(false)
                        } else if ui.add(primary_button(tr("Save"))).clicked() || enter {
                            Some(true)
                        } else {
                            None
                        }
                    })
                    .inner
                });
                match result.inner {
                    Some(true) if !value.trim().is_empty() => {
                        if self
                            .workspace
                            .as_ref()
                            .is_some_and(|w| w.session.stamp() == stamp)
                        {
                            self.save_project(ctx, None, Some(value.trim().to_owned()));
                        } else {
                            self.error("Project save cancelled", "The editing session changed.");
                        }
                    }
                    None if ime || !result.should_close() => {
                        self.modal = Some(Modal::VersionNote {
                            stamp,
                            value,
                            initial_focus: false,
                        });
                    }
                    _ => {}
                }
            }
            Modal::Versions(browser) => self.show_version_history(ctx, actions, browser),
        }
    }

    pub(super) fn export_ready(&self) -> bool {
        !self.operation_modal_active()
            && self.workspace.as_ref().is_some_and(|workspace| {
                let Some(hosts) = &workspace.assets.export_rack_hosts else {
                    return false;
                };
                (hosts.is_empty() && workspace.playable())
                    || workspace.end_beat() > 0.0
                        && self
                            .playback
                            .hosted_plan(&workspace.session)
                            .is_ok_and(|plan| {
                                plan.is_active() && plan.includes_export_rack_hosts(hosts)
                            })
            })
    }

    fn render_block_reason(&self) -> &'static str {
        if self.export.is_some() {
            "A WAV export is in progress"
        } else if self.freeze.is_some() {
            "Freezing tracks…"
        } else if self.analysis.converting() {
            "Audio conversion is in progress"
        } else {
            "Export needs a supported audio arrangement"
        }
    }
}

/// Whether a primary press is the second of a double-click, known as it goes down
/// (Avalonia's ClickCount == 2). Call it once for every press on the widget.
pub(crate) fn pointer_double_press(response: &egui::Response, position: egui::Pos2) -> bool {
    let ctx = &response.ctx;
    let (time, since_click) =
        ctx.input(|input| (input.time, f64::from(input.pointer.time_since_last_click())));
    let (delay, distance) = ctx.options(|options| {
        (
            options.input_options.max_double_click_delay,
            options.input_options.max_click_dist,
        )
    });
    let key = egui::Id::new("ndms.press-count");
    ctx.data_mut(|data| {
        let count = data
            .get_temp::<(egui::Id, egui::Pos2, f64, u32)>(key)
            .filter(|(widget, origin, pressed, _)| {
                let elapsed = time - pressed;
                *widget == response.id
                    && position.distance(*origin) <= distance
                    // The first press ended as a click, not a drag, and egui times from its release.
                    && since_click <= elapsed
                    && since_click < delay
                    && elapsed < 2. * delay
            })
            .map_or(1, |(.., count)| count + 1);
        data.insert_temp(key, (response.id, position, time, count));
        count == 2
    })
}

pub(crate) fn pointer_double_click(response: &egui::Response) -> bool {
    if !response.clicked_by(egui::PointerButton::Primary) {
        return false;
    }
    let Some(position) = response.interact_pointer_pos() else {
        return false;
    };
    let ctx = &response.ctx;
    let time = ctx.input(|input| input.time);
    let (delay, distance) = ctx.options(|options| {
        (
            options.input_options.max_double_click_delay,
            options.input_options.max_click_dist,
        )
    });
    let key = egui::Id::new("ndms.selection-click");
    // egui counts clicks by time across the window, so also require the same widget and position.
    ctx.data_mut(|data| {
        let previous = data.get_temp::<(egui::Id, egui::Pos2, f64)>(key);
        data.insert_temp(key, (response.id, position, time));
        previous.is_some_and(|(widget, origin, timestamp)| {
            widget == response.id
                && time - timestamp < delay
                && position.distance(origin) <= distance
        })
    })
}

fn peek_session_tab(response: &egui::Response, stamp: ndms_session::Stamp) -> bool {
    use crate::browser::ClipSample;

    let ctx = &response.ctx;
    let key = response.id.with("clip-sample-peek");
    let Some(source) = response
        .dnd_hover_payload::<ClipSample>()
        .filter(|source| source.stamp == stamp && ctx.input(|input| input.pointer.primary_down()))
    else {
        ctx.data_mut(|data| data.remove::<(ClipSample, f64)>(key));
        return false;
    };
    let now = ctx.input(|input| input.time);
    let start = ctx.data_mut(|data| {
        if let Some((previous, start)) = data.get_temp::<(ClipSample, f64)>(key)
            && previous == *source
        {
            start
        } else {
            data.insert_temp(key, (*source, now));
            now
        }
    });
    let remaining = 0.5 - (now - start);
    if remaining > 0.0 {
        ctx.request_repaint_after_secs(remaining as f32);
        return false;
    }
    ctx.data_mut(|data| data.remove::<(ClipSample, f64)>(key));
    true
}

fn mixer_toolbar(
    ui: &mut Ui,
    height: f32,
    buttons: impl FnOnce(&mut Ui),
    title: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    let header = ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::right_to_left(Align::Center),
        |ui| {
            buttons(ui);
            ui.separator();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                title(ui);
            });
        },
    );
    ui.painter().hline(
        header.response.rect.x_range(),
        header.response.rect.bottom() - 0.5,
        Stroke::new(1., role_color("Seam", color(LINE))),
    );
}

fn mixer_selection(workspace: &Workspace) -> Option<mixer::MixerSelection> {
    workspace
        .selected_track()
        .map(mixer::MixerSelection::Track)
        .or(workspace
            .arrangement
            .master_selected
            .then_some(mixer::MixerSelection::Master))
}

fn take_mixer(input: mixer::MixerInput, workspace: &mut Workspace, actions: &mut Vec<Action>) {
    let stamp = workspace.session.stamp();
    if let Some(group) = input.toggle_group {
        workspace.arrangement.toggle_group(group);
    }
    match input.selection {
        Some(mixer::MixerSelection::Track(track)) => actions.push(Action::SelectTrack(track)),
        Some(mixer::MixerSelection::Master) => {
            actions.push(Action::SelectMixerMaster(stamp.generation))
        }
        None => {}
    }
    if let Some((track, device)) = input.device {
        actions.push(Action::OpenMixerDevices(stamp.generation, track, device));
    }
    if !input.commands.is_empty() {
        actions.push(Action::PanelCommands(stamp, input.commands));
    }
}

fn inspect_selection(
    ui: &mut Ui,
    workspace: &Workspace,
    actions: &mut Vec<Action>,
    prefs: &Preferences,
    translation: &Translation,
) {
    let tr = |s: &'static str| translation.text(s);
    let Some(selection) = workspace.arrangement.selection else {
        ui.label(secondary(tr("Select a track or clip in the arrangement.")));
        return;
    };
    let Some(track) = workspace.song.track(selection.track) else {
        return;
    };
    let tone = track_color(track.color);
    if let Some(clip) = selection.clip.and_then(|index| track.clips.get(index)) {
        if ui.add(quiet_button(tr("Open clip editor"))).clicked() {
            actions.push(Action::OpenClipEditor);
        }
        ui.label(secondary(tr("Clip")));
        ui.label(strong(&clip.title, 18.0).color(tone));
        property(ui, tr("Track"), &track.title);
        property(ui, tr("Start beat"), &format!("{:.2}", clip.start + 1.0));
        if clip.end > clip.start {
            property(
                ui,
                tr("Length"),
                &format!("{:.2} beats", clip.end - clip.start),
            );
        }
        match &clip.content {
            ClipContent::Audio { reference, .. } => {
                ui.label(secondary(tr("Audio source")));
                ui.label(RichText::new(reference).size(11.0).color(role("TextMuted")));
                if let Some(waveform) = workspace.assets.waveforms.get(reference) {
                    match waveform {
                        Ok(waveform) => property(
                            ui,
                            tr("Sample rate"),
                            &format!("{} Hz", waveform.sample_rate),
                        ),
                        Err(error) => {
                            ui.label(RichText::new(error).color(role("Danger")));
                        }
                    }
                }
            }
            ClipContent::Midi(notes) => property(ui, tr("MIDI notes"), &notes.len().to_string()),
        }
        if !clip.active {
            ui.label(secondary(tr("Clip deactivated")));
        }
        ui.separator();
    }
    ui.label(secondary(format!(
        "{} track  ·  {:02}",
        track.kind, track.number
    )));
    ui.label(strong(&track.title, 20.0).color(tone));
    if ui
        .add(quiet_button(tr("Rename track…")))
        .on_hover_text(prefs.label(ui.ctx(), Shortcut::Rename))
        .clicked()
    {
        actions.push(Action::Rename);
    }
    ui.separator();
    property(ui, tr("Arrangement clips"), &track.clips.len().to_string());
    property(ui, tr("Gain"), &format!("{:.2} ×", track.volume));
    property(ui, tr("Pan"), &format!("{:.2}", track.pan));
}

fn inspect_issues(ui: &mut Ui, workspace: &Workspace, hosted_ready: bool, language: Language) {
    let tr = |s: &'static str| language.text(s);
    match &workspace.assets.validation {
        Some(Err(_)) if hosted_ready => {
            ui.label(secondary(tr("Approved Audio Unit processing is active.")));
        }
        Some(Err(error)) => {
            ui.label(strong(tr("Playback unavailable"), 15.0).color(role("Warning")));
            ui.label(secondary(error));
            ui.separator();
        }
        None => {
            ui.label(secondary(tr("Checking media and playback compatibility…")));
        }
        Some(Ok(_)) if workspace.issue_count() == 0 => {
            ui.label(secondary(tr("No problems found in this project.")));
        }
        Some(Ok(_)) => {}
    }
    for warning in (workspace.song.warnings.iter()).chain(&workspace.assets.damaged.notices) {
        ui.label(
            RichText::new(language.text(warning))
                .size(12.0)
                .color(role("Warning")),
        );
    }
    for (reference, error) in &workspace.assets.waveforms {
        if let Err(error) = error {
            ui.label(strong(reference, 12.0).color(role("Danger")));
            ui.label(secondary(error));
        }
    }
}

fn property(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(secondary(label));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(digits(value, 11.0)).truncate())
                .on_hover_text(value);
        });
    });
}

fn track_header_navigation(
    view: &mut View,
    studio: &mut crate::studio::StudioState,
    track: TrackId,
    action: crate::arrangement::add_track::TrackNavigation,
    actions: &mut Vec<Action>,
) {
    use crate::arrangement::add_track::TrackNavigation;
    match action {
        TrackNavigation::Rename => actions.push(Action::RenameTrack(track)),
        TrackNavigation::ShowInModular => {
            actions.push(Action::SelectTrack(track));
            studio.show_track_diagram();
            *view = View::Modular;
        }
    }
}

fn menu(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    action: Action,
    actions: &mut Vec<Action>,
) {
    let response = ui.add_enabled(enabled, Button::new(label).shortcut_text(shortcut));
    let response = if matches!(
        action,
        Action::OpenPicker
            | Action::Save
            | Action::SaveVersionWithNote
            | Action::SaveAs { .. }
            | Action::Transition(Transition::New)
    ) {
        project_focus(ui, response)
    } else {
        response
    };
    if response.clicked() {
        actions.push(action);
        ui.close();
    }
}

fn reenable_automation_button(
    ui: &mut Ui,
    label: &str,
    count: usize,
    compact: bool,
    enabled: bool,
) -> bool {
    let button = primary_button(if compact { "↺" } else { label });
    let caption = format!("{label} ({count})");
    let response = ui.add_enabled(enabled, button).on_hover_text(&caption);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &caption));
    response.clicked()
}

fn tap_tempo_button(
    ui: &mut Ui,
    enabled: bool,
    taps: usize,
    translation: &crate::settings::Translation,
    // The tempo beside the entry of the menu, where taps are counted without the bar.
    menu_tempo: Option<f64>,
) -> bool {
    let dots_id = ui.id().with("tap-dots");
    let dots = egui::Atom::custom(dots_id, vec2(22.0, 4.0));
    let caption = translation.text(match menu_tempo {
        Some(_) => "Tap tempo",
        None => "TAP",
    });
    let mut button = Button::new((dots, secondary(caption))).min_size(vec2(0.0, 28.0));
    if let Some(bpm) = menu_tempo {
        button = button.shortcut_text(format!("{} BPM", (bpm * 100.0).round() / 100.0));
    }
    let drawn = ui.add_enabled_ui(enabled, |ui| button.atom_ui(ui)).inner;
    if let Some(rect) = drawn.rect(dots_id) {
        let lit = taps.checked_sub(1).map_or(0, |count| count % 4 + 1);
        for dot in 0..4 {
            let color = if dot < lit {
                color(AMBER)
            } else {
                role_color("BorderStrong", color(SUBTLE))
            };
            ui.painter().circle_filled(
                pos2(rect.left() + 2.0 + dot as f32 * 6.0, rect.center().y),
                2.0,
                color,
            );
        }
    }
    let response = project_focus(ui, drawn.response)
        .on_hover_text(translation.text("Tap the beat to set the tempo"));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            enabled,
            translation.text("Tap tempo"),
        )
    });

    let primary = egui::PointerButton::Primary;
    let pointer_on_button = response.is_pointer_button_down_on() || response.clicked_by(primary);
    let key_focused = response.has_focus();
    response.enabled()
        && ui.input(|input| {
            if !input.focused {
                return false;
            }
            // Measure on press, including a press and release delivered in the same frame.
            (pointer_on_button && input.pointer.button_pressed(primary))
                || (key_focused
                    && input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::Key {
                                key: Key::Enter | Key::Space,
                                pressed: true,
                                repeat: false,
                                ..
                            }
                        )
                    }))
                || input.has_accesskit_action_request(response.id, egui::accesskit::Action::Click)
        })
}

const PROJECT_FOCUS: &str = "project-file-control-focus";

/// Whether nothing can reach a row outside the view of a list, so that it needs no widget. A
/// screen reader reads every row, and the keys go on from the widget that has the focus.
pub(super) fn rows_rest(ui: &Ui) -> bool {
    ui.memory(|memory| memory.focused().is_none())
        && ui
            .ctx()
            .accesskit_node_builder(ui.unique_id(), |_| ())
            .is_none()
}

pub(super) fn project_focus(ui: &Ui, response: egui::Response) -> egui::Response {
    if response.enabled() && response.has_focus() {
        ui.data_mut(|data| data.insert_temp(egui::Id::new(PROJECT_FOCUS), response.id));
        // NotaTheme.axaml:1205.
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            ui.style().interact(&response).corner_radius,
            Stroke::new(2.0, role("Accent")),
            egui::StrokeKind::Outside,
        );
    }
    response
}

pub(super) fn project_control_focused(ctx: &Context) -> bool {
    if crate::arrangement::add_track::TrackMenu::active_context(ctx).is_some() {
        return true;
    }
    let focused = ctx.memory(|memory| memory.focused());
    focused.is_some_and(|id| {
        ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new(PROJECT_FOCUS))) == Some(id)
    })
}

impl crate::McpSettings {
    fn show(
        &mut self,
        ui: &mut Ui,
        can_start: bool,
        kept: bool,
        language: Language,
        actions: &mut Vec<Action>,
    ) {
        let tr = |s: &'static str| language.text(s);
        ui.label(strong(
            if self.server.is_some() {
                "Server running"
            } else {
                "Server stopped"
            },
            19.0,
        ));
        ui.label(secondary(loc(
            "Local clients can read and edit the open project while the server is on.",
        )));
        ui.add_space(8.0);
        let endpoint = if let Some(server) = &mut self.server {
            let endpoint = format!("http://{}/mcp", server.local_addr());
            property(ui, "Toolsets", &self.toolsets);
            if allow_transport(ui, &mut self.allow_transport) {
                server.enable_transport_commands(self.allow_transport);
            }
            ui.horizontal(|ui| {
                ui.label(digits(&endpoint, 12.0))
                    .on_hover_text(loc("Streamable HTTP endpoint on IPv4 loopback"));
                if ui.add(quiet_button(loc("Copy endpoint"))).clicked() {
                    ui.ctx().copy_text(endpoint.clone());
                }
            });
            ui.horizontal(|ui| {
                let label = ui.label(secondary("Port"));
                ui.add(
                    egui::DragValue::new(&mut self.port)
                        .range(1..=u16::MAX)
                        .clamp_existing_to_range(false),
                )
                .labelled_by(label.id);
                let moves = can_start && self.port != 0 && self.port != server.local_addr().port();
                if ui
                    .add_enabled(moves, quiet_button(loc("Change port")))
                    .on_hover_text(loc(
                        "Clients need the new address. Optional access is granted again.",
                    ))
                    .clicked()
                {
                    actions.push(Action::StartMcp);
                }
            });
            ui.add_space(8.0);
            if ui.add(quiet_button(loc("Stop local server"))).clicked() {
                actions.push(Action::StopMcp);
            }
            Some(endpoint)
        } else {
            if kept {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("MCP is set to start with NDMS, but it is not running."));
                    if ui.add(quiet_button(tr("Turn off MCP"))).clicked() {
                        actions.push(Action::StopMcp);
                    }
                });
            }
            egui::Grid::new("mcp-settings-rows")
                .num_columns(2)
                .spacing([15.0, 8.0])
                .show(ui, |ui| {
                    let label = ui.label(secondary(loc("Port")));
                    ui.add(egui::DragValue::new(&mut self.port))
                        .labelled_by(label.id)
                        .on_hover_text(loc("Leave at 0 to choose an available port."));
                    ui.end_row();
                    let label = ui.label(secondary(loc("Toolsets")));
                    ui.horizontal(|ui| {
                        crate::theme::text_edit(
                            ui,
                            egui::TextEdit::singleline(&mut self.toolsets).desired_width(145.0),
                        )
                        .labelled_by(label.id)
                        .on_hover_text(loc("Enter a comma-separated list of toolsets."));
                        if ui.small_button(loc("core")).clicked() {
                            self.toolsets = "core".into();
                        }
                        if ui.small_button(crate::settings::loc("all")).clicked() {
                            self.toolsets = "all".into();
                        }
                    });
                    ui.end_row();
                });
            allow_transport(ui, &mut self.allow_transport);
            ui.label(secondary(tr(
                "It stays on for each project you open and starts with NDMS until you stop it. \
                 Optional access is granted again each time.",
            )));
            if ui
                .add_enabled(can_start, primary_button("Start local server"))
                .on_disabled_hover_text(loc("Open or create a project first."))
                .clicked()
            {
                actions.push(Action::StartMcp);
            }
            (self.port != 0).then(|| format!("http://127.0.0.1:{}/mcp", self.port))
        };
        if ui
            .add_enabled(endpoint.is_some(), quiet_button(tr("Copy MCP client JSON")))
            .on_disabled_hover_text(tr(
                "Start the server to copy the automatically selected port.",
            ))
            .clicked()
            && let Some(endpoint) = endpoint
        {
            let config = serde_json::json!({
                "mcpServers": {"nota": {"type": "http", "url": endpoint}}
            });
            ui.ctx().copy_text(format!("{config:#}"));
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(role("Danger")));
        }
    }
}

fn allow_transport(ui: &mut Ui, allowed: &mut bool) -> bool {
    ui.checkbox(allowed, loc("Allow playback commands"))
        .on_hover_text(loc("Allow local clients to play, stop, and seek."))
        .changed()
}

fn well(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(role("Well")) // NotaTheme.axaml:770
        .stroke(Stroke::new(1.0, role("BorderDefault")))
        .corner_radius(radius(RadiusStep::Group, 5))
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 28.0;
                add(ui);
            });
        });
}

pub(crate) fn mark(ui: &mut Ui, size: f32) {
    // Keep the NDMS mark in its original colors, including on custom themes.
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, AMBER_WELL);
    painter.rect_stroke(
        rect,
        5.0,
        Stroke::new(1.0, AMBER.gamma_multiply(0.40)),
        egui::StrokeKind::Inside,
    );
    for (offset, height) in [0.27_f32, 0.49, 0.33].into_iter().enumerate() {
        let center = rect.left() + (0.29 + offset as f32 * 0.21) * size;
        let bottom = rect.top() + 0.74 * size;
        painter.line_segment(
            [pos2(center, bottom), pos2(center, bottom - height * size)],
            Stroke::new((size * 0.09).max(1.0), AMBER),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{ActionRequest, NodeId, TreeUpdate};

    #[test]
    fn f1926_ndms_mark_keeps_its_colors_across_themes() {
        let paint = |appearance| {
            let ctx = Context::default();
            apply_appearance(&ctx, false, appearance);
            ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| mark(ui, 44.0));
            })
            .shapes
        };
        let original = paint(Appearance::default());
        assert!(original.iter().any(|shape| matches!(
            shape.shape,
            egui::Shape::LineSegment { stroke, .. } if stroke.color == AMBER
        )));
        assert_eq!(
            original,
            paint(Appearance {
                color_mode: ColorMode::Light,
                accent: Accent::Violet,
                ..Appearance::default()
            })
        );
    }

    fn frame(ctx: &Context, events: Vec<egui::Event>, draw: impl FnMut(&Context)) -> TreeUpdate {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
                ..Default::default()
            },
            draw,
        )
        .platform_output
        .accesskit_update
        .expect("accessibility tree")
    }

    fn control(tree: &TreeUpdate, label: &str) -> NodeId {
        tree.nodes
            .iter()
            .find_map(|(id, node)| {
                (node.label().or(node.value()).map(str::trim_end) == Some(label)).then_some(*id)
            })
            .unwrap_or_else(|| panic!("Missing visible control {label}"))
    }

    #[test]
    fn view_menu_exposes_fullscreen_to_accessibility_actions() {
        for (language, menu, item) in [
            (Language::English, "View", "Toggle full screen"),
            (Language::Japanese, "表示", "全画面表示を切り替え"),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            install_offscreen(&ctx, false);
            let mut app = Desktop::empty(None, vec![]);
            app.settings.current.show_menu_bar = true;
            app.settings.current.language = language;
            let mut actions = Vec::new();
            let mut draw = |ctx: &Context| app.top(ctx, &mut actions);
            let click = |target| {
                egui::Event::AccessKitActionRequest(ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target,
                    data: None,
                })
            };
            let bar = frame(&ctx, vec![], &mut draw);
            frame(&ctx, vec![click(control(&bar, menu))], &mut draw);
            let opened = frame(&ctx, vec![], &mut draw);
            let entry = control(&opened, &format!("{item} F11"));
            frame(&ctx, vec![click(entry)], &mut draw);
            assert!(matches!(actions.as_slice(), [Action::ToggleFullscreen]));
        }
    }

    #[test]
    fn keyboard_take_selection_announces_the_committed_take_and_changes_rendering() {
        use egui::accesskit::{Live, Role};
        use serde_json::json;

        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("takes.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut takes = Vec::new();
        for (index, (name, impulse)) in [("First", 400), ("Alternate", 800), ("Third", 1200)]
            .into_iter()
            .enumerate()
        {
            let sample = format!("samples/{name}.wav");
            let mut frames = vec![[0.0; 2]; 2400];
            frames[impulse] = [0.5, 0.0];
            ndms_media::Audio {
                sample_rate: 48_000,
                frames,
            }
            .write_wav(&bundle.join(&sample))
            .unwrap();
            takes.push(json!({
                "id": 10 + index, "number": index + 1, "name": name, "group": 1, "sample": sample,
                "originBeat": 0, "sourceOffsetFrames": 0, "lengthFrames": 2400
            }));
        }
        let mut manifest = ndms_project::ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"pan":-1,"takes":takes,
            "audioClips":[{"sample":"samples/First.wav","startBeat":0,"sourceOffsetFrames":0,
                "lengthFrames":2400,"takeId":10,"active":true}]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        let document = ndms_project::ProjectDocument::open(&bundle).unwrap();
        let mut workspace = Workspace::new(document, &ctx, false);
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        let track = workspace.session.track_id(0).unwrap();
        app.workspace = Some(workspace);

        let frame = |app: &mut Desktop, key: Option<Key>| {
            let events = key
                .into_iter()
                .flat_map(|key| {
                    [true, false].map(|pressed| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                })
                .collect();
            let mut actions = Vec::new();
            let output = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
                    ..Default::default()
                },
                |ctx| {
                    actions.clear();
                    if app.workspace.as_ref().unwrap().editor.is_floating() {
                        app.floating_clip_editor(ctx, &mut actions);
                    } else {
                        app.detail_dock(ctx, &mut actions, false);
                    }
                },
            );
            (output.platform_output, actions)
        };
        let focus = |app: &mut Desktop, name| {
            for _ in 0..32 {
                let (output, actions) = frame(app, Some(Key::Tab));
                assert!(actions.is_empty());
                let tree = output.accesskit_update.unwrap();
                let id = control(&tree, name);
                if tree.focus == id {
                    return id;
                }
            }
            panic!("Tab did not focus {name}");
        };
        let assert_pcm = |app: &Desktop, impulse| {
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
            let stamp = ndms_realtime::GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            };
            let (mut playback, mut endpoint) = ndms_realtime::connect(renderer, stamp);
            playback.play();
            let mut pcm = vec![[0.0; 2]; 2400];
            for block in pcm.chunks_mut(256) {
                endpoint.process(block);
            }
            assert_eq!(playback.snapshot().stamp, stamp);
            let sounding: Vec<_> = pcm
                .into_iter()
                .enumerate()
                .filter(|(_, sample)| *sample != [0.0; 2])
                .collect();
            assert_eq!(sounding, [(impulse, [0.5, 0.0])]);
        };
        let announce = |output: egui::PlatformOutput, id, name| {
            assert!(output.events.iter().any(|event| matches!(
                event, egui::output::OutputEvent::ValueChanged(info) if info.label.as_deref() == Some(name)
            )));
            let tree = output.accesskit_update.unwrap();
            let (_, node) = tree.nodes.iter().find(|(node, _)| *node == id).unwrap();
            assert_eq!(id, tree.focus, "Focus after committing {name}");
            #[cfg(target_os = "linux")]
            assert_eq!(node.role(), Role::Button);
            #[cfg(not(target_os = "linux"))]
            assert_eq!(node.role(), Role::ComboBox);
            assert_eq!(node.has_popup(), Some(egui::accesskit::HasPopup::Listbox));
            assert_eq!(node.is_expanded(), Some(false));
            assert_eq!(node.label(), Some(name));
            assert_eq!(node.value(), Some(name));
            assert_eq!(node.live(), Some(Live::Polite));
        };
        let choose = |app: &mut Desktop, take_id| {
            let (output, actions) = frame(app, Some(Key::ArrowDown));
            assert!(!output.events.iter().any(|event| matches!(
                event, egui::output::OutputEvent::ValueChanged(info) if info.typ == egui::WidgetType::ComboBox
            )));
            let [action] = <[_; 1]>::try_from(actions)
                .unwrap_or_else(|_| panic!("One take change should be queued for take {take_id}"));
            assert!(matches!(
                &action,
                Action::PanelCommands(_, commands)
                    if *commands == [Command::SelectAudioTake { track, take_id }]
            ));
            action
        };

        assert_pcm(&app, 400);
        frame(&mut app, None);
        let docked = focus(&mut app, "Take 1 · First");
        let second = choose(&mut app, 11);
        app.dispatch(second, &ctx);
        announce(frame(&mut app, None).0, docked, "Take 2 · Alternate");
        assert_pcm(&app, 800);

        focus(&mut app, "Float");
        assert!(frame(&mut app, Some(Key::Enter)).1.is_empty());
        assert!(app.workspace.as_ref().unwrap().editor.is_floating());
        frame(&mut app, None);
        let detached = focus(&mut app, "Take 2 · Alternate");
        let stale = choose(&mut app, 12);
        app.dispatch(Action::Undo, &ctx);
        let undone = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(stale, &ctx);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), undone);
        announce(frame(&mut app, None).0, detached, "Take 1 · First");
        assert_pcm(&app, 400);

        let second = choose(&mut app, 11);
        app.dispatch(second, &ctx);
        announce(frame(&mut app, None).0, detached, "Take 2 · Alternate");
        let third = choose(&mut app, 12);
        app.dispatch(third, &ctx);
        announce(frame(&mut app, None).0, detached, "Take 3 · Third");
        assert_pcm(&app, 1200);

        focus(&mut app, "Dock clip editor");
        assert!(frame(&mut app, Some(Key::Enter)).1.is_empty());
        assert!(!app.workspace.as_ref().unwrap().editor.is_floating());
        assert_pcm(&app, 1200);
        app.dispatch(Action::Undo, &ctx);
        assert_pcm(&app, 800);
        app.dispatch(Action::Undo, &ctx);
        assert_pcm(&app, 400);
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    }

    #[test]
    fn a_queued_clip_edit_cannot_overwrite_a_later_revision() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": []}]}],
            }))
            .unwrap();
        let mut workspace = Workspace::new(document, &ctx, false);
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        let stamp = workspace.session.stamp();
        app.workspace = Some(workspace);
        let mut actions = Vec::new();
        let mut draw = |ctx: &Context| app.detail_dock(ctx, &mut actions, false);
        let editor = frame(&ctx, vec![], &mut draw);
        let click = egui::Event::AccessKitActionRequest(ActionRequest {
            action: egui::accesskit::Action::Click,
            target: control(&editor, "Fold"),
            data: None,
        });
        frame(&ctx, vec![click], draw);
        assert_eq!(actions.len(), 1);
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(stamp, &[Command::SetTempo { bpm: 151.0 }])
            .unwrap();
        let changed = session.stamp();
        app.dispatch(actions.pop().unwrap(), &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), changed);
        assert!(
            !session.document().manifest()["tracks"][0]["pianoFold"]
                .as_bool()
                .unwrap_or(false)
        );
    }

    #[test]
    fn edit_menu_exposes_consolidation_for_the_selected_arrangement_clip() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.settings.current.show_menu_bar = true;
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "midiClips": [{"startBeat": 0, "lengthBeats": 4}]}],
            }))
            .unwrap();
        let mut workspace = crate::Workspace::new(document, &ctx, false);
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        app.workspace = Some(workspace);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let label = format!(
            "Consolidate clips {}",
            app.settings.current.label(&ctx, Shortcut::Consolidate)
        );
        let click = |target| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })
        };
        let mut actions = Vec::new();
        let mut draw = |ctx: &Context| app.top(ctx, &mut actions);
        let bar = frame(&ctx, vec![], &mut draw);
        frame(&ctx, vec![click(control(&bar, "Edit"))], &mut draw);
        let opened = frame(&ctx, vec![], &mut draw);
        frame(&ctx, vec![click(control(&opened, &label))], &mut draw);
        assert!(matches!(actions.as_slice(), [Action::ConsolidateClips]));
    }

    #[test]
    fn desktop_language_changes_visible_labels_and_preserves_stop_action() {
        let mut ids = Vec::new();
        for (language, file, stop, rename, note, export) in [
            (
                Language::English,
                "File",
                "Stop",
                "Rename",
                "Note C4",
                "Choose destination…",
            ),
            (
                Language::Japanese,
                "ファイル",
                "停止",
                "名前を変更",
                "ノート C4",
                "保存先を選択…",
            ),
        ] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let mut app = Desktop::initialize(&ctx, vec![], None, None, Preferences::default());
            app.settings.current.show_menu_bar = true;
            app.settings.current.language = language;
            let document = ndms_project::ProjectDocument::new();
            let mut manifest = document.manifest().clone();
            manifest["tracks"] = serde_json::json!([{"type": 0, "name": "Synthetic"}]);
            let document = document.with_manifest(manifest).expect("synthetic project");
            app.workspace = Some(Workspace::new(document, &ctx, false));
            let mut actions = Vec::new();
            let bar = frame(&ctx, vec![], |ctx| {
                app.top(ctx, &mut actions);
                app.transport(ctx, &mut actions);
            });
            let stop_id = control(&bar, stop);
            ids.push((control(&bar, file), stop_id));

            frame(
                &ctx,
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: stop_id,
                    data: None,
                })],
                |ctx| {
                    app.top(ctx, &mut actions);
                    app.transport(ctx, &mut actions);
                },
            );
            assert!(matches!(actions.as_slice(), [Action::Stop]));

            #[cfg(unix)]
            {
                let menu = frame(&ctx, vec![], |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.file_menu(ui, &mut actions));
                });
                control(
                    &menu,
                    match language {
                        Language::English => "Import SF2 or SFZ instrument…",
                        Language::Japanese => "SF2 または SFZ 音源を読み込む…",
                    },
                );
            }

            app.settings.open();
            let settings = frame(&ctx, vec![], |ctx| {
                app.settings_window(ctx, true, &mut actions)
            });
            let shortcuts = control(&settings, language.text("Shortcuts"));
            let settings = frame(
                &ctx,
                vec![egui::Event::AccessKitActionRequest(ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: shortcuts,
                    data: None,
                })],
                |ctx| app.settings_window(ctx, true, &mut actions),
            );
            control(&settings, note);

            app.modal = Some(Modal::Rename {
                track: app.workspace.as_ref().unwrap().session.track_id(0).unwrap(),
                value: "Synthetic".into(),
                initial_focus: true,
            });
            let dialog = frame(&ctx, vec![], |ctx| app.dialog(ctx, &mut actions));
            control(&dialog, rename);

            app.modal = Some(Modal::Export(ExportForm::new(
                app.workspace.as_ref().unwrap(),
            )));
            let dialog = frame(&ctx, vec![], |ctx| app.dialog(ctx, &mut actions));
            control(&dialog, export);
        }
        assert_eq!(ids[0], ids[1]);
    }
}

#[cfg(test)]
#[path = "tests/ime.rs"]
mod ime_tests;

#[cfg(test)]
mod project_keyboard_tests;

#[cfg(test)]
mod gamepad_settings_tests;
#[cfg(test)]
mod piano_typing_tests;

#[cfg(test)]
mod detached_window_tests;
