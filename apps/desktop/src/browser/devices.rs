// SPDX-License-Identifier: AGPL-3.0-only
// Browser categories and duplicate matching adapted from Nota DeviceCategories.cs
// and PluginAvailability.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Button, RichText, Ui};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_session::preset::{FactoryPreset, PresetTarget};
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    BrowserTarget,
    audition::{
        DevicePreview,
        rows::{Item, Rows},
    },
    device_drop, factory_presets,
    library::normalize,
    results, tags,
};
use crate::custom_devices::library::{Entry as SavedEntry, Library as SavedLibrary, TrashPage};
use crate::devices_editor::{available_devices, device_name, pristine_instrument, stage_values};
use crate::settings::plugin_visibility::{Format, Visibility, duplicate_key, known_vendor};
use crate::theme;
use crate::workspace_ui::project_focus;

const OTHER: &str = "Other";
const REVIEW_REQUIRED: &str = "Review required";
const REVIEW_HINT: &str =
    "Found by an earlier scan. Review its file before using it in this project.";
const INSTRUMENTS: &[(&str, &[&str])] = &[
    (
        "Synths",
        &[
            "volt", "monolith", "pentad", "consort", "twin", "operator", "aurora", "flux",
            "pendulum",
        ],
    ),
    ("Keys & physical", &["keys", "physical"]),
    ("Drums", &["rhythm", "drum-rack"]),
    ("Samplers", &["sampler", "mosaic", "grain"]),
    ("Racks", &["instrument-rack"]),
    ("External", &["external-midi"]),
    ("Custom", &["custom-instrument"]),
];
const AUDIO: &[(&str, &[&str])] = &[
    ("EQ & filter", &["eq", "eq3", "dynamic-eq", "auto-filter"]),
    ("Dynamics", &["compressor", "prism", "ceiling", "shutter"]),
    ("Reverb & delay", &["reverb", "chamber", "delay"]),
    (
        "Modulation",
        &[
            "auto-pan", "chorus", "flanger", "phaser", "vocoder", "color", "fusion", "shifter",
        ],
    ),
    ("Distortion", &["amp", "vintage", "forge", "crush"]),
    ("Pitch & time", &["auto-shift", "beat-repeat", "strata"]),
    ("Utility", &["utility", "auto-gain", "lens"]),
    ("Custom", &["custom-audio-effect"]),
    ("Racks", &["audio-effect-rack"]),
];
const MIDI: &[(&str, &[&str])] = &[
    ("Generate", &["arpeggiator", "chord", "random"]),
    ("Shape", &["scale", "note-length", "velocity"]),
    ("Custom", &["custom-midi-effect"]),
    ("Racks", &["midi-effect-rack"]),
];

fn plugin_category(plugin: &PluginDescriptor) -> &'static str {
    let reported = match (plugin.id, plugin.category.as_deref()) {
        // Vst2ScanBackend.cpp calls an instrument without a category "Synth".
        (PluginId::Vst2(_), None) if plugin.instrument => "Synth",
        (_, category) => category.unwrap_or_default(),
    };
    reported
        .split(['/', '|'])
        .find_map(|token| {
            let token = token.trim().to_ascii_lowercase();
            let category = if plugin.instrument {
                match token.as_str() {
                    "synth" => "Synths",
                    "piano" => "Keys & physical",
                    "drum" => "Drums",
                    "sampler" => "Samplers",
                    _ => return None,
                }
            } else {
                match token.as_str() {
                    "eq" | "filter" => "EQ & filter",
                    "dynamics" | "mastering" => "Dynamics",
                    "reverb" | "delay" => "Reverb & delay",
                    "modulation" => "Modulation",
                    "distortion" => "Distortion",
                    "pitch shift" => "Pitch & time",
                    "analyzer" | "tools" | "spatial" | "surround" | "restoration"
                    | "up-downmix" => "Utility",
                    _ => return None,
                }
            };
            Some(category)
        })
        .unwrap_or(OTHER)
}

pub(super) enum SavedAction {
    Import,
    Export(SavedEntry),
    Refresh,
    LibraryPage(Option<String>),
    ConfirmTrash(SavedEntry),
    Trash(SavedEntry),
    SystemTrash(SavedEntry),
    OpenTrash(Option<String>),
    Restore(SavedEntry),
}

#[derive(Default)]
pub(super) struct State {
    pub(super) query: String,
    pages: [Page; 3],
    filter: tags::Filter,
    notice: Option<String>,
    pub(super) tag_editor: tags::Editor,
    last_row_click: Option<(egui::Id, f64)>,
    confirm_trash: Option<SavedEntry>,
    trash_page: Option<TrashPage>,
    /// Plug-ins from earlier scans. They are listed, but nothing here can add or load them.
    pub(super) unreviewed: Vec<PluginDescriptor>,
    pub(super) review: Option<PluginId>,
}

#[derive(Clone, Default)]
struct Page {
    category: Option<&'static str>,
    plugins: PluginView,
}

#[derive(Clone)]
struct PluginView {
    format: Option<Format>,
    vendor: Option<String>,
    group_by_vendor: bool,
    show_alternates: bool,
    priority: [Format; 3],
}

impl Default for PluginView {
    fn default() -> Self {
        Self {
            format: None,
            vendor: None,
            group_by_vendor: false,
            show_alternates: false,
            priority: Format::DEFAULT_PRIORITY,
        }
    }
}

impl PluginView {
    fn filters(&mut self, ui: &mut Ui, rows: &[Row], visibility: &Visibility) {
        let mut formats = BTreeSet::new();
        let mut vendors = BTreeMap::new();
        for row in rows.iter().filter(|row| row.enabled(visibility)) {
            formats.extend(row.format());
            if let Some(label) = row.vendor_label() {
                vendors.insert(normalize(label), label);
            }
        }
        if self.format.is_some_and(|format| !formats.contains(&format)) {
            self.format = None;
        }
        if self
            .vendor
            .as_deref()
            .is_some_and(|vendor| !vendors.contains_key(vendor))
        {
            self.vendor = None;
        }
        if formats.is_empty() {
            return;
        }

        ui.horizontal_wrapped(|ui| {
            let filters = if self.format.is_some() || self.vendor.is_some() {
                "Plug-in filters (active)"
            } else {
                "Plug-in filters"
            };
            let menu = ui.menu_button(filters, |ui| {
                ui.label("Format");
                ui.selectable_value(&mut self.format, None, "All formats");
                for format in formats {
                    ui.selectable_value(&mut self.format, Some(format), format.label());
                }
                ui.separator();
                ui.label("Vendor");
                ui.selectable_value(&mut self.vendor, None, "All vendors");
                for (key, label) in vendors {
                    ui.selectable_value(&mut self.vendor, Some(key), label);
                }
            });
            project_focus(ui, menu.response);
            let menu = ui.menu_button("Plug-in view", |ui| {
                ui.checkbox(&mut self.group_by_vendor, "Group plug-ins by vendor");
                ui.checkbox(&mut self.show_alternates, "Show alternate formats");
                ui.menu_button("Format priority", |ui| {
                    for (index, format) in self.priority.into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}. {}", index + 1, format.label()));
                            if ui
                                .add_enabled(
                                    index > 0,
                                    Button::new(format!("Move {} up", format.label())),
                                )
                                .clicked()
                            {
                                self.priority.swap(index, index - 1);
                            }
                        });
                    }
                });
            });
            project_focus(ui, menu.response);
        });
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub(super) type_tags: bool,
    category_chips: bool,
    group_by_source: bool,
    favorites_first: bool,
    favorites: BTreeSet<String>,
    #[serde(flatten)]
    tags: tags::Library,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            type_tags: true,
            category_chips: true,
            group_by_source: true,
            favorites_first: true,
            favorites: BTreeSet::new(),
            tags: tags::Library::default(),
        }
    }
}

