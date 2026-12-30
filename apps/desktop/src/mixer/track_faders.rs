// SPDX-License-Identifier: AGPL-3.0-only
// The compact meter and fader interaction follow Nota's Controls/MeterFader.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{Arc, Weak};

use eframe::egui::accesskit::{Action, ActionData};

use ndms_engine::{MixTarget, MixerAutomation, NodeId, prepare_mixer_automation};
use ndms_project::ProjectDocument;
use ndms_remote::Fader;

use super::*;
use crate::control_automation::Control;
use ndms_session::{AutomationLaneKey, AutomationTarget};

const TOUCH: &str = "mixer-strip-touch";

pub(super) fn take_touch(ctx: &egui::Context, stamp: Stamp) -> Option<(Fader, f64)> {
    ctx.data_mut(|data| data.remove_temp::<Option<(Stamp, Fader, f64)>>(Id::new(TOUCH)))
        .flatten()
        .filter(|(owner, ..)| *owner == stamp)
        .map(|(_, fader, value)| (fader, value))
}

pub(super) fn automated(
    session: &ProjectSession,
    track: Option<TrackId>,
    key: AutomationLaneKey,
) -> bool {
    matches!(
        crate::control_automation::lane_status(session, track, |lane| {
            AutomationLaneKey::from_lane(lane) == Some(key)
        }),
        Some((Some(_), None))
    )
}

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
    pub(super) fn at(&self, beat: f64, track: &Track, [gain, pan]: [bool; 2]) -> Values {
        let sample = |curve: &MixerAutomation, base, overridden| {
            if overridden || curve.points().is_empty() {
                base
            } else {
                f64::from(curve.value_at(beat))
            }
        };
        Values {
            gain: sample(&self.gain, track.volume, gain),
            pan: sample(&self.pan, track.pan, pan).clamp(-1.0, 1.0),
        }
    }
}

pub(super) fn curves(ui: &Ui, session: &ProjectSession) -> Arc<[TrackCurves]> {
    let key = Id::new("mixer-track-curves");
    let identity = session.document_identity();
    if let Some((_, curves)) = ui
        .data(|data| data.get_temp::<(Weak<ProjectDocument>, Arc<[TrackCurves]>)>(key))
        .filter(|(previous, _)| previous.ptr_eq(&identity))
    {
        return curves;
    }
    let manifest = session.document().manifest();
    let read = |target| prepare_mixer_automation(manifest, target).unwrap_or_default();
    let curves: Arc<[TrackCurves]> = (0..array(&manifest["tracks"]).len())
        .map(|index| {
            let track = NodeId::Track(index);
            TrackCurves {
                gain: read(MixTarget::Volume(track)),
                pan: read(MixTarget::Pan(track)),
            }
        })
        .collect();
    ui.data_mut(|data| data.insert_temp(key, (identity, Arc::clone(&curves))));
    curves
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub(super) start: f64,
    pub(super) value: f64,
}

/// Nota's faders and pan controls take over on the press itself, before any movement
/// (VFader.cs:50-55, PanBar.cs:62-72, Knob.cs:184-205).
pub(super) fn pressed(ui: &Ui, rail: &egui::Response) -> bool {
    rail.is_pointer_button_down_on()
        && ui.input(|input| input.pointer.primary_pressed() && !input.modifiers.alt)
}

/// A held rail keeps its value until the pointer first leaves the place it was pressed.
pub(super) fn resting(ui: &Ui, rail: &egui::Response) -> bool {
    rail.interact_pointer_pos().is_some()
        && (!(rail.dragged() || rail.drag_stopped())
            || ui.input(|input| match input.pointer.press_origin() {
                Some(origin) => input.pointer.latest_pos() == Some(origin),
                None => input.pointer.delta() == egui::Vec2::ZERO,
            }))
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

    fn touch(
        self,
        ui: &Ui,
        response: &egui::Response,
        session: &ProjectSession,
        track: TrackId,
        preview: Option<Drag>,
        value: f64,
    ) -> Option<f64> {
        if (!response.drag_started() && preview.is_none())
            || ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape))
        {
            return None;
        }
        let stamp = session.stamp();
        let released = (response.drag_stopped_by(egui::PointerButton::Primary)
            || response.clicked_by(egui::PointerButton::Primary))
            && ui.input(|input| input.pointer.primary_released());
        if !value.is_finite()
            || (!released
                && !response.dragged_by(egui::PointerButton::Primary)
                && !response.is_pointer_button_down_on())
        {
            return None;
        }
        crate::record::parameters::touch(ui.ctx(), stamp, self.command(track, value), released);
        if !released {
            let fader = match self {
                Self::Gain => Fader::Volume(track),
                Self::Pan => Fader::Pan(track),
            };
            ui.data_mut(|data| data.insert_temp(Id::new(TOUCH), Some((stamp, fader, value))));
            return None;
        }
        (preview?.start == value
            && automated(session, Some(track), self.automation(session, track).key))
        .then_some(value)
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
    let (default, range, scale, key) = match target {
        Target::Gain => (1.0, 0.0..=1.5, numeric::Scale::Gain, "gain"),
        Target::Pan => (0.0, -1.0..=1.0, numeric::Scale::Pan, "pan"),
    };
    let key = ui.id().with(("track-fader", key));
    let mut preview = take_preview(ui, key, stamp);
    let start = preview.map_or(reading, |drag| drag.start);
    let mut value = preview.map_or(reading, |drag| drag.value);
    let (rail, field) = slider_widget(
        ui,
        layout,
        &mut value,
        range,
        scale,
        &target.name(track),
        stamp,
    );
    for response in [&rail, &field] {
        target
            .automation(session, track.id)
            .show_with_entry(ui, response, field.id);
    }
    if numeric::open_on_alt(ui, &rail, &field) {
        return;
    }
    if pressed(ui, &rail) {
        preview = Some(Drag {
            start: reading,
            value: reading,
        });
    }
    if preview.is_some_and(|drag| drag.value == drag.start) && resting(ui, &rail) {
        value = start;
    }
    let reset = numeric::double_click_reset(ui, &rail, stamp);
    let pointer_edit = rail.interact_pointer_pos().is_some();
    let rail = project_focus(ui, rail);
    let field = project_focus(ui, field);
    let response = rail.union(field);
    let takeover = target.touch(ui, &response, session, track.id, preview, value);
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
    )
    .or(takeover)
    {
        if preview.is_some() {
            let command = target.command(track.id, start);
            crate::record::parameters::caught(ui.ctx(), stamp, command);
        }
        input.commands.push(target.command(track.id, value));
    }
}

