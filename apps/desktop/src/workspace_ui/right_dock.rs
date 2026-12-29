// SPDX-License-Identifier: AGPL-3.0-only
// Scripts and Assistant dock adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::custom_devices::{self, Review, ReviewLocation, ReviewTarget};
use crate::playback::Playback;
use crate::scripting::ScriptPanel;
use ndms_session::{ProjectSession, Stamp};
use std::sync::Arc;

const SCRIPTS: &str = "scripts-dock-pane";
const ASSISTANT: &str = "assistant-dock-pane";
const DEFAULT_SPLIT: f32 = 0.55;
const SPLITTER_HEIGHT: f32 = 8.0;
const SAVED_REVIEW: &str = "scripts-dock-saved-custom-review";

struct SavedReview {
    stamp: Stamp,
    target: ReviewTarget,
    source: Result<SavedSource, String>,
}

enum SavedSource {
    Master(Arc<Review>),
    Rack(String),
}

pub(crate) fn review_custom_source(ctx: &Context, session: &ProjectSession, target: &ReviewTarget) {
    let id = egui::Id::new(SAVED_REVIEW);
    if matches!(target.location, ReviewLocation::Track(_)) {
        ctx.data_mut(|data| data.remove::<Arc<SavedReview>>(id));
        return;
    }
    let review = Arc::new(SavedReview {
        stamp: session.stamp(),
        target: target.clone(),
        source: match target.location {
            ReviewLocation::Master(slot) => {
                Review::read(session, custom_devices::Target::Master(slot)).map(SavedSource::Master)
            }
            _ => target.location.saved_source(session).map(SavedSource::Rack),
        },
    });
    ctx.memory_mut(|memory| memory.request_focus(id.with(target.location)));
    ctx.data_mut(|data| data.insert_temp(id, review));
    ctx.request_repaint();
}

fn show_saved_review(
    ui: &mut egui::Ui,
    stamp: Stamp,
    playback: &Playback,
    can_change: bool,
    actions: &mut Vec<Action>,
) {
    let id = egui::Id::new(SAVED_REVIEW);
    let Some(review) = ui.ctx().data(|data| data.get_temp::<Arc<SavedReview>>(id)) else {
        return;
    };
    if review.stamp != stamp || ui.button("Close custom device review").clicked() {
        ui.ctx()
            .data_mut(|data| data.remove::<Arc<SavedReview>>(id));
        return;
    }
    let title = ui
        .label(egui::RichText::new(&review.target.label).strong())
        .on_hover_text(&review.target.label);
    match &review.source {
        Ok(source) => {
            let mut text = match source {
                SavedSource::Master(version) => version.source.as_str(),
                SavedSource::Rack(text) => {
                    ui.label("Playback approval is unavailable for this device location.");
                    text.as_str()
                }
            };
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(128.0)
                .show(ui, |ui| {
                    let response = crate::theme::text_edit(
                        ui,
                        egui::TextEdit::multiline(&mut text)
                            .id(id.with(review.target.location))
                            .font(egui::TextStyle::Monospace)
                            .desired_rows(4)
                            .desired_width(ui.available_width()),
                    )
                    .labelled_by(title.id);
                    ui.ctx()
                        .accesskit_node_builder(response.id, |node| node.set_read_only());
                    if response.gained_focus() {
                        response.scroll_to_me(None);
                    }
                });
            if let SavedSource::Master(version) = source {
                let action = match &version.validation {
                    Err(error) => {
                        ui.colored_label(crate::theme::WARNING, error);
                        None
                    }
                    Ok(program) => {
                        ui.label(crate::theme::secondary(format!(
                            "Program digest {}",
                            program.digest
                        )));
                        if let Some(telemetry) = playback.custom_review_telemetry(version, stamp) {
                            ui.label(crate::theme::secondary(format!(
                                "Approved · DSP load {:.1}%",
                                telemetry.load() * 100.0
                            )));
                            if ui
                                .add_enabled(can_change, egui::Button::new("Revoke approval"))
                                .clicked()
                            {
                                Some(custom_devices::Action::Revoke {
                                    stamp,
                                    device: version.target,
                                })
                            } else if let Some(status) = custom_devices::fault_status(telemetry) {
                                ui.colored_label(crate::theme::WARNING, status.message);
                                (status.can_clear
                                    && ui
                                        .add_enabled(
                                            can_change,
                                            egui::Button::new("Clear DSP fault"),
                                        )
                                        .clicked())
                                .then_some(custom_devices::Action::ClearFault {
                                    stamp,
                                    device: version.target,
                                })
                            } else {
                                None
                            }
                        } else {
                            ui.add_enabled(can_change, egui::Button::new("Approve this version"))
                                .on_hover_text(
                                    "Allow this exact Master effect in the open project.",
                                )
                                .clicked()
                                .then(|| custom_devices::Action::Approve {
                                    stamp,
                                    review: version.clone(),
                                })
                        }
                    }
                };
                if let Some(action) = action {
                    actions.push(Action::MasterCustomDevice(action));
                }
            }
        }
        Err(error) => {
            ui.label(error);
        }
    }
    ui.separator();
}

