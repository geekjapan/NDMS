// SPDX-License-Identifier: AGPL-3.0-only
// Audio tool gestures adapt Nota's AudioClipEditorView.cs and ClipEnvelopeEditor.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{PointerButton, Response};
use ndms_session::{ClipEnvelopeLane as Lane, ClipEnvelopePoint as Point};

use super::{
    SelectedClip,
    audio_view::primary_release,
    lanes::controller::gesture::LineShape,
    tools::{STEPS, Tool},
    *,
};

mod commands;
mod controls;
mod detail;
mod edits;
mod material;
mod palette;
mod picker;
mod points;
mod trim;
mod view;

pub(crate) use detail::Detail;
pub(super) use material::Material;
pub(crate) use material::RetainedTime;
pub(super) use trim::Window;

pub(crate) use commands::{EnvelopeCommand, EnvelopeContext, EnvelopeTarget};
use controls::{Action, Controls, Handle};
use edits::{Bounds, Item, TimeRange, Transform};
use picker::Kind;

const GRAB: f32 = 7.0;

/// The step of the Line tool in beats.
#[derive(Clone, Copy)]
struct LineStep(f64);

impl Default for LineStep {
    fn default() -> Self {
        Self(super::ToolOptions::default().line_step)
    }
}

#[derive(Default)]
pub(super) struct AudioTools {
    /// Edits the envelopes of a MIDI clip over the piano roll, with the tool picked there.
    roll: Option<Tool>,
    pub(super) detail: detail::Detail,
    pub(super) view: view::WaveView,
    palette: palette::Palette,
    kind: Option<Kind>,
    last_kind: Option<Kind>,
    selected: BTreeSet<usize>,
    selection_points: Vec<Point>,
    target: Option<(ClipId, u64)>,
    controls: Controls,
    menu_beat: f64,
    panel_request: Option<(EnvelopeTarget, side_panel::Section)>,
    escaped_amount: bool,
    pub(super) context: Option<EnvelopeContext>,
    pub(super) queued: Option<(EnvelopeTarget, EnvelopeCommand)>,
    pub(super) bindings: Vec<(EnvelopeCommand, egui::KeyboardShortcut)>,
    line: LineShape,
    line_step: LineStep,
    held: Option<Gesture>,
    scrub: Option<(Stamp, f64)>,
    trim: Option<(Stamp, trim::Edge)>,
    /// The warp marker that a click picked. Its position shows beside it.
    pub(super) marker: Option<(ClipId, usize)>,
    revision: u64,
    preview: Option<((ClipId, Stamp), Command)>,
}

#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub(super) rect: Rect,
    /// The part of `rect` on screen, or beside it. It takes the pointer.
    pub(super) visible: Rect,
    pub(super) material: Material<'a>,
    pub(super) grid: EditGrid<'a>,
    /// The beat of the grid where the envelope starts.
    pub(super) grid_start: f64,
    pub(super) clock: Option<(&'a ndms_transport::TempoMap, f64)>,
}

pub(super) struct Envelopes {
    pub(super) volume: Vec<Point>,
    pan: Vec<Point>,
    velocity: Vec<Point>,
    guide: Option<Vec<Point>>,
}

impl Envelopes {
    fn points(&self, lane: Lane) -> &Vec<Point> {
        match lane {
            Lane::Volume => &self.volume,
            Lane::Pan => &self.pan,
            Lane::Velocity => &self.velocity,
        }
    }
}

struct Gesture {
    owner: (ClipId, Stamp),
    from: Pos2,
    last: Pos2,
    travel: egui::Vec2,
    moved: bool,
    kind: Grab,
    draft: Vec<Point>,
    before: (BTreeSet<usize>, Option<TimeRange>),
}

enum Grab {
    Move(usize, Vec<Point>, BTreeSet<usize>),
    Point(usize, Vec<Point>),
    Bend(usize),
    Line(Point, Vec<Point>),
    Time(Option<TimeRange>),
    Range(Vec<Item>),
    Handle(Handle, Vec<Item>),
    Erase,
    Frame(BTreeSet<usize>, bool),
}

impl AudioTools {
    pub(super) fn cancel(&mut self) {
        self.scrub = None;
        self.trim = None;
        if let Some(held) = self.held.take() {
            (self.selected, self.controls.range) = held.before;
        }
        self.preview = None;
        self.controls.cancel();
    }

    /// Tools, shapes and steps are settings that every clip editor shares (ClipToolPrefs.cs).
    pub(super) fn set_options(&mut self, secondary: Tool, line: LineShape, step: f64) {
        self.palette.secondary = secondary;
        self.line = line;
        self.line_step.0 = step;
    }

    pub(super) fn options(&self) -> (Tool, LineShape, f64) {
        (self.palette.secondary, self.line, self.line_step.0)
    }

    pub(super) fn clear_target(&mut self) {
        self.palette.release();
        self.cancel();
        self.selected.clear();
        self.selection_points.clear();
        self.controls.range = None;
        self.context = None;
    }

    pub(super) fn preview(&self, stamp: Stamp) -> Option<(ClipId, u64, &Command)> {
        let ((clip, held), command) = self.preview.as_ref()?;
        (*held == stamp).then_some((*clip, self.revision, command))
    }

    pub(super) fn volume_preview(&self) -> Option<(ClipId, Stamp, audio_view::EditorShape)> {
        let (
            (clip, stamp),
            Command::SetClipEnvelope {
                lane: Lane::Volume,
                points,
                ..
            },
        ) = self.preview.as_ref()?
        else {
            return None;
        };
        Some((
            *clip,
            *stamp,
            audio_view::EditorShape::Volume(points.as_slice().into()),
        ))
    }

    pub(super) fn begin(
        &mut self,
        ui: &Ui,
        target: SelectedClip<'_>,
        panel: &mut side_panel::Panel,
    ) {
        let owner = (target.id, target.session.stamp());
        self.escaped_amount =
            self.controls.holding_amount(owner) && ui.input(|input| input.key_pressed(Key::Escape));
        let identity = (target.id, owner.1.generation);
        if self.target != Some(identity) {
            self.clear_target();
            self.view = Default::default();
            self.target = Some(identity);
        }
        self.controls.begin_frame(owner);
        if let Some((address, section)) = self.panel_request.take()
            && address.clip == target.id
            && address.stamp == owner.1
            && Some(address.lane) == self.lane()
        {
            panel.shown = true;
            panel.pick(section);
        }
    }

