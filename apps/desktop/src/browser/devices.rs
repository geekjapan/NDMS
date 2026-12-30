// SPDX-License-Identifier: AGPL-3.0-only
// Browser categories and duplicate matching adapted from Nota DeviceCategories.cs
// and PluginAvailability.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, AtomExt as _, Button, RichText, Ui};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};

use super::{
    BrowserTarget,
    audition::{
        DevicePreview,
        rows::{Item, Rows},
    },
    device_drop, factory_presets,
    library::normalize,
    mosaic_packs::{MOSAIC, Packs},
    results, tags,
};
use crate::custom_devices::export::{Confirmation, Destination as ExportDestination};
use crate::custom_devices::library::{Entry as SavedEntry, Library as SavedLibrary, TrashPage};
use crate::devices_editor::{available_devices, device_name, stage_values};
use crate::settings::Translation;
use crate::settings::plugin_visibility::{Format, Visibility, duplicate_key, known_vendor};
use crate::theme;
use crate::workspace_ui::{project_focus, rows_rest};

const OTHER: &str = "Other";
const UNKNOWN_VENDOR: &str = "Unknown vendor";
const CUSTOM_EFFECT: &str = "Custom effect";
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
    Export(SavedEntry, ExportDestination),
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
    /// The next frame puts the keyboard in the search with its text selected.
    pub(super) focus_search: bool,
    pages: [Page; 3],
    last_instrument: Option<(u64, TrackId)>,
    filter: tags::Filter,
    notice: Option<String>,
    pub(super) tag_editor: tags::Editor,
    confirm_trash: Option<SavedEntry>,
    export: Option<Confirmation<SavedEntry>>,
    trash_page: Option<TrashPage>,
    /// Plug-ins from earlier scans. They are listed, but nothing here can add or load them.
    pub(super) unreviewed: Vec<PluginDescriptor>,
    pub(super) review: Option<PluginId>,
    pub(super) packs: Packs,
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
            // The same plug-in is often installed in two formats. Nota lists both, format
            // first in the tag (BrowserViewModel.cs:499-503); its settings hide one of them.
            show_alternates: true,
            priority: Format::DEFAULT_PRIORITY,
        }
    }
}

