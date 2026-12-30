// SPDX-License-Identifier: AGPL-3.0-only
// Section gestures follow Nota ArrangementView.Sections.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

mod commands;
mod menu;
pub(crate) use commands::ArrangementCommand;
mod rename;

use super::*;
use crate::settings::loc;
use ndms_session::Section;

pub(super) const HEIGHT: f32 = 22.;

#[derive(Default)]
pub(super) struct Lane {
    hidden: bool,
    rename: Option<rename::Rename>,
    menu: Option<(Stamp, menu::Target)>,
    drag: Option<Drag>,
    pub(super) pending: Option<Stamp>,
    pub(super) end: f64,
}

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    press: f64,
    moved: bool,
    warn_overlap: bool,
    mode: Mode,
}

#[derive(Clone, Copy)]
enum Mode {
    Draft,
    Marker {
        index: usize,
        edge: Option<TrimEdge>,
    },
    Reorder {
        index: usize,
        boundary: usize,
    },
}

/// Beats to scroll in a frame for a drag at `x`, from 0.3 to 2 by how deep it is in the 40 points
/// at either side.
pub(super) fn edge_scroll(ui: &Ui, x: f32, rect: Rect) -> f64 {
    let depth = (x - (rect.right() - 40.)).max(0.) - (rect.left() + 40. - x).max(0.);
    if depth == 0. {
        return 0.;
    }
    ui.ctx().request_repaint();
    f64::from(depth.signum()) * f64::from(depth.abs() / 40.).clamp(0.15, 1.) * 2.
}

fn display_name(section: &Section, index: usize) -> String {
    if section.automatic {
        format!("Section {}", index + 1)
    } else {
        section.name.clone()
    }
}

fn visibility_note(visible: bool) -> &'static str {
    if visible {
        "Sections lane shown."
    } else {
        "Sections lane hidden."
    }
}

fn overlap_note(section: &Section, index: usize) -> String {
    format!(
        "{} overlaps another section. Separate them to move the content.",
        display_name(section, index)
    )
}

fn overlaps(sections: &[Section], index: usize) -> bool {
    sections
        .iter()
        .enumerate()
        .any(|(i, other)| i != index && sections[index].overlaps(other))
}

fn hit(sections: &[Section], scale: Scale<'_>, x: f32) -> Option<(usize, Option<TrimEdge>)> {
    sections.iter().enumerate().find_map(|(i, span)| {
        let (left, right) = (scale.x(span.start_beat), scale.x(span.end_beat()));
        if x < left - 4. || x > right + 4. {
            return None;
        }
        let edge = if right - left <= 12. {
            None
        } else if (x - left).abs() <= 4. {
            Some(TrimEdge::Start)
        } else if (x - right).abs() <= 4. {
            Some(TrimEdge::End)
        } else {
            None
        };
        Some((i, edge))
    })
}

fn target(sections: &[Section], index: usize, ghost: f64) -> usize {
    let centre = ghost + sections[index].length_beats / 2.;
    let rank = sections
        .iter()
        .enumerate()
        .filter(|(i, s)| *i != index && s.start_beat + s.length_beats / 2. < centre)
        .count();
    rank + usize::from(rank > index)
}

#[derive(Default)]
struct Preview {
    ghost: Option<(usize, f64)>,
    draft: Option<Section>,
    marker_changed: bool,
}

impl Drag {
    fn advance(&mut self, sections: &mut [Section], meter: &MeterMap, beat: f64) -> Preview {
        let mut preview = Preview::default();
        let snap = |at| meter.snap_beat_to_bar(at);
        let bar = |at| meter.at_beat(at).marker.beats_per_bar();
        match &mut self.mode {
            Mode::Draft => {
                let start = snap(self.press.min(beat));
                let end = snap(self.press.max(beat));
                preview.draft = Some(Section {
                    start_beat: start,
                    length_beats: (end - start).max(bar(start)),
                    name: String::new(),
                    automatic: true,
                });
            }
            Mode::Marker { index, edge } => {
                let span = &mut sections[*index];
                let original = (span.start_beat, span.length_beats);
                match edge {
                    None => span.start_beat = snap(span.start_beat + beat - self.press),
                    Some(TrimEdge::Start) => {
                        let end = span.end_beat();
                        span.start_beat = snap(beat).min(end - bar(span.start_beat)).max(0.);
                        span.length_beats = end - span.start_beat;
                    }
                    Some(TrimEdge::End) => {
                        span.length_beats = (snap(beat) - span.start_beat).max(bar(span.start_beat))
                    }
                }
                preview.marker_changed = original != (span.start_beat, span.length_beats);
            }
            Mode::Reorder { index, boundary } => {
                let ghost = sections[*index].start_beat + beat - self.press;
                let next = target(sections, *index, ghost);
                let starts = if next == *index {
                    *boundary = next;
                    None
                } else if let Ok(starts) = Section::preview_move(sections, *index, next) {
                    *boundary = next;
                    Some(starts)
                } else {
                    Section::preview_move(sections, *index, *boundary).ok()
                };
                if let Some(starts) = starts {
                    for (span, start) in sections.iter_mut().zip(starts) {
                        span.start_beat = start;
                    }
                }
                preview.ghost = Some((*index, ghost));
            }
        }
        preview
    }
}

