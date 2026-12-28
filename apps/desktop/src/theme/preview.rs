// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Style};
use ndms_mcp::{AppearanceLook, ThemeDraft, ThemeTemplates, theme_template};
use serde_json::{Value, json};

use super::track_palette::{RETURN_A, RETURN_B, SHADE_DOWN, SHADE_UP};
use super::typography::{self, Typography};
use super::{
    AMBER, AMBER_WELL, BASE, CANVAS, CONTROL, DANGER, GREEN, INK, LINE, MUTED, PANEL, SELECTED,
    SOLO, SUBTLE, TRACKS, WARNING, WELL,
};

const ROLES: [(&str, Color32); 20] = [
    ("BgApp", BASE),
    ("CanvasBg", CANVAS),
    ("BgSunken", WELL),
    ("Panel", PANEL),
    ("SurfaceRaised", CONTROL),
    ("SurfaceHover", SELECTED),
    ("Rule", LINE),
    ("TextPrimary", INK),
    ("TextMuted", MUTED),
    ("TextTertiary", SUBTLE),
    ("Accent", AMBER),
    ("AccentSoft", AMBER_WELL),
    ("Warning", WARNING),
    ("Danger", DANGER),
    ("Success", GREEN),
    ("Solo", SOLO),
    ("ShadeUp", SHADE_UP),
    ("ShadeDown", SHADE_DOWN),
    ("ReturnA", RETURN_A),
    ("ReturnB", RETURN_B),
];

thread_local! {
    static MAPPING: RefCell<Option<BTreeMap<[u8; 4], Color32>>> = const { RefCell::new(None) };
}

pub(super) fn color_override(stock: Color32) -> Option<Color32> {
    MAPPING.with_borrow(|mapping| {
        mapping
            .as_ref()
            .and_then(|map| map.get(&stock.to_array()).copied())
    })
}

fn supported_names() -> impl Iterator<Item = (String, Color32)> {
    ROLES
        .into_iter()
        .map(|(name, color)| (name.to_owned(), color))
        .chain(
            TRACKS
                .into_iter()
                .enumerate()
                .map(|(index, color)| (format!("Track{}", index + 1), color)),
        )
}

fn stock_file(look: AppearanceLook) -> ThemeDraft {
    let classic = look == AppearanceLook::Classic;
    let mut theme: Value = serde_json::from_str(include_str!("appearance-base.json"))
        .expect("bundled Nota theme format template");
    theme["id"] = json!(look.theme_id());
    theme["name"] = json!(look.label());
    theme["formatVersion"] = json!(2);
    let (card, field) = super::corner_radii(classic);
    theme["radius"] = json!({"steps":{"card":card,"field":field}});
    for (name, stock) in supported_names() {
        let color = super::surface(stock, classic);
        theme["colors"][&name] = json!(format!(
            "#{:02X}{:02X}{:02X}",
            color.r(),
            color.g(),
            color.b()
        ));
    }
    theme_template(theme).expect("native NDMS palette produces a valid theme file")
}

pub(crate) fn templates() -> Arc<ThemeTemplates> {
    static TEMPLATES: OnceLock<Arc<ThemeTemplates>> = OnceLock::new();
    TEMPLATES
        .get_or_init(|| {
            Arc::new(ThemeTemplates {
                studio: stock_file(AppearanceLook::New),
                classic: stock_file(AppearanceLook::Classic),
            })
        })
        .clone()
}

/// A temporary preview owns the previous egui style and clears itself on drop.
pub(crate) struct SkinPreview {
    id: String,
    previous: Arc<Style>,
    previous_preference: egui::ThemePreference,
    previous_typography: Typography,
    previous_colors: Option<BTreeMap<[u8; 4], Color32>>,
    context: egui::Context,
}

impl SkinPreview {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn applicable(look: AppearanceLook, theme: &ThemeDraft) -> bool {
        prepare(look, theme).is_some()
    }

    pub(crate) fn apply(
        ctx: &egui::Context,
        look: AppearanceLook,
        theme: &ThemeDraft,
        theme_accent: bool,
    ) -> Option<Self> {
        let patch = prepare(look, theme)?;
        Some(Self::wear(ctx, look, theme, patch, theme_accent))
    }

    pub(crate) fn wear_user(
        ctx: &egui::Context,
        look: AppearanceLook,
        theme: &ThemeDraft,
        theme_accent: bool,
    ) -> Option<Self> {
        let patch = palette_patch(look, theme)?;
        Some(Self::wear(ctx, look, theme, patch, theme_accent))
    }