impl PluginView {
    fn filters(&mut self, ui: &mut Ui, rows: &[Row], visibility: &Visibility) {
        let tr = &Translation::shared(ui.ctx());
        let mut formats = BTreeSet::new();
        let mut vendors = BTreeMap::new();
        for row in rows.iter().filter(|row| row.enabled(visibility)) {
            formats.extend(row.format());
            if let (Some(label), Some(title)) = (row.vendor_label(), row.vendor_title(tr)) {
                vendors.insert(normalize(label), title);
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
                tr.text("Plug-in filters (active)")
            } else {
                tr.text("Plug-in filters")
            };
            let menu = ui.menu_button(filters, |ui| {
                ui.label(tr.text("Format"));
                ui.selectable_value(&mut self.format, None, tr.text("All formats"));
                for format in formats {
                    ui.selectable_value(&mut self.format, Some(format), format.label());
                }
                ui.separator();
                ui.label(tr.text("Vendor"));
                ui.selectable_value(&mut self.vendor, None, tr.text("All vendors"));
                for (key, label) in vendors {
                    ui.selectable_value(&mut self.vendor, Some(key), label);
                }
            });
            project_focus(ui, menu.response);
            let menu = ui.menu_button(tr.text("Plug-in view"), |ui| {
                ui.checkbox(
                    &mut self.group_by_vendor,
                    tr.text("Group plug-ins by vendor"),
                );
                ui.checkbox(&mut self.show_alternates, tr.text("Show alternate formats"));
                ui.menu_button(tr.text("Format priority"), |ui| {
                    for (index, format) in self.priority.into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}. {}", index + 1, format.label()));
                            if ui
                                .add_enabled(
                                    index > 0,
                                    Button::new(tr.format("Move {0} up", &[format.label()])),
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
    pub(super) tags: tags::Library,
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
    /// The category and type as the chosen language writes them, for the search.
    translated: String,
    /// The search finds a preset of an installed sample pack under this row.
    pack_hit: bool,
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
            .then(|| known_vendor(self.vendor.as_deref()).unwrap_or(UNKNOWN_VENDOR))
    }

    /// The vendor on screen. A maker's own name is never translated.
    fn vendor_title<'a>(&'a self, tr: &'a Translation) -> Option<&'a str> {
        self.plugin().then(|| {
            known_vendor(self.vendor.as_deref()).unwrap_or_else(|| tr.text(UNKNOWN_VENDOR))
        })
    }

    fn duplicate_key(&self) -> Option<(String, String)> {
        self.plugin().then_some(())?;
        duplicate_key(&self.name, self.vendor.as_deref())
    }

    fn is_mosaic(&self, stage: DeviceKind) -> bool {
        stage == DeviceKind::Instrument && matches!(self.source, Source::Builtin(MOSAIC))
    }

    fn factory(&self, stage: DeviceKind) -> Option<&'static factory_presets::DevicePresets> {
        match self.source {
            Source::Builtin(kind) => factory_presets::for_device(stage, kind),
            Source::Plugin(_) => None,
        }
    }

    fn matches_query(&self, options: &Preferences, query: &[&str]) -> bool {
        let query_text = normalize(&format!(
            "{} {} {} {} {} {}",
            self.name,
            self.category,
            self.detail,
            self.translated,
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
                || self.pack_hit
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

fn key_prefix(stage: DeviceKind) -> &'static str {
    match stage {
        DeviceKind::Instrument => "instrument",
        DeviceKind::Audio => "audio",
        DeviceKind::Midi => "midi",
    }
}

/// The key that favorites and tags of a device are saved under.
pub(crate) fn device_key(
    stage: DeviceKind,
    builtin: i32,
    plugin: Option<PluginId>,
) -> Option<String> {
    if let Some(id) = plugin {
        return Some(format!("plugin:{id}"));
    }
    let slug = match (stage, builtin) {
        (DeviceKind::Instrument, 19) => "external-midi",
        _ => crate::devices_editor::registered_slug(stage, builtin)?,
    };
    Some(format!("{}:{slug}", key_prefix(stage)))
}

impl Preferences {
    /// Each device with a favorite star or tags: its key, the star and the tag titles.
    pub(super) fn marks(&self) -> impl Iterator<Item = (&str, bool, Vec<&str>)> {
        let keys: BTreeSet<&str> = self
            .favorites
            .iter()
            .map(String::as_str)
            .chain(self.tags.tagged())
            .collect();
        keys.into_iter().map(|key| {
            let titles = self.tags.assigned_tags(key).map(|(title, _)| title);
            (key, self.favorites.contains(key), titles.collect())
        })
    }

    #[cfg(test)]
    pub(super) fn mark_fixture(&mut self, favorite: &str, tagged: &str, title: &str) {
        self.favorites.insert(favorite.into());
        self.tags.tag_fixture(tagged, title);
    }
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
    let prefix = key_prefix(stage);
    let categories = match stage {
        DeviceKind::Instrument => INSTRUMENTS,
        DeviceKind::Audio => AUDIO,
        DeviceKind::Midi => MIDI,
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
                "custom-instrument" => ("Custom instrument".into(), "Nota"),
                "custom-audio-effect" => ("Custom audio effect".into(), "Nota"),
                "custom-midi-effect" => ("Custom MIDI effect".into(), "Nota"),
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
                pack_hit: false,
                translated: String::new(),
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
            pack_hit: false,
            translated: String::new(),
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

impl super::BrowserState {
    pub(crate) fn remember_instrument(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        commands: &[Command],
    ) {
        // An instrument dropped into a rack can resolve to a chain edit on the same track.
        if commands.iter().any(|command| {
            matches!(
                command,
                Command::CreateReservedInstrumentTrack { .. }
                    | Command::ReplaceBuiltinInstrument { .. }
                    | Command::InsertDevice {
                        kind: DeviceKind::Instrument,
                        ..
                    }
                    | Command::InsertCustomDevice {
                        kind: DeviceKind::Instrument,
                        ..
                    }
                    | Command::InsertNamedHostedPlugin { index: None, .. }
                    | Command::ApplyHostedPreset {
                        index: None,
                        existing: None,
                        ..
                    }
            )
        }) {
            self.remember_instrument_track(session.stamp(), track);
        }
    }

    pub(crate) fn remember_instrument_track(&mut self, stamp: ndms_session::Stamp, track: TrackId) {
        self.devices.last_instrument = Some((stamp.generation, track));
    }

    #[cfg(test)]
    pub(crate) fn last_instrument(&self) -> Option<(u64, TrackId)> {
        self.devices.last_instrument
    }
}

/// The menu beside the search box of every browser tab. `extra` adds the tab's own actions.
pub(super) fn view_menu(
    ui: &mut Ui,
    options: &mut Preferences,
    editor: &mut tags::Editor,
    extra: impl FnOnce(&mut Ui),
) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let mut changed = false;
    let response = ui
        .menu_button("⋮", |ui| {
            for (option, label) in [
                (&mut options.type_tags, "Show type tags"),
                (&mut options.category_chips, "Show categories"),
                (&mut options.group_by_source, "Group by source"),
                (&mut options.favorites_first, "Favorites first"),
            ] {
                changed |= ui.checkbox(option, tr.text(label)).changed();
            }
            ui.separator();
            extra(ui);
            if ui.button(tr.text("Edit Tags")).clicked() {
                editor.open = true;
                ui.close();
            }
        })
        .response;
    project_focus(ui, response).widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            tr.text("Browser view options"),
        )
    });
    changed
}

fn effect_destination(
    session: &ProjectSession,
    track: Option<TrackId>,
    stage: DeviceKind,
) -> Result<(TrackId, usize), &'static str> {
    let track = track.ok_or("Select an instrument track.")?;
    let node =
        device_drop::unfrozen_track_node(session, track).ok_or("Select an unfrozen track.")?;
    if stage == DeviceKind::Midi && node["type"] != 1 {
        return Err("Select an instrument track.");
    }
    Ok((track, stage_values(node, stage).len()))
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
        let tr = &Translation::shared(ui.ctx());
        let mut saved_action = None;
        let (page, categories, title) = match stage {
            DeviceKind::Instrument => (&mut self.pages[0], INSTRUMENTS, "Instruments"),
            DeviceKind::Audio => (&mut self.pages[1], AUDIO, "Audio Effects"),
            DeviceKind::Midi => (&mut self.pages[2], MIDI, "MIDI Effects"),
        };
        let mut changed = false;
        let mut commands = Vec::new();
        let mut rows = catalog(stage, target.plugins, &self.unreviewed);
        for row in &mut rows {
            row.translated = [category_text(tr, row.category), type_text(tr, row.detail)].join(" ");
        }
        if ui.available_height() < 360.0 {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
        }
        let title_label = ui.label(theme::strong(tr.text(title), 15.0));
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
                        .add_enabled(!target.blocked, Button::new(tr.text("Import device…")))
                        .clicked()
                    {
                        saved_action = Some(SavedAction::Import);
                        ui.close();
                    }
                    if ui.button(tr.text("Refresh device library")).clicked() {
                        saved_action = Some(SavedAction::Refresh);
                        ui.close();
                    }
                    if ui
                        .add_enabled(!target.blocked, Button::new(tr.text("Open Library Trash…")))
                        .clicked()
                    {
                        saved_action = Some(SavedAction::OpenTrash(None));
                        ui.close();
                    }
                    ui.separator();
                });
            },
        );
        if std::mem::take(&mut self.focus_search) {
            results::focus_all(ui, &search, &self.query);
        }
        search
            .labelled_by(title_label.id)
            .on_hover_text(tr.text("Search devices by name, category, format, vendor, or tag"));
        if stage != DeviceKind::Midi {
            page.plugins.filters(ui, &rows, target.plugin_visibility);
        }
        if options.category_chips {
            let has_other = offers_other(&rows, target.plugin_visibility);
            ui.push_id("device-category-chips", |ui| {
                ui.horizontal_wrapped(|ui| {
                    for category in categories
                        .iter()
                        .map(|(name, _)| *name)
                        .chain(has_other.then_some(OTHER))
                    {
                        let chip = ui.selectable_label(
                            page.category == Some(category),
                            category_text(tr, category),
                        );
                        if project_focus(ui, chip).clicked() {
                            page.category = (page.category != Some(category)).then_some(category);
                        }
                    }
                });
            });
        } else {
            page.category = None;
        }

