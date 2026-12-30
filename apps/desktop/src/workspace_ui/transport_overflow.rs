// SPDX-License-Identifier: AGPL-3.0-only
// Overflow behavior follows Nota's MainWindow.TransportOverflow.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::{midi_monitor::marks, settings::Translation};
use egui::containers::menu::{MenuButton, MenuConfig};
use std::sync::Arc;

const OVERFLOW_ID: &str = "transport-overflow-popup";

pub(crate) fn is_open(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new(OVERFLOW_ID)))
        .is_some_and(|id| egui::Popup::is_id_open(ctx, id))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Part {
    Loop,
    LoopRecord,
    Tap,
    TimeSignature,
    Key,
    Grid,
    Follow,
    Snap,
    Automation,
    Mixer,
    MidiLearn,
    Controller,
    Remote,
    Dsp,
    Master,
    AutomationRecord,
    Beat,
    Inspector,
    History,
}

use Part::*;

impl Part {
    fn manual_anchor(self) -> Option<&'static str> {
        Some(match self {
            Loop => "ui:transport.loop",
            Tap => "ui:transport.tap",
            Key => "ui:transport.key",
            Grid => "ui:transport.grid",
            Follow => "ui:transport.follow",
            Snap => "ui:transport.snap",
            MidiLearn => "ui:transport.midi-learn",
            Remote => "ui:transport.remote",
            Automation => "ui:transport.automation",
            TimeSignature => "ui:transport.time-signature",
            Mixer => "ui:transport.mixer",
            _ => return None,
        })
    }
}

const BAR_ORDER: [Part; 19] = [
    Loop,
    LoopRecord,
    Tap,
    History,
    TimeSignature,
    Key,
    Grid,
    Follow,
    Snap,
    Automation,
    Mixer,
    MidiLearn,
    Controller,
    Remote,
    Dsp,
    Master,
    AutomationRecord,
    Beat,
    Inspector,
];

const SHED_ORDER: [Part; BAR_ORDER.len()] = [
    Inspector,
    Beat,
    AutomationRecord,
    Tap,
    Key,
    Controller,
    Remote,
    Follow,
    Automation,
    Mixer,
    TimeSignature,
    MidiLearn,
    Grid,
    Snap,
    History,
    LoopRecord,
    Loop,
    Master,
    Dsp,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Group {
    Primary,
    Secondary,
    Optional(Part),
}

const QUICK_WIDTH: f32 = 32.0;
const ROW_HEIGHT: f32 = 42.0;
const ROW_GAP: f32 = 2.0;

pub(super) struct Fit {
    rows: [Vec<(Group, f32)>; 2],
    hidden: Vec<Part>,
    remote_label: bool,
    gap: f32,
    quick_width: f32,
    short_reenable: bool,
}

impl Fit {
    fn hidden(&self) -> impl Iterator<Item = Part> + '_ {
        BAR_ORDER
            .into_iter()
            .filter(|part| self.hidden.contains(part))
    }

    pub(super) fn height(&self) -> f32 {
        if self.rows[1].is_empty() {
            68.0
        } else {
            ROW_HEIGHT * 2.0 + ROW_GAP
        }
    }
}

pub(super) struct Bar<'a> {
    pub app: &'a mut Desktop,
    pub clock: transport_readouts::Clock,
    /// Whether the project may not be edited.
    pub blocked: bool,
    /// Whether the clock may not be moved. Every recording holds it.
    pub transport_blocked: bool,
    /// A take that follows the project tempo leaves its field open.
    pub tempo_blocked: bool,
    pub collapsed: bool,
    pub overrides: usize,
    pub now: f64,
    pub mixer_fits: bool,
    pub reveal_mixer: bool,
    pub readout: Option<Arc<marks::Readout>>,
}

