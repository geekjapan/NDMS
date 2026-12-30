// SPDX-License-Identifier: AGPL-3.0-only
// Articulation management derived from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod fields;
mod import;
mod repair;

#[cfg(test)]
mod tests;

use crate::settings::loc;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, Context, DragValue, Ui};
use ndms_session::articulation::{FORMAT, MAX_MIDI_OFFSET, validate_map};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

use crate::song::array;
use crate::theme::{role, track_color};
use crate::{Action, Desktop};

const STORAGE_KEY: &str = "articulation_library";
const PICKER_EXTENSIONS: &[&str] = &["notamap", "expressionmap", "keyswitch"];

#[derive(Clone, Debug, PartialEq, Eq)]
enum MapKey {
    Id(String),
    Embedded(TrackId),
}

struct Draft {
    key: MapKey,
    /// The map as the project or the library holds it.
    baseline: Value,
    /// The map as it opened, with the ID and names that the saved one lacks.
    opened: Value,
    map: Value,
    selected: usize,
}

/// A step that leaves the open map, so it asks first when the map has unsaved changes.
enum Leave {
    Open(MapKey),
    New,
    Duplicate,
    Import(PathBuf),
    Close,
}

struct PendingImport {
    preview: import::Preview,
    track: Option<TrackId>,
    stamp: Stamp,
}

pub(crate) struct Commit {
    stamp: Stamp,
    commands: Vec<Command>,
    keep: Value,
    open: bool,
}

#[derive(Default)]
pub(crate) struct Panel {
    library: BTreeMap<String, Value>,
    visible: bool,
    hide_library: bool,
    draft: Option<Draft>,
    pending_import: Option<PendingImport>,
    delete: Option<String>,
    leave: Option<Leave>,
    error: Option<String>,
}

impl Panel {
    pub(crate) fn load(&mut self, storage: Option<&dyn eframe::Storage>) {
        if let Some(json) = storage.and_then(|storage| storage.get_string(STORAGE_KEY)) {
            match serde_json::from_str(&json) {
                Ok(library) => self.library = library,
                Err(error) => {
                    self.error = Some(format!("Could not read articulation library: {error}"))
                }
            }
        }
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Ok(json) = serde_json::to_string(&self.library) {
            storage.set_string(STORAGE_KEY, json);
        }
    }

    pub(crate) fn reset_project(&mut self) {
        self.visible = false;
        self.draft = None;
        self.pending_import = None;
        self.delete = None;
        self.leave = None;
    }

    pub(crate) fn open(&mut self, session: &ProjectSession, track: Option<TrackId>) {
        if !self.visible {
            self.draft = track.and_then(|track| {
                let map = instrument_track(session, track)?.get("articulationMap")?;
                map.is_object()
                    .then(|| Draft::from_map(key(track, map), map))
            });
        }
        self.visible = true;
    }

