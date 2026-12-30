// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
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
use ndms_mcp::{BundledSkill, SkillDocument, SkillSource, bundled_skills};
use semver::Version;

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
#[cfg_attr(
    not(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )),
    path = "downloads/project_plugins_unavailable.rs"
)]
mod project_plugins;

const MAX_SKILL_PREVIEW_BYTES: usize = 32 * 1024;

const PUBLIC_CATALOGS: [(Kind, &str); 4] = [
    (Kind::Plugin, "Plug-ins"),
    (Kind::SamplePack, "Sample packs"),
    (Kind::Theme, "Themes"),
    (Kind::Skill, "Skills"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    All,
    EntryKinds(&'static [&'static str]),
    Installed,
}

impl Category {
    fn for_registry(kind: Kind) -> &'static [(&'static str, Self)] {
        use Category::{All, EntryKinds, Installed};
        match kind {
            Kind::Plugin => &[
                ("All", All),
                ("Instruments", EntryKinds(&["instrument"])),
                ("Effects", EntryKinds(&["effect", "midi", "bundle"])),
                ("Installed", Installed),
            ],
            Kind::SamplePack => &[
                ("All", All),
                ("One-shots", EntryKinds(&["one-shots", "loops", "mixed"])),
                ("Instruments", EntryKinds(&["multisample"])),
                ("Installed", Installed),
            ],
            Kind::Theme => &[
                ("All", All),
                ("Dark", EntryKinds(&["dark"])),
                ("Light", EntryKinds(&["light"])),
            ],
            Kind::Skill => &[
                ("All", All),
                ("Device", EntryKinds(&["device"])),
                ("Plug-in", EntryKinds(&["plugin"])),
                ("Genre", EntryKinds(&["genre"])),
                ("Workflow", EntryKinds(&["workflow"])),
                ("Installed", Installed),
            ],
        }
    }

    fn matches(self, package: &Package, installed: &[Installed]) -> bool {
        match self {
            Self::All => true,
            Self::EntryKinds(kinds) => kinds.contains(&package.entry_kind.as_str()),
            Self::Installed => installed.iter().any(|item| item.key == package.key),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Catalog,
    ProjectPlugins,
    Installed,
    BuiltInSkills,
}

pub(crate) struct Downloads {
    project_plugins: project_plugins::Panel,
    store: Option<Store>,
    logs: Option<PathBuf>,
    initializing: bool,
    view: View,
    catalog: Option<Catalog>,
    /// Plug-ins for this computer in the last catalog that listed plug-ins.
    plugins: Option<Vec<Key>>,
    source_input: String,
    installed: Vec<Installed>,
    roots_changed: bool,
    changed_sample_packs: BTreeSet<PathBuf>,
    query: String,
    skill_query: String,
    kind: Option<Kind>,
    category: Category,
    focus_package: Option<Key>,
    selected_catalog: BTreeSet<Key>,
    incompatible_themes: BTreeSet<Key>,
    selected_installed: BTreeSet<Key>,
    confirmation: Option<Plan>,
    typed: String,
    active: Option<Worker>,
    notice: Option<Result<String, Error>>,
    preview: Option<Preview>,
    mcp: mcp::Sharing,
}

fn includes_sample_pack(plan: &Plan) -> bool {
    plan.packages()
        .iter()
        .any(|item| item.key.kind == Kind::SamplePack)
        || plan
            .removed()
            .iter()
            .any(|item| item.key.kind == Kind::SamplePack)
}

#[cfg(test)]
impl Downloads {
    /// Block until the running download, install or review has an answer for the next frame.
    fn wait_for_worker(&mut self) {
        if let Some(worker) = &mut self.active {
            crate::record::stepped::wait_for_result(&mut worker.result);
        }
    }

    pub(crate) fn set_test_catalog(&mut self, catalog: Catalog) {
        self.initializing = false;
        self.catalog = Some(catalog);
    }

    pub(crate) fn select_focused_for_test(&mut self) {
        if let Some(key) = self.focus_package.clone() {
            self.selected_catalog.insert(key);
        }
    }

    pub(crate) fn type_confirmation_for_test(&mut self, text: &str) {
        self.typed = text.to_owned();
    }

    pub(crate) fn wait_for_worker_for_test(&mut self) {
        self.wait_for_worker();
    }
}

struct Worker {
    tracks_sample_folder: bool,
    result: mpsc::Receiver<Result<Outcome, Error>>,
    cancel: Cancellation,
    progress: Arc<Mutex<Option<Progress>>>,
}

enum Outcome {
    /// The installed packages and the plug-in list of the last visit.
    Opened(Vec<Installed>, Option<Catalog>),
    Plugin(project_plugins::Ready),
    Catalog(Catalog, BTreeSet<Key>),
    Installed(Vec<Installed>, String),
    Review(Plan),
    Preview(Preview),
}

fn load_catalog(source: Source, cancel: &Cancellation) -> Result<Outcome, Error> {
    check_catalog(Catalog::load(source, cancel)?, cancel)
}

fn check_catalog(catalog: Catalog, cancel: &Cancellation) -> Result<Outcome, Error> {
    let mut incompatible = BTreeSet::new();
    if catalog.source().registry_kind() == Some(Kind::Theme) {
        for package in catalog.packages() {
            cancel.check()?;
            if !appearance_compatible(package) {
                incompatible.insert(package.key.clone());
            }
        }
    }
    Ok(Outcome::Catalog(catalog, incompatible))
}

fn saved_note(saved: ndms_catalog::Saved, language: Language) -> String {
    let time = chrono::DateTime::<chrono::Local>::from(saved.fetched);
    language
        .text(if saved.offline {
            "Could not reach the registry. This list was saved on {time}."
        } else {
            "This list was saved on {time}."
        })
        .replace("{time}", &time.format("%Y-%m-%d %H:%M").to_string())
}

fn appearance_compatible(package: &Package) -> bool {
    package
        .inline_theme_text()
        .is_ok_and(|data| ndms_mcp::ThemeDraft::parse(data).is_ok())
}

enum Preview {
    Theme {
        title: String,
        data: String,
        draft: Option<Box<ndms_mcp::ThemeDraft>>,
    },
    InstalledSkill {
        title: String,
        data: String,
    },
    BundledSkill(BundledSkill),
}

impl Preview {
    fn theme(title: String, data: String) -> Self {
        let draft = ndms_mcp::ThemeDraft::parse(&data).ok().map(Box::new);
        Self::Theme { title, data, draft }
    }
}

impl Downloads {
    pub(crate) fn new(state_root: Option<&Path>) -> Self {
        Self {
            project_plugins: project_plugins::Panel::default(),
            store: state_root.map(|root| Store::new(root.join("catalog"))),
            logs: state_root.map(|root| root.join(crate::settings::storage::LOGS)),
            initializing: true,
            view: if state_root.is_some() {
                View::Catalog
            } else {
                View::BuiltInSkills
            },
            catalog: None,
            plugins: None,
            source_input: String::new(),
            installed: Vec::new(),
            roots_changed: false,
            changed_sample_packs: BTreeSet::new(),
            query: String::new(),
            skill_query: String::new(),
            kind: None,
            category: Category::All,
            focus_package: None,
            selected_catalog: BTreeSet::new(),
            incompatible_themes: BTreeSet::new(),
            selected_installed: BTreeSet::new(),
            confirmation: None,
            typed: String::new(),
            active: None,
            notice: None,
            preview: None,
            mcp: mcp::Sharing::default(),
        }
    }

    pub(crate) fn open_sample_pack(&mut self, pack_id: &str) {
        self.view = View::Catalog;
        self.kind = Some(Kind::SamplePack);
        self.category = Category::All;
        let matched = self.catalog.as_ref().and_then(|catalog| {
            catalog
                .packages()
                .iter()
                .find(|package| package.key.kind == Kind::SamplePack && package.key.id == pack_id)
                .map(|package| package.key.clone())
        });
        if let Some(key) = matched {
            self.focus_package = Some(key);
            self.query.clear();
        } else {
            self.focus_package = None;
            self.query = pack_id.to_owned();
        }
    }

    pub(crate) fn set_sample_folder(&mut self, folder: Option<&Path>) {
        if !self
            .store
            .as_mut()
            .is_some_and(|store| store.set_sample_folder(folder))
        {
            return;
        }
        if let Some(worker) = &self.active
            && worker.tracks_sample_folder
        {
            worker.cancel.cancel();
        }
        if self.confirmation.as_ref().is_some_and(includes_sample_pack) {
            self.confirmation = None;
            self.typed.clear();
            self.notice = Some(Err(Error::Invalid(
                "Samples location changed. Review the selection again.",
            )));
        }
    }

    pub(crate) fn sync_sample_roots(
        &mut self,
        ctx: &Context,
        browser: &mut crate::browser::BrowserState,
    ) -> bool {
        let Some(store) = &self.store else {
            return false;
        };
        if !std::mem::take(&mut self.roots_changed) {
            return false;
        }
        // External paths in receipts must never become independent scan permissions.
        let legacy = self
            .installed
            .iter()
            .filter(|item| item.key.kind == Kind::SamplePack && item.sample_path().is_none())
            .map(|item| store.data_path(item))
            .collect();
        browser.refresh_sample_packs(ctx, std::mem::take(&mut self.changed_sample_packs));
        browser.set_pack_roots(ctx, legacy);
        true
    }

    fn show(
        &mut self,
        ctx: &Context,
        open: &mut bool,
        language: Language,
        project: Option<(
            &ndms_session::ProjectSession,
            &crate::devices_editor::DeviceEditor,
        )>,
    ) -> bool {
        self.poll();
        self.check_project_review(project.map(|(session, _)| session.stamp()), *open);
        if std::mem::take(&mut self.initializing)
            && let Some(store) = self.store.clone()
        {
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                let saved = store.saved_catalog(Kind::Plugin, cancel);
                store.installed().map(|items| Outcome::Opened(items, saved))
            });
        }
        if !*open {
            self.confirmation = None;
            self.typed.clear();
            self.preview = None;
            return false;
        }
        let mut manage_models = false;
        egui::Window::new(language.text("Downloads"))
            .id(Id::new("downloads"))
            .default_width(720.0)
            .open(open)
            .show(ctx, |ui| {
                if let Some(notice) = &self.notice {
                    // PreferencesWindow.Store.cs:351
                    match notice {
                        Ok(text) => {
                            ui.colored_label(crate::theme::role("TextSecondary"), text);
                        }
                        Err(error) => {
                            ui.colored_label(
                                crate::theme::role("TextSecondary"),
                                explain(error, language),
                            );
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
                    if ui.button(loc("Cancel operation")).clicked() {
                        worker.cancel.cancel();
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.view, View::Catalog, language.text("Catalog"));
                    if project.is_some() {
                        ui.selectable_value(
                            &mut self.view,
                            View::ProjectPlugins,
                            loc("Project VST3"),
                        );
                    }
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
                    manage_models = ui
                        .add_enabled(self.active.is_none(), egui::Button::new(loc("AI models…")))
                        .clicked();
                });
                if self.view == View::BuiltInSkills {
                    self.show_bundled_skills(ui, language);
                } else if let Some(store) = self.store.clone() {
                    ui.add_enabled_ui(self.active.is_none(), |ui| {
                        if self.view == View::ProjectPlugins
                            && let Some((session, editor)) = project
                        {
                            self.show_project_plugins(ui, ctx, store, session, editor);
                        } else if self.view == View::Catalog {
                            let public_kind = self
                                .catalog
                                .as_ref()
                                .and_then(|catalog| catalog.source().registry_kind());
                            self.show_catalog(ui, ctx, store, public_kind, language);
                        } else {
                            self.show_installed(ui, ctx, store, language);
                        }
                    });
                } else {
                    ui.label(language.text("Downloads need an NDMS storage folder."));
                }
            });
        self.show_confirmation(ctx, language);
        self.show_preview(ctx, language);
        manage_models
    }

    fn show_catalog(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        store: Store,
        public_kind: Option<Kind>,
        language: Language,
    ) {
        ui.horizontal(|ui| {
            if ui.button(loc("Open local index…")).clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .add_filter("Catalog", &["json"])
                    .pick_file()
            {
                self.start(ctx, move |cancel, _| {
                    load_catalog(Source::file(&path)?, cancel)
                });
            }
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.source_input)
                    .hint_text(loc("http://127.0.0.1:PORT/index.json"))
                    .char_limit(1024)
                    .desired_width(275.0)
                    .id_salt("downloads-loopback-source"),
            );
            if ui
                .add_enabled(
                    !self.source_input.trim().is_empty(),
                    egui::Button::new(loc("Load loopback")),
                )
                .clicked()
            {
                let input = self.source_input.trim().to_owned();
                self.start(ctx, move |cancel, _| {
                    load_catalog(Source::loopback(&input)?, cancel)
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Fetch an index from nota-daw.github.io"));
            for (kind, label) in PUBLIC_CATALOGS {
                let source = Source::nota(kind);
                if ui
                    .button(label)
                    .on_hover_text(source.description())
                    .clicked()
                {
                    self.load_public(ctx, store.clone(), kind, false);
                }
            }
        });
        if let Some(kind) = public_kind {
            let saved = self.catalog.as_ref().and_then(Catalog::saved);
            let refresh = ui.horizontal_wrapped(|ui| {
                if let Some(saved) = saved {
                    ui.weak(saved_note(saved, language));
                }
                ui.button(language.text("Refresh list")).clicked()
            });
            if refresh.inner {
                self.load_public(ctx, store.clone(), kind, true);
            }
        }
        let Some(catalog) = &self.catalog else {
            ui.label(loc(
                "Choose a local or public catalog, or a loopback test server.",
            ));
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
                    .hint_text(loc("Search packages"))
                    .char_limit(256),
            );
            if public_kind.is_none() {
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
            }
        });
        if let Some(kind) = public_kind {
            ui.horizontal_wrapped(|ui| {
                for &(label, category) in Category::for_registry(kind) {
                    let count = catalog
                        .search("", Some(kind))
                        .filter(|package| category.matches(package, &self.installed))
                        .count();
                    let count = egui::RichText::new(count.to_string()).small();
                    let button =
                        egui::Button::selectable(self.category == category, (label, count));
                    if ui.add(button).clicked() {
                        self.category = category;
                    }
                }
            });
        }
        let unavailable = |package: &Package| {
            if self.incompatible_themes.contains(&package.key) {
                Some("Preview only. Incompatible with Appearance")
            } else {
                catalog.desktop_unavailable_reason(package)
            }
        };
        let mut found: Vec<_> = catalog
            .search(&self.query, public_kind.or(self.kind))
            .filter(|package| {
                public_kind.is_none() || self.category.matches(package, &self.installed)
            })
            .collect();
        found.sort_by_cached_key(|package| unavailable(package).is_some());
        let available = found.partition_point(|package| unavailable(package).is_none());
        let heading = public_kind == Some(Kind::Plugin) && available < found.len();
        let count = found.len() + usize::from(heading);
        if count == 0 {
            ui.label(loc("No matching packages."));
        }
        egui::ScrollArea::vertical()
            .id_salt("catalog-results")
            .max_height(248.0)
            .show_rows(ui, 42.0, count, |ui, range| {
                for row in range {
                    if heading && row == available {
                        let count = found.len() - available;
                        ui.weak(format!("Not available for this computer ({count})"));
                        continue;
                    }
                    let package = found[row - usize::from(heading && row > available)];
                    let installed = self.installed.iter().find(|item| item.key == package.key);
                    let unavailable = unavailable(package);
                    let update;
                    let (status, selectable) = if let Some(reason) = unavailable {
                        (reason, false)
                    } else if let Some(previous) = installed {
                        if catalog.can_update(package, previous) {
                            update = format!("Update to {}", package.version);
                            (update.as_str(), true)
                        } else if package.version != previous.version {
                            ("Different version installed", false)
                        } else {
                            ("Installed", false)
                        }
                    } else if included_skill(package) {
                        ("Built-in", false)
                    } else {
                        ("Available", true)
                    };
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
                        });
                        let description = egui::RichText::new(&package.description).small();
                        ui.add(egui::Label::new(description.weak()).truncate());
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
            if package.key.kind == Kind::Theme && ui.button(loc("Preview theme")).clicked() {
                match package.inline_theme_text() {
                    Ok(data) => {
                        self.preview = Some(Preview::theme(package.name.clone(), data.to_owned()));
                        self.notice = None;
                    }
                    Err(error) => {
                        self.preview = None;
                        self.notice = Some(Err(error));
                    }
                }
            }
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
            let packs = selected.iter().any(|key| key.kind == Kind::SamplePack);
            self.start_job(ctx, packs, move |cancel, _| {
                cancel.check()?;
                let plan = store.plan_desktop_install(&catalog, &selected)?;
                if catalog.source().registry_kind() == Some(Kind::Theme) {
                    for package in plan.packages() {
                        cancel.check()?;
                        if !appearance_compatible(package) {
                            return Err(Error::Invalid(
                                "A selected theme is incompatible with Appearance",
                            ));
                        }
                    }
                }
                Ok(Outcome::Review(plan))
            });
        }
    }

    fn show_installed(&mut self, ui: &mut Ui, ctx: &Context, store: Store, language: Language) {
        if ui.button(loc("Refresh installed packages")).clicked() {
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
                                        if let Some(path) = item.sample_path() {
                                            ui.label(path.display().to_string());
                                        } else {
                                            ui.label(loc("Stored in the NDMS catalog."));
                                        }
                                    } else if item.key.kind == Kind::Plugin {
                                        ui.label(loc("Choose this bundle from the VST3 picker to review its contents before scanning."));
                                        if let Some(text) = skipped_items(item, language) {
                                            ui.label(text);
                                        }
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
                                preview = Some(item.clone());
                            }
                        });
                    });
                }
            });
        if let Some(item) = preview {
            let store = store.clone();
            self.start(ctx, move |cancel, _| {
                cancel.check()?;
                let preview = match item.key.kind {
                    Kind::Skill
                        if item.catalog_source == Source::nota(Kind::Skill).description() =>
                    {
                        official_skill_preview(&store, &item.key.id, item.name)?
                    }
                    Kind::Skill => load_skill_preview(&store, &item.key.id, item.name)?,
                    Kind::Theme => Preview::theme(
                        item.name,
                        store.theme_text(&item.key.id)?.ok_or(Error::Unavailable)?,
                    ),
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
            let packs = selected.iter().any(|key| key.kind == Kind::SamplePack);
            self.start_job(ctx, packs, move |cancel, _| {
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

    fn show_confirmation(&mut self, ctx: &Context, language: Language) {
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
                    ui.label(loc("VST3 bundles contain executable code. Use a trusted catalog. Installation stores them in NDMS only. Scanning or loading requires a separate approval."));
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
                        show_reviewed_package(ui, item, language);
                        if let Some(path) = plan.sample_path(&item.key) {
                            ui.label(loc("Install in"));
                            ui.label(path.display().to_string());
                        } else if item.key.kind == Kind::SamplePack {
                            ui.label(loc("Install in the NDMS catalog."));
                        }
                        ui.separator();
                    }
                    for item in plan.removed() {
                        ui.label(format!(
                            "{} · {} · {}",
                            item.name,
                            item.version,
                            item.key.kind.label()
                        ));
                        if let Some(path) = item.sample_path() {
                            ui.label(path.display().to_string());
                        }
                    }
                });
            if plan.prior_installations().iter().any(|old| plan.sample_path(&old.key).is_some()) {
                ui.label(loc("The previous pack stays in a hidden .ndms-retired folder in Downloaded. Modified packs cannot be replaced or removed."));
            }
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
                let cancel = ui.button(loc("Cancel")).clicked();
                (run, cancel)
            })
            .inner
        });
        if modal.inner.0
            && let (Some(store), Some(plan)) = (self.store.clone(), self.confirmation.take())
        {
            let typed = std::mem::take(&mut self.typed);
            let logs = self.logs.clone();
            self.start_job(ctx, includes_sample_pack(&plan), move |cancel, progress| {
                let added: BTreeSet<_> = plan
                    .packages()
                    .iter()
                    .map(|item| item.key.clone())
                    .collect();
                let installed = store.apply(plan, &typed, cancel, progress)?;
                let mut message = String::from(if confirm == "INSTALL" {
                    "Installation complete."
                } else {
                    "Removal complete."
                });
                for item in installed.iter().filter(|item| added.contains(&item.key)) {
                    if let Some(text) = skipped_items(item, Language::English) {
                        let text = format!("{} {}: {text}", item.name, item.version);
                        message.push('\n');
                        message.push_str(&text);
                        // The receipt keeps the same facts, so a log that fails loses nothing.
                        if let Some(logs) = &logs {
                            let _ = append_log(logs, &text);
                        }
                    }
                }
                Ok(Outcome::Installed(installed, message))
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
                    Preview::Theme { draft: Some(draft), .. } => crate::settings::catalog_theme_card(ui, draft),
                    Preview::Theme { draft: None, .. } => {
                        ui.label(loc("Partial palette. This theme cannot be selected in Appearance."));
                    }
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
                store
                    .installed()
                    .map(|items| Outcome::Installed(items, String::new()))
            });
        }
    }

    /// Only a press of the user calls this. A list from the last day needs no network.
    fn load_public(&mut self, ctx: &Context, store: Store, kind: Kind, refresh: bool) {
        self.start(ctx, move |cancel, _| {
            check_catalog(store.public_catalog(kind, refresh, cancel)?, cancel)
        });
    }

    fn start(
        &mut self,
        ctx: &Context,
        operation: impl FnOnce(&Cancellation, &mut dyn FnMut(Progress)) -> Result<Outcome, Error>
        + Send
        + 'static,
    ) {
        self.start_job(ctx, false, operation);
    }

    fn start_job(
        &mut self,
        ctx: &Context,
        tracks_sample_folder: bool,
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
                    tracks_sample_folder,
                    result,
                    cancel,
                    progress,
                })
            }
            Err(error) => self.notice = Some(Err(error.into())),
        }
    }

    fn set_catalog(&mut self, catalog: Catalog) {
        let plugins = || {
            let packages = catalog.packages().iter();
            packages.filter(|package| package.key.kind == Kind::Plugin)
        };
        if catalog.source().registry_kind() == Some(Kind::Plugin) || plugins().next().is_some() {
            self.plugins = Some(
                plugins()
                    .filter(|package| package.desktop_unavailable_reason().is_none())
                    .map(|package| package.key.clone())
                    .collect(),
            );
        }
        self.catalog = Some(catalog);
    }

    /// Plug-ins from the loaded catalog that are not installed. `None` before the first catalog.
    pub(crate) fn installable_plugins(&self) -> Option<usize> {
        let missing = |key: &&Key| !self.installed.iter().any(|item| &item.key == *key);
        Some(self.plugins.as_ref()?.iter().filter(missing).count())
    }

    /// Returns true when the user opens the Downloads window.
    pub(crate) fn show_settings_page(
        &self,
        ui: &mut Ui,
        window_open: bool,
        language: Language,
    ) -> bool {
        ui.label(match self.installable_plugins() {
            Some(count) => language
                .text("Plug-ins you can install: {count}")
                .replace("{count}", &count.to_string()),
            None => language
                .text(
                    "Load the plug-in catalog in Downloads to count the plug-ins you can install.",
                )
                .into(),
        });
        let opened = ui.button(language.text("Open Downloads…")).clicked();
        if window_open {
            ui.small(language.text("Apply or cancel these settings to use Downloads."));
        }
        opened
    }

    fn set_installed(&mut self, items: Vec<Installed>) {
        for item in self.installed.iter().chain(&items) {
            if let Some(pack) = item.sample_path()
                && !(self.installed.contains(item) && items.contains(item))
            {
                self.changed_sample_packs.insert(pack.to_owned());
            }
        }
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
            Ok(Ok(Outcome::Review(_))) if worker.cancel.check().is_err() => Err(Error::Cancelled),
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Error::Invalid("Downloads worker stopped."))
            }
        };
        self.active = None;
        match result {
            Ok(Outcome::Opened(items, saved)) => {
                if self.installed != items {
                    self.clear_mcp();
                }
                self.set_installed(items);
                if let Some(catalog) = saved {
                    self.set_catalog(catalog);
                }
            }
            Ok(Outcome::Plugin(ready)) => self.project_plugins.ready = Some(ready),
            Ok(Outcome::Catalog(catalog, incompatible)) => {
                self.clear_mcp();
                self.incompatible_themes = incompatible;
                if catalog.source().registry_kind().is_some()
                    && self.catalog.as_ref().map(Catalog::source) != Some(catalog.source())
                {
                    self.kind = None;
                    self.category = Category::All;
                    self.query.clear();
                }
                if matches!(self.preview, Some(Preview::Theme { .. })) {
                    self.preview = None;
                }
                self.set_catalog(catalog);
                self.selected_catalog.clear();
                self.focus_package = None;
            }
            Ok(Outcome::Installed(items, message)) => {
                if self.installed != items {
                    self.clear_mcp();
                }
                self.set_installed(items);
                if !message.is_empty() {
                    self.notice = Some(Ok(message));
                }
            }
            Ok(Outcome::Review(plan)) => {
                self.confirmation = Some(plan);
                self.typed.clear();
            }
            Ok(Outcome::Preview(preview)) => self.preview = Some(preview),
            Err(error) => {
                if !matches!(error, Error::Cancelled) {
                    crate::daily_log::error("Downloads · the last task failed");
                }
                self.notice = Some(Err(error));
            }
        }
    }
}

