// SPDX-License-Identifier: AGPL-3.0-only
// The level bar, pan knob and value entry follow Nota's Controls/MiniFader.cs, Controls/PanBar.cs
// and ValueEntry.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f32::consts::PI;

use eframe::egui::{Pos2, Vec2};

use super::*;
use crate::control_automation::Control;
use crate::settings::loc;
use ndms_remote::Fader;
use ndms_session::{AutomationLaneKey, AutomationTarget};

/// What the running mix reports to the views that show levels beside their tracks.
#[derive(Clone, Copy, Default)]
pub(crate) struct Readout<'a> {
    pub(crate) tracks: &'a [Option<MixerLevel>],
    pub(crate) master: Option<MixerLevel>,
    /// The master volume with its automation, once playback has reported it.
    pub(crate) master_volume: Option<f64>,
}

impl<'a> Readout<'a> {
    pub(crate) fn of(playback: &'a crate::playback::Playback, session: &ProjectSession) -> Self {
        let (tracks, master) = playback.mixer_meters(session);
        Self {
            tracks,
            master,
            master_volume: playback
                .mixer_master_controls(session)
                .map(|[_, volume]| f64::from(volume)),
        }
    }
}

pub(crate) const BAR_HEIGHT: f32 = 16.;
pub(crate) const PAN_WIDTH: f32 = 40.;
pub(crate) const METER_WIDTH: f32 = 7.;
const KNOB: f32 = 14.;

/// The mixer value one small control edits.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Level {
    Volume(TrackId),
    Pan(TrackId),
    MasterVolume,
    Send(TrackId, u8),
}

impl Level {
    fn range(self) -> [f64; 2] {
        match self {
            Self::Volume(_) | Self::MasterVolume => [0., 1.5],
            Self::Pan(_) => [-1., 1.],
            Self::Send(..) => [0., 1.],
        }
    }

    fn default(self) -> f64 {
        match self {
            Self::Volume(_) | Self::MasterVolume => 1.,
            Self::Pan(_) | Self::Send(..) => 0.,
        }
    }

    fn command(self, value: f64) -> Command {
        match self {
            Self::Volume(track) => Command::SetVolume { track, value },
            Self::Pan(track) => Command::SetPan { track, value },
            Self::MasterVolume => Command::SetMasterVolume { volume: value },
            Self::Send(track, bus) => Command::SetSend { track, bus, value },
        }
    }

    /// The fader the running mix can hold during a drag. A send writes its level directly.
    fn fader(self) -> Option<Fader> {
        match self {
            Self::Volume(track) => Some(Fader::Volume(track)),
            Self::Pan(track) => Some(Fader::Pan(track)),
            Self::MasterVolume => Some(Fader::MasterVolume),
            Self::Send(..) => None,
        }
    }

    pub(crate) fn text(self, value: f64) -> String {
        match self {
            Self::Volume(_) | Self::MasterVolume if value <= 0.0011 => "−∞".into(),
            Self::Volume(_) | Self::MasterVolume => {
                format!("{:.1}", 20. * value.log10()).replace('-', "−")
            }
            Self::Pan(_) => match (value * 50.).round() {
                0. => "C".into(),
                side if side < 0. => format!("{:.0}L", -side),
                side => format!("{side:.0}R"),
            },
            Self::Send(..) if value <= 0.005 => "–".into(),
            Self::Send(..) => format!("{:.0}%", value * 100.),
        }
    }

    fn parse(self, text: &str) -> Option<f64> {
        let [low, high] = self.range();
        let value = match self {
            Self::Volume(_) | Self::MasterVolume => numeric::parse_gain(text, high, -60.)?,
            // The knob reads "30L" on its own scale of 50, so a typed side uses it as well.
            Self::Pan(_) => numeric::parse_pan_on(text, 50., 50.)?,
            Self::Send(..) => numeric::Scale::Send.parse(text, high)?,
        };
        Some(value.clamp(low, high))
    }

    /// One pointer move. The bars follow the pointer along their width; a vertical move works as
    /// on a knob.
    fn drag(self, value: f64, delta: Vec2, width: f32, fine: bool) -> f64 {
        let [low, high] = self.range();
        let step = match self {
            Self::Pan(_) => -delta.y / 70.,
            _ => (delta.x / width.max(1.) - delta.y / 140.) * high as f32,
        };
        (value + f64::from(step) / if fine { 10. } else { 1. }).clamp(low, high)
    }

    /// Pan rests at the centre for a few pixels.
    fn rest(self, value: f64) -> f64 {
        if matches!(self, Self::Pan(_)) && value.abs() < 0.04 {
            0.
        } else {
            value
        }
    }