impl Bar<'_> {
    pub(super) fn fit(&self, ctx: &Context, width: f32) -> Fit {
        let style = ctx.style();
        let short_reenable = width < 960.0;
        let gap = if short_reenable {
            4.0
        } else {
            style.spacing.item_spacing.x
        };
        let measure_id = egui::Id::new("transport-measurement");
        let measure =
            ctx.data_mut(|data| data.get_temp_mut_or_default::<Context>(measure_id).clone());
        measure.set_style(style);
        sync_measure_fonts(ctx, &measure, measure_id.with("fonts"));
        measure.set_pixels_per_point(ctx.pixels_per_point());
        let mut part_widths = [0.0; BAR_ORDER.len()];
        let mut essential = [0.0; 2];
        let mut narrow_remote = 0.0;
        let mut quick_width = QUICK_WIDTH;
        let _ = measure.run(egui::RawInput::default(), |ctx| {
            // A separate context keeps measurement widgets and focus out of the live tree.
            let mut ui = Ui::new(
                ctx.clone(),
                measure_id,
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        pos2(0.0, 0.0),
                        vec2(4096.0, ROW_HEIGHT),
                    ))
                    .layout(Layout::left_to_right(Align::Center))
                    .invisible(),
            );
            ui.spacing_mut().item_spacing.x = gap;
            let mut width_of = |group, remote_label| {
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt((group, remote_label)));
                self.measure_group(&mut child, group, remote_label);
                child.min_rect().width().ceil()
            };
            essential[0] = width_of(Group::Primary, true);
            essential[1] = width_of(Group::Secondary, true);
            for (width, part) in part_widths.iter_mut().zip(BAR_ORDER) {
                *width = width_of(Group::Optional(part), true);
            }
            narrow_remote = width_of(Group::Optional(Remote), false);
            if self.overrides > 0 {
                reenable_automation_button(
                    &mut ui,
                    self.app
                        .settings
                        .preview()
                        .translation()
                        .text("Re-enable automation"),
                    self.overrides,
                    short_reenable,
                    false,
                );
                quick_width += ui.min_rect().width().ceil() + gap;
            }
        });

        let limits = [(width - quick_width - gap).max(0.0), width];
        let width_with = |widths: &[(Group, f32)]| {
            widths.iter().map(|(_, width)| width).sum::<f32>()
                + gap * widths.len().saturating_sub(1) as f32
        };
        let mut shed_order = SHED_ORDER;
        if width < 800.0 {
            let history = shed_order.iter().position(|part| *part == History).unwrap();
            shed_order[..=history].rotate_right(1);
        }
        if self.app.tempo_recording.armed {
            let auto = shed_order
                .iter()
                .position(|part| *part == AutomationRecord)
                .unwrap();
            shed_order[auto..].rotate_left(1);
        }
        let absent = self.readout.is_none().then_some(Controller);
        let mut remote_label = true;
        let mut shed = 0;
        let rows = loop {
            let mut rows = [vec![(Group::Primary, essential[0])], Vec::new()];
            let mut row = usize::from(essential[0] + gap + essential[1] > limits[0]);
            rows[row].push((Group::Secondary, essential[1]));
            let mut fits = true;
            for (part, width) in BAR_ORDER.into_iter().zip(part_widths) {
                if absent == Some(part) || shed_order[..shed].contains(&part) {
                    continue;
                }
                if width_with(&rows[row]) + gap + width > limits[row] {
                    if row == 1 {
                        fits = false;
                        break;
                    }
                    row += 1;
                }
                rows[row].push((Group::Optional(part), width));
            }
            if fits || shed == shed_order.len() {
                break rows;
            }
            if remote_label {
                remote_label = false;
                let remote = BAR_ORDER.iter().position(|part| *part == Remote).unwrap();
                part_widths[remote] = narrow_remote;
            } else {
                shed += 1;
            }
        };
        Fit {
            rows,
            hidden: shed_order[..shed]
                .iter()
                .copied()
                .filter(|part| absent != Some(*part))
                .collect(),
            remote_label,
            gap,
            quick_width,
            short_reenable,
        }
    }

    fn measure_group(&self, ui: &mut Ui, group: Group, remote_label: bool) {
        let app = &*self.app;
        let workspace = app.workspace.as_ref().unwrap();
        let preferences = &app.settings.current;
        let language = app.settings.preview().ui_language();
        let translation = self.app.settings.preview().translation();
        let tr = |label| translation.text(label);
        let stamp = workspace.session.stamp();
        match group {
            Group::Primary => {
                if self.collapsed {
                    ui.add(quiet_button("").min_size(vec2(38.0, 34.0)));
                }
                let mut show_time = preferences.transport_show_time;
                app.transport_primary(ui, &self.clock, &mut show_time, &mut Vec::new());
            }
            Group::Secondary => {
                app.transport_secondary(ui, &self.clock, true, &mut Vec::new());
                metronome::transport_buttons(ui, workspace, language, preferences, (true, true));
            }
            Group::Optional(Loop) => {
                workspace.arrangement.loop_control(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    preferences,
                    false,
                    false,
                );
            }
            Group::Optional(LoopRecord) => {
                ui.menu_button(loop_record_mode(app, &translation), |_| {});
            }
            Group::Optional(Tap) => {
                tap_tempo_button(ui, false, 0, &translation, None);
            }
            Group::Optional(TimeSignature) => {
                self.meter_well(ui, language, stamp);
            }
            Group::Optional(Key) => {
                project_key::show(ui, &workspace.session, &translation, true, &mut Vec::new());
            }
            Group::Optional(Grid) => {
                ui.menu_button(tr("Grid"), |_| {});
            }
            Group::Optional(Follow) => {
                ui.checkbox(&mut false, follow_label(workspace, &translation));
            }
            Group::Optional(Snap) => {
                ui.checkbox(&mut false, tr("Snap"));
            }
            Group::Optional(Automation) => {
                ui.checkbox(&mut false, tr("Automation"));
            }
            Group::Optional(Mixer) => {
                ui.checkbox(&mut false, tr("Mixer"));
            }
            Group::Optional(MidiLearn) => {
                let _ = ui.button(tr("MIDI Learn"));
            }
            Group::Optional(Controller) => {
                if let Some(readout) = &self.readout {
                    marks::chip_button(ui, &readout.text(&translation), |_| {});
                }
            }
            Group::Optional(Remote) => {
                let _ = ui.add(remote_button(
                    &translation,
                    false,
                    remote_label,
                    self.app.remote.phones(),
                ));
            }
            Group::Optional(Dsp) => {
                ui.add(app.playback.dsp_meter_button());
            }
            Group::Optional(Master) => {
                let mut volume = master_volume(workspace);
                master_fader(ui, &mut volume, &translation, false);
            }
            Group::Optional(AutomationRecord) => {
                automation_record(ui, app, &translation, false, false);
            }
            Group::Optional(Beat) => {
                self.beat_control(ui, &translation);
            }
            Group::Optional(Inspector) => {
                ui.checkbox(&mut false, tr("Inspector"));
            }
            Group::Optional(History) => {
                history_button(ui, "↶", tr("Undo"), "", false);
                history_button(ui, "↷", tr("Redo"), "", false);
            }
        }
    }

    fn group(&mut self, ui: &mut Ui, group: Group, remote_label: bool, actions: &mut Vec<Action>) {
        match group {
            Group::Primary => {
                if self.collapsed {
                    self.app.menu_key(ui, actions);
                }
                let mut show_time = self.app.settings.current.transport_show_time;
                self.app
                    .transport_primary(ui, &self.clock, &mut show_time, actions);
                self.app.settings.current.transport_show_time = show_time;
            }
            Group::Secondary => {
                self.app
                    .transport_secondary(ui, &self.clock, self.tempo_blocked, actions);
                self.app.metronome.show(
                    ui,
                    self.app.workspace.as_ref().unwrap(),
                    &mut self.app.playback,
                    &mut self.app.settings,
                    (
                        self.blocked,
                        (!self.transport_blocked).then_some(&mut self.app.recording),
                    ),
                    actions,
                );
                self.app
                    .recording
                    .restore_count_in(&self.app.settings.current);
            }
            Group::Optional(part) => self.part(ui, part, false, remote_label, actions),
        }
    }

    fn meter_well(
        &self,
        ui: &mut Ui,
        language: Language,
        stamp: ndms_session::Stamp,
    ) -> Option<Command> {
        let mut command = None;
        well(ui, |ui| {
            let field = ui.add_enabled_ui(!self.blocked, |ui| {
                transport_readouts::meter(
                    ui,
                    self.clock.meter,
                    stamp,
                    self.clock.meter_locked,
                    language,
                )
            });
            crate::connections::assistant_manual::outline(
                ui,
                &field.response,
                "ui:transport.time-signature",
            );
            command = field.inner;
        });
        command
    }

    fn beat_control(&self, ui: &mut Ui, translation: &Translation) -> Option<f64> {
        ui.add_enabled_ui(!self.transport_blocked, |ui| {
            ui.horizontal(|ui| {
                ui.label(translation.text("Beat"));
                mixer::number(
                    ui,
                    self.app.playback.beat + 1.0,
                    1.0..=1.0e9,
                    0.1,
                    2,
                    "Playhead beat",
                )
            })
            .inner
        })
        .inner
    }

    fn mixer_visible(&self) -> bool {
        self.app.show_mixer && (self.app.detached || !self.app.clip_maximized && self.mixer_fits)
    }

    pub(super) fn show(&mut self, ui: &mut Ui, fit: Fit, actions: &mut Vec<Action>) {
        if !self.mixer_visible() {
            crate::connections::assistant_manual::redirect(
                ui.ctx(),
                "ui:mixer",
                "ui:transport.mixer",
            );
        }
        let rect = ui.available_rect_before_wrap();
        let row_height = if fit.rows[1].is_empty() {
            fit.height()
        } else {
            ROW_HEIGHT
        };
        let quick = Rect::from_min_size(
            pos2(rect.right() - fit.quick_width, rect.top()),
            vec2(fit.quick_width, row_height),
        );
        ui.spacing_mut().item_spacing.x = fit.gap;
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("transport-quick")
                .max_rect(quick)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                self.overflow(ui, &fit, actions);
                if self.overrides > 0
                    && reenable_automation_button(
                        ui,
                        self.app
                            .settings
                            .preview()
                            .translation()
                            .text("Re-enable automation"),
                        self.overrides,
                        fit.short_reenable,
                        !self.blocked,
                    )
                {
                    actions.push(Action::ReenableAutomation);
                }
            },
        );
        for (row, groups) in fit.rows.iter().enumerate() {
            let mut x = rect.left();
            let y = rect.top() + row as f32 * (ROW_HEIGHT + ROW_GAP);
            for &(group, width) in groups {
                let slot = Rect::from_min_size(pos2(x, y), vec2(width, row_height));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id(("transport-group", group))
                        .max_rect(slot)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                child.set_clip_rect(ui.clip_rect().intersect(slot.expand(1.0)));
                self.group(&mut child, group, fit.remote_label, actions);
                if let Group::Optional(part) = group
                    && !matches!(part, Automation | TimeSignature | Mixer)
                    && let Some(anchor) = part.manual_anchor()
                {
                    crate::connections::assistant_manual::outline_rect(
                        &child,
                        child.min_rect(),
                        anchor,
                    );
                }
                x += width + fit.gap;
            }
        }
    }

    fn overflow(&mut self, ui: &mut Ui, fit: &Fit, actions: &mut Vec<Action>) {
        let translation = self.app.settings.preview().translation();
        let tr = |label| translation.text(label);
        let label = tr("More transport controls");
        let scale = self.app.settings.current.appearance.scale;
        let was_open = is_open(ui.ctx());
        let (button, _) = ui
            .add_enabled_ui(
                !self.app.settings.is_open() && self.app.modal.is_none(),
                |ui| {
                    MenuButton::new("⋯")
                        .config(
                            MenuConfig::new()
                                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                        )
                        .ui(ui, |ui| {
                            if !fit.hidden.is_empty() {
                                let room = (ui.ctx().content_rect().height() - 90.0).max(40.0);
                                // A new popup offers 400 points. Without a minimum the menu keeps
                                // that height and hides its last rows on a tall screen.
                                egui::ScrollArea::vertical()
                                    .max_height(room)
                                    .min_scrolled_height(room)
                                    .show(ui, |ui| {
                                        for part in fit.hidden() {
                                            let row = ui.push_id(part, |ui| {
                                                self.part(ui, part, true, true, actions)
                                            });
                                            if let Some(anchor) = part.manual_anchor() {
                                                crate::connections::assistant_manual::outline(
                                                    ui,
                                                    &row.response,
                                                    anchor,
                                                );
                                            }
                                        }
                                    });
                                ui.separator();
                            }
                            let caption = format!("{} {scale}%", tr("Interface scale"));
                            let entry = ui.menu_button(&caption, |ui| {
                                for percent in SCALES {
                                    if ui.radio(percent == scale, format!("{percent}%")).clicked() {
                                        self.app.settings.current.appearance.scale = percent;
                                        ui.ctx().set_zoom_factor(f32::from(percent) / 100.0);
                                        ui.close();
                                    }
                                }
                            });
                            entry.response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &caption)
                            });
                        })
                },
            )
            .inner;
        let popup_id = egui::Popup::menu(&button).get_id();
        if !egui::Popup::is_id_open(ui.ctx(), popup_id) {
            for anchor in fit.hidden().filter_map(Part::manual_anchor) {
                crate::connections::assistant_manual::outline(ui, &button, anchor);
            }
        }
        ui.data_mut(|data| data.insert_temp(egui::Id::new(OVERFLOW_ID), popup_id));
        if !button.enabled() {
            egui::Popup::close_id(ui.ctx(), popup_id);
        } else if was_open
            && !egui::Popup::is_id_open(ui.ctx(), popup_id)
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
        {
            button.request_focus();
        }
        let button = project_focus(ui, button.on_hover_text(label));
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label)
        });
        // Like Nota, mark label-only compaction even though Remote stays on the bar.
        if !fit.hidden.is_empty() || !fit.remote_label {
            ui.painter().circle_filled(
                button.rect.right_top() + vec2(-2.0, 2.0),
                2.5,
                color(AMBER),
            );
        }
    }

    fn part(
        &mut self,
        ui: &mut Ui,
        part: Part,
        menu_item: bool,
        remote_label: bool,
        actions: &mut Vec<Action>,
    ) {
        let ctx = ui.ctx().clone();
        let workspace = self.app.workspace.as_ref().unwrap();
        let language = self.app.settings.preview().ui_language();
        let translation = self.app.settings.preview().translation();
        let tr = |label| translation.text(label);
        let stamp = workspace.session.stamp();
        let keys = |shortcut| match menu_item {
            true => self.app.settings.current.label(&ctx, shortcut),
            false => String::new(),
        };

        match part {
            Loop => {
                if let Some(command) = workspace.arrangement.loop_control(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &self.app.settings.current,
                    !self.transport_blocked,
                    menu_item,
                ) {
                    actions.push(Action::PanelCommands(stamp, vec![command]));
                    if menu_item {
                        ui.close();
                    }
                }
            }
            LoopRecord => {
                let replacing = self.app.recording.loop_record_replace();
                let mode = loop_record_mode(self.app, &translation);
                let caption = format!("{} · {mode}", tr("MIDI loop recording mode"));
                let entry = ui.menu_button(if menu_item { caption.as_str() } else { mode }, |ui| {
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
                });
                entry.response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        entry.response.enabled(),
                        &caption,
                    )
                });
            }
            Tap => {
                let time = self.now;
                let taps = if self.app.tap_tempo_until > time {
                    self.app.tap_tempo.count()
                } else {
                    0
                };
                if tap_tempo_button(
                    ui,
                    self.app.can_tap_tempo() && (menu_item || !egui::Popup::is_any_open(&ctx)),
                    taps,
                    &translation,
                    menu_item.then_some(self.clock.bpm),
                ) {
                    actions.push(Action::TapTempo(time));
                }
            }
            TimeSignature => {
                if !menu_item {
                    if let Some(command) = self.meter_well(ui, language, stamp) {
                        actions.push(Action::PanelCommands(stamp, vec![command]));
                    }
                    return;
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
                let clock = &self.clock;
                let current = (clock.meter.numerator, clock.meter.denominator);
                let caption = format!("{} · {}/{}", tr("Time signature"), current.0, current.1);
                ui.add_enabled_ui(!self.blocked && !clock.meter_locked, |ui| {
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
            }
            Key => {
                if !menu_item {
                    project_key::show(ui, &workspace.session, &translation, self.blocked, actions);
                    return;
                }
                let key = workspace.session.document().project_key();
                let caption = format!(
                    "{} · {}",
                    tr("Project key"),
                    key.map_or("—", ndms_project::ProjectKey::short)
                );
                ui.add_enabled_ui(!self.blocked, |ui| {
                    let entry = ui.menu_button(&caption, |ui| {
                        let id = ui.id().with(stamp.generation);
                        let mut minor = key.map_or_else(
                            || {
                                ui.data(|data| data.get_temp::<bool>(id))
                                    .unwrap_or_default()
                            },
                            ndms_project::ProjectKey::is_minor,
                        );
                        project_key::pick(
                            ui,
                            &workspace.session,
                            &translation,
                            &mut minor,
                            actions,
                        );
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
            }
            Grid => {
                let mut caption = tr("Grid").to_owned();
                if menu_item {
                    let scale = workspace.arrangement.edit_grid(&workspace.song).scale();
                    let grid = self.app.settings.current.arrangement_grid;
                    caption = format!("{caption} · {}", grid.resolution_label(scale, &translation));
                }
                ui.menu_button(caption, |ui| {
                    self.app.settings.current.arrangement_grid.menu(ui, false)
                });
            }
            Snap => {
                let keys = keys(Shortcut::GridSnap);
                let snap = &mut self.app.settings.current.arrangement_grid.snap;
                let label = tr("Snap to grid");
                let caption = if menu_item { label } else { tr("Snap") };
                let toggle = ui.checkbox(snap, with_keys(caption, &keys));
                toggle.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        toggle.enabled(),
                        *snap,
                        label,
                    )
                });
                if toggle.changed() && menu_item {
                    ui.close();
                }
            }
            Follow => {
                let suspended = workspace.arrangement.follow_suspended();
                let mut following = workspace.arrangement.follow && !suspended;
                let label = follow_label(workspace, &translation);
                let toggle = ui.checkbox(&mut following, with_keys(label, &keys(Shortcut::Follow)));
                name_check(&toggle, following, label);
                if toggle.changed() {
                    actions.push(Action::ToggleFollowPlayhead);
                    if menu_item {
                        ui.close();
                    }
                }
            }
            Automation => {
                let mut automation = workspace.arrangement.automation_mode;
                let label = tr("Automation");
                let keys = keys(Shortcut::AutomationMode);
                let toggle = ui.checkbox(&mut automation, with_keys(label, &keys));
                name_check(&toggle, automation, label);
                crate::connections::assistant_manual::outline(
                    ui,
                    &toggle,
                    "ui:transport.automation",
                );
                if toggle.changed() {
                    actions.push(Action::ToggleAutomationMode);
                    if menu_item {
                        ui.close();
                    }
                }
                if menu_item
                    && self.overrides > 0
                    && ui
                        .add_enabled(!self.blocked, Button::new(tr("Re-enable automation")))
                        .clicked()
                {
                    actions.push(Action::ReenableAutomation);
                    ui.close();
                }
            }
            AutomationRecord => {
                if let Some(action) = automation_record(
                    ui,
                    self.app,
                    &translation,
                    menu_item,
                    !self.transport_blocked,
                ) {
                    actions.push(action);
                    if menu_item {
                        ui.close();
                    }
                }
            }
            Mixer => {
                let mut mixer_visible = self.mixer_visible();
                let label = tr("Mixer");
                let keys = keys(Shortcut::ShowMixer);
                let toggle = ui.checkbox(&mut mixer_visible, with_keys(label, &keys));
                name_check(&toggle, mixer_visible, label);
                crate::connections::assistant_manual::outline(ui, &toggle, "ui:transport.mixer");
                if toggle.changed() {
                    self.app.show_mixer = mixer_visible;
                    if !self.app.detached && mixer_visible {
                        self.app.clip_maximized = false;
                        self.reveal_mixer = !self.mixer_fits;
                    }
                    ctx.request_repaint();
                    if menu_item {
                        ui.close();
                    }
                }
            }
            Inspector => {
                let mut inspector_visible = self.app.show_inspector && !self.app.clip_maximized;
                if ui
                    .checkbox(&mut inspector_visible, tr("Inspector"))
                    .changed()
                {
                    self.app.show_inspector = inspector_visible;
                    self.app.clip_maximized = false;
                    ctx.request_repaint();
                    if menu_item {
                        ui.close();
                    }
                }
            }
            MidiLearn => {
                let keys = keys(Shortcut::MidiLearn);
                let label = tr("MIDI Learn");
                if crate::midi_monitor::card_learn::button_with_keys(ui, label, &keys, true) {
                    self.app
                        .browser
                        .reveal_manual_tab("ui:browser.tab.midi-map");
                    self.app.browser_visible = true;
                    self.app.clip_maximized = false;
                    ctx.request_repaint();
                    if menu_item {
                        ui.close();
                    }
                }
            }
            Controller => {
                if let Some(readout) = self.readout.clone() {
                    marks::chip(ui, self.app, &readout, menu_item);
                }
            }
            Remote => {
                let label = tr("Remote Control…");
                let phones = self.app.remote.phones();
                let state = phones.map(|count| match count {
                    0 => tr("Remote is on. Open it to pair a phone.").to_owned(),
                    1 => tr("1 phone connected").to_owned(),
                    _ => tr("{count} phones connected").replace("{count}", &count.to_string()),
                });
                let remote = ui
                    .add(remote_button(&translation, menu_item, remote_label, phones))
                    .on_hover_text(state.as_deref().unwrap_or(label));
                remote.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, remote.enabled(), label)
                });
                if let Some(state) = &state {
                    ctx.accesskit_node_builder(remote.id, |node| {
                        node.set_description(state.as_str());
                    });
                }
                if let Some(count) = phones.filter(|_| !menu_item) {
                    let tone = if count == 0 {
                        role("BorderStrong")
                    } else if self.app.remote.hears_a_phone() {
                        role("AccentBright") // MainWindow.Remote.cs:82
                    } else {
                        role("Success")
                    };
                    ui.painter().circle_filled(
                        remote.rect.right_top() + vec2(-5.0, 5.0),
                        2.5,
                        tone,
                    );
                }
                if remote.clicked() {
                    actions.push(Action::OpenRemote);
                    if menu_item {
                        ui.close();
                    }
                }
            }
            Dsp => {
                self.app.playback.dsp_meter(ui, language);
            }
            Master => {
                ui.add_enabled_ui(!self.blocked, |ui| {
                    ui.push_id(("master-volume", stamp.generation, stamp.revision), |ui| {
                        let original = master_volume(workspace);
                        let key = ui.id().with("volume");
                        let mut volume = ui
                            .data(|data| data.get_temp::<f64>(key))
                            .unwrap_or(original);
                        let fader = master_fader(ui, &mut volume, &translation, menu_item);
                        // Escape ends the drag without a release, even if a guide took the key.
                        let cancelled = ctx.input(|input| {
                            input.key_pressed(egui::Key::Escape)
                                || fader.drag_stopped() && !input.pointer.primary_released()
                        });
                        if cancelled {
                            ui.data_mut(|data| data.remove::<f64>(key));
                            return;
                        }
                        mixer::touch_master_volume(ui, stamp, &fader, volume, original);
                        if let Some(volume) =
                            mixer::finish_gesture(ui, key, original, volume, &fader)
                        {
                            actions.push(Action::PanelCommands(
                                stamp,
                                vec![Command::SetMasterVolume { volume }],
                            ));
                        }
                    });
                });
            }
            Beat => {
                if let Some(beat) = self.beat_control(ui, &translation) {
                    actions.push(Action::Seek(beat - 1.0));
                }
            }
            History => {
                let writing = self.app.uncommitted_moves();
                for (glyph, label, shortcut, enabled, action) in [
                    (
                        "↶",
                        "Undo",
                        Shortcut::Undo,
                        writing || workspace.session.can_undo(),
                        Action::Undo,
                    ),
                    (
                        "↷",
                        "Redo",
                        Shortcut::Redo,
                        !writing && workspace.session.can_redo(),
                        Action::Redo,
                    ),
                ] {
                    let shortcut = self.app.settings.current.label(&ctx, shortcut);
                    if menu_item {
                        menu(ui, tr(label), &shortcut, enabled, action, actions);
                    } else if history_button(ui, glyph, tr(label), &shortcut, enabled) {
                        actions.push(action);
                    }
                }
            }
        }
    }
}