    fn wear(
        ctx: &egui::Context,
        look: AppearanceLook,
        theme: &ThemeDraft,
        mut patch: PalettePatch,
        theme_accent: bool,
    ) -> Self {
        if !theme_accent {
            let classic = look == AppearanceLook::Classic;
            for stock in [AMBER, AMBER_WELL] {
                let user = super::worn_surface(stock, classic);
                patch.colors.insert(stock.to_array(), user);
                patch.colors.insert(user.to_array(), user);
            }
        }
        let light = super::user::is_light(theme);
        let previous_preference = ctx.options(|options| options.theme_preference);
        ctx.set_theme(if light {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        let previous = ctx.style();
        let previous_typography = typography::current(ctx);
        typography::wear(
            ctx,
            Typography::skin(look == AppearanceLook::Classic, theme),
        );
        let shade = |stock: Color32| {
            patch
                .colors
                .get(&stock.to_array())
                .copied()
                .unwrap_or(stock)
        };
        let mut style = super::appearance_style(ctx, look == AppearanceLook::Classic, light, shade);
        let v = &mut style.visuals;
        v.window_stroke = Stroke::new(1.0, shade(LINE));
        v.selection.stroke = Stroke::new(1.0, shade(AMBER));
        v.window_corner_radius = CornerRadius::same(patch.card);
        let widgets = &mut v.widgets;
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(patch.field);
        }
        let previous_colors = MAPPING.with_borrow_mut(|mapping| mapping.replace(patch.colors));
        ctx.set_style(style);
        ctx.request_repaint();
        Self {
            id: theme.id().to_owned(),
            previous,
            previous_preference,
            previous_typography,
            previous_colors,
            context: ctx.clone(),
        }
    }
}

impl Drop for SkinPreview {
    fn drop(&mut self) {
        MAPPING.with_borrow_mut(|mapping| *mapping = self.previous_colors.take());
        self.context.set_style(self.previous.clone());
        self.context.set_theme(self.previous_preference);
        self.context.request_repaint();
        typography::wear(&self.context, std::mem::take(&mut self.previous_typography));
    }
}

struct PalettePatch {
    colors: BTreeMap<[u8; 4], Color32>,
    card: u8,
    field: u8,
}

fn prepare(look: AppearanceLook, theme: &ThemeDraft) -> Option<PalettePatch> {
    let classic = look == AppearanceLook::Classic;
    let templates = templates();
    let base = if classic {
        &templates.classic
    } else {
        &templates.studio
    };
    let data = theme.data();
    if ["family", "values"].iter().any(|key| {
        data["font"][key]
            .as_str()
            .is_some_and(|name| !typography::eligible_name(name))
    }) {
        return None;
    }
    let supported: BTreeMap<_, _> = supported_names().collect();
    let base_colors = base.data()["colors"].as_object()?;
    let theme_colors = data["colors"].as_object()?;
    if theme_colors.iter().any(|(name, shade)| {
        !supported.contains_key(name)
            && !base_colors.get(name).is_some_and(|stock| {
                matches!((stock.as_str(), shade.as_str()), (Some(stock), Some(shade)) if stock.eq_ignore_ascii_case(shade))
            })
    }) {
        return None;
    }
    let steps = data["radius"]["steps"].as_object();
    if steps.is_some_and(|steps| {
        steps
            .keys()
            .any(|key| !matches!(key.as_str(), "card" | "field"))
    }) {
        return None;
    }
    palette_patch(look, theme)
}

fn palette_patch(look: AppearanceLook, theme: &ThemeDraft) -> Option<PalettePatch> {
    let classic = look == AppearanceLook::Classic;
    let (base_card, base_field) = super::corner_radii(classic);
    let data = theme.data();
    let radius_scale = data["radius"]["scale"].as_f64().unwrap_or(1.0);
    let channel = |name: &str, base: u8| {
        data["radius"]["steps"][name]
            .as_f64()
            .unwrap_or(f64::from(base) * radius_scale)
            .round() as u8
    };
    let mut colors = BTreeMap::new();
    for (name, stock) in supported_names() {
        let shade = file_color(&data["colors"], &name)?;
        colors.insert(stock.to_array(), shade);
        colors.insert(super::surface(stock, classic).to_array(), shade);
    }
    Some(PalettePatch {
        colors,
        card: channel("card", base_card),
        field: channel("field", base_field),
    })
}

fn file_color(colors: &Value, role: &str) -> Option<Color32> {
    let hex = colors[role].as_str()?.strip_prefix('#')?;
    let shade = u32::from_str_radix(hex, 16).ok()?;
    let alpha = if hex.len() == 8 {
        (shade >> 24) as u8
    } else {
        255
    };
    Some(Color32::from_rgba_unmultiplied(
        (shade >> 16) as u8,
        (shade >> 8) as u8,
        shade as u8,
        alpha,
    ))
}

pub(crate) struct CardPreview {
    pub(crate) background: Color32,
    pub(crate) canvas: Color32,
    pub(crate) panel: Color32,
    pub(crate) control: Color32,
    pub(crate) card: Color32,
    pub(crate) text: Color32,
    pub(crate) muted: Color32,
    pub(crate) accent: Color32,
    pub(crate) tracks: [Color32; 4],
    pub(crate) field_radius: u8,
}

impl CardPreview {
    pub(crate) fn new(data: &Value, appearance: super::Appearance, classic: bool) -> Self {
        let shade = |role| file_color(&data["colors"], role).expect("validated theme color");
        let panel = shade("Panel");
        let (_, field) = super::corner_radii(classic);
        let radius_scale = data["radius"]["scale"].as_f64().unwrap_or(1.0);
        Self {
            background: shade("BgApp"),
            canvas: shade("CanvasBg"),
            panel,
            control: shade("SurfaceRaised"),
            card: shade("SurfaceCard"),
            text: shade("TextPrimary"),
            muted: shade("TextMuted"),
            accent: appearance
                .accent
                .override_color(appearance.custom_accent)
                .map_or_else(
                    || shade("Accent"),
                    |accent| super::builtin::readable_accent(accent, panel),
                ),
            tracks: ["Track1", "Track2", "Track3", "Track4"].map(shade),
            field_radius: data["radius"]["steps"]["field"]
                .as_f64()
                .unwrap_or(f64::from(field) * radius_scale)
                .round() as u8,
        }
    }
}
