// SPDX-License-Identifier: AGPL-3.0-only
// Clip-tool workflow adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

mod catalog;
mod generators;
mod random;
mod transforms;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};

use ndms_session::SessionNote;

use super::*;

const TOOL_MIN_LENGTH: f64 = 1.0 / 64.0;
const MAX_OUTPUT: usize = 16_384;
const CHROMATIC: &[i32] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const MAJOR: &[i32] = &[0, 2, 4, 5, 7, 9, 11];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Note {
    source: Option<NoteId>,
    values: SessionNote,
}

impl Note {
    fn fresh(pitch: i32, start: f64, length: f64, velocity: f64, articulation: u32) -> Self {
        Self {
            source: None,
            values: SessionNote {
                pitch: pitch.clamp(0, 127) as u8,
                start,
                length: length.max(TOOL_MIN_LENGTH),
                velocity: velocity.clamp(0.01, 1.0),
                articulation,
            },
        }
    }

    fn end(self) -> f64 {
        self.start + self.length
    }
}

impl Deref for Note {
    type Target = SessionNote;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl DerefMut for Note {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.values
    }
}

#[derive(Clone, Copy)]
struct Settings<'a> {
    parameters: &'static [catalog::Parameter],
    values: &'a [f64],
}

impl Settings<'_> {
    fn value(self, key: &str) -> f64 {
        let index = self
            .parameters
            .iter()
            .position(|parameter| parameter.key == key);
        self.values[index.expect("declared clip-tool setting")]
    }

    fn int(self, key: &str) -> i32 {
        self.value(key).round_ties_even() as i32
    }

    fn flag(self, key: &str) -> bool {
        self.value(key) >= 0.5
    }

    fn rate(self, key: &str) -> f64 {
        catalog::RATES[self.int(key) as usize]
    }
}

#[derive(Clone, Copy, PartialEq)]
struct ToolContext {
    len: f64,
    grid: f64,
    scale: bool,
    bpm: f64,
    seed: i32,
}

impl ToolContext {
    fn degrees(self) -> &'static [i32] {
        if self.scale { MAJOR } else { CHROMATIC }
    }

    fn degree(self, pitch: u8) -> i32 {
        let degrees = self.degrees();
        let pitch = i32::from(pitch);
        let pc = pitch % 12;
        (pitch / 12) * degrees.len() as i32 + degrees.partition_point(|&d| d <= pc) as i32 - 1
    }

    fn pitch(self, degree: i32) -> i32 {
        let degrees = self.degrees();
        let count = degrees.len() as i32;
        12 * degree.div_euclid(count) + degrees[degree.rem_euclid(count) as usize]
    }

    fn snap(self, pitch: i32, prefer_up: bool) -> i32 {
        if !self.scale || MAJOR.contains(&pitch.rem_euclid(12)) {
            return pitch;
        }
        let pitch = pitch.clamp(0, 127);
        (0..=127)
            .filter(|p| MAJOR.contains(&(p % 12)))
            .min_by_key(|&p| ((p - pitch).abs(), if prefer_up { -p } else { p }))
            .expect("C major contains MIDI pitches")
    }

    fn steps(self, rate: f64) -> usize {
        ((self.len / rate).ceil() as usize).min(MAX_OUTPUT + 1)
    }
}

pub(in crate::editor) struct Generate {
    open: bool,
    generator: bool,
    tool: Option<usize>,
    values: BTreeMap<usize, Vec<f64>>,
    add: bool,
    seed: i32,
    stamp: Option<Stamp>,
    context: Option<ToolContext>,
    preview: Option<Result<Preview, &'static str>>,
    preview_edit: u64,
}

struct Preview {
    hide: BTreeSet<NoteId>,
    visible: Vec<Note>,
    command: Option<Command>,
    before: usize,
    after: usize,
}

impl Default for Generate {
    fn default() -> Self {
        Self {
            open: false,
            generator: true,
            tool: None,
            values: BTreeMap::new(),
            add: false,
            seed: 1,
            stamp: None,
            context: None,
            preview: None,
            preview_edit: 0,
        }
    }
}

impl Generate {
    fn cancel(&mut self) {
        self.preview = None;
    }

    pub(in crate::editor) fn close(&mut self) {
        self.open = false;
        self.tool = None;
        self.cancel();
    }

    pub(in crate::editor) fn open(&mut self) {
        self.open = true;
    }

    pub(in crate::editor) fn is_open(&self) -> bool {
        self.open
    }

    pub(in crate::editor) fn active(&self) -> bool {
        matches!(self.preview, Some(Ok(_)))
    }