    pub(crate) fn inspector(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        actions: &mut Vec<Action>,
    ) {
        let Some(row) = instrument_track(session, track) else {
            return;
        };
        let map = &row["articulationMap"];
        let stamp = session.stamp();
        ui.separator();
        let group = ui.group(|ui| {
            ui.label(loc("Articulation map"));
            egui::ComboBox::from_id_salt("track-articulation-map")
                .selected_text(if map.is_null() { "None" } else { title(map) })
                .show_ui(ui, |ui| {
                    if ui.selectable_label(map.is_null(), loc("None")).clicked() && !map.is_null() {
                        assign(actions, stamp, track, None);
                    }
                    for saved in self.library.values().filter(|map| map_id(map).is_some()) {
                        let same = saved == map;
                        if ui.selectable_label(same, title(saved)).clicked() && !same {
                            assign(actions, stamp, track, Some(saved.clone()));
                        }
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button(loc("Import map…")).clicked()
                    && let Some(path) = pick_file()
                {
                    self.stage_drop(Ok(path), stamp, Some(track));
                }
                if ui.button(loc("Edit maps…")).clicked() {
                    self.open(session, Some(track));
                }
            });
            ui.label(loc("Drop one map file here to preview it."));
            let mut offset = number(&row["midiOffsetMs"]);
            let response = ui
                .add(
                    DragValue::new(&mut offset)
                        .range(-MAX_MIDI_OFFSET..=MAX_MIDI_OFFSET)
                        .speed(1.0)
                        .prefix("MIDI offset ")
                        .suffix(" ms"),
                )
                .on_hover_text(loc(
                    "Move playback earlier or later without moving notes in the clip.",
                ));
            if response.changed() {
                actions.push(Action::PanelCommands(
                    stamp,
                    vec![Command::SetTrackMidiOffset {
                        track,
                        milliseconds: offset,
                    }],
                ));
            }
            for entry in array(&map["articulations"]) {
                let extra = number(&entry["noteOffsetMs"]);
                if extra != 0.0 && enabled(entry) {
                    ui.label(timing(title(entry), offset, extra));
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(role("Danger"), error);
            }
        });
        if ui.is_enabled()
            && let Some(drop) = dropped_file(ui, group.response.rect)
        {
            self.stage_drop(drop, stamp, Some(track));
        }
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        track: Option<TrackId>,
        blocked: bool,
        actions: &mut Vec<Action>,
    ) {
        let shown = self.visible;
        let mut open = shown;
        let window = egui::Window::new(loc("Articulation maps"))
            .open(&mut open)
            .default_width(680.0)
            .default_height(620.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.add_enabled_ui(
                    !blocked
                        && self.pending_import.is_none()
                        && self.delete.is_none()
                        && self.leave.is_none(),
                    |ui| self.manager(ui, session, track, actions),
                );
            });
        if shown && !open {
            self.leave(Leave::Close, session);
        }
        if !blocked
            && self.delete.is_none()
            && self.leave.is_none()
            && self.pending_import.is_none()
            && let Some(window) = window
            && let Some(drop) =
                dropped_file_for_layer(ctx, window.response.rect, window.response.layer_id)
        {
            match drop {
                Ok(path) => self.leave(Leave::Import(path), session),
                Err(error) => self.error = Some(error),
            }
        }
        if !blocked {
            self.confirm_leave(ctx, session);
            self.confirm_delete(ctx, session);
            self.preview(ctx, session, actions);
        }
    }

    fn manager(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        actions: &mut Vec<Action>,
    ) {
        let stamp = session.stamp();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.hide_library, loc("Hide map library"));
            if ui.button(loc("New map")).clicked() {
                self.leave(Leave::New, session);
            }
            if ui.button(loc("Import map…")).clicked()
                && let Some(path) = pick_file()
            {
                self.leave(Leave::Import(path), session);
            }
        });
        if !self.hide_library {
            ui.label(loc("Map library"));
            let catalog = self.catalog(session);
            let mut chosen = None;
            egui::ScrollArea::vertical()
                .max_height(85.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (key, map) in catalog {
                            let selected =
                                self.draft.as_ref().is_some_and(|draft| draft.key == key);
                            if ui.selectable_label(selected, title(map)).clicked() && !selected {
                                chosen = Some(key);
                            }
                        }
                    });
                });
            if let Some(key) = chosen {
                self.leave(Leave::Open(key), session);
            }
            ui.separator();
        }
        if let Some(error) = &self.error {
            ui.colored_label(role("Danger"), error);
        }
        self.follow_project(session);
        let Some(draft) = &mut self.draft else { return };
        let offset = track_offset(session, track, &draft.key);
        let field_height = (ui.available_height() - 108.0).max(140.0);
        egui::ScrollArea::vertical()
            .max_height(field_height)
            .id_salt("articulation-fields")
            .show(ui, |ui| fields::show(ui, draft, offset));
        let error = validate_map(&draft.map).err();
        if let Some(error) = &error {
            // ArticulationMapManager.cs:786
            ui.colored_label(role("Warning"), error.to_string());
        }
        // Another edit of the song leaves the map alone. Only a changed copy of it stops a save.
        let divergent = use_tracks(session, &draft.key)
            .any(|(_, row)| draft.baseline != row["articulationMap"]);
        if divergent {
            ui.colored_label(
                role("Warning"),
                loc("Tracks hold different copies of this map."),
            );
            ui.label(loc("Assign matching copies before saving to all tracks."));
        }
        let dirty = draft.dirty();
        let id = map_id(&draft.map).unwrap_or_default();
        let in_library = self.library.contains_key(id);
        let can_assign = track.and_then(|track| instrument_track(session, track).map(|_| track));
        let mut reload = false;
        let mut duplicate = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !divergent && error.is_none(),
                    egui::Button::new(loc("Save map")),
                )
                .on_hover_text(loc(
                    "Save to the library and update all tracks that use this map in one undo step.",
                ))
                .clicked()
            {
                let commands = use_tracks(session, &draft.key)
                    .map(|(track, _)| Command::SetTrackArticulationMap {
                        track,
                        map: Some(draft.map.clone()),
                    })
                    .collect();
                actions.push(Action::CommitArticulation(Commit {
                    stamp,
                    commands,
                    keep: draft.map.clone(),
                    open: true,
                }));
            }
            if ui
                .add_enabled(dirty, egui::Button::new(loc("Reload map")))
                .clicked()
            {
                reload = true;
            }
            if ui
                .add_enabled(
                    error.is_none() && !dirty && can_assign.is_some(),
                    egui::Button::new(loc("Assign to track")),
                )
                .clicked()
                && let Some(track) = can_assign
            {
                assign(actions, stamp, track, Some(draft.map.clone()));
            }
            if ui
                .button(loc("Duplicate map"))
                .on_hover_text(loc("Copy the saved map into the library."))
                .clicked()
            {
                duplicate = true;
            }
            if ui
                .add_enabled(in_library, egui::Button::new(loc("Delete from library…")))
                .clicked()
            {
                self.delete = map_id(&draft.map).map(str::to_owned);
            }
            if ui
                .add_enabled(error.is_none(), egui::Button::new(loc("Export .notamap…")))
                .clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_file_name("articulation.notamap")
                    .add_filter("Nota articulation map", &["notamap"])
                    .save_file()
            {
                self.error = export(&path, &draft.map).err();
            }
        });
        if reload {
            let key = draft.key.clone();
            self.open_key(&key, session);
        }
        if duplicate {
            self.leave(Leave::Duplicate, session);
        }
    }

    fn open_key(&mut self, key: &MapKey, session: &ProjectSession) {
        self.draft = self
            .catalog(session)
            .into_iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(key, map)| Draft::from_map(key, map));
    }

    /// Without unsaved changes, the open map shows what the project holds now, such as after an
    /// Undo (the Activated handler of ArticulationMapManager.cs).
    fn follow_project(&mut self, session: &ProjectSession) {
        let Some(draft) = &self.draft else { return };
        let (key, selected) = (draft.key.clone(), draft.selected);
        if draft.dirty() {
            return;
        }
        let newer = self
            .catalog(session)
            .into_iter()
            .find(|(candidate, _)| *candidate == key)
            .is_some_and(|(_, map)| draft.baseline != *map);
        if newer {
            self.open_key(&key, session);
            if let Some(draft) = &mut self.draft {
                draft.selected = selected;
            }
        }
    }

    fn leave(&mut self, step: Leave, session: &ProjectSession) {
        if self.draft.as_ref().is_some_and(Draft::dirty) {
            self.leave = Some(step);
        } else {
            self.finish_leave(step, session);
        }
    }

    fn finish_leave(&mut self, step: Leave, session: &ProjectSession) {
        match step {
            Leave::Open(key) => self.open_key(&key, session),
            Leave::New => self.keep(new_map("New articulation map"), session),
            Leave::Duplicate => {
                // The saved map, without the changes that were just discarded.
                let Some(draft) = &self.draft else { return };
                let mut copy = draft.opened.clone();
                copy["id"] = json!(new_id());
                copy["name"] = json!(format!("{} copy", title(&copy)));
                self.keep(copy, session);
            }
            Leave::Import(path) => self.stage_drop(Ok(path), session.stamp(), None),
            Leave::Close => {
                self.visible = false;
                self.draft = None;
            }
        }
    }

    /// Puts a new map in the library and opens it.
    fn keep(&mut self, map: Value, session: &ProjectSession) {
        let id = map_id(&map).expect("new map ID").to_owned();
        self.library.insert(id.clone(), map);
        self.open_key(&MapKey::Id(id), session);
    }

    fn confirm_leave(&mut self, ctx: &Context, session: &ProjectSession) {
        let Some(draft) = self.leave.as_ref().and(self.draft.as_ref()) else {
            return;
        };
        let question = format!("Discard your unsaved changes to \"{}\"?", title(&draft.map));
        let response = egui::Modal::new("discard-articulation-map".into()).show(ctx, |ui| {
            ui.heading(loc("Articulation maps"));
            ui.label(question);
            ui.horizontal(|ui| {
                (
                    ui.button(loc("Discard")).clicked(),
                    ui.button(loc("Cancel")).clicked(),
                )
            })
            .inner
        });
        if response.inner.0 {
            if let Some(step) = self.leave.take() {
                self.finish_leave(step, session);
            }
        } else if response.inner.1 || response.should_close() {
            self.leave = None;
        }
    }

    fn catalog<'a>(&'a self, session: &'a ProjectSession) -> Vec<(MapKey, &'a Value)> {
        let mut seen = Vec::new();
        for (index, row) in tracks(session).iter().enumerate() {
            if row["type"] == 1
                && row["articulationMap"].is_object()
                && let Some(track) = session.track_id(index)
            {
                let map = &row["articulationMap"];
                let key = key(track, map);
                if !seen.iter().any(|(existing, _)| *existing == key) {
                    seen.push((key, map));
                }
            }
        }
        for (id, map) in &self.library {
            if map_id(map) == Some(id.as_str())
                && !seen.iter().any(|(key, _)| key == &MapKey::Id(id.clone()))
            {
                seen.push((MapKey::Id(id.clone()), map));
            }
        }
        seen.sort_by(|(_, first), (_, second)| title(first).cmp(title(second)));
        seen
    }

    fn confirm_delete(&mut self, ctx: &Context, session: &ProjectSession) {
        let Some(id) = &self.delete else { return };
        let response = egui::Modal::new("remove-articulation-library-map".into()).show(ctx, |ui| {
            ui.heading(loc("Delete from map library?"));
            ui.label(loc("Project tracks keep their embedded copies."));
            ui.horizontal(|ui| {
                (
                    ui.button(loc("Delete")).clicked(),
                    ui.button(loc("Cancel")).clicked(),
                )
            })
            .inner
        });
        if response.inner.0 {
            self.library.remove(id);
            // The open map goes with it. A copy in the project stays and takes its place.
            let key = MapKey::Id(id.clone());
            self.open_key(&key, session);
        }
        if response.inner.0 || response.inner.1 || response.should_close() {
            self.delete = None;
        }
    }

    fn stage_drop(
        &mut self,
        drop: Result<std::path::PathBuf, String>,
        stamp: Stamp,
        track: Option<TrackId>,
    ) {
        match drop.and_then(|file| import::read(&file)) {
            Ok(preview) => {
                self.error = None;
                self.pending_import = Some(PendingImport {
                    preview,
                    track,
                    stamp,
                });
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn preview(&mut self, ctx: &Context, session: &ProjectSession, actions: &mut Vec<Action>) {
        let Some(pending) = &self.pending_import else {
            return;
        };
        let live = pending.stamp == session.stamp();
        let response = egui::Modal::new("articulation-import-preview".into()).show(ctx, |ui| {
            ui.heading(loc("Import articulation map"));
            ui.colored_label(role("TextTertiary"), &pending.preview.name);
            ui.strong(title(&pending.preview.map));
            egui::ScrollArea::vertical()
                .max_height(310.)
                .show(ui, |ui| {
                    for entry in array(&pending.preview.map["articulations"]) {
                        ui.horizontal(|ui| {
                            ui.colored_label(swatch(entry), "●");
                            ui.label(format!(
                                "{} · {} MIDI actions",
                                title(entry),
                                array(&entry["actions"]).len()
                            ));
                        });
                    }
                    for message in &pending.preview.messages {
                        ui.label(message);
                    }
                });
            if !live {
                // ArticulationImportPreview.cs:44,47
                ui.colored_label(
                    role("Danger"),
                    loc("The project changed. Import the file again."),
                );
            }
            ui.horizontal(|ui| {
                let label = if pending.track.is_some() {
                    "Import and assign"
                } else {
                    "Add to library"
                };
                (
                    ui.add_enabled(live, egui::Button::new(label)).clicked(),
                    ui.button(loc("Cancel")).clicked(),
                )
            })
            .inner
        });
        if response.inner.0 {
            let pending = self.pending_import.take().expect("open preview");
            let map = pending.preview.map;
            let commands = pending
                .track
                .map(|track| Command::SetTrackArticulationMap {
                    track,
                    map: Some(map.clone()),
                })
                .into_iter()
                .collect();
            actions.push(Action::CommitArticulation(Commit {
                stamp: pending.stamp,
                commands,
                keep: map,
                open: pending.track.is_none(),
            }));
        } else if response.inner.1 || response.should_close() {
            self.pending_import = None;
        }
    }
}

impl Desktop {
    pub(crate) fn commit_articulation(&mut self, ctx: &Context, pending: Commit) {
        let Commit {
            stamp,
            commands,
            keep,
            open,
        } = pending;
        let mut accepted = false;
        self.edit(ctx, |session| {
            validate_map(&keep)?;
            let result = session.apply_manual(stamp, &commands);
            accepted = result.is_ok();
            result
        });
        if accepted && let Some(id) = map_id(&keep) {
            if open {
                let selected = self
                    .articulation
                    .draft
                    .as_ref()
                    .filter(|draft| draft.map == keep)
                    .map_or(0, |draft| draft.selected);
                let mut draft = Draft::from_map(MapKey::Id(id.into()), &keep);
                draft.selected = selected;
                self.articulation.draft = Some(draft);
            }
            self.articulation.library.insert(id.into(), keep);
            self.articulation.error = None;
        }
    }
}

/// Whether two maps read alike. A field that a control looked at without a value stays null.
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => left.iter().chain(right).all(|(key, _)| {
            same(
                left.get(key).unwrap_or(&Value::Null),
                right.get(key).unwrap_or(&Value::Null),
            )
        }),
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same(a, b))
        }
        _ => left == right,
    }
}

