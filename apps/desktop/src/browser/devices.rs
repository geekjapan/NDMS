// SPDX-License-Identifier: AGPL-3.0-only
// Browser categories and duplicate matching adapted from Nota DeviceCategories.cs
// and PluginAvailability.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Button, RichText, Ui};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{BrowserTarget, library::normalize};
use crate::devices_editor::{available_devices, device_name, pristine_instrument, stage_values};
use crate::theme;
use crate::workspace_ui::project_focus;

const OTHER: &str = "Other";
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
    ("Racks", &["audio-effect-rack"]),
    ("Custom", &["custom-audio-effect"]),
];
const MIDI: &[(&str, &[&str])] = &[
    ("Generate", &["arpeggiator", "chord", "random"]),
    ("Shape", &["scale", "note-length", "velocity"]),
    ("Custom", &["custom-midi-effect"]),
    ("Racks", &["midi-effect-rack"]),
];

#[derive(Default)]
pub(super) struct State {
    pages: [Page; 3],
    notice: Option<String>,
}

#[derive(Default)]
struct Page {
    query: String,
    category: Option<&'static str>,
    favorites_only: bool,
    tag: Option<String>,
    tag_entry: String,
    plugins: PluginView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    Vst3,
    Vst2,
    AudioUnit,
}

impl Format {
    const DEFAULT_PRIORITY: [Self; 3] = [Self::Vst3, Self::Vst2, Self::AudioUnit];

    fn label(self) -> &'static str {
        match self {
            Self::Vst3 => "VST3",
            Self::Vst2 => "VST2",
            Self::AudioUnit => "AU",
        }
    }
}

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
    fn filters(&mut self, ui: &mut Ui, rows: &[Row]) {
        let formats: BTreeSet<_> = rows.iter().filter_map(Row::format).collect();
        let vendors: BTreeMap<_, _> = rows
            .iter()
            .filter_map(Row::vendor_label)
            .map(|label| (normalize(label), label))
            .collect();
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
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    type_tags: bool,
    category_chips: bool,
    group_by_source: bool,
    favorites_first: bool,
    favorites: BTreeSet<String>,
    tags: BTreeMap<String, BTreeSet<String>>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            type_tags: true,
            category_chips: true,
            group_by_source: true,
            favorites_first: false,
            favorites: BTreeSet::new(),
            tags: BTreeMap::new(),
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
}

impl Row {
    fn plugin(&self) -> bool {
        matches!(self.source, Source::Plugin(_))
    }

    fn format(&self) -> Option<Format> {
        match self.source {
            Source::Builtin(_) => None,
            Source::Plugin(PluginId::Vst3(_)) => Some(Format::Vst3),
            Source::Plugin(PluginId::Vst2(_)) => Some(Format::Vst2),
            Source::Plugin(PluginId::AppleLowPass) => Some(Format::AudioUnit),
        }
    }

    fn known_vendor(&self) -> Option<&str> {
        self.vendor
            .as_deref()
            .map(str::trim)
            .filter(|vendor| !matches!(*vendor, "" | "?"))
    }

    fn vendor_label(&self) -> Option<&str> {
        self.plugin()
            .then(|| self.known_vendor().unwrap_or("Unknown vendor"))
    }

    fn duplicate_key(&self) -> Option<(String, String)> {
        let name = self.name.trim();
        (!name.is_empty() && self.plugin()).then_some(())?;
        Some((name.to_uppercase(), self.known_vendor()?.to_uppercase()))
    }

    fn matches(&self, page: &Page, options: &Preferences, query: &[&str]) -> bool {
        let tags = options.tags.get(&self.key);
        let query_text = normalize(&format!(
            "{} {} {} {} {}",
            self.name,
            self.category,
            self.detail,
            self.alias,
            self.vendor_label().unwrap_or_default()
        ));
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
            && (!page.favorites_only || options.favorites.contains(&self.key))
            && page
                .tag
                .as_ref()
                .is_none_or(|tag| tags.is_some_and(|tags| tags.contains(tag)))
            && query.iter().all(|part| {
                query_text.contains(part)
                    || tags.is_some_and(|tags| tags.iter().any(|tag| normalize(tag).contains(part)))
            })
    }
}