impl Lane {
    pub(super) fn height(&self) -> f32 {
        if self.hidden { 0. } else { HEIGHT }
    }

    pub(super) fn scroll_delta(&self, ui: &Ui, rect: Rect, stamp: Stamp) -> f64 {
        let Some(Drag {
            stamp: start,
            moved: true,
            mode: Mode::Reorder { .. } | Mode::Marker { edge: None, .. },
            ..
        }) = self.drag
        else {
            return 0.;
        };
        let Some(x) = ui.input(|i| {
            i.pointer
                .interact_pos()
                .filter(|_| {
                    i.focused && i.pointer.primary_down() && !i.key_pressed(egui::Key::Escape)
                })
                .map(|p| p.x)
        }) else {
            return 0.;
        };
        if start == stamp {
            edge_scroll(ui, x, rect)
        } else {
            0.
        }
    }

    fn set_visible(&mut self, visible: bool) {
        self.hidden = !visible;
        if self.hidden {
            self.drag = None;
            self.menu = None;
            self.rename = None;
        }
    }

    pub(super) fn toggle(&mut self, ui: &mut Ui, header: Rect, result: &mut ArrangementInput) {
        let button = Rect::from_center_size(header.right_center() - vec2(42., 0.), vec2(72., 20.));
        if ui
            .place(button, Button::new(loc("Sections")).selected(!self.hidden))
            .on_hover_text(loc("Toggle sections"))
            .clicked()
        {
            let show = self.hidden;
            self.set_visible(show);
            result.notice = Some(visibility_note(show).into());
        }
    }
}

impl Arrangement {
    pub(crate) fn set_sections_visible(&mut self, visible: bool) {
        self.sections.set_visible(visible);
    }

    pub(crate) fn sections_visible(&self) -> bool {
        !self.sections.hidden
    }

    pub(super) fn show_sections(
        &mut self,
        ui: &mut Ui,
        model: (&ProjectSession, Option<Vec<Section>>),
        song: &Song,
        scale: Scale<'_>,
        rect: Rect,
        result: &mut ArrangementInput,
    ) {
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0., themed(WELL));
        let (session, Some(mut sections)) = model else {
            painter.text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                "Invalid section data",
                readable(10.),
                themed(WARNING),
            );
            return;
        };
        let stamp = session.stamp();
        let response = ui.interact(
            rect,
            ui.id().with("arrangement-sections"),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, true, loc("Arrangement sections"))
        });
        let primary = egui::PointerButton::Primary;
        let (pointer, pressed, released, alt, cancelled) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.button_pressed(primary),
                i.pointer.button_released(primary),
                i.modifiers.alt,
                !i.focused
                    || i.key_pressed(egui::Key::Escape)
                    || i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::WindowFocused(false) | egui::Event::PointerGone
                        )
                    })
                    || !(i.pointer.primary_down() || i.pointer.button_released(primary)),
            )
        });
        let hovered = pointer.and_then(|p| hit(&sections, scale, p.x));
        if response.hovered() {
            ui.ctx().set_cursor_icon(match hovered {
                Some((_, Some(_))) => egui::CursorIcon::ResizeHorizontal,
                Some(_) => egui::CursorIcon::Grab,
                None => egui::CursorIcon::Crosshair,
            });
        }
        self.section_menu(&response, stamp, &sections, scale, song, result);
        if self.time_range.is_some() {
            self.clip_keys(ui, &response, session, song, &mut result.commands);
        }
        if response.double_clicked()
            && let Some((index, _)) = hovered
        {
            self.sections.rename(stamp, index, &sections[index]);
        }
        self.sections
            .show_rename(&response, stamp, &sections, scale, result);
        if cancelled || self.sections.drag.is_some_and(|drag| drag.stamp != stamp) {
            self.sections.drag = None;
        } else if pressed
            && response.is_pointer_button_down_on()
            && let Some(p) = pointer
        {
            let mode = match hovered {
                None => Mode::Draft,
                Some((index, None))
                    if !alt && sections.len() > 1 && !overlaps(&sections, index) =>
                {
                    Mode::Reorder {
                        index,
                        boundary: index,
                    }
                }
                Some((index, edge)) => Mode::Marker { index, edge },
            };
            self.sections.drag = Some(Drag {
                stamp,
                press: scale.beat(p.x),
                moved: false,
                warn_overlap: !alt
                    && matches!(mode, Mode::Marker { index, edge: None } if overlaps(&sections, index)),
                mode,
            });
        }
        let mut preview = Preview::default();
        if let (Some(mut drag), Some(p)) = (self.sections.drag.take(), pointer) {
            let started = !drag.moved && (p.x - scale.x(drag.press)).abs() > 3.;
            drag.moved |= started;
            if drag.moved
                && (started || released)
                && drag.warn_overlap
                && let Mode::Marker { index, .. } = drag.mode
            {
                result.notice = Some(overlap_note(&sections[index], index));
            }
            if drag.moved {
                preview = drag.advance(&mut sections, &song.bars, scale.beat(p.x));
            }
            if !released {
                self.sections.drag = Some(drag);
            } else if !drag.moved {
                result.seek = Some(match drag.mode {
                    Mode::Draft => song.bars.snap_beat_to_bar(drag.press),
                    Mode::Marker { index, .. } | Mode::Reorder { index, .. } => {
                        sections[index].start_beat
                    }
                });
            } else {
                match drag.mode {
                    Mode::Draft => {
                        if let Some(draft) = preview.draft.take() {
                            sections.push(draft);
                            result.commands.push(Command::SetSections {
                                sections: sections.clone(),
                            });
                        }
                    }
                    Mode::Marker { index, .. } => {
                        if preview.marker_changed {
                            result.commands.push(Command::UpdateSectionMarker {
                                index,
                                section: sections[index].clone(),
                            });
                        }
                    }
                    Mode::Reorder { index, boundary } => {
                        preview.ghost = None;
                        if boundary != index {
                            self.sections.pending = Some(stamp);
                            result.commands.push(Command::MoveSectionWithContent {
                                index,
                                to_boundary: boundary,
                            });
                        }
                    }
                }
            }
        }
        paint(&painter, rect, scale, &sections, preview);
        painter.vline(
            scale.x(self.playhead),
            rect.y_range(),
            Stroke::new(1., themed(AMBER)),
        );
    }
}

