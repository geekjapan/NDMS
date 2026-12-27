// SPDX-License-Identifier: AGPL-3.0-only
// Note-tool behavior adapted from Nota's PianoRollView.Tools, Copyright (c) 2026 Nota DAW Team and contributors.

mod generate;

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{PointerButton, Response};
use ndms_session::SessionNote;

use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tool {
    #[default]
    Select,
    Draw,
    Paint,
    Line,
    Erase,
    Split,
    Mute,
}

const TOOLS: [(Tool, Key, &str); 7] = [
    (Tool::Select, Key::Num1, "Select"),
    (Tool::Draw, Key::Num2, "Draw"),
    (Tool::Paint, Key::Num3, "Paint"),
    (Tool::Line, Key::Num4, "Line"),
    (Tool::Erase, Key::Num5, "Erase"),
    (Tool::Split, Key::Num6, "Split"),
    (Tool::Mute, Key::Num7, "Mute"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaintPattern {
    Repeat,
    Up,
    Down,
    Random,
}

const CHORDS: [(&str, &[u8]); 10] = [
    ("Off", &[0]),
    ("Major", &[0, 4, 7]),
    ("Minor", &[0, 3, 7]),
    ("Diminished", &[0, 3, 6]),
    ("Augmented", &[0, 4, 8]),
    ("Sus2", &[0, 2, 7]),
    ("Sus4", &[0, 5, 7]),
    ("Major 7", &[0, 4, 7, 11]),
    ("Minor 7", &[0, 3, 7, 10]),
    ("Dominant 7", &[0, 4, 7, 10]),
];

const STEPS: [(f64, &str); 5] = [
    (0.125, "1/32"),
    (0.25, "1/16"),
    (0.5, "1/8"),
    (1.0, "1/4"),
    (2.0, "1/2"),
];

pub(super) struct Tools {
    pub(super) generate: generate::Generate,
    primary: Tool,
    secondary: Tool,
    secondary_held: bool,
    lasso: bool,
    draw_step: Option<f64>,
    draw_velocity: u8,
    chord: usize,
    paint_step: f64,
    paint_pattern: PaintPattern,
    paint_velocity: u8,
    line_step: f64,
    split_pointer: bool,
    split_all: bool,
    keep_scale: bool,
    stroke: Option<StrokeGesture>,
    pending: Option<PendingSelection>,
    note_mutes: (Option<Stamp>, Vec<bool>),
}

struct StrokeGesture {
    stamp: Stamp,
    tool: Tool,
    anchor: Pos2,
    last: Pos2,
    modifiers: Modifiers,
    path: StrokePath,
}

enum StrokePath {
    Endpoints,
    Paint { slots: BTreeMap<i64, u8>, seed: u64 },
    Sweep(BTreeSet<usize>),
    Lasso(Vec<Pos2>),
}

struct PendingSelection {
    stamp: Stamp,
    old_count: usize,
    old_last: Option<NoteId>,
    new_count: usize,
    originals: Vec<NoteId>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            generate: generate::Generate::default(),
            primary: Tool::Select,
            secondary: Tool::Draw,
            secondary_held: false,
            lasso: false,
            draw_step: None,
            draw_velocity: 100,
            chord: 0,
            paint_step: 0.25,
            paint_pattern: PaintPattern::Repeat,
            paint_velocity: 100,
            line_step: 0.25,
            split_pointer: false,
            split_all: false,
            keep_scale: false,
            stroke: None,
            pending: None,
            note_mutes: (None, Vec::new()),
        }
    }
}

impl Tools {
    pub(super) fn active(&self) -> bool {
        self.stroke.is_some()
    }

    pub(super) fn stale(&self, stamp: Stamp) -> bool {
        self.stroke
            .as_ref()
            .is_some_and(|stroke| stroke.stamp != stamp)
    }

    pub(super) fn cancel(&mut self) -> bool {
        self.stroke.take().is_some()
    }

    pub(super) fn reset_target(&mut self) {
        self.cancel();
        self.generate.close();
        self.pending = None;
        self.note_mutes.0 = None;
    }

    pub(super) fn note_render_state(
        &mut self,
        target: SelectedClip<'_>,
    ) -> (&[bool], &generate::Generate) {
        let stamp = target.session.stamp();
        let (cached_stamp, muted) = &mut self.note_mutes;
        if *cached_stamp != Some(stamp) {
            *cached_stamp = Some(stamp);
            muted.clear();
            muted.extend(array(&target.data["notes"]).iter().map(is_muted));
        }
        (muted, &self.generate)
    }