    /// Notes and envelopes share the piano roll. Another clip opens on its notes, while the
    /// clips of one view keep the envelopes on screen (ClipEditorView.OnActiveClipChanged).
    /// Generate draws there too, so it brings the notes back (SyncGenerate).
    pub(super) fn begin_roll(
        &mut self,
        ui: &Ui,
        clips: &clip_set::ClipSet<'_>,
        panel: &mut side_panel::Panel,
    ) {
        let target = clips.active.target;
        let opened = self.target.is_some_and(|(clip, _)| clip != target.id) && !clips.multi();
        if opened
            || target.session_slot.is_some()
            || panel.shown && panel.picked == side_panel::Section::Generate
        {
            self.close(panel);
        }
        self.begin(ui, target, panel);
    }

    pub(super) fn panel_section(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        section: side_panel::Section,
        material: Material<'_>,
        time_bpm: Option<f64>,
        picked: bool,
    ) {
        if let Some(lane) = self.lane() {
            let bounds = Bounds {
                lane,
                length: material.length,
            };
            let authored = read_points(target.data, lane);
            self.sync_selection(&authored, bounds);
            let items = self.items(&authored, bounds);
            if section == side_panel::Section::EnvelopePoints {
                let count = items.iter().filter(|i| i.selected).count();
                let detail = match (count, items.len()) {
                    (0, 1) => "1 point".into(),
                    (0, all) => format!("{all} points"),
                    (_, all) => format!("{count} of {all} selected"),
                };
                section.heading(ui, &detail);
                let change = ui
                    .push_id(lane.field(), |ui| {
                        ui.add_enabled_ui(self.held.is_none(), |ui| {
                            points::section(
                                ui,
                                target,
                                material,
                                time_bpm,
                                &items,
                                bounds,
                                self.controls.range,
                            )
                        })
                        .inner
                    })
                    .inner;
                self.controls
                    .points((target.id, target.session.stamp()), change);
                return;
            }
            self.controls.panel_section(
                ui,
                section,
                &items,
                bounds,
                (target.id, target.session.stamp()),
                picked,
            );
        }
    }