fn explain(error: &Error, language: Language) -> String {
    let Error::Space { name, needed, free } = error else {
        return language.text(&error.to_string()).to_owned();
    };
    language
        .text("{name} needs {needed} of free space in your Samples folder, which has {free}.")
        .replace("{needed}", &ndms_catalog::readable_size(*needed))
        .replace("{free}", &ndms_catalog::readable_size(*free))
        .replace("{name}", name)
}

impl Drop for Downloads {
    fn drop(&mut self) {
        self.clear_mcp();
        if let Some(worker) = &self.active {
            worker.cancel.cancel();
        }
    }
}

/// Names what an archive had beside its plug-in, if anything was left out.
fn skipped_items(item: &Installed, language: Language) -> Option<String> {
    let skipped = &item.skipped;
    if skipped.is_empty() {
        return None;
    }
    let mut names = skipped.names.join(", ");
    if skipped.count > skipped.names.len() {
        names.push_str(", …");
    }
    let text =
        language.text("Items outside the plug-in that were not installed ({count}): {names}");
    Some(
        text.replace("{count}", &skipped.count.to_string())
            .replace("{names}", &names),
    )
}

fn append_log(folder: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(folder)?;
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("plugin-install.log"))?;
    writeln!(log, "{line}")
}

fn included_skill(package: &Package) -> bool {
    package.key.kind == Kind::Skill
        && bundled_skills()
            .any(|skill| skill.id == package.key.id && !package.is_newer_than(skill.version, ""))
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

/// The bundled skills with the verified ones the user installed.
pub(crate) fn skill_source(state_root: &Path) -> SkillSource {
    let store = Store::new(state_root.join("catalog"));
    SkillSource::new(move || official_skills(&store))
}

fn official_skills(store: &Store) -> Vec<SkillDocument> {
    store
        .official_skill_snapshot()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(item, text)| {
            let installed = Version::parse(&item.version).ok()?;
            if let Some(own) = bundled_skills().find(|skill| skill.id == item.key.id)
                && installed
                    .cmp_precedence(&Version::parse(own.version).ok()?)
                    .is_lt()
            {
                return None;
            }
            Some(SkillDocument {
                id: item.key.id,
                version: item.version,
                license: item.license,
                text,
            })
        })
        .collect()
}

