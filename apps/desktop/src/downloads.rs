// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
};

use eframe::egui::{self, Color32, Context, Id, Ui};
use ndms_catalog::{
    Cancellation, Catalog, Error, Installed, Key, Kind, Package, Plan, Progress, Source, Store,
};

mod mcp;

const BUNDLED_SKILL: &str =
    include_str!("../../../crates/mcp/resources/skills/workflow/gain-staging.md");
const BUNDLED_ID: &str = "gain-staging";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Catalog,
    Installed,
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

struct Preview {
    title: String,
    kind: Kind,
    data: String,
}

impl Downloads {
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        Self {
            store: state_root.map(|root| Store::new(root.join("catalog"))),
            initializing: true,
            view: View::Catalog,
            catalog: None,
            source_input: String::new(),
            installed: Vec::new(),
            roots_changed: false,
            query: String::new(),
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

    pub(crate) fn show(&mut self, ctx: &Context, open: &mut bool) {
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
        egui::Window::new("Downloads")
            .default_width(720.0)
            .open(open)
            .show(ctx, |ui| {
                let Some(store) = self.store.clone() else {
                    ui.label("Downloads need an NDMS storage folder.");
                    return;
                };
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
                    ui.selectable_value(&mut self.view, View::Catalog, "Catalog");
                    ui.selectable_value(&mut self.view, View::Installed, "Installed");
                });
                ui.add_enabled_ui(self.active.is_none(), |ui| match self.view {
                    View::Catalog => self.show_catalog(ui, ctx, store),
                    View::Installed => self.show_installed(ui, ctx, store),
                });
            });
        self.show_confirmation(ctx);
        self.show_preview(ctx);
    }

    fn show_catalog(&mut self, ui: &mut Ui, ctx: &Context, store: Store) {
        ui.horizontal(|ui| {
            if ui.button("Open local index…").clicked()
                && let Some(path) = rfd::FileDialog::new()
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
                    ui.selectable_value(&mut self.kind, None, "All types");
                    for kind in [Kind::Plugin, Kind::SamplePack, Kind::Theme, Kind::Skill] {
                        ui.selectable_value(&mut self.kind, Some(kind), kind.label());
                    }
                });
        });
        let found: Vec<_> = catalog.search(&self.query, self.kind).collect();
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
                    let unavailable = package.unavailable_reason();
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
                store.plan_install(&catalog, &selected).map(Outcome::Review)
            });
        }
    }

    fn show_installed(&mut self, ui: &mut Ui, ctx: &Context, store: Store) {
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
                                    }
                                },
                            );
                            if matches!(item.key.kind, Kind::Theme | Kind::Skill)
                                && ui.button("Preview").clicked()
                            {
                                preview = Some((item.key.clone(), item.name.clone()));
                            }
                        });
                    });
                }
            });
        let bundled = Key {
            kind: Kind::Skill,
            id: BUNDLED_ID.into(),
        };
        if !self.installed.iter().any(|item| item.key == bundled) {
            ui.horizontal(|ui| {
                ui.label("Gain Staging · Built-in skill");
                if ui.button("Preview").clicked() {
                    preview = Some((bundled, "Gain Staging".into()));
                }
            });
        }
        if let Some((key, title)) = preview {
            let store = store.clone();
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                let data = match key.kind {
                    Kind::Skill => store
                        .skill_text(
                            &key.id,
                            (key.id == BUNDLED_ID).then_some(("1.0.0", BUNDLED_SKILL)),
                        )?
                        .map(|data| data.into_owned()),
                    Kind::Theme => store.theme_text(&key.id)?,
                    _ => None,
                }
                .ok_or(Error::Unavailable)?;
                Ok(Outcome::Preview(Preview {
                    title,
                    data,
                    kind: key.kind,
                }))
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
                store.plan_remove(&selected).map(Outcome::Review)
            });
        }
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

    fn show_preview(&mut self, ctx: &Context) {
        let Some(preview) = &self.preview else { return };
        let mut open = true;
        egui::Window::new(&preview.title)
            .id(Id::new("catalog-data-preview"))
            .default_width(560.0)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(410.0)
                    .show(ui, |ui| {
                        if preview.kind == Kind::Theme
                            && let Ok(data) =
                                serde_json::from_str::<serde_json::Value>(&preview.data)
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
                            ui.label(&preview.data);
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
        self.preview = None;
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