    pub(super) fn bar(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        material: Material<'_>,
        panel: &mut side_panel::Panel,
        out: &mut Vec<Command>,
    ) {
        let owner = (target.id, target.session.stamp());
        self.picker(ui, target, panel, out);
        if let Some(lane) = self.lane() {
            let bounds = Bounds {
                lane,
                length: material.length,
            };
            ui.add_enabled_ui(self.held.is_none() && bounds.length > 0.0, |ui| {
                egui::containers::menu::MenuButton::new("Edit envelope")
                    .config(
                        egui::containers::menu::MenuConfig::new()
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                    )
                    .ui(ui, |ui| {
                        let authored = read_points(target.data, lane);
                        self.sync_selection(&authored, bounds);
                        let items = self.items(&authored, bounds);
                        self.controls.menu(ui, &items, bounds, owner);
                    });
            });
        }
        // The piano roll has its own tools.
        if self.roll.is_none() {
            self.palette(ui, target.session_slot.is_some());
        }
        if self.active_tool() == Tool::Line && self.lane().is_some() {
            egui::ComboBox::from_id_salt("clip-envelope-line-shape")
                .selected_text(match self.line {
                    LineShape::Line => "Straight",
                    LineShape::Curve => "Curve",
                    LineShape::Steps => "Steps",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.line, LineShape::Line, loc("Straight"));
                    ui.selectable_value(&mut self.line, LineShape::Curve, loc("Curve"));
                    ui.selectable_value(&mut self.line, LineShape::Steps, loc("Steps"));
                });
            // The audio editor reads the Line tool's step for its staircase.
            let step = &mut self.line_step.0;
            let name = |step: f64| STEPS.iter().find(|(beats, _)| *beats == step);
            egui::ComboBox::from_id_salt("clip-envelope-line-step")
                .selected_text(name(*step).map_or("1/16", |(_, name)| name))
                .show_ui(ui, |ui| {
                    for (beats, name) in STEPS {
                        ui.selectable_value(step, beats, name);
                    }
                })
                .response
                .on_hover_text("Line step");
        }
    }

    pub(super) fn envelope(&self) -> bool {
        self.lane().is_some()
    }

    pub(super) fn scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    pub(super) fn scrub_waveform(
        &mut self,
        response: &Response,
        target: SelectedClip<'_>,
        frame: Frame<'_>,
        position: f64,
        over_handle: impl Fn(Pos2, bool) -> bool,
        beat_at: impl Fn(f32, bool) -> f64,
    ) -> Option<f64> {
        let stamp = target.session.stamp();
        let (cancel, pressed, down, alt) = response.ctx.input(|input| {
            (
                !input.focused || input.key_pressed(Key::Escape),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.modifiers.alt,
            )
        });
        let release = primary_release(response);
        if cancel
            || !response.enabled()
            || target.session_slot.is_some()
            || self.scrub.is_some_and(|(owner, _)| owner != stamp)
            || !down && release.is_none()
        {
            self.scrub = None;
            return None;
        }
        if pressed {
            self.scrub = None;
        }
        let pointer = release
            .map(|(pos, _)| pos)
            .or_else(|| response.interact_pointer_pos())?;
        if pressed {
            if !(response.is_pointer_button_down_on()
                || response.clicked_by(PointerButton::Primary))
            {
                return None;
            }
            let ruler = pointer.y < response.rect.top() + TIME_HEADER;
            if !ruler {
                let local = frame.material.position(position)?;
                if (pointer.x - frame.x(local)).abs() > 4.0 {
                    return None;
                }
                if let Some(lane) = self.lane() {
                    if self.active_tool() == Tool::Line && frame.fade_edge(pointer.x).is_some() {
                        return None;
                    }
                    let points = read_points(target.data, lane);
                    let bounds = Bounds {
                        lane,
                        length: frame.material.length,
                    };
                    let (point, curve) = frame.hits(&points, bounds, pointer);
                    if point.is_some()
                        || curve.is_some()
                        || self
                            .controls
                            .range
                            .is_some_and(|range| range.holds(frame.raw_beat(pointer.x)))
                        || controls::selection_frame(frame, lane, &self.items(&points, bounds))
                            .and_then(|rect| Handle::hit(rect, pointer))
                            .is_some()
                    {
                        return None;
                    }
                } else if over_handle(pointer, alt) {
                    return None;
                }
            }
            response.request_focus();
        } else if self.scrub.is_none() {
            return None;
        }
        response
            .ctx
            .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        let beat = beat_at(pointer.x, release.map_or(alt, |(_, mods)| mods.alt)).max(0.0);
        let last = self.scrub.replace((stamp, beat));
        (last.is_none_or(|(_, previous)| previous != beat) && (beat - position).abs() > 1e-9)
            .then_some(beat)
    }

    // Resolve input before drawing the waveform. Playback and both waveform views
    // need the same time-ordered draft, even while a point crosses a neighbour.
    pub(super) fn envelopes(
        &mut self,
        response: &Response,
        target: SelectedClip<'_>,
        frame: Frame<'_>,
        playhead: f64,
        out: &mut Vec<Command>,
    ) -> Envelopes {
        let mut shown = Envelopes {
            volume: read_points(target.data, Lane::Volume),
            pan: Vec::new(),
            velocity: Vec::new(),
            guide: None,
        };
        let Some(lane) = self.lane() else {
            return shown;
        };
        if !frame.rect.is_positive() || frame.material.length <= 0.0 {
            self.cancel();
            return shown;
        }
        match lane {
            Lane::Volume => {}
            Lane::Pan => shown.pan = read_points(target.data, lane),
            Lane::Velocity => shown.velocity = read_points(target.data, lane),
        }
        shown.guide = self.interact(response, target, frame, playhead, out, (lane, &shown));
        let preview = self
            .preview(target.session.stamp())
            .map(|(_, _, command)| command);
        for edit in preview.into_iter().chain(out.iter()) {
            if let Command::SetClipEnvelope { clip, lane, points } = edit
                && *clip == target.id
            {
                match lane {
                    Lane::Volume => shown.volume.clone_from(points),
                    Lane::Pan => shown.pan.clone_from(points),
                    Lane::Velocity => shown.velocity.clone_from(points),
                }
            }
        }
        shown
    }

    fn interact(
        &mut self,
        response: &Response,
        target: SelectedClip<'_>,
        frame: Frame<'_>,
        playhead: f64,
        out: &mut Vec<Command>,
        (lane, shown): (Lane, &Envelopes),
    ) -> Option<Vec<Point>> {
        let authored = shown.points(lane);
        let owner = (target.id, target.session.stamp());
        self.controls.finish_frame();
        let address = EnvelopeTarget {
            clip: target.id,
            stamp: owner.1,
            lane,
        };
        let queued = self
            .queued
            .take()
            .filter(|(expected, _)| *expected == address);
        let previous_commands = out.len();
        let bounds = Bounds {
            lane,
            length: frame.material.length,
        };
        self.sync_selection(authored, bounds);
        self.controls.range = self
            .controls
            .range
            .and_then(|r| TimeRange::between(r.start, r.end, bounds));
        let items = self.items(authored, bounds);
        self.context = response
            .enabled()
            .then(|| self.command_context(response, address, &items));
        let (focused, escape, pressed, down, mods) = response.ctx.input(|input| {
            (
                input.focused,
                input.key_pressed(Key::Escape),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.modifiers,
            )
        });
        if !focused
            || escape
            || self.escaped_amount
            || self.held.as_ref().is_some_and(|held| held.owner != owner)
        {
            if self.escaped_amount
                || self.controls.holding_amount(owner)
                || self.held.as_ref().is_some_and(|held| held.owner == owner)
            {
                self.cancel();
            } else {
                self.clear_target();
            }
            return None;
        } else if pressed
            && !self.scrubbing()
            && (response.is_pointer_button_down_on() || response.clicked_by(PointerButton::Primary))
            && let Some(pointer) = response
                .interact_pointer_pos()
                .filter(|p| frame.visible.contains(*p))
        {
            response.request_focus();
            self.controls.cancel();
            let at = frame.point(lane, pointer, mods.alt);
            let toggle = mods.command || mods.ctrl;
            if self.active_tool() == Tool::Split {
                split(target, frame.material.song_beat(at.beat), out);
            } else {
                let before = (self.selected.clone(), self.controls.range);
                let (nearest, curve) = frame.hits(authored, bounds, pointer);
                let range = self.controls.range;
                let handle = if range.is_none() && self.active_tool() == Tool::Select {
                    controls::selection_frame(frame, lane, &items)
                        .and_then(|rect| Handle::hit(rect, pointer))
                } else {
                    None
                };
                let mut draft = authored.to_vec();
                let kind = match self.active_tool() {
                    Tool::Erase => {
                        self.controls.range = None;
                        Grab::Erase
                    }
                    Tool::Line => {
                        self.controls.range = None;
                        let mut start = at;
                        if let Some(beat) = frame.fade_edge(pointer.x) {
                            start.beat = beat;
                            if lane == Lane::Volume && self.roll.is_none() {
                                start.value = 0.0;
                            }
                        }
                        Grab::Line(start, authored.to_vec())
                    }
                    Tool::Select
                        if !toggle
                            && !mods.shift
                            && let Some(range) =
                                range.filter(|range| range.holds(frame.raw_beat(pointer.x))) =>
                    {
                        Grab::Range(edits::cut(&items, range, bounds))
                    }
                    _ if let Some(index) = nearest => {
                        self.controls.range = None;
                        if toggle {
                            if !self.selected.insert(index) {
                                self.selected.remove(&index);
                            }
                            return None;
                        }
                        if !self.selected.contains(&index) {
                            if !mods.shift {
                                self.selected.clear();
                            }
                            self.selected.insert(index);
                        }
                        Grab::Move(index, authored.to_vec(), self.selected.clone())
                    }
                    _ if let Some(handle) = handle => Grab::Handle(handle, items.clone()),
                    _ if let Some(index) = curve
                        && !toggle
                        && !mods.shift =>
                    {
                        self.controls.range = None;
                        Grab::Bend(index)
                    }
                    Tool::Draw => {
                        self.controls.range = None;
                        let index = draft.partition_point(|point| point.beat <= at.beat);
                        draft.insert(index, at);
                        self.selected = BTreeSet::from([index]);
                        Grab::Point(index, draft.clone())
                    }
                    _ if mods.shift && !toggle => Grab::Time(range),
                    _ => {
                        self.controls.range = None;
                        Grab::Frame(self.selected.clone(), toggle)
                    }
                };
                self.held = Some(Gesture {
                    owner,
                    from: pointer,
                    last: pointer,
                    travel: egui::Vec2::ZERO,
                    moved: false,
                    kind,
                    draft,
                    before,
                });
            }
        }

        let release = primary_release(response);
        let select = self.active_tool() == Tool::Select;
        if let Some(held) = &mut self.held {
            if let Some((pointer, modifiers)) = release.or_else(|| {
                down.then(|| {
                    response
                        .interact_pointer_pos()
                        .map(|pointer| (pointer, mods))
                })
                .flatten()
            }) {
                let at = frame.point(lane, pointer, modifiers.alt);
                let fine = modifiers.command || modifiers.ctrl;
                held.travel += (pointer - held.last) * if fine { 0.25 } else { 1.0 };
                let displacement = (pointer - held.from).abs();
                held.moved |= displacement.x > 3.0 || displacement.y > 3.0;
                let adjusted = held.from + held.travel;
                let free = fine || modifiers.alt;
                match &held.kind {
                    Grab::Move(index, base, selected) if held.moved => {
                        let origin = frame.point(lane, held.from, true);
                        let cursor = frame.point(lane, adjusted, true);
                        let delta = held.travel;
                        let horizontal = !modifiers.shift || delta.x.abs() >= delta.y.abs();
                        let vertical = !modifiers.shift || delta.y.abs() > delta.x.abs();
                        let mut beats = 0.0;
                        if horizontal && (free || delta.x.abs() > 3.0) {
                            beats = cursor.beat - origin.beat;
                            if !free {
                                let beat = base[*index].beat;
                                beats = frame.snap(beat + beats) - beat;
                            }
                        }
                        let level = if vertical {
                            cursor.value - origin.value
                        } else {
                            0.0
                        };
                        move_points(&mut held.draft, base, selected, frame, lane, beats, level);
                    }
                    Grab::Move(_, base, _) => held.draft.clone_from(base),
                    Grab::Point(index, base) => {
                        held.draft.clone_from(base);
                        held.draft[*index] = frame.point(lane, adjusted, free);
                    }
                    Grab::Bend(index) if held.moved => {
                        let a = authored[*index];
                        let b = authored[*index + 1];
                        let curve = curve_for_midpoint(a.value, b.value, at.value);
                        if self.selected.contains(index) && self.selected.contains(&(index + 1)) {
                            for i in 0..authored.len().saturating_sub(1) {
                                if self.selected.contains(&i) && self.selected.contains(&(i + 1)) {
                                    held.draft[i].curve = curve;
                                }
                            }
                        } else {
                            held.draft[*index].curve = curve;
                        }
                    }
                    Grab::Bend(_) => held.draft.clone_from(authored),
                    Grab::Time(before) => {
                        self.controls.range = if held.moved {
                            TimeRange::between(
                                frame.beat(held.from.x, modifiers.alt),
                                at.beat,
                                bounds,
                            )
                        } else {
                            *before
                        };
                        if let Some(range) = self.controls.range {
                            self.selected = authored
                                .iter()
                                .enumerate()
                                .filter_map(|(i, point)| range.holds(point.beat).then_some(i))
                                .collect();
                        } else if held.moved {
                            self.selected.clear();
                        }
                    }
                    Grab::Range(base) => {
                        if held.moved {
                            let origin = frame.point(lane, held.from, true);
                            let start = controls::points(base);
                            let picked = base
                                .iter()
                                .enumerate()
                                .filter_map(|(i, item)| item.selected.then_some(i))
                                .collect();
                            held.draft.clone_from(&start);
                            move_points(
                                &mut held.draft,
                                &start,
                                &picked,
                                frame,
                                lane,
                                0.0,
                                frame.point(lane, adjusted, true).value - origin.value,
                            );
                            if held.draft == start {
                                held.draft.clone_from(authored);
                            }
                        } else {
                            held.draft.clone_from(authored);
                        }
                    }
                    Grab::Handle(handle, base) => {
                        if held.moved
                            && let Some(transform) = handle.transform(
                                base,
                                frame,
                                [adjusted, held.from],
                                free || held.travel.x.abs() <= 3.0,
                                lane,
                                self.controls.db,
                            )
                        {
                            let result = transform.apply(base, bounds);
                            self.selected = result
                                .iter()
                                .enumerate()
                                .filter_map(|(i, item)| item.selected.then_some(i))
                                .collect();
                            held.draft = controls::points(&result);
                        } else {
                            self.selected = base
                                .iter()
                                .enumerate()
                                .filter_map(|(i, item)| item.selected.then_some(i))
                                .collect();
                            held.draft.clone_from(authored);
                        }
                    }
                    Grab::Line(start, base) => {
                        let ramp = ramp(*start, at, self.line, self.line_step.0);
                        held.draft = edits::laid_over(base, ramp);
                    }
                    Grab::Erase => held.draft.retain(|point| {
                        distance_from_stroke(frame.position(lane, *point), held.last, pointer)
                            > GRAB
                    }),
                    Grab::Frame(before, toggle) => {
                        let area = Rect::from_two_pos(held.from, pointer);
                        self.selected = authored
                            .iter()
                            .enumerate()
                            .filter_map(|(i, point)| {
                                let visible = bounds.shows(point.beat);
                                let inside = area.contains(frame.position(lane, *point));
                                (visible && (inside ^ (*toggle && before.contains(&i))))
                                    .then_some(i)
                            })
                            .collect();
                    }
                }
                if select
                    && !held.moved
                    && response.clicked_by(PointerButton::Primary)
                    && !modifiers.shift
                    && !fine
                {
                    let double = crate::workspace_ui::pointer_double_click(response);
                    match &held.kind {
                        Grab::Frame(before, false)
                            if before.is_empty() && held.before.1.is_none() =>
                        {
                            let point = frame.point(lane, held.from, modifiers.alt);
                            let index = held.draft.partition_point(|p| p.beat <= point.beat);
                            held.draft.insert(index, point);
                        }
                        Grab::Move(index, ..) if double => {
                            held.draft.remove(*index);
                            self.selected.clear();
                        }
                        Grab::Move(index, ..) => self.selected = BTreeSet::from([*index]),
                        Grab::Bend(index) if double => held.draft[*index].curve = 0.0,
                        Grab::Range(_) => {
                            self.controls.range = None;
                            self.selected = frame
                                .hits(authored, bounds, pointer)
                                .0
                                .into_iter()
                                .collect();
                        }
                        _ => {}
                    }
                }
                if matches!(held.kind, Grab::Line(..) | Grab::Erase) {
                    self.selected = carry_selection(authored, &held.before.0, &held.draft);
                }
                held.last = pointer;
                let mut ordering: Vec<_> = (0..held.draft.len()).collect();
                ordering.sort_by(|&a, &b| held.draft[a].beat.total_cmp(&held.draft[b].beat));
                let ordered: Vec<_> = ordering.iter().map(|&index| held.draft[index]).collect();
                let draft =
                    (ordered != *authored).then(|| command(target.id, lane, ordered.clone()));
                if release.is_some() {
                    let held = self.held.take().expect("active gesture");
                    if let Some(draft) = draft {
                        if matches!(
                            held.kind,
                            Grab::Move(..)
                                | Grab::Point(..)
                                | Grab::Bend(..)
                                | Grab::Handle(..)
                                | Grab::Line(..)
                                | Grab::Erase
                        ) {
                            self.selected = ordering
                                .iter()
                                .enumerate()
                                .filter_map(|(next, previous)| {
                                    self.selected.contains(previous).then_some(next)
                                })
                                .collect();
                        } else {
                            self.selected.clear();
                        }
                        self.selection_points = ordered;
                        out.push(draft);
                    }
                    self.preview = None;
                } else if self.preview.as_ref().map(|(_, old)| old) != draft.as_ref() {
                    self.revision = self.revision.wrapping_add(1);
                    self.preview = draft.map(|draft| (owner, draft));
                }
            } else {
                self.cancel();
            }
        }
        let mut visual = None;
        if self.held.is_none() && out.len() == previous_commands {
            if response.secondary_clicked()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                if frame.visible.contains(pointer)
                    && !self
                        .controls
                        .range
                        .is_some_and(|r| r.holds(frame.raw_beat(pointer.x)))
                {
                    let (point, segment) = frame.hits(authored, bounds, pointer);
                    let mut next = authored.clone();
                    match (point, segment) {
                        (Some(i), _) if self.selected.len() <= 1 || !self.selected.contains(&i) => {
                            next.remove(i);
                        }
                        (None, Some(i))
                            if !self.selected.contains(&i) || !self.selected.contains(&(i + 1)) =>
                        {
                            next[i].curve = 0.;
                        }
                        _ => {}
                    }
                    if next != *authored {
                        self.selected = carry_selection(authored, &self.selected, &next);
                        self.selection_points.clone_from(&next);
                        self.preview = None;
                        out.push(command(target.id, lane, next));
                        return None;
                    }
                }
                self.menu_beat = frame.beat(pointer.x, mods.alt);
            }
            self.controls
                .context_menu(response, self.selected.len(), self.menu_beat);
            let mut items = self.items(authored, bounds);
            let context = self.command_context(response, address, &items);
            let chosen = queued
                .map(|(_, command)| command)
                .filter(|&command| context.can(command))
                .or_else(|| {
                    (response.enabled()
                        && response.has_focus()
                        && !egui::Popup::is_any_open(&response.ctx))
                    .then(|| {
                        response.ctx.input_mut(|input| {
                            self.bindings.iter().find_map(|&(command, binding)| {
                                (context.can(command)
                                    && take_key_input(
                                        input,
                                        binding.modifiers,
                                        binding.logical_key,
                                        false,
                                    ))
                                .then_some(command)
                            })
                        })
                    })
                    .flatten()
                });
            if let Some(command) = chosen {
                let mut commands = self.activate_command(command, &context, response, target);
                if !commands.is_empty() {
                    out.append(&mut commands);
                    return None;
                }
            } else if response.has_focus() {
                self.controls.keyboard(response);
            }
            if let Some(action) = self.controls.pending.take() {
                items = self.controls.apply(action, &items, frame, bounds, playhead);
                response.request_focus();
                visual = Some(self.write_items(target.id, lane, authored, &items, out));
            } else if response.has_focus()
                && response.enabled()
                && !egui::Popup::is_any_open(&response.ctx)
                && (items.iter().any(|item| item.selected) || self.controls.range.is_some())
            {
                let direction = [
                    (Key::ArrowLeft, -1.0, 0.0),
                    (Key::ArrowRight, 1.0, 0.0),
                    (Key::ArrowUp, 0.0, 1.0),
                    (Key::ArrowDown, 0.0, -1.0),
                ]
                .into_iter()
                .find_map(|(key, time, level)| {
                    let fine = take_editor_key(
                        &response.ctx,
                        Scope::Envelope,
                        Modifiers::SHIFT,
                        key,
                        true,
                    );
                    let scale = if fine { 0.25 } else { 1.0 };
                    (fine
                        || take_editor_key(
                            &response.ctx,
                            Scope::Envelope,
                            Modifiers::NONE,
                            key,
                            true,
                        ))
                    .then_some((time * scale, level * scale))
                });
                if let Some((time, level)) = direction {
                    response
                        .ctx
                        .memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    let cut = self
                        .controls
                        .range
                        .map(|range| edits::cut(&items, range, bounds));
                    let base = cut.as_deref().unwrap_or(&items);
                    let before = controls::points(base);
                    let picked = base
                        .iter()
                        .enumerate()
                        .filter_map(|(i, item)| item.selected.then_some(i))
                        .collect();
                    let mut points = before.clone();
                    let step = frame.grid.step();
                    move_points(
                        &mut points,
                        &before,
                        &picked,
                        frame,
                        lane,
                        if cut.is_some() { 0.0 } else { time * step },
                        level * 0.02 * (1.0 - minimum(lane)),
                    );
                    if points != before {
                        items = base
                            .iter()
                            .zip(points)
                            .map(|(item, point)| Item { point, ..*item })
                            .collect();
                        edits::sort(&mut items);
                        visual = Some(self.write_items(target.id, lane, authored, &items, out));
                    }
                }
            }
            if visual.is_none()
                && let Some((draft, live)) = self.controls.preview(&items, bounds, frame)
            {
                let points = controls::points(&draft);
                if points != *authored {
                    if live {
                        self.set_preview(owner, Some(command(target.id, lane, points.clone())));
                    }
                    visual = Some(points);
                }
                if !live || visual.is_none() {
                    self.preview = None;
                }
            } else {
                self.preview = None;
            }
        }
        let resulting = visual
            .as_deref()
            .filter(|_| out.len() > previous_commands)
            .unwrap_or(authored);
        self.context =
            (response.enabled() && self.held.is_none() && !self.controls.holding_amount(owner))
                .then(|| self.command_context(response, address, &self.items(resulting, bounds)));
        visual.filter(|_| out.len() == previous_commands && self.preview.is_none())
    }

    fn command_context(
        &self,
        response: &Response,
        target: EnvelopeTarget,
        items: &[Item],
    ) -> EnvelopeContext {
        EnvelopeContext {
            target,
            widget: response.id,
            points: items.iter().filter(|item| item.point.beat >= 0.0).count(),
            selected: items.iter().filter(|item| item.selected).count(),
            range: self.controls.range.is_some(),
            clipboard: self.controls.has_copy(),
        }
    }

    fn activate_command(
        &mut self,
        action: EnvelopeCommand,
        context: &EnvelopeContext,
        response: &Response,
        target: SelectedClip<'_>,
    ) -> Vec<Command> {
        use EnvelopeCommand::*;
        self.preview = None;
        response.request_focus();
        self.controls.pending = match action {
            SelectAll => Some(Action::All),
            InvertSelection => Some(Action::Invert),
            ClearSelection => Some(Action::Clear),
            PasteBetween => Some(Action::Paste {
                between: true,
                at: None,
            }),
            Cut => Some(Action::Cut),
            Copy => Some(Action::Copy),
            Paste => Some(Action::Paste {
                between: false,
                at: None,
            }),
            Duplicate => Some(Action::Duplicate),
            Delete => Some(Action::Delete),
            ReverseTime => Some(Action::Transform(Transform::Reverse)),
            FlipValues => Some(Action::Transform(Transform::Flip)),
            ResetRange => Some(Action::ResetRange),
            InsertShape | CleanUp => {
                let section = if action == InsertShape {
                    side_panel::Section::EnvelopeShapes
                } else {
                    side_panel::Section::EnvelopeCleanUp
                };
                self.panel_request = Some((context.target, section));
                response.ctx.request_repaint();
                None
            }
            Reset | ResetAll => {
                return self.reset(
                    target,
                    (action == Reset).then_some(Kind::Points(context.target.lane)),
                );
            }
        };
        Vec::new()
    }

    fn sync_selection(&mut self, authored: &[Point], bounds: Bounds) {
        if self.held.is_some() {
            return;
        }
        if self.selection_points != authored {
            self.selected = carry_selection(&self.selection_points, &self.selected, authored);
            self.selection_points = authored.to_vec();
        }
        self.selected.retain(|&i| {
            authored
                .get(i)
                .is_some_and(|point| bounds.shows(point.beat))
        });
    }

    fn items(&self, points: &[Point], bounds: Bounds) -> Vec<Item> {
        points
            .iter()
            .copied()
            .enumerate()
            .map(|(i, point)| Item {
                selected: bounds.shows(point.beat)
                    && self.controls.range.map_or_else(
                        || self.selected.contains(&i),
                        |range| range.holds(point.beat),
                    ),
                point,
            })
            .collect()
    }

    fn set_preview(&mut self, owner: (ClipId, Stamp), draft: Option<Command>) {
        if self.preview.as_ref().map(|(_, old)| old) != draft.as_ref() {
            self.revision = self.revision.wrapping_add(1);
            self.preview = draft.map(|command| (owner, command));
        }
    }

    fn write_items(
        &mut self,
        clip: ClipId,
        lane: Lane,
        authored: &[Point],
        items: &[Item],
        out: &mut Vec<Command>,
    ) -> Vec<Point> {
        let points = controls::points(items);
        self.selected = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.selected.then_some(i))
            .collect();
        self.selection_points.clone_from(&points);
        if points != authored {
            out.push(command(clip, lane, points.clone()));
        }
        points
    }

    pub(super) fn paint(&self, response: &Response, frame: Frame<'_>, shown: &Envelopes) {
        let Some(lane) = self.lane() else { return };
        let points = self
            .held
            .as_ref()
            .map_or(shown.points(lane), |held| &held.draft);
        let guide = shown.guide.as_deref();
        let painter = response
            .ctx
            .layer_painter(response.layer_id)
            .with_clip_rect(frame.visible.intersect(response.interact_rect));
        let stroke = Stroke::new(1.5, themed(AMBER));
        if let Some(range) = self.controls.range {
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(frame.x(range.start), frame.rect.top()),
                    pos2(frame.x(range.end), frame.rect.bottom()),
                ),
                0.0,
                themed(AMBER).gamma_multiply(0.17),
            );
        }
        paint_curve(&painter, frame, lane, points, stroke);
        if let Some(guide) = guide.filter(|guide| *guide != points) {
            paint_curve(
                &painter,
                frame,
                lane,
                guide,
                Stroke::new(2.0, themed(SUBTLE)),
            );
        }
        if self.controls.range.is_none()
            && self.active_tool() == Tool::Select
            && let Some(rect) = controls::selection_frame(
                frame,
                lane,
                &self.items(
                    points,
                    Bounds {
                        lane,
                        length: frame.material.length,
                    },
                ),
            )
        {
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, themed(SUBTLE)),
                StrokeKind::Inside,
            );
            for (_, center) in Handle::positions(rect) {
                painter.rect_filled(
                    Rect::from_center_size(center, vec2(6.0, 6.0)),
                    1.0,
                    themed(SUBTLE),
                );
            }
        }
        let bounds = Bounds {
            lane,
            length: frame.material.length,
        };
        for (i, &point) in points.iter().enumerate() {
            if !bounds.shows(point.beat) {
                continue;
            }
            painter.circle_filled(
                frame.position(lane, point),
                if self.controls.range.map_or_else(
                    || self.selected.contains(&i),
                    |range| range.holds(point.beat),
                ) {
                    5.0
                } else {
                    3.5
                },
                themed(AMBER),
            );
        }
        if let Some(held) = &self.held {
            if let Grab::Frame(..) = held.kind {
                painter.rect_stroke(
                    Rect::from_two_pos(held.from, held.last),
                    0.0,
                    stroke,
                    StrokeKind::Inside,
                );
            }
            if let Grab::Point(i, _) = held.kind
                && let Some(point) = held.draft.get(i)
            {
                paint_value(&painter, frame, lane, *point);
            }
            if let Grab::Move(i, _, _) = held.kind
                && let Some(point) = held.draft.get(i)
            {
                paint_value(&painter, frame, lane, *point);
            }
        }
    }
}

