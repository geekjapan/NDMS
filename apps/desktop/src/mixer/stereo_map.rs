// SPDX-License-Identifier: AGPL-3.0-only
// Plot, stereo clouds and gestures adapted from Nota's StereoMapView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{
    self, Align2, Color32, Context, Id, Painter, PointerButton, Pos2, Rect, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};
use ndms_engine::{NodeId, StereoMeasure, StereoReadback};
use ndms_remote::Fader;
use ndms_session::{AutomationLaneKey, Command, ProjectSession, Stamp, TrackId};

use super::{
    MixerInput, MixerSelection, Song, Track, numeric,
    track_faders::{self, Values},
};
use crate::{theme::*, workspace_ui::project_focus};

const MAX_GAIN: f64 = 1.5;
const QUIET_DB: f32 = -60.0;
const PHASE_ALARM: f32 = -0.05;
const HANDLE_RADIUS: f32 = 7.0;
const GESTURE: &str = "stereo-map-gesture";

#[derive(Clone, Copy, PartialEq)]
struct Position {
    pan: f64,
    volume: f64,
}

impl Position {
    fn point(self, plot: Rect) -> Pos2 {
        pos2(plot_x(plot, self.pan as f32), plot_y(plot, self.volume))
    }

    fn moved(self, plot: Rect, movement: Vec2, axis_lock: bool) -> Self {
        let mut dx = f64::from(2.0 * movement.x / plot.width());
        let mut dy = f64::from(movement.y / plot.height());
        if axis_lock {
            if dx.abs() > dy.abs() {
                dy = 0.0;
            } else {
                dx = 0.0;
            }
        }
        Self {
            pan: (self.pan + dx).clamp(-1.0, 1.0),
            volume: (self.volume.clamp(0.0, MAX_GAIN) - dy * MAX_GAIN).clamp(0.0, MAX_GAIN),
        }
    }

    fn commit(self, to: Self, track: TrackId, input: &mut MixerInput) {
        to.write([self.pan != to.pan, self.volume != to.volume], track, input);
    }

    fn write(self, [pan, volume]: [bool; 2], track: TrackId, input: &mut MixerInput) {
        if pan {
            input.commands.push(Command::SetPan {
                track,
                value: self.pan,
            });
        }
        if volume {
            input.commands.push(Command::SetVolume {
                track,
                value: self.volume,
            });
        }
    }
}

#[derive(Clone, Copy)]
struct Gesture {
    stamp: Stamp,
    track: TrackId,
    origin: Pos2,
    from: Position,
    current: Position,
    /// Pan and volume lanes that a hand on the dot takes over, moved or not.
    automated: [bool; 2],
}

impl Gesture {
    fn held(self) -> [bool; 2] {
        let [pan, volume] = self.automated;
        [
            pan || self.from.pan != self.current.pan,
            volume || self.from.volume != self.current.volume,
        ]
    }
}

struct Item<'a> {
    track: Option<TrackId>,
    name: &'a str,
    tone: Color32,
    position: Position,
    measure: Option<StereoMeasure>,
    muted: bool,
    dimmed: bool,
}

impl Item<'_> {
    fn audible(&self) -> Option<StereoMeasure> {
        self.measure
            .filter(|m| !self.muted && m.level_db >= QUIET_DB)
    }

    fn selection(&self) -> MixerSelection {
        self.track
            .map_or(MixerSelection::Master, MixerSelection::Track)
    }

    fn tooltip(&self) -> String {
        let gain = if self.position.volume > 0.0 {
            format!("{:+.1} dB", 20.0 * self.position.volume.log10())
        } else {
            "−∞ dB".into()
        };
        let mut tooltip = format!(
            "{}\nPan {:+.2} · Volume {gain}",
            self.name, self.position.pan,
        );
        if let Some(m) = self.measure {
            let level = if m.level_db >= QUIET_DB {
                format!("{:+.1} dBFS", m.level_db)
            } else {
                "below −60 dBFS".into()
            };
            tooltip.push_str(&format!(
                "\nBalance {:+.2} · Width {:.2}\nCorrelation {:+.2} · Level {level}",
                m.balance, m.width, m.correlation,
            ));
            if self.audible().is_some()
                && self.track.is_some()
                && (f64::from(m.balance) - self.position.pan).abs() > 0.15
            {
                tooltip.push_str("\nThe measured stereo image is off its pan.");
            }
        } else {
            tooltip.push_str("\nStereo measurement unavailable");
        }
        if self.muted {
            tooltip.push_str("\nMuted");
        } else if self.dimmed {
            tooltip.push_str("\nDimmed by solo");
        }
        tooltip
    }
}

