// SPDX-License-Identifier: AGPL-3.0-only
// Browser categories adapted from Nota DeviceCategories.cs at ea4778c2.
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
}

impl Row {
    fn plugin(&self) -> bool {
        matches!(self.source, Source::Plugin(_))
    }

    fn matches(&self, page: &Page, options: &Preferences, query: &[&str]) -> bool {
        let tags = options.tags.get(&self.key);
        let query_text = normalize(&format!(
            "{} {} {} {}",
            self.name, self.category, self.detail, self.alias
        ));
        page.category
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
        })
    }));
    rows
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
            .on_hover_text("Search devices by name, category, format, or tag");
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
        rows.retain(|row| row.matches(page, options, &terms));
        rows.sort_by_cached_key(|row| {
            (
                options.group_by_source && row.plugin(),
                options.favorites_first && !options.favorites.contains(&row.key),
                normalize(&row.name),
                row.detail,
            )
        });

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
                let mut source = None;
                for row in rows {
                    if options.group_by_source && source != Some(row.plugin()) {
                        source = Some(row.plugin());
                        let label = if row.plugin() {
                            format!("Plug-ins ({plugins})")
                        } else {
                            format!("Built-in ({builtin})")
                        };
                        ui.label(theme::strong(label, 12.0));
                    }
                    ui.push_id(&row.key, |ui| {
                        let response = device_row(ui, &row, options);
                        if response.clicked() {
                            match &destination {
                                Ok(destination) => {
                                    match destination.command(target.session, stage, &row) {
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
                            changed |= row_menu(ui, &row, options, &mut page.tag_entry);
                        });
                    });
                }
            });
        (changed, commands)
    }

    pub(super) fn clear_notice(&mut self) {
        self.notice = None;
    }
}

fn device_row(ui: &mut Ui, row: &Row, options: &Preferences) -> egui::Response {
    let name = if options.favorites.contains(&row.key) {
        format!("★ {}", row.name)
    } else {
        row.name.clone()
    };
    let width = ui.available_width();
    let mut button = Button::new(RichText::new(&name).size(13.0)).truncate();
    if options.type_tags {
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