    pub(super) fn lane_controls<'a>(
        &self,
        grid: EditGrid<'a>,
        using_secondary: bool,
    ) -> lanes::controller::gesture::Controls<'a> {
        lanes::controller::gesture::Controls {
            grid,
            tool: if using_secondary {
                self.secondary
            } else {
                self.primary
            },
            paint_step: self.paint_step,
            line_step: self.line_step,
            shape: Default::default(),
            single_click_adds_point: false,
        }
    }

    pub(super) fn using_secondary(&mut self, ui: &Ui, focused: bool) -> bool {
        self.secondary_held = focused
            && ui.input(|input| {
                input.key_down(Key::Tab)
                    && (self.secondary_held
                        || input.events.iter().any(|event| {
                            matches!(
                                event,
                                egui::Event::Key { key: Key::Tab, pressed: true, modifiers, .. }
                                    if !modifiers.any()
                            )
                        }))
            });
        self.secondary_held
    }

    pub(super) fn shortcuts(&mut self, ui: &Ui) {
        for (tool, key, _) in TOOLS {
            if shortcut_pressed(ui, Modifiers::NONE, key) {
                self.primary = tool;
            }
            if shortcut_pressed(ui, Modifiers::SHIFT, key) {
                self.secondary = tool;
            }
        }
        if shortcut_pressed(ui, Modifiers::SHIFT, Key::Tab) {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::Previous));
        }
    }

    pub(super) fn palette(&mut self, ui: &mut Ui, using_secondary: bool) {
        let active = if using_secondary {
            self.secondary
        } else {
            self.primary
        };
        for (index, (tool, _, name)) in TOOLS.into_iter().enumerate() {
            let number = index + 1;
            let secondary = if self.secondary == tool {
                " · secondary"
            } else {
                ""
            };
            let response = ui
                .selectable_label(active == tool, name)
                .on_hover_text(format!("{name} ({number}){secondary}\nRight-click or Shift+{number} to set the secondary tool. Hold Tab in the grid to use it."));
            if response.clicked() {
                self.primary = tool;
            }
            if response.secondary_clicked() {
                self.secondary = tool;
            }
        }
        ui.menu_button("Tool options", |ui| {
            let tool = if using_secondary {
                self.secondary
            } else {
                self.primary
            };
            match tool {
                Tool::Select => {
                    ui.selectable_value(&mut self.lasso, false, "Marquee");
                    ui.selectable_value(&mut self.lasso, true, "Lasso");
                }
                Tool::Draw => {
                    step_menu(ui, "Draw length", &mut self.draw_step, true);
                    velocity(ui, &mut self.draw_velocity);
                    ui.label("Chord");
                    ui.horizontal_wrapped(|ui| {
                        for (index, (name, _)) in CHORDS.iter().enumerate() {
                            ui.selectable_value(&mut self.chord, index, *name);
                        }
                    });
                }
                Tool::Paint => {
                    let mut step = Some(self.paint_step);
                    step_menu(ui, "Paint step", &mut step, false);
                    self.paint_step = step.unwrap_or(self.paint_step);
                    velocity(ui, &mut self.paint_velocity);
                    for (pattern, name) in [
                        (PaintPattern::Repeat, "Repeat"),
                        (PaintPattern::Up, "Up"),
                        (PaintPattern::Down, "Down"),
                        (PaintPattern::Random, "Random"),
                    ] {
                        ui.selectable_value(&mut self.paint_pattern, pattern, name);
                    }
                }
                Tool::Line => {
                    let mut step = Some(self.line_step);
                    step_menu(ui, "Line step", &mut step, false);
                    self.line_step = step.unwrap_or(self.line_step);
                }
                Tool::Split => {
                    ui.selectable_value(&mut self.split_pointer, false, "Cut at grid");
                    ui.selectable_value(&mut self.split_pointer, true, "Cut at pointer");
                    ui.checkbox(&mut self.split_all, "Every note under the cut");
                }
                Tool::Erase | Tool::Mute => {
                    ui.label("Click or drag across notes.");
                }
            }
            if matches!(tool, Tool::Draw | Tool::Paint | Tool::Line) {
                ui.checkbox(&mut self.keep_scale, "Keep drawn notes in C major");
            }
        });
    }

    pub(super) fn committed_selection(&mut self, target: SelectedClip<'_>) -> Option<Vec<NoteId>> {
        let pending = self.pending.take()?;
        let stamp = target.session.stamp();
        let ids = target.session.note_ids(target.id)?;
        let (old, appended) = ids.split_at_checked(pending.old_count)?;
        if stamp.generation == pending.stamp.generation
            && pending.stamp.revision.checked_add(1) == Some(stamp.revision)
            && old.last().copied() == pending.old_last
            && appended.len() == pending.new_count
        {
            Some(
                pending
                    .originals
                    .into_iter()
                    .chain(appended.iter().copied())
                    .collect(),
            )
        } else {
            None
        }
    }
}

