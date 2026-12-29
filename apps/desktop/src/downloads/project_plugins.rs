// SPDX-License-Identifier: AGPL-3.0-only

use super::{Downloads, Error, Kind, Outcome, Source, Store, View, load_catalog};
use crate::settings::loc;
use crate::{Desktop, devices_editor::DeviceEditor};
use eframe::egui::{self, Context, Ui};
use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginId, StagedBinary};
use ndms_session::{ProjectSession, Stamp};
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Panel {
    generation: Option<u64>,
    offer: bool,
    review: Option<Stamp>,
    pub(super) ready: Option<Ready>,
}

pub(super) enum Ready {
    Inspect(Stamp, Box<StagedBinary>),
    Restore {
        stamp: Stamp,
        identifier: String,
        id: PluginId,
        instrument: bool,
        binary: ApprovedBinary,
    },
}

impl Desktop {
    pub(crate) fn show_downloads(&mut self, ctx: &Context) -> bool {
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        let generation = session.map(|session| session.stamp().generation);
        let panel = &mut self.downloads.project_plugins;
        if panel.generation != generation {
            panel.generation = generation;
            panel.offer = self.downloads.store.is_some()
                && session.is_some_and(|session| {
                    !session.document().root().as_os_str().is_empty()
                        && !session.is_dirty()
                        && session.saved_vst3s().next().is_some()
                });
            if session.is_none() && self.downloads.view == View::ProjectPlugins {
                self.downloads.view = View::Catalog;
            }
        }
        if panel.offer && !self.show_welcome && !self.settings.is_open() {
            egui::Window::new(loc("Missing VST3 plug-ins"))
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(loc(
                        "This project uses VST3 plug-ins that need review. Saved states are kept.",
                    ));
                    ui.horizontal(|ui| {
                        if ui.button(loc("Review in Downloads")).clicked() {
                            panel.offer = false;
                            self.downloads_visible = true;
                            self.downloads.view = View::ProjectPlugins;
                        }
                        if ui.button(loc("Not now")).clicked() {
                            panel.offer = false;
                        }
                    });
                });
        }
        let models = self.downloads.show(
            ctx,
            &mut self.downloads_visible,
            self.settings.preview().ui_language(),
            session.map(|session| (session, &self.device_editor)),
        );
        if let Some(ready) = self.downloads.project_plugins.ready.take()
            && self.downloads_visible
            && let Err(message) = self.finish_plugin_review(ctx, ready)
        {
            self.downloads.notice = Some(Err(message.into()));
        }
        models
    }

    fn finish_plugin_review(&mut self, ctx: &Context, ready: Ready) -> Result<(), &'static str> {
        let stale = "The project or selection changed. Review the plug-in again.";
        if self.device_editing_blocked()
            || self.strata_busy()
            || self.recording.busy()
            || self.pending_project_save.is_some()
            || self.parameter_recording_pending()
        {
            return Err(stale);
        }
        let session = &self.workspace.as_ref().ok_or(stale)?.session;
        match ready {
            Ready::Inspect(stamp, candidate) => {
                if session.stamp() != stamp
                    || !self.device_editor.can_review_discovered_plugins(session)
                {
                    return Err(stale);
                }
                self.device_editor.select_discovered_plugin(
                    session,
                    BinaryFormat::Vst3,
                    candidate.source_path().to_owned(),
                );
                let (request, _) = self
                    .device_editor
                    .take_binary_selection_request()
                    .ok_or(stale)?;
                self.device_editor
                    .set_binary_candidate(request, Ok(*candidate), Some(session));
                self.settings.open_plugins();
            }
            Ready::Restore {
                stamp,
                identifier,
                id,
                instrument,
                binary,
            } => {
                let approved = self.device_editor.browser_plugin_catalog(stamp.generation);
                let current = session
                    .saved_vst3s()
                    .find(|saved| saved.identifier == identifier && saved.instrument == instrument)
                    .and_then(|saved| saved.unique_match(&approved));
                if session.stamp() != stamp
                    || current.is_none_or(|plugin| plugin.id != id)
                    || !self
                        .device_editor
                        .rack_plugin_approval(id, instrument)
                        .flatten()
                        .is_some_and(|candidate| candidate.same_approval(&binary))
                {
                    return Err(stale);
                }
                self.edit(ctx, |session| {
                    session.relink_vst3(stamp, &identifier, &approved)
                });
            }
        }
        ctx.request_repaint();
        Ok(())
    }
}

impl Downloads {
    pub(super) fn check_project_review(&mut self, stamp: Option<Stamp>, open: bool) {
        let Some(review) = self.project_plugins.review else {
            return;
        };
        if !open || stamp != Some(review) {
            if let Some(worker) = &self.active {
                worker.cancel.cancel();
            }
            self.confirmation = None;
            self.typed.clear();
            self.project_plugins.ready = None;
        }
        if self.active.is_none() && self.confirmation.is_none() {
            self.project_plugins.review = None;
        }
    }

