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
const SCOPE_CLIP_LIST_HEIGHT: f32 = 80.0;
const SCOPE_NOTE_LIST_HEIGHT: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Existing(NoteId),
    Added(Option<NoteId>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Note {
    source: Source,
    values: SessionNote,
}

impl Note {
    fn fresh(pitch: i32, start: f64, length: f64, velocity: f64, articulation: u32) -> Self {
        Self {
            source: Source::Added(None),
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
    scale: crate::editor::scale::Scale,
    bpm: f64,
    seed: i32,
}

impl ToolContext {
    fn degree_count(self) -> i32 {
        self.scale.mask().count_ones() as i32
    }

    fn degree(self, pitch: u8) -> i32 {
        let relative = i32::from(pitch) - self.scale.root as i32;
        let pc = relative.rem_euclid(12);
        let through_pitch = (1 << (pc + 1)) - 1;
        relative.div_euclid(12) * self.degree_count()
            + (self.scale.mask() & through_pitch).count_ones() as i32
            - 1
    }

    fn pitch(self, degree: i32) -> i32 {
        let count = self.degree_count();
        let offset = (0..12)
            .filter(|offset| self.scale.mask() & (1 << offset) != 0)
            .nth(degree.rem_euclid(count) as usize)
            .expect("valid scale degree");
        self.scale.root as i32 + 12 * degree.div_euclid(count) + offset
    }

    fn snap(self, pitch: i32, prefer_up: bool) -> i32 {
        if self.scale.contains(pitch) {
            return pitch;
        }
        // Shape and Mirror Pitch can leave the MIDI range before the final clamp.
        for distance in 1..=12 {
            let up = pitch + distance;
            let down = pitch - distance;
            let up_ok = up <= 127 && self.scale.contains(up);
            if prefer_up && up_ok {
                return up;
            }
            if down >= 0 && self.scale.contains(down) {
                return down;
            }
            if up_ok {
                return up;
            }
        }
        pitch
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
    scope: Option<BTreeMap<ClipId, Scope>>,
    note_scope_clip: Option<ClipId>,
    whole_selection: bool,
    preview: Option<Result<Preview, &'static str>>,
    preview_edit: u64,
}

#[derive(PartialEq)]
struct Scope {
    notes: BTreeSet<NoteId>,
    context: ToolContext,
}

#[derive(Clone, Copy)]
struct ToolTarget<'a> {
    clip: SelectedClip<'a>,
    context: ToolContext,
}

struct Preview {
    clips: BTreeMap<ClipId, ClipPreview>,
    edits: Vec<Command>,
    counts: Vec<(String, usize, usize)>,
}

struct ClipPreview {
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
            scope: None,
            note_scope_clip: None,
            whole_selection: false,
            preview: None,
            preview_edit: 0,
        }
    }
}

impl Generate {
    fn cancel(&mut self) {
        self.preview = None;
    }

    pub(in crate::editor) fn hide(&mut self) {
        self.open = false;
        self.scope = None;
        self.cancel();
    }

    pub(in crate::editor) fn close(&mut self) {
        self.hide();
        self.tool = None;
        self.note_scope_clip = None;
        self.whole_selection = false;
    }

    fn max_seed(&self) -> i32 {
        if self
            .tool
            .is_some_and(|i| catalog::TOOLS[i].name == "Randomize")
        {
            999
        } else {
            9998
        }
    }

    fn select_tool(&mut self, index: usize) {
        self.tool = Some(index);
        self.scope = None;
        if self.seed > self.max_seed() {
            self.seed = 1;
        }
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

    pub(in crate::editor) fn audition(&self, stamp: Stamp) -> Option<(u64, &[Command])> {
        if self.stamp != Some(stamp) {
            return None;
        }
        let preview = self.preview.as_ref()?.as_ref().ok()?;
        (!preview.edits.is_empty()).then_some((self.preview_edit, &preview.edits))
    }

    fn clip_preview(&self, clip: ClipId) -> Option<&ClipPreview> {
        self.preview.as_ref()?.as_ref().ok()?.clips.get(&clip)
    }

    pub(in crate::editor) fn hides(&self, clip: ClipId, id: NoteId) -> bool {
        self.clip_preview(clip)
            .is_some_and(|preview| preview.hide.contains(&id))
    }

    pub(in crate::editor) fn preview_notes(&self) -> impl Iterator<Item = crate::song::Note> + '_ {
        self.preview
            .as_ref()
            .and_then(|preview| preview.as_ref().ok())
            .into_iter()
            .flat_map(|preview| preview.clips.values())
            .flat_map(|preview| &preview.visible)
            .map(|note| crate::song::Note {
                pitch: f32::from(note.pitch),
                start: note.start,
                end: note.end(),
            })
    }

    pub(in crate::editor) fn paint_clip(
        &self,
        painter: &egui::Painter,
        grid: RollGeometry<'_>,
        clips: &crate::editor::ClipSet<'_>,
        clip: crate::editor::clip_set::OpenClip<'_>,
    ) {
        if let Some(preview) = self.clip_preview(clips.source_representative(clip).target.id) {
            for (offset, bounds) in clips.slices(clip, grid) {
                for note in &preview.visible {
                    if let Some(rect) = crate::editor::clip_set::note_rect(
                        grid,
                        note.start,
                        note.end(),
                        note.pitch,
                        offset,
                        &bounds,
                    ) {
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
    }

    pub(super) fn quantized_start(&self, beat: f64) -> f64 {
        let (index, tool) = catalog::TOOLS
            .iter()
            .enumerate()
            .find(|(_, tool)| tool.name == "Quantize")
            .expect("Quantize tool");
        let initial;
        let values = if let Some(values) = self.values.get(&index) {
            values
        } else {
            initial = tool
                .parameters
                .iter()
                .map(|parameter| parameter.initial)
                .collect::<Vec<_>>();
            &initial
        };
        let settings = Settings {
            parameters: tool.parameters,
            values,
        };
        let target =
            transforms::quantize_target(beat, settings.rate("rate"), settings.value("swing"));
        beat + (target - beat) * settings.value("amount")
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        targets: &[ToolTarget<'_>],
        selected: &mut BTreeSet<NoteId>,
        out: &mut Vec<Command>,
    ) -> bool {
        let target = targets[0].clip;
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
        let mut changed = self.tool.is_some() && self.scope.is_none();
        let show_scope = targets.len() > 1;
        if !show_scope {
            self.whole_selection = false;
        }
        ui.horizontal_wrapped(|ui| {
            let kind = self.generator;
            ui.selectable_value(&mut self.generator, true, "Generators");
            ui.selectable_value(&mut self.generator, false, "Transforms");
            if kind != self.generator {
                self.tool = None;
                self.cancel();
            }
        });
        let choose_tool = |ui: &mut Ui, this: &mut Self, compact: bool| {
            let name = this
                .tool
                .map_or("Choose tool", |index| catalog::TOOLS[index].name);
            let mut chooser = egui::ComboBox::from_id_salt("generate-tool").selected_text(name);
            if compact {
                chooser = chooser
                    .width((ui.available_width() - 65.0).max(44.0))
                    .truncate();
            }
            let mut changed = false;
            chooser
                .show_ui(ui, |ui| {
                    for (index, tool) in catalog::TOOLS.iter().enumerate() {
                        if tool.generator == this.generator
                            && ui
                                .selectable_label(this.tool == Some(index), tool.name)
                                .on_hover_text(tool.tooltip)
                                .clicked()
                        {
                            this.select_tool(index);
                            changed = true;
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(name);
            changed
        };

        let rows = self.tool.map_or(4.0, |index| {
            4.0 + catalog::TOOLS[index].parameters.len() as f32
        });
        let scope_rows = if show_scope {
            3.0 + (SCOPE_CLIP_LIST_HEIGHT + SCOPE_NOTE_LIST_HEIGHT)
                / (ui.spacing().interact_size.y + ui.spacing().item_spacing.y)
        } else {
            0.0
        };
        let mut options = |ui: &mut Ui, this: &mut Self| {
            let mut changed = false;
            if show_scope {
                changed |= this.scope_controls(ui, targets, selected);
            }
            ui.horizontal_wrapped(|ui| {
                let max_seed = this.max_seed();
                let response = ui.add(
                    DragValue::new(&mut this.seed)
                        .range(0..=max_seed)
                        .prefix("Seed "),
                );
                changed |= response
                    .on_hover_text("Repeat a tool result with the same seed")
                    .changed();
                if ui.button("New seed").clicked() {
                    this.seed = random::reroll_seed(this.seed, max_seed);
                    changed = true;
                }
                if ui.button("Reset").clicked()
                    && let Some(tool) = this.tool
                {
                    this.values.remove(&tool);
                    this.seed = 1;
                    changed = true;
                }
                changed |= ui
                    .selectable_value(&mut this.add, false, "Replace")
                    .changed();
                changed |= ui.selectable_value(&mut this.add, true, "Add").changed();
            });
            if let Some(index) = this.tool {
                let tool = &catalog::TOOLS[index];
                let values = this.values.entry(index).or_insert_with(|| {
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
            changed
        };
        use super::super::side_panel;
        let overflow = !side_panel::fits(ui, rows + 4.0 + scope_rows);
        if show_scope && overflow {
            ui.horizontal(|ui| {
                changed |= choose_tool(ui, self, true);
                side_panel::more_menu(ui, |ui| changed |= options(ui, self));
            });
        } else {
            changed |= choose_tool(ui, self, false);
            if overflow {
                side_panel::more_menu(ui, |ui| changed |= options(ui, self));
            } else {
                changed |= options(ui, self);
            }
        }

        let has_selection = !selected.is_empty();
        let scope: BTreeMap<_, _> = targets
            .iter()
            .filter_map(|target| {
                let clip = target.clip.id;
                let notes = if self.whole_selection || !has_selection && clip == targets[0].clip.id
                {
                    BTreeSet::new()
                } else {
                    let ids = target.clip.session.note_ids(clip).unwrap_or_default();
                    let notes: BTreeSet<_> = selected
                        .iter()
                        .copied()
                        .filter(|id| ids.binary_search(id).is_ok())
                        .collect();
                    if notes.is_empty() {
                        return None;
                    }
                    notes
                };
                Some((
                    clip,
                    Scope {
                        notes,
                        context: target.context,
                    },
                ))
            })
            .collect();
        changed |= self.preview.is_some() && self.scope.as_ref() != Some(&scope);

        if changed && let Some(index) = self.tool {
            let tool = &catalog::TOOLS[index];
            let values = self.values.entry(index).or_insert_with(|| {
                tool.parameters
                    .iter()
                    .map(|parameter| parameter.initial)
                    .collect()
            });
            self.preview_edit = self.preview_edit.wrapping_add(1);
            self.preview = Some(build_batch_preview(
                targets,
                &scope,
                self.add,
                tool,
                Settings {
                    parameters: tool.parameters,
                    values,
                },
                self.seed,
            ));
        }

        self.scope = Some(scope);
        let mut apply = false;
        ui.horizontal_wrapped(|ui| {
            let can_apply = matches!(&self.preview, Some(Ok(preview)) if !preview.edits.is_empty());
            apply = ui
                .add_enabled(can_apply, egui::Button::new("Apply"))
                .clicked();
            if ui.button("Cancel").clicked() {
                self.close();
            }
            match &self.preview {
                Some(Ok(preview)) => {
                    if let [(_, before, after)] = preview.counts.as_slice() {
                        ui.label(secondary(format!("{after} notes (was {before})")));
                    } else {
                        ui.collapsing(format!("Preview · {} clips", preview.counts.len()), |ui| {
                            for (clip, before, after) in &preview.counts {
                                ui.label(secondary(format!(
                                    "{clip} · {after} notes (was {before})"
                                )));
                            }
                        });
                    }
                }
                Some(Err(message)) => {
                    ui.label(secondary(*message));
                }
                None => {
                    ui.label(secondary(if self.whole_selection {
                        "Whole selected clips"
                    } else if has_selection {
                        "Selected notes"
                    } else {
                        "Whole clip"
                    }));
                }
            }
        });
        if apply && let Some(Ok(preview)) = self.preview.take() {
            selected.clear();
            out.extend(preview.edits);
        }
        changed && self.active()
    }

    fn scope_controls(
        &mut self,
        ui: &mut Ui,
        targets: &[ToolTarget<'_>],
        selected: &mut BTreeSet<NoteId>,
    ) -> bool {
        let mut changed = false;
        ui.collapsing("Clip scope", |ui| {
            changed |= ui
                .checkbox(&mut self.whole_selection, "Whole selected clips")
                .changed();
            if self.whole_selection {
                return;
            }
            let mut target = targets
                .iter()
                .find(|target| Some(target.clip.id) == self.note_scope_clip)
                .unwrap_or(&targets[0])
                .clip;
            egui::CollapsingHeader::new(clip_label(target))
                .id_salt("tool-note-scope")
                .show(ui, |ui| {
                    let row_height = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical()
                        .id_salt("tool-scope-clips")
                        .max_height(SCOPE_CLIP_LIST_HEIGHT)
                        .show_rows(ui, row_height, targets.len(), |ui, rows| {
                            for item in &targets[rows] {
                                if ui
                                    .selectable_label(
                                        item.clip.id == target.id,
                                        clip_label(item.clip),
                                    )
                                    .clicked()
                                {
                                    self.note_scope_clip = Some(item.clip.id);
                                    target = item.clip;
                                }
                            }
                        });
                });
            let ClipContent::Midi(notes) = &target.clip.content else {
                return;
            };
            let ids = target.session.note_ids(target.id).unwrap_or_default();
            let row_height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt(("tool-scope-notes", target.id))
                .max_height(SCOPE_NOTE_LIST_HEIGHT)
                .show_rows(ui, row_height, notes.len().min(ids.len()), |ui, rows| {
                    for row in rows {
                        let id = ids[row];
                        let note = &notes[row];
                        let label =
                            format!("{} · beat {:.3}", note_name(note.pitch as u8), note.start);
                        let mut marked = selected.contains(&id);
                        if ui
                            .push_id(id, |ui| ui.checkbox(&mut marked, label))
                            .inner
                            .changed()
                        {
                            changed = true;
                            if marked {
                                selected.insert(id);
                            } else {
                                selected.remove(&id);
                            }
                        }
                    }
                });
        });
        changed
    }
}

fn clip_label(target: SelectedClip<'_>) -> String {
    format!(
        "{} · {} · beat {:.3}",
        target.track.title, target.clip.title, target.clip.start
    )
}

fn build_batch_preview(
    targets: &[ToolTarget<'_>],
    scope: &BTreeMap<ClipId, Scope>,
    add: bool,
    tool: &catalog::Tool,
    settings: Settings<'_>,
    seed: i32,
) -> Result<Preview, &'static str> {
    let mut result = Preview {
        clips: BTreeMap::new(),
        edits: Vec::new(),
        counts: Vec::new(),
    };
    for (target, scope) in targets
        .iter()
        .filter_map(|target| Some((target, scope.get(&target.clip.id)?)))
    {
        let mut preview = build_preview(
            target.clip,
            &scope.notes,
            add,
            tool,
            settings,
            ToolContext {
                seed,
                ..scope.context
            },
        )?;
        result.edits.extend(preview.command.take());
        result
            .counts
            .push((clip_label(target.clip), preview.before, preview.after));
        result.clips.insert(target.clip.id, preview);
    }
    Ok(result)
}

fn build_preview(
    target: SelectedClip<'_>,
    selected: &BTreeSet<NoteId>,
    add: bool,
    tool: &catalog::Tool,
    settings: Settings<'_>,
    context: ToolContext,
) -> Result<ClipPreview, &'static str> {
    let ClipContent::Midi(roll) = &target.clip.content else {
        return Err("Tools require a MIDI clip.");
    };
    let ids = target.session.note_ids(target.id).unwrap_or_default();
    let data = array(&target.data["notes"]);
    if roll.len() != ids.len() || roll.len() != data.len() {
        return Err("The clip notes could not be read.");
    }
    let mut input = Vec::new();
    let mut keep = Vec::new();
    let mut replacements = BTreeMap::new();
    for ((note, &id), data) in roll.iter().zip(ids).zip(data) {
        let values = SessionNote {
            pitch: note.pitch as u8,
            start: note.start,
            length: data["length"].as_f64().unwrap_or(note.end - note.start),
            velocity: number(&data["velocity"], 1.0),
            articulation: data["articulation"].as_u64().unwrap_or(0) as u32,
        };
        replacements.insert(id, (values, None));
        let original = Note {
            source: Source::Existing(id),
            values,
        };
        if selected.is_empty() || selected.contains(&id) {
            input.push(original);
        } else {
            keep.push(original);
        }
    }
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
    if add {
        keep.extend_from_slice(&input);
        for note in &mut input {
            if let Source::Existing(id) = note.source {
                note.source = Source::Added(Some(id));
            }
        }
    }
    let mut produced = (tool.run)(input, settings, context);
    if produced.len() > MAX_OUTPUT {
        return Err("Too many notes in the preview. Select fewer notes or shorten the clip.");
    }

    // A later hit can shorten a retained note, including one outside the selection.
    // Nota sorts each tool's result before blending, except for Randomize.
    match tool.name {
        "Randomize" => {}
        "Quantize" | "Span" | "Strum" | "Velocity Shaper" => tidy(&mut produced, context.len),
        // For a whole-clip replacement the final settle already does this work.
        _ if !keep.is_empty() => produced = settle(produced, context.len),
        _ => {}
    }
    keep.extend(produced);
    let merged = settle(keep, context.len);
    let mut result = ClipPreview {
        hide: BTreeSet::new(),
        visible: Vec::new(),
        command: None,
        before: roll.len(),
        after: merged.len(),
    };
    let mut additions = Vec::new();
    for note in merged {
        match note.source {
            Source::Existing(id) => {
                let (old, slot) = replacements.get_mut(&id).expect("source note in clip");
                *slot = Some(note.values);
                if *old == note.values {
                    continue;
                }
                result.hide.insert(id);
            }
            Source::Added(from) => additions.push((from, note.values)),
        }
        result.visible.push(note);
    }
    let changes: Vec<_> = replacements
        .into_iter()
        .filter_map(|(id, (old, value))| {
            if value.is_none() {
                result.hide.insert(id);
            }
            (Some(old) != value).then_some((id, value))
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

// MidiToolUtil.Sorted uses List.Sort. Its ordering of equal keys determines
// which velocity and duration survive a simultaneous same-pitch collision.
fn sort(notes: &mut [Note]) {
    sort_by(notes, |a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.pitch.cmp(&b.pitch))
    });
}

fn sort_by(notes: &mut [Note], compare: impl Fn(&Note, &Note) -> std::cmp::Ordering + Copy) {
    fn sort_range(
        notes: &mut [Note],
        depth: u32,
        compare: impl Fn(&Note, &Note) -> std::cmp::Ordering + Copy,
    ) {
        if (notes.len() <= 16 && notes.len() != 3) || depth == 0 {
            notes.sort_by(compare);
            return;
        }
        let last = notes.len() - 1;
        let mid = last / 2;
        for (a, b) in [(0, mid), (0, last), (mid, last)] {
            if compare(&notes[a], &notes[b]).is_gt() {
                notes.swap(a, b);
            }
        }
        if notes.len() == 3 {
            return;
        }

        let pivot = notes[mid];
        notes.swap(mid, last - 1);
        let (mut left, mut right) = (0, last - 1);
        loop {
            left += 1;
            while compare(&notes[left], &pivot).is_lt() {
                left += 1;
            }
            right -= 1;
            while compare(&pivot, &notes[right]).is_lt() {
                right -= 1;
            }
            if left >= right {
                break;
            }
            notes.swap(left, right);
        }
        notes.swap(left, last - 1);
        sort_range(&mut notes[..left], depth - 1, compare);
        sort_range(&mut notes[left + 1..], depth - 1, compare);
    }

    sort_range(
        notes,
        2 * (usize::BITS - notes.len().leading_zeros()),
        compare,
    );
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
        sort_by(group, |a, b| a.pitch.cmp(&b.pitch));
    }
    groups
}

fn tidy(notes: &mut Vec<Note>, clip_len: f64) {
    notes.retain_mut(|note| {
        note.start = note.start.max(0.0);
        if note.start >= clip_len - 1e-9 {
            return false;
        }
        note.length = note.length.min(clip_len - note.start).max(TOOL_MIN_LENGTH);
        note.velocity = note.velocity.clamp(0.01, 1.0);
        true
    });
    sort(notes);
}

fn settle(mut notes: Vec<Note>, clip_len: f64) -> Vec<Note> {
    tidy(&mut notes, clip_len);
    // Deoverlap sorts again after Tidy. Only equal keys can change places.
    if notes
        .windows(2)
        .any(|pair| pair[0].start == pair[1].start && pair[0].pitch == pair[1].pitch)
    {
        sort(&mut notes);
    }
    let mut out: Vec<Note> = Vec::with_capacity(notes.len());
    let mut previous = [None; 128];
    for note in notes {
        let pitch = note.pitch as usize;
        if let Some(index) = previous[pitch] {
            let prior: &mut Note = &mut out[index];
            let gap = note.start - prior.start;
            if gap < 1e-6 {
                // Reuse the retained note's identity and expression for the winning hit.
                if matches!(prior.source, Source::Added(_))
                    && matches!(note.source, Source::Existing(_))
                {
                    prior.source = note.source;
                }
                continue;
            }
            prior.length = prior.length.min(gap.max(TOOL_MIN_LENGTH));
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
    if tension.abs() < 1e-6 {
        return t;
    }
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
            generate.select_tool(index);
        }
    }

    pub(in crate::editor) fn show_generate(
        &mut self,
        ui: &mut Ui,
        clips: &crate::editor::ClipSet<'_>,
        out: &mut Vec<Command>,
    ) -> bool {
        let target = clips.active.target;
        let prefs = self.clip_panel;
        let grid = STEPS[prefs.quantize_step.min(STEPS.len() - 1)].0
            * if prefs.quantize_triplet {
                2.0 / 3.0
            } else {
                1.0
            };
        let targets: Vec<_> = std::iter::once(clips.active)
            .chain(
                clips
                    .clips
                    .iter()
                    .copied()
                    .filter(|clip| clip.target.id != target.id),
            )
            .filter(|clip| {
                !clip.locked && clips.source_representative(*clip).target.id == clip.target.id
            })
            .map(|open| ToolTarget {
                clip: open.target,
                context: ToolContext {
                    len: source_length(open.target),
                    grid,
                    scale: self.scale,
                    bpm: open.target.song.tempo.bpm_at(open.target.clip.start),
                    seed: 1,
                },
            })
            .collect();
        if clips.multi() {
            self.selected_notes = self
                .selected_notes
                .iter()
                .filter_map(|&id| {
                    let note = clips.note(id)?;
                    clips
                        .source_representative(note.clip)
                        .ids
                        .get(note.index)
                        .copied()
                })
                .collect();
        }
        let started = self
            .tools
            .generate
            .show(ui, &targets, &mut self.selected_notes, out);
        self.note = self.note.filter(|note| self.selected_notes.contains(note));
        self.update_note_index(target);
        started
    }
}

#[test]
fn near_zero_tension_keeps_strum_and_warp_linear() {
    for sign in [-1., 1.] {
        assert_eq!(bend(0.5, sign * 5e-7), 0.5);
        assert_ne!(bend(0.5, sign * 1e-6), 0.5);
    }
}