fn catalog(stage: DeviceKind, plugins: &[PluginDescriptor]) -> Vec<Row> {
    let (categories, detail, prefix) = match stage {
        DeviceKind::Instrument => (INSTRUMENTS, "Instrument", "instrument"),
        DeviceKind::Audio => (AUDIO, "Audio effect", "audio"),
        DeviceKind::Midi => (MIDI, "MIDI effect", "midi"),
    };
    let mut rows: Vec<_> = available_devices(stage)
        .into_iter()
        .map(|(kind, slug)| {
            let (name, alias) = match slug {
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
                detail,
                category: categories
                    .iter()
                    .find_map(|(name, slugs)| slugs.contains(&slug).then_some(*name))
                    .unwrap_or(OTHER),
                alias,
                vendor: None,
            }
        })
        .collect();
    rows.extend(plugins.iter().filter_map(|plugin| {
        let (detail, category) = match (stage, plugin.instrument, plugin.id) {
            (DeviceKind::Instrument, true, PluginId::Vst3(_)) => ("VST3", OTHER),
            (DeviceKind::Audio, false, PluginId::Vst2(_)) => ("VST2", OTHER),
            (DeviceKind::Audio, false, PluginId::Vst3(_)) => ("VST3", OTHER),
            (DeviceKind::Audio, false, PluginId::AppleLowPass) => ("AU · Apple", "EQ & filter"),
            _ => return None,
        };
        Some(Row {
            source: Source::Plugin(plugin.id),
            key: format!("plugin:{}", plugin.id),
            name: plugin.name.clone(),
            detail,
            category,
            alias: "",
            vendor: match plugin.id {
                PluginId::AppleLowPass => Some("Apple".into()),
                PluginId::Vst2(_) | PluginId::Vst3(_) => plugin.vendor.clone(),
            },
        })
    }));
    rows
}

fn visible_rows(rows: &mut Vec<Row>, page: &Page, options: &Preferences, terms: &[&str]) {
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

    rows.retain(|row| row.matches(page, options, terms));
    if !groups.is_empty() {
        rows.sort_by_key(|row| {
            page.plugins
                .priority
                .iter()
                .position(|format| row.format() == Some(*format))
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
            normalize(&row.name),
            row.detail,
            row.key.clone(),
        )
    });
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
}

impl State {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        stage: DeviceKind,
        target: &BrowserTarget<'_>,
        options: &mut Preferences,
    ) -> (bool, Vec<Command>) {
        let (page, categories, title) = match stage {
            DeviceKind::Instrument => (&mut self.pages[0], INSTRUMENTS, "Instruments"),
            DeviceKind::Audio => (&mut self.pages[1], AUDIO, "Audio Effects"),
            DeviceKind::Midi => (&mut self.pages[2], MIDI, "MIDI Effects"),
        };
        let mut changed = false;
        let mut commands = Vec::new();
        let mut rows = catalog(stage, target.plugins);
        let title_label = ui.label(theme::strong(title, 15.0));
        ui.spacing_mut().interact_size.y = 20.0;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 50.0).max(0.0);
            theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut page.query)
                    .id_salt(("device browser search", title))
                    .char_limit(128)
                    .desired_width(width)
                    .hint_text("Search devices"),
            )
            .labelled_by(title_label.id)
            .on_hover_text("Search devices by name, category, format, vendor, or tag");
            let response = ui
                .menu_button("⋮", |ui| {
                    changed |= ui
                        .checkbox(&mut options.type_tags, "Show type tags")
                        .changed();
                    changed |= ui
                        .checkbox(&mut options.category_chips, "Show categories")
                        .changed();
                    changed |= ui
                        .checkbox(&mut options.group_by_source, "Group by source")
                        .changed();
                    changed |= ui
                        .checkbox(&mut options.favorites_first, "Favorites first")
                        .changed();
                })
                .response;
            let response = project_focus(ui, response);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Device view options")
            });
        });
        if stage != DeviceKind::Midi {
            ui.horizontal_wrapped(|ui| page.plugins.filters(ui, &rows));
        }
        if options.category_chips {
            if page
                .category
                .is_some_and(|category| !rows.iter().any(|row| row.category == category))
            {
                page.category = None;
            }
            ui.horizontal_wrapped(|ui| {
                for category in categories.iter().map(|(name, _)| *name).chain([OTHER]) {
                    if rows.iter().any(|row| row.category == category) && {
                        let chip = ui.selectable_label(page.category == Some(category), category);
                        project_focus(ui, chip).clicked()
                    } {
                        page.category = (page.category != Some(category)).then_some(category);
                    }
                }
            });
        } else {
            page.category = None;
        }

        let mut tags = BTreeSet::new();
        for row in &rows {
            tags.extend(options.tags.get(&row.key).into_iter().flatten().cloned());
        }
        if page.tag.as_ref().is_some_and(|tag| !tags.contains(tag)) {
            page.tag = None;
        }
        ui.horizontal_wrapped(|ui| {
            let favorite_chip = ui.toggle_value(&mut page.favorites_only, "Favorites");
            project_focus(ui, favorite_chip);
            for tag in tags {
                let chip = ui.selectable_label(page.tag.as_ref() == Some(&tag), &tag);
                if project_focus(ui, chip).clicked() {
                    page.tag = (page.tag.as_ref() != Some(&tag)).then_some(tag);
                }
            }
        });

        let query = normalize(&page.query);
        let terms: Vec<_> = query.split_whitespace().collect();
        visible_rows(&mut rows, page, options, &terms);

        let plugins = rows.iter().filter(|row| row.plugin()).count();
        let builtin = rows.len() - plugins;
        ui.label(theme::secondary(format!(
            "{builtin} built-in · {plugins} plug-ins"
        )));
        if !terms.is_empty() {
            ui.label(theme::secondary(if rows.len() == 1 {
                "1 match".into()
            } else {
                format!("{} matches", rows.len())
            }));
        }
        let destination = if target.blocked {
            Err("Device editing is unavailable during the current operation.")
        } else {
            Destination::new(target.session, target.selected_track, stage)
        };
        if let Err(reason) = destination {
            ui.label(theme::secondary(reason));
        }
        if let Some(notice) = &self.notice {
            ui.label(theme::secondary(notice).color(theme::WARNING));
        }
        ui.separator();
        if rows.is_empty() {
            ui.label(theme::secondary("No matching devices."));
        }
        egui::ScrollArea::vertical()
            .id_salt(("browser devices", title))
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let group_by_vendor = page.plugins.group_by_vendor;
                let group_by_source = options.group_by_source;
                let show_alternates = page.plugins.show_alternates;
                let mut show_row = |ui: &mut Ui, row: &Row| {
                    ui.push_id(&row.key, |ui| {
                        let response = device_row(ui, row, options, show_alternates);
                        if response.clicked() {
                            match &destination {
                                Ok(destination) => {
                                    match destination.command(target.session, stage, row) {
                                        Ok(command) => {
                                            self.notice = None;
                                            commands.push(command);
                                        }
                                        Err(error) => self.notice = Some(error),
                                    }
                                }
                                Err(_) => self.notice = None,
                            }
                        }
                        response.context_menu(|ui| {
                            changed |= row_menu(ui, row, options, &mut page.tag_entry);
                        });
                    });
                };
                let mut show_section = |ui: &mut Ui, rows: &[Row]| {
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
            });
        (changed, commands)
    }

    pub(super) fn clear_notice(&mut self) {
        self.notice = None;
    }
}