fn plot_x(plot: Rect, pan: f32) -> f32 {
    plot.left() + ((pan.clamp(-1.0, 1.0) + 1.0) * 0.5) * plot.width()
}

fn plot_y(plot: Rect, volume: f64) -> f32 {
    plot.bottom() - (volume.clamp(0.0, MAX_GAIN) / MAX_GAIN) as f32 * plot.height()
}

pub(crate) fn cancel_gesture(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Gesture>(Id::new(GESTURE)));
}

pub(crate) fn mix_previews(ctx: &Context, stamp: Stamp) -> impl Iterator<Item = (Fader, f64)> {
    ctx.data(|data| data.get_temp::<Gesture>(Id::new(GESTURE)))
        .filter(move |drag| drag.stamp == stamp)
        .into_iter()
        .flat_map(|drag| {
            let [pan, volume] = drag.held();
            [
                pan.then_some((Fader::Pan(drag.track), drag.current.pan)),
                volume.then_some((Fader::Volume(drag.track), drag.current.volume)),
            ]
            .into_iter()
            .flatten()
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ui: &mut Ui,
    song: &Song,
    session: &ProjectSession,
    selected: Option<MixerSelection>,
    stereo: Option<&StereoReadback>,
    levels: &[Option<ndms_engine::MixerLevel>],
    playing: bool,
    master_position: [f64; 2],
    track_values: impl Fn(&Track, usize) -> Values,
    input: &mut MixerInput,
) {
    let master_measure = stereo.and_then(|stereo| stereo.measure(NodeId::Master));
    let manifest = session.document().manifest();
    let master = Item {
        track: None,
        name: manifest["master"]["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("Master"),
        tone: role("Accent"),
        position: Position {
            pan: master_position[0],
            volume: master_position[1],
        },
        measure: master_measure,
        muted: false,
        dimmed: false,
    };
    let any_solo = song
        .tracks
        .iter()
        .any(|track| track.kind != "Group" && track.solo);
    let mut items: Vec<_> = song
        .tracks
        .iter()
        .filter(|track| track.kind != "Group")
        .map(|track| {
            let index = session.track_index(track.id);
            let values =
                index.map_or_else(|| Values::base(track), |index| track_values(track, index));
            let measure = index.and_then(|index| {
                let peak = levels
                    .get(index)
                    .copied()
                    .flatten()
                    .map_or([0.0; 2], |level| level.peak);
                (playing || peak[0].max(peak[1]) > 0.0)
                    .then(|| stereo?.measure(NodeId::Track(index)))
                    .flatten()
            });
            Item {
                track: Some(track.id),
                name: &track.title,
                tone: track_color(track.color),
                position: Position {
                    pan: values.pan,
                    volume: values.gain,
                },
                measure,
                muted: track.mute,
                dimmed: any_solo && !track.solo && track.kind != "Return",
            }
        })
        .collect();
    items.sort_by(|a, b| {
        let level = |item: &Item<'_>| item.measure.map_or(f32::NEG_INFINITY, |m| m.level_db);
        (Some(a.selection()) == selected)
            .cmp(&(Some(b.selection()) == selected))
            .then(level(a).total_cmp(&level(b)))
    });
    let stamp = session.stamp();
    let key = Id::new(GESTURE);
    let mut gesture = ui
        .data(|data| data.get_temp::<Gesture>(key))
        .filter(|gesture| gesture.stamp == stamp && session.track_index(gesture.track).is_some());
    let cancel_drag = ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape));
    if cancel_drag {
        gesture = None;
    }

    let width = ui.available_width();
    let (well, _) = ui.allocate_exact_size(vec2(width, 132.0), Sense::hover());
    let plot = Rect::from_min_max(well.min + vec2(38.0, 14.0), well.max - vec2(26.0, 21.0));
    let painter = ui.painter().with_clip_rect(well);
    painter.rect(
        well,
        5.0,
        role("BgSunken"),
        Stroke::new(1.0, role("BorderDefault")),
        egui::StrokeKind::Inside,
    );
    draw_grid(&painter, plot);
    for item in std::iter::once(&master).chain(&items) {
        let position = gesture
            .filter(|gesture| item.track == Some(gesture.track))
            .map_or(item.position, |gesture| gesture.current);
        if let Some(measure) = item.audible() {
            let width = measure.width.max(0.016) * plot.width();
            let alpha = (0.10 + 0.32 * ((measure.level_db + 60.0) / 54.0).clamp(0.0, 1.0))
                * if item.dimmed { 0.35 } else { 1.0 };
            let stroke = if measure.correlation < PHASE_ALARM {
                role("Danger")
            } else {
                item.tone
            };
            painter.add(egui::Shape::ellipse_filled(
                pos2(plot_x(plot, measure.balance), plot_y(plot, position.volume)),
                vec2(width * 0.5, 11.0),
                item.tone.gamma_multiply(alpha),
            ));
            painter.add(egui::Shape::ellipse_stroke(
                pos2(plot_x(plot, measure.balance), plot_y(plot, position.volume)),
                vec2(width * 0.5, 11.0),
                Stroke::new(1.0, stroke), // StereoMapView.cs:309
            ));
        }
    }
    let mut labels = Vec::with_capacity(items.len() + 1);
    for item in std::iter::once(&master).chain(&items) {
        let current = gesture.filter(|gesture| item.track == Some(gesture.track));
        let point = current
            .map_or(item.position, |gesture| gesture.current)
            .point(plot);
        let response = ui.interact(
            Rect::from_center_size(point, vec2(24.0, 24.0)),
            ui.id().with(("stereo-map", stamp.generation, item.track)),
            if item.track.is_some() {
                Sense::click_and_drag()
            } else {
                Sense::click()
            },
        );
        let selected = Some(item.selection()) == selected;
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Button,
                true,
                selected,
                format!("Stereo Map · {}", item.name),
            )
        });
        let response = project_focus(ui, response).on_hover_cursor(if item.track.is_some() {
            egui::CursorIcon::Move
        } else {
            egui::CursorIcon::PointingHand
        });
        if current.is_none() {
            response.clone().on_hover_text(item.tooltip());
        }
        let mut position = current.map_or(item.position, |gesture| gesture.current);
        if response.clicked()
            || (item.track.is_none()
                && response.is_pointer_button_down_on()
                && ui.input(|input| input.pointer.button_pressed(PointerButton::Primary)))
        {
            input.selection = Some(item.selection());
        }
        if let Some(track) = item.track {
            let mut type_value = false;
            if response.double_clicked_by(PointerButton::Primary) {
                egui::Popup::close_id(ui.ctx(), response.id.with("entry"));
                let alt = ui.input(|input| input.modifiers.alt);
                let reset = if alt {
                    Position {
                        volume: 1.0,
                        ..item.position
                    }
                } else {
                    Position {
                        pan: 0.0,
                        ..item.position
                    }
                };
                item.position.commit(reset, track, input);
            } else if response.clicked_by(PointerButton::Primary) {
                type_value = ui.input(|input| input.modifiers.alt);
            }
            // Nota opens the gesture on the press and an Option press types (StereoMapView.cs:467-494).
            if !cancel_drag
                && (track_faders::pressed(ui, &response)
                    || gesture.is_none() && response.drag_started_by(PointerButton::Primary))
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            {
                gesture = Some(Gesture {
                    stamp,
                    track,
                    origin,
                    from: item.position,
                    current: item.position,
                    automated: [1, 0].map(|target| {
                        let key = AutomationLaneKey(target, -1, -1);
                        track_faders::automated(session, Some(track), key)
                    }),
                });
            }
            if (response.dragged_by(PointerButton::Primary)
                || response.drag_stopped_by(PointerButton::Primary))
                && let Some(drag) = gesture.as_mut().filter(|drag| drag.track == track)
            {
                let (pointer, shift) =
                    ui.input(|input| (input.pointer.latest_pos(), input.modifiers.shift));
                if let Some(pointer) = pointer {
                    let scale = ui
                        .ctx()
                        .layer_transform_from_global(response.layer_id)
                        .map_or(1.0, |transform| transform.scaling);
                    drag.current = drag
                        .from
                        .moved(plot, (pointer - drag.origin) * scale, shift);
                }
                position = drag.current;
            }
            if (response.drag_stopped_by(PointerButton::Primary)
                || response.clicked_by(PointerButton::Primary))
                && let Some(drag) = gesture.take_if(|drag| drag.track == track)
                && !response.double_clicked_by(PointerButton::Primary)
            {
                let [pan, volume] = drag.held();
                if pan {
                    crate::record::parameters::caught(
                        ui.ctx(),
                        stamp,
                        Command::SetPan {
                            track,
                            value: drag.from.pan,
                        },
                    );
                }
                if volume {
                    crate::record::parameters::caught(
                        ui.ctx(),
                        stamp,
                        Command::SetVolume {
                            track,
                            value: drag.from.volume,
                        },
                    );
                }
                drag.current.write([pan, volume], track, input);
            }
            response.context_menu(|ui| {
                if ui.button(loc("Type value…")).clicked() {
                    type_value = true;
                    ui.close();
                }
                if ui.button(loc("Center pan")).clicked() {
                    item.position.commit(
                        Position {
                            pan: 0.0,
                            ..item.position
                        },
                        track,
                        input,
                    );
                    ui.close();
                }
                if ui.button(loc("Reset volume to 0 dB")).clicked() {
                    item.position.commit(
                        Position {
                            volume: 1.0,
                            ..item.position
                        },
                        track,
                        input,
                    );
                    ui.close();
                }
            });
            if let Some(edited) = typed_position(ui, &response, stamp, item.position, type_value) {
                item.position.commit(edited, track, input);
            }
        }
        let point = position.point(plot);
        if selected {
            painter.circle_stroke(point, 11.0, Stroke::new(2.0, role("Accent")));
        }
        let dimmed = item.muted || item.dimmed;
        let border = if !dimmed && item.audible().is_some_and(|m| m.correlation < PHASE_ALARM) {
            role("Danger")
        } else {
            role("BgSunken")
        };
        painter.circle(
            point,
            HANDLE_RADIUS,
            if dimmed {
                role("SurfaceHover")
            } else {
                item.tone
            },
            Stroke::new(2.0, border),
        );
        // StereoMapView.cs:329.
        let galley = painter.layout(
            item.name.into(),
            readable(10.0),
            if dimmed {
                role("TextDisabled")
            } else if selected {
                role("TextPrimary")
            } else {
                role("TextSecondary")
            },
            80.0,
        );
        let x = if point.x + 12.0 + galley.size().x <= well.right() {
            point.x + 12.0
        } else {
            point.x - 12.0 - galley.size().x
        };
        let rect = Rect::from_min_size(pos2(x, point.y - 6.0), vec2(galley.size().x, 12.0));
        labels.push((rect, galley));
    }
    let mut occupied = Vec::<Rect>::new();
    for (rect, galley) in labels.into_iter().rev() {
        if !occupied.iter().any(|area| area.intersects(rect)) {
            occupied.push(rect);
            painter
                .with_clip_rect(rect)
                .galley(rect.min, galley, role("TextSecondary"));
        }
    }
    let down = ui.input(|input| input.pointer.primary_down());
    ui.data_mut(|data| {
        if let Some(gesture) = gesture.filter(|_| down) {
            data.insert_temp(key, gesture);
        } else {
            data.remove::<Gesture>(key);
        }
    });
    // The bar rests at mono until the master plays (StereoMapView.cs:362-363).
    correlation(ui, master.audible().map_or(1., |m| m.correlation));
    if stereo.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
}

