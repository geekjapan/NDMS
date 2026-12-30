// SPDX-License-Identifier: AGPL-3.0-only
// Language format adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

mod catalog;
#[cfg(any(target_os = "macos", test))]
mod macos;
mod pattern;
pub(super) use catalog::Catalog;

use super::{Language, Restart, Settings};
use eframe::egui;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer, de,
    de::{MapAccess, Visitor},
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fmt,
    fs::{File, Metadata},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Weak},
};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const REFERENCE: &str = include_str!("translation_keys.tsv");
const SHARED: &str = "interface-translation";

/// Keys of Nota that name the same text or action as an NDMS label.
const REFERENCE_BY_NAME: &str = include_str!("translation_keys_by_name.tsv");

struct Reference {
    key: &'static str,
    label: &'static str,
    counted: bool,
    indices: u16,
}

/// The labels that also have built-in Japanese.
static ENGLISH: LazyLock<Vec<Reference>> = LazyLock::new(|| read_table(REFERENCE));

/// Some of these labels only read in another language once a language file is loaded.
static ENGLISH_BY_NAME: LazyLock<Vec<Reference>> = LazyLock::new(|| read_table(REFERENCE_BY_NAME));

fn references() -> impl Iterator<Item = &'static Reference> {
    ENGLISH.iter().chain(ENGLISH_BY_NAME.iter())
}

fn read_table(table: &'static str) -> Vec<Reference> {
    table
        .lines()
        .filter_map(|line| {
            let (key, label) = line.split_once('\t')?;
            let (label, counted) = label
                .strip_suffix("\tplural")
                .map_or((label, false), |s| (s, true));
            Some(Reference {
                key,
                label,
                counted,
                indices: pattern::indices(label).expect("invalid English pattern"),
            })
        })
        .collect()
}

static LABEL_COUNT: LazyLock<usize> =
    LazyLock::new(|| references().map(|r| r.label).collect::<BTreeSet<_>>().len());

impl Reference {
    fn accepts(&self, text: &str, singular: bool) -> bool {
        !text.trim().is_empty()
            && text.len() <= 65536
            && pattern::indices(text).is_some_and(|used| {
                if singular {
                    used & !self.indices == 0
                } else {
                    used == self.indices
                }
            })
    }

    fn read<'a>(&self, value: &'a serde_json::Value) -> Option<(&'a str, Option<&'a str>)> {
        let (text, one) = if self.counted {
            let one = match value.get("one") {
                Some(v) => Some(v.as_str()?).filter(|s| !s.is_empty()),
                None => None,
            };
            (value.get("other")?.as_str()?, one)
        } else {
            (value.as_str()?, None)
        };
        (self.accepts(text, false) && one.is_none_or(|s| self.accepts(s, true)))
            .then_some((text, one))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PackData {
    code: String,
    name: String,
    labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    singular: BTreeMap<String, String>,
    #[serde(default)]
    zero_is_one: bool,
    #[serde(skip)]
    literals: BTreeMap<String, String>,
    problems: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<catalog::RepositoryVersion>,
    /// The translator's file, which is read in place at each start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local: Option<PathBuf>,
    /// Why this start could not read that file. The language then runs in English.
    #[serde(skip)]
    unreadable: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pack(Arc<PackData>);

impl Serialize for Pack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Pack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        PackData::deserialize(deserializer).map(Self::from_data)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Packs {
    selected: Option<String>,
    installed: BTreeMap<String, Pack>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Translation {
    builtin: Language,
    pack: Option<Pack>,
}

impl Translation {
    pub(crate) fn text<'a>(&'a self, label: &'a str) -> &'a str {
        match &self.pack {
            Some(pack) => pack.text(label).unwrap_or(label),
            None => self.builtin.builtin_text(label),
        }
    }

    pub(super) fn builtin_language(&self) -> Language {
        if self.uses_japanese() {
            Language::Japanese
        } else {
            Language::English
        }
    }

    pub(crate) fn code(&self) -> &str {
        match &self.pack {
            Some(pack) => &pack.0.code,
            None if self.builtin == Language::Japanese => "ja",
            None => "en",
        }
    }

    /// Lets code that only has the egui context read the interface language of this frame, and
    /// makes it the language of `loc` and `Language::text` while `ctx` lives. A language file
    /// that was shown once stays in memory.
    pub(crate) fn share(self, ctx: &egui::Context) {
        let shared = Arc::new(self);
        RUNNING.with_borrow_mut(|running| {
            let pack = match (&shared.pack, running.pack) {
                (Some(pack), Some(old)) if Arc::ptr_eq(&pack.0, &old.0) => Some(old),
                (pack, _) => pack.clone().map(|pack| &*Box::leak(Box::new(pack))),
            };
            *running = Running {
                builtin: shared.builtin,
                pack,
                shared: Arc::downgrade(&shared),
            };
        });
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(SHARED), shared));
    }

    pub(crate) fn shared(ctx: &egui::Context) -> Arc<Self> {
        ctx.data(|data| data.get_temp(egui::Id::new(SHARED)))
            .unwrap_or_default()
    }

    pub(crate) fn uses_japanese(&self) -> bool {
        self.code().split('-').next() == Some("ja")
    }

    pub(super) fn unused_label_count(&self) -> usize {
        self.pack.as_ref().map_or(0, |pack| pack.0.problems.len())
    }

    pub(crate) fn manual_folder(&self) -> &'static str {
        match self.code().split('-').next() {
            Some("fr") => "fr/",
            Some("ru") => "ru/",
            _ => "",
        }
    }
}