// Nota EnvelopeSelection.Carry consumes the selected instances in time order.
fn carry_selection(
    before: &[Point],
    selected: &BTreeSet<usize>,
    after: &[Point],
) -> BTreeSet<usize> {
    if selected.is_empty() {
        return BTreeSet::new();
    }
    let previous = selected.iter().filter_map(|&i| Some((*before.get(i)?, ())));
    Point::match_occurrences(after, previous)
        .enumerate()
        .filter_map(|(i, found)| found.map(|()| i))
        .collect()
}

fn paint_curve(
    painter: &egui::Painter,
    frame: Frame<'_>,
    lane: Lane,
    points: &[Point],
    stroke: Stroke,
) {
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    let mut line = vec![pos2(
        frame.x(0.0),
        frame.y(lane, value_at(&sorted, lane, 0.0)),
    )];
    for pair in sorted.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let begin = a.beat.max(0.0);
        let end = b.beat.min(frame.material.length);
        if end < begin {
            continue;
        }
        for i in 0..=12 {
            let beat = egui::lerp(begin..=end, f64::from(i) / 12.0);
            line.push(pos2(
                frame.x(beat),
                frame.y(lane, segment_value(a, b, beat)),
            ));
        }
    }
    if let Some(point) = sorted.first().filter(|_| sorted.len() == 1) {
        line.push(frame.position(lane, *point));
    }
    line.push(pos2(
        frame.x(frame.material.length),
        frame.y(lane, value_at(&sorted, lane, frame.material.length)),
    ));
    painter.add(egui::Shape::line(line, stroke));
}

