// SPDX-License-Identifier: AGPL-3.0-only
// Typeface roles follow Nota DAW at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, Id};
use ndms_mcp::ThemeDraft;

#[cfg(any(test, target_os = "macos", target_os = "linux", windows))]
#[path = "typography/installed.rs"]
mod installed;
#[cfg(test)]
#[path = "typography/tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::mock_fonts;

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn use_installed_fonts(ctx: &egui::Context) {
    let lookup: tests::Lookup = installed::lookup;
    ctx.data_mut(|data| data.insert_temp(Id::NULL, lookup));
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Typography {
    classic: bool,
    words: Option<String>,
    values: Option<String>,
}

impl Typography {
    pub(super) fn stock(classic: bool) -> Self {
        Self {
            classic,
            ..Self::default()
        }
    }

    pub(super) fn skin(classic: bool, theme: &ThemeDraft) -> Self {
        let font = &theme.data()["font"];
        let name = |role: &str| font[role].as_str().map(str::trim).map(str::to_owned);
        Self {
            classic,
            words: name("family"),
            values: name("values"),
        }
    }
}

#[derive(Clone)]
struct Worn {
    typography: Typography,
    revision: u64,
}

#[derive(Default)]
struct FontUpdates {
    active_passes: usize,
    pending: Option<FontDefinitions>,
}

impl egui::Plugin for FontUpdates {
    fn debug_name(&self) -> &'static str {
        "theme font updates"
    }

    fn on_begin_pass(&mut self, _: &egui::Context) {
        self.active_passes += 1;
    }

    fn on_end_pass(&mut self, ctx: &egui::Context) {
        self.active_passes = self.active_passes.saturating_sub(1);
        // Immediate viewports share the atlas, and discarded passes still upload texture deltas.
        if self.active_passes == 0
            && !ctx.will_discard()
            && let Some(fonts) = self.pending.take()
        {
            ctx.set_fonts(fonts);
            ctx.request_repaint();
        }
    }
}

pub(super) fn code_family() -> FontFamily {
    FontFamily::Name(super::SCRIPT_REGULAR.into())
}

pub(super) fn current(ctx: &egui::Context) -> Typography {
    ctx.data(|data| data.get_temp::<Worn>(Id::NULL))
        .map(|worn| worn.typography)
        .unwrap_or_default()
}

pub(super) fn wear(ctx: &egui::Context, typography: Typography) {
    let previous = ctx.data(|data| data.get_temp::<Worn>(Id::NULL));
    if previous
        .as_ref()
        .is_some_and(|worn| worn.typography == typography)
    {
        return;
    }
    install(ctx, typography);
}

fn install(ctx: &egui::Context, typography: Typography) {
    let previous = ctx.data(|data| data.get_temp::<Worn>(Id::NULL));
    let revision = previous.map_or(0, |worn| worn.revision + 1);
    let mut fonts = definitions(ctx, &typography);
    // A fresh definition supersedes a queued A → B update if A is reselected before the next pass.
    fonts.families.insert(
        FontFamily::Name(format!("theme revision {revision}").into()),
        Vec::new(),
    );
    let updates = ctx.plugin_or_default::<FontUpdates>();
    let mut updates = updates.lock();
    if updates.active_passes == 0 {
        ctx.set_fonts(fonts);
        ctx.request_repaint();
    } else {
        updates.pending = Some(fonts);
    }
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::NULL,
            Worn {
                typography,
                revision,
            },
        )
    });
}

/// The faces that the theme cards on screen name themselves in, by family name.
#[derive(Clone, Default)]
struct CardFonts(BTreeMap<String, Option<Arc<FontData>>>);

fn card_key(family: &str) -> String {
    family.trim().to_lowercase()
}

fn card_role(key: &str) -> FontFamily {
    FontFamily::Name(format!("theme card {key}").into())
}