struct Running {
    builtin: Language,
    pack: Option<&'static Pack>,
    /// Gone with the egui context that it was shared in.
    shared: Weak<Translation>,
}

thread_local! {
    static RUNNING: RefCell<Running> = const {
        RefCell::new(Running {
            builtin: Language::English,
            pack: None,
            shared: Weak::new(),
        })
    };
}

fn running() -> (Language, Option<&'static Pack>) {
    RUNNING.with_borrow(|running| match running.shared.strong_count() {
        0 => (Language::English, None),
        _ => (running.builtin, running.pack),
    })
}

/// What the running language file has for `label`.
pub(super) fn running_text(label: &str) -> Option<&'static str> {
    running().1?.text(label)
}

/// `label` in the running language, else in English. Nota's `Loc.T`.
pub(crate) fn loc(label: &'static str) -> &'static str {
    running().0.text(label)
}

/// `loc` for a text with values in it. Nota's `Loc.F`.
pub(crate) fn loc_format(english: &'static str, args: &[&str]) -> String {
    running().0.format(english, args)
}

/// `loc` for a text with a number of things in it. Nota's `Loc.Plural`.
pub(crate) fn loc_count(english: &'static str, one: &'static str, n: usize) -> String {
    running().0.count(english, one, n)
}

impl Settings {
    pub(crate) fn poll_languages(&mut self, ctx: &egui::Context) {
        self.translation_catalog
            .poll(ctx, &mut self.current, self.draft.as_mut());
    }

    pub(crate) fn take_language_change(&mut self) -> bool {
        std::mem::take(&mut self.translation_catalog.preferences_changed)
    }

    pub(crate) fn language_notice(
        &mut self,
        ui: &mut egui::Ui,
        tr: &Translation,
        actions: &mut Vec<crate::Action>,
    ) {
        if let Some(status) = self.translation_catalog.background_status(tr) {
            ui.small(status);
            return;
        }
        if self.translation_catalog.dismissed
            || !self
                .current
                .language_restart_pending(&self.startup_translation)
        {
            return;
        }
        let saved = self.current.saved_translation();
        let name = match &saved.pack {
            Some(pack) => &pack.0.name,
            None if saved.builtin == Language::Japanese => "日本語",
            None => "English",
        };
        let label = tr.format("{0} is ready. Restart", &[name]);
        if ui.small_button(tr.text("Not now")).clicked() {
            self.translation_catalog.dismissed = true;
        }
        let response = ui
            .add(egui::Button::new(&label).small().truncate())
            .on_hover_text(&label);
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
        });
        if response.clicked() {
            actions.push(crate::Action::Transition(
                crate::Transition::RestartSettings(Restart::Language),
            ));
        }
    }
}

impl Packs {
    pub(super) fn is_empty(&self) -> bool {
        self.installed.is_empty() && self.selected.is_none()
    }

    pub(super) fn missing_code(&self) -> Option<&str> {
        self.selected
            .as_deref()
            .filter(|code| !self.installed.contains_key(*code))
    }

    pub(super) fn translation(&self, builtin: Language) -> Translation {
        Translation {
            // The previous built-in choice is restored on removal. It must not
            // influence an active pack or the fallback for a missing pack.
            builtin: if self.selected.is_some() {
                Language::English
            } else {
                builtin
            },
            pack: self
                .selected
                .as_ref()
                .and_then(|code| self.installed.get(code))
                .cloned(),
        }
    }

