// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Geometry and pointer behavior follow MosaicViews.cs at ea4778c2.

use super::*;
use eframe::egui::{Color32, CursorIcon, Event, Pos2, Response, Stroke, StrokeKind, Vec2};

#[derive(Clone, Copy)]
enum Part {
    Move,
    Left,
    Right,
    Top,
    Bottom,
}

impl Part {
    fn at(tile: Rect, point: Pos2) -> Self {
        if tile.width() > 10.0 {
            if (point.x - tile.left()).abs() <= 4.0 {
                return Self::Left;
            }
            if (point.x - tile.right()).abs() <= 4.0 {
                return Self::Right;
            }
        }
        if tile.height() > 10.0 {
            if (point.y - tile.top()).abs() <= 3.0 {
                return Self::Top;
            }
            if (point.y - tile.bottom()).abs() <= 3.0 {
                return Self::Bottom;
            }
        }
        Self::Move
    }

    fn cursor(self) -> CursorIcon {
        match self {
            Self::Move => CursorIcon::Move,
            Self::Left | Self::Right => CursorIcon::ResizeHorizontal,
            Self::Top | Self::Bottom => CursorIcon::ResizeVertical,
        }
    }

    fn edit(self, mut zone: MosaicZoneLayout, delta: Vec2) -> MosaicZoneLayout {
        let dk = delta.x.round_ties_even() as i16;
        let dv = (-delta.y).round_ties_even() as i16;
        let [kl, kh] = zone.keys.map(i16::from);
        let [vl, vh] = zone.velocities.map(i16::from);
        match self {
            Self::Move => {
                let dk = dk.clamp(-kl, 127 - kh);
                let dv = dv.clamp(-vl, 127 - vh);
                zone.keys = [(kl + dk) as u8, (kh + dk) as u8];
                zone.velocities = [(vl + dv) as u8, (vh + dv) as u8];
            }
            Self::Left => zone.keys[0] = kl.saturating_add(dk).clamp(0, kh) as u8,
            Self::Right => zone.keys[1] = kh.saturating_add(dk).clamp(kl, 127) as u8,
            Self::Top => zone.velocities[1] = vh.saturating_add(dv).clamp(vl, 127) as u8,
            Self::Bottom => zone.velocities[0] = vl.saturating_add(dv).clamp(0, vh) as u8,
        }
        zone
    }
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub(super) index: usize,
    pub(super) preview: MosaicZoneLayout,
    original: MosaicZoneLayout,
    part: Part,
    origin: Pos2,
    step: Vec2,
    stamp: Stamp,
    frame: u64,
    moved: bool,
    cycle: bool,
}

#[derive(Clone, Copy)]
enum Capture {
    Tile(Drag),
    Key(HeldKey),
}

pub(super) struct Map {
    bounds: Rect,
    plot: Rect,
    keys: std::ops::RangeInclusive<u8>,
    mini: bool,
    /// Keys to point out on the keyboard, such as those in a gap.
    flagged: Vec<u8>,
}