#[derive(Clone, Copy)]
enum Source {
    Builtin(i32),
    Plugin(PluginId),
}

struct Row {
    source: Source,
    key: String,
    name: String,
    detail: &'static str,
    category: &'static str,
    alias: &'static str,
    vendor: Option<String>,
    unreviewed: bool,
}

impl Row {
    fn drag_source(&self, stage: DeviceKind) -> device_drop::Source {
        match self.source {
            Source::Builtin(kind) => device_drop::Source::Builtin(stage, kind),
            Source::Plugin(id) => device_drop::Source::Plugin(stage, id, self.name.clone()),
        }
    }

    fn plugin(&self) -> bool {
        matches!(self.source, Source::Plugin(_))
    }

    fn format(&self) -> Option<Format> {
        match self.source {
            Source::Builtin(_) => None,
            Source::Plugin(id) => Some(Format::of(id)),
        }
    }

    fn enabled(&self, visibility: &Visibility) -> bool {
        match self.source {
            Source::Builtin(_) => true,
            Source::Plugin(id) => visibility.enabled(id),
        }
    }

    fn vendor_label(&self) -> Option<&str> {
        self.plugin()
            .then(|| known_vendor(self.vendor.as_deref()).unwrap_or("Unknown vendor"))
    }

    fn duplicate_key(&self) -> Option<(String, String)> {
        self.plugin().then_some(())?;
        duplicate_key(&self.name, self.vendor.as_deref())
    }

    fn factory(&self, stage: DeviceKind) -> Option<&'static factory_presets::DevicePresets> {
        match self.source {
            Source::Builtin(kind) => factory_presets::for_device(stage, kind),
            Source::Plugin(_) => None,
        }
    }

    fn matches_query(&self, options: &Preferences, query: &[&str]) -> bool {
        let query_text = normalize(&format!(
            "{} {} {} {} {}",
            self.name,
            self.category,
            self.detail,
            self.alias,
            self.vendor_label().unwrap_or_default()
        ));
        query.iter().all(|part| {
            query_text.contains(part)
                || options
                    .tags
                    .assigned_tags(&self.key)
                    .any(|(title, _)| normalize(title).contains(part))
        })
    }

    fn matches(
        &self,
        stage: DeviceKind,
        page: &Page,
        filter: &tags::Filter,
        options: &Preferences,
        query: &[&str],
    ) -> bool {
        let plugin_filters = !self.plugin()
            || (page
                .plugins
                .format
                .is_none_or(|format| self.format() == Some(format))
                && page.plugins.vendor.as_deref().is_none_or(|vendor| {
                    self.vendor_label()
                        .is_some_and(|label| normalize(label) == vendor)
                }));
        plugin_filters
            && page
                .category
                .is_none_or(|category| category == self.category)
            && filter.matches(
                &options.tags,
                &self.key,
                options.favorites.contains(&self.key),
            )
            && (self.matches_query(options, query)
                || self
                    .factory(stage)
                    .is_some_and(|presets| presets.matches(query)))
    }
}

pub(super) fn palette_builtins(
    stage: DeviceKind,
) -> impl Iterator<Item = (i32, String, &'static str, &'static str)> {
    catalog(stage, &[], &[])
        .into_iter()
        .filter_map(|row| match row.source {
            Source::Builtin(kind) => Some((kind, row.name, row.alias, row.category)),
            Source::Plugin(_) => None,
        })
}

fn builtin_type(slug: &str) -> &'static str {
    match slug {
        "physical" => "Physical synth",
        "aurora" => "Wavetable synth",
        "volt" => "Analog synth",
        "pendulum" => "Arp synth",
        "operator" => "FM synth",
        "grain" => "Granular synth",
        "flux" => "Vector morph synth",
        "rhythm" => "Drum machine",
        "monolith" => "Mono synth",
        "pentad" => "Poly synth",
        "consort" => "Paraphonic synth",
        "twin" => "Morphing poly",
        "external-midi" => "Hardware synth",
        "custom-instrument" => "Custom instrument",
        "keys" => "Electric piano",
        "mosaic" => "Multisample",
        "eq3" => "3-band EQ",
        "eq" => "8-band EQ",
        "prism" => "Multiband dynamics",
        "lens" => "Analyzer / scope",
        "chamber" => "Hybrid reverb",
        "auto-gain" => "Gain",
        "shutter" => "Gate",
        "amp" => "Amplifier",
        "auto-filter" => "Envelope + LFO",
        "vintage" => "Vintage saturator",
        "forge" => "Saturator",
        "auto-pan" => "Auto pan",
        "flanger" => "Flanger",
        "phaser" => "Phaser",
        "chorus" => "Chorus",
        "color" => "Color",
        "custom-audio-effect" => "Custom",
        "vocoder" => "Vocoder",
        "shifter" => "Shifter",
        "fusion" => "Fusion",
        "auto-shift" => "Pitch correction",
        "beat-repeat" => "Glitch repeats",
        "crush" => "Bit crusher",
        "dynamic-eq" => "Dynamic EQ",
        "ceiling" => "Limiter",
        "strata" => "Looper",
        "arpeggiator" => "Step arpeggiator",
        "chord" => "Stacked intervals",
        "scale" => "Pitch quantize",
        "note-length" => "Force note length",
        "velocity" => "Velocity shaping",
        "random" => "Random transpose",
        "midi-effect-rack" => "Chains of MIDI effects",
        "custom-midi-effect" => "Custom MIDI",
        _ => "Built-in",
    }
}