    pub(super) fn startup_override(
        &self,
        value: Option<&OsStr>,
        working_dir: &Path,
    ) -> (Option<Translation>, Option<&'static str>) {
        let Some(value) = value else {
            return (None, None);
        };
        let text = value.to_string_lossy();
        if text.trim().is_empty() {
            return (None, None);
        }
        if text.contains("://") || text.starts_with("//") || text.starts_with(r"\\") {
            return (
                None,
                Some("Use an installed language code or a local translation file."),
            );
        }

        let code = text.trim().to_ascii_lowercase();
        let installed = match code.as_str() {
            "en" => Some(Translation::default()),
            "ja" => Some(Translation {
                builtin: Language::Japanese,
                ..Translation::default()
            }),
            code => self.installed.get(code).cloned().map(|pack| Translation {
                pack: Some(pack),
                ..Translation::default()
            }),
        };
        if let Some(translation) = installed {
            return (Some(translation), None);
        }

        let path = Path::new(value);
        let explicit_path = path.has_root()
            || path.components().count() > 1
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        let path = working_dir.join(path);
        if explicit_path
            || path
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
        {
            return match Pack::read_startup(&path) {
                Ok(pack) => (
                    Some(Translation {
                        pack: Some(pack),
                        ..Translation::default()
                    }),
                    None,
                ),
                Err(_) => (None, Some("Could not read a valid local translation file.")),
            };
        }

        (
            Some(Translation::default()),
            Some("The requested language is unavailable. Using English."),
        )
    }

    pub(super) fn normalize(&mut self, builtin: &mut Language) {
        if let Some(code) = &mut self.selected {
            *code = code.trim().to_ascii_lowercase();
        }
        match self.missing_code() {
            Some(code @ ("en" | "ja")) => {
                *builtin = if code == "ja" {
                    Language::Japanese
                } else {
                    Language::English
                };
                self.use_builtin();
            }
            Some(code) if !valid_code(code) => self.use_builtin(),
            _ => (),
        }
    }

    pub(super) fn use_builtin(&mut self) {
        self.selected = None;
    }

    /// InstalledLanguages.cs 80-97: a local file is remembered by its path.
    pub(super) fn reread_local_files(&mut self) {
        for (code, pack) in &mut self.installed {
            let Some(path) = pack.0.local.clone() else {
                continue;
            };
            let read = Pack::read_startup(&path).and_then(|pack| {
                if pack.0.code == *code {
                    Ok(pack)
                } else {
                    Err(format!("The file is for {}.", pack.0.code))
                }
            });
            match read {
                Ok(fresh) => *pack = fresh,
                Err(error) => {
                    let data = Arc::make_mut(&mut pack.0);
                    data.labels.clear();
                    data.singular.clear();
                    data.literals.clear();
                    data.problems.clear();
                    data.unreadable = Some(error);
                }
            }
            Arc::make_mut(&mut pack.0).local = Some(path);
        }
    }

    fn import(&mut self, path: &Path) -> Result<(), String> {
        let mut pack = Pack::read(path)?;
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        Arc::make_mut(&mut pack.0).local = Some(path);
        let code = pack.0.code.clone();
        self.selected = Some(code.clone());
        self.installed.insert(code, pack);
        Ok(())
    }