pub(super) fn take_preview(ui: &Ui, key: Id, stamp: Stamp) -> Option<Drag> {
    ui.data_mut(|data| {
        let drag = data.get_temp::<(Stamp, Drag)>(key);
        data.remove::<(Stamp, Drag)>(key);
        drag.filter(|(expected, _)| *expected == stamp)
            .map(|(_, value)| value)
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn edited(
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
    if response.dragged() || (preview.is_some() && response.is_pointer_button_down_on()) {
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
    height: f32,
    playing: bool,
    session: &ProjectSession,
    input: &mut MixerInput,
) {
    let target = Target::Gain;
    let name = target.name(track);
    let key = ui.id().with("compact-gain");
    let mut preview = take_preview(ui, key, stamp);
    let start = preview.map_or(gain, |drag| drag.start);
    let mut value = preview.map_or(gain, |drag| drag.value);
    let (area, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    let mut response =
        project_focus(ui, response).on_hover_cursor(egui::CursorIcon::ResizeVertical);
    let alt = ui.input(|input| input.modifiers.alt) && response.interact_pointer_pos().is_some();
    let reset = !alt && numeric::double_click_reset(ui, &response, stamp);
    let (delta, fine, cancelled) = ui.input(|input| {
        let delta = input
            .pointer
            .press_origin()
            .zip(input.pointer.interact_pos())
            .map_or(0.0, |(start, at)| start.y - at.y);
        let fine = input.modifiers.shift || input.modifiers.command || input.modifiers.ctrl;
        let cancelled = !input.focused || input.key_pressed(egui::Key::Escape);
        (delta, fine, cancelled)
    });
    // Unlike the plain fader, Nota's meter fader waits for two points of travel, however long
    // it is held (MeterFader.cs:98-107).
    let waiting = key.with("waiting");
    let waited = ui.data_mut(|data| {
        let waited = data.get_temp::<Stamp>(waiting) == Some(stamp);
        data.remove::<Stamp>(waiting);
        waited
    });
    let still = response.dragged()
        && delta.abs() < 2.0
        && !cancelled
        && (response.drag_started() || waited);
    if still {
        ui.data_mut(|data| data.insert_temp(waiting, stamp));
    } else if waited && response.dragged() && !cancelled {
        preview = Some(Drag {
            start: gain,
            value: gain,
        });
    }
    if reset {
        value = 1.0;
    } else if response.dragged() && !alt {
        let offset = f64::from(delta * 66.0 / area.height() / if fine { 10.0 } else { 1.0 });
        let db = (20.0 * start.log10()).max(-60.0) + offset;
        value = if delta == 0.0 {
            start
        } else if db <= -60.0 {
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
            let field = numeric::field(
                ui,
                &mut value,
                0.0..=1.5,
                numeric::Scale::Gain,
                &format!("{name} value"),
                stamp,
            );
            for menu in [&response, &field] {
                target
                    .automation(session, track.id)
                    .show_with_entry(ui, menu, field.id);
            }
            numeric::open_on_alt(ui, &response, &field);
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
        (stamp.generation, levels::Bus::Track(track.id)),
        reading,
        playing,
        response.clicked(),
    );
    let y = (area.bottom() - area.height() * levels::fraction(value as f32))
        .clamp(area.top() + 3.0, area.bottom() - 3.0);
    let tip = pos2(rails[1].right() + 1.0, y);
    let ink = if response.hovered() || response.dragged() {
        color(AMBER)
    } else {
        role_color("VizInk", color(INK))
    };
    ui.painter().hline(
        rails[0].left()..=tip.x,
        y,
        Stroke::new(1.0, ink.gamma_multiply(0.55)),
    );
    ui.painter().add(egui::Shape::convex_polygon(
        vec![tip, tip + vec2(6.0, -3.0), tip + vec2(6.0, 3.0)],
        ink,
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
    let response = response.on_hover_text(format!(
        "Drag to set gain. Double-click to reset.\n{readings}"
    ));
    let pointer_edit = response.interact_pointer_pos().is_some();
    if alt || still {
        return;
    }
    let response = response.union(field);
    let takeover = target.touch(ui, &response, session, track.id, preview, value);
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
    )
    .or(takeover)
    {
        if preview.is_some() {
            let command = target.command(track.id, start);
            crate::record::parameters::caught(ui.ctx(), stamp, command);
        }
        input.commands.push(target.command(track.id, value));
    }
}