    fn automation(self, session: &ProjectSession) -> Option<Control<'_>> {
        let (track, target, key) = match self {
            Self::Volume(track) => (
                Some(track),
                AutomationTarget::Volume { track },
                AutomationLaneKey(0, -1, -1),
            ),
            Self::Pan(track) => (
                Some(track),
                AutomationTarget::Pan { track },
                AutomationLaneKey(1, -1, -1),
            ),
            Self::MasterVolume => (
                None,
                AutomationTarget::MasterVolume,
                AutomationLaneKey(0, -1, -1),
            ),
            Self::Send(..) => return None,
        };
        Some(Control {
            session,
            track,
            target,
            key,
            reset: self.command(self.default()),
        })
    }

    fn automated(self, session: &ProjectSession) -> bool {
        self.automation(session)
            .is_some_and(|control| track_faders::automated(session, control.track, control.key))
    }
}

#[derive(Clone, Copy)]
struct Held {
    stamp: Stamp,
    start: f64,
    /// The dragged value before the centre detent, so the detent cannot trap a slow drag.
    raw: f64,
    at: Pos2,
}

#[derive(Clone)]
struct Draft {
    stamp: Stamp,
    initial: String,
    text: String,
}

/// The values on one card, in order, so Tab can move between them.
#[derive(Clone, Default)]
struct Ring {
    frame: u64,
    shown: Vec<Id>,
    before: Vec<Id>,
}

fn join_ring(ui: &Ui, entry: Id) -> Id {
    let key = ui.id().with("compact-values");
    let frame = ui.ctx().cumulative_frame_nr();
    ui.data_mut(|data| {
        let ring = data.get_temp_mut_or_default::<Ring>(key);
        if ring.frame != frame {
            ring.before = std::mem::take(&mut ring.shown);
            ring.frame = frame;
        }
        if !ring.shown.contains(&entry) {
            ring.shown.push(entry);
        }
    });
    key
}

/// Show one value in `rect` and add its edits. A drag previews in the running mix and becomes one
/// command on release. `reading` is the value on screen, which can follow automation.
pub(crate) fn show(
    ui: &mut Ui,
    rect: Rect,
    session: &ProjectSession,
    level: Level,
    name: &str,
    reading: f64,
    commands: &mut Vec<Command>,
) {
    let stamp = session.stamp();
    let id = ui.id().with(("compact-level", stamp.generation, level));
    let entry = id.with("entry");
    let ring = join_ring(ui, entry);
    if ui.memory(|memory| memory.has_focus(entry) || memory.had_focus_last_frame(entry)) {
        let typed = type_value(ui, rect, (entry, ring), stamp, level, name, reading);
        commands.extend(typed.map(|value| level.command(value)));
        return;
    }
    let [low, high] = level.range();
    let mut value = reading.clamp(low, high);
    let mut response = project_focus(ui, ui.interact(rect, id, Sense::click_and_drag()))
        .on_hover_cursor(if matches!(level, Level::Pan(_)) {
            egui::CursorIcon::ResizeVertical
        } else {
            egui::CursorIcon::ResizeHorizontal
        });
    let (modifiers, cancel, released, pointer, origin) = ui.input(|input| {
        (
            input.modifiers,
            !input.focused
                || input.key_pressed(egui::Key::Escape)
                || input.pointer.button_down(egui::PointerButton::Secondary),
            input.pointer.primary_released(),
            input.pointer.latest_pos(),
            input.pointer.press_origin(),
        )
    });
    let fine = modifiers.shift || modifiers.command || modifiers.ctrl;
    let mut held = ui
        .data_mut(|data| data.remove_temp::<Option<Held>>(id))
        .flatten()
        // A send writes while it moves, so each step gives the project a new stamp.
        .filter(|held| {
            held.stamp == stamp
                || level.fader().is_none() && held.stamp.generation == stamp.generation
        });
    if response.drag_started_by(egui::PointerButton::Primary) && !modifiers.alt {
        held = origin.or(pointer).map(|at| Held {
            stamp,
            start: value,
            raw: value,
            at,
        });
    }
    let mut edit = None;
    let mut dragged = false;
    if let Some(mut held) = held.filter(|_| !cancel) {
        if let Some(pointer) = pointer {
            held.raw = level.drag(held.raw, pointer - held.at, rect.width(), fine);
            held.at = pointer;
        }
        value = level.rest(held.raw);
        let done = response.drag_stopped() && released;
        dragged = !done && response.dragged_by(egui::PointerButton::Primary);
        if let Some(fader) = level.fader() {
            if done || dragged {
                let command = level.command(value);
                crate::record::parameters::touch(ui.ctx(), stamp, command, done);
            }
            if dragged {
                track_faders::preview_touch(ui, stamp, fader, value);
            }
            if done && (value != held.start || level.automated(session)) {
                edit = Some(value);
            }
        } else if value != reading {
            edit = Some(value);
        }
        if dragged {
            ui.data_mut(|data| data.insert_temp(id, Some(held)));
        }
    } else if response.is_pointer_button_down_on() || response.drag_stopped() {
        // A cancelled drag stays quiet until the button is released.
    } else {
        let (steps, typed) = numeric::keyboard_steps(ui, &response);
        if let Some(typed) = typed {
            edit = Some(typed.clamp(low, high));
        } else if steps != 0. {
            edit = Some(((value * 100. + steps).round() / 100.).clamp(low, high));
        }
    }
    let bar = !matches!(level, Level::Pan(_));
    let live = response.hovered() || dragged;
    let readout = if bar {
        paint_bar(ui, rect, level, value, live, dragged)
    } else {
        paint_knob(ui, rect, level, value, live)
    };
    if numeric::rail_clicked(ui, &response) {
        let written = pointer.is_some_and(|at| readout.contains(at));
        if modifiers.alt {
            ui.memory_mut(|memory| memory.request_focus(entry));
        } else if numeric::double_click_reset(ui, &response, stamp) {
            if written {
                ui.memory_mut(|memory| memory.request_focus(entry));
            } else {
                edit = Some(level.default());
            }
        }
    }
    if let Some(shown) = edit.filter(|edit| edit.is_finite()) {
        value = shown;
        response.mark_changed();
        if value != reading || level.automated(session) {
            commands.push(level.command(value));
        }
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(response.enabled(), value, name);
        info.current_text_value = Some(level.text(value));
        info
    });
    numeric::describe_steps(ui, &response, value, [low, high]);
    if let Some(control) = level.automation(session) {
        control.show_with_entry(ui, &response, entry);
    } else if let Level::Send(_track, _bus) = level {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::send(ui, &response, _track, _bus.into());
        response.context_menu(|ui| {
            if ui.button(loc("Type value…")).clicked() {
                ui.memory_mut(|memory| memory.request_focus(entry));
                ui.close();
            }
            if ui.button(loc("Reset to default")).clicked() {
                if reading != level.default() {
                    commands.push(level.command(level.default()));
                }
                ui.close();
            }
        });
    }
}