    fn remove_selected(&mut self) {
        if let Some(code) = self.selected.take() {
            self.installed.remove(&code);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        builtin: &mut Language,
        committed: (&Packs, Language),
        translation: &Translation,
        error: &mut Option<String>,
        catalog: &mut Catalog,
    ) {
        let tr = |label: &'static str| translation.text(label);
        let label = ui.label(tr("Language"));
        let current = self.translation(*builtin);
        let selected = match &current.pack {
            Some(pack) => catalog.installed_title(pack),
            None => match current.builtin {
                Language::English => "English".to_owned(),
                Language::Japanese => "日本語".to_owned(),
            },
        };
        let editable = !catalog.editing_locked();
        ui.add_enabled_ui(editable, |ui| {
            egui::ComboBox::from_id_salt("interface-language")
                .selected_text(selected)
                .truncate()
                .show_ui(ui, |ui| {
                    for (language, title) in [
                        (Language::English, "English"),
                        (Language::Japanese, "日本語"),
                    ] {
                        if ui
                            .selectable_label(
                                self.selected.is_none() && *builtin == language,
                                title,
                            )
                            .clicked()
                        {
                            self.selected = None;
                            *builtin = language;
                            *error = None;
                        }
                    }
                    for (code, pack) in &self.installed {
                        let title = catalog.installed_title(pack);
                        if ui
                            .selectable_label(self.selected.as_ref() == Some(code), title)
                            .clicked()
                        {
                            self.selected = Some(code.clone());
                            *error = None;
                        }
                    }
                    catalog.picker(ui, self, translation);
                })
                .response
                .labelled_by(label.id)
        });
        if let Some(code) = self.missing_code() {
            ui.small(translation.format("{0} · Language not installed. Using English.", &[code]));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(editable, egui::Button::new(tr("Load file…")))
                .clicked()
                && let Some(path) = crate::chooser::FileDialog::new()
                    .set_title(tr("Load translation file"))
                    .add_filter("JSON", &["json"])
                    .pick_file()
            {
                *error = self.import(&path).err();
            }
            if current.pack.is_some()
                && ui
                    .add_enabled(editable, egui::Button::new(tr("Remove translation")))
                    .clicked()
            {
                self.remove_selected();
                *error = None;
            }
            if ui
                .add_enabled(
                    !editable || self != committed.0 || *builtin != committed.1,
                    egui::Button::new(tr("Undo language changes")),
                )
                .clicked()
            {
                *self = committed.0.clone();
                *builtin = committed.1;
                *error = None;
                catalog.discard();
            }
        });
        let unreadable = current
            .pack
            .as_ref()
            .and_then(|pack| pack.0.unreadable.as_ref());
        if let Some(error) = error.as_ref().or(unreadable) {
            ui.label(format!("{} {error}", tr("Could not load translation.")));
        }
        if let Some(pack) = self.translation(*builtin).pack {
            let supported = *LABEL_COUNT;
            let problems = pack.0.problems.len();
            if pack.0.repository.is_none() {
                ui.small(translation.format(
                    "{0} · {1} translated · {2} unused",
                    &[
                        &pack.0.name,
                        &format!("{}%", pack.coverage()),
                        &problems.to_string(),
                    ],
                ));
            }
            ui.small(format!(
                "{} / {} {}",
                pack.0.labels.len(),
                supported,
                tr("translated labels")
            ));
            ui.small(tr("Missing translations appear in English."));
            if !pack.0.problems.is_empty() {
                ui.collapsing(
                    translation.count(
                        "Unused translations ({0})",
                        "Unused translation ({0})",
                        problems,
                    ),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("translation-problems")
                            .max_height(140.0)
                            .show_rows(
                                ui,
                                ui.text_style_height(&egui::TextStyle::Body),
                                pack.0.problems.len(),
                                |ui, rows| {
                                    for (key, reason) in &pack.0.problems[rows] {
                                        ui.add(
                                            egui::Label::new(format!("{key} · {reason}"))
                                                .truncate(),
                                        );
                                    }
                                },
                            );
                    },
                );
            }
        }
        ui.separator();
        catalog.show(ui, self, translation);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileData {
    format_version: u32,
    code: String,
    name: String,
    #[serde(default)]
    plural: String,
    #[serde(default, deserialize_with = "unique_strings")]
    strings: BTreeMap<String, serde_json::Value>,
}

fn unique_strings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, serde_json::Value>, D::Error> {
    struct Entries;

    impl<'de> Visitor<'de> for Entries {
        type Value = BTreeMap<String, serde_json::Value>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object with unique translation keys")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Self::Value, M::Error> {
            let mut strings = BTreeMap::new();
            while let Some((key, value)) = entries.next_entry::<String, _>()? {
                match strings.entry(key) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(value);
                    }
                    std::collections::btree_map::Entry::Occupied(slot) => {
                        return Err(de::Error::custom(format!(
                            "Duplicate translation key: {}",
                            slot.key()
                        )));
                    }
                }
            }
            Ok(strings)
        }
    }

    deserializer.deserialize_map(Entries)
}