fn catalog(
    stage: DeviceKind,
    plugins: &[PluginDescriptor],
    unreviewed: &[PluginDescriptor],
) -> Vec<Row> {
    let (categories, prefix) = match stage {
        DeviceKind::Instrument => (INSTRUMENTS, "instrument"),
        DeviceKind::Audio => (AUDIO, "audio"),
        DeviceKind::Midi => (MIDI, "midi"),
    };
    let mut rows: Vec<_> = available_devices(stage)
        .into_iter()
        .chain((stage == DeviceKind::Instrument).then_some((19, "external-midi")))
        .map(|(kind, slug)| {
            let (name, alias) = match slug {
                // BuiltinDeviceCatalog folds the old Bass instrument into Volt.
                "volt" => (device_name(slug), "Nota Bass"),
                "eq" => ("EQ-8".into(), "Nota EQ"),
                "eq3" => ("EQ-3".into(), "Nota EQ Three"),
                "dynamic-eq" => ("Dynamic EQ-8".into(), "Nota Dynamic EQ"),
                "amp" => ("Valve".into(), "Nota Amp"),
                "auto-pan" => ("Orbit".into(), "Nota Auto Pan"),
                "auto-gain" => ("Level".into(), "Nota Auto Gain"),
                "arpeggiator" => ("Arp".into(), "Nota Arpeggiator"),
                "note-length" => ("Length".into(), "Nota Note Length"),
                _ => (device_name(slug), "Nota"),
            };
            Row {
                source: Source::Builtin(kind),
                key: format!("{prefix}:{slug}"),
                name,
                detail: builtin_type(slug),
                category: categories
                    .iter()
                    .find_map(|(name, slugs)| slugs.contains(&slug).then_some(*name))
                    .unwrap_or(OTHER),
                alias,
                vendor: None,
                unreviewed: false,
            }
        })
        .collect();
    let listed = plugins.iter().map(|plugin| (plugin, false));
    let unreviewed = unreviewed.iter().map(|plugin| (plugin, true));
    rows.extend(listed.chain(unreviewed).filter_map(|(plugin, unreviewed)| {
        if crate::settings::plugin_visibility::plugin_stage(plugin)? != stage {
            return None;
        }
        let detail = Format::of(plugin.id).label();
        Some(Row {
            source: Source::Plugin(plugin.id),
            key: format!("plugin:{}", plugin.id),
            name: plugin.name.clone(),
            detail,
            category: plugin_category(plugin),
            alias: "",
            vendor: match plugin.id {
                PluginId::AppleLowPass => Some("Apple".into()),
                _ => plugin.vendor.clone(),
            },
            unreviewed,
        })
    }));
    rows
}

fn offers_other(rows: &[Row], visibility: &Visibility) -> bool {
    rows.iter()
        .any(|row| row.category == OTHER && row.enabled(visibility))
}

fn visible_rows(
    rows: &mut Vec<Row>,
    stage: DeviceKind,
    page: &Page,
    filter: &tags::Filter,
    options: &Preferences,
    terms: &[&str],
    visibility: &Visibility,
) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    if !page.plugins.show_alternates {
        for row in rows.iter() {
            if let (Some(key), Some(format)) = (row.duplicate_key(), row.format()) {
                groups.entry(key).or_default().push(format);
            }
        }
        // A filtered-out entry can still make a group ambiguous.
        groups.retain(|_, formats| {
            formats.len() > 1
                && formats.iter().copied().collect::<BTreeSet<_>>().len() == formats.len()
        });
    }

    rows.retain(|row| row.enabled(visibility) && row.matches(stage, page, filter, options, terms));
    if !groups.is_empty() {
        rows.sort_by_key(|row| {
            let priority = page
                .plugins
                .priority
                .iter()
                .position(|format| row.format() == Some(*format));
            (row.unreviewed, priority)
        });
        let mut shown = BTreeSet::new();
        rows.retain(|row| {
            row.duplicate_key()
                .is_none_or(|key| !groups.contains_key(&key) || shown.insert(key))
        });
    }

    rows.sort_by_cached_key(|row| {
        (
            (options.group_by_source || page.plugins.group_by_vendor) && row.plugin(),
            page.plugins
                .group_by_vendor
                .then(|| normalize(row.vendor_label().unwrap_or_default())),
            options.favorites_first && !options.favorites.contains(&row.key),
            !terms.is_empty() && !row.matches_query(options, terms),
            normalize(&row.name),
            row.detail,
            row.key.clone(),
        )
    });
}

/// The menu beside the search box of every browser tab. `extra` adds the tab's own actions.
pub(super) fn view_menu(
    ui: &mut Ui,
    options: &mut Preferences,
    editor: &mut tags::Editor,
    extra: impl FnOnce(&mut Ui),
) -> bool {
    let mut changed = false;
    let response = ui
        .menu_button("⋮", |ui| {
            for (option, label) in [
                (&mut options.type_tags, "Show type tags"),
                (&mut options.category_chips, "Show categories"),
                (&mut options.group_by_source, "Group by source"),
                (&mut options.favorites_first, "Favorites first"),
            ] {
                changed |= ui.checkbox(option, label).changed();
            }
            ui.separator();
            extra(ui);
            if ui.button("Edit Tags").clicked() {
                editor.open = true;
                ui.close();
            }
        })
        .response;
    project_focus(ui, response).widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Browser view options")
    });
    changed
}

struct Destination<'a> {
    track: TrackId,
    index: usize,
    node: &'a Value,
}

