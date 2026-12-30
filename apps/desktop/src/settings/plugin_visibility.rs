// SPDX-License-Identifier: AGPL-3.0-only
// Duplicate matching adapted from Nota PluginAvailability.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use eframe::egui;
use ndms_plugins::{PluginDescriptor, PluginId};
use serde::{Deserialize, Serialize};

use super::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Format {
    Vst3,
    Vst2,
    AudioUnit,
}

impl Format {
    pub(crate) const DEFAULT_PRIORITY: [Self; 3] = [Self::Vst3, Self::Vst2, Self::AudioUnit];

    pub(crate) fn of(id: PluginId) -> Self {
        match id {
            PluginId::Vst3(_) => Self::Vst3,
            PluginId::Vst2(_) => Self::Vst2,
            PluginId::AppleLowPass | PluginId::AuEffect(_) | PluginId::AuInstrument { .. } => {
                Self::AudioUnit
            }
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Vst3 => "VST3",
            Self::Vst2 => "VST2",
            Self::AudioUnit => "AU",
        }
    }
}

pub(crate) fn plugin_stage(plugin: &PluginDescriptor) -> Option<ndms_session::DeviceKind> {
    use ndms_session::DeviceKind;
    if !plugin.id.supports_role(plugin.instrument)
        || (!cfg!(target_os = "macos")
            && plugin.id.binary_format() == Some(ndms_plugins::BinaryFormat::Au))
    {
        return None;
    }
    Some(if plugin.instrument {
        DeviceKind::Instrument
    } else {
        DeviceKind::Audio
    })
}

pub(crate) fn known_vendor(vendor: Option<&str>) -> Option<&str> {
    vendor
        .map(str::trim)
        .filter(|value| !matches!(*value, "" | "?"))
}