fn typed_position(
    ui: &Ui,
    response: &egui::Response,
    stamp: Stamp,
    position: Position,
    open: bool,
) -> Option<Position> {
    let id = response.id.with("entry");
    if !open && !egui::Popup::is_id_open(ui.ctx(), id) {
        return None;
    }
    let initial = [
        format!("{:.2}", position.pan),
        if position.volume == 0.0 {
            "−∞".into()
        } else {
            format!("{:.2}", 20.0 * position.volume.log10())
        },
    ];
    let mut draft = ui
        .data(|data| data.get_temp::<(Stamp, [String; 2])>(id))
        .filter(|(owner, _)| *owner == stamp)
        .map(|(_, draft)| draft);
    if open {
        draft = Some(initial.clone());
    }
    let Some(mut draft) = draft else {
        egui::Popup::close_id(ui.ctx(), id);
        return None;
    };
    let mut result = None;
    egui::Popup::from_response(response)
        .id(id)
        .open_memory(open.then_some(egui::SetOpenCommand::Bool(true)))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for (i, (value, label)) in draft.iter_mut().zip(["Pan", "Volume (dB)"]).enumerate() {
                ui.horizontal(|ui| {
                    let label = ui.label(label);
                    let mut field = egui::TextEdit::singleline(value)
                        .id(id.with(i))
                        .desired_width(70.0)
                        .show(ui);
                    field.response = field.response.labelled_by(label.id);
                    if open && i == 0 {
                        field.response.request_focus();
                        field
                            .state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(value.chars().count()),
                            )));
                        field.state.store(ui.ctx(), field.response.id);
                    }
                });
            }
            let pan = if draft[0] == initial[0] {
                Some(position.pan)
            } else {
                numeric::parse_pan(&draft[0], 1.0)
            };
            let volume = if draft[1] == initial[1] {
                Some(position.volume)
            } else {
                numeric::parse_gain(&draft[1], MAX_GAIN, f64::NEG_INFINITY)
            };
            let edit = pan
                .zip(volume)
                .map(|(pan, volume)| Position { pan, volume });
            let apply = ui.add_enabled(edit.is_some(), egui::Button::new(loc("Apply")));
            let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (apply.clicked() || enter) && edit.is_some() {
                result = edit;
                ui.close();
            }
        });
    let still_open = egui::Popup::is_id_open(ui.ctx(), id);
    ui.data_mut(|data| {
        if still_open {
            data.insert_temp(id, (stamp, draft));
        } else {
            data.remove::<(Stamp, [String; 2])>(id);
        }
    });
    result
}