fn paint_value(painter: &egui::Painter, frame: Frame<'_>, lane: Lane, point: Point) {
    let pin = frame.position(lane, point);
    let font = numeric(11.0);
    let value = match lane {
        Lane::Volume if point.value > 0.0 => {
            format!("{:.1} dB", 20.0 * point.value.log10()).replace('-', "−")
        }
        Lane::Volume => "−∞ dB".into(),
        Lane::Pan => format!("{:+.0}%", 100.0 * point.value),
        Lane::Velocity => format!("{:.0}%", 100.0 * point.value),
    };
    let label = painter.layout_no_wrap(value, font, themed(AMBER));
    let x = (pin.x + 7.0)
        .min(frame.visible.right() - label.size().x)
        .max(frame.visible.left());
    let y = (pin.y - 15.0).max(frame.rect.top());
    painter.galley(pos2(x, y), label, themed(AMBER));
}

impl Frame<'_> {
    fn fade_edge(self, x: f32) -> Option<f64> {
        [0.0, self.material.length]
            .into_iter()
            .find(|&beat| (x - self.x(beat)).abs() <= 2.0 * GRAB)
    }

    fn hits(
        self,
        authored: &[Point],
        bounds: Bounds,
        pointer: Pos2,
    ) -> (Option<usize>, Option<usize>) {
        let lane = bounds.lane;
        let nearest = authored
            .iter()
            .enumerate()
            .filter(|(_, point)| bounds.shows(point.beat))
            .map(|(i, point)| (i, self.position(lane, *point).distance(pointer)))
            .filter(|(_, distance)| *distance <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        let curve = segment(authored, self.raw_beat(pointer.x)).filter(|&i| {
            let value = segment_value(authored[i], authored[i + 1], self.raw_beat(pointer.x));
            (self.y(lane, value) - pointer.y).abs() <= GRAB
        });
        (nearest, curve)
    }

    pub(super) fn paint_grid(self, painter: &egui::Painter) {
        let rect = self.rect.intersect(painter.clip_rect());
        if !rect.is_positive() {
            return;
        }
        let lines = self.grid.lines(
            self.raw_beat(rect.left()),
            self.raw_beat(rect.right()),
            PhraseBars::Off,
        );
        // AudioClipEditorView.cs:793-794.
        let steps = lines
            .subdivisions
            .into_iter()
            .map(|beat| (beat, "GridSubBeat"));
        let bars = lines
            .bars
            .into_iter()
            .map(|(_, beat)| (beat, "BorderDefault"));
        for (beat, ink) in steps.chain(bars) {
            if beat > 0. && beat < self.material.length {
                painter.vline(self.x(beat), rect.y_range(), Stroke::new(1., role(ink)));
            }
        }
    }

    pub(super) fn x(self, beat: f64) -> f32 {
        let ratio = self
            .clock
            .map_or(beat / self.material.length, |(clock, anchor)| {
                let start = clock.seconds_at(anchor);
                (clock.seconds_at(anchor + beat) - start)
                    / (clock.seconds_at(anchor + self.material.length) - start)
            });
        self.rect.left() + self.rect.width() * ratio as f32
    }

    pub(super) fn raw_beat(self, x: f32) -> f64 {
        let ratio = f64::from((x - self.rect.left()) / self.rect.width()).clamp(0.0, 1.0);
        self.clock
            .map_or(ratio * self.material.length, |(clock, anchor)| {
                let seconds = egui::lerp(
                    clock.seconds_at(anchor)..=clock.seconds_at(anchor + self.material.length),
                    ratio,
                );
                clock.beat_at_seconds(seconds) - anchor
            })
    }

    pub(super) fn beat(self, x: f32, free: bool) -> f64 {
        let beat = self.raw_beat(x);
        if free {
            beat
        } else {
            self.snap(beat).clamp(0.0, self.material.length)
        }
    }

    pub(super) fn snap(self, beat: f64) -> f64 {
        self.grid.snap(self.grid_start + beat) - self.grid_start
    }

    fn y(self, lane: Lane, value: f64) -> f32 {
        self.rect.bottom()
            - self.rect.height() * ((value - minimum(lane)) / (1.0 - minimum(lane))) as f32
    }

    fn point(self, lane: Lane, pos: Pos2, free: bool) -> Point {
        let value = egui::lerp(
            minimum(lane)..=1.0,
            f64::from((self.rect.bottom() - pos.y) / self.rect.height()).clamp(0.0, 1.0),
        );
        Point {
            beat: self.beat(pos.x, free),
            value,
            curve: 0.0,
        }
    }

    fn position(self, lane: Lane, point: Point) -> Pos2 {
        pos2(self.x(point.beat), self.y(lane, point.value))
    }
}