fn valid_code(code: &str) -> bool {
    let mut segments = code.split('-');
    let first = segments.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.bytes().all(|byte| byte.is_ascii_lowercase())
        && segments.all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn valid_key(key: &str) -> bool {
    key.len() <= 80
        && key.contains('.')
        && key.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
}

impl Pack {
    fn text(&self, label: &str) -> Option<&str> {
        let data = &self.0;
        let text = data.literals.get(label).or_else(|| data.labels.get(label));
        text.map(String::as_str)
    }

    fn coverage(&self) -> usize {
        self.0.labels.len() * 100 / *LABEL_COUNT
    }

    fn from_data(mut data: PackData) -> Self {
        let mut labels = BTreeMap::new();
        for reference in references() {
            let key = reference.label;
            let Some(text) = data.labels.remove(key) else {
                continue;
            };
            if !reference.accepts(&text, false)
                || data
                    .singular
                    .get(key)
                    .is_some_and(|one| !reference.counted || !reference.accepts(one, true))
            {
                data.problems
                    .push((reference.key.into(), "Invalid saved translation.".into()));
                data.singular.remove(key);
                continue;
            }
            if reference.indices == 0 && text.contains(['{', '}']) {
                data.literals
                    .insert(key.into(), text.replace("{{", "{").replace("}}", "}"));
            }
            labels.insert(key.to_owned(), text);
        }
        data.labels = labels;
        Self(Arc::new(data))
    }

    fn read(path: &Path) -> Result<Self, String> {
        Self::check_file(path.symlink_metadata().map_err(|error| error.to_string())?)?;
        Self::read_file(File::open(path).map_err(|error| error.to_string())?)
    }

    fn read_startup(path: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, open};

            Self::check_file(path.symlink_metadata().map_err(|error| error.to_string())?)?;
            open(
                path,
                OFlags::RDONLY
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::NOCTTY
                    | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(|error| error.to_string())?
        };
        #[cfg(windows)]
        let file = std::path::absolute(path)
            .and_then(|path| ndms_project::windows_files::open_source(&path))
            .map(|(file, _)| file)
            .map_err(|error| error.to_string())?;
        #[cfg(not(any(unix, windows)))]
        let file = File::open(path).map_err(|error| error.to_string())?;

        Self::read_file(file)
    }

    fn check_file(metadata: Metadata) -> Result<(), String> {
        if !metadata.is_file() {
            return Err("Choose a regular JSON file.".into());
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err("Translation files must be at most 2 MiB.".into());
        }
        Ok(())
    }

    fn read_file(file: File) -> Result<Self, String> {
        Self::check_file(file.metadata().map_err(|error| error.to_string())?)?;
        let mut data = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|error| error.to_string())?;
        Self::parse(&data)
    }

    fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() as u64 > MAX_FILE_BYTES {
            return Err("Translation files must be at most 2 MiB.".into());
        }
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let FileData {
            format_version,
            code,
            name,
            plural,
            mut strings,
        } = serde_json::from_slice(data).map_err(|error| error.to_string())?;
        if format_version != 2 {
            return Err("Choose a version 2 translation file.".into());
        }
        if !valid_code(&code) {
            return Err("Invalid translation language code.".into());
        }
        if name.trim().is_empty()
            || name.contains(char::is_control)
            || name.encode_utf16().count() > 40
        {
            return Err("A translation name must be 1–40 characters.".into());
        }
        if !(matches!(plural.as_str(), "one_is_1" | "one_is_0_1")
            || plural.is_empty() && code == "en")
        {
            return Err("Unsupported plural rule.".into());
        }

        let mut labels = BTreeMap::new();
        let mut singular = BTreeMap::new();
        let mut problems = Vec::new();
        for reference in references() {
            let (key, label) = (reference.key, reference.label);
            let Some(value) = strings.remove(key) else {
                continue;
            };
            match reference.read(&value) {
                Some((text, one)) => {
                    if let Some(one) = one {
                        singular.insert(label.to_owned(), one.to_owned());
                    }
                    labels
                        .entry(label.to_owned())
                        .or_insert_with(|| text.to_owned());
                }
                _ => problems.push((
                    key.to_owned(),
                    "Wrong text, plural form or placeholders.".into(),
                )),
            }
        }
        problems.extend(strings.into_keys().map(|key| {
            let reason = if valid_key(&key) {
                "This key is unavailable in NDMS."
            } else {
                "Invalid translation key."
            };
            (key, reason.to_owned())
        }));
        Ok(Self::from_data(PackData {
            code,
            name,
            labels,
            singular,
            zero_is_one: plural == "one_is_0_1",
            literals: BTreeMap::new(),
            problems,
            repository: None,
            local: None,
            unreadable: None,
        }))
    }
}

#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod tests;
