// SPDX-License-Identifier: AGPL-3.0-only
// Library register adapted from Nota AboutLibraries.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::BTreeMap, sync::OnceLock};

use eframe::egui::{self, OpenUrl, RichText, Ui};
use serde::Deserialize;

use super::{quiet_button, strong};
use crate::{settings::Translation, theme};

/// Written by `tools/package/inventory.py --register`, which also writes each package's
/// notices.json. Packaging stops when the two differ.
const REGISTER: &str = include_str!("../../../../../packaging/third-party-notices.json");

#[derive(Deserialize)]
struct Register {
    components: Vec<Component>,
    texts: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Component {
    name: String,
    version: Option<String>,
    license: String,
    url: Option<String>,
    targets: Vec<String>,
    /// File name and key into `Register::texts`.
    notices: Vec<(String, String)>,
}

impl Component {
    fn title(&self) -> String {
        match &self.version {
            Some(version) => format!("{} {version}", self.name),
            None => self.name.clone(),
        }
    }

    fn built_for_this_platform(&self) -> bool {
        let system = match std::env::consts::OS {
            "macos" => "-apple-darwin",
            "windows" => "-pc-windows-msvc",
            _ => "-unknown-linux-gnu",
        };
        self.targets.iter().any(|target| {
            target
                .strip_suffix(system)
                .is_some_and(|arch| arch == std::env::consts::ARCH)
        })
    }
}

fn register() -> &'static Register {
    static REGISTER_ONCE: OnceLock<Register> = OnceLock::new();
    REGISTER_ONCE.get_or_init(|| {
        serde_json::from_str(REGISTER).expect("the generated notice register is valid JSON")
    })
}

#[derive(Default)]
pub(super) struct View {
    filter: String,
    /// The library whose notices are shown in place of the list.
    pub(super) open: Option<&'static str>,
}

impl View {
    pub(super) fn show(&mut self, ui: &mut Ui, language: &Translation) {
        let components = || {
            register()
                .components
                .iter()
                .filter(|component| component.built_for_this_platform())
        };
        if let Some(open) = self.open {
            if ui
                .add(quiet_button(language.text("Back to the library list")))
                .clicked()
            {
                self.open = None;
            }
            for component in components().filter(|component| component.name == open) {
                details(ui, component, language);
            }
            return;
        }
        ui.label(language.text("Libraries, fonts and documents distributed with NDMS. Select one to read its copyright and license."));
        let hint = language.text("Filter by name or license");
        let filter = theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.filter)
                .hint_text(hint)
                .char_limit(64),
        );
        filter.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, ui.is_enabled(), hint)
        });
        let wanted = self.filter.trim().to_lowercase();
        let mut shown = false;
        for component in components().filter(|component| {
            component.name.to_lowercase().contains(&wanted)
                || component.license.to_lowercase().contains(&wanted)
        }) {
            shown = true;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(egui::Button::new(component.title()).frame(false))
                    .clicked()
                {
                    self.open = Some(&component.name);
                }
                ui.label(theme::secondary(&component.license));
            });
        }
        if !shown {
            ui.label(theme::secondary(language.text("No libraries match.")));
        }
    }
}

fn details(ui: &mut Ui, component: &Component, language: &Translation) {
    ui.label(strong(component.title(), 14.0));
    ui.label(&component.license);
    if let Some(url) = component
        .url
        .as_deref()
        .filter(|url| url.starts_with("https://"))
        && ui
            .link(language.text("Source repository"))
            .on_hover_text(url)
            .clicked()
    {
        ui.ctx().open_url(OpenUrl::same_tab(url));
    }
    for (file, key) in &component.notices {
        ui.add_space(6.0);
        ui.label(theme::secondary(file));
        if let Some(text) = register().texts.get(key) {
            ui.label(RichText::new(text).monospace().size(11.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn f2435_register_accounts_for_every_locked_dependency() {
        #[derive(Deserialize)]
        struct Unused {
            not_distributed: BTreeSet<String>,
        }
        let locked: BTreeSet<_> = include_str!("../../../../../Cargo.lock")
            .split("[[package]]")
            .filter(|package| package.contains("\nsource = "))
            .map(|package| {
                let field = |name| {
                    package
                        .lines()
                        .find_map(|line| line.strip_prefix(name)?.strip_suffix('"'))
                        .unwrap()
                };
                format!("{} {}", field("name = \""), field("version = \""))
            })
            .collect();
        let register = register();
        let mut listed: BTreeSet<_> = register
            .components
            .iter()
            .filter(|component| component.version.is_some())
            .map(Component::title)
            .collect();
        let unused: Unused = serde_json::from_str(REGISTER).unwrap();
        assert!(listed.is_disjoint(&unused.not_distributed));
        listed.extend(unused.not_distributed);
        let missing: Vec<_> = locked.difference(&listed).collect();
        assert!(
            missing.is_empty(),
            "Run python3 tools/package/inventory.py --register for {missing:?}"
        );
        for component in &register.components {
            assert!(!component.notices.is_empty(), "{}", component.title());
            for (file, key) in &component.notices {
                let text = register.texts.get(key).map_or("", |text| text.trim());
                assert!(!text.is_empty(), "{} {file}", component.title());
            }
        }
    }

    #[test]
    fn f2435_each_release_platform_lists_its_own_libraries() {
        let register = register();
        let on = |target: &str| -> BTreeSet<&str> {
            register
                .components
                .iter()
                .filter(|c| c.targets.iter().any(|t| t == target))
                .map(|c| c.name.as_str())
                .collect()
        };
        for target in [
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
        ] {
            let names = on(target);
            for shared in ["Signalsmith Stretch", "Rust standard library", "egui"] {
                assert!(names.contains(shared), "{shared} on {target}");
            }
        }
        assert!(on("x86_64-unknown-linux-gnu").contains("alsa"));
        assert!(!on("aarch64-apple-darwin").contains("alsa"));
        assert!(
            register
                .components
                .iter()
                .any(Component::built_for_this_platform)
        );
    }
}