    pub(in crate::editor) fn audition(&self) -> Option<(u64, &Command)> {
        let preview = self.preview.as_ref()?.as_ref().ok()?;
        Some((self.preview_edit, preview.command.as_ref()?))
    }

    pub(in crate::editor) fn hides(&self, id: NoteId) -> bool {
        matches!(&self.preview, Some(Ok(preview)) if preview.hide.contains(&id))
    }

    pub(in crate::editor) fn preview_notes(&self) -> impl Iterator<Item = crate::song::Note> + '_ {
        self.preview
            .as_ref()
            .and_then(|preview| preview.as_ref().ok())
            .into_iter()
            .flat_map(|preview| &preview.visible)
            .map(|note| crate::song::Note {
                pitch: f32::from(note.pitch),
                start: note.start,
                end: note.end(),
            })
    }

    pub(in crate::editor) fn paint(&self, painter: &egui::Painter, grid: RollGeometry<'_>) {
        if let Some(Ok(preview)) = &self.preview {
            for note in &preview.visible {
                if grid.visible_pitch(note.pitch)
                    && note.end() >= grid.beat(grid.canvas.left())
                    && note.start <= grid.beat(grid.canvas.right())
                {
                    let rect = grid.note_rect(note.start, note.end(), note.pitch);
                    paint_note_preview(painter, rect);
                    let velocity = (rect.width() * note.velocity as f32).max(1.0);
                    let start = rect.left_bottom() + vec2(1.0, -2.0);
                    painter.line_segment(
                        [start, pos2((start.x + velocity).min(rect.right()), start.y)],
                        Stroke::new(1.0, INK),
                    );
                }
            }
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        selected: &BTreeSet<NoteId>,
        context: ToolContext,
        out: &mut Vec<Command>,
    ) -> bool {
        if !self.open {
            return false;
        }
        if !ui.input(|input| input.focused) {
            self.cancel();
            return false;
        }
        if self.stamp != Some(target.session.stamp()) {
            self.cancel();
            self.stamp = Some(target.session.stamp());
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::Escape) {
            self.close();
            return false;
        }
        let mut changed = self.tool.is_some()
            && (self.context.is_none() || self.active() && self.context != Some(context));
        self.context = Some(context);
        ui.horizontal_wrapped(|ui| {
            let kind = self.generator;
            ui.selectable_value(&mut self.generator, true, "Generators");
            ui.selectable_value(&mut self.generator, false, "Transforms");
            if kind != self.generator {
                self.tool = None;
                self.cancel();
            }
        });
        egui::ComboBox::from_id_salt("generate-tool")
            .selected_text(
                self.tool
                    .map_or("Choose tool", |index| catalog::TOOLS[index].name),
            )
            .show_ui(ui, |ui| {
                for (index, tool) in catalog::TOOLS.iter().enumerate() {
                    if tool.generator == self.generator
                        && ui
                            .selectable_value(&mut self.tool, Some(index), tool.name)
                            .on_hover_text(tool.tooltip)
                            .clicked()
                    {
                        changed = true;
                        ui.close();
                    }
                }
            });

        let rows = self.tool.map_or(4.0, |index| {
            4.0 + catalog::TOOLS[index].parameters.len() as f32
        });
        super::super::side_panel::more(ui, rows + 3.0, |ui| {
            ui.horizontal_wrapped(|ui| {
                let max_seed = if self
                    .tool
                    .is_some_and(|index| catalog::TOOLS[index].name == "Randomize")
                {
                    999
                } else {
                    9998
                };
                if self.seed > max_seed {
                    self.seed = 1;
                }
                let response = ui.add(
                    DragValue::new(&mut self.seed)
                        .range(0..=max_seed)
                        .prefix("Seed "),
                );
                changed |= response
                    .on_hover_text("Repeat a tool result with the same seed")
                    .changed();
                if ui.button("New seed").clicked() {
                    self.seed = self.seed % max_seed + 1;
                    changed = true;
                }
                if ui.button("Reset").clicked()
                    && let Some(tool) = self.tool
                {
                    self.values.remove(&tool);
                    self.seed = 1;
                    changed = true;
                }
                changed |= ui
                    .selectable_value(&mut self.add, false, "Replace")
                    .changed();
                changed |= ui.selectable_value(&mut self.add, true, "Add").changed();
            });
            if let Some(index) = self.tool {
                let tool = &catalog::TOOLS[index];
                let values = self.values.entry(index).or_insert_with(|| {
                    tool.parameters
                        .iter()
                        .map(|parameter| parameter.initial)
                        .collect()
                });
                ui.horizontal_wrapped(|ui| {
                    for (parameter, value) in tool.parameters.iter().zip(values.iter_mut()) {
                        ui.horizontal(|ui| {
                            changed |= parameter.show(ui, value);
                        });
                    }
                });
            }
        });

        if let Some(index) = self.tool {
            let tool = &catalog::TOOLS[index];
            let values = self.values.entry(index).or_insert_with(|| {
                tool.parameters
                    .iter()
                    .map(|parameter| parameter.initial)
                    .collect()
            });
            if changed {
                self.preview_edit = self.preview_edit.wrapping_add(1);
                self.preview = Some(build_preview(
                    target,
                    selected,
                    self.add,
                    tool,
                    Settings {
                        parameters: tool.parameters,
                        values,
                    },
                    ToolContext {
                        seed: self.seed,
                        ..context
                    },
                ));
            }
        }

        let mut apply = false;
        ui.horizontal_wrapped(|ui| {
            let command = matches!(&self.preview, Some(Ok(preview)) if preview.command.is_some());
            apply = ui
                .add_enabled(command, egui::Button::new("Apply"))
                .clicked();
            if ui.button("Cancel").clicked() {
                self.close();
            }
            match &self.preview {
                Some(Ok(preview)) => {
                    ui.label(secondary(format!(
                        "{} notes (was {})",
                        preview.after, preview.before
                    )));
                }
                Some(Err(message)) => {
                    ui.label(secondary(*message));
                }
                None => {
                    ui.label(secondary(if selected.is_empty() {
                        "Whole clip"
                    } else {
                        "Selected notes"
                    }));
                }
            }
        });
        if apply
            && let Some(Ok(preview)) = self.preview.take()
            && let Some(command) = preview.command
        {
            out.push(command);
        }
        changed && self.active()
    }
}

