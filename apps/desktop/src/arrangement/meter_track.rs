// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// Meter marker editing follows Nota ArrangementView.Meter.cs at ea4778c2.

use eframe::egui::{
    self, Button, PointerButton, Pos2, Rect, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_session::{Command, ProjectSession, SessionError, Stamp};
use ndms_transport::{MeterMap, MeterMarker, MeterRegion};

use super::{Arrangement, Columns, Grid, Scale};
use crate::{settings::Language, theme::*};

const HEIGHT: f32 = 30.0;
const MAX_BAR: u32 = i32::MAX as u32 - 1;
const DENOMINATORS: [u32; 6] = [1, 2, 4, 8, 16, 32];

#[derive(Default)]
pub(super) struct MeterTrack {
    visible: bool,
    language: Language,
    gesture: Option<(Stamp, Gesture)>,
}

enum Gesture {
    Edit(Draft),
    Drag {
        marker: MeterMarker,
        offset: f32,
        /// The last bar under the pointer that has no other marker.
        target: u32,
    },
}

struct Draft {
    anchor: Pos2,
    original: MeterMarker,
    from_bar: Option<u32>,
    display_bar: u32,
    numerator: u32,
    denominator: u32,
    error: Option<String>,
}

impl Draft {
    fn at(meter: &MeterMap, stored: &[MeterRegion], bar: u32, anchor: Pos2) -> Self {
        let original = meter.at_bar(bar).marker;
        Self {
            anchor,
            original,
            from_bar: stored
                .iter()
                .any(|region| region.marker.bar == bar)
                .then_some(bar),
            display_bar: bar + 1,
            numerator: original.numerator,
            denominator: original.denominator,
            error: None,
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        stored: &[MeterRegion],
        language: Language,
        open: &mut bool,
    ) -> Option<Command> {
        let tr = |text| language.text(text);
        let response = egui::Popup::new(
            ui.id().with("meter-marker-editor"),
            ui.ctx().clone(),
            self.anchor,
            ui.layer_id(),
        )
        .open_bool(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.label(strong(tr("Time signature"), 14.0));
            egui::Grid::new("meter-editor-fields").show(ui, |ui| {
                let edit_bar = self.from_bar != Some(0);
                ui.label(tr("Bar"));
                let bar = ui.add_enabled(
                    edit_bar,
                    egui::DragValue::new(&mut self.display_bar)
                        .range(1..=(MAX_BAR + 1).max(self.original.bar + 1)),
                );
                bar.widget_info(|| WidgetInfo::labeled(WidgetType::DragValue, edit_bar, tr("Bar")));
                if bar.changed() {
                    self.error = None;
                }
                ui.end_row();
                ui.label(tr("Numerator"));
                ui.add(
                    egui::DragValue::new(&mut self.numerator)
                        .range(1..=self.original.numerator.max(32)),
                )
                .widget_info(|| WidgetInfo::labeled(WidgetType::DragValue, true, tr("Numerator")));
                ui.end_row();
                ui.label(tr("Denominator"));
                ui.horizontal(|ui| {
                    if !DENOMINATORS.contains(&self.denominator) {
                        ui.label(self.denominator.to_string());
                    }
                    for value in DENOMINATORS {
                        let choice =
                            ui.selectable_value(&mut self.denominator, value, value.to_string());
                        crate::workspace_ui::project_focus(ui, choice);
                    }
                });
                ui.end_row();
            });
            if let Some(error) = &self.error {
                ui.colored_label(color(WARNING), error);
            }
            ui.horizontal(|ui| {
                if let Some(bar) = self.from_bar.filter(|&bar| bar != 0)
                    && ui.add(quiet_button(tr("Delete marker"))).clicked()
                {
                    return Some(Command::DeleteMeterMarker { bar });
                }
                let apply = ui.add(primary_button(tr("Apply meter")));
                if crate::workspace_ui::project_focus(ui, apply).clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    return Some(Command::SetMeterMarker {
                        from_bar: self.from_bar,
                        bar: self.display_bar - 1,
                        numerator: self.numerator,
                        denominator: self.denominator,
                    });
                }
                None
            })
            .inner
        });
        let command = response?.inner?;
        if let Command::SetMeterMarker { from_bar, bar, .. } = command
            && from_bar != Some(bar)
            && stored.iter().any(|region| region.marker.bar == bar)
        {
            self.error = Some(tr("This bar already has a time signature.").into());
            return None;
        }
        match session.preview(session.stamp(), std::slice::from_ref(&command)) {
            Ok(_) => Some(command),
            Err(error) => {
                self.error = Some(match &error {
                    SessionError::InvalidEdit(reason) => tr(reason).to_owned(),
                    _ => error.to_string(),
                });
                None
            }
        }
    }
}

impl MeterTrack {
    pub(super) fn height(&self) -> f32 {
        if self.visible { HEIGHT } else { 0.0 }
    }
}

impl Arrangement {
    pub(crate) fn show_meter_track(&mut self, visible: bool, language: Language) {
        self.meter_track.visible = visible;
        self.meter_track.language = language;
    }
}

