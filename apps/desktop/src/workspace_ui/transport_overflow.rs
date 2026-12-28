// SPDX-License-Identifier: AGPL-3.0-only
// Overflow behavior follows Nota's MainWindow.TransportOverflow.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use egui::containers::menu::{MenuButton, MenuConfig};

const OVERFLOW_ID: &str = "transport-overflow-popup";

pub(crate) fn is_open(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new(OVERFLOW_ID)))
        .is_some_and(|id| egui::Popup::is_id_open(ctx, id))
}

#[derive(Clone, Copy)]
pub(super) struct Fit {
    pub compact: bool,
    pub split_primary: bool,
    pub mixer_fits: bool,
    pub blocked: bool,
}

impl Desktop {
    pub(super) fn transport_overflow(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        fit: Fit,
        reveal_mixer: &mut bool,
    ) {
        let language = self.settings.preview().language;
        let tr = |label| language.text(label);
        let label = tr("More transport controls");
        let scale = self.settings.current.appearance.scale;
        let (button, _) = ui
            .add_enabled_ui(!self.settings.is_open() && self.modal.is_none(), |ui| {
                MenuButton::new("⋯")
                    .config(
                        MenuConfig::new()
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                    )
                    .ui(ui, |ui| {
                        if fit.compact {
                            egui::ScrollArea::vertical()
                                .max_height((ui.ctx().content_rect().height() - 90.0).max(40.0))
                                .show(ui, |ui| self.shed_transport(ui, actions, fit, reveal_mixer));
                            ui.separator();
                        }
                        let caption = format!("{} {scale}%", tr("Interface scale"));
                        let entry = ui.menu_button(&caption, |ui| {
                            for percent in SCALES {
                                if ui.radio(percent == scale, format!("{percent}%")).clicked() {
                                    self.settings.current.appearance.scale = percent;
                                    ui.ctx().set_zoom_factor(f32::from(percent) / 100.0);
                                    ui.close();
                                }
                            }
                        });
                        entry.response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &caption)
                        });
                    })
            })
            .inner;
        let popup_id = egui::Popup::menu(&button).get_id();
        ui.data_mut(|data| data.insert_temp(egui::Id::new(OVERFLOW_ID), popup_id));
        if !button.enabled() {
            egui::Popup::close_id(ui.ctx(), popup_id);
        }
        let button = project_focus(ui, button.on_hover_text(label));
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label)
        });
        if fit.compact {
            ui.painter()
                .circle_filled(button.rect.right_top() + vec2(-2.0, 2.0), 2.5, AMBER);
        }
    }

    fn shed_transport(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        fit: Fit,
        reveal_mixer: &mut bool,
    ) {
        let ctx = ui.ctx().clone();
        let workspace = self.workspace.as_ref().unwrap();
        let language = self.settings.preview().language;
        let tr = |label| language.text(label);
        let stamp = workspace.session.stamp();

        if let Some(command) = workspace.arrangement.loop_control(
            ui,
            &workspace.session,
            &workspace.song,
            &self.settings.current,
            !fit.blocked,
        ) {
            actions.push(Action::PanelCommands(stamp, vec![command]));
            ui.close();
        }
        let replacing = self.recording.loop_record_replace();
        let mode = tr(if replacing { "Replace" } else { "Overdub" });
        ui.menu_button(
            format!("{} · {mode}", tr("MIDI loop recording mode")),
            |ui| {
                for replace in [false, true] {
                    if ui
                        .radio(
                            replace == replacing,
                            tr(if replace { "Replace" } else { "Overdub" }),
                        )
                        .clicked()
                    {
                        actions.push(Action::Recording(
                            crate::record::RecordingAction::SetLoopMode { replace },
                        ));
                        ui.close();
                    }
                }
            },
        );

        let time = ctx.input(|input| input.time);
        let taps = if self.tap_tempo_until > time {
            self.tap_tempo.count()
        } else {
            0
        };
        if tap_tempo_button(ui, self.can_tap_tempo(), taps, language) {
            actions.push(Action::TapTempo(time));
        }

        const SIGNATURES: [(u32, u32); 8] = [
            (2, 4),
            (3, 4),
            (4, 4),
            (5, 4),
            (6, 8),
            (7, 8),
            (9, 8),
            (12, 8),
        ];
        let clock = transport_readouts::Clock::read(workspace, &self.playback);
        let current = (clock.meter.numerator, clock.meter.denominator);
        let caption = format!("{} · {}/{}", tr("Time signature"), current.0, current.1);
        ui.add_enabled_ui(!fit.blocked && !clock.meter_locked, |ui| {
            let entry = ui.menu_button(&caption, |ui| {
                for (numerator, denominator) in (!SIGNATURES.contains(&current)
                    && u8::try_from(current.0).is_ok()
                    && u8::try_from(current.1).is_ok())
                .then_some(current)
                .into_iter()
                .chain(SIGNATURES)
                {
                    if ui
                        .radio(
                            (numerator, denominator) == current,
                            format!("{numerator}/{denominator}"),
                        )
                        .clicked()
                    {
                        actions.push(Action::PanelCommands(
                            stamp,
                            vec![Command::SetTimeSignature {
                                numerator: numerator as u8,
                                denominator: denominator as u8,
                            }],
                        ));
                        ui.close();
                    }
                }
            });
            entry.response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    entry.response.enabled(),
                    &caption,
                )
            });
        })
        .response
        .on_disabled_hover_text(tr("The time signature track controls this meter."));

        let key = workspace.session.document().project_key();
        let caption = format!(
            "{} · {}",
            tr("Project key"),
            key.map_or("—", ndms_project::ProjectKey::short)
        );
        ui.add_enabled_ui(!fit.blocked, |ui| {
            let entry = ui.menu_button(&caption, |ui| {
                let id = ui.id().with(stamp.generation);
                let mut minor = key.map_or_else(
                    || {
                        ui.data(|data| data.get_temp::<bool>(id))
                            .unwrap_or_default()
                    },
                    ndms_project::ProjectKey::is_minor,
                );
                project_key::pick(ui, &workspace.session, language, &mut minor, actions);
                ui.data_mut(|data| data.insert_temp(id, minor));
            });
            entry.response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    entry.response.enabled(),
                    &caption,
                )
            });
        });

        ui.menu_button(tr("Grid"), |ui| {
            self.settings.current.arrangement_grid.menu(ui, false)
        });
        let snap = &mut self.settings.current.arrangement_grid.snap;
        if ui.checkbox(snap, tr("Snap to grid")).changed() {
            ui.close();
        }
        let suspended = workspace.arrangement.follow_suspended();
        let mut following = workspace.arrangement.follow && !suspended;
        if ui
            .checkbox(
                &mut following,
                tr(if suspended { "Follow paused" } else { "Follow" }),
            )
            .changed()
        {
            actions.push(Action::ToggleFollowPlayhead);
            ui.close();
        }
        let mut automation = workspace.arrangement.automation_mode;
        if ui.checkbox(&mut automation, tr("Automation")).changed() {
            actions.push(Action::ToggleAutomationMode);
            ui.close();
        }
        let mut armed = self.tempo_recording.armed;
        if ui
            .add_enabled(
                !fit.blocked,
                egui::Checkbox::new(&mut armed, tr("Automation Record")),
            )
            .changed()
        {
            actions.push(Action::ToggleTempoRecording);
            ui.close();
        }
        if workspace.session.has_automation_overrides() {
            menu(
                ui,
                tr("Re-enable automation"),
                "",
                true,
                Action::ReenableAutomation,
                actions,
            );
        }

        let mut mixer_visible =
            self.show_mixer && (self.detached || !self.clip_maximized && fit.mixer_fits);
        if ui.checkbox(&mut mixer_visible, tr("Mixer")).changed() {
            self.show_mixer = mixer_visible;
            if !self.detached && mixer_visible {
                self.clip_maximized = false;
                *reveal_mixer = !fit.mixer_fits;
            }
            ctx.request_repaint();
            ui.close();
        }
        let mut inspector_visible = self.show_inspector && !self.clip_maximized;
        if ui
            .checkbox(&mut inspector_visible, tr("Inspector"))
            .changed()
        {
            self.show_inspector = inspector_visible;
            self.clip_maximized = false;
            ctx.request_repaint();
            ui.close();
        }

        if ui.button(tr("MIDI Learn")).clicked() {
            self.browser.reveal_manual_tab("ui:browser.tab.midi-map");
            self.browser_visible = true;
            self.clip_maximized = false;
            ctx.request_repaint();
            ui.close();
        }
        menu(
            ui,
            tr("Remote Control…"),
            "",
            true,
            Action::OpenRemote,
            actions,
        );
        if fit.split_primary {
            self.playback.dsp_meter(ui, language);
        }
        ui.add_enabled_ui(!fit.blocked, |ui| {
            ui.push_id(("master-volume", stamp.generation, stamp.revision), |ui| {
                let original = workspace.session.document().manifest()["transport"]["masterVolume"]
                    .as_f64()
                    .unwrap_or(1.0);
                let key = ui.id().with("volume");
                let mut volume = ui
                    .data(|data| data.get_temp::<f64>(key))
                    .unwrap_or(original);
                let fader = ui.add(
                    egui::Slider::new(&mut volume, 0.0..=ndms_engine::MAX_MASTER_VOLUME)
                        .text(tr("Master"))
                        .trailing_fill(true)
                        .fixed_decimals(2),
                );
                if ctx.input(|input| input.key_pressed(Key::Escape)) {
                    ui.data_mut(|data| data.remove::<f64>(key));
                } else if let Some(volume) =
                    mixer::finish_gesture(ui, key, original, volume, &fader)
                {
                    actions.push(Action::PanelCommands(
                        stamp,
                        vec![Command::SetMasterVolume { volume }],
                    ));
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr("Beat"));
                if let Some(beat) = mixer::number(
                    ui,
                    self.playback.beat + 1.0,
                    1.0..=1.0e9,
                    0.1,
                    2,
                    "Playhead beat",
                ) {
                    actions.push(Action::Seek(beat - 1.0));
                }
            });
        });
        let writing = self.parameter_recording_pending();
        menu(
            ui,
            tr("Undo"),
            &self.settings.current.label(&ctx, Shortcut::Undo),
            writing || workspace.session.can_undo(),
            Action::Undo,
            actions,
        );
        menu(
            ui,
            tr("Redo"),
            &self.settings.current.label(&ctx, Shortcut::Redo),
            !writing && workspace.session.can_redo(),
            Action::Redo,
            actions,
        );
    }
}
