// SPDX-License-Identifier: AGPL-3.0-only
// Note-tool behavior adapted from Nota's PianoRollView.Tools, Copyright (c) 2026 Nota DAW Team and contributors.

mod generate;

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{PointerButton, Response};
use ndms_session::SessionNote;

use super::clip_set::{OpenClip, Placement, VisibleNote, paint_pitch};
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
    Sweep(BTreeSet<NoteId>),
    Lasso(Vec<Pos2>),
}

struct PendingSelection {
    stamp: Stamp,
    clips: BTreeMap<ClipId, AppendedNotes>,
}

struct AppendedNotes {
    old: Vec<NoteId>,
    count: usize,
    originals: Vec<NoteId>,
}

impl AppendedNotes {
    fn new(clip: OpenClip<'_>) -> Self {
        Self {
            old: clip.ids.to_vec(),
            count: 0,
            originals: Vec::new(),
        }
    }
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
    pub(super) fn current(&self, secondary: bool) -> Tool {
        if secondary {
            self.secondary
        } else {
            self.primary
        }
    }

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
        let keys = editor_keys::bindings(ui.ctx(), Scope::Roll, Modifiers::NONE, Key::Tab);
        self.secondary_held = focused
            && ui.input(|input| {
                if !editor_keys::accept_input(input) {
                    return false;
                }
                keys.into_iter().flatten().any(|binding| {
                    let pressed = input.events.iter().any(|event| matches!(
                    event,
                    egui::Event::Key { key, pressed: true, modifiers, .. }
                        if *key == binding.logical_key && modifiers.matches_exact(binding.modifiers)
                ));
                    input.key_down(binding.logical_key) && (self.secondary_held || pressed)
                })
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
        let hold = editor_keys::label(ui.ctx(), Modifiers::NONE, Key::Tab);
        for (tool, key, name) in TOOLS {
            let primary = editor_keys::label(ui.ctx(), Modifiers::NONE, key);
            let alternate = editor_keys::label(ui.ctx(), Modifiers::SHIFT, key);
            let secondary = if self.secondary == tool {
                " · secondary"
            } else {
                ""
            };
            let mut help = format!("{name}{secondary}");
            if !primary.is_empty() {
                help.push_str(&format!(" ({primary})"));
            }
            help.push_str("\nRight-click");
            if !alternate.is_empty() {
                help.push_str(&format!(" or {alternate}"));
            }
            help.push_str(" to set the secondary tool.");
            if !hold.is_empty() {
                help.push_str(&format!(" Hold {hold} in the grid to use it."));
            }
            let response = ui
                .selectable_label(active == tool, name)
                .on_hover_text(help);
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

    pub(super) fn committed_selection(&mut self, clips: &ClipSet<'_>) -> Option<Vec<NoteId>> {
        let pending = self.pending.take()?;
        let stamp = clips.active.target.session.stamp();
        if stamp.generation != pending.stamp.generation
            || pending.stamp.revision.checked_add(1) != Some(stamp.revision)
        {
            return None;
        }
        let mut result = Vec::new();
        for (id, expected) in pending.clips {
            let clip = clips
                .clips
                .iter()
                .find(|clip| clip.target.id == id && !clip.locked)?;
            let (old, appended) = clip.ids.split_at_checked(expected.old.len())?;
            if old != expected.old || appended.len() != expected.count {
                return None;
            }
            result.extend(expected.originals);
            result.extend(appended);
        }
        Some(result)
    }

    pub(super) fn quantized_start(&self, beat: f64) -> f64 {
        self.generate.quantized_start(beat)
    }
}

fn split_notes(
    clips: &ClipSet<'_>,
    beat: f64,
    selected: impl Fn(NoteId) -> bool,
    edits: &mut Vec<Command>,
    appended: &mut BTreeMap<ClipId, AppendedNotes>,
) {
    let mut sources = BTreeSet::new();
    for &clip in &clips.clips {
        let Some(local) = clips.local_in_clip(clip, beat) else {
            continue;
        };
        for (index, note) in clip.notes.iter().enumerate() {
            let Some(member) = clip.note(index) else {
                continue;
            };
            if selected(member.id)
                && local - note.start >= 1.0 / 1024.0
                && note.end - local >= 1.0 / 1024.0
                && clip
                    .source
                    .is_none_or(|source| sources.insert((source, index)))
            {
                edits.push(Command::SplitNote {
                    note: member.id,
                    beat: local,
                });
                let pending = appended
                    .entry(clip.target.id)
                    .or_insert_with(|| AppendedNotes::new(clip));
                pending.originals.push(member.id);
                pending.count += 1;
            }
        }
    }
}

impl Editor {
    pub(super) fn split_selected_notes(
        &mut self,
        clips: &ClipSet<'_>,
        beat: f64,
        out: &mut Vec<Command>,
    ) {
        let mut appended = BTreeMap::new();
        split_notes(
            clips,
            beat,
            |id| self.selected_notes.contains(&id),
            out,
            &mut appended,
        );
        if !appended.is_empty() {
            self.tools.pending = Some(PendingSelection {
                stamp: clips.active.target.session.stamp(),
                clips: appended,
            });
        }
    }

    pub(super) fn join_selected_notes(&mut self, clips: &ClipSet<'_>, out: &mut Vec<Command>) {
        let mut notes = self.selected_roll_notes(clips, self.note);
        if notes.len() < 2 || notes.len() != self.selected_notes.len() {
            return;
        }
        notes.sort_by(|a, b| {
            a.note
                .start
                .total_cmp(&b.note.start)
                .then(a.index.cmp(&b.index))
        });
        let first = notes[0];
        let mut end = first.note.end;
        // Reject mismatched extension fields too. A join keeps only the first note's payload.
        let payload = |data: &Value| {
            let mut fields = data.clone();
            if let Some(fields) = fields.as_object_mut() {
                fields.remove("start");
                fields.remove("length");
            }
            fields
        };
        let original = payload(first.data());
        for &member in &notes {
            if member.clip.target.id != first.clip.target.id
                || !member.data()["mpe"].is_null()
                || member.note.start > end + 1e-8
                || payload(member.data()) != original
            {
                return;
            }
            end = end.max(member.note.end);
        }
        out.push(Command::SetNoteLength {
            note: first.id,
            length: end - first.note.start,
        });
        out.extend(
            notes[1..]
                .iter()
                .map(|note| Command::DeleteNote { note: note.id }),
        );
        self.select_note(first.clip.target, first.index);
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
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        visible: Option<&[VisibleNote<'_>]>,
        using_secondary: bool,
        out: &mut Vec<Command>,
    ) -> bool {
        let tool = self.tools.current(using_secondary);
        if !self.tools.active() && tool == Tool::Select && !self.tools.lasso {
            return false;
        }
        let owned;
        let visible = if let Some(notes) = visible {
            notes
        } else {
            owned = clips.visible(grid);
            &owned
        };
        let target = clips.active.target;
        if tool != Tool::Select
            && !self.tools.active()
            && response.secondary_clicked()
            && let Some(pointer) = response
                .interact_pointer_pos()
                .filter(|&p| grid.canvas.contains(p))
            && let Some(hit) = ClipSet::hit(visible, pointer)
        {
            out.push(Command::DeleteNote { note: hit.note.id });
            response.request_focus();
            return true;
        }

        let mut began = false;
        if !self.tools.active() {
            if self.note_press.is_some()
                || self.dragging_notes()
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
                Tool::Select | Tool::Draw if ClipSet::hit(visible, anchor).is_some() => {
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
            stroke.advance(stroke.anchor, grid, visible, self.tools.paint_step);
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
                stroke.advance(pointer, grid, visible, self.tools.paint_step);
            }
        }
        let mut edits = Vec::new();
        let mut appended = BTreeMap::new();
        match &stroke.path {
            StrokePath::Sweep(touched) => {
                let notes = ClipSet::unique_notes(touched.iter().filter_map(|&id| clips.note(id)));
                if released || clips.multi() {
                    if stroke.tool == Tool::Erase {
                        edits.extend(notes.map(|note| Command::DeleteNote { note: note.id }));
                    } else {
                        let muted = touched
                            .iter()
                            .filter_map(|&id| clips.note(id))
                            .any(|note| !is_muted(note.data()));
                        edits.extend(notes.filter(|note| is_muted(note.data()) != muted).map(
                            |note| Command::SetNoteMute {
                                note: note.id,
                                muted,
                            },
                        ));
                    }
                }
                if !released {
                    for note in visible
                        .iter()
                        .filter(|note| touched.contains(&note.note.id))
                    {
                        paint_note_preview(painter, note.rect);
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
                        self.selected_notes
                            .extend(visible.iter().filter_map(|note| {
                                (!note.note.clip.locked && lasso_takes(path, note.rect))
                                    .then_some(note.note.id)
                            }));
                    } else if !stroke.modifiers.shift {
                        edits.extend(self.select_grid_note(response, clips, grid, stroke.anchor));
                    }
                    self.update_note_index(target);
                }
            }
            _ if stroke.tool == Tool::Split => {
                let raw = grid.beat(stroke.anchor.x);
                let beat = if stroke.modifiers.alt || self.tools.split_pointer {
                    raw
                } else {
                    self.snap_roll(clips, raw)
                };
                if released || clips.multi() {
                    let all = stroke.modifiers.shift || self.tools.split_all;
                    let hit = ClipSet::hit(visible, stroke.anchor);
                    split_notes(
                        clips,
                        beat,
                        |id| all || hit.is_some_and(|hit| hit.note.id == id),
                        &mut edits,
                        &mut appended,
                    );
                }
                if !released {
                    painter.vline(grid.x(beat), grid.canvas.y_range(), Stroke::new(1.0, AMBER));
                }
            }
            _ => {
                let placed = self.placed_notes(&stroke, grid, clips, modifiers);
                let mut batches = BTreeMap::<ClipId, (OpenClip<'_>, Vec<SessionNote>)>::new();
                for (clip, note) in placed {
                    if !released {
                        paint_pitch(
                            painter,
                            clips,
                            grid,
                            clip,
                            note.start,
                            note.start + note.length,
                            note.pitch,
                        );
                    }
                    if released || clips.multi() {
                        let clip = clips.source_representative(clip);
                        let notes = &mut batches
                            .entry(clip.target.id)
                            .or_insert_with(|| (clip, Vec::new()))
                            .1;
                        if clip.source.is_none()
                            || !notes
                                .iter()
                                .any(|old| old.pitch == note.pitch && old.start == note.start)
                        {
                            notes.push(note);
                        }
                    }
                }
                for (id, (clip, notes)) in batches {
                    let command = if clip.target.session_slot.is_some() {
                        Command::TransformMidiNotes {
                            clip: id,
                            changes: Vec::new(),
                            additions: notes.iter().copied().map(|note| (None, note)).collect(),
                        }
                    } else if let Some(index) = clip
                        .target
                        .track
                        .clips
                        .iter()
                        .filter(|clip| matches!(clip.content, ClipContent::Midi(_)))
                        .position(|candidate| std::ptr::eq(candidate, clip.target.clip))
                    {
                        Command::AppendMidiNotes {
                            track: clip.target.track.id,
                            index,
                            notes: notes.clone(),
                        }
                    } else {
                        continue;
                    };
                    if released {
                        let pending = appended
                            .entry(id)
                            .or_insert_with(|| AppendedNotes::new(clip));
                        pending.count += notes.len();
                    }
                    edits.push(command);
                }
            }
        }
        if released {
            self.anchor = grid.beat(stroke.anchor.x);
            if !appended.is_empty() && out.is_empty() {
                self.tools.pending = Some(PendingSelection {
                    stamp: stroke.stamp,
                    clips: appended,
                });
            }
            self.multi_clip.set_preview(stroke.stamp, Vec::new());
            out.extend(edits);
        } else if down {
            if clips.multi() {
                self.multi_clip.set_preview(stroke.stamp, edits);
            }
            self.tools.stroke = Some(stroke);
        }
        ui.ctx().request_repaint();
        true
    }

    fn snap_roll(&self, clips: &ClipSet<'_>, beat: f64) -> f64 {
        if self.grid_settings.snap {
            self.edit_grid(clips.active.target)
                .snap(clips.origin + beat)
                - clips.origin
        } else {
            beat
        }
    }

    fn placed_notes<'a>(
        &self,
        stroke: &StrokeGesture,
        grid: RollGeometry<'_>,
        clips: &ClipSet<'a>,
        modifiers: Modifiers,
    ) -> Vec<(OpenClip<'a>, SessionNote)> {
        let end = clips.length;
        let target = clips.active.target;
        let snap = |beat: f64| {
            if modifiers.alt {
                beat
            } else {
                self.snap_roll(clips, beat)
            }
        };
        let pitch = |pos: Pos2| grid.pitch(pos.y);
        let anchor = grid.beat(stroke.anchor.x);
        let from = snap(anchor).clamp(0.0, end - MIN_LENGTH);
        let to = snap(grid.beat(stroke.last.x)).clamp(0.0, end - MIN_LENGTH);
        let keep = self.tools.keep_scale;
        let mut notes = Vec::new();
        let mut add = |place: Option<Placement<'a>>, pitch: u8, length: f64, velocity: f64| {
            if let Some(place) = place
                && place.source_start >= 0.0
                && place.remaining >= MIN_LENGTH
            {
                notes.push((
                    place.clip,
                    SessionNote {
                        pitch: keep_pitch(pitch, keep),
                        start: place.source_start,
                        length: length.clamp(MIN_LENGTH, place.remaining),
                        velocity,
                        articulation: 0,
                    },
                ));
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
                        clips.placement(slot as f64 * self.tools.paint_step),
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
                add(clips.placement(left.0), left.1, step, velocity);
                let span = right.0 - left.0;
                let interior = ((span + 1e-9) / step).floor() as usize;
                for slot in 1..interior {
                    let offset = slot as f64 * step;
                    let pitch = f64::from(left.1)
                        + (f64::from(right.1) - f64::from(left.1)) * offset / span;
                    add(
                        clips.placement(left.0 + offset),
                        pitch.round() as u8,
                        step,
                        velocity,
                    );
                }
                if right != left {
                    add(clips.placement(right.0), right.1, step, velocity);
                }
            }
            _ => {
                let moved = stroke.anchor.distance(stroke.last) > 3.0;
                let start = if moved && modifiers.shift { to } else { from };
                let placement = if clips.multi() {
                    if clips.placement(anchor).is_none() {
                        return Vec::new();
                    }
                    let raw = if moved && modifiers.shift {
                        grid.beat(stroke.last.x)
                    } else {
                        anchor
                    };
                    clips.placement_near(raw, start)
                } else {
                    clips.placement(start)
                };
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
                        .unwrap_or_else(|| self.edit_grid(target).step(clips.origin + start))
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
                            add(placement, pitch, length, velocity);
                        }
                    }
                }
            }
        }
        notes
    }
}

impl StrokeGesture {
    fn advance(
        &mut self,
        pointer: Pos2,
        grid: RollGeometry<'_>,
        notes: &[VisibleNote<'_>],
        step: f64,
    ) {
        if !pointer.x.is_finite() || !pointer.y.is_finite() {
            return;
        }
        let pointer = if matches!(self.path, StrokePath::Sweep(_)) {
            pointer
        } else {
            let mut pointer = grid.canvas.clamp(pointer);
            pointer.y = pointer.y.min(grid.rows_bottom() - 0.01);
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
                for note in notes {
                    if !note.note.clip.locked
                        && !touched.contains(&note.note.id)
                        && range.intersects(note.rect)
                        && segment_hits(self.last, pointer, note.rect)
                    {
                        touched.insert(note.note.id);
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