    pub(super) fn show_project_plugins(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        store: Store,
        session: &ProjectSession,
        editor: &DeviceEditor,
    ) {
        let stamp = session.stamp();
        let approved = editor.browser_plugin_catalog(stamp.generation);
        let mut seen = BTreeSet::new();
        let mut missing = BTreeSet::new();
        ui.label(loc(
            "Review each bundle before scanning. Allow processing separately on the device.",
        ));
        egui::ScrollArea::vertical()
            .max_height(380.0)
            .show(ui, |ui| {
                for saved in session.saved_vst3s() {
                    if !seen.insert((saved.identifier, saved.instrument)) {
                        continue;
                    }
                    let name = if saved.name.is_empty() {
                        saved.identifier
                    } else {
                        saved.name
                    };
                    ui.push_id((saved.identifier, saved.instrument), |ui| {
                        let Some(plugin) = saved.unique_match(&approved) else {
                            ui.label(format!("Needs review · {name}"))
                                .on_hover_text(saved.identifier);
                            missing.insert(saved.name.to_lowercase());
                            return;
                        };
                        let id = plugin.id;
                        let instrument = plugin.instrument;
                        let Some(binary) = editor.rack_plugin_approval(id, instrument).flatten()
                        else {
                            ui.label(format!("Scan required · {name}"));
                            return;
                        };
                        if !saved.is_legacy() {
                            ui.label(format!("Linked · {}", plugin.name));
                        } else if ui
                            .button(format!("Restore {name}"))
                            .on_hover_text(format!(
                                "{}\n{}",
                                saved.identifier,
                                binary.source_path().display()
                            ))
                            .clicked()
                        {
                            self.project_plugins.review = Some(stamp);
                            let identifier = saved.identifier.to_owned();
                            self.start(ctx, move |cancel, _| {
                                binary.validate_for_launch().map_err(|_| {
                                    Error::Invalid("The approved binary changed. Scan it again.")
                                })?;
                                cancel.check()?;
                                Ok(Outcome::Plugin(Ready::Restore {
                                    stamp,
                                    identifier,
                                    id,
                                    instrument,
                                    binary,
                                }))
                            });
                        }
                    });
                }
                if seen.is_empty() {
                    ui.label(loc("This project has no VST3 plug-ins."));
                }
                if missing.is_empty() {
                    return;
                }
                let provides = |names: &[String]| {
                    names
                        .iter()
                        .any(|name| missing.contains(&name.to_lowercase()))
                };
                ui.separator();
                let mut inspect = None;
                for item in &self.installed {
                    if item.key.kind != Kind::Plugin || !provides(&item.vst3_names) {
                        continue;
                    }
                    let package = format!("{} {}", item.name, item.version);
                    for bundle in item.plugin_bundles() {
                        let label = if item.plugin_bundles().count() > 1 {
                            format!("Review {bundle} from {package} for scanning")
                        } else {
                            format!("Review {package} for scanning")
                        };
                        if ui
                            .add_enabled(
                                editor.can_review_discovered_plugins(session),
                                egui::Button::new(label),
                            )
                            .on_hover_text(&item.publisher_source)
                            .clicked()
                        {
                            inspect =
                                Some((item.key.clone(), bundle.to_owned(), store.data_path(item)));
                        }
                    }
                }
                if let Some((key, bundle, directory)) = inspect {
                    self.project_plugins.review = Some(stamp);
                    self.start(ctx, move |cancel, _| {
                        cancel.check()?;
                        let staged = super::plugin::stage_installed(
                            &store,
                            &key,
                            &bundle,
                            Some(&directory),
                            BinaryFormat::Vst3,
                        )?;
                        cancel.check()?;
                        Ok(Outcome::Plugin(Ready::Inspect(stamp, Box::new(staged))))
                    });
                    return;
                }
                let source = Source::nota(Kind::Plugin);
                if ui
                    .button("Fetch Nota plug-ins")
                    .on_hover_text(source.description())
                    .clicked()
                {
                    self.start(ctx, move |cancel, _| load_catalog(source, cancel));
                    return;
                }
                let Some(catalog) = &self.catalog else { return };
                ui.label(catalog.source().description());
                let mut keys = Vec::new();
                for package in catalog.packages() {
                    if package.key.kind != Kind::Plugin
                        || !provides(&package.vst3_names)
                        || self.installed.iter().any(|item| {
                            item.key == package.key && !catalog.can_update(package, item)
                        })
                    {
                        continue;
                    }
                    if let Some(reason) = catalog.desktop_unavailable_reason(package) {
                        ui.weak(format!("{} · {reason}", package.name));
                    } else {
                        ui.label(format!(
                            "{} {} · {}",
                            package.name, package.version, package.author
                        ));
                        keys.push(package.key.clone());
                    }
                }
                if keys.is_empty() {
                    ui.weak(loc("No new matching packages in this catalog."));
                } else if ui
                    .button(format!("Review matching installations ({})", keys.len()))
                    .clicked()
                {
                    let catalog = catalog.clone();
                    self.project_plugins.review = Some(stamp);
                    self.start(ctx, move |cancel, _| {
                        let plan = store.plan_desktop_install(&catalog, &keys)?;
                        cancel.check()?;
                        Ok(Outcome::Review(plan))
                    });
                }
            });
    }
}