impl Draft {
    fn dirty(&self) -> bool {
        !same(&self.opened, &self.map)
    }

    fn from_map(key: MapKey, map: &Value) -> Self {
        let mut work = map.clone();
        if map_id(&work).is_none() {
            work["id"] = json!(new_id());
        }
        // ABI-created maps can have a playback table without a display name.
        if work["name"].is_null() {
            work["name"] = json!("Articulation map");
        }
        if let Some(entries) = work["articulations"].as_array_mut() {
            for entry in entries {
                if entry.is_object() && entry["name"].is_null() {
                    entry["name"] = json!(articulation_label(entry));
                }
            }
        }
        Self {
            key,
            baseline: map.clone(),
            opened: work.clone(),
            map: work,
            selected: 0,
        }
    }
}

fn pick_file() -> Option<PathBuf> {
    crate::chooser::FileDialog::new()
        .add_filter("Articulation maps", PICKER_EXTENSIONS)
        .add_filter("All files", &["*"])
        .pick_file()
}

fn dropped_file(ui: &Ui, rect: egui::Rect) -> Option<Result<std::path::PathBuf, String>> {
    dropped_file_for_layer(ui.ctx(), rect.intersect(ui.clip_rect()), ui.layer_id())
}

fn dropped_file_for_layer(
    ctx: &Context,
    rect: egui::Rect,
    layer: egui::LayerId,
) -> Option<Result<std::path::PathBuf, String>> {
    if ctx.input(|input| input.raw.dropped_files.is_empty()) {
        return None;
    }
    let point = ctx.input(|input| input.pointer.hover_pos());
    #[cfg(any(target_os = "macos", windows))]
    let point = crate::midi_drop::native_drop_position(ctx).unwrap_or(point);
    let point = point?;
    if !rect.contains(point) || ctx.layer_id_at(point) != Some(layer) {
        return None;
    }
    ctx.input_mut(|input| match input.raw.dropped_files.len() {
        0 => None,
        1 => Some(
            input
                .raw
                .dropped_files
                .pop()?
                .path
                .ok_or_else(|| "Choose a local map file.".into()),
        ),
        _ => {
            input.raw.dropped_files.clear();
            Some(Err("Drop one articulation map at a time.".into()))
        }
    })
}