impl Editor {
    #[expect(
        clippy::too_many_arguments,
        reason = "The tool reuses the piano roll's grid and painter"
    )]
    pub(super) fn note_tools(
        &mut self,
        ui: &Ui,
        response: &Response,
        painter: &egui::Painter,
        target: SelectedClip<'_>,
        grid: RollGeometry<'_>,
        using_secondary: bool,
        out: &mut Vec<Command>,
    ) -> bool {
        let tool = if using_secondary {
            self.tools.secondary
        } else {
            self.tools.primary
        };
        if !self.tools.active() && tool == Tool::Select && !self.tools.lasso {
            return false;
        }
        let ClipContent::Midi(notes) = &target.clip.content else {
            return false;
        };
        let ids = target.session.note_ids(target.id).unwrap_or_default();
        if tool != Tool::Select
            && !self.tools.active()
            && response.secondary_clicked()
            && let Some(pointer) = response
                .interact_pointer_pos()
                .filter(|&p| grid.canvas.contains(p))
            && let Some(index) = note_hit(notes, grid, pointer)
            && let Some(&note) = ids.get(index)
        {
            out.push(Command::DeleteNote { note });
            response.request_focus();
            return true;
        }

        let mut began = false;
        if !self.tools.active() {
            if self.note_press.is_some()
                || self.drag.is_some()
                || !(response.is_pointer_button_down_on()
                    || response.clicked_by(PointerButton::Primary)
                    || response.drag_stopped_by(PointerButton::Primary))
            {
                return false;
            }
            let Some((anchor, modifiers)) = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } if grid.canvas.contains(*pos) && grid.contains_row(pos.y) => {
                        Some((*pos, *modifiers))
                    }
                    _ => None,
                })
            }) else {
                return false;
            };
            let path = match tool {
                Tool::Select | Tool::Draw if note_hit(notes, grid, anchor).is_some() => {
                    return false;
                }
                Tool::Select => StrokePath::Lasso(vec![anchor]),
                Tool::Paint => StrokePath::Paint {
                    slots: BTreeMap::new(),
                    seed: ui.input(|input| input.time.to_bits().max(1)),
                },
                Tool::Erase | Tool::Mute => StrokePath::Sweep(BTreeSet::new()),
                Tool::Draw | Tool::Line | Tool::Split => StrokePath::Endpoints,
            };
            self.tools.stroke = Some(StrokeGesture {
                stamp: target.session.stamp(),
                tool,
                anchor,
                last: anchor,
                modifiers,
                path,
            });
            began = true;
            response.request_focus();
        }

        let mut stroke = self.tools.stroke.take().expect("active note tool stroke");
        if began {
            stroke.advance(stroke.anchor, grid, notes, self.tools.paint_step);
        }
        let (events, released, down, modifiers) = ui.input(|input| {
            (
                input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::PointerMoved(pos) => Some(*pos),
                        egui::Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: false,
                            ..
                        } => Some(*pos),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                input.pointer.button_released(PointerButton::Primary),
                input.pointer.primary_down(),
                input.modifiers,
            )
        });
        for pointer in events {
            if pointer != stroke.last {
                stroke.advance(pointer, grid, notes, self.tools.paint_step);
            }
        }
        let old_commands = out.len();
        let mut originals = Vec::new();
        let mut appended = 0;
        match &stroke.path {
            StrokePath::Sweep(touched) => {
                if released {
                    if stroke.tool == Tool::Erase {
                        out.extend(touched.iter().rev().filter_map(|&index| {
                            Some(Command::DeleteNote {
                                note: *ids.get(index)?,
                            })
                        }));
                    } else {
                        let data = array(&target.data["notes"]);
                        let muted = touched.iter().any(|&index| !is_muted(&data[index]));
                        out.extend(
                            touched
                                .iter()
                                .copied()
                                .filter(|&index| is_muted(&data[index]) != muted)
                                .map(|index| Command::SetNoteMute {
                                    note: ids[index],
                                    muted,
                                }),
                        );
                    }
                } else {
                    for &index in touched {
                        let note = &notes[index];
                        paint_note_preview(
                            painter,
                            grid.note_rect(note.start, note.end, note.pitch as u8),
                        );
                    }
                }
            }
            StrokePath::Lasso(path) => {
                painter.add(egui::Shape::closed_line(
                    path.clone(),
                    Stroke::new(1.0, AMBER),
                ));
                if released {
                    if !stroke.modifiers.shift {
                        self.clear_notes();
                    }
                    if path.len() >= 3 {
                        self.selected_notes.extend(notes.iter().zip(ids).filter_map(
                            |(note, &id)| {
                                let rect = visible_note(grid, note)?;
                                lasso_takes(path, rect).then_some(id)
                            },
                        ));
                    } else if !stroke.modifiers.shift {
                        out.extend(self.select_grid_note(response, target, grid, stroke.anchor));
                    }
                    self.update_note_index(target);
                }
            }
            _ if stroke.tool == Tool::Split => {
                let raw = grid.beat(stroke.anchor.x);
                let beat = if stroke.modifiers.alt || self.tools.split_pointer {
                    raw
                } else {
                    self.snap(target, raw)
                };
                if released && (0.0..source_length(target)).contains(&beat) {
                    let all = stroke.modifiers.shift || self.tools.split_all;
                    let hit = (!all)
                        .then(|| note_hit(notes, grid, stroke.anchor))
                        .flatten();
                    for (index, (note, &id)) in notes.iter().zip(ids).enumerate() {
                        if (all || hit == Some(index))
                            && beat - note.start >= 1.0 / 1024.0
                            && note.end - beat >= 1.0 / 1024.0
                        {
                            out.push(Command::SplitNote { note: id, beat });
                            originals.push(id);
                        }
                    }
                    appended = originals.len();
                } else {
                    painter.vline(grid.x(beat), grid.canvas.y_range(), Stroke::new(1.0, AMBER));
                }
            }
            _ => {
                let placed = self.placed_notes(&stroke, grid, target, modifiers);
                if released {
                    let index = target
                        .track
                        .clips
                        .iter()
                        .filter(|clip| matches!(clip.content, ClipContent::Midi(_)))
                        .position(|clip| std::ptr::eq(clip, target.clip));
                    if let Some(index) = index.filter(|_| !placed.is_empty()) {
                        appended = placed.len();
                        out.push(Command::AppendMidiNotes {
                            track: target.track.id,
                            index,
                            notes: placed,
                        });
                    }
                } else {
                    for note in placed {
                        if grid.visible_pitch(note.pitch) {
                            paint_note_preview(
                                painter,
                                grid.note_rect(note.start, note.start + note.length, note.pitch),
                            );
                        }
                    }
                }
            }
        }
        if released {
            self.anchor = grid.beat(stroke.anchor.x);
            if appended > 0 && old_commands == 0 {
                self.tools.pending = Some(PendingSelection {
                    stamp: stroke.stamp,
                    old_count: ids.len(),
                    old_last: ids.last().copied(),
                    new_count: appended,
                    originals,
                });
            }
        } else if down {
            self.tools.stroke = Some(stroke);
        }
        ui.ctx().request_repaint();
        true
    }

    fn placed_notes(
        &self,
        stroke: &StrokeGesture,
        grid: RollGeometry<'_>,
        target: SelectedClip<'_>,
        modifiers: Modifiers,
    ) -> Vec<SessionNote> {
        let end = source_length(target);
        let snap = |beat: f64| {
            if modifiers.alt {
                beat
            } else {
                self.snap(target, beat)
            }
        };
        let pitch = |pos: Pos2| grid.pitch(pos.y);
        let anchor = grid.beat(stroke.anchor.x);
        let from = snap(anchor).clamp(0.0, end - MIN_LENGTH);
        let to = snap(grid.beat(stroke.last.x)).clamp(0.0, end - MIN_LENGTH);
        let keep = self.tools.keep_scale;
        let mut notes = Vec::new();
        let mut add = |start: f64, pitch: u8, length: f64, velocity: f64| {
            let remaining = end - start;
            if start >= 0.0 && remaining >= MIN_LENGTH {
                notes.push(SessionNote {
                    pitch: keep_pitch(pitch, keep),
                    start,
                    length: length.clamp(MIN_LENGTH, remaining),
                    velocity,
                    articulation: 0,
                });
            }
        };
        let velocity = f64::from(self.tools.draw_velocity) / 127.0;
        match &stroke.path {
            StrokePath::Paint { slots, seed } => {
                let mut seed = *seed;
                let mut previous = None;
                for (&slot, &under) in slots {
                    let pitch = match (self.tools.paint_pattern, previous) {
                        (PaintPattern::Up, Some(pitch)) => pitch_step(pitch, 1, keep),
                        (PaintPattern::Down, Some(pitch)) => pitch_step(pitch, -1, keep),
                        (PaintPattern::Random, _) => {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            (i16::from(under) + (seed % 11) as i16 - 5).clamp(0, 127) as u8
                        }
                        _ => under,
                    };
                    previous = Some(keep_pitch(pitch, keep));
                    add(
                        slot as f64 * self.tools.paint_step,
                        pitch,
                        self.tools.paint_step,
                        f64::from(self.tools.paint_velocity) / 127.0,
                    );
                }
            }
            _ if stroke.tool == Tool::Line => {
                let mut left = (from, pitch(stroke.anchor));
                let mut right = (to, pitch(stroke.last));
                if right.0 < left.0 {
                    std::mem::swap(&mut left, &mut right);
                }
                let step = self.tools.line_step;
                add(left.0, left.1, step, velocity);
                let span = right.0 - left.0;
                let interior = ((span + 1e-9) / step).floor() as usize;
                for slot in 1..interior {
                    let offset = slot as f64 * step;
                    let pitch = f64::from(left.1)
                        + (f64::from(right.1) - f64::from(left.1)) * offset / span;
                    add(left.0 + offset, pitch.round() as u8, step, velocity);
                }
                if right != left {
                    add(right.0, right.1, step, velocity);
                }
            }
            _ => {
                let moved = stroke.anchor.distance(stroke.last) > 3.0;
                let start = if moved && modifiers.shift { to } else { from };
                let root = pitch(if moved && modifiers.shift {
                    stroke.last
                } else {
                    stroke.anchor
                });
                let length = if moved
                    && !modifiers.shift
                    && !modifiers.command
                    && stroke.last.x > stroke.anchor.x
                {
                    (to - from).max(MIN_LENGTH)
                } else {
                    self.tools
                        .draw_step
                        .unwrap_or_else(|| self.edit_grid(target).step(target.clip.start + start))
                };
                let velocity = if moved && modifiers.command {
                    (velocity + f64::from(stroke.anchor.y - stroke.last.y) / 127.0)
                        .clamp(1.0 / 127.0, 1.0)
                } else {
                    velocity
                };
                let mut pitches = [false; 128];
                for &offset in CHORDS[self.tools.chord].1 {
                    if let Some(pitch) = root.checked_add(offset).filter(|&pitch| pitch < 128) {
                        let pitch = keep_pitch(pitch, keep);
                        if !pitches[usize::from(pitch)] {
                            pitches[usize::from(pitch)] = true;
                            add(start, pitch, length, velocity);
                        }
                    }
                }
            }
        }
        notes
    }
}