// Nota's grid starts at the first warp or envelope beat, regardless of
// where the clip was placed. Ruler text still uses the song position.
pub(super) fn local_meter(target: SelectedClip<'_>) -> ndms_transport::MeterMap {
    let beats = project_bar(target.session);
    ndms_transport::MeterMap::new(&[ndms_transport::MeterMarker::new(0, beats, 4)])
        .expect("project numerator is in 1..=32")
}

pub(super) fn split(target: SelectedClip<'_>, beat: f64, out: &mut Vec<Command>) {
    if target.session_slot.is_some() {
        return;
    }
    if beat > target.clip.start + 1e-6 && beat < target.clip.end - 1e-6 {
        out.push(Command::SplitAudioClipAtBeat {
            clip: target.id,
            beat,
            fade_at_cut: false,
        });
    }
}

fn lane_label(lane: Lane) -> &'static str {
    match lane {
        Lane::Volume => "Volume",
        Lane::Pan => "Pan",
        Lane::Velocity => "Velocity",
    }
}

fn minimum(lane: Lane) -> f64 {
    match lane {
        Lane::Volume | Lane::Velocity => 0.0,
        Lane::Pan => -1.0,
    }
}

fn command(clip: ClipId, lane: Lane, points: Vec<Point>) -> Command {
    Command::SetClipEnvelope { clip, lane, points }
}

