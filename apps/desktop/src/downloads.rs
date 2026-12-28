// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    borrow::Cow,
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
};

use eframe::egui::{self, Color32, Context, Id, Ui};
use ndms_catalog::{
    Cancellation, Catalog, Error, Installed, Key, Kind, Package, Plan, Progress, Source, Store,
};
use ndms_mcp::{BundledSkill, bundled_skills};

use crate::settings::Language;

mod mcp;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub(crate) mod plugin;

const MAX_SKILL_PREVIEW_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Catalog,
    Installed,
    BuiltInSkills,
}

pub(crate) struct Downloads {
    store: Option<Store>,
    initializing: bool,
    view: View,
    catalog: Option<Catalog>,
    source_input: String,
    installed: Vec<Installed>,
    roots_changed: bool,
    query: String,
    skill_query: String,
    kind: Option<Kind>,
    focus_package: Option<Key>,
    selected_catalog: BTreeSet<Key>,
    selected_installed: BTreeSet<Key>,
    confirmation: Option<Plan>,
    typed: String,
    active: Option<Worker>,
    notice: Option<Result<String, String>>,
    preview: Option<Preview>,
    mcp: mcp::Sharing,
}

struct Worker {
    result: mpsc::Receiver<Result<Outcome, Error>>,
    cancel: Cancellation,
    progress: Arc<Mutex<Option<Progress>>>,
}

enum Outcome {
    Catalog(Catalog),
    Installed(Vec<Installed>, &'static str),
    Review(Plan),
    Preview(Preview),
}

enum Preview {
    Theme { title: String, data: String },
    InstalledSkill { title: String, data: String },
    BundledSkill(BundledSkill),
}

impl Downloads {
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        Self {
            store: state_root.map(|root| Store::new(root.join("catalog"))),
            initializing: true,
            view: if state_root.is_some() {
                View::Catalog
            } else {
                View::BuiltInSkills
            },
            catalog: None,
            source_input: String::new(),
            installed: Vec::new(),
            roots_changed: false,
            query: String::new(),
            skill_query: String::new(),
            kind: None,
            focus_package: None,
            selected_catalog: BTreeSet::new(),
            selected_installed: BTreeSet::new(),
            confirmation: None,
            typed: String::new(),
            active: None,
            notice: None,
            preview: None,
            mcp: mcp::Sharing::default(),
        }
    }

    pub(crate) fn take_sample_roots(&mut self) -> Option<Vec<PathBuf>> {
        if !std::mem::take(&mut self.roots_changed) {
            return None;
        }
        let store = self.store.as_ref()?;
        Some(
            self.installed
                .iter()
                .filter(|item| item.key.kind == Kind::SamplePack)
                .map(|item| store.data_path(item))
                .collect(),
        )
    }