pub(super) fn view_anchor(view: View) -> &'static str {
    match view {
        View::Arrangement => "ui:arrangement",
        View::Session => "ui:session",
        View::Modular => "ui:modular",
    }
}

/// The key that runs a guide step's command now, or nothing when it has none.
fn anchor_key(ctx: &Context, prefs: &crate::settings::Preferences, anchor: &str) -> String {
    let command = match anchor.strip_prefix("cmd:") {
        Some("view.palette") => Some(Shortcut::CommandPalette),
        Some(id) => crate::palette::commands::CATALOG
            .iter()
            .find(|item| item.3 == id)
            .map(|item| item.0),
        None => None,
    };
    command.map_or_else(String::new, |command| prefs.label(ctx, command))
}

impl Desktop {
    pub(crate) fn assistant_visible(&self) -> bool {
        self.settings.current.dock_sizes.assistant_shown
    }

    pub(crate) fn set_assistant_visible(&mut self, ctx: &Context, shown: bool) {
        if shown == self.assistant_visible() {
            return;
        }
        self.settings.current.dock_sizes.assistant_shown = shown;
        if !shown {
            self.assistant.close_model();
            surrender_pane_focus(ctx, ASSISTANT);
        }
        ctx.request_repaint();
    }

    pub(super) fn toggle_scripts_dock(&mut self, ctx: &Context) {
        if self.scripts_visible {
            self.close_scripts_dock(ctx);
        } else {
            self.scripts_visible = true;
        }
        ctx.request_repaint();
    }

    fn close_scripts_dock(&mut self, ctx: &Context) {
        self.scripts_visible = false;
        ctx.data_mut(|data| data.remove::<Arc<SavedReview>>(egui::Id::new(SAVED_REVIEW)));
        self.scripts.suspend_interaction();
        surrender_pane_focus(ctx, SCRIPTS);
    }