pub(crate) fn read_points(data: &Value, lane: Lane) -> Vec<Point> {
    let mut points: Vec<_> = array(&data[lane.field()])
        .iter()
        .filter_map(|row| {
            Some(Point {
                beat: number(&row["beat"], 0.0),
                value: row["value"].as_f64()?,
                curve: number(&row["curve"], 0.0),
            })
        })
        .collect();
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    points
}

pub(crate) fn volume_at(points: &[Point], beat: f64) -> f32 {
    value_at(points, Lane::Volume, beat).clamp(0.0, 1.0) as f32
}

fn value_at(points: &[Point], lane: Lane, beat: f64) -> f64 {
    let index = points.partition_point(|point| point.beat < beat);
    match (
        index.checked_sub(1).and_then(|i| points.get(i)),
        points.get(index),
    ) {
        (Some(&a), Some(&b)) => segment_value(a, b, beat),
        (Some(p), None) | (None, Some(p)) => p.value,
        (None, None) => {
            if lane == Lane::Pan {
                0.0
            } else {
                1.0
            }
        }
    }
}

fn segment(points: &[Point], beat: f64) -> Option<usize> {
    let index = points.partition_point(|point| point.beat < beat);
    (index < points.len()).then_some(())?;
    index.checked_sub(1)
}