fn build_preview(
    target: SelectedClip<'_>,
    selected: &BTreeSet<NoteId>,
    add: bool,
    tool: &catalog::Tool,
    settings: Settings<'_>,
    context: ToolContext,
) -> Result<Preview, &'static str> {
    let ClipContent::Midi(roll) = &target.clip.content else {
        return Err("Tools require a MIDI clip.");
    };
    let ids = target.session.note_ids(target.id).unwrap_or_default();
    let data = array(&target.data["notes"]);
    if roll.len() != ids.len() || roll.len() != data.len() {
        return Err("The clip notes could not be read.");
    }
    let notes = roll
        .iter()
        .zip(ids)
        .zip(data)
        .map(|((note, &id), data)| Note {
            source: Some(id),
            values: SessionNote {
                pitch: note.pitch as u8,
                start: note.start,
                length: data["length"].as_f64().unwrap_or(note.end - note.start),
                velocity: number(&data["velocity"], 1.0),
                articulation: data["articulation"].as_u64().unwrap_or(0) as u32,
            },
        });
    let (input, keep): (Vec<_>, Vec<_>) =
        notes.partition(|note| selected.is_empty() || selected.contains(&note.source.unwrap()));
    if input.len() > MAX_OUTPUT {
        return Err("Too many notes in the tool scope. Select a smaller passage.");
    }
    if tool.generator
        && tool
            .parameters
            .iter()
            .any(|parameter| parameter.key == "rate")
        && context.steps(settings.rate("rate")) > MAX_OUTPUT
    {
        return Err("Too many steps in the preview. Increase the step length or shorten the clip.");
    }
    let mut produced = (tool.run)(input.clone(), settings, context);
    if produced.len() > MAX_OUTPUT {
        return Err("Too many notes in the preview. Select fewer notes or shorten the clip.");
    }

    tidy(&mut produced, context.len);
    let obstacles = keep.iter().chain(input.iter().filter(|_| add));
    let produced = settle(produced, obstacles);
    let mut result = Preview {
        hide: BTreeSet::new(),
        visible: Vec::new(),
        command: None,
        before: roll.len(),
        after: roll.len() - if add { 0 } else { input.len() } + produced.len(),
    };
    let mut replacements: BTreeMap<_, _> = if add {
        BTreeMap::new()
    } else {
        input
            .iter()
            .map(|note| (note.source.unwrap(), (*note, None)))
            .collect()
    };
    let mut additions = Vec::new();
    for note in produced {
        if let Some(id) = note.source
            && let Some((old, slot)) = replacements.get_mut(&id)
            && slot.is_none()
        {
            *slot = Some(note.values);
            if *old != note {
                result.hide.insert(id);
                result.visible.push(note);
            }
        } else {
            additions.push((note.source, note.values));
            result.visible.push(note);
        }
    }
    let changes: Vec<_> = replacements
        .into_iter()
        .filter_map(|(id, (old, value))| {
            if value.is_none() {
                result.hide.insert(id);
            }
            (Some(old.values) != value).then_some((id, value))
        })
        .collect();
    if !changes.is_empty() || !additions.is_empty() {
        result.command = Some(Command::TransformMidiNotes {
            clip: target.id,
            changes,
            additions,
        });
    }
    Ok(result)
}