        self.filter.show(ui, &options.tags);

        if let Some(recovery) = saved.recovery() {
            ui.label(tr.text("Library over capacity. Move saved patches to Library Trash. If unrecognized files are taking up space, inspect the library folder, move those files aside, then refresh the device library."));
            let library_path = saved.path().and_then(|path| path.to_str());
            if let Some(path) = library_path {
                ui.add(egui::Label::new(theme::secondary(path)).truncate())
                    .on_hover_text(path);
            } else {
                ui.label(tr.text(
                    "The library folder is scripting/devices/library under the NDMS data folder.",
                ));
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(path) = library_path {
                    let copy = ui.button(tr.text("Copy library folder path"));
                    if project_focus(ui, copy).clicked() {
                        ui.ctx().copy_text(path.to_owned());
                    }
                }
                if recovery.first {
                    let first =
                        ui.add_enabled(!target.blocked, Button::new(tr.text("First library page")));
                    if project_focus(ui, first).clicked() {
                        saved_action = Some(SavedAction::LibraryPage(None));
                    }
                }
                if let Some(next) = &recovery.next {
                    let next_button =
                        ui.add_enabled(!target.blocked, Button::new(tr.text("Next library page")));
                    if project_focus(ui, next_button).clicked() {
                        saved_action = Some(SavedAction::LibraryPage(Some(next.clone())));
                    }
                }
            });
        }

        let query = normalize(&self.query);
        let terms: Vec<_> = query.split_whitespace().collect();
        if let Some(mosaic) = rows.iter_mut().find(|row| row.is_mosaic(stage)) {
            mosaic.pack_hit = self.packs.matches(&terms);
        }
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
                page.category.is_none_or(|category| category == OTHER)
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
        self.last_instrument = self.last_instrument.filter(|&(generation, track)| {
            generation == target.session.stamp().generation
                && target.session.track_index(track).is_some()
        });
        let effect_track = target
            .selected_track
            .or(self.last_instrument.map(|(_, track)| track))
            .filter(|_| !target.master_selected);
        let new_audio = !target.blocked
            && !target.master_selected
            && stage == DeviceKind::Audio
            && effect_track.is_none();
        let destination = if target.blocked {
            Err("Device editing is unavailable during the current operation.")
        } else {
            effect_destination(target.session, effect_track, stage)
        };
        if new_audio {
            ui.label(theme::secondary(
                tr.text("Activate an effect to add it on a new audio track."),
            ));
        } else if target.master_selected && stage == DeviceKind::Audio && !target.blocked {
            ui.label(theme::secondary(
                tr.text("Activate a built-in effect to add it to Master."),
            ));
        } else if stage != DeviceKind::Instrument || target.blocked {
            if let Err(reason) = destination {
                ui.label(theme::secondary(tr.text(reason)));
            }
        } else if matches!(
            device_drop::Target::instrument_activation(target, false),
            device_drop::Target::NewTrack { .. }
        ) {
            ui.label(theme::secondary(
                tr.text("Activate an instrument to add it on a new track."),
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
                let rest = rows_rest(ui);
                let mut show_row = |ui: &mut Ui, row: &Row| {
                    if rest && row.plugin() {
                        let size = egui::vec2(ui.available_width(), ROW_HEIGHT);
                        if !ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size)) {
                            // It counts as one widget, so the ids of the other rows stay.
                            ui.allocate_space(size);
                            return;
                        }
                    }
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
                            if let Some(modifiers) = preview_rows
                                .activation(&response)
                                .filter(|_| row.enabled(target.plugin_visibility))
                            {
                                self.notice = None;
                                if let Source::Plugin(id) = row.source
                                    && row.unreviewed
                                {
                                    self.review = (!target.blocked).then_some(id);
                                } else if stage == DeviceKind::Instrument && !target.blocked {
                                    row.drag_source(stage).queue(
                                        ui.ctx(),
                                        target.session.stamp(),
                                        device_drop::Target::instrument_activation(
                                            target,
                                            modifiers.alt,
                                        ),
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
                                } else if new_audio {
                                    row.drag_source(stage).queue(
                                        ui.ctx(),
                                        target.session.stamp(),
                                        device_drop::Target::NewAudioTrack,
                                    );
                                } else if let Ok((track, index)) = destination {
                                    match row.drag_source(stage).insert(
                                        target.session,
                                        track,
                                        index,
                                    ) {
                                        Ok(command) => commands.push(command),
                                        Err(error) => self.notice = Some(error),
                                    }
                                }
                            }
                            response.context_menu(|ui| {
                                let kind = match stage {
                                    DeviceKind::Instrument => "Instrument",
                                    DeviceKind::Audio => "Audio effect",
                                    DeviceKind::Midi => "MIDI effect",
                                };
                                super::results::menu_header(ui, &row.name, kind);
                                changed |= row_menu(ui, &row.key, options, &mut self.tag_editor);
                            });
                        };
                        if let Some(presets) = row.factory(stage) {
                            if presets.device_row(ui, &row.name, !terms.is_empty(), show_device) {
                                preset_rows += presets.show(ui, device_terms, target, preview_rows);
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
                                if row.is_mosaic(stage) {
                                    preset_rows +=
                                        self.packs.show(ui, device_terms, target, preview_rows);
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
                            ui.label(theme::strong(
                                vendor_rows[0].vendor_title(tr).unwrap(),
                                12.0,
                            ));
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
                            let label = format!("{} ({})", tr.text(source), section.len());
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
                        format!("{} ({})", tr.text("Patch"), saved_rows.len()),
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
                                    .on_hover_text(format!(
                                        "{} · {}",
                                        tr.text("Double-click to add"),
                                        entry.name
                                    ));
                                let row = project_focus(ui, row);
                                let stamp = target.session.stamp();
                                if !target.blocked
                                    && row.drag_started()
                                    && let Some(drag) = saved.drag(entry, stamp)
                                {
                                    device_drop::Source::Saved(drag).start(&row, stamp);
                                }
                                preview_rows.record(
                                    &row,
                                    Item::Unavailable("This device has no self-contained preview."),
                                    false,
                                );
                                let activation = preview_rows.activation(&row);
                                let mut add = activation.is_some();
                                row.context_menu(|ui| {
                                    super::results::menu_header(ui, &entry.name, "Custom device");
                                    changed |= row_menu(ui, &key, options, &mut self.tag_editor);
                                    ui.separator();
                                    if ui
                                        .add_enabled(
                                            !target.blocked,
                                            Button::new(tr.text("Add device")),
                                        )
                                        .clicked()
                                    {
                                        add = true;
                                        ui.close();
                                    }
                                    if ui.button(tr.text("Export…")).clicked() {
                                        if let Some(path) = crate::files::choose_destination(
                                            tr.text("Export saved device"),
                                            tr.text("Custom device"),
                                            "notadevice",
                                            None,
                                        ) && let Some((path, entry)) = Confirmation::select(
                                            &mut self.export,
                                            path,
                                            (*entry).clone(),
                                        ) {
                                            saved_action = Some(SavedAction::Export(entry, path));
                                        }
                                        ui.close();
                                    }
                                    if ui
                                        .add_enabled(
                                            !target.blocked,
                                            Button::new(tr.text("Import device…")),
                                        )
                                        .clicked()
                                    {
                                        saved_action = Some(SavedAction::Import);
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui
                                        .add_enabled(
                                            !target.blocked,
                                            Button::new(tr.text("Move to Trash…")),
                                        )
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
                                self.notice = None;
                                let to = if stage == DeviceKind::Instrument {
                                    device_drop::Target::instrument_activation(
                                        target,
                                        activation.is_some_and(|modifiers| modifiers.alt),
                                    )
                                } else if stage == DeviceKind::Audio && target.master_selected {
                                    device_drop::Target::Master
                                } else if new_audio {
                                    device_drop::Target::NewAudioTrack
                                } else {
                                    match destination {
                                        Ok((track, _)) => device_drop::Target::track(track),
                                        Err(error) => {
                                            self.notice = Some(error.into());
                                            return;
                                        }
                                    }
                                };
                                if let Some(drag) = saved.drag(entry, stamp) {
                                    device_drop::Source::Saved(drag).queue(ui.ctx(), stamp, to);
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
        let plugins = tr.count("{0} plug-ins", "{0} plug-in", plugins);
        status.label(theme::secondary(
            tr.format("{0} built-in · {1}", &[&builtin.to_string(), &plugins]),
        ));
        if let Some((path, entry)) = Confirmation::show(&mut self.export, ui) {
            saved_action = Some(SavedAction::Export(entry, path));
        }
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
        let tr = &Translation::shared(ctx);
        if blocked {
            self.confirm_trash = None;
            self.trash_page = None;
            return None;
        }
        if let Some(entry) = &self.confirm_trash {
            let modal = egui::Modal::new("confirm-saved-device-trash".into()).show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.heading(tr.text("Move saved device to Trash?"));
                ui.label(&entry.name);
                ui.label(tr.text("Restore devices from Library Trash in the device browser’s view options."));
                show_trash_path(ui, library);
                let (cancel, confirm) = ui.horizontal_wrapped(|ui| {
                    let cancel = ui.button(tr.text("Cancel"));
                    let cancel = project_focus(ui, cancel).clicked();
                    let confirm = ui.button(tr.text("Move to Library Trash"));
                    (cancel, project_focus(ui, confirm).clicked())
                }).inner;
                let system = if super::system_trash::SUPPORTED {
                    ui.separator();
                    ui.label(tr.text("System Trash can be emptied outside NDMS. Restore there first, then restore from Library Trash."));
                    let button = ui.button(tr.text("Move to System Trash"));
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
                ui.heading(tr.text("Library Trash"));
                show_trash_path(ui, library);
                if page.entries.is_empty() {
                    ui.label(if page.later || page.next.is_some() {
                        tr.text("No restorable devices on this page.")
                    } else {
                        tr.text("No restorable devices in Library Trash.")
                    });
                }
                let restore = egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let mut restore = None;
                        for entry in &page.entries {
                            let label = tr.format("Restore {0}", &[&entry.name]);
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
                            let first = ui.button(tr.text("First page"));
                            if project_focus(ui, first).clicked() {
                                action = Some(SavedAction::OpenTrash(None));
                            }
                        }
                        if let Some(next) = &page.next {
                            let next_button = ui.button(tr.text("Next page"));
                            if project_focus(ui, next_button).clicked() {
                                action = Some(SavedAction::OpenTrash(Some(next.clone())));
                            }
                        }
                        let close = ui.button(tr.text("Close"));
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
        self.confirm_trash = None;
        self.trash_page = None;
    }
}

const ROW_HEIGHT: f32 = 20.0;

fn device_row(
    ui: &mut Ui,
    stage: DeviceKind,
    row: &Row,
    options: &Preferences,
    width: f32,
) -> egui::Response {
    let tr = &Translation::shared(ui.ctx());
    let review = tr.text(REVIEW_REQUIRED);
    let kind = capital(type_text(tr, row.detail));
    let name = if options.favorites.contains(&row.key) {
        format!("★ {}", row.name)
    } else {
        row.name.clone()
    };
    let detail = known_vendor(row.vendor.as_deref())
        .map_or_else(|| kind.clone(), |vendor| format!("{kind} · {vendor}"));
    let detail = if row.unreviewed {
        format!("{detail} · {review}")
    } else {
        detail
    };
    let size = egui::vec2(width.max(0.0), ROW_HEIGHT);
    if !ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size)) {
        // Like the virtual list of Nota, a row outside the view costs no text layout. It still
        // takes the focus, so that the keys and a screen reader reach every row. It is placed as
        // the button below is, so its id, and with it the focus, stays when it comes into view.
        let sense = egui::Sense::click_and_drag();
        let response = ui.add_sized(size, |ui: &mut Ui| ui.allocate_response(size, sense));
        response.widget_info(|| {
            // The words that the row shows in the view.
            let label = match stage {
                DeviceKind::Audio | DeviceKind::Midi if options.type_tags => {
                    format!("{name} {detail}")
                }
                _ => name.clone(),
            };
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
        });
        return project_focus(ui, response);
    }
    let width = size.x;
    let mut title = RichText::new(&name).size(13.0);
    if row.unreviewed {
        title = title.color(theme::role("TextMuted"));
    }
    let name_width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(name.clone(), theme::readable(13.0), theme::INK)
            .size()
            .x
    });
    let gap = ui.spacing().icon_spacing;
    let mut room = width - name_width - 2.0 * (ui.spacing().button_padding.x + gap);
    let mut marks = egui::text::LayoutJob::default();
    for (_, color) in options.tags.assigned_tags(&row.key).take(3) {
        let format = egui::TextFormat::simple(theme::readable(11.0), color);
        marks.append("●", 3.0, format);
    }
    let mut atoms = egui::Atoms::default();
    if !marks.text.is_empty() {
        let marks = ui.fonts_mut(|fonts| fonts.layout_job(marks));
        room -= marks.size().x + gap;
        atoms.push_right(marks);
    }
    if options.type_tags {
        let tag = |text: &str| {
            // NotaTheme.axaml:1505.
            let text = theme::secondary(text).color(theme::role("TextTertiary"));
            results::type_tag(ui, text.size(11.0), room)
        };
        // A plug-in from an earlier scan keeps its warning longer than its format and vendor.
        let tag = tag(&detail)
            .filter(|tag| !row.unreviewed || !tag.elided)
            .or_else(|| row.unreviewed.then(|| tag(review)).flatten());
        if let Some(tag) = tag {
            atoms.push_right(tag);
        }
    }
    atoms.push_left(title.atom_grow(!atoms.is_empty()));
    let button = Button::new(atoms)
        .sense(egui::Sense::click_and_drag())
        .truncate();
    let (action, hint) = if row.unreviewed {
        ("Double-click to review", REVIEW_HINT)
    } else {
        ("Double-click to add", "Drag to a track or device chain")
    };
    let response = ui.add_sized(size, button).on_hover_text(format!(
        "{} {} · {detail}\n{}",
        tr.text(action),
        row.name,
        tr.text(hint)
    ));
    if stage == DeviceKind::Instrument {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(detail.as_str());
        });
    }
    project_focus(ui, response)
}

/// The chip of a category. Display in DeviceCategories.cs leaves these two as they are.
fn category_text<'a>(tr: &'a Translation, category: &'a str) -> &'a str {
    match category {
        "External" | "Custom" => category,
        _ => tr.text(category),
    }
}

/// The type of a device. "Custom" alone also names an export range, so its type has its own label.
fn type_text<'a>(tr: &'a Translation, detail: &'a str) -> &'a str {
    if detail != "Custom" {
        return tr.text(detail);
    }
    match tr.text(CUSTOM_EFFECT) {
        CUSTOM_EFFECT => detail,
        translated => translated,
    }
}

/// Capital in BrowserView.cs: a language may write its type names in lower case.
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn row_menu(ui: &mut Ui, key: &str, options: &mut Preferences, editor: &mut tags::Editor) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let favorite = options.favorites.contains(key);
    let mut changed = false;
    if ui
        .button(if favorite {
            tr.text("Remove from Favorites")
        } else {
            tr.text("Add to Favorites")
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
        let every_format = expected(&[apple, alternate, preferred, unrelated]);
        assert_eq!(ids(&page, &["gain", "fixture"]), every_format);
        page.plugins.show_alternates = false;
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
        let (track, index) = effect_destination(&session, session.track_id(0), stage).unwrap();
        let command = row
            .drag_source(stage)
            .insert(&session, track, index)
            .unwrap();
        session.apply_manual(session.stamp(), &[command]).unwrap();
        let device = &session.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["pluginId"], alternate.to_string());
        assert_eq!(device["bypassed"], true);
    }
}