    pub(crate) fn reveal_manual_anchor(&mut self, ctx: &Context, anchor: &'static str) {
        if self.assistant.manual_anchor() != Some(anchor) || !self.assistant_visible() {
            return;
        }
        let mut fallback = None;
        let guidance = if self.workspace.is_none() || self.show_welcome {
            Some("First, open a project to see this control.")
        } else {
            match anchor {
                "ui:view.arrangement" | "ui:arrangement" | "cmd:view.arrangement" => {
                    self.show_workspace_view(View::Arrangement, ctx);
                    None
                }
                "ui:view.session" | "ui:session" | "cmd:view.session" => {
                    self.show_workspace_view(View::Session, ctx);
                    None
                }
                "ui:view.modular" | "ui:modular" | "cmd:view.modular" => {
                    self.show_workspace_view(View::Modular, ctx);
                    None
                }
                "ui:transport.mixer" | "ui:mixer" | "cmd:view.mixer" => {
                    self.show_mixer = true;
                    None
                }
                "ui:browser"
                | "ui:browser.search"
                | "ui:browser.collapse"
                | "cmd:view.toggleBrowser" => {
                    self.browser_visible = true;
                    if anchor == "ui:browser.search" {
                        self.browser.reveal_manual_tab("ui:browser.tab.files");
                    }
                    None
                }
                anchor if self.browser.reveal_manual_tab(anchor) => {
                    if anchor == "ui:browser.tab.modular" {
                        self.show_workspace_view(View::Modular, ctx);
                    }
                    self.browser_visible = true;
                    None
                }
                "ui:transport.play"
                | "ui:transport.stop"
                | "ui:transport.tempo"
                | "ui:transport.time-signature"
                | "ui:transport.automation"
                | "ui:status.version"
                | "ui:assistant.clear" => None,
                a if a.starts_with("ui:transport.") => None,
                "ui:detail"
                    if self.detail_docked()
                        || self.workspace.as_ref().unwrap().editor.is_floating() =>
                {
                    None
                }
                "ui:detail"
                | "ui:detail.devices"
                | "ui:detail.freeze"
                | "ui:detail.live-freeze"
                    if self
                        .workspace
                        .as_ref()
                        .and_then(crate::Workspace::selected_track)
                        .is_some() =>
                {
                    self.show_devices_detail();
                    let ws = self.workspace.as_ref().unwrap();
                    if ws.editor.is_floating() {
                        self.settings.current.detached_clip_show_devices = true;
                    }
                    let track = ws.selected_track().unwrap();
                    if matches!(anchor, "ui:detail.freeze" | "ui:detail.live-freeze")
                        && (!crate::freeze::Edit::entries(&ws.session, track)
                            .contains(&crate::freeze::Edit::Freeze)
                            || ws.editor.is_floating())
                    {
                        fallback = Some("ui:detail");
                        Some(
                            "Select an unfrozen audio or instrument track and dock the Devices panel.",
                        )
                    } else {
                        None
                    }
                }
                "ui:detail"
                | "ui:detail.devices"
                | "ui:detail.freeze"
                | "ui:detail.live-freeze" => {
                    fallback = Some(view_anchor(self.view));
                    Some("First, select the track in the project and open the Devices tab.")
                }
                "ui:clip-editor" | "ui:pattern-editor" | "ui:audio-editor" => {
                    let ws = self.workspace.as_mut().unwrap();
                    let midi = match self.view {
                        View::Session => {
                            self.studio
                                .selected_clip_slot(&ws.session)
                                .map(|(track, scene)| {
                                    crate::studio::slot_audio(&ws.session, track, scene).is_none()
                                })
                        }
                        View::Arrangement => ws.arrangement.selection.and_then(|s| {
                            let clip = ws.song.track(s.track)?.clips.get(s.clip?)?;
                            Some(matches!(clip.content, ClipContent::Midi(_)))
                        }),
                        View::Modular => None,
                    };
                    if midi == Some(anchor != "ui:audio-editor") {
                        self.devices_detail_visible = false;
                        self.editor_visible = true;
                        ws.editor.select_detail_tab(anchor == "ui:pattern-editor");
                        None
                    } else {
                        fallback = Some(view_anchor(self.view));
                        Some(if anchor == "ui:audio-editor" {
                            "First, select an audio clip and open it in the Clip editor."
                        } else {
                            "First, select a MIDI clip and open it in the Clip editor."
                        })
                    }
                }
                "cmd:file.new" => Some("Choose File › New project."),
                "cmd:file.open" => Some("Choose File › Open project."),
                "cmd:file.save" => Some("Choose File › Save."),
                "cmd:file.export" => Some("Choose File › Export audio."),
                "cmd:view.palette" => Some("Choose View › Command palette."),
                "cmd:transport.loop" => Some("Use Loop on the transport bar."),
                "cmd:transport.retryTake" => Some("Choose Transport › Retry take."),
                anchor if anchor.starts_with("cmd:prefs.") => {
                    // Only reveal settings. A manual page must never execute a project command.
                    let command = crate::palette::commands::CATALOG
                        .iter()
                        .find(|item| Some(item.3) == anchor.strip_prefix("cmd:"));
                    if let Some(&(id, title, ..)) = command
                        && let Ok(
                            action @ (Action::OpenPaletteSettings(..)
                            | Action::DeviceWindow
                            | Action::OpenAssistant),
                        ) = self.command_action(id, ctx, egui::ViewportId::ROOT)
                    {
                        self.dispatch(action, ctx);
                        Some(title)
                    } else {
                        Some("Open Settings and choose the page named in this step.")
                    }
                }
                anchor if let Some((stage, id)) = documentation::manual_device(anchor) => {
                    if let Some(track) = self.workspace.as_ref().and_then(Workspace::selected_track)
                    {
                        self.show_devices_detail();
                        let ws = self.workspace.as_ref().unwrap();
                        if ws.editor.is_floating() {
                            self.settings.current.detached_clip_show_devices = true;
                        }
                        if self
                            .device_editor
                            .reveal_manual_device(&ws.session, track, stage, id)
                        {
                            None
                        } else {
                            let tab = match stage {
                                ndms_session::DeviceKind::Instrument => {
                                    "ui:browser.tab.instruments"
                                }
                                ndms_session::DeviceKind::Audio => "ui:browser.tab.audio-effects",
                                ndms_session::DeviceKind::Midi => "ui:browser.tab.midi-effects",
                            };
                            self.browser_visible = true;
                            self.browser.reveal_manual_tab(tab);
                            fallback = Some(tab);
                            Some("Add the device named in this step to the selected track first.")
                        }
                    } else {
                        fallback = Some(view_anchor(self.view));
                        Some("First, select a track.")
                    }
                }
                _ => {
                    Some("Follow the instructions above. This control cannot be highlighted here.")
                }
            }
        };
        self.assistant.set_manual_guidance(guidance, fallback);
        self.bring_guide_target_forward(ctx);
        ctx.request_repaint();
    }