/// The readout as a text field. Enter, Tab and a click elsewhere commit; Escape cancels.
fn type_value(
    ui: &mut Ui,
    rect: Rect,
    (id, ring): (Id, Id),
    stamp: Stamp,
    level: Level,
    name: &str,
    reading: f64,
) -> Option<f64> {
    // Tab writes the value before this one, which gives the project a new stamp. A field that
    // nothing was typed in yet starts over from the project as it is now.
    let previous = ui
        .data(|data| data.get_temp::<Draft>(id))
        .filter(|draft| draft.stamp == stamp || draft.text != draft.initial);
    let starting = previous.is_none();
    let mut draft = previous.unwrap_or_else(|| {
        let text = level.text(reading);
        Draft {
            stamp,
            initial: text.clone(),
            text,
        }
    });
    let cancel = draft.stamp != stamp
        || ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape));
    if cancel {
        ui.memory_mut(|memory| memory.surrender_focus(id));
        ui.data_mut(|data| data.remove::<Draft>(id));
        return None;
    }
    let step = ui.input_mut(|input| {
        if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab) {
            Some(-1)
        } else {
            input
                .consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                .then_some(1)
        }
    });
    if starting {
        numeric::select_all(ui, id, &draft.text);
    }
    let field = ui.place(
        rect,
        egui::TextEdit::singleline(&mut draft.text)
            .id(id)
            .font(numeric(10.))
            .margin(egui::Margin::symmetric(4, 0))
            .vertical_align(Align::Center)
            .lock_focus(true),
    );
    if starting {
        numeric::select_all(ui, id, &draft.text);
    }
    let label = format!("{name} value");
    field.widget_info(|| {
        let mut info = egui::WidgetInfo::text_edit(true, "", draft.text.as_str(), "");
        info.label = Some(label.clone());
        info
    });
    if step.is_none() && field.has_focus() {
        ui.data_mut(|data| data.insert_temp(id, draft));
        return None;
    }
    ui.data_mut(|data| data.remove::<Draft>(id));
    if let Some(step) = step {
        ui.memory_mut(|memory| memory.surrender_focus(id));
        let next = ui.data(|data| {
            let ring = data.get_temp::<Ring>(ring)?;
            let at = ring.before.iter().position(|&other| other == id)? as isize;
            let next = (at + step).rem_euclid(ring.before.len() as isize) as usize;
            Some(ring.before[next])
        });
        if let Some(next) = next {
            ui.memory_mut(|memory| memory.request_focus(next));
        }
    }
    (draft.text != draft.initial)
        .then(|| level.parse(&draft.text))
        .flatten()
        .filter(|&value| value != reading)
}