fn paint(painter: &Painter, lane: Rect, scale: Scale<'_>, sections: &[Section], preview: Preview) {
    let rect = |start: f64, length: f64| {
        let x = scale.x(start);
        Rect::from_min_max(
            pos2(x, lane.top() + 2.),
            pos2(scale.x(start + length).max(x + 2.), lane.bottom() - 2.),
        )
    };
    let draw = |painter: &Painter, rect: Rect, i: usize, warm: bool| {
        if !lane.intersects(rect) {
            return;
        }
        // ArrangementView.Sections.cs:339-344
        let (fill, edge, ink) = if warm {
            ("SurfaceHover", "TextFaint", "TextPrimary")
        } else {
            ("SurfaceRaised", "BorderStrong", "TextSecondary")
        };
        painter.rect_filled(rect, 2., role(fill));
        painter.vline(
            rect.left() + 1.,
            rect.y_range(),
            Stroke::new(2., role(edge)),
        );
        let name = display_name(&sections[i], i);
        title(
            painter.with_clip_rect(rect),
            rect.left_center() + vec2(7., 0.),
            &name,
            rect.width() - 10.,
            10.,
            role(ink),
        );
    };
    if sections.is_empty() && preview.draft.is_none() {
        painter.text(
            lane.left_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            "Drag to mark a section",
            readable(10.),
            role("TextDisabled"),
        );
    }
    let mut order: Vec<_> = (0..sections.len()).collect();
    order.sort_by(|&a, &b| sections[a].start_beat.total_cmp(&sections[b].start_beat));
    // ArrangementView.Sections.cs:346-351
    let accent = role("AccentBright");
    let (landing, frame) = (
        accent.gamma_multiply_u8(0x28),
        accent.gamma_multiply_u8(0xC0),
    );
    for (rank, index) in order.into_iter().enumerate() {
        let s = &sections[index];
        let r = rect(s.start_beat, s.length_beats);
        if preview.ghost.is_some_and(|(i, _)| index == i) {
            painter.rect_filled(r, 2., landing);
            painter.rect_stroke(r, 2., Stroke::new(1., frame), StrokeKind::Inside);
            painter.vline(r.left(), lane.y_range(), Stroke::new(2., accent));
        } else {
            draw(painter, r, index, rank % 2 == 0);
        }
    }
    if let Some((i, start)) = preview.ghost {
        let r = rect(start, sections[i].length_beats);
        let mut ghost = painter.clone();
        ghost.multiply_opacity(0.8);
        draw(&ghost, r, i, true);
        ghost.rect_stroke(
            r,
            2.,
            Stroke::new(1., role("BorderStrong")),
            StrokeKind::Inside,
        );
    }
    if let Some(span) = preview.draft {
        let r = rect(span.start_beat, span.length_beats);
        painter.rect_filled(r, 2., landing);
        painter.rect_stroke(r, 2., Stroke::new(1., frame), StrokeKind::Inside);
    }
}