    pub(crate) fn show(&mut self, ctx: &Context, open: &mut bool, language: Language) {
        self.poll();
        if std::mem::take(&mut self.initializing) && self.store.is_some() {
            self.refresh(ctx);
        }
        if !*open {
            self.confirmation = None;
            self.typed.clear();
            self.preview = None;
            return;
        }
        egui::Window::new(language.text("Downloads"))
            .id(Id::new("downloads"))
            .default_width(720.0)
            .open(open)
            .show(ctx, |ui| {
                if let Some(notice) = &self.notice {
                    match notice {
                        Ok(text) => {
                            ui.label(text);
                        }
                        Err(text) => {
                            ui.colored_label(crate::theme::DANGER, text);
                        }
                    }
                }
                if let Some(worker) = &self.active {
                    if let Some(progress) =
                        worker.progress.lock().ok().and_then(|value| value.clone())
                    {
                        let fraction =
                            (progress.received as f64 / progress.expected.max(1) as f64) as f32;
                        ui.add(egui::ProgressBar::new(fraction).text(format!(
                            "{}/{}  {}",
                            progress.position, progress.count, progress.package
                        )));
                    } else {
                        ui.spinner();
                    }
                    if ui.button("Cancel operation").clicked() {
                        worker.cancel.cancel();
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.view, View::Catalog, language.text("Catalog"));
                    ui.selectable_value(
                        &mut self.view,
                        View::Installed,
                        language.text("Installed"),
                    );
                    ui.selectable_value(
                        &mut self.view,
                        View::BuiltInSkills,
                        language.text("Built-in skills"),
                    );
                });
                if self.view == View::BuiltInSkills {
                    self.show_bundled_skills(ui, language);
                } else if let Some(store) = self.store.clone() {
                    ui.add_enabled_ui(self.active.is_none(), |ui| {
                        if self.view == View::Catalog {
                            self.show_catalog(ui, ctx, store);
                        } else {
                            self.show_installed(ui, ctx, store, language);
                        }
                    });
                } else {
                    ui.label(language.text("Downloads need an NDMS storage folder."));
                }
            });
        self.show_confirmation(ctx);
        self.show_preview(ctx, language);
    }

    fn show_catalog(&mut self, ui: &mut Ui, ctx: &Context, store: Store) {
        ui.horizontal(|ui| {
            if ui.button("Open local index…").clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .add_filter("Catalog", &["json"])
                    .pick_file()
            {
                self.start(ctx, move |cancel, _| {
                    Catalog::load(Source::file(&path)?, cancel).map(Outcome::Catalog)
                });
            }
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.source_input)
                    .hint_text("http://127.0.0.1:PORT/index.json")
                    .char_limit(1024)
                    .desired_width(275.0)
                    .id_salt("downloads-loopback-source"),
            );
            if ui
                .add_enabled(
                    !self.source_input.trim().is_empty(),
                    egui::Button::new("Load loopback"),
                )
                .clicked()
            {
                let input = self.source_input.trim().to_owned();
                self.start(ctx, move |cancel, _| {
                    Catalog::load(Source::loopback(&input)?, cancel).map(Outcome::Catalog)
                });
            }
        });
        let Some(catalog) = &self.catalog else {
            ui.label("Select a local catalog or a loopback test server.");
            return;
        };
        ui.label(catalog.source().description());
        if catalog.skipped() > 0 {
            ui.label(format!(
                "Skipped {} invalid or duplicate entries.",
                catalog.skipped()
            ));
        }
        ui.horizontal(|ui| {
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Search packages")
                    .char_limit(256),
            );
            egui::ComboBox::from_id_salt("catalog-package-kind")
                .selected_text(self.kind.map_or("All types", Kind::label))
                .show_ui(ui, |ui| {
                    let matches: Vec<_> = catalog.search(&self.query, None).collect();
                    ui.selectable_value(
                        &mut self.kind,
                        None,
                        format!("All types ({})", matches.len()),
                    );
                    for kind in [Kind::Plugin, Kind::SamplePack, Kind::Theme, Kind::Skill] {
                        let count = matches
                            .iter()
                            .filter(|package| package.key.kind == kind)
                            .count();
                        ui.selectable_value(
                            &mut self.kind,
                            Some(kind),
                            format!("{} ({count})", kind.label()),
                        );
                    }
                });
        });
        let unavailable = |package: &Package| {
            if package.key.kind == Kind::Plugin && !catalog.source().is_file() {
                Some("Choose a local catalog for VST3 packages")
            } else {
                package.desktop_unavailable_reason()
            }
        };
        let mut found: Vec<_> = catalog.search(&self.query, self.kind).collect();
        found.sort_by_key(|package| unavailable(package).is_some());
        let count = found.len();
        if count == 0 {
            ui.label("No matching packages.");
        }
        egui::ScrollArea::vertical()
            .id_salt("catalog-results")
            .max_height(248.0)
            .show_rows(ui, 25.0, count, |ui, range| {
                for package in &found[range] {
                    let installed = self.installed.iter().find(|item| item.key == package.key);
                    let unavailable = unavailable(package);
                    let status = if let Some(reason) = unavailable {
                        reason
                    } else if let Some(previous) = installed {
                        if package.is_newer_than(&previous.version, &previous.sha256) {
                            "Update available"
                        } else {
                            "Installed"
                        }
                    } else {
                        "Available"
                    };
                    let selectable = unavailable.is_none() && status != "Installed";
                    ui.push_id((package.key.kind.label(), &package.key.id), |ui| {
                        ui.horizontal(|ui| {
                            checkbox(
                                ui,
                                &mut self.selected_catalog,
                                &package.key,
                                selectable,
                                "Select for installation",
                            );
                            if ui
                                .selectable_label(
                                    self.focus_package.as_ref() == Some(&package.key),
                                    &package.name,
                                )
                                .clicked()
                            {
                                self.focus_package = Some(package.key.clone());
                            }
                            ui.label(package.key.kind.label());
                            if let Some(size) = package.size() {
                                ui.label(byte_label(size));
                            }
                            if package.key.kind == Kind::Plugin && !package.platforms.is_empty() {
                                ui.label(plugin_platforms(package))
                                    .on_hover_text(package.platforms.join(", "));
                            }
                            ui.label(status);
                        })
                    });
                }
            });
        if let Some(package) = self
            .focus_package
            .as_ref()
            .and_then(|key| catalog.packages().iter().find(|item| &item.key == key))
        {
            ui.separator();
            show_package(ui, package);
        }
        if ui
            .add_enabled(
                !self.selected_catalog.is_empty(),
                egui::Button::new(format!(
                    "Review installation ({})",
                    self.selected_catalog.len()
                )),
            )
            .clicked()
        {
            let catalog = catalog.clone();
            let selected: Vec<_> = self.selected_catalog.iter().cloned().collect();
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                store
                    .plan_desktop_install(&catalog, &selected)
                    .map(Outcome::Review)
            });
        }
    }

    fn show_installed(&mut self, ui: &mut Ui, ctx: &Context, store: Store, language: Language) {
        if ui.button("Refresh installed packages").clicked() {
            self.refresh(ctx);
        }
        let mut preview = None;
        egui::ScrollArea::vertical()
            .id_salt("catalog-installed")
            .max_height(370.0)
            .show(ui, |ui| {
                for item in &self.installed {
                    ui.push_id((item.key.kind.label(), &item.key.id), |ui| {
                        ui.horizontal(|ui| {
                            checkbox(
                                ui,
                                &mut self.selected_installed,
                                &item.key,
                                true,
                                "Select for removal",
                            );
                            ui.collapsing(
                                format!(
                                    "{} · {} · {}",
                                    item.name,
                                    item.version,
                                    item.key.kind.label()
                                ),
                                |ui| {
                                    ui.label(format!(
                                        "Publisher: {} · {}",
                                        item.author, item.license
                                    ));
                                    ui.label(format!("Source: {}", item.publisher_source));
                                    ui.label(format!("Catalog: {}", item.catalog_source));
                                    ui.label(format!("Asset: {}", item.asset_source));
                                    ui.label(format!(
                                        "{} · SHA-256 {}",
                                        byte_label(item.size),
                                        item.sha256
                                    ));
                                    if !item.attribution.is_empty() {
                                        ui.label(&item.attribution);
                                    }
                                    if item.key.kind == Kind::SamplePack {
                                        ui.label("Available in the sample browser.");
                                    } else if item.key.kind == Kind::Plugin {
                                        ui.label("Choose this bundle from the VST3 picker to review its contents before scanning.");
                                    }
                                },
                            );
                            let preview_label = match item.key.kind {
                                Kind::Skill => Some("Preview active skill"),
                                Kind::Theme => Some("Preview"),
                                _ => None,
                            };
                            if let Some(label) = preview_label
                                && ui.button(language.text(label)).clicked()
                            {
                                preview = Some((item.key.clone(), item.name.clone()));
                            }
                        });
                    });
                }
            });
        if let Some((key, title)) = preview {
            let store = store.clone();
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                let preview = match key.kind {
                    Kind::Skill => load_skill_preview(&store, &key.id, title)?,
                    Kind::Theme => Preview::Theme {
                        title,
                        data: store.theme_text(&key.id)?.ok_or(Error::Unavailable)?,
                    },
                    _ => return Err(Error::Unavailable),
                };
                Ok(Outcome::Preview(preview))
            });
        }
        if ui
            .add_enabled(
                !self.selected_installed.is_empty(),
                egui::Button::new(format!(
                    "Review removal ({})",
                    self.selected_installed.len()
                )),
            )
            .clicked()
        {
            let selected: Vec<_> = self.selected_installed.iter().cloned().collect();
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                store.plan_desktop_remove(&selected).map(Outcome::Review)
            });
        }
    }

    fn show_bundled_skills(&mut self, ui: &mut Ui, language: Language) {
        let changed = ui
            .horizontal(|ui| {
                let label = ui.label(language.text("Search built-in skills"));
                crate::theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.skill_query)
                        .char_limit(256)
                        .id_salt("built-in-skill-search"),
                )
                .labelled_by(label.id)
                .changed()
            })
            .inner;
        let found: Vec<_> = matching_bundled_skills(&self.skill_query).collect();
        if found.is_empty() {
            ui.label(language.text("No matching built-in skills."));
        }
        let active = match &self.preview {
            Some(Preview::BundledSkill(skill)) => Some(skill.id),
            _ => None,
        };
        let mut results = egui::ScrollArea::vertical()
            .id_salt("built-in-skill-results")
            .max_height(320.0);
        if changed {
            results = results.vertical_scroll_offset(0.0);
        }
        results.show_rows(
            ui,
            ui.spacing().interact_size.y,
            found.len(),
            |ui, range| {
                for &skill in &found[range] {
                    let label = if skill.title == skill.id {
                        skill.title.to_owned()
                    } else {
                        format!("{} · {}", skill.title, skill.id)
                    };
                    if ui
                        .push_id(skill.id, |ui| {
                            ui.add(
                                egui::Button::selectable(active == Some(skill.id), label)
                                    .truncate(),
                            )
                            .on_hover_text(skill.summary)
                        })
                        .inner
                        .clicked()
                    {
                        self.preview = Some(Preview::BundledSkill(skill));
                    }
                }
            },
        );
    }

    fn show_confirmation(&mut self, ctx: &Context) {
        let Some(plan) = &self.confirmation else {
            return;
        };
        let confirm = plan.confirmation();
        let modal = egui::Modal::new(Id::new("distribution-confirmation")).show(ctx, |ui| {
            ui.heading(if confirm == "INSTALL" {
                "Confirm install or update"
            } else {
                "Confirm removal"
            });
            if let Some((source, sha)) = plan.catalog_provenance() {
                ui.label(format!("Catalog: {}", source.description()));
                ui.label(format!("Catalog SHA-256 {sha}"));
                if plan.packages().iter().any(|item| item.key.kind == Kind::Plugin) {
                    ui.label("VST3 bundles contain executable code. Use a trusted catalog. Installation stores them in NDMS only. Scanning or loading requires a separate approval.");
                }
            }
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for item in plan.packages() {
                        if let Some(previous) = self
                            .installed
                            .iter()
                            .find(|previous| previous.key == item.key)
                        {
                            ui.label(format!(
                                "Update {} from {}",
                                previous.name, previous.version
                            ));
                        }
                        show_package(ui, item);
                        ui.separator();
                    }
                    for item in plan.removed() {
                        ui.label(format!(
                            "{} · {} · {}",
                            item.name,
                            item.version,
                            item.key.kind.label()
                        ));
                    }
                });
            ui.label(format!("Type {confirm} to continue."));
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.typed).char_limit(32),
            );
            ui.horizontal(|ui| {
                let run = ui
                    .add_enabled(
                        self.typed == confirm,
                        egui::Button::new(if confirm == "INSTALL" {
                            "Install"
                        } else {
                            "Remove"
                        }),
                    )
                    .clicked();
                let cancel = ui.button("Cancel").clicked();
                (run, cancel)
            })
            .inner
        });
        if modal.inner.0
            && let (Some(store), Some(plan)) = (self.store.clone(), self.confirmation.take())
        {
            let typed = std::mem::take(&mut self.typed);
            self.start(ctx, move |cancel, progress| {
                store
                    .apply(plan, &typed, cancel, progress)
                    .map(|installed| {
                        Outcome::Installed(
                            installed,
                            if confirm == "INSTALL" {
                                "Installation complete."
                            } else {
                                "Removal complete."
                            },
                        )
                    })
            });
        } else if modal.inner.1 || modal.should_close() {
            self.confirmation = None;
            self.typed.clear();
        }
    }

    fn show_preview(&mut self, ctx: &Context, language: Language) {
        let Some(preview) = &self.preview else { return };
        let title = match preview {
            Preview::Theme { title, .. } | Preview::InstalledSkill { title, .. } => title,
            Preview::BundledSkill(skill) => skill.title,
        };
        let scroll_id = match preview {
            Preview::BundledSkill(skill) => ("built-in", skill.id),
            Preview::InstalledSkill { .. } => ("installed", title),
            Preview::Theme { .. } => ("theme", title),
        };
        let mut open = true;
        egui::Window::new(title)
            .id(Id::new("catalog-data-preview"))
            .default_width(560.0)
            .open(&mut open)
            .show(ctx, |ui| {
                match preview {
                    Preview::BundledSkill(skill) => {
                        ui.label(language.text("Built-in reference from the Nota skill registry. Displayed as plain text."));
                        ui.label(format!("{} · {} · {}", skill.author, skill.license, skill.version));
                        ui.label(skill.summary);
                    }
                    Preview::InstalledSkill { .. } => {
                        ui.label(language.text("Installed package. Treat its contents as untrusted."));
                    }
                    Preview::Theme { .. } => {}
                }
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .max_height(410.0)
                    .show(ui, |ui| {
                        match preview {
                            Preview::Theme { data, .. } => show_theme_preview(ui, data),
                            Preview::InstalledSkill { data, .. } => show_skill_text(ui, data, language),
                            Preview::BundledSkill(skill) => show_skill_text(ui, skill.text, language),
                        }
                    });
            });
        if !open {
            self.preview = None;
        }
    }

    fn refresh(&mut self, ctx: &Context) {
        if let Some(store) = self.store.clone() {
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                store.installed().map(|items| Outcome::Installed(items, ""))
            });
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        operation: impl FnOnce(&Cancellation, &mut dyn FnMut(Progress)) -> Result<Outcome, Error>
        + Send
        + 'static,
    ) {
        if self.active.is_some() {
            return;
        }
        let (send, result) = mpsc::sync_channel(1);
        let cancel = Cancellation::default();
        let progress = Arc::new(Mutex::new(None));
        let worker_progress = progress.clone();
        let worker_cancel = cancel.clone();
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("ndms-downloads".into())
            .spawn(move || {
                let outcome = operation(&worker_cancel, &mut |status| {
                    if let Ok(mut progress) = worker_progress.lock() {
                        *progress = Some(status);
                    }
                    ctx.request_repaint();
                });
                let _ = send.send(outcome);
                ctx.request_repaint();
            });
        self.notice = None;
        match worker {
            Ok(_) => {
                self.active = Some(Worker {
                    result,
                    cancel,
                    progress,
                })
            }
            Err(error) => self.notice = Some(Err(error.to_string())),
        }
    }

    fn set_installed(&mut self, items: Vec<Installed>) {
        self.installed = items;
        self.roots_changed = true;
        self.selected_catalog.clear();
        self.selected_installed.clear();
        if !matches!(self.preview, Some(Preview::BundledSkill(_))) {
            self.preview = None;
        }
    }

    fn poll(&mut self) {
        let Some(worker) = &self.active else { return };
        let result = match worker.result.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Downloads worker stopped.".into()),
        };
        self.active = None;
        match result {
            Ok(Outcome::Catalog(catalog)) => {
                self.clear_mcp();
                self.catalog = Some(catalog);
                self.selected_catalog.clear();
                self.focus_package = None;
            }
            Ok(Outcome::Installed(items, message)) => {
                if self.installed != items {
                    self.clear_mcp();
                }
                self.set_installed(items);
                if !message.is_empty() {
                    self.notice = Some(Ok(message.into()));
                }
            }
            Ok(Outcome::Review(plan)) => {
                self.confirmation = Some(plan);
                self.typed.clear();
            }
            Ok(Outcome::Preview(preview)) => self.preview = Some(preview),
            Err(error) => self.notice = Some(Err(error)),
        }
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        self.clear_mcp();
        if let Some(worker) = &self.active {
            worker.cancel.cancel();
        }
    }
}