fn export(path: &Path, map: &Value) -> Result<(), String> {
    let save = || -> Result<(), String> {
        validate_map(map).map_err(|error| error.to_string())?;
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a destination folder.")?)
                .map_err(|error| error.to_string())?;
        file.write_all(&import::encode(map)?)
            .map_err(|error| error.to_string())?;
        file.flush().map_err(|error| error.to_string())?;
        file.persist(path).map_err(|error| error.to_string())?;
        Ok(())
    };
    save().map_err(|error| format!("Could not export map: {error}"))
}

fn tracks(session: &ProjectSession) -> &[Value] {
    array(&session.document().manifest()["tracks"])
}

fn instrument_track(session: &ProjectSession, track: TrackId) -> Option<&Value> {
    let row = tracks(session).get(session.track_index(track)?)?;
    (row["type"] == 1).then_some(row)
}

fn key(track: TrackId, map: &Value) -> MapKey {
    map_id(map).map_or(MapKey::Embedded(track), |id| MapKey::Id(id.into()))
}

fn use_tracks<'a>(
    session: &'a ProjectSession,
    source: &'a MapKey,
) -> impl Iterator<Item = (TrackId, &'a Value)> {
    tracks(session)
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let track = session.track_id(index)?;
            let map = &row["articulationMap"];
            (row["type"] == 1 && map.is_object() && key(track, map) == *source)
                .then_some((track, row))
        })
}

