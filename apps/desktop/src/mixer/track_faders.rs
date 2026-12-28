// SPDX-License-Identifier: AGPL-3.0-only
// The compact meter and fader interaction follow Nota's Controls/MeterFader.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use eframe::egui::accesskit::{Action, ActionData};

use ndms_engine::{MixTarget, MixerAutomation, NodeId, prepare_mixer_automation};

use super::*;
use crate::control_automation::Control;
use ndms_session::{AutomationLaneKey, AutomationTarget};

pub(super) struct Values {
    pub(super) gain: f64,
    pub(super) pan: f64,
}

impl Values {
    pub(super) fn base(track: &Track) -> Self {
        Self {
            gain: track.volume,
            pan: track.pan,
        }
    }
}

pub(super) struct TrackCurves {
    gain: MixerAutomation,
    pan: MixerAutomation,
}

impl TrackCurves {
    pub(super) fn at(&self, beat: f64, track: &Track) -> Values {
        let sample = |curve: &MixerAutomation, base| {
            if curve.points().is_empty() {
                base
            } else {
                f64::from(curve.value_at(beat))
            }
        };
        Values {
            gain: sample(&self.gain, track.volume),
            pan: sample(&self.pan, track.pan).clamp(-1.0, 1.0),
        }
    }
}

pub(super) fn curves(ui: &Ui, session: &ProjectSession) -> Arc<[TrackCurves]> {
    let key = Id::new("mixer-track-curves");
    let stamp = session.stamp();
    if let Some((_, curves)) = ui
        .data(|data| data.get_temp::<(Stamp, Arc<[TrackCurves]>)>(key))
        .filter(|(previous, _)| *previous == stamp)
    {
        return curves;
    }
    let curves: Arc<[TrackCurves]> = session
        .playback_document()
        .ok()
        .map(|document| {
            let manifest = document.manifest();
            let read = |target| prepare_mixer_automation(manifest, target).unwrap_or_default();
            (0..array(&manifest["tracks"]).len())
                .map(|index| {
                    let track = NodeId::Track(index);
                    TrackCurves {
                        gain: read(MixTarget::Volume(track)),
                        pan: read(MixTarget::Pan(track)),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    ui.data_mut(|data| data.insert_temp(key, (stamp, Arc::clone(&curves))));
    curves
}

#[derive(Clone, Copy)]
struct Drag {
    start: f64,
    value: f64,
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Gain,
    Pan,
}

impl Target {
    fn name(self, track: &Track) -> String {
        let control = match self {
            Self::Gain => "gain, linear multiplier",
            Self::Pan => "pan, left to right",
        };
        format!("{} {control}", track.title)
    }

    fn automation(self, session: &ProjectSession, track: TrackId) -> Control<'_> {
        let (target, key, default) = match self {
            Self::Gain => (
                AutomationTarget::Volume { track },
                AutomationLaneKey(0, -1, -1),
                1.0,
            ),
            Self::Pan => (
                AutomationTarget::Pan { track },
                AutomationLaneKey(1, -1, -1),
                0.0,
            ),
        };
        Control {
            session,
            track: Some(track),
            target,
            key,
            reset: self.command(track, default),
        }
    }

    fn command(self, track: TrackId, value: f64) -> Command {
        match self {
            Self::Gain => Command::SetVolume { track, value },
            Self::Pan => Command::SetPan { track, value },
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn slider(
    ui: &mut Ui,
    layout: StripLayout,
    track: &Track,
    stamp: Stamp,
    target: Target,
    reading: f64,
    session: &ProjectSession,
    input: &mut MixerInput,
) {
    let (default, range, suffix) = match target {
        Target::Gain => (1.0, 0.0..=1.5, " ×"),
        Target::Pan => (0.0, -1.0..=1.0, ""),
    };
    let key = ui.id().with(("track-fader", suffix));
    let preview = take_preview(ui, key, stamp);
    let start = preview.map_or(reading, |drag| drag.start);
    let mut value = preview.map_or(reading, |drag| drag.value);
    let (rail, field) = slider_widget(
        ui,
        layout,
        &mut value,
        range,
        suffix,
        &target.name(track),
        true,
    );
    target.automation(session, track.id).show(ui, &rail);
    target.automation(session, track.id).show(ui, &field);
    let reset = double_click_reset(ui, &rail, stamp);
    let pointer_edit = rail.interact_pointer_pos().is_some();
    let rail = project_focus(ui, rail);
    let field = project_focus(ui, field);
    let response = rail.union(field);
    if let Some((value, released)) = pointer_touch(ui, &response, value, start) {
        crate::record::parameters::touch(
            ui.ctx(),
            stamp,
            target.command(track.id, value),
            released,
        );
    }
    if let Some(value) = edited(
        ui,
        key,
        stamp,
        start,
        preview,
        &response,
        if reset { default } else { value },
        reset,
        pointer_edit,
    ) {
        input.commands.push(target.command(track.id, value));
    }
}

fn double_click_reset(ui: &Ui, response: &egui::Response, stamp: Stamp) -> bool {
    if !response.clicked_by(egui::PointerButton::Primary) {
        return false;
    }
    let key = response.id.with("reset-click");
    let double = response.double_clicked();
    ui.data_mut(|data| {
        let previous = data.get_temp::<Stamp>(key);
        data.insert_temp(key, stamp);
        double && previous == Some(stamp)
    })
}

fn take_preview(ui: &Ui, key: Id, stamp: Stamp) -> Option<Drag> {
    ui.data_mut(|data| {
        let drag = data.get_temp::<(Stamp, Drag)>(key);
        data.remove::<(Stamp, Drag)>(key);
        drag.filter(|(expected, _)| *expected == stamp)
            .map(|(_, value)| value)
    })
}

#[allow(clippy::too_many_arguments)]
fn edited(
    ui: &Ui,
    key: Id,
    stamp: Stamp,
    start: f64,
    preview: Option<Drag>,
    response: &egui::Response,
    value: f64,
    reset: bool,
    rail_pointer_edit: bool,
) -> Option<f64> {
    if ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape)) {
        return None;
    }
    if response.dragged() {
        if ui.input(|input| input.pointer.primary_down())
            && (response.drag_started() || preview.is_some())
        {
            ui.data_mut(|data| data.insert_temp(key, (stamp, Drag { start, value })));
        }
        return None;
    }
    let commit = reset
        || if response.drag_stopped() {
            preview.is_some() && ui.input(|input| input.pointer.primary_released())
        } else {
            response.changed() && !rail_pointer_edit
        };
    (commit && value != start && value.is_finite()).then_some(value)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compact_gain(
    ui: &mut Ui,
    track: &Track,
    stamp: Stamp,
    gain: f64,
    reading: Option<MixerLevel>,
    playing: bool,
    session: &ProjectSession,
    input: &mut MixerInput,
) {
    let target = Target::Gain;
    let name = target.name(track);
    let key = ui.id().with("compact-gain");
    let preview = take_preview(ui, key, stamp);
    let start = preview.map_or(gain, |drag| drag.start);
    let mut value = preview.map_or(gain, |drag| drag.value);
    let (area, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
    let mut response =
        project_focus(ui, response).on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let reset = double_click_reset(ui, &response, stamp);
    if reset {
        value = 1.0;
    } else if response.dragged() {
        let (delta, fine) = ui.input(|input| {
            let delta = input
                .pointer
                .press_origin()
                .zip(input.pointer.interact_pos())
                .map_or(0.0, |(start, at)| start.y - at.y);
            let fine = input.modifiers.shift || input.modifiers.command || input.modifiers.ctrl;
            (delta, fine)
        });
        let offset = f64::from(delta * 66.0 / area.height() / if fine { 10.0 } else { 1.0 });
        let db = (20.0 * start.log10()).max(-60.0) + offset;
        value = if db <= -60.0 {
            0.0
        } else {
            10.0_f64.powf(db / 20.0).min(1.5)
        };
    } else {
        let focused = response.has_focus();
        if focused {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
        }
        let (steps, typed) = ui.input(|input| {
            let mut up = input.num_accesskit_action_requests(response.id, Action::Increment);
            let mut down = input.num_accesskit_action_requests(response.id, Action::Decrement);
            if focused {
                up += input.num_presses(egui::Key::ArrowRight)
                    + input.num_presses(egui::Key::ArrowUp);
                down += input.num_presses(egui::Key::ArrowLeft)
                    + input.num_presses(egui::Key::ArrowDown);
            }
            let typed = input
                .accesskit_action_requests(response.id, Action::SetValue)
                .filter_map(|request| match request.data {
                    Some(ActionData::NumericValue(value)) if value.is_finite() => Some(value),
                    _ => None,
                })
                .last();
            (up as f64 - down as f64, typed)
        });
        if let Some(typed) = typed {
            value = typed.clamp(0.0, 1.5);
            response.mark_changed();
        } else if steps != 0.0 {
            value = ((value * 100.0 + steps).round() / 100.0).clamp(0.0, 1.5);
            response.mark_changed();
        }
    }
    let field = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().interact_size.x = 24.0;
            ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
            let field = ui.add(
                egui::DragValue::new(&mut value)
                    .range(0.0..=1.5)
                    .clamp_existing_to_range(false)
                    .speed(0.01)
                    .fixed_decimals(2)
                    .update_while_editing(false),
            );
            field.widget_info(|| {
                let mut info = egui::WidgetInfo::drag_value(true, value);
                info.label = Some(format!("{name} value"));
                info
            });
            target.automation(session, track.id).show(ui, &field);
            gain_db(ui, value);
            project_focus(ui, field)
        })
        .inner;
    let rail_width = (area.width() - 17.0) / 2.0;
    let rails = std::array::from_fn(|index| {
        let x = area.left() + 4.0 + index as f32 * (rail_width + 3.0);
        Rect::from_min_size(pos2(x, area.top()), vec2(rail_width, area.height()))
    });
    let readings = levels::paint(
        ui,
        rails,
        (stamp.generation, Some(track.id)),
        reading,
        playing,
        response.clicked(),
    );
    let y = (area.bottom() - area.height() * levels::fraction(value as f32))
        .clamp(area.top() + 3.0, area.bottom() - 3.0);
    let tip = pos2(rails[1].right() + 1.0, y);
    ui.painter()
        .hline(rails[0].left()..=tip.x, y, Stroke::new(1.0, INK));
    ui.painter().add(egui::Shape::convex_polygon(
        vec![tip, tip + vec2(6.0, -3.0), tip + vec2(6.0, 3.0)],
        INK,
        Stroke::NONE,
    ));
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(response.enabled(), value, &name);
        info.current_text_value = Some(format!("{value:.2} ×\n{readings}"));
        info
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(1.5);
        node.set_numeric_value_step(0.01);
        node.add_action(Action::SetValue);
        if value < 1.5 {
            node.add_action(Action::Increment);
        }
        if value > 0.0 {
            node.add_action(Action::Decrement);
        }
    });
    target.automation(session, track.id).show(ui, &response);
    let response = response.on_hover_text(format!(
        "Drag to set gain. Double-click to reset.\n{readings}"
    ));
    let pointer_edit = response.interact_pointer_pos().is_some();
    let response = response.union(field);
    if let Some((value, released)) = pointer_touch(ui, &response, value, start) {
        crate::record::parameters::touch(
            ui.ctx(),
            stamp,
            target.command(track.id, value),
            released,
        );
    }
    if let Some(value) = edited(
        ui,
        key,
        stamp,
        start,
        preview,
        &response,
        value,
        reset,
        pointer_edit,
    ) {
        input.commands.push(target.command(track.id, value));
    }
}