fn segment_value(a: Point, b: Point, beat: f64) -> f64 {
    if b.beat <= a.beat {
        return b.value;
    }
    egui::lerp(
        a.value..=b.value,
        fraction((beat - a.beat) / (b.beat - a.beat), a.curve),
    )
}

fn curve_for_midpoint(left: f64, right: f64, value: f64) -> f64 {
    if (right - left).abs() < 1e-4 {
        return 0.0;
    }
    let share = ((value - left) / (right - left)).clamp(0.01, 0.99);
    (-0.25 * (share.recip() - 1.0).ln()).clamp(-1.0, 1.0)
}

fn fraction(t: f64, curve: f64) -> f64 {
    let k = -8.0 * curve;
    if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    }
}

fn move_points(
    points: &mut [Point],
    before: &[Point],
    selected: &BTreeSet<usize>,
    frame: Frame<'_>,
    lane: Lane,
    time: f64,
    level: f64,
) {
    let bounds = selected
        .iter()
        .filter_map(|&i| before.get(i))
        .fold(None, |span, p| {
            Some(span.map_or(
                (p.beat, p.beat, p.value, p.value),
                |(a, b, low, high): (f64, f64, f64, f64)| {
                    (
                        a.min(p.beat),
                        b.max(p.beat),
                        low.min(p.value),
                        high.max(p.value),
                    )
                },
            ))
        });
    let Some((first, last, low, high)) = bounds else {
        return;
    };
    let time = time.clamp((-first).min(0.0), (frame.material.length - last).max(0.0));
    let level = level.clamp((minimum(lane) - low).min(0.0), (1.0 - high).max(0.0));
    points.copy_from_slice(before);
    for &i in selected {
        if let Some(point) = points.get_mut(i) {
            point.beat += time;
            point.value += level;
        }
    }
}

fn ramp(mut start: Point, mut end: Point, line: LineShape, step: f64) -> Vec<Point> {
    if start.beat > end.beat {
        std::mem::swap(&mut start, &mut end);
    }
    let mut result = Vec::new();
    let span = end.beat - start.beat;
    if span > 1e-9 {
        if line == LineShape::Steps {
            let step = step.max(span / 4096.0);
            let count = (span / step - 1e-9).ceil().max(1.0) as usize;
            for i in 0..count {
                let left = start.beat + i as f64 * step;
                let right = (left + step).min(end.beat);
                let value = egui::lerp(start.value..=end.value, (left - start.beat) / span);
                result.push(Point {
                    beat: left,
                    value,
                    curve: 0.0,
                });
                let held = (right - 0.001f64.min(step / 8.0)).max(left);
                if held > left {
                    result.push(Point {
                        beat: held,
                        value,
                        curve: 0.0,
                    });
                }
            }
        } else {
            if line == LineShape::Curve {
                start.curve = 0.6;
            }
            result.push(start);
        }
    }
    result.push(end);
    result
}

pub(super) fn distance_from_stroke(point: Pos2, start: Pos2, end: Pos2) -> f32 {
    let delta = end - start;
    let length = delta.length_sq();
    if length == 0.0 {
        return point.distance(start);
    }
    point.distance(start + delta * ((point - start).dot(delta) / length).clamp(0.0, 1.0))
}