/// A mapping that nothing plays yet, each zone in its own colour.
pub(crate) fn show_mapping(
    ui: &mut Ui,
    size: Vec2,
    zones: &[(MosaicZoneLayout, Color32)],
    flagged: Vec<u8>,
) {
    let (bounds, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let layouts: Vec<_> = zones.iter().map(|(zone, _)| *zone).collect();
    let map = Map {
        flagged,
        ..Map::new(bounds, &layouts, false)
    };
    if map.plot.width() <= 0.0 || !ui.is_rect_visible(bounds) {
        return;
    }
    let painter = ui.painter_at(bounds);
    let tiles = painter.with_clip_rect(map.plot);
    map.background(&tiles);
    let mut roots = [false; 128];
    for (zone, color) in zones {
        roots[usize::from(zone.root)] = true;
        tiles.rect(
            map.tile(*zone),
            1.0,
            theme::color(theme::CONTROL),
            Stroke::new(1.0, theme::color(*color)),
            StrokeKind::Inside,
        );
    }
    map.axes(&painter, roots, None, None);
}

impl Map {
    pub(super) fn new(bounds: Rect, zones: &[MosaicZoneLayout], mini: bool) -> Self {
        let [mut lo, mut hi] = zones
            .iter()
            .map(|zone| zone.keys)
            .reduce(|[lo, hi], [next_lo, next_hi]| [lo.min(next_lo), hi.max(next_hi)])
            .unwrap_or([36, 84]);
        lo = lo / 12 * 12;
        hi = (hi.div_ceil(12) * 12).min(127);
        while hi - lo < 48 {
            lo = lo.saturating_sub(12);
            if hi - lo < 48 {
                hi = (hi + 12).min(127);
            }
        }
        let axis = if mini || bounds.width() < 45.0 {
            0.0
        } else {
            20.0
        };
        let plot = Rect::from_min_max(
            bounds.min + vec2(axis, 0.0),
            bounds.max - vec2(0.0, if mini { 9.0 } else { 24.0 }),
        );
        Self {
            bounds,
            plot,
            keys: lo..=hi,
            mini,
            flagged: Vec::new(),
        }
    }

    fn step(&self) -> Vec2 {
        vec2(
            self.plot.width() / self.keys.len() as f32,
            self.plot.height() / 128.0,
        )
    }

    fn tile(&self, zone: MosaicZoneLayout) -> Rect {
        let offset = |key, vel| {
            self.plot.min
                + self.step()
                    * vec2(
                        f32::from(key) - f32::from(*self.keys.start()),
                        128.0 - f32::from(vel),
                    )
        };
        Rect::from_min_max(
            offset(u16::from(zone.keys[0]), u16::from(zone.velocities[1]) + 1),
            offset(u16::from(zone.keys[1]) + 1, zone.velocities[0].into()),
        )
    }

    fn hit(
        &self,
        zones: &[MosaicZoneLayout],
        selection: &Selection,
        pos: Pos2,
    ) -> Option<(usize, Part)> {
        if !self.plot.contains(pos) {
            return None;
        }
        selection
            .zone
            .into_iter()
            .chain((0..zones.len()).rev())
            .find_map(|index| {
                let zone = zones[index];
                let tile = self.tile(zone);
                (zone.release == selection.release && tile.expand(2.0).contains(pos))
                    .then(|| (index, Part::at(tile, pos)))
            })
    }

    fn key_at(&self, pos: Pos2) -> Option<u8> {
        let keyboard = Rect::from_min_max(self.plot.left_bottom(), self.bounds.max);
        keyboard.contains(pos).then(|| {
            let offset = ((pos.x - self.plot.left()) / self.step().x).floor() as u8;
            self.keys
                .start()
                .saturating_add(offset)
                .min(*self.keys.end())
        })
    }

    pub(super) fn interact(
        &self,
        ui: &Ui,
        zones: &[MosaicZoneLayout],
        response: &Response,
        selection: &mut Selection,
        (stamp, target): (Stamp, Target),
        commands: &mut Vec<Command>,
    ) -> Option<Drag> {
        let id = response.id.with("mosaic-capture");
        let frame = ui.ctx().cumulative_frame_nr();
        let (pressed, down, released, origin, pos, lost, cancel) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.primary_pressed(),
                pointer.primary_down(),
                pointer.primary_released(),
                pointer.press_origin(),
                pointer.interact_pos(),
                !input.focused
                    || input.events.contains(&Event::WindowFocused(false))
                    || input.events.contains(&Event::PointerGone),
                input.key_pressed(egui::Key::Escape),
            )
        });
        let capture = ui.data_mut(|data| {
            let capture = data.get_temp::<Capture>(id);
            data.remove::<Capture>(id);
            capture
        });
        if !response.enabled()
            || !ui.is_rect_visible(self.bounds)
            || self.plot.width() <= 0.0
            || cancel
        {
            return None;
        }
        let mut capture = capture.filter(|capture| match capture {
            Capture::Tile(drag) => {
                drag.stamp == stamp
                    && frame.saturating_sub(drag.frame) <= 1
                    && zones.get(drag.index) == Some(&drag.original)
                    && drag.original.release == selection.release
            }
            Capture::Key(held) => held.stamp == stamp && frame.saturating_sub(held.frame) <= 1,
        });
        if !lost
            && pressed
            && (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
            && let Some(origin) = origin.or_else(|| response.interact_pointer_pos())
        {
            if let Some((index, part)) = self.hit(zones, selection, origin) {
                let zone = zones[index];
                capture = Some(Capture::Tile(Drag {
                    index,
                    preview: zone,
                    original: zone,
                    part,
                    origin,
                    step: self.step(),
                    stamp,
                    frame,
                    moved: false,
                    cycle: selection.zone == Some(index) && matches!(part, Part::Move),
                }));
                selection.zone = Some(index);
            } else if matches!(target, Target::Track { .. })
                && ui.ctx().viewport_id() == egui::ViewportId::ROOT
                && let Some(pitch) = self.key_at(origin)
            {
                capture = Some(Capture::Key(HeldKey {
                    frame,
                    target,
                    stamp,
                    pitch,
                }));
            }
        }

        match capture {
            Some(Capture::Tile(mut drag)) => {
                if !lost && let Some(pos) = pos {
                    let offset = pos - drag.origin;
                    drag.moved |= offset.x.abs() + offset.y.abs() >= 3.0;
                    if drag.moved {
                        drag.preview = drag.part.edit(drag.original, offset / drag.step);
                    }
                }
                if lost || released {
                    if drag.preview != drag.original {
                        commands.push(target.command(MosaicEdit::ZoneStackBounds {
                            index: drag.index,
                            keys: drag.preview.keys,
                            velocities: drag.preview.velocities,
                        }));
                        return Some(drag);
                    }
                    if !lost && !drag.moved && drag.cycle && !response.double_clicked() {
                        selection.zone =
                            (drag.index + 1..zones.len())
                                .chain(0..=drag.index)
                                .find(|&index| {
                                    let zone = zones[index];
                                    zone.release == drag.original.release
                                        && zone.keys == drag.original.keys
                                        && zone.velocities == drag.original.velocities
                                });
                    }
                } else if down {
                    drag.frame = frame;
                    ui.ctx().set_cursor_icon(drag.part.cursor());
                    ui.data_mut(|data| data.insert_temp(id, Capture::Tile(drag)));
                    return Some(drag);
                }
            }
            Some(Capture::Key(mut held)) if down && !released && !lost => {
                held.frame = frame;
                ui.data_mut(|data| {
                    data.insert_temp(id, Capture::Key(held));
                    data.insert_temp(audition_id(), held);
                });
            }
            _ => {
                if let Some(pos) = response.hover_pos() {
                    if let Some((_, part)) = self.hit(zones, selection, pos) {
                        ui.ctx().set_cursor_icon(part.cursor());
                    } else if self.key_at(pos).is_some() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                }
            }
        }
        None
    }

    pub(super) fn draw(
        &self,
        ui: &Ui,
        zones: &[MosaicZoneLayout],
        selection: &Selection,
        drag: Option<&Drag>,
        activity: Option<MosaicActivity<'_>>,
    ) {
        if self.plot.width() <= 0.0 || !ui.is_rect_visible(self.bounds) {
            return;
        }
        let painter = ui.painter_at(self.bounds);
        let tiles = painter.with_clip_rect(self.plot);
        let color = theme::color;
        self.background(&tiles);

        let mut sounding = std::collections::BTreeMap::new();
        if let Some(activity) = activity {
            for (index, state) in activity.zones() {
                sounding
                    .entry(index)
                    .and_modify(|old: &mut u8| *old = (*old).min(state))
                    .or_insert(state);
            }
        }
        let mut roots = [false; 128];
        let mut visible = false;
        let layout = |zone: MosaicZoneLayout| {
            drag.filter(|drag| drag.original.stacked_with(zone))
                .map_or(zone, |drag| MosaicZoneLayout {
                    keys: drag.preview.keys,
                    velocities: drag.preview.velocities,
                    ..zone
                })
        };
        for (index, &zone) in zones
            .iter()
            .enumerate()
            .filter(|(_, zone)| zone.release == selection.release)
        {
            roots[usize::from(zone.root)] = true;
            visible = true;
            if Some(index) == selection.zone || sounding.contains_key(&index) {
                continue;
            }
            let tile = self.tile(layout(zone));
            tiles.rect(
                tile,
                1.0,
                color(theme::CONTROL),
                Stroke::new(1.0, color(theme::LINE)),
                StrokeKind::Inside,
            );
            if (zone.exclusive_group != 0 || zone.off_by != 0)
                && tile.width() > 5.0
                && tile.height() > 5.0
            {
                tiles.rect_stroke(
                    tile.shrink(2.0),
                    1.0,
                    Stroke::new(1.0, color(theme::MUTED)),
                    StrokeKind::Inside,
                );
            }
        }
        for (index, &state) in &sounding {
            if let Some(&zone) = zones
                .get(*index)
                .filter(|zone| zone.release == selection.release)
            {
                let strength = [0.9, 0.55, 0.32]
                    .get(usize::from(state))
                    .copied()
                    .unwrap_or(0.32);
                tiles.rect_filled(
                    self.tile(layout(zone)),
                    1.0,
                    color(theme::AMBER).gamma_multiply(strength),
                );
            }
        }
        if let Some(index) = selection.zone {
            let zone = layout(zones[index]);
            let tile = self.tile(zone);
            if !sounding.contains_key(&index) {
                tiles.rect_filled(tile, 1.0, color(theme::AMBER_WELL));
            }
            tiles.rect_stroke(
                tile,
                1.0,
                Stroke::new(1.5, color(theme::AMBER)),
                StrokeKind::Inside,
            );
            if !self.mini && tile.width() >= 20.0 && tile.height() >= 12.0 {
                tiles.text(
                    tile.center(),
                    Align2::CENTER_CENTER,
                    note_name(zone.root),
                    FontId::monospace(9.0),
                    color(if sounding.contains_key(&index) {
                        theme::WELL
                    } else {
                        theme::AMBER
                    }),
                );
            }
        }
        if !visible {
            tiles.text(
                self.plot.center(),
                Align2::CENTER_CENTER,
                if selection.release {
                    "No release zones"
                } else {
                    "No attack zones"
                },
                FontId::monospace(10.0),
                color(theme::MUTED),
            );
        }
        self.axes(
            &painter,
            roots,
            activity,
            ui.data(|data| data.get_temp::<HeldKey>(audition_id())),
        );
    }

    fn background(&self, painter: &egui::Painter) {
        painter.rect(
            self.plot,
            3.0,
            theme::color(theme::WELL),
            Stroke::new(1.0, theme::color(theme::LINE)),
            StrokeKind::Inside,
        );
        for key in self.keys.clone().skip(1).filter(|key| key % 12 == 0) {
            let x = self.plot.left() + f32::from(key - self.keys.start()) * self.step().x;
            painter.vline(
                x,
                self.plot.y_range(),
                Stroke::new(1.0, theme::color(theme::GRID)),
            );
        }
    }

    fn axes(
        &self,
        painter: &egui::Painter,
        roots: [bool; 128],
        activity: Option<MosaicActivity<'_>>,
        held: Option<HeldKey>,
    ) {
        let color = theme::color;
        if self.plot.left() > self.bounds.left() {
            for (velocity, align) in [
                (127, Align2::RIGHT_TOP),
                (64, Align2::RIGHT_CENTER),
                (1, Align2::RIGHT_BOTTOM),
            ] {
                let y = self.plot.top() + (127.0 - velocity as f32) * self.step().y;
                painter.text(
                    pos2(self.plot.left() - 3.0, y),
                    align,
                    velocity.to_string(),
                    FontId::monospace(8.0),
                    color(theme::MUTED),
                );
            }
        }
        let width = self.step().x;
        let top = self.plot.bottom() + 1.0;
        let height = if self.mini { 7.0 } else { 11.0 };
        for key in self.keys.clone() {
            let x = self.plot.left() + f32::from(key - self.keys.start()) * width;
            let black = matches!(key % 12, 1 | 3 | 6 | 8 | 10);
            let playing = activity.is_some_and(|activity| activity.key(key))
                || held.is_some_and(|held| held.pitch == key);
            let fill = if playing {
                theme::AMBER
            } else if self.flagged.contains(&key) {
                theme::DANGER
            } else if black {
                theme::PANEL
            } else {
                theme::MUTED
            };
            painter.rect_filled(
                Rect::from_min_size(
                    pos2(x, top),
                    vec2(width * 0.9, if black { height * 0.62 } else { height }),
                ),
                0.0,
                color(fill),
            );
            if !self.mini && roots[usize::from(key)] {
                painter.hline(
                    x..=(x + width * 0.9),
                    top + height + 1.0,
                    Stroke::new(1.0, color(theme::INK)),
                );
            }
            if !self.mini
                && key % 12 == 0
                && 12.0 * width >= 18.0
                && x + 14.0 <= self.bounds.right()
            {
                painter.text(
                    pos2(x, top + height + 2.0),
                    Align2::LEFT_TOP,
                    note_name(key),
                    FontId::monospace(8.0),
                    color(theme::MUTED),
                );
            }
        }
    }
}
