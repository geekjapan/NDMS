// SPDX-License-Identifier: AGPL-3.0-only
// Group folding follows Nota MixerView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::arrangement::Outline;

fn fold_button(ui: &mut Ui, track: &Track, folded: bool, suffix: &str) -> bool {
    fold_button_response(ui, track, folded, suffix).clicked()
}

pub(crate) fn fold_button_response(
    ui: &mut Ui,
    track: &Track,
    folded: bool,
    suffix: &str,
) -> egui::Response {
    let label = format!(
        "{} {}{suffix}",
        if folded { "Expand" } else { "Collapse" },
        track.title,
    );
    let response = ui
        .add_sized([15.0, 18.0], egui::Button::new("").frame(false))
        .on_hover_text(&label);
    // Drawn like Nota's chevron (Controls/Glyph.cs:165, 248-256), since not every font has one.
    let at = response.rect.center();
    let points = if folded {
        [vec2(-1.26, -2.7), vec2(1.44, 0.), vec2(-1.26, 2.7)]
    } else {
        [vec2(-2.7, -1.26), vec2(0., 1.44), vec2(2.7, -1.26)]
    };
    let ink = ui.style().interact(&response).text_color();
    ui.painter().line(
        points.map(|point| at + point).to_vec(),
        egui::Stroke::new(1., ink),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
    });
    let response = project_focus(ui, response);
    if response.clicked() {
        ui.data_mut(|data| data.remove::<u64>(latch(track)));
    }
    response
}

const BAND: f32 = 14.;

#[derive(Clone, Copy, Default)]
pub(super) struct Group {
    descendants: usize,
    last: usize,
    solo: bool,
    armed: bool,
    peak: bool,
    clipped: bool,
    folded: bool,
}

fn latch(track: &Track) -> Id {
    Id::new(("mixer-hidden-peak", track.id))
}

pub(super) fn groups(
    ui: &Ui,
    outline: &Outline,
    song: &Song,
    folded: &HashSet<TrackId>,
    routing: &[Value],
    meters: &[Option<MixerLevel>],
    generation: u64,
) -> (Vec<Group>, f32) {
    let mut groups = vec![Group::default(); song.tracks.len()];
    let mut height: f32 = 0.;
    for (row, &index) in outline.rows.iter().enumerate().rev() {
        let track = &song.tracks[index];
        if track.kind != "Group" {
            continue;
        }
        let depth = outline.depth(track);
        height = height.max((depth + 1) as f32 * BAND);
        let mut group = Group {
            folded: folded.contains(&track.id),
            ..Default::default()
        };
        // Children have already collected their subtrees. Visit each direct edge once.
        let mut end = row + 1;
        while let Some(&child) = outline.rows.get(end) {
            let member = &song.tracks[child];
            if outline.depth(member) <= depth {
                break;
            }
            let nested = groups[child];
            group.solo |= member.solo || nested.solo;
            group.armed |= routing[child]["armed"] == true || nested.armed;
            group.peak |= nested.peak
                || meters
                    .get(child)
                    .copied()
                    .flatten()
                    .is_some_and(|level| level.peak.iter().any(|&level| level >= 1.));
            end += 1 + nested.descendants;
        }
        group.descendants = end - row - 1;
        group.last = outline.rows[end - 1];
        let key = latch(track);
        group.clipped = ui.data_mut(|data| {
            if !group.folded {
                data.remove::<u64>(key);
                return false;
            }
            if group.peak {
                data.insert_temp(key, generation);
            }
            data.get_temp::<u64>(key) == Some(generation)
        });
        groups[index] = group;
    }
    (groups, height)
}

pub(super) fn bands(
    ui: &Ui,
    outline: &Outline,
    song: &Song,
    groups: &[Group],
    strips: &[Rect],
    top: f32,
    tint: egui::layers::ShapeIdx,
) {
    let mut washes = Vec::new();
    for (row, &index) in outline.rows.iter().enumerate() {
        let track = &song.tracks[index];
        if track.kind != "Group" {
            continue;
        }
        let group = groups[index];
        let last = outline.position(&song.tracks[group.last]);
        let y = top + BAND * outline.depth(track) as f32;
        let bar =
            Rect::from_x_y_ranges(strips[row].left()..=strips[last].right(), y..=y + BAND - 2.);
        let count = if group.folded && group.descendants > 0 {
            format!(" +{}", group.descendants)
        } else {
            String::new()
        };
        let label = format!("{}{count}", track.title);
        let response = ui.interact(bar, ui.id().with(("mixer-band", track.id)), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("Group · {label}"))
        });
        response.on_hover_text(label);
        let painter = ui.painter().with_clip_rect(bar);
        let hue = track_color(track.color);
        washes.push(egui::Shape::rect_filled(
            Rect::from_min_max(bar.min, strips[last].right_bottom()),
            2.,
            hue.gamma_multiply(0.07),
        ));
        painter.rect_filled(bar, 2., hue.gamma_multiply(0.36));
        let text = painter.layout_no_wrap(count, numeric(10.), color(INK));
        let left = bar.left_center() + vec2(4., 0.);
        let mut name_area = bar;
        name_area.max.x -= text.size().x + 4.;
        let name = painter.with_clip_rect(name_area).text(
            left,
            Align2::LEFT_CENTER,
            &track.title,
            readable(10.),
            color(INK),
        );
        painter.galley(
            pos2(
                name.right().min(name_area.right()),
                bar.center().y - text.size().y / 2.,
            ),
            text,
            color(INK),
        );
    }
    ui.painter().set(tint, egui::Shape::Vec(washes));
}

impl Group {
    pub(super) fn button(self, ui: &mut Ui, track: &Track, input: &mut MixerInput) -> f32 {
        if fold_button(ui, track, self.folded, "") {
            input.toggle_group = Some(track.id);
            ui.ctx().request_repaint();
        }
        let mut occupied = 19.;
        if self.folded {
            for (active, caption, tone, reset) in [
                (self.solo, "Hidden solo in", "Solo", false),
                (self.armed, "Hidden arm in", "Record", false),
                (self.clipped, "Reset hidden clipping in", "Danger", true),
            ] {
                if !active {
                    continue;
                }
                let label = format!("{caption} {}", track.title);
                let sense = if reset {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (rect, response) = ui.allocate_exact_size(vec2(6., 16.), sense);
                ui.painter()
                    .circle_filled(rect.center(), 3., crate::theme::role(tone));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        if reset {
                            egui::WidgetType::Button
                        } else {
                            egui::WidgetType::Label
                        },
                        true,
                        &label,
                    )
                });
                if response.on_hover_text(label).clicked() && reset {
                    ui.data_mut(|data| data.remove::<u64>(latch(track)));
                    ui.ctx().request_repaint();
                }
                occupied += rect.width() + ui.spacing().item_spacing.x;
            }
        }
        occupied
    }
}
