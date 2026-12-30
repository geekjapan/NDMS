// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;

pub(super) struct Dialog {
    target: Target,
    plugin_name: String,
    action: Action,
}

enum Action {
    Reading(Receiver<Result<PluginState, String>>),
    Save {
        name: String,
        state: PluginState,
        error: Option<String>,
    },
    Load,
}

impl PluginInspector {
    pub(super) fn preset_controls(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        card: Card<'_>,
        plugin: PluginId,
    ) {
        let editor = self.editor.as_ref();
        let pending = self
            .pending_open
            .as_ref()
            .is_some_and(|(target, _)| target.device == card.id);
        let can_save = editor.map_or_else(
            || card.value["state"].is_string(),
            |editor| editor.parameters_enabled() && !editor.parameters.has_held_midi(),
        );
        let loaded = card.value["preset"]["name"]
            .as_str()
            .filter(|name| !name.is_empty());
        if let Some(name) = loaded {
            ui.label(theme::secondary(format!("Preset · {name}")));
        }
        let (save, load) = ui
            .horizontal_wrapped(|ui| {
                let save = ui
                    .add_enabled(!pending && can_save, egui::Button::new(loc("Save preset")))
                    .on_disabled_hover_text(
                        "Load plug-in parameters first or wait for the current edit to finish.",
                    )
                    .clicked();
                // PluginEditorWindow.axaml.cs keeps its window while a preset replaces the sound.
                let can_load = editor.is_none_or(ActiveEditor::takes_settings);
                let load = ui
                    .add_enabled(!pending && can_load, egui::Button::new("Load preset"))
                    .on_disabled_hover_text("Plug-in is busy. Try again.")
                    .clicked();
                (save, load)
            })
            .inner;
        if !save && !load {
            return;
        }
        self.notice = None;
        let start = || -> Result<Dialog, String> {
            let target = Target::from_card(
                session,
                track,
                card,
                plugin,
                self.binaries.approved(plugin).cloned(),
            )?;
            let plugin_name = self
                .browser_catalog(session.stamp().generation)
                .into_iter()
                .find(|item| item.id == plugin)
                .map(|item| item.name)
                .or_else(|| card.value["pluginName"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "Plug-in".into());
            let action = if load {
                Action::Load
            } else if let Some(editor) = editor {
                if !editor
                    .target
                    .matches(session, &self.binaries, &self.rack_approved)
                {
                    return Err("The open editor no longer matches this plug-in.".into());
                }
                let (send, reply) = mpsc::sync_channel(1);
                editor
                    .request
                    .try_send(HostCommand::ReadPreset(send))
                    .map_err(|_| "Plug-in is busy. Try again.")?;
                Action::Reading(reply)
            } else {
                let state = target
                    .initial_state(session.document())?
                    .ok_or("No plug-in state is saved.")?;
                Action::Save {
                    name: loaded.unwrap_or(&plugin_name).to_owned(),
                    state,
                    error: None,
                }
            };
            Ok(Dialog {
                target,
                plugin_name,
                action,
            })
        };
        match start() {
            Ok(dialog) => self.preset = Some(dialog),
            Err(error) => self.notice = Some((card.id, error)),
        }
        ui.ctx().request_repaint();
    }
}

impl crate::Desktop {
    pub(crate) fn poll_plugin_preset(&mut self, ctx: &Context) {
        if self.device_editing_blocked() || self.pending_project_save.is_some() {
            return;
        }
        let inspector = &mut self.device_editor.plugins;
        let Some(mut dialog) = inspector.preset.take() else {
            return;
        };
        let device = dialog.target.device;
        let Some(session) = self.workspace.as_ref().map(|w| &w.session) else {
            return;
        };
        let loading = matches!(dialog.action, Action::Load);
        // A movement in the open editor can still reach the project while this list shows.
        if loading && let Some(editor) = inspector.editor_of(device) {
            dialog.target = editor.target.clone();
        }
        let target = &dialog.target;
        if !target.matches(session, &inspector.binaries, &inspector.rack_approved)
            || (loading
                && (inspector
                    .editor_on(device)
                    .is_some_and(|editor| !editor.takes_settings())
                    || inspector
                        .pending_open
                        .as_ref()
                        .is_some_and(|(t, _)| t.device == device)))
        {
            self.status("The plug-in or its saved settings changed. Preset action cancelled.");
            return;
        }
        let (index, node) = session
            .hosted_device(target.track, device, target.plugin)
            .expect("validated insert");
        let stage = if index.is_some() {
            DeviceKind::Audio
        } else {
            DeviceKind::Instrument
        };
        if let Action::Reading(reply) = &dialog.action {
            match reply.try_recv() {
                Ok(Ok(state)) if state.plugin_id() == target.plugin => {
                    let name = node["preset"]["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .unwrap_or(&dialog.plugin_name)
                        .to_owned();
                    dialog.action = Action::Save {
                        name,
                        state,
                        error: None,
                    };
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(POLL),
                Ok(Err(error)) => {
                    inspector.notice = Some((device, error));
                    return;
                }
                _ => {
                    inspector.notice =
                        Some((device, "Could not read this plug-in's state.".into()));
                    return;
                }
            }
        }
        // The last movement becomes an edit of its own, so Undo returns to it.
        let can_load = !inspector.live.moved(device);
        if loading && !can_load {
            ctx.request_repaint_after(POLL);
        }
        let mut command = None;
        let mut saved = false;
        let modal = egui::Modal::new("hosted-preset".into()).show(ctx, |ui| {
            ui.set_width(300.);
            ui.heading(&dialog.plugin_name);
            match &mut dialog.action {
                Action::Reading(_) => {
                    ui.spinner();
                    ui.label(loc("Reading plug-in settings…"));
                }
                Action::Save { name, state, error } => {
                    ui.label(loc("Preset name"));
                    ui.add(egui::TextEdit::singleline(name).char_limit(120));
                    ui.label(theme::secondary(
                        loc("Plug-in settings may include file paths. This preset stays on this device."),
                    ));
                    let save = theme::primary_button("Save to Presets");
                    if ui.add_enabled(!name.trim().is_empty(), save).clicked() {
                        match self.browser.save_plugin_preset(
                            name,
                            stage,
                            dialog.plugin_name.clone(),
                            state.clone(),
                        ) {
                            Ok(()) => saved = true,
                            Err(reason) => *error = Some(reason),
                        }
                    }
                    if let Some(reason) = error {
                        ui.colored_label(theme::role("Warning"), reason.as_str());
                        if self.browser.has_preset(name) {
                            ui.label(loc("The preset with this name would move to Preset Trash."));
                            if ui.button(loc("Replace preset")).clicked() {
                                match self.browser.replace_with_plugin_preset(
                                    name,
                                    stage,
                                    dialog.plugin_name.clone(),
                                    state.clone(),
                                ) {
                                    Ok(()) => saved = true,
                                    Err(reason) => *error = Some(reason),
                                }
                            }
                        }
                    }
                }
                Action::Load => {
                    ui.label(loc("Choose a preset to replace this sound."));
                    egui::ScrollArea::vertical().max_height(250.).show(ui, |ui| {
                        let mut presets = self.browser.plugin_presets(target.plugin, stage).peekable();
                        if presets.peek().is_none() {
                            ui.label(theme::secondary("No presets for this plug-in yet."));
                        }
                        for (name, state) in presets {
                            let load = egui::Button::new(format!("Load {name}"));
                            if ui.add_enabled(can_load, load).clicked() {
                                command = Some(Command::ApplyHostedPreset {
                                    track: target.track,
                                    index,
                                    existing: Some(device),
                                    plugin_id: target.plugin,
                                    plugin_name: dialog.plugin_name.clone(),
                                    preset_name: name.to_owned(),
                                    bytes: state.as_bytes().to_vec(),
                                });
                            }
                        }
                    });
                }
            }
            ui.button(loc("Cancel")).clicked()
        });
        if saved {
            inspector.notice = Some((device, "Preset saved.".into()));
        } else if let Some(command) = command {
            if self.edit_device_commands(ctx, Some(session.stamp()), &[command], true) {
                self.device_editor.plugins.notice = Some((device, "Preset loaded.".into()));
            }
        } else if !modal.inner && !modal.should_close() {
            inspector.preset = Some(dialog);
        }
    }
}