fn track_offset(session: &ProjectSession, selected: Option<TrackId>, key: &MapKey) -> Option<f64> {
    let mut offsets =
        use_tracks(session, key).map(|(track, row)| (track, number(&row["midiOffsetMs"])));
    let (first, base) = offsets.next()?;
    if Some(first) == selected {
        return Some(base);
    }
    let mut shared = true;
    for (track, offset) in offsets {
        if Some(track) == selected {
            return Some(offset);
        }
        shared &= offset == base;
    }
    shared.then_some(base)
}

fn assign(actions: &mut Vec<Action>, stamp: Stamp, track: TrackId, map: Option<Value>) {
    actions.push(Action::PanelCommands(
        stamp,
        vec![Command::SetTrackArticulationMap { track, map }],
    ));
}

fn map_id(map: &Value) -> Option<&str> {
    map["id"].as_str().filter(|id| !id.trim().is_empty())
}

fn new_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    format!(
        "{tick:016x}{:08x}{:08x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn new_map(name: &str) -> Value {
    json!({"format":FORMAT,"version":1,"id":new_id(),"name":name,
        "articulations":[],"groups":[],"metadata":{}})
}

fn title(value: &Value) -> &str {
    value["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Untitled map")
}

fn articulation_label(entry: &Value) -> String {
    entry["name"]
        .as_str()
        .map_or_else(|| format!("#{}", entry["id"]), str::to_owned)
}

fn short_name(name: &str) -> String {
    name.chars().take(6).collect()
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

pub(super) fn enabled(entry: &Value) -> bool {
    entry["enabled"].as_bool().unwrap_or(true)
}

pub(super) fn swatch(entry: &Value) -> Color32 {
    if let Some(argb) = entry["colorArgb"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
    {
        let [a, r, g, b] = argb.to_be_bytes();
        Color32::from_rgba_unmultiplied(r, g, b, a)
    } else {
        let index = entry["sourceColorIndex"]
            .as_i64()
            .or_else(|| entry["id"].as_i64())
            .unwrap_or(0);
        track_color(
            index.rem_euclid(crate::theme::TRACKS.len() as i64) as usize
                * crate::theme::track_palette::SHADES,
        )
    }
}

fn timing(name: &str, track: f64, extra: f64) -> String {
    format!(
        "{name} · {:+.1} ms ({track:+.1} track, {extra:+.1} articulation)",
        track + extra
    )
}