impl StrokeGesture {
    fn advance(&mut self, pointer: Pos2, grid: RollGeometry<'_>, notes: &[Note], step: f64) {
        if !pointer.x.is_finite() || !pointer.y.is_finite() {
            return;
        }
        let pointer = if matches!(self.path, StrokePath::Sweep(_)) {
            pointer
        } else {
            let mut pointer = grid.canvas.clamp(pointer);
            pointer.y = pointer
                .y
                .min(grid.canvas.top() + grid.rows as f32 * PITCH_ROW - 0.01);
            pointer
        };
        match &mut self.path {
            StrokePath::Paint { slots, .. } => {
                let beat = grid.beat(pointer.x);
                let last = grid.beat(self.last.x);
                let a = (last / step + 1e-9).floor() as i64;
                let b = (beat / step + 1e-9).floor() as i64;
                for slot in a.min(b)..=a.max(b) {
                    let mid = (slot as f64 + 0.5) * step;
                    let under = if slot == b || (beat - mid).abs() <= (last - mid).abs() {
                        pointer
                    } else {
                        self.last
                    };
                    if slot == b {
                        slots.insert(slot, grid.pitch(under.y));
                    } else {
                        slots.entry(slot).or_insert_with(|| grid.pitch(under.y));
                    }
                }
            }
            StrokePath::Sweep(touched) => {
                let range = Rect::from_two_pos(self.last, pointer);
                for (index, note) in notes.iter().enumerate() {
                    if !touched.contains(&index)
                        && let Some(rect) = visible_note(grid, note)
                        && range.intersects(rect)
                        && segment_hits(self.last, pointer, rect)
                    {
                        touched.insert(index);
                    }
                }
            }
            StrokePath::Lasso(path) if self.last.distance_sq(pointer) > 1.0 => path.push(pointer),
            _ => {}
        }
        self.last = pointer;
    }
}