impl<'a> Destination<'a> {
    fn new(
        session: &'a ProjectSession,
        track: Option<TrackId>,
        stage: DeviceKind,
    ) -> Result<Self, &'static str> {
        let Some((track, index)) =
            track.and_then(|track| session.track_index(track).map(|index| (track, index)))
        else {
            return Err("Select a track to add a device.");
        };
        let node = &session.document().manifest()["tracks"][index];
        if stage != DeviceKind::Audio && node["type"] != 1 {
            return Err("Select an instrument track.");
        }
        if !node["frozenState"].is_null() && node["frozenState"] != "" {
            return Err("Select an unfrozen track.");
        }
        let current = &node["instrument"];
        if stage == DeviceKind::Instrument
            && !(current.is_null()
                || *current == serde_json::json!({"kind":-2})
                || pristine_instrument(current))
        {
            return Err("Select a track with an empty instrument slot.");
        }
        Ok(Self { track, index, node })
    }

    fn command(
        &self,
        session: &ProjectSession,
        stage: DeviceKind,
        row: &Row,
    ) -> Result<Command, String> {
        let track = self.track;
        let default_synth =
            stage == DeviceKind::Instrument && pristine_instrument(&self.node["instrument"]);
        let index = if stage == DeviceKind::Instrument {
            0
        } else {
            stage_values(self.node, stage).len()
        };
        let command = match row.source {
            Source::Builtin(kind) if default_synth && kind != 20 => {
                Command::ReplaceBuiltinInstrument {
                    track,
                    kind: kind as u32,
                }
            }
            Source::Builtin(builtin_kind) => Command::InsertDevice {
                track,
                kind: stage,
                builtin_kind,
                index,
            },
            Source::Plugin(plugin_id) => Command::InsertNamedHostedPlugin {
                track,
                index: (stage == DeviceKind::Audio).then_some(index),
                plugin_id,
                name: row.name.clone(),
            },
        };
        if default_synth {
            let preview = session
                .preview(session.stamp(), std::slice::from_ref(&command))
                .map_err(|error| error.to_string())?;
            let mut expected = session.document().manifest().clone();
            let after = preview.document().manifest();
            expected["tracks"][self.index]["instrument"] =
                after["tracks"][self.index]["instrument"].clone();
            if expected != *after {
                return Err(
                    "The current instrument has edits or routes. Choose an empty instrument track."
                        .into(),
                );
            }
        }
        Ok(command)
    }

    fn preset_commands(
        &self,
        session: &ProjectSession,
        row: &Row,
        preset: &FactoryPreset,
    ) -> Result<[Command; 2], String> {
        let stage = preset.kind;
        let insert = self.command(session, stage, row)?;
        let index = if stage == DeviceKind::Instrument {
            0
        } else {
            stage_values(self.node, stage).len()
        };
        let patch = preset
            .patch(false)
            .ok_or("Factory preset is unavailable.")?;
        let apply = Command::ApplyDevicePreset {
            target: PresetTarget::InPlace {
                track: self.track,
                index,
            },
            patch,
            tag: Some((preset.id.clone(), preset.name().into())),
        };
        Ok([insert, apply])
    }
}

fn show_trash_path(ui: &mut Ui, library: &SavedLibrary) {
    if let Some(path) = library.trash_path() {
        ui.label(theme::secondary(path.display().to_string()));
    }
}