    fn bring_guide_target_forward(&mut self, ctx: &Context) {
        let floating = self
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace.editor.is_floating());
        let window = match self.assistant.manual_highlight() {
            Some("ui:mixer") if self.detached => MIXER_WINDOW_ID,
            Some("ui:mixer" | "ui:arrangement" | "ui:session" | "ui:modular") => {
                self.clip_maximized = false;
                return;
            }
            Some(anchor) if anchor.starts_with("ui:browser") => {
                self.clip_maximized = false;
                return;
            }
            Some("ui:clip-editor" | "ui:pattern-editor" | "ui:audio-editor") if floating => {
                CLIP_WINDOW_ID
            }
            Some(anchor)
                if floating
                    && (anchor.starts_with("ui:detail") || anchor.starts_with("ui:device.")) =>
            {
                CLIP_WINDOW_ID
            }
            _ => return,
        };
        ctx.send_viewport_cmd_to(
            ViewportId::from_hash_of(window),
            egui::ViewportCommand::Focus,
        );
    }

    pub(super) fn right_dock(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let recorder_allowed = self.script_recorder_interaction_available();
        let workspace = self.workspace.as_ref().filter(|_| !self.show_welcome);
        // A filled editor folds the main view away. Scripts run only beside it.
        let scripts = self.scripts_visible && workspace.is_some() && !self.clip_maximized;
        let assistant = self.assistant_visible();
        let area = ctx.available_rect();
        if self.modal.is_some()
            || self.operation_modal_active()
            || self.exit_approved
            || area.height() <= SPLITTER_HEIGHT
            || area.width() <= SPLITTER_HEIGHT
        {
            if scripts {
                self.scripts.suspend_interaction();
                surrender_pane_focus(ctx, SCRIPTS);
            }
            if assistant {
                surrender_pane_focus(ctx, ASSISTANT);
            }
            return;
        }
        if self.scripts_visible && !scripts {
            self.scripts.suspend_interaction();
            surrender_pane_focus(ctx, SCRIPTS);
        }
        if !scripts && !assistant {
            return;
        }

        let can_change_custom = self.pending_project_save.is_none()
            && !self.device_editing_blocked()
            && !self.strata_busy();
        let translation = self.settings.preview().translation();
        let tr = |label| translation.text(label);
        let edge = dock::Edge::RightDock { scripts };
        let width = edge.size(
            ctx,
            &mut self.settings.current.dock_sizes.right_dock,
            area.width() * 0.48,
        );
        let mut selected_tool = None;
        let (close_scripts, close_assistant) = egui::SidePanel::right("scripts-assistant-dock")
            .exact_width(width)
            .resizable(false)
            .frame(panel(
                worn_surface(PANEL, self.settings.preview().classic),
                0,
                0,
            ))
            .show(ctx, |ui| {
                let mut scripts_rect = ui.max_rect();
                let mut assistant_rect = scripts_rect;
                if scripts && assistant {
                    let split = dock_split(
                        ui,
                        &mut self.settings.current.dock_sizes.scripts_split,
                        tr("Reset Scripts and Assistant split"),
                    );
                    scripts_rect.max.y = split.top();
                    assistant_rect.min.y = split.bottom();
                }
                let close_scripts = if let Some(workspace) = workspace.filter(|_| scripts) {
                    pane(
                        ui,
                        scripts_rect,
                        SCRIPTS,
                        tr("Scripts"),
                        tr("Close Scripts"),
                        |ui| {
                            if self.recording.capturing() {
                                if recorder_allowed
                                    && let Some(action) =
                                        self.scripts.show_active_recorder(ui, &workspace.session)
                                {
                                    actions.push(Action::Script(action));
                                }
                                return;
                            }
                            show_saved_review(
                                ui,
                                workspace.session.stamp(),
                                &self.playback,
                                can_change_custom,
                                actions,
                            );
                            if let Some(target) = ScriptPanel::show_custom_trust(
                                ui,
                                self.playback.custom_device_reviews(&workspace.session),
                            ) {
                                actions.push(Action::ReviewCustomDevice(
                                    workspace.session.stamp(),
                                    target,
                                ));
                            }
                            let selected_effect = self
                                .device_editor
                                .selected_for_script(workspace)
                                .filter(|&device| {
                                    !self.recording.busy()
                                        && (workspace
                                            .session
                                            .plugin_id(device)
                                            .is_ok_and(|p| p.is_some())
                                            || self
                                                .playback
                                                .reviewed_custom_source(&workspace.session, device)
                                                .is_some())
                                });
                            let mcp_scripting = self.mcp.server.is_some()
                                && self.mcp.toolsets.split(',').any(|group| {
                                    let group = group.trim();
                                    group.eq_ignore_ascii_case("all")
                                        || group.eq_ignore_ascii_case("scripting")
                                });
                            if let Some(action) = self.scripts.show(
                                ui,
                                &workspace.session,
                                mcp_scripting,
                                self.mcp.server.as_ref(),
                                &self.analysis,
                                selected_effect,
                            ) {
                                actions.push(Action::Script(action));
                            }
                        },
                    )
                } else {
                    false
                };
                if assistant {
                    self.assistant.set_manual_language(&translation);
                }
                if assistant && let Some(anchor) = self.assistant.manual_anchor() {
                    let key = anchor_key(ui.ctx(), &self.settings.current, anchor);
                    self.assistant.set_manual_key(key);
                    let step = footer(ui, &mut assistant_rect, |ui| {
                        self.assistant.show_manual_step(ui)
                    });
                    actions.extend(step.map(Action::Assistant));
                }
                let close_assistant = assistant
                    && pane(
                        ui,
                        assistant_rect,
                        ASSISTANT,
                        tr("Assistant"),
                        tr("Close Assistant"),
                        |ui| {
                            if let Some(ws) = workspace.filter(|_| !self.recording.busy()) {
                                selected_tool = self.scripts.assistant_tools(ui, &ws.session);
                            }
                            if let Some(action) = self.assistant.show(
                                ui,
                                workspace.map(|workspace| &workspace.session),
                                self.recording.capturing(),
                                Some((&self.scripts, scripts)),
                            ) {
                                actions.push(Action::Assistant(action));
                            }
                        },
                    );
                edge.show(ui, area, width, tr("Reset Scripts and Assistant width"));
                (close_scripts, close_assistant)
            })
            .inner;
        if let Some(tool) = selected_tool {
            self.review_assistant_tool(ctx, tool);
        }
        if close_scripts {
            self.close_scripts_dock(ctx);
            ctx.request_repaint();
        }
        if close_assistant {
            self.set_assistant_visible(ctx, false);
        }
    }
}