fn sync_measure_fonts(ctx: &Context, measure: &Context, id: egui::Id) {
    let previous = ctx.data(|data| data.get_temp::<Arc<egui::FontDefinitions>>(id));
    let changed = ctx.fonts(|fonts| {
        let fonts = fonts.definitions();
        let unchanged = previous.is_some_and(|old| {
            old.families == fonts.families
                && old.font_data.len() == fonts.font_data.len()
                && old.font_data.iter().all(|(name, old)| {
                    fonts
                        .font_data
                        .get(name)
                        .is_some_and(|new| Arc::ptr_eq(old, new))
                })
        });
        (!unchanged).then(|| fonts.clone())
    });
    if let Some(fonts) = changed {
        measure.set_fonts(fonts.clone());
        ctx.data_mut(|data| data.insert_temp(id, Arc::new(fonts)));
    }
}

fn history_button(ui: &mut Ui, glyph: &str, label: &str, shortcut: &str, enabled: bool) -> bool {
    let button = ui
        .add_enabled(enabled, quiet_button(glyph).min_size(vec2(27.0, 28.0)))
        .on_hover_text(format!("{label} · {shortcut}"));
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, button.enabled(), label)
    });
    button.clicked()
}

fn automation_record(
    ui: &mut Ui,
    app: &Desktop,
    translation: &Translation,
    menu_item: bool,
    enabled: bool,
) -> Option<Action> {
    let mut armed = app.tempo_recording.armed;
    let label = translation.text("Automation Record");
    let caption = if menu_item { label } else { "AUTO REC" };
    let paused = app.tempo_recording.independent_paused() && !app.record_button_active();
    let toggle = ui
        .add_enabled(enabled, egui::Checkbox::new(&mut armed, caption))
        .on_hover_text(translation.text("Record automation during playback"));
    toggle.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, toggle.enabled(), armed, label)
    });
    if toggle.changed() {
        return Some(Action::ToggleTempoRecording);
    }
    if paused {
        ui.label(translation.text("Paused"));
        if ui
            .add_enabled(enabled, Button::new(translation.text("Resume")))
            .clicked()
        {
            return Some(Action::Recording(
                crate::record::RecordingAction::ResumeAutomation,
            ));
        }
    }
    None
}

