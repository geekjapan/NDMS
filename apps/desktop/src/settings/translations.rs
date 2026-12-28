// SPDX-License-Identifier: AGPL-3.0-only
// Language format adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::Language;
use eframe::egui;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer, de,
    de::{MapAccess, Visitor},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::File,
    io::Read,
    path::Path,
    sync::Arc,
};

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const REFERENCE: &str = include_str!("translation_keys.tsv");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PackData {
    code: String,
    name: String,
    labels: BTreeMap<String, String>,
    problems: Vec<(String, String)>,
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
        PackData::deserialize(deserializer).map(|data| Self(Arc::new(data)))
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
            Some(pack) => pack.0.labels.get(label).map_or(label, String::as_str),
            None => self.builtin.text(label),
        }
    }

    pub(crate) fn uses_japanese(&self) -> bool {
        self.pack.is_none() && self.builtin == Language::Japanese
    }

    pub(crate) fn manual_folder(&self) -> &'static str {
        let code = self.pack.as_ref().map_or("", |pack| pack.0.code.as_str());
        match code.split('-').next() {
            Some("fr") => "fr/",
            Some("ru") => "ru/",
            _ => "",
        }
    }
}

impl Packs {
    pub(super) fn is_empty(&self) -> bool {
        self.installed.is_empty()
    }

    pub(super) fn translation(&self, builtin: Language) -> Translation {
        Translation {
            builtin,
            pack: self
                .selected
                .as_ref()
                .and_then(|code| self.installed.get(code))
                .cloned(),
        }
    }

    pub(super) fn normalize(&mut self) {
        if self
            .selected
            .as_ref()
            .is_some_and(|code| !self.installed.contains_key(code))
        {
            self.use_builtin();
        }
    }

    pub(super) fn use_builtin(&mut self) {
        self.selected = None;
    }

    fn import(&mut self, path: &Path) -> Result<(), String> {
        let pack = Pack::read(path)?;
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
        error: &mut Option<String>,
    ) {
        let translation = self.translation(*builtin);
        let tr = |label: &'static str| translation.text(label);
        let label = ui.label(tr("Language"));
        let selected = match &translation.pack {
            Some(pack) => format!("{} ({})", pack.0.name, pack.0.code),
            None => match builtin {
                Language::English => "English".to_owned(),
                Language::Japanese => "日本語".to_owned(),
            },
        };
        egui::ComboBox::from_id_salt("interface-language")
            .selected_text(selected)
            .truncate()
            .show_ui(ui, |ui| {
                for (language, title) in [
                    (Language::English, "English"),
                    (Language::Japanese, "日本語"),
                ] {
                    if ui
                        .selectable_label(self.selected.is_none() && *builtin == language, title)
                        .clicked()
                    {
                        self.selected = None;
                        *builtin = language;
                        *error = None;
                    }
                }
                for (code, pack) in &self.installed {
                    let title = format!("{} ({code})", pack.0.name);
                    if ui
                        .selectable_label(self.selected.as_ref() == Some(code), title)
                        .clicked()
                    {
                        self.selected = Some(code.clone());
                        *error = None;
                    }
                }
            })
            .response
            .labelled_by(label.id);
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Load file…")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title(tr("Load translation file"))
                    .add_filter("JSON", &["json"])
                    .pick_file()
            {
                *error = self.import(&path).err();
            }
            if self.selected.is_some() && ui.button(tr("Remove translation")).clicked() {
                self.remove_selected();
                *error = None;
            }
            if ui
                .add_enabled(
                    self != committed.0 || *builtin != committed.1,
                    egui::Button::new(tr("Undo language changes")),
                )
                .clicked()
            {
                *self = committed.0.clone();
                *builtin = committed.1;
                *error = None;
            }
        });
        if let Some(error) = error {
            ui.label(format!("{} {error}", tr("Could not load translation.")));
        }
        if let Some(pack) = self.translation(*builtin).pack {
            let supported = REFERENCE
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .map(|(_, label)| label)
                .collect::<BTreeSet<_>>()
                .len();
            ui.small(format!(
                "{} / {} {}",
                pack.0.labels.len(),
                supported,
                tr("translated labels")
            ));
            ui.small(tr("Missing translations appear in English."));
            if !pack.0.problems.is_empty() {
                ui.collapsing(
                    format!("{} ({})", tr("Unused translations"), pack.0.problems.len()),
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
    fn read(path: &Path) -> Result<Self, String> {
        let metadata = path.symlink_metadata().map_err(|error| error.to_string())?;
        if !metadata.is_file() {
            return Err("Choose a regular JSON file.".into());
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err("Translation files must be at most 2 MiB.".into());
        }
        let mut data = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data))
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
        let mut segments = code.split('-');
        let first = segments.next().unwrap_or_default();
        if !(2..=3).contains(&first.len())
            || !first.bytes().all(|byte| byte.is_ascii_lowercase())
            || !segments.all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
        {
            return Err("Invalid translation language code.".into());
        }
        if name.trim().is_empty() || name.encode_utf16().count() > 40 {
            return Err("A translation name must be 1–40 characters.".into());
        }
        if !(matches!(plural.as_str(), "one_is_1" | "one_is_0_1")
            || plural.is_empty() && code == "en")
        {
            return Err("Unsupported plural rule.".into());
        }

        let mut labels = BTreeMap::new();
        let mut problems = Vec::new();
        for (key, label) in REFERENCE.lines().filter_map(|line| line.split_once('\t')) {
            let Some(value) = strings.remove(key) else {
                continue;
            };
            let text = value.as_str().filter(|text| !text.trim().is_empty());
            match text {
                Some(text) if !text.contains(['{', '}']) => {
                    labels
                        .entry(label.to_owned())
                        .or_insert_with(|| text.to_owned());
                }
                _ => problems.push((
                    key.to_owned(),
                    "Expected plain text without placeholders.".into(),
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
        Ok(Self(Arc::new(PackData {
            code,
            name,
            labels,
            problems,
        })))
    }
}

#[cfg(test)]
mod tests;