impl State {
    pub(super) fn theme_preview(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            query: self.query.clone(),
            filter: self.filter.clone(),
            ..Self::default()
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        stage: DeviceKind,
        target: &BrowserTarget<'_>,
        options: &mut Preferences,
        saved: &SavedLibrary,
        preview_rows: &mut Rows,
    ) -> (bool, Vec<Command>, Option<SavedAction>) {
        let mut saved_action = None;
        let release = ui.input(|input| {
            input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                    ..
                } => Some((input.time, modifiers.alt)),
                _ => None,
            })
        });
        let previous_click = release.and_then(|_| self.last_row_click.take());
        let (page, categories, title) = match stage {
            DeviceKind::Instrument => (&mut self.pages[0], INSTRUMENTS, "Instruments"),
            DeviceKind::Audio => (&mut self.pages[1], AUDIO, "Audio Effects"),
            DeviceKind::Midi => (&mut self.pages[2], MIDI, "MIDI Effects"),
        };
        let mut changed = false;
        let mut commands = Vec::new();
        let mut rows = catalog(stage, target.plugins, &self.unreviewed);
        if ui.available_height() < 360.0 {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
        }
        let title_label = ui.label(theme::strong(title, 15.0));
        ui.spacing_mut().interact_size.y = 20.0;
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.query).id_salt(("device browser search", title)),
            "Search devices",
            |ui| {
                changed |= view_menu(ui, options, &mut self.tag_editor, |ui| {
                    if !saved.available() {
                        return;
                    }
                    if ui
                        .add_enabled(!target.blocked, Button::new("Import device…"))
                        .clicked()
                    {
                        saved_action = Some(SavedAction::Import);
                        ui.close();
                    }
                    if ui.button("Refresh device library").clicked() {
                        saved_action = Some(SavedAction::Refresh);
                        ui.close();
                    }
                    if ui
                        .add_enabled(!target.blocked, Button::new("Open Library Trash…"))
                        .clicked()
                    {
                        saved_action = Some(SavedAction::OpenTrash(None));
                        ui.close();
                    }
                    ui.separator();
                });
            },
        );
        search
            .labelled_by(title_label.id)
            .on_hover_text("Search devices by name, category, format, vendor, or tag");
        if stage != DeviceKind::Midi {
            page.plugins.filters(ui, &rows, target.plugin_visibility);
        }
        if options.category_chips {
            let has_other = offers_other(&rows, target.plugin_visibility);
            ui.horizontal_wrapped(|ui| {
                for category in categories
                    .iter()
                    .map(|(name, _)| *name)
                    .chain(has_other.then_some(OTHER))
                {
                    let chip = ui.selectable_label(page.category == Some(category), category);
                    if project_focus(ui, chip).clicked() {
                        page.category = (page.category != Some(category)).then_some(category);
                    }
                }
            });
        } else {
            page.category = None;
        }

        self.filter.show(ui, &options.tags);

        if let Some(recovery) = saved.recovery() {
            ui.label("Library over capacity. Move saved patches to Library Trash. If unrecognized files are taking up space, inspect the library folder, move those files aside, then refresh the device library.");
            let library_path = saved.path().and_then(|path| path.to_str());
            if let Some(path) = library_path {
                ui.add(egui::Label::new(theme::secondary(path)).truncate())
                    .on_hover_text(path);
            } else {
                ui.label(
                    "The library folder is scripting/devices/library under the NDMS data folder.",
                );
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(path) = library_path {
                    let copy = ui.button("Copy library folder path");
                    if project_focus(ui, copy).clicked() {
                        ui.ctx().copy_text(path.to_owned());
                    }
                }
                if recovery.first {
                    let first = ui.add_enabled(!target.blocked, Button::new("First library page"));
                    if project_focus(ui, first).clicked() {
                        saved_action = Some(SavedAction::LibraryPage(None));
                    }
                }
                if let Some(next) = &recovery.next {
                    let next_button =
                        ui.add_enabled(!target.blocked, Button::new("Next library page"));
                    if project_focus(ui, next_button).clicked() {
                        saved_action = Some(SavedAction::LibraryPage(Some(next.clone())));
                    }
                }
            });
        }

        let query = normalize(&self.query);
        let terms: Vec<_> = query.split_whitespace().collect();
        visible_rows(
            &mut rows,
            stage,
            page,
            &self.filter,
            options,
            &terms,
            target.plugin_visibility,
        );

        let mut saved_rows: Vec<_> = saved
            .entries()
            .iter()
            .filter(|entry| entry.stage() == stage)
            .filter(|entry| {
                let key = entry.key();
                let text = normalize(&format!(
                    "{} {} Custom Patch",
                    entry.name, entry.description
                ));
                page.category.is_none_or(|category| category == "Custom")
                    && self
                        .filter
                        .matches(&options.tags, &key, options.favorites.contains(&key))
                    && terms.iter().all(|term| {
                        text.contains(term)
                            || options
                                .tags
                                .assigned_tags(&key)
                                .any(|(tag, _)| normalize(tag).contains(term))
                    })
            })
            .collect();
        if options.favorites_first {
            saved_rows.sort_by_key(|entry| !options.favorites.contains(&entry.key()));
        }

        let mut status = results::reserve_status(ui);
        let destination = if target.blocked {
            Err("Device editing is unavailable during the current operation.")
        } else {
            Destination::new(target.session, target.selected_track, stage)
        };
        if stage != DeviceKind::Instrument || target.blocked {
            if let Err(reason) = destination {
                ui.label(theme::secondary(reason));
            }
        } else if matches!(
            device_drop::Target::instrument_activation(target, false),
            device_drop::Target::NewTrack { .. }
        ) {
            ui.label(theme::secondary(
                "Activate an instrument to add it on a new track.",
            ));
        }
        ui.separator();
        let empty = if rows.is_empty() && saved_rows.is_empty() {
            let filtered = !terms.is_empty()
                || page.category.is_some()
                || self.filter != tags::Filter::All
                || page.plugins.format.is_some()
                || page.plugins.vendor.is_some();
            let (label, hint) = match (filtered, stage) {
                (true, _) => results::NO_MATCHES,
                (false, DeviceKind::Instrument) => (
                    "No instruments yet",
                    "Choose and approve an instrument in the track's Native plug-ins section to add it here.",
                ),
                (false, DeviceKind::Audio) => (
                    "No audio effects yet",
                    "Choose and approve an effect in the track's Native plug-ins section to add it here.",
                ),
                (false, DeviceKind::Midi) => (
                    "No MIDI effects yet",
                    "Add MIDI effects before an instrument to process incoming notes.",
                ),
            };
            Some((label, hint))
        } else {
            None
        };
        let mut builtin = 0;
        let mut plugins = 0;
        let mut preset_rows = 0;
        let mut patches = 0;
        let mut list = egui::ScrollArea::vertical();
        if empty.is_some() {
            list = list.vertical_scroll_offset(0.0);
        }
        list.id_salt(("browser devices", title))
            .auto_shrink([false; 2])
            .show_viewport(ui, |ui, viewport| {
                if let Some(message) = empty {
                    results::empty(ui, viewport.height(), message);
                    return;
                }
                let group_by_vendor = page.plugins.group_by_vendor;
                let group_by_source = options.group_by_source;
                let mut show_row = |ui: &mut Ui, row: &Row| {
                    ui.push_id(&row.key, |ui| {
                        let device_terms = if row.matches_query(options, &terms) {
                            &[][..]
                        } else {
                            &terms[..]
                        };
                        let mut show_device = |ui: &mut Ui| {
                            let demo = match row.source {
                                Source::Builtin(kind) if DevicePreview::supports(stage, kind) => {
                                    Some(kind)
                                }
                                _ => None,
                            };
                            let mut play = false;
                            let response = if demo.is_some() {
                                ui.horizontal(|ui| {
                                    let width = ui.available_width()
                                        - DevicePreview::BUTTON_WIDTH
                                        - ui.spacing().item_spacing.x;
                                    let response = device_row(ui, stage, row, options, width);
                                    play = DevicePreview::button(ui, &row.name, !target.blocked);
                                    response
                                })
                                .inner
                            } else {
                                device_row(ui, stage, row, options, ui.available_width())
                            };
                            let item = if let Some(kind) = demo {
                                Item::Builtin(row.name.clone(), stage, kind)
                            } else if row.plugin() {
                                Item::Unavailable("Plug-in presets are unavailable for preview.")
                            } else {
                                Item::Unavailable("This device has no self-contained preview.")
                            };
                            preview_rows.record(&response, item, play);
                            if !target.blocked
                                && !row.unreviewed
                                && row.enabled(target.plugin_visibility)
                                && response.drag_started_by(egui::PointerButton::Primary)
                            {
                                row.drag_source(stage)
                                    .start(&response, target.session.stamp());
                            }
                            let activation = if stage != DeviceKind::Instrument {
                                response.clicked().then_some(false)
                            } else if response.clicked_by(egui::PointerButton::Primary)
                                && let Some((now, alt)) = release
                            {
                                repeated_click(
                                    &response,
                                    now,
                                    previous_click,
                                    &mut self.last_row_click,
                                )
                                .then_some(alt)
                            } else if response.clicked() {
                                ui.input(|input| {
                                    if input.has_accesskit_action_request(
                                        response.id,
                                        egui::accesskit::Action::Click,
                                    ) {
                                        return Some(false);
                                    }
                                    input.events.iter().find_map(|event| match event {
                                        egui::Event::Key {
                                            key: egui::Key::Enter | egui::Key::Space,
                                            pressed: true,
                                            repeat: false,
                                            modifiers,
                                            ..
                                        } => Some(modifiers.alt),
                                        _ => None,
                                    })
                                })
                            } else {
                                None
                            };
                            if let Some(alt) =
                                activation.filter(|_| row.enabled(target.plugin_visibility))
                            {
                                self.notice = None;
                                self.last_row_click = None;
                                if let Source::Plugin(id) = row.source
                                    && row.unreviewed
                                {
                                    self.review = (!target.blocked).then_some(id);
                                } else if stage == DeviceKind::Instrument && !target.blocked {
                                    row.drag_source(stage).queue(
                                        ui.ctx(),
                                        target.session.stamp(),
                                        device_drop::Target::instrument_activation(target, alt),
                                    );
                                } else if !target.blocked
                                    && target.master_selected
                                    && stage == DeviceKind::Audio
                                    && !row.plugin()
                                {
                                    row.drag_source(stage).queue(
                                        ui.ctx(),
                                        target.session.stamp(),
                                        device_drop::Target::Master,
                                    );
                                } else if let Ok(destination) = &destination {
                                    match destination.command(target.session, stage, row) {
                                        Ok(command) => commands.push(command),
                                        Err(error) => self.notice = Some(error),
                                    }
                                }
                            }
                            response.context_menu(|ui| {
                                changed |= row_menu(ui, &row.key, options, &mut self.tag_editor);
                            });
                        };
                        if let Some(presets) = row.factory(stage) {
                            if presets.device_row(ui, &row.name, !terms.is_empty(), show_device) {
                                preset_rows += presets.show(
                                    ui,
                                    device_terms,
                                    destination.is_ok()
                                        || !target.blocked
                                            && stage == DeviceKind::Instrument
                                            && matches!(row.source, Source::Builtin(17))
                                        || !target.blocked
                                            && target.master_selected
                                            && stage == DeviceKind::Audio,
                                    (!target.blocked).then_some(target.session.stamp()),
                                    preview_rows,
                                    |ui, preset| {
                                        if stage == DeviceKind::Instrument
                                            && preset.builtin_kind == 17
                                        {
                                            let alt = ui.input(|i| i.modifiers.alt);
                                            device_drop::Source::Factory(preset).queue(
                                                ui.ctx(),
                                                target.session.stamp(),
                                                device_drop::Target::instrument_activation(
                                                    target, alt,
                                                ),
                                            );
                                        } else if !target.blocked
                                            && target.master_selected
                                            && stage == DeviceKind::Audio
                                        {
                                            device_drop::Source::Factory(preset).queue(
                                                ui.ctx(),
                                                target.session.stamp(),
                                                device_drop::Target::Master,
                                            );
                                        } else if let Ok(destination) = &destination {
                                            match destination.preset_commands(
                                                target.session,
                                                row,
                                                preset,
                                            ) {
                                                Ok(edits) => {
                                                    self.notice = None;
                                                    commands.extend(edits);
                                                }
                                                Err(error) => self.notice = Some(error),
                                            }
                                        }
                                    },
                                );
                                if let Source::Builtin(kind @ (4 | 12)) = row.source
                                    && stage == DeviceKind::Instrument
                                {
                                    preset_rows += presets.show_kits(
                                        ui,
                                        device_terms,
                                        target,
                                        kind == 12,
                                        preview_rows,
                                    );
                                }
                            }
                        } else {
                            show_device(ui);
                        }
                    });
                };
                let mut show_section = |ui: &mut Ui, rows: &[Row]| {
                    let section_plugins = rows.iter().filter(|row| row.plugin()).count();
                    plugins += section_plugins;
                    builtin += rows.len() - section_plugins;
                    if group_by_vendor && rows[0].plugin() {
                        for vendor_rows in rows.chunk_by(|a, b| {
                            normalize(a.vendor_label().unwrap())
                                == normalize(b.vendor_label().unwrap())
                        }) {
                            ui.label(theme::strong(vendor_rows[0].vendor_label().unwrap(), 12.0));
                            for row in vendor_rows {
                                show_row(ui, row);
                            }
                        }
                    } else {
                        for row in rows {
                            show_row(ui, row);
                        }
                    }
                };
                if group_by_source || group_by_vendor {
                    for section in rows.chunk_by(|a, b| a.plugin() == b.plugin()) {
                        if group_by_source {
                            let source = if section[0].plugin() {
                                "Plug-ins"
                            } else {
                                "Built-in"
                            };
                            let label = format!("{source} ({})", section.len());
                            let response = egui::CollapsingHeader::new(theme::strong(label, 12.0))
                                .id_salt((title, source))
                                .default_open(true)
                                .show_unindented(ui, |ui| show_section(ui, section));
                            project_focus(ui, response.header_response);
                        } else {
                            show_section(ui, section);
                        }
                    }
                } else if !rows.is_empty() {
                    show_section(ui, &rows);
                }
                if !saved_rows.is_empty() {
                    let header = egui::CollapsingHeader::new(theme::strong(
                        format!("Patch ({})", saved_rows.len()),
                        12.0,
                    ))
                    .id_salt((title, "saved-custom-devices"))
                    .default_open(true)
                    .show_unindented(ui, |ui| {
                        patches = saved_rows.len();
                        for entry in &saved_rows {
                            let key = entry.key();
                            ui.push_id(&key, |ui| {
                                let row = ui
                                    .add_sized(
                                        [ui.available_width(), 20.0],
                                        Button::new(&entry.name)
                                            .truncate()
                                            .sense(egui::Sense::click_and_drag()),
                                    )
                                    .on_hover_text(format!("Double-click to add · {}", entry.name));
                                let row = project_focus(ui, row);
                                let keyboard = row.has_focus()
                                    && ui.input(|input| {
                                        input.key_pressed(egui::Key::Enter)
                                            || input.key_pressed(egui::Key::Space)
                                    });
                                let accesskit = ui.input(|input| {
                                    input.has_accesskit_action_request(
                                        row.id,
                                        egui::accesskit::Action::Click,
                                    )
                                });
                                if !target.blocked
                                    && row.drag_started()
                                    && let Some(drag) = saved.drag(entry, target.session.stamp())
                                {
                                    row.dnd_set_drag_payload(drag);
                                }
                                let double_click = (row.clicked_by(egui::PointerButton::Primary))
                                    .then_some(release)
                                    .flatten()
                                    .and_then(|(now, alt)| {
                                        repeated_click(
                                            &row,
                                            now,
                                            previous_click,
                                            &mut self.last_row_click,
                                        )
                                        .then_some(alt)
                                    });
                                let mut add = double_click.is_some() || keyboard || accesskit;
                                row.context_menu(|ui| {
                                    changed |= row_menu(ui, &key, options, &mut self.tag_editor);
                                    ui.separator();
                                    if ui
                                        .add_enabled(!target.blocked, Button::new("Add device"))
                                        .clicked()
                                    {
                                        add = true;
                                        ui.close();
                                    }
                                    if ui.button("Export…").clicked() {
                                        saved_action = Some(SavedAction::Export((*entry).clone()));
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(!target.blocked, Button::new("Import device…"))
                                        .clicked()
                                    {
                                        saved_action = Some(SavedAction::Import);
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui
                                        .add_enabled(!target.blocked, Button::new("Move to Trash…"))
                                        .clicked()
                                    {
                                        saved_action =
                                            Some(SavedAction::ConfirmTrash((*entry).clone()));
                                        ui.close();
                                    }
                                });
                                if !add || target.blocked {
                                    return;
                                }
                                if stage == DeviceKind::Instrument {
                                    if let Some(payload) = saved.drag(entry, target.session.stamp())
                                    {
                                        device_drop::Source::SavedInstrument(payload).queue(
                                            ui.ctx(),
                                            target.session.stamp(),
                                            device_drop::Target::instrument_activation(
                                                target,
                                                double_click == Some(true),
                                            ),
                                        );
                                        self.notice = None;
                                    }
                                } else {
                                    match saved.activate(
                                        target.session,
                                        target.selected_track.filter(|_| !target.master_selected),
                                        entry,
                                    ) {
                                        Ok(command) => {
                                            commands.push(command);
                                            self.notice = None;
                                        }
                                        Err(error) => self.notice = Some(error),
                                    }
                                }
                            });
                        }
                    });
                    project_focus(ui, header.header_response);
                }
            });
        results::count(
            ui,
            count_rect,
            builtin + plugins + preset_rows + patches,
            "Matching devices and presets",
        );
        let plugin_label = if plugins == 1 { "plug-in" } else { "plug-ins" };
        status.label(theme::secondary(format!(
            "{builtin} built-in · {plugins} {plugin_label}"
        )));
        let trash_action = self.show_trash(ui.ctx(), saved, target.blocked);
        (changed, commands, trash_action.or(saved_action))
    }

    /// Clears a picked "Other" on every device tab once no enabled device is left under it.
    pub(super) fn drop_empty_category(&mut self, target: &BrowserTarget<'_>) {
        let stages = [DeviceKind::Instrument, DeviceKind::Audio, DeviceKind::Midi];
        for (page, stage) in self.pages.iter_mut().zip(stages) {
            if page.category == Some(OTHER)
                && !offers_other(
                    &catalog(stage, target.plugins, &self.unreviewed),
                    target.plugin_visibility,
                )
            {
                page.category = None;
            }
        }
    }

    /// Applies what the view menu of any browser tab opened or switched off.
    pub(super) fn finish_view_menu(
        &mut self,
        ctx: &egui::Context,
        options: &mut Preferences,
    ) -> bool {
        if !options.category_chips {
            for page in &mut self.pages {
                page.category = None;
            }
        }
        let changed = self.tag_editor.show(ctx, &mut options.tags);
        if changed {
            self.filter.retain_known(&options.tags);
        }
        changed
    }

    pub(super) fn confirm_trash(&mut self, entry: SavedEntry) {
        self.confirm_trash = Some(entry);
    }

    pub(super) fn open_trash(&mut self, page: TrashPage) {
        self.trash_page = Some(page);
    }

    fn show_trash(
        &mut self,
        ctx: &egui::Context,
        library: &SavedLibrary,
        blocked: bool,
    ) -> Option<SavedAction> {
        if blocked {
            self.confirm_trash = None;
            self.trash_page = None;
            return None;
        }
        if let Some(entry) = &self.confirm_trash {
            let modal = egui::Modal::new("confirm-saved-device-trash".into()).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.heading("Move saved device to Trash?");
                ui.label(&entry.name);
                ui.label("Restore devices from Library Trash in the device browser’s view options.");
                show_trash_path(ui, library);
                let (cancel, confirm) = ui.horizontal_wrapped(|ui| {
                    let cancel = ui.button("Cancel");
                    let cancel = project_focus(ui, cancel).clicked();
                    let confirm = ui.button("Move to Library Trash");
                    (cancel, project_focus(ui, confirm).clicked())
                }).inner;
                let system = if super::system_trash::SUPPORTED {
                    ui.separator();
                    ui.label("System Trash can be emptied outside NDMS. Restore there first, then restore from Library Trash.");
                    let button = ui.button("Move to System Trash");
                    project_focus(ui, button).clicked()
                } else {
                    false
                };
                (cancel, confirm, system)
            });
            let (cancel, confirm, system) = modal.inner;
            if confirm {
                return self.confirm_trash.take().map(SavedAction::Trash);
            }
            if system {
                return self.confirm_trash.take().map(SavedAction::SystemTrash);
            }
            if cancel || modal.should_close() {
                self.confirm_trash = None;
            }
        } else if let Some(page) = &self.trash_page {
            let modal = egui::Modal::new("saved-device-trash".into()).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.heading("Library Trash");
                show_trash_path(ui, library);
                if page.entries.is_empty() {
                    ui.label(if page.later || page.next.is_some() {
                        "No restorable devices on this page."
                    } else {
                        "No restorable devices in Library Trash."
                    });
                }
                let restore = egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let mut restore = None;
                        for entry in &page.entries {
                            let label = format!("Restore {}", entry.name);
                            let response = ui.push_id(entry.key(), |ui| ui.button(label)).inner;
                            if project_focus(ui, response).clicked() {
                                restore = Some(entry.clone());
                            }
                        }
                        restore
                    })
                    .inner;
                let (close, page_action) = ui
                    .horizontal_wrapped(|ui| {
                        let mut action = None;
                        if page.later {
                            let first = ui.button("First page");
                            if project_focus(ui, first).clicked() {
                                action = Some(SavedAction::OpenTrash(None));
                            }
                        }
                        if let Some(next) = &page.next {
                            let next_button = ui.button("Next page");
                            if project_focus(ui, next_button).clicked() {
                                action = Some(SavedAction::OpenTrash(Some(next.clone())));
                            }
                        }
                        let close = ui.button("Close");
                        (project_focus(ui, close).clicked(), action)
                    })
                    .inner;
                (close, restore.map(SavedAction::Restore).or(page_action))
            });
            if modal.inner.0
                || modal.should_close()
                || matches!(modal.inner.1, Some(SavedAction::Restore(_)))
            {
                self.trash_page = None;
            }
            return modal.inner.1;
        }
        None
    }

    pub(super) fn clear_notice(&mut self) {
        self.notice = None;
        self.last_row_click = None;
        self.confirm_trash = None;
        self.trash_page = None;
    }
}