fn step_menu(ui: &mut Ui, label: &str, step: &mut Option<f64>, grid: bool) {
    ui.label(label);
    ui.horizontal_wrapped(|ui| {
        if grid {
            ui.selectable_value(step, None, "Grid");
        }
        for (beats, name) in STEPS {
            ui.selectable_value(step, Some(beats), name);
        }
    });
}

fn velocity(ui: &mut Ui, velocity: &mut u8) {
    let label = ui.label("Velocity");
    ui.add(DragValue::new(velocity).range(1..=127))
        .labelled_by(label.id);
}

fn visible_note(grid: RollGeometry<'_>, note: &Note) -> Option<Rect> {
    let pitch = note.pitch as u8;
    (grid.visible_pitch(pitch)
        && note.end >= grid.first
        && note.start <= grid.beat(grid.canvas.right()))
    .then(|| {
        grid.note_rect(note.start, note.end, pitch)
            .intersect(grid.canvas)
    })
}

fn note_hit(notes: &[Note], grid: RollGeometry<'_>, pointer: Pos2) -> Option<usize> {
    notes
        .iter()
        .rposition(|note| visible_note(grid, note).is_some_and(|rect| rect.contains(pointer)))
}

fn segment_hits(a: Pos2, b: Pos2, rect: Rect) -> bool {
    let mut enter: f32 = 0.0;
    let mut leave: f32 = 1.0;
    for (start, end, min, max) in [
        (a.x, b.x, rect.min.x, rect.max.x),
        (a.y, b.y, rect.min.y, rect.max.y),
    ] {
        let delta = end - start;
        if delta == 0.0 {
            if !(min..=max).contains(&start) {
                return false;
            }
        } else {
            let t0 = (min - start) / delta;
            let t1 = (max - start) / delta;
            enter = enter.max(t0.min(t1));
            leave = leave.min(t0.max(t1));
        }
    }
    enter <= leave
}

fn lasso_takes(path: &[Pos2], rect: Rect) -> bool {
    let center = rect.center();
    let mut inside = false;
    for (&a, &b) in path.iter().zip(path.iter().cycle().skip(1)) {
        if rect.contains(a) {
            return true;
        }
        if (a.y > center.y) != (b.y > center.y)
            && center.x < (b.x - a.x) * (center.y - a.y) / (b.y - a.y) + a.x
        {
            inside = !inside;
        }
    }
    inside
}

fn in_scale(pitch: u8) -> bool {
    matches!(pitch % 12, 0 | 2 | 4 | 5 | 7 | 9 | 11)
}

fn keep_pitch(pitch: u8, scale: bool) -> u8 {
    if !scale || in_scale(pitch) {
        return pitch;
    }
    pitch - 1
}

fn pitch_step(pitch: u8, direction: i16, scale: bool) -> u8 {
    let mut next = i16::from(pitch) + direction;
    while (0..=127).contains(&next) {
        if !scale || in_scale(next as u8) {
            return next as u8;
        }
        next += direction;
    }
    pitch
}

pub(super) fn is_muted(note: &Value) -> bool {
    note["muted"].as_bool().unwrap_or(false)
}