fn dock_split(ui: &Ui, preferred: &mut Option<f32>, label: &str) -> Rect {
    let id = egui::Id::new("scripts-assistant-splitter");
    let area = ui.max_rect();
    let height = area.height() - SPLITTER_HEIGHT;
    let min_ratio = (160.0 / height).clamp(0.2, 0.5);
    if let Some(response) = ui.ctx().read_response(id) {
        if pointer_double_click(&response)
            || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary))
        {
            *preferred = None;
        } else if response.dragged_by(egui::PointerButton::Primary)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            *preferred = Some(
                ((pointer.y - area.top() - SPLITTER_HEIGHT / 2.0) / height)
                    .clamp(min_ratio, 1.0 - min_ratio),
            );
        }
    }
    let top = area.top()
        + height
            * preferred
                .filter(|ratio| ratio.is_finite())
                .unwrap_or(DEFAULT_SPLIT)
                .clamp(min_ratio, 1.0 - min_ratio);
    let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), SPLITTER_HEIGHT));
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(label);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    let stroke = if response.hovered() || response.dragged() || response.has_focus() {
        ui.visuals().widgets.active.fg_stroke
    } else {
        Stroke::new(1.0, LINE)
    };
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
    rect
}

fn pane(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    title: &str,
    close: &str,
    contents: impl FnOnce(&mut Ui),
) -> bool {
    let id = egui::Id::new(id);
    ui.interact(rect, id, Sense::hover());
    let padding = egui::vec2(10.0, 6.0).min(rect.size() * 0.25);
    let mut pane = ui.new_child(
        egui::UiBuilder::new()
            .id(id)
            .max_rect(rect.shrink2(padding)),
    );
    pane.set_clip_rect(ui.clip_rect().intersect(rect));
    if pane
        .horizontal(|ui| {
            ui.label(strong(title, 15.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let response = ui.add(quiet_button("×")).on_hover_text(close);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), close)
                });
                response.clicked()
            })
            .inner
        })
        .inner
    {
        return true;
    }
    pane.separator();
    if pane.available_height() > 0.0 {
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .min_scrolled_width(0.0)
            .min_scrolled_height(0.0)
            .show(&mut pane, contents);
    }
    false
}