fn repeated_click(
    response: &egui::Response,
    now: f64,
    previous: Option<(egui::Id, f64)>,
    pending: &mut Option<(egui::Id, f64)>,
) -> bool {
    let delay = response
        .ctx
        .options(|options| options.input_options.max_double_click_delay);
    let same_row = previous.is_some_and(|(id, then)| id == response.id && now - then < delay);
    *pending = (!same_row).then_some((response.id, now));
    same_row
}

fn device_row(
    ui: &mut Ui,
    stage: DeviceKind,
    row: &Row,
    options: &Preferences,
    width: f32,
) -> egui::Response {
    let name = if options.favorites.contains(&row.key) {
        format!("★ {}", row.name)
    } else {
        row.name.clone()
    };
    let detail = known_vendor(row.vendor.as_deref()).map_or_else(
        || row.detail.to_owned(),
        |vendor| format!("{} · {vendor}", row.detail),
    );
    let (detail, tag) = if row.unreviewed {
        (format!("{detail} · {REVIEW_REQUIRED}"), REVIEW_REQUIRED)
    } else {
        (detail, row.detail)
    };
    let width = width.max(0.0);
    let mut title = RichText::new(&name).size(13.0);
    if row.unreviewed {
        title = title.color(theme::MUTED);
    }
    let mut button = Button::new(title)
        .sense(egui::Sense::click_and_drag())
        .truncate();
    let assigned = options.tags.assigned_tags(&row.key);
    let font = theme::readable(11.0);
    let name_width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(name.clone(), theme::readable(13.0), theme::INK)
            .size()
            .x
    });
    let available =
        width - name_width - 2.0 * (ui.spacing().button_padding.x + ui.spacing().item_spacing.x);
    let mut marks = egui::text::LayoutJob::default();
    for (_, color) in assigned.take(3) {
        marks.append("●", 3.0, egui::TextFormat::simple(font.clone(), color));
    }
    let marks_width = if marks.text.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|fonts| fonts.layout_job(marks.clone()).size().x)
    };
    if marks_width > available {
        marks = Default::default();
    }
    if options.type_tags {
        let tag = ui.fonts_mut(|fonts| {
            [&detail[..], tag].into_iter().find(|tag| {
                let label = fonts.layout_no_wrap((*tag).into(), font.clone(), theme::MUTED);
                available
                    >= label.size().x
                        + if marks.text.is_empty() {
                            0.0
                        } else {
                            marks_width + 4.0
                        }
            })
        });
        if let Some(tag) = tag {
            if marks.text.is_empty() {
                button = button.right_text(theme::secondary(tag).size(11.0));
            } else {
                marks.append(tag, 4.0, egui::TextFormat::simple(font, theme::MUTED));
            }
        }
    }
    if !marks.text.is_empty() {
        button = button.right_text(marks);
    }
    let (action, hint) = match (stage, row.unreviewed) {
        (DeviceKind::Instrument, false) => {
            ("Double-click to add", "Drag to a track or device chain")
        }
        (_, false) => ("Add", "Drag to a track or device chain"),
        (DeviceKind::Instrument, true) => ("Double-click to review", REVIEW_HINT),
        (_, true) => ("Review", REVIEW_HINT),
    };
    let response = ui
        .add_sized([width, 20.0], button)
        .on_hover_text(format!("{action} {} · {detail}\n{hint}", row.name));
    if stage == DeviceKind::Instrument {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(detail.as_str());
        });
    }
    project_focus(ui, response)
}