fn loop_record_mode<'a>(app: &Desktop, translation: &'a Translation) -> &'a str {
    translation.text(if app.recording.loop_record_replace() {
        "Replace"
    } else {
        "Overdub"
    })
}

/// The keys stand at the right edge of a menu entry (`MainWindow.TransportOverflow.cs` 285).
fn with_keys<'a>(label: &'a str, keys: &'a str) -> egui::Atoms<'a> {
    let mut entry = egui::Atoms::new(label);
    if !keys.is_empty() {
        entry.push_right(egui::Atom::grow());
        entry.push_right(egui::RichText::new(keys).weak());
    }
    entry
}

fn name_check(toggle: &egui::Response, on: bool, label: &str) {
    let kind = egui::WidgetType::Checkbox;
    toggle.widget_info(|| egui::WidgetInfo::selected(kind, toggle.enabled(), on, label));
}

fn follow_label<'a>(workspace: &Workspace, translation: &'a Translation) -> &'a str {
    translation.text(if workspace.arrangement.follow_suspended() {
        "Follow paused"
    } else {
        "Follow"
    })
}

/// `phones` is the number of connected phones while Remote is on, as on Nota's top bar.
fn remote_button(
    translation: &Translation,
    menu_item: bool,
    remote_label: bool,
    phones: Option<usize>,
) -> Button<'_> {
    if menu_item {
        let button = Button::new(translation.text("Remote Control…"));
        return match phones {
            Some(count) => button.shortcut_text(count.to_string()),
            None => button,
        };
    }
    let mut atoms = egui::Atoms::new("↗");
    if remote_label {
        atoms.push_right(translation.text("Remote"));
    }
    if let Some(count) = phones {
        atoms.push_right(digits(count.to_string(), 11.0));
    }
    Button::new(atoms).selected(phones.is_some())
}

fn master_volume(workspace: &Workspace) -> f64 {
    workspace.session.document().manifest()["transport"]["masterVolume"]
        .as_f64()
        .unwrap_or(1.0)
}

fn master_fader(
    ui: &mut Ui,
    volume: &mut f64,
    translation: &Translation,
    menu_item: bool,
) -> egui::Response {
    if !menu_item {
        ui.spacing_mut().slider_width = 56.0;
    }
    let caption = if menu_item { "Master" } else { "Master volume" };
    let max = ndms_engine::MAX_MASTER_VOLUME;
    let shown = mixer::gain_text(*volume);
    // Without a limit on the decimals. The slider would round a value that it only shows.
    ui.add(
        egui::Slider::new(volume, 0.0..=max)
            .text(translation.text(caption))
            .show_value(menu_item)
            .trailing_fill(true)
            .custom_formatter(|volume, _| mixer::gain_text(volume))
            .custom_parser(move |text| {
                (text != shown)
                    .then(|| mixer::parse_gain(text, max, -60.0))
                    .flatten()
            }),
    )
}