pub(crate) fn duplicate_key(name: &str, vendor: Option<&str>) -> Option<(String, String)> {
    let name = name.trim();
    (!name.is_empty()).then_some(())?;
    Some((name.to_uppercase(), known_vendor(vendor)?.to_uppercase()))
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Visibility {
    disabled: BTreeSet<String>,
    format_priority: Vec<String>,
}

impl Visibility {
    pub(crate) fn enabled(&self, id: PluginId) -> bool {
        self.disabled.is_empty() || !self.disabled.contains(&id.to_string())
    }

    fn set_enabled(&mut self, id: PluginId, enabled: bool) {
        if enabled {
            self.disabled.remove(&id.to_string());
        } else {
            self.disabled.insert(id.to_string());
        }
    }

    fn priority(&self) -> [Format; 3] {
        let mut formats = Format::DEFAULT_PRIORITY;
        formats.sort_by_key(|format| {
            self.format_priority
                .iter()
                .position(|id| id == format.label())
                .unwrap_or(usize::MAX)
        });
        formats
    }

    fn move_format(&mut self, from: usize, to: usize) {
        let mut formats = self.priority();
        formats.swap(from, to);
        self.format_priority = formats.map(|format| format.label().into()).into();
    }

    fn review(&self, catalog: &[PluginDescriptor]) -> Vec<Duplicate> {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for plugin in catalog {
            if let Some(key) = duplicate_key(&plugin.name, plugin.vendor.as_deref()) {
                groups
                    .entry((key, plugin.instrument))
                    .or_default()
                    .push(plugin);
            }
        }

        let priority = self.priority();
        let mut proposal = Vec::new();
        for mut group in groups.into_values() {
            let formats: BTreeSet<_> = group.iter().map(|plugin| Format::of(plugin.id)).collect();
            // A disabled entry still makes its format ambiguous.
            if formats.len() != group.len() {
                continue;
            }
            group.retain(|plugin| self.enabled(plugin.id));
            group.sort_by_key(|plugin| {
                priority
                    .iter()
                    .position(|format| *format == Format::of(plugin.id))
            });
            if let Some((preferred, alternates)) = group.split_first() {
                proposal.extend(alternates.iter().map(|disabled| Duplicate {
                    disabled: (*disabled).clone(),
                    preferred: (*preferred).clone(),
                }));
            }
        }
        proposal.sort_by_cached_key(|row| {
            (
                row.disabled.name.to_uppercase(),
                row.disabled.id.to_string(),
            )
        });
        proposal
    }

    fn confirm(&mut self, catalog: &[PluginDescriptor], reviewed: &[Duplicate]) -> bool {
        if reviewed.is_empty() || self.review(catalog) != reviewed {
            return false;
        }
        for entry in reviewed {
            self.set_enabled(entry.disabled.id, false);
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Duplicate {
    disabled: PluginDescriptor,
    preferred: PluginDescriptor,
}

#[derive(Default)]
pub(super) struct Editor {
    review: Vec<Duplicate>,
    status: Option<&'static str>,
}

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        approved: &[PluginDescriptor],
        scans: &super::plugin_scan::Editor,
        visibility: &mut Visibility,
    ) {
        let tr = |s| language.text(s);
        ui.label(tr(
            "Hidden plug-ins cannot be added. Saved projects can still use them.",
        ));
        let mut ids: HashSet<_> = approved.iter().map(|plugin| plugin.id).collect();
        let mut previous = HashMap::new();
        let mut combined = approved.to_vec();
        for (plugin, path) in scans.previous() {
            if ids.insert(plugin.id) {
                combined.push(plugin.clone());
                previous.insert(plugin.id, path);
            }
        }
        let catalog = combined.as_slice();
        // The list changes when the check of earlier scans ends. What follows keeps its ids.
        ui.scope(|ui| {
            ui.strong(tr("Detected plug-ins"));
            if !previous.is_empty() {
                ui.weak(format!(
                    "{} {} · {} {}",
                    tr("Approved this session"),
                    approved.len(),
                    tr("Previous scans"),
                    previous.len()
                ));
            }
            if catalog.is_empty() {
                ui.label(tr("No plug-ins detected."));
            } else {
                let mut entries: Vec<_> = catalog.iter().collect();
                entries
                    .sort_by_cached_key(|entry| (entry.name.to_uppercase(), entry.id.to_string()));
                egui::ScrollArea::vertical()
                    .id_salt("plug-in-entries")
                    .max_height(146.0)
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        let font = ui.text_style_height(&egui::TextStyle::Button);
                        let height = ui.spacing().interact_size.y.max(font);
                        let rest = crate::workspace_ui::rows_rest(ui);
                        for entry in entries {
                            let size = egui::vec2(ui.available_width(), height);
                            let row = egui::Rect::from_min_size(ui.cursor().min, size);
                            let in_view = ui.is_rect_visible(row);
                            if rest && !in_view {
                                // It counts as one widget, so the ids of the other rows stay.
                                ui.allocate_space(size);
                                continue;
                            }
                            let mut enabled = visibility.enabled(entry.id);
                            let source = previous.get(&entry.id);
                            let label = || {
                                let kind = tr(if entry.instrument {
                                    "Instrument"
                                } else {
                                    "Effect"
                                });
                                let vendor = known_vendor(entry.vendor.as_deref())
                                    .unwrap_or(tr("Unknown vendor"));
                                let format = Format::of(entry.id).label();
                                let mut label =
                                    format!("{} · {format} · {vendor} · {kind}", entry.name);
                                if source.is_some() {
                                    label.push_str(" · ");
                                    label.push_str(tr("Review required"));
                                }
                                label
                            };
                            let response = ui.push_id(entry.id, |ui| {
                                if in_view {
                                    return ui.checkbox(&mut enabled, label());
                                }
                                // As in the virtual list of Nota, a row outside the view costs no
                                // text layout. The keys and a screen reader still reach it.
                                let mut row = ui.allocate_response(size, egui::Sense::click());
                                if row.clicked() {
                                    enabled = !enabled;
                                    row.mark_changed();
                                }
                                if row.gained_focus() {
                                    row.scroll_to_me(None);
                                }
                                row.widget_info(|| {
                                    let kind = egui::WidgetType::Checkbox;
                                    egui::WidgetInfo::selected(kind, true, enabled, label())
                                });
                                row
                            });
                            if response.inner.changed() {
                                visibility.set_enabled(entry.id, enabled);
                                *self = Self::default();
                            }
                            if in_view {
                                response.inner.on_hover_ui(|ui| {
                                    ui.label(label());
                                    if let Some(path) = source {
                                        ui.label(path.display().to_string());
                                    }
                                });
                            }
                        }
                    });
            }
        });

        ui.separator();
        ui.strong(tr("Format priority"));
        let formats = visibility.priority();
        let formats: Vec<_> = formats
            .into_iter()
            .enumerate()
            .filter(|(_, format)| {
                *format != Format::AudioUnit
                    || cfg!(target_os = "macos")
                    || catalog
                        .iter()
                        .any(|plugin| Format::of(plugin.id) == *format)
            })
            .collect();
        for (row, &(index, format)) in formats.iter().enumerate() {
            ui.push_id(format.label(), |ui| {
                ui.horizontal(|ui| {
                    ui.label(format.label());
                    for (destination, label) in [
                        (row.checked_sub(1), "Move up"),
                        (row.checked_add(1), "Move down"),
                    ] {
                        let target = destination.and_then(|i| formats.get(i));
                        let response =
                            ui.add_enabled(target.is_some(), egui::Button::new(tr(label)));
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                target.is_some(),
                                format!("{} {}", tr(label), format.label()),
                            )
                        });
                        if let Some(&(target, _)) = target.filter(|_| response.clicked()) {
                            visibility.move_format(index, target);
                            *self = Self::default();
                        }
                    }
                });
            });
        }

        if ui
            .add_enabled(
                scans.ready() && !catalog.is_empty(),
                egui::Button::new(tr("Review duplicates")),
            )
            .clicked()
        {
            self.review = visibility.review(catalog);
            self.status = self
                .review
                .is_empty()
                .then_some("No enabled duplicates to hide.");
        }
        if let Some(message) = self.status {
            ui.label(tr(message));
        }
        if !self.review.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("plug-in-duplicate-review")
                .max_height(86.0)
                .show(ui, |ui| {
                    for entry in &self.review {
                        let name = &entry.disabled.name;
                        let vendor = entry.disabled.vendor.as_deref().unwrap_or_default().trim();
                        let kind = tr(if entry.disabled.instrument {
                            "Instrument"
                        } else {
                            "Effect"
                        });
                        let disabled = Format::of(entry.disabled.id).label();
                        let keep = Format::of(entry.preferred.id).label();
                        ui.label(format!(
                            "{name} · {vendor} · {kind} · {} {disabled} · {} {keep}",
                            tr("Hide"),
                            tr("Keep")
                        ));
                    }
                });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        scans.ready(),
                        egui::Button::new(tr("Hide reviewed duplicates")),
                    )
                    .clicked()
                {
                    if visibility.confirm(catalog, &self.review) {
                        self.review.clear();
                        self.status = Some("Reviewed duplicates are hidden in this draft.");
                    } else {
                        self.review = visibility.review(catalog);
                        self.status = Some("The plug-in list changed. Review the updated list.");
                    }
                }
                if ui.button(tr("Cancel review")).clicked() {
                    *self = Self::default();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