fn row_menu(ui: &mut Ui, key: &str, options: &mut Preferences, editor: &mut tags::Editor) -> bool {
    let favorite = options.favorites.contains(key);
    let mut changed = false;
    if ui
        .button(if favorite {
            "Remove from Favorites"
        } else {
            "Add to Favorites"
        })
        .clicked()
    {
        if favorite {
            options.favorites.remove(key);
        } else {
            options.favorites.insert(key.to_owned());
        }
        changed = true;
        ui.close();
    }
    ui.separator();
    changed | options.tags.assignment_menu(ui, key, editor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    #[test]
    fn plugin_format_selection_keeps_exact_ids_and_ambiguous_groups_visible() {
        let preferred = PluginId::Vst3([1; 16]);
        let alternate = PluginId::Vst2(2);
        let apple = PluginId::AppleLowPass;
        let ambiguous = [
            PluginId::Vst2(3),
            PluginId::Vst3([4; 16]),
            PluginId::Vst3([5; 16]),
        ];
        let unknown = [PluginId::Vst2(6), PluginId::Vst3([7; 16])];
        let unrelated = PluginId::Vst2(8);
        let items = [
            (preferred, "Gain Fixture", Some("APPLE ")),
            (alternate, "gain fixture", Some("Apple")),
            (apple, " Gain Fixture ", Some("Apple")),
            (ambiguous[0], "Ambiguous Fixture", Some("Maker")),
            (ambiguous[1], "Ambiguous Fixture", Some("Maker")),
            (ambiguous[2], "Ambiguous Fixture", Some("Maker")),
            (unknown[0], "Unknown Fixture", None),
            (unknown[1], "Unknown Fixture", Some("?")),
            (unrelated, "Gain Fixture", Some("Different Maker")),
        ];
        let descriptors: Vec<_> = items
            .iter()
            .map(|(id, name, vendor)| PluginDescriptor {
                sidechain: None,
                id: *id,
                instrument: false,
                name: (*name).into(),
                vendor: vendor.map(str::to_owned),
                category: None,
                version: 1,
            })
            .collect();
        let options = Preferences::default();
        let results = |page: &Page, terms: &[&str]| {
            let mut rows = catalog(DeviceKind::Audio, &descriptors, &[]);
            visible_rows(
                &mut rows,
                DeviceKind::Audio,
                page,
                &tags::Filter::All,
                &options,
                terms,
                &Visibility::default(),
            );
            rows
        };
        let ids = |page: &Page, terms: &[&str]| {
            results(page, terms)
                .into_iter()
                .filter_map(|row| match row.source {
                    Source::Plugin(id) => Some(id.to_string()),
                    Source::Builtin(_) => None,
                })
                .collect::<BTreeSet<_>>()
        };
        let expected =
            |ids: &[PluginId]| ids.iter().map(ToString::to_string).collect::<BTreeSet<_>>();

        let mut page = Page::default();
        assert_eq!(
            ids(&page, &["gain", "fixture"]),
            expected(&[preferred, unrelated])
        );
        assert_eq!(ids(&page, &["ambiguous"]), expected(&ambiguous));
        assert_eq!(ids(&page, &["unknown"]), expected(&unknown));
        page.plugins.priority.swap(0, 2);
        assert_eq!(
            ids(&page, &["gain", "fixture"]),
            expected(&[apple, unrelated])
        );
        page.plugins.show_alternates = true;
        assert_eq!(
            ids(&page, &["gain", "fixture"]),
            expected(&[apple, alternate, preferred, unrelated])
        );
        page.plugins.show_alternates = false;
        page.plugins.format = Some(Format::Vst2);
        page.plugins.vendor = Some("apple".into());
        assert_eq!(ids(&page, &["gain", "fixture"]), expected(&[alternate]));

        let rows = results(&page, &["gain", "fixture"]);
        let [row] = rows.as_slice() else {
            panic!("Expected the selected VST2 row");
        };
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Format fixture".into(),
                }],
            )
            .unwrap();
        let stage = DeviceKind::Audio;
        let destination = Destination::new(&session, session.track_id(0), stage).unwrap();
        let command = destination.command(&session, stage, row).unwrap();
        session.apply_manual(session.stamp(), &[command]).unwrap();
        let device = &session.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["pluginId"], alternate.to_string());
        assert_eq!(device["bypassed"], true);
    }
}