/// Takes a strip off the bottom of a pane, as tall as its contents but at most half of the pane.
fn footer<R>(ui: &mut Ui, pane: &mut Rect, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let id = egui::Id::new("assistant-footer");
    let known = ui.data(|data| data.get_temp::<f32>(id));
    let height = known.unwrap_or(f32::INFINITY).min(pane.height() * 0.5);
    let rect = pane.with_min_y(pane.bottom() - height);
    pane.max.y = rect.top();
    let mut strip = ui.new_child(
        egui::UiBuilder::new()
            .id(id)
            .max_rect(rect.shrink2(egui::vec2(10.0, 0.0))),
    );
    let output = egui::ScrollArea::vertical()
        .min_scrolled_height(0.0)
        .show(&mut strip, contents);
    if known != Some(output.content_size.y) {
        ui.data_mut(|data| data.insert_temp(id, output.content_size.y));
        ui.ctx().request_repaint();
    }
    output.inner
}

fn surrender_pane_focus(ctx: &Context, pane: &str) {
    if let Some(focused) = ctx.memory(|memory| memory.focused())
        && let Some(response) = ctx.read_response(focused)
        && response.layer_id == egui::LayerId::background()
        && response.interact_rect.is_positive()
        && ctx
            .read_response(egui::Id::new(pane))
            .is_some_and(|bounds| bounds.rect.contains(response.interact_rect.center()))
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
}

#[cfg(test)]
#[path = "right_dock_tests.rs"]
mod tests;