/// Returns where the written value is, with a few pixels to either side.
fn paint_bar(ui: &Ui, rect: Rect, level: Level, value: f64, live: bool, dragged: bool) -> Rect {
    let bar = Rect::from_center_size(
        rect.center(),
        vec2(rect.width(), rect.height().min(BAR_HEIGHT)),
    );
    let painter = ui.painter().with_clip_rect(bar.intersect(ui.clip_rect()));
    let ground = role_color("Well", color(WELL));
    let accent = color(AMBER);
    let fill = match (dragged, live) {
        (true, _) => mix(ground, accent, 0.45),
        (_, true) => mix(ground, accent, 0.25),
        _ => mix(ground, color(SUBTLE), 0.4),
    };
    let corner = radius(RadiusStep::ValueBar, 4);
    painter.rect_filled(bar, corner, ground);
    let [_, high] = level.range();
    let reach = bar.width() * (value / high).clamp(0., 1.) as f32;
    if reach > 0.5 {
        painter.rect_filled(
            Rect::from_min_size(bar.min, vec2(reach, bar.height())),
            corner,
            fill,
        );
    }
    let line = reach.clamp(1., (bar.width() - 1.).max(1.));
    painter.vline(
        bar.left() + line,
        bar.y_range(),
        Stroke::new(2., if live { accent } else { color(MUTED) }),
    );
    if bar.height() < 14. {
        return Rect::NOTHING;
    }
    let text = painter.layout_no_wrap(level.text(value), numeric(10.), color(INK));
    // Inside the fill when it fits, otherwise just past the line.
    let x = if text.size().x + 12. <= reach {
        6.
    } else {
        (reach + 6.).min(bar.width() - text.size().x - 4.)
    };
    let at = pos2(bar.left() + x, bar.center().y - text.size().y / 2.);
    let written = Rect::from_min_size(at, text.size());
    painter.galley(at, text, color(INK));
    Rect::from_x_y_ranges(written.left() - 4.0..=written.right() + 4., bar.y_range())
}

fn paint_knob(ui: &Ui, rect: Rect, level: Level, value: f64, live: bool) -> Rect {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let center = pos2(rect.left() + KNOB / 2., rect.center().y);
    let reach = KNOB / 2. - 1.;
    let direction = |pan: f32| {
        // Straight up is the centre; the sweep is 270 degrees.
        let angle = -PI / 2. + pan * PI * 0.75;
        vec2(angle.cos(), angle.sin())
    };
    let arc = |from: f32, to: f32, ink| {
        let points = (0..=16)
            .map(|step| center + direction(from + (to - from) * step as f32 / 16.) * reach)
            .collect();
        painter.line(points, Stroke::new(2., ink));
    };
    arc(-1., 1., role_color("KnobTrack", color(LINE)));
    let pan = value as f32;
    if pan.abs() > 1e-3 {
        arc(0., pan, if live { color(AMBER) } else { color(SUBTLE) });
    }
    painter.line_segment(
        [center, center + direction(pan) * (reach - 0.5)],
        Stroke::new(1.6, color(INK)),
    );
    painter.text(
        pos2(rect.left() + KNOB + 5., rect.center().y),
        Align2::LEFT_CENTER,
        level.text(value),
        numeric(9.),
        color(INK),
    );
    Rect::from_min_max(pos2(rect.left() + KNOB + 2., rect.top()), rect.max)
}

/// The two thin channels of a header, strip or column, along the longer side of `rect`. No track
/// means the master.
pub(crate) fn meter(
    ui: &mut Ui,
    rect: Rect,
    session: &ProjectSession,
    track: Option<TrackId>,
    name: &str,
    reading: Option<MixerLevel>,
    playing: bool,
) {
    let rails = if rect.width() > rect.height() {
        let height = (rect.height() - 1.) / 2.;
        [0., height + 1.]
            .map(|y| Rect::from_min_size(rect.min + vec2(0., y), vec2(rect.width(), height)))
    } else {
        let width = (rect.width() - 1.) / 2.;
        [0., width + 1.]
            .map(|x| Rect::from_min_size(rect.min + vec2(x, 0.), vec2(width, rect.height())))
    };
    let bus = track.map_or(levels::Bus::Master, levels::Bus::Track);
    let identity = (session.stamp().generation, bus);
    levels::meter(ui, rect, rails, identity, name, reading, playing);
}

/// Every track's volume and pan at `beat`, in manifest order, following their automation.
pub(crate) fn track_readings(
    ui: &Ui,
    session: &ProjectSession,
    song: &Song,
    beat: f64,
) -> Vec<[f64; 2]> {
    let curves = track_faders::curves(ui, session);
    song.tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let values = curves.get(index).map_or_else(
                || track_faders::Values::base(track),
                |curves| curves.at(beat, track, session.track_mix_overrides(track.id)),
            );
            [values.gain, values.pan]
        })
        .collect()
}