/// Loads the fonts of the listed theme cards, each once, and drops all others.
pub(crate) fn list_card_fonts<'a>(
    ctx: &egui::Context,
    families: impl IntoIterator<Item = &'a str>,
) {
    let wanted: BTreeMap<_, _> = families
        .into_iter()
        .filter(|family| eligible_name(family))
        .map(|family| (card_key(family), family))
        .collect();
    let held = ctx
        .data(|data| data.get_temp::<CardFonts>(Id::NULL))
        .unwrap_or_default();
    if held.0.keys().eq(wanted.keys()) {
        return;
    }
    let cards = CardFonts(
        wanted
            .into_iter()
            .map(|(key, family)| {
                let face = held.0.get(&key).cloned();
                (key, face.unwrap_or_else(|| lookup(ctx, family)))
            })
            .collect(),
    );
    let loaded = [&held, &cards]
        .into_iter()
        .any(|cards| cards.0.values().any(Option::is_some));
    ctx.data_mut(|data| data.insert_temp(Id::NULL, cards));
    if loaded {
        install(ctx, current(ctx));
    }
}

/// A theme's own font for the name on its card (PreferencesWindow.Skins.cs:43-44). None while
/// it is not installed or not loaded yet.
pub(crate) fn card_font(ctx: &egui::Context, family: &str) -> Option<FontFamily> {
    let role = card_role(&card_key(family));
    ctx.fonts(|fonts| fonts.definitions().families.contains_key(&role))
        .then_some(role)
}

fn definitions(ctx: &egui::Context, typography: &Typography) -> FontDefinitions {
    static BASE: OnceLock<FontDefinitions> = OnceLock::new();
    let mut fonts = BASE.get_or_init(super::platform_fonts).clone();
    let look_up = |name| lookup(ctx, name);
    let words = typography.words.as_deref().and_then(look_up);
    let values = typography.values.as_deref().and_then(look_up);
    let classic = typography.classic;
    let display = super::display_family();
    let proportional = FontFamily::Proportional;
    let monospace = FontFamily::Monospace;
    prepend(
        &mut fonts,
        "geist-ui",
        geist(include_bytes!("../../fonts/Geist-Regular.ttf")),
        [&proportional],
    );
    prepend(
        &mut fonts,
        "geist-display",
        geist(include_bytes!("../../fonts/Geist-Medium.ttf")),
        [&display],
    );
    if let Some(face) = words {
        prepend(&mut fonts, "skin-words", face, [&proportional, &display]);
    }
    let measure = if classic { code_family() } else { proportional };
    fonts
        .families
        .insert(monospace.clone(), fonts.families[&measure].clone());
    if let Some(face) = values {
        prepend(&mut fonts, "skin-values", face, [&monospace]);
    }
    let cards = ctx
        .data(|data| data.get_temp::<CardFonts>(Id::NULL))
        .unwrap_or_default();
    for (key, face) in cards.0 {
        let Some(face) = face else {
            continue;
        };
        let role = card_role(&key);
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        fonts.families.insert(role.clone(), fallback);
        prepend(&mut fonts, &format!("card {key}"), face, [&role]);
    }
    fonts
}

pub(super) fn geist(bytes: &'static [u8]) -> Arc<FontData> {
    // Geist's line box is 1300/1000 em. Keep the 1149/1000 em used to size the compact controls.
    Arc::new(FontData::from_static(bytes).tweak(egui::FontTweak {
        scale: 1149.0 / 1300.0,
        ..Default::default()
    }))
}

fn prepend<'a>(
    fonts: &mut FontDefinitions,
    key: &str,
    face: Arc<FontData>,
    roles: impl IntoIterator<Item = &'a FontFamily>,
) {
    fonts.font_data.insert(key.to_owned(), face);
    for role in roles {
        fonts
            .families
            .get_mut(role)
            .expect("typography role")
            .insert(0, key.to_owned());
    }
}

pub(super) fn eligible_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

fn lookup(_ctx: &egui::Context, name: &str) -> Option<Arc<FontData>> {
    if !eligible_name(name) {
        return None;
    }
    #[cfg(all(not(test), any(target_os = "macos", target_os = "linux", windows)))]
    return installed::lookup(name);
    #[cfg(test)]
    return _ctx
        .data(|data| data.get_temp::<tests::Lookup>(Id::NULL))
        .and_then(|find| find(name));
    #[cfg(all(not(test), not(any(target_os = "macos", target_os = "linux", windows))))]
    None
}