fn official_skill_preview(store: &Store, id: &str, title: String) -> Result<Preview, Error> {
    if let Some(document) = official_skills(store)
        .into_iter()
        .find(|doc| doc.id == id && doc.compatible())
    {
        return Ok(Preview::InstalledSkill {
            title,
            data: document.text,
        });
    }
    bundled_skills()
        .find(|skill| skill.id == id)
        .map(Preview::BundledSkill)
        .ok_or(Error::Unavailable)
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
    if !package.vst3_names.is_empty() {
        ui.label(format!("Provides VST3: {}", package.detail));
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

/// Names what the installation agrees to, before the user confirms it.
fn show_reviewed_package(ui: &mut Ui, package: &Package, language: Language) {
    show_package(ui, package);
    if package.opens_disk_image() {
        ui.strong(
            language
                .text("Installing accepts the disk image's license agreement and opens the image."),
        );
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

    fn theme_fixture() -> serde_json::Value {
        serde_json::json!({
            "id": "fixture-theme", "name": "Fixture theme", "kind": "dark",
            "license": "CC-BY-4.0", "author": "Fixture author", "source": "https://example.invalid",
            "theme": {"formatVersion": 3, "id": "fixture-theme", "name": "Fixture theme",
                      "kind": "dark", "colors": {"BgApp": "#112233", "Accent": "#FF112233"}}
        })
    }

    fn load_theme_fixture(path: &Path, entry: serde_json::Value) -> Catalog {
        fs::write(
            path,
            serde_json::json!({"schema": 1, "themes": [entry]}).to_string(),
        )
        .unwrap();
        Catalog::load(Source::file(path).unwrap(), &Cancellation::default()).unwrap()
    }

    fn click_catalog(downloads: &mut Downloads, labels: &[&str]) -> egui::FullOutput {
        let mut open = true;
        click_labels(labels, |ctx| {
            downloads.show(ctx, &mut open, Language::English, None);
        })
    }

    fn click_labels(labels: &[&str], mut show: impl FnMut(&Context)) -> egui::FullOutput {
        use egui::{Event, PointerButton, Pos2, RawInput, Rect, epaint::Shape};
        let ctx = Context::default();
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 800.0))),
                    events,
                    ..Default::default()
                },
                &mut show,
            )
        };
        frame(vec![]);
        for &label in labels {
            let output = frame(vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing button: {label}"));
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![Event::PointerMoved(pos), click(true)]);
            frame(vec![click(false)]);
        }
        frame(vec![]);
        frame(vec![])
    }

    #[test]
    fn f2080_a_full_disk_is_explained_in_the_chosen_language() {
        let error = Error::Space {
            name: "Kit".into(),
            needed: 1536 << 20,
            free: 700 << 20,
        };
        assert_eq!(explain(&error, Language::English), error.to_string());
        assert_eq!(
            explain(&error, Language::Japanese),
            "「Kit」にはサンプルのフォルダーに 1.5 GB の空き容量が必要です。空きは 700 MB です。"
        );
        for error in [
            Error::Cancelled,
            Error::Busy,
            Error::Changed,
            Error::Unavailable,
        ] {
            assert_eq!(explain(&error, Language::English), error.to_string());
            assert_ne!(explain(&error, Language::Japanese), error.to_string());
        }
    }

    #[test]
    fn f1775_changing_the_default_cancels_only_sample_operations() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        for tracks_folder in [true, false] {
            let mut downloads = Downloads::new(Some(temp.path()));
            downloads.set_sample_folder(Some(temp.path()));
            let (resume, paused) = mpsc::sync_channel(1);
            downloads.start_job(&ctx, tracks_folder, move |cancel, _| {
                paused.recv().unwrap();
                cancel.check()?;
                Ok(Outcome::Installed(vec![], "Complete".into()))
            });
            downloads.set_sample_folder(Some(temp.path()));
            assert!(downloads.active.as_ref().unwrap().cancel.check().is_ok());
            downloads.set_sample_folder(None);
            resume.send(()).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while downloads.active.is_some() {
                downloads.poll();
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert_eq!(downloads.notice.as_ref().unwrap().is_err(), tracks_folder);
        }
    }

    #[test]
    fn f1775_review_and_import_a_pack_in_the_saved_samples_folder() {
        use crate::{Desktop, Workspace, browser::AudioDrop};
        use egui::{Event, accesskit};
        use ndms_project::ProjectDocument;
        use ndms_session::AudioImportTarget;
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let samples = root.join("Samples");
        let path = samples.join("Downloaded/First approved pack");
        let audio = path.join("alpha.wav");
        let source = root.join("fixture");
        fs::create_dir(&samples).unwrap();
        fs::create_dir(root.join("browser")).unwrap();
        fs::write(
            root.join("browser/settings.json"),
            serde_json::json!({
                "roots":[samples], "default_folder": samples
            })
            .to_string(),
        )
        .unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/downloads/mcp/sdk_probe.py");
        assert!(
            std::process::Command::new("python3")
                .arg("-I")
                .arg(script)
                .args(["--source", "packs", "--fixtures"])
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let catalog = Catalog::load(
            Source::file(&source.join("index.json")).unwrap(),
            &Cancellation::default(),
        )
        .unwrap();
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(Some(&root), Vec::new());
        app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        app.browser.configure(Some(root.clone()));
        app.browser_visible = true;
        app.downloads_visible = true;
        app.downloads.initializing = false;
        let key = catalog.packages()[0].key.clone();
        app.downloads.selected_catalog.insert(key.clone());
        app.downloads.catalog = Some(catalog);

        let frame = |app: &mut Desktop, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1440., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()),
            )
        };
        let wait = |app: &mut Desktop, label: &str| {
            for _ in 0..20 {
                if let Some((id, _)) = frame(app, vec![])
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .find(|(_, n)| n.label().or(n.value()) == Some(label) && !n.is_disabled())
                {
                    return id;
                }
                app.downloads.wait_for_worker();
            }
            panic!("Missing {label} / {:?}", app.downloads.notice);
        };
        let click = |app: &mut Desktop, label| {
            let target = wait(app, label);
            frame(
                app,
                vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                    target,
                    action: accesskit::Action::Click,
                    data: None,
                })],
            );
        };
        click(&mut app, "Review installation (1)");
        wait(&mut app, "Type INSTALL to continue.");
        wait(&mut app, &path.display().to_string());
        assert!(!path.exists());
        app.downloads.typed = "INSTALL".into();
        app.downloads.set_sample_folder(None);
        assert!(app.downloads.confirmation.is_none() && app.downloads.typed.is_empty());
        assert!(!path.exists());
        click(&mut app, "Review installation (1)");
        wait(&mut app, "Type INSTALL to continue.");
        wait(&mut app, &path.display().to_string());
        app.downloads.typed = "INSTALL".into();
        click(&mut app, "Install");
        wait(&mut app, "Installation complete.");
        let saved = fs::read(&audio).unwrap();
        assert_eq!(app.downloads.installed.len(), 1);
        assert_eq!(
            app.downloads.installed[0].sample_path(),
            Some(path.as_path())
        );
        app.downloads_visible = false;
        app.browser.locate_clip_file(audio.clone()).unwrap();
        wait(&mut app, "alpha.wav");
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.can_undo());
        let before = session.document().manifest().clone();
        app.browser.request_drop(
            AudioDrop::Library(audio.clone()),
            session.stamp(),
            AudioImportTarget::NewArrangementTrack { beat: 2.0 },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !app.workspace.as_ref().unwrap().session.can_undo() {
            frame(&mut app, vec![]);
            assert!(Instant::now() < deadline);
        }
        let session = &mut app.workspace.as_mut().unwrap().session;
        let inserted = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &inserted);
        let song = root.join("Imported.nota");
        ndms_storage::save_as(session.document(), &song).unwrap();
        let clip = &inserted["tracks"].as_array().unwrap().last().unwrap()["audioClips"][0];
        assert_eq!(clip["name"], "alpha");
        assert_eq!(clip["startBeat"], 2.0);
        assert_eq!(fs::read(&audio).unwrap(), saved);

        let mut unregistered = crate::browser::BrowserState::default();
        let mut reopened_downloads = Downloads::new(Some(&root));
        reopened_downloads.set_installed(Store::new(root.join("catalog")).installed().unwrap());
        assert!(reopened_downloads.sync_sample_roots(&ctx, &mut unregistered));
        assert!(!unregistered.in_approved_folder(&audio));

        app.downloads_visible = true;
        app.downloads.view = View::Installed;
        app.downloads.selected_installed.insert(key);
        click(&mut app, "Review removal (1)");
        wait(&mut app, "Type REMOVE to continue.");
        app.downloads.typed = "REMOVE".into();
        click(&mut app, "Remove");
        wait(&mut app, "Removal complete.");
        assert!(!path.exists());
        let reopened = ProjectDocument::open(&song).unwrap();
        let saved_clip = &reopened.manifest()["tracks"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["audioClips"][0];
        let embedded = reopened
            .resolve_sample(saved_clip["sample"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            ndms_media::Audio::read(&embedded).unwrap().frames,
            vec![[1. / 32768.; 2]; 48]
        );
        app.downloads_visible = false;
        // The emptied Downloaded folder is not listed, only the factory kits.
        wait(&mut app, "1 sample");
        assert!(app.browser.in_approved_folder(&samples));
        assert!(app.browser.locate_clip_file(audio).is_err());
    }

    #[test]
    fn catalog_category_filters_follow_registry_metadata_and_search() {
        use egui::epaint::Shape;
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("index.json");
        let fixture = |id, name, kind| {
            json!({
                "id": id, "name": name, "kind": kind,
                "version": "1.0.0", "versions": [{"version": "1.0.0"}]
            })
        };
        let mut dark = theme_fixture();
        dark["name"] = json!("Fixture dark");
        let light = json!({
            "id": "fixture-light", "name": "Fixture light",
            "theme": {"kind": "light"}
        });
        fs::write(
            &path,
            json!({
                "schema": 1,
                "plugins": [
                    fixture("fixture-synth", "Fixture synth", "instrument"),
                    fixture("fixture-delay", "Fixture delay", "effect"),
                    fixture("fixture-midi", "Fixture MIDI", "midi"),
                    fixture("fixture-bundle", "Fixture bundle", "bundle"),
                    fixture("fixture-unknown", "Fixture unknown", "other")
                ],
                "packs": [
                    fixture("fixture-hits", "Fixture hits", "one-shots"),
                    fixture("fixture-loops", "Fixture loops", "loops"),
                    fixture("fixture-mixed", "Fixture mixed", "mixed"),
                    fixture("fixture-keys", "Fixture keys", "multisample")
                ],
                "themes": [dark, light],
                "skills": [
                    fixture("fixture-delay", "Fixture device guide", "device"),
                    fixture("fixture-plugin-guide", "Fixture plug-in guide", "plugin"),
                    fixture("fixture-genre", "Fixture genre guide", "genre"),
                    fixture("fixture-workflow", "Fixture workflow guide", "workflow")
                ]
            })
            .to_string(),
        )
        .unwrap();

        let mut downloads = Downloads::new(Some(root.path()));
        let store = downloads.store.clone().unwrap();
        downloads.catalog =
            Some(Catalog::load(Source::file(&path).unwrap(), &Cancellation::default()).unwrap());
        let installed = |kind, id| {
            serde_json::from_value(json!({
                "key": {"kind": kind, "id": id}, "name": "Installed fixture",
                "version": "1.0.0", "license": "", "author": "", "attribution": "",
                "publisherSource": "", "catalogSource": "", "catalogSha256": "",
                "assetSource": "", "sha256": "", "size": 0, "installedAt": 0, "directory": ""
            }))
            .unwrap()
        };
        downloads.installed = vec![
            installed("plugin", "fixture-delay"),
            installed("sample_pack", "fixture-loops"),
            installed("skill", "fixture-workflow"),
        ];

        let mut check = |kind, label, query: &str, expected: &[&str]| {
            let count = downloads
                .catalog
                .as_ref()
                .unwrap()
                .search("", Some(kind))
                .count();
            downloads.query = query.into();
            downloads.category = Category::All;
            let output = click_labels(&[label], |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_max_width(405.0);
                    downloads.show_catalog(ui, ctx, store.clone(), Some(kind), Language::English);
                });
            });
            let rows: BTreeSet<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text().starts_with("Fixture ") => {
                        Some(text.galley.text())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(rows, expected.iter().copied().collect(), "{kind:?} {label}");
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            let shown = |label: &str| {
                let at = texts.iter().position(|text| *text == label).unwrap();
                texts[at + 1].parse::<usize>().unwrap()
            };
            assert_eq!(shown("All"), count, "{kind:?}");
            if query.is_empty() {
                assert_eq!(shown(label), expected.len(), "{kind:?} {label}");
            }
        };
        check(Kind::Plugin, "Instruments", "", &["Fixture synth"]);
        check(
            Kind::Plugin,
            "Effects",
            "",
            &["Fixture delay", "Fixture MIDI", "Fixture bundle"],
        );
        check(Kind::Plugin, "Effects", "midi", &["Fixture MIDI"]);
        check(Kind::Plugin, "All", "unknown", &["Fixture unknown"]);
        check(Kind::Plugin, "Installed", "", &["Fixture delay"]);
        check(
            Kind::SamplePack,
            "One-shots",
            "",
            &["Fixture hits", "Fixture loops", "Fixture mixed"],
        );
        check(Kind::SamplePack, "Instruments", "", &["Fixture keys"]);
        check(Kind::SamplePack, "Installed", "", &["Fixture loops"]);
        check(Kind::Theme, "Dark", "", &["Fixture dark"]);
        check(Kind::Theme, "Light", "", &["Fixture light"]);
        check(Kind::Skill, "Device", "", &["Fixture device guide"]);
        check(Kind::Skill, "Plug-in", "", &["Fixture plug-in guide"]);
        check(Kind::Skill, "Genre", "", &["Fixture genre guide"]);
        check(Kind::Skill, "Workflow", "", &["Fixture workflow guide"]);
        check(Kind::Skill, "Installed", "", &["Fixture workflow guide"]);

        downloads.initializing = false;
        downloads.query = "fixture delay".into();
        downloads.category = Category::Installed;
        let output = click_catalog(&mut downloads, &[]);
        let labels: BTreeSet<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains("All types"));
        assert!(labels.contains("Fixture delay") && labels.contains("Fixture device guide"));
        assert!(!labels.contains("Effects"));
    }

    fn plugin_entry(id: &str, platform: &str, file: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "name": format!("Fixture {id}"), "developer": "Example",
            "license": "MIT", "repo": "https://example.invalid/fixture",
            "provides": [{"format": "VST3", "name": id}],
            "versions": [{"version": "1.0", "assets": {(platform): {
                "url": file, "size": 1, "sha256": "00".repeat(32), "bundles": ["Test.vst3"]
            }}}]
        })
    }

    fn this_platform() -> &'static str {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", _) => "macos-universal",
            ("linux", "aarch64") => "linux-arm64",
            ("linux", _) => "linux-x64",
            ("windows", "aarch64") => "windows-arm64",
            _ => "windows-x64",
        }
    }

    fn load_plugins(path: &Path, plugins: &[serde_json::Value]) -> Catalog {
        let index = serde_json::json!({"schema": 1, "plugins": plugins});
        fs::write(path, index.to_string()).unwrap();
        Catalog::load(Source::file(path).unwrap(), &Cancellation::default()).unwrap()
    }

    /// Nota reads the list of the last visit when the window opens (PreferencesWindow.cs 207,
    /// PreferencesWindow.Store.cs 140-145, RegistryClient.cs 105-116). NDMS never asks the
    /// registry without a press, so it shows a list of any age.
    #[test]
    fn f1687_opening_shows_the_last_plugin_list_of_any_age_without_a_request() {
        use std::time::{Duration, Instant, SystemTime};
        let ctx = Context::default();
        let open = |root: &Path| {
            let mut downloads = Downloads::new(Some(root));
            let limit = Instant::now() + Duration::from_secs(20);
            while downloads.initializing || downloads.active.is_some() {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    downloads.show(ctx, &mut false, Language::English, None);
                });
                assert!(Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(5));
            }
            downloads
        };
        let root = tempfile::tempdir().unwrap();
        let downloads = open(root.path());
        // A request without a network would leave an error here.
        assert!(downloads.catalog.is_none() && downloads.notice.is_none());

        let url = "https://github.com/example/fixture/releases/download/v1/a.zip";
        let mut entry = plugin_entry("a", this_platform(), url);
        entry["repo"] = "https://github.com/example/fixture".into();
        entry["description"] = "A synthetic delay for tests".into();
        let index = serde_json::json!({"schema": 1, "plugins": [entry]});
        let address = Source::nota(Kind::Plugin).description();
        let name = &ndms_catalog::sha256(address.as_bytes())[..16];
        let folder = root.path().join("catalog");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("registry-index-{name}.json"));
        fs::write(&file, index.to_string()).unwrap();
        for days in [0, 40] {
            let fetched = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60 + 60);
            let list = fs::File::options().write(true).open(&file).unwrap();
            list.set_modified(fetched).unwrap();
            let fetched = list.metadata().unwrap().modified().unwrap();
            let mut downloads = open(root.path());
            assert_eq!(downloads.installable_plugins(), Some(1));
            // A new list has no date, and a failed request marks the saved one as offline.
            let saved = downloads.catalog.as_ref().unwrap().saved();
            let offline = false;
            assert_eq!(saved, Some(ndms_catalog::Saved { fetched, offline }));
            let output = click_labels(&[], |ctx| {
                downloads.show(ctx, &mut true, Language::English, None);
            });
            let shown = |text: &str| {
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(shape) if shape.galley.text() == text)
                })
            };
            let note = saved_note(saved.unwrap(), Language::English);
            for text in [
                "Fixture a",
                "A synthetic delay for tests",
                &note,
                "Refresh list",
            ] {
                assert!(shown(text), "missing {text}");
            }
        }
    }

    /// Nota counts registry plug-ins with an asset for this computer that are not installed.
    /// `PreferencesWindow.Store.cs:292-298`, `PreferencesWindow.cs:319-325`.
    #[test]
    fn f1687_settings_badge_counts_plugins_left_to_install() {
        use egui::accesskit::{Action as Input, ActionRequest, Node, NodeId};
        let root = tempfile::tempdir().unwrap();
        let receipt = serde_json::json!({"installed": [{
            "key": {"kind": "plugin", "id": "b"}, "name": "Fixture b", "version": "1.0",
            "license": "MIT", "author": "Test", "attribution": "",
            "publisherSource": "", "catalogSource": "", "assetSource": "",
            "sha256": "00".repeat(32), "catalogSha256": "00".repeat(32), "size": 1,
            "installedAt": 0, "directory": ".package-0123456789ab", "pluginBundle": "Test.vst3",
        }]});
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = crate::Desktop::initialize(&ctx, vec![], None, None, Default::default());
        app.downloads = Downloads::new(Some(root.path()));
        app.downloads.initializing = false;
        app.settings.open();
        let frame = |app: &mut crate::Desktop, target: Option<NodeId>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events: target
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Input::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            ctx.run(input, |ctx| app.settings_window(ctx, true, &mut vec![]))
        };
        let show = |app: &mut crate::Desktop, target: Option<NodeId>| -> Vec<(NodeId, Node)> {
            let output = frame(app, target);
            output.platform_output.accesskit_update.unwrap().nodes
        };
        let drawn = |app: &mut crate::Desktop, text: &str| {
            frame(app, None).shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(shape) if shape.galley.text() == text)
            })
        };
        let find = |nodes: &[(NodeId, Node)], label: &str| {
            let mut found = nodes.iter().filter(|(_, node)| node.label() == Some(label));
            let (id, node) = found.next().unwrap_or_else(|| panic!("missing {label}"));
            (*id, node.description().unwrap_or_default().to_owned())
        };
        let badge = |app: &mut crate::Desktop| find(&show(app, None), "Downloads").1;
        let plain = "Plug-ins, sample packs, themes and skills";
        assert_eq!(badge(&mut app), plain);

        let path = root.path().join("index.json");
        let plugins = [
            plugin_entry("a", "other", "a.zip"),
            plugin_entry("b", this_platform(), "b.zip"),
            plugin_entry("c", this_platform(), "c.zip"),
        ];
        app.downloads.set_catalog(load_plugins(&path, &plugins));
        let count = |count| format!("{plain}\nPlug-ins you can install: {count}");
        assert_eq!(badge(&mut app), count(2));
        assert!(drawn(&mut app, "2"));
        // Another registry does not list plug-ins, so the count stays.
        let theme = load_theme_fixture(&root.path().join("themes.json"), theme_fixture());
        app.downloads.set_catalog(theme);
        assert_eq!(badge(&mut app), count(2));

        let folder = root.path().join("catalog");
        fs::create_dir_all(folder.join(".package-0123456789ab/Test.vst3")).unwrap();
        fs::write(folder.join("installed.json"), receipt.to_string()).unwrap();
        let store = app.downloads.store.clone().unwrap();
        app.downloads.set_installed(store.installed().unwrap());
        assert_eq!(badge(&mut app), count(1));
        app.downloads
            .set_catalog(load_plugins(&path, &plugins[..2]));
        assert_eq!(badge(&mut app), plain);
        assert!(!drawn(&mut app, "2") && !drawn(&mut app, "0"));

        let page = find(&show(&mut app, None), "Downloads").0;
        show(&mut app, Some(page));
        let open = find(&show(&mut app, None), "Open Downloads…").0;
        show(&mut app, Some(open));
        assert!(app.downloads_visible && !app.settings.is_open());
        // Settings that were not applied stay open.
        app.downloads_visible = false;
        app.settings.open();
        app.settings.change_draft_for_test();
        let open = find(&show(&mut app, None), "Open Downloads…").0;
        show(&mut app, Some(open));
        assert!(app.downloads_visible && app.settings.is_open());
    }

    /// `ArchiveUnpacker.UnpackDmg` answers the license prompt, so the review names it first.
    #[test]
    fn f1687_review_names_the_disk_image_license_before_installation() {
        let root = tempfile::tempdir().unwrap();
        let mut nested = plugin_entry("nested", this_platform(), "nested.zip");
        nested["versions"][0]["assets"][this_platform()]["inner"] = "Test.dmg".into();
        let plugins = [
            plugin_entry("image", this_platform(), "image.dmg"),
            nested,
            plugin_entry("folder", this_platform(), "folder.zip"),
        ];
        let catalog = load_plugins(&root.path().join("index.json"), &plugins);
        for (language, sentence) in [
            (
                Language::English,
                "Installing accepts the disk image's license agreement and opens the image.",
            ),
            (
                Language::Japanese,
                "導入すると、ディスクイメージの使用許諾に同意して展開します。",
            ),
        ] {
            let mut named = Vec::new();
            for package in catalog.packages() {
                let output = click_labels(&[], |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| show_reviewed_package(ui, package, language));
                });
                if output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == sentence)
                }) {
                    named.push(package.key.id.as_str());
                }
            }
            named.sort_unstable();
            assert_eq!(named, ["image", "nested"]);
        }
    }

    #[test]
    fn f1687_unavailable_plugins_follow_a_counted_heading() {
        use egui::epaint::Shape;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("index.json");
        let plugins = [
            plugin_entry("a", "other", "fixture.tar.gz"),
            plugin_entry("b", this_platform(), "fixture.tar.gz"),
            plugin_entry("c", "other", "fixture.tar.gz"),
        ];
        let mut downloads = Downloads::new(Some(root.path()));
        let store = downloads.store.clone().unwrap();
        downloads.catalog = Some(load_plugins(&path, &plugins));
        let mut rows = |query: &str| {
            downloads.query = query.into();
            click_labels(&[], |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    downloads.show_catalog(
                        ui,
                        ctx,
                        store.clone(),
                        Some(Kind::Plugin),
                        Language::English,
                    );
                });
            })
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .filter(|text| text.starts_with("Fixture ") || text.starts_with("Not available"))
            .collect::<Vec<_>>()
        };
        let heading = |count| format!("Not available for this computer ({count})");
        assert_eq!(
            rows(""),
            ["Fixture b", &heading(2), "Fixture a", "Fixture c"]
        );
        assert_eq!(rows("fixture-none"), [""; 0]);
        assert_eq!(rows("b"), ["Fixture b"]);
        downloads.query.clear();
    }

    #[test]
    #[ignore = "loads the public Nota theme index only"]
    fn public_catalog_request_replaces_filters_without_installing_or_sharing() {
        let root = tempfile::tempdir().unwrap();
        let mut downloads = Downloads::new(Some(root.path()));
        downloads.initializing = false;
        downloads.kind = Some(Kind::Plugin);
        downloads.query = "old search".into();
        downloads.category = Category::Installed;
        click_catalog(&mut downloads, &[]);
        assert!(downloads.active.is_none() && downloads.catalog.is_none());
        click_catalog(&mut downloads, &["Themes"]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        while downloads.active.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            downloads.poll();
        }
        let catalog = downloads.catalog.as_ref().expect("public theme list");
        assert_eq!(catalog.source(), &Source::nota(Kind::Theme));
        assert!(!catalog.packages().is_empty());
        assert!(downloads.kind.is_none() && downloads.query.is_empty());
        assert!(downloads.installed.is_empty() && downloads.confirmation.is_none());
        assert!(downloads.selected_catalog.is_empty());
        assert!(!catalog.source().is_file());
        let compatible = catalog
            .packages()
            .iter()
            .filter(|item| {
                catalog.desktop_unavailable_reason(item).is_none()
                    && !downloads.incompatible_themes.contains(&item.key)
            })
            .count();
        eprintln!(
            "Appearance accepts {compatible} of {} public themes",
            catalog.packages().len()
        );
        assert!(compatible > 0);
        assert!(matches!(downloads.category, Category::All));
        let theme = catalog
            .packages()
            .iter()
            .find(|item| {
                item.inline_theme_text()
                    .is_ok_and(|text| ndms_mcp::ThemeDraft::parse(text).is_ok())
            })
            .expect("previewable theme");
        downloads.focus_package = Some(theme.key.clone());
        click_catalog(&mut downloads, &["Preview theme"]);
        assert!(matches!(
            downloads.preview,
            Some(Preview::Theme { draft: Some(_), .. })
        ));
        assert!(downloads.installed.is_empty() && downloads.confirmation.is_none());
    }

    /// `RegistryClient.CacheFreshFor` in Nota. Nothing is sent here.
    #[test]
    fn f2080_a_list_from_the_last_day_is_shown_with_its_date_and_a_refresh_button() {
        let root = tempfile::tempdir().unwrap();
        let mut downloads = Downloads::new(Some(root.path()));
        downloads.initializing = false;
        let address = Source::nota(Kind::SamplePack).description();
        let name = &ndms_catalog::sha256(address.as_bytes())[..16];
        let folder = root.path().join("catalog");
        fs::create_dir(&folder).unwrap();
        let pack = serde_json::json!({
            "id": "kit", "name": "Saved kit", "author": "Test", "license": "CC0-1.0",
            "source": "https://github.com/example/audio", "kind": "one-shots",
            "versions": [{"version": "1.0", "asset": {
                "url": "https://github.com/example/audio/archive/1.tar.gz",
                "sha256": "11".repeat(32), "size": 9, "files": 1, "unpackedSize": 64
            }}]
        });
        fs::write(
            folder.join(format!("registry-index-{name}.json")),
            serde_json::json!({"schema": 1, "packs": [pack]}).to_string(),
        )
        .unwrap();
        click_catalog(&mut downloads, &["Sample packs"]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        while downloads.active.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            downloads.poll();
        }
        let catalog = downloads.catalog.as_ref().expect("the saved list");
        let saved = catalog.saved().expect("a saved copy");
        assert_eq!(catalog.packages()[0].name, "Saved kit");
        let note = saved_note(saved, Language::English);
        assert!(note.starts_with("This list was saved on 20"), "{note}");
        let offline = ndms_catalog::Saved {
            offline: true,
            ..saved
        };
        let japanese = saved_note(offline, Language::Japanese);
        assert!(japanese.starts_with("配布元に接続できません。"));

        let output = click_catalog(&mut downloads, &[]);
        let shown = |text: &str| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(shape) if shape.galley.text() == text)
            })
        };
        assert!(shown(&note) && shown("Refresh list"));
    }

    #[test]
    fn catalog_theme_preview_click_displays_loaded_theme_before_installation() {
        use egui::epaint::Shape;
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let index = root.path().join("index.json");
        let catalog = load_theme_fixture(&index, theme_fixture());
        fs::remove_file(index).unwrap();
        let mut downloads = Downloads::new(Some(&state));
        let partial = &catalog.packages()[0];
        assert!(!appearance_compatible(partial));
        downloads.incompatible_themes.insert(partial.key.clone());
        downloads.catalog = Some(catalog);
        downloads.initializing = false;
        let status = click_catalog(&mut downloads, &[]);
        assert!(status.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Text(text) if text.galley.text().contains("Incompatible with Appearance"))));
        let output = click_catalog(&mut downloads, &["Fixture theme", "Preview theme"]);
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "BgApp")
        }));
        let Some(Preview::Theme { title, data, .. }) = downloads.preview.as_ref() else {
            panic!("Theme preview did not open");
        };
        assert_eq!(title, "Fixture theme");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(data).unwrap(),
            theme_fixture()["theme"]
        );
        assert!(downloads.selected_catalog.is_empty());
        assert!(downloads.confirmation.is_none());
        assert!(!state.exists());
        let (sender, result) = mpsc::channel();
        let refreshed = downloads.catalog.clone().unwrap();
        downloads.query = "Fixture".into();
        downloads.kind = Some(Kind::Theme);
        sender
            .send(Ok(Outcome::Catalog(refreshed, BTreeSet::new())))
            .unwrap();
        downloads.active = Some(Worker {
            tracks_sample_folder: false,
            result,
            cancel: Cancellation::default(),
            progress: Arc::default(),
        });
        downloads.poll();
        assert!(downloads.preview.is_none());
        assert!(downloads.incompatible_themes.is_empty());
        assert_eq!(downloads.kind, Some(Kind::Theme));
        assert_eq!(downloads.query, "Fixture");
    }

    #[test]
    fn catalog_theme_preview_checks_colors_and_install_also_requires_publisher_metadata() {
        let root = tempfile::tempdir().unwrap();
        let index = root.path().join("index.json");
        let store = Store::new(root.path().join("store"));
        let fixture = theme_fixture();
        let mut missing_payload = fixture.clone();
        missing_payload.as_object_mut().unwrap().remove("theme");
        assert!(
            load_theme_fixture(&index, missing_payload)
                .packages()
                .is_empty()
        );

        for field in ["author", "license", "source"] {
            let mut entry = fixture.clone();
            entry.as_object_mut().unwrap().remove(field);
            let catalog = load_theme_fixture(&index, entry);
            let package = &catalog.packages()[0];
            assert!(package.inline_theme_text().is_ok(), "Missing {field}");
            assert!(catalog.desktop_unavailable_reason(package).is_some());
            assert!(matches!(
                store.plan_desktop_install(&catalog, std::slice::from_ref(&package.key)),
                Err(Error::Unavailable)
            ));
        }

        let mut oversized = fixture.clone();
        oversized["theme"]["unused"] = "x".repeat(256 * 1024).into();
        let catalog = load_theme_fixture(&index, oversized);
        let package = &catalog.packages()[0];
        assert!(package.inline_theme_text().is_err());
        assert!(matches!(
            store.plan_desktop_install(&catalog, std::slice::from_ref(&package.key)),
            Err(Error::Unavailable)
        ));

        let cancel = Cancellation::default();
        let mut broken = fixture.clone();
        broken["theme"]["colors"]["BgApp"] = "not a color".into();
        let catalog = load_theme_fixture(&index, broken);
        let package = &catalog.packages()[0];
        assert!(matches!(
            package.inline_theme_text(),
            Err(Error::Invalid("Invalid inline theme data"))
        ));
        let plan = store
            .plan_desktop_install(&catalog, std::slice::from_ref(&package.key))
            .unwrap();
        assert!(matches!(
            store.apply(plan, "INSTALL", &cancel, |_| {}),
            Err(Error::Invalid("Invalid inline theme data"))
        ));
        assert!(store.installed().unwrap().is_empty());

        let catalog = load_theme_fixture(&index, fixture);
        let package = &catalog.packages()[0];
        let preview = package.inline_theme_text().unwrap();
        let plan = store
            .plan_desktop_install(&catalog, std::slice::from_ref(&package.key))
            .unwrap();
        let installed = store.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
        assert_eq!(installed[0].author, package.author);
        assert_eq!(installed[0].license, package.license);
        assert_eq!(installed[0].publisher_source, package.publisher_source);
        assert_eq!(
            store.theme_text(&package.key.id).unwrap().as_deref(),
            Some(preview)
        );
    }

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
    fn f1701_catalog_shows_bundled_skills_and_the_target_update_version() {
        use egui::epaint::Shape;
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("index.json");
        let mut downloads = Downloads::new(Some(root.path()));
        downloads.initializing = false;
        let bundled = bundled_skills().find(|s| s.id == "nota-eq-8").unwrap();
        let entry = |version: &str| {
            let data = json!({"schema":1, "skills":[{
                "id": bundled.id, "kind":"device", "version":version, "title":bundled.title,
                "summary":"Synthetic skill", "author":"Test author","license":"CC-BY-4.0",
                "url":"test.zip","size":100,"sha256":"00".repeat(32),
                "targets":{},"requires":{"plugins":[],"packs":[]}
            }]});
            fs::write(&path, data.to_string()).unwrap();
            Catalog::load(Source::file(&path).unwrap(), &Cancellation::default()).unwrap()
        };
        let check = |downloads: &mut Downloads, expected: &str| {
            let output = click_catalog(downloads, &[]);
            assert!(
                output.shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::Text(text) if text.galley.text() == expected)),
                "missing {expected}"
            );
        };
        for version in ["0.9.0", bundled.version] {
            downloads.catalog = Some(entry(version));
            check(&mut downloads, "Built-in");
        }
        let newer = entry("3.0.0");
        let key = &newer.packages()[0].key;
        downloads.installed = vec![
            serde_json::from_value(json!({
                "key":key,"name":"EQ manual","version":"2.0.0","license":"CC-BY-4.0",
                "author":"Test author","attribution":"","publisherSource":"","catalogSource":"",
                "catalogSha256":"00".repeat(32),"assetSource":"","sha256":"00".repeat(32),
                "size":100,"installedAt":0,"directory":".package-0123456789ab"
            }))
            .unwrap(),
        ];
        downloads.catalog = Some(newer);
        check(&mut downloads, "Update to 3.0.0");
        downloads.installed.clear();
        check(&mut downloads, "Available");
        assert!(downloads.selected_catalog.is_empty());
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