fn matching_bundled_skills(query: &str) -> impl Iterator<Item = BundledSkill> {
    let query = query.to_lowercase();
    bundled_skills().filter(move |skill| {
        query.split_whitespace().all(|term| {
            [skill.id, skill.title, skill.kind, skill.summary]
                .into_iter()
                .chain(skill.tags.iter().copied())
                .any(|field| field.to_lowercase().contains(term))
        })
    })
}

fn load_skill_preview(store: &Store, id: &str, title: String) -> Result<Preview, Error> {
    let bundled = bundled_skills().find(|skill| skill.id == id);
    match store.skill_text(id, bundled.map(|skill| (skill.version, skill.text)))? {
        Some(Cow::Owned(data)) => Ok(Preview::InstalledSkill { title, data }),
        Some(Cow::Borrowed(_)) => bundled.map(Preview::BundledSkill).ok_or(Error::Unavailable),
        None => Err(Error::Unavailable),
    }
}

fn show_skill_text(ui: &mut Ui, data: &str, language: Language) {
    let text = skill_preview_text(data);
    ui.add(egui::Label::new(text).wrap().selectable(true));
    if text.len() < data.len() {
        ui.label(language.text("Preview shortened."));
    }
}

fn skill_preview_text(data: &str) -> &str {
    &data[..data.floor_char_boundary(MAX_SKILL_PREVIEW_BYTES)]
}