fn draw_grid(painter: &Painter, plot: Rect) {
    let strong = role("BorderDefault");
    let weak = role("GridBeat");
    for (pan, label) in [
        (-1.0, "L100"),
        (-0.5, "L50"),
        (0.0, "C"),
        (0.5, "R50"),
        (1.0, "R100"),
    ] {
        let x = plot_x(plot, pan);
        painter.vline(
            x,
            plot.y_range(),
            Stroke::new(1.0, if pan == 0.0 { strong } else { weak }),
        );
        painter.text(
            pos2(x, plot.bottom() + 6.0),
            Align2::CENTER_TOP,
            label,
            numeric(8.0),
            role("TextTertiary"),
        );
    }
    for (db, label) in [
        (20.0 * MAX_GAIN.log10(), "+3.5"),
        (0.0, "0 dB"),
        (-6.0, "−6"),
        (-12.0, "−12"),
        (-24.0, "−24"),
    ] {
        let y = plot_y(plot, 10f64.powf(db / 20.0));
        painter.hline(
            plot.x_range(),
            y,
            Stroke::new(1.0, if db == 0.0 { strong } else { weak }),
        );
        painter.text(
            pos2(plot.left() - 5.0, y),
            Align2::RIGHT_CENTER,
            label,
            numeric(8.0),
            role("TextTertiary"),
        );
    }
}

fn correlation(ui: &mut Ui, correlation: f32) {
    let negative = correlation < PHASE_ALARM;
    // StereoMapView.cs:365, 370.
    let ink = role(if negative { "Danger" } else { "Success" });
    let reading = role(if negative { "Danger" } else { "TextSecondary" });
    ui.horizontal(|ui| {
        let label = format!("Master correlation {correlation:+.2}");
        ui.label(digits(label, 10.0).color(reading))
            .on_hover_text(loc("Master phase correlation ranges from −1 to +1."));
        let (rail, _) =
            ui.allocate_exact_size(vec2(ui.available_width().min(180.0), 6.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rail, 2.0, role("BgSunken"));
        let mid = rail.center().x;
        let x = mid + rail.width() * 0.5 * correlation.clamp(-1.0, 1.0);
        painter.rect_filled(
            Rect::from_x_y_ranges(mid.min(x)..=mid.max(x), rail.y_range()),
            1.0,
            ink,
        );
        painter.vline(
            rail.center().x,
            rail.y_range(),
            Stroke::new(1.0, role("BorderStrong")),
        );
    });
}

#[cfg(test)]
mod tests;