fn sort(notes: &mut [Note]) {
    notes.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.pitch.cmp(&b.pitch))
    });
}

fn chords(mut input: Vec<Note>) -> Vec<Vec<Note>> {
    sort(&mut input);
    let mut groups: Vec<Vec<Note>> = Vec::new();
    for note in input {
        if let Some(group) = groups.last_mut()
            && note.start - group[0].start <= TOOL_MIN_LENGTH
        {
            group.push(note);
        } else {
            groups.push(vec![note]);
        }
    }
    for group in &mut groups {
        group.sort_by_key(|note| note.pitch);
    }
    groups
}

fn tidy(notes: &mut Vec<Note>, clip_len: f64) {
    notes.retain_mut(|note| {
        note.start = note.start.max(0.0);
        if note.start >= clip_len - 1e-9 {
            return false;
        }
        note.length = note.length.max(TOOL_MIN_LENGTH).min(clip_len - note.start);
        note.velocity = note.velocity.clamp(0.01, 1.0);
        true
    });
    sort(notes);
}

fn settle<'a>(notes: Vec<Note>, obstacles: impl Iterator<Item = &'a Note>) -> Vec<Note> {
    let mut spans: [Vec<(f64, f64)>; 128] = std::array::from_fn(|_| Vec::new());
    for note in obstacles {
        spans[note.pitch as usize].push((note.start, note.end()));
    }
    for lane in &mut spans {
        lane.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut end = f64::NEG_INFINITY;
        for (_, stop) in lane {
            end = end.max(*stop);
            *stop = end;
        }
    }

    let mut out: Vec<Note> = Vec::with_capacity(notes.len());
    let mut previous = [None; 128];
    for mut note in notes {
        let pitch = note.pitch as usize;
        let lane = &spans[pitch];
        let next = lane.partition_point(|&(start, _)| start <= note.start + 1e-6);
        if next > 0 && lane[next - 1].1 > note.start + 1e-6 {
            continue;
        }
        if let Some(&(start, _)) = lane.get(next) {
            note.length = note.length.min(start - note.start);
        }
        if let Some(index) = previous[pitch] {
            let prior: &mut Note = &mut out[index];
            let gap = note.start - prior.start;
            if gap < 1e-6 {
                continue;
            }
            prior.length = prior.length.min(gap);
        }
        previous[pitch] = Some(out.len());
        out.push(note);
    }
    out
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn bend(t: f64, tension: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let power = 1.0 + tension.abs() * 3.0;
    if tension >= 0.0 {
        t.powf(power)
    } else {
        1.0 - (1.0 - t).powf(power)
    }
}

fn s_curve(t: f64, amount: f64) -> f64 {
    lerp(t, t * t * (3.0 - 2.0 * t), amount)
}

fn euclid(steps: usize, pulses: usize, rotation: i32) -> Vec<bool> {
    (0..steps)
        .map(|slot| {
            (slot as i32 + rotation).rem_euclid(steps as i32) as usize * pulses % steps < pulses
        })
        .collect()
}

impl Editor {
    pub(crate) fn palette_transforms() -> impl Iterator<Item = (&'static str, &'static str)> {
        catalog::TOOLS
            .iter()
            .filter(|tool| !tool.generator)
            .map(|tool| (tool.name, tool.tooltip))
    }

    pub(in crate::editor) fn open_palette_transform(&mut self, name: &str) {
        if let Some(index) = catalog::TOOLS
            .iter()
            .position(|tool| !tool.generator && tool.name == name)
        {
            self.cancel_gestures();
            self.page = crate::editor::Page::Clip;
            self.clip_panel.midi.shown = true;
            self.clip_panel.midi.picked = crate::editor::side_panel::Section::Generate;
            let generate = &mut self.tools.generate;
            generate.open = true;
            generate.generator = false;
            generate.tool = Some(index);
            generate.context = None;
        }
    }

    pub(in crate::editor) fn show_generate(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        out: &mut Vec<Command>,
    ) -> bool {
        let context = ToolContext {
            len: source_length(target),
            grid: self.edit_grid(target).step(target.clip.start),
            scale: self.scale_highlight,
            bpm: target.song.tempo.bpm_at(target.clip.start),
            seed: 1,
        };
        self.tools
            .generate
            .show(ui, target, &self.selected_notes, context, out)
    }
}