fn show_theme_preview(ui: &mut Ui, data: &str) {
    if let Ok(data) = serde_json::from_str::<serde_json::Value>(data)
        && let Some(colors) = data["colors"].as_object()
    {
        for (name, color) in colors {
            ui.horizontal(|ui| {
                if let Some(color) = color.as_str().and_then(parse_color) {
                    ui.colored_label(color, "■");
                }
                ui.label(name);
            });
        }
    } else {
        ui.label(data);
    }
}

fn checkbox(ui: &mut Ui, selected: &mut BTreeSet<Key>, key: &Key, enabled: bool, name: &str) {
    let mut checked = selected.contains(key);
    let response = ui
        .add_enabled(enabled, egui::Checkbox::without_text(&mut checked))
        .on_hover_text(name);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, checked, name)
    });
    if response.changed() {
        if checked {
            selected.insert(key.clone());
        } else {
            selected.remove(key);
        }
    }
}

fn plugin_platforms(package: &Package) -> String {
    [("macos", "Mac"), ("windows", "Windows"), ("linux", "Linux")]
        .into_iter()
        .filter_map(|(prefix, label)| {
            package
                .platforms
                .iter()
                .any(|platform| platform.split('-').next() == Some(prefix))
                .then_some(label)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn show_package(ui: &mut Ui, package: &Package) {
    ui.strong(format!(
        "{} · {} · {}",
        package.name,
        package.version,
        package.key.kind.label()
    ));
    if !package.description.is_empty() {
        ui.label(&package.description);
    }
    if !package.author.is_empty() || !package.license.is_empty() {
        ui.label(format!(
            "Publisher: {} · {}",
            package.author, package.license
        ));
    }
    if !package.publisher_source.is_empty() {
        ui.label(format!("Source: {}", package.publisher_source));
    }
    if let Some((size, hash)) = package.size().zip(package.sha256()) {
        ui.label(format!("{} · SHA-256 {hash}", byte_label(size)));
    }
    if let Some(asset) = package.asset_location().filter(|asset| !asset.is_empty()) {
        ui.label(format!("Asset: {asset}"));
    }
    if !package.platforms.is_empty() {
        ui.label(format!("Platforms: {}", package.platforms.join(", ")));
    }
    if !package.attribution.is_empty() {
        ui.label(&package.attribution);
    }
}

fn byte_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KiB", bytes as f64 / 1024.0);
    }
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn parse_color(hex: &str) -> Option<Color32> {
    let hex = hex.strip_prefix('#')?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    let r = (value >> 16) as u8;
    let g = (value >> 8) as u8;
    let b = value as u8;
    match hex.len() {
        6 => Some(Color32::from_rgb(r, g, b)),
        8 => Some(Color32::from_rgba_unmultiplied(
            r,
            g,
            b,
            (value >> 24) as u8,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn bundled_search_and_preview_need_no_installed_store() {
        let downloads = Downloads::new(None);
        assert!(downloads.view == View::BuiltInSkills);
        let skills: Vec<_> = matching_bundled_skills(" ").collect();
        assert_eq!(skills.len(), 141);
        assert_eq!(
            skills
                .iter()
                .map(|skill| skill.id)
                .collect::<BTreeSet<_>>()
                .len(),
            141
        );
        assert!(skills.iter().all(|skill| {
            !skill_preview_text(skill.text).is_empty()
                && skill_preview_text(skill.text) == skill.text
        }));
        let hits: Vec<_> = matching_bundled_skills("LINEAR  eq-8 DEVICE").collect();
        assert_eq!(hits.len(), 1);
        let eq = hits[0];
        assert_eq!(eq.title, "Nota EQ-8");
        assert_eq!(eq.license, "CC-BY-4.0");
        assert!(eq.text.contains("eight-band parametric EQ"));
        assert_eq!(matching_bundled_skills("no-such-catalog-entry").count(), 0);
    }

    #[test]
    fn installed_preview_uses_newer_verified_text_and_reverts_on_removal() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().into());
        let directory = ".package-0123456789ab";
        let path = root.path().join(directory);
        fs::create_dir(&path).unwrap();
        let file = path.join("SKILL.md");
        let literal = "Local document. [Read](https://invalid.example/)\n";
        fs::write(&file, literal).unwrap();
        let key = Key {
            kind: Kind::Skill,
            id: "nota-eq-8".into(),
        };
        let mut installed = serde_json::json!({
            "key": key, "name": "Local EQ", "version": "",
            "license": "CC-BY-4.0", "author": "Test author", "attribution": "",
            "publisherSource": "", "catalogSource": "", "assetSource": "",
            "sha256": "00".repeat(32), "catalogSha256": "00".repeat(32),
            "size": literal.len(), "installedAt": 0, "directory": directory,
            "primarySha256": "9b667ea879f635558f2a2f25d321a9d0aadaa03c97ab64e77aef28ca15620931",
        });
        let receipt = root.path().join("installed.json");
        let preview = || load_skill_preview(&store, &key.id, "Local EQ".into());
        for version in ["0.9", "1.0", "2.0"] {
            installed["version"] = version.into();
            fs::write(
                &receipt,
                serde_json::json!({"installed": [installed]}).to_string(),
            )
            .unwrap();
            if version == "2.0" {
                assert!(
                    matches!(preview().unwrap(), Preview::InstalledSkill { title, data }
                    if title == "Local EQ" && data == literal)
                );
            } else {
                assert!(matches!(preview().unwrap(), Preview::BundledSkill(skill)
                    if skill.id == "nota-eq-8" && skill.title == "Nota EQ-8"));
            }
        }
        fs::write(file, "Changed after verification").unwrap();
        assert!(matches!(preview(), Err(Error::Invalid(_))));
        let plan = store.plan_remove(std::slice::from_ref(&key)).unwrap();
        store
            .apply(plan, "REMOVE", &Cancellation::default(), |_| {})
            .unwrap();
        assert!(matches!(preview().unwrap(), Preview::BundledSkill(skill)
            if skill.text.contains("eight-band parametric EQ")));
    }

    #[test]
    fn skill_preview_remains_utf8_at_the_size_limit() {
        let mut text = "x".repeat(MAX_SKILL_PREVIEW_BYTES - 1);
        text.push_str("資料");
        assert_eq!(
            skill_preview_text(&text),
            &text[..MAX_SKILL_PREVIEW_BYTES - 1]
        );
        assert_eq!(skill_preview_text("資料"), "資料");
    }
}