fn device_row(
    ui: &mut Ui,
    row: &Row,
    options: &Preferences,
    show_alternates: bool,
) -> egui::Response {
    let name = if options.favorites.contains(&row.key) {
        format!("★ {}", row.name)
    } else {
        row.name.clone()
    };
    let format = row.format().filter(|_| show_alternates);
    let name = match format {
        Some(format) => format!("{} · {name}", format.label()),
        None => name,
    };
    let width = ui.available_width();
    let mut button = Button::new(RichText::new(&name).size(13.0)).truncate();
    if options.type_tags && format.is_none() {
        let text_width = ui.fonts_mut(|fonts| {
            let name = fonts.layout_no_wrap(name, theme::readable(13.0), theme::INK);
            let detail =
                fonts.layout_no_wrap(row.detail.into(), theme::readable(11.0), theme::MUTED);
            name.size().x + detail.size().x
        });
        if width >= text_width + 2.0 * (ui.spacing().button_padding.x + ui.spacing().item_spacing.x)
        {
            button = button.right_text(theme::secondary(row.detail).size(11.0));
        }
    }
    let response = ui
        .add_sized([width, 20.0], button)
        .on_hover_text(format!("Add {} · {}", row.name, row.detail));
    project_focus(ui, response)
}

fn row_menu(ui: &mut Ui, row: &Row, options: &mut Preferences, tag_entry: &mut String) -> bool {
    let favorite = options.favorites.contains(&row.key);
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
            options.favorites.remove(&row.key);
        } else {
            options.favorites.insert(row.key.clone());
        }
        changed = true;
        ui.close();
    }
    ui.separator();
    let tags = options.tags.entry(row.key.clone()).or_default();
    let mut remove = None;
    for tag in &*tags {
        if ui.button(format!("Remove tag: {tag}")).clicked() {
            remove = Some(tag.clone());
        }
    }
    if let Some(tag) = remove {
        changed |= tags.remove(&tag);
    }
    ui.add(
        egui::TextEdit::singleline(tag_entry)
            .hint_text("New tag")
            .char_limit(24)
            .desired_width(115.0),
    );
    let tag = normalize(tag_entry.trim());
    if ui
        .add_enabled(!tag.is_empty() && tags.len() < 16, Button::new("Add tag"))
        .clicked()
    {
        changed |= tags.insert(tag);
        tag_entry.clear();
    }
    if tags.is_empty() {
        options.tags.remove(&row.key);
    }
    changed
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
                id: *id,
                instrument: false,
                name: (*name).into(),
                vendor: vendor.map(str::to_owned),
                version: 1,
            })
            .collect();
        let options = Preferences::default();
        let results = |page: &Page, terms: &[&str]| {
            let mut rows = catalog(DeviceKind::Audio, &descriptors);
            visible_rows(&mut rows, page, &options, terms);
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