impl MeterTrack {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        meter: &MeterMap,
        (scale, columns): (Scale<'_>, Columns),
        grid: &Grid,
        playhead: f64,
    ) -> Option<Command> {
        let stamp = session.stamp();
        if !self.visible {
            self.gesture = None;
            return None;
        }
        if self
            .gesture
            .as_ref()
            .is_some_and(|(expected, _)| *expected != stamp)
            || !ui.input(|input| input.focused)
        {
            self.gesture = None;
        }

        // Without stored markers the map still holds the base signature as one region.
        let stored = if meter.has_markers() {
            meter.regions()
        } else {
            &[]
        };
        let language = self.language;
        let tr = |text| language.text(text);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
        let (mut header, lane) = columns.split(row);
        ui.painter().rect_filled(row, 0.0, color(PANEL));
        let painter = ui.painter().with_clip_rect(lane);
        grid.lines(&painter, lane, scale);
        ui.painter().hline(
            row.x_range(),
            row.bottom() - 0.5,
            egui::Stroke::new(1.0, color(LINE)),
        );

        header.min.x += 12.0;
        let mut header_ui = ui.new_child(egui::UiBuilder::new().max_rect(header));
        header_ui.set_clip_rect(header_ui.clip_rect().intersect(header));
        let add = header_ui
            .horizontal_centered(|ui| {
                ui.label(secondary(tr("Time signatures")));
                ui.add(quiet_button(tr("+ Add")))
                    .on_hover_text(tr("Add a time signature at the playhead"))
            })
            .inner;

        let background = ui.interact(lane, ui.id().with("meter-lane"), Sense::click());
        background.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, tr("Time signature lane"))
        });
        if add.clicked() {
            let bar = nearest_bar(meter, playhead);
            self.gesture = Some((
                stamp,
                Gesture::Edit(Draft::at(meter, stored, bar, add.rect.left_bottom())),
            ));
        } else if (background.secondary_clicked()
            || crate::workspace_ui::pointer_double_click(&background))
            && let Some(pointer) = background.interact_pointer_pos()
        {
            let bar = nearest_bar(meter, scale.beat(pointer.x));
            self.gesture = Some((stamp, Gesture::Edit(Draft::at(meter, stored, bar, pointer))));
        }

        let dragged = match self.gesture {
            Some((_, Gesture::Drag { marker, target, .. })) => Some((marker.bar, target)),
            _ => None,
        };
        {
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("meter-markers")
                    .max_rect(lane),
            );
            ui.set_clip_rect(ui.clip_rect().intersect(lane));
            for region in stored {
                let marker = region.marker;
                let x = scale.x(match dragged {
                    Some((bar, target)) if bar == marker.bar => meter.beat_at_bar(target),
                    _ => region.start_beat,
                });
                let rect = Rect::from_min_size(pos2(x, row.top() + 3.0), vec2(48.0, HEIGHT - 6.0));
                if !rect.intersects(lane) {
                    continue;
                }
                ui.push_id(marker.bar, |ui| {
                    let label = format!("{}/{}", marker.numerator, marker.denominator);
                    let button = Button::new(label).sense(if marker.bar == 0 {
                        Sense::click()
                    } else {
                        Sense::click_and_drag()
                    });
                    let response = ui.put(rect, button).on_hover_text(format!(
                        "{} {}",
                        tr("Edit time signature at bar"),
                        marker.bar + 1
                    ));
                    if response.clicked() {
                        let draft =
                            Draft::at(meter, stored, marker.bar, response.rect.left_bottom());
                        self.gesture = Some((stamp, Gesture::Edit(draft)));
                    } else if response.secondary_clicked()
                        && let Some(pointer) = response.interact_pointer_pos()
                    {
                        let bar = nearest_bar(meter, scale.beat(pointer.x));
                        let draft = Draft::at(meter, stored, bar, pointer);
                        self.gesture = Some((stamp, Gesture::Edit(draft)));
                    } else if response.drag_started_by(PointerButton::Primary)
                        && let Some(press) = ui.input(|input| input.pointer.press_origin())
                    {
                        self.gesture = Some((
                            stamp,
                            Gesture::Drag {
                                marker,
                                offset: press.x - x,
                                target: marker.bar,
                            },
                        ));
                    }
                });
            }
        }

        let (_, gesture) = self.gesture.as_mut()?;
        match gesture {
            Gesture::Edit(draft) => {
                let mut open = true;
                let command = draft.show(ui, session, stored, language, &mut open);
                if !open || command.is_some() {
                    self.gesture = None;
                }
                command
            }
            Gesture::Drag {
                marker,
                offset,
                target,
            } => {
                let (pointer, released, down, canceled) = ui.input(|input| {
                    (
                        input.pointer.interact_pos(),
                        input.pointer.button_released(PointerButton::Primary),
                        input.pointer.button_down(PointerButton::Primary),
                        input.key_pressed(egui::Key::Escape),
                    )
                });
                let marker = *marker;
                if let Some(at) = pointer {
                    let bar = nearest_bar(meter, scale.beat(at.x - *offset));
                    if *target != bar && (bar == marker.bar || meter.at_bar(bar).marker.bar != bar)
                    {
                        *target = bar;
                        ui.ctx().request_repaint();
                    }
                }
                let bar = Some(*target).filter(|&bar| bar != marker.bar);
                if canceled || released || !down {
                    self.gesture = None;
                    ui.ctx().request_repaint();
                    return bar.filter(|_| released && !canceled).map(|bar| {
                        Command::SetMeterMarker {
                            from_bar: Some(marker.bar),
                            bar,
                            numerator: marker.numerator,
                            denominator: marker.denominator,
                        }
                    });
                }
                None
            }
        }
    }
}

fn nearest_bar(meter: &MeterMap, beat: f64) -> u32 {
    let region = meter.at_beat(beat);
    let local = (beat - region.start_beat).max(0.0) / region.marker.beats_per_bar();
    region
        .marker
        .bar
        .saturating_add(local.round() as u32)
        .min(MAX_BAR)
}
