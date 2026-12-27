// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Style};
use ndms_mcp::{AppearanceLook, ThemeDraft, ThemeTemplates, theme_template};
use serde_json::{Value, json};

use super::{
    AMBER, AMBER_WELL, BASE, CANVAS, CONTROL, DANGER, GREEN, INK, LINE, MUTED, PANEL, SELECTED,
    SOLO, SUBTLE, TRACKS, WARNING, WELL,
};

const ROLES: [(&str, Color32); 16] = [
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
];

thread_local! {
    static MAPPING: RefCell<Option<BTreeMap<[u8; 4], Color32>>> = const { RefCell::new(None) };
}

pub(super) fn color(stock: Color32) -> Color32 {
    MAPPING.with_borrow(|mapping| {
        mapping
            .as_ref()
            .and_then(|map| map.get(&stock.to_array()).copied())
            .unwrap_or(stock)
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
        let mut patch = prepare(look, theme)?;
        if !theme_accent {
            let classic = look == AppearanceLook::Classic;
            for stock in [AMBER, AMBER_WELL] {
                let user = super::surface(stock, classic);
                patch.colors.insert(stock.to_array(), user);
                patch.colors.insert(user.to_array(), user);
            }
        }
        let previous = ctx.style();
        MAPPING.with_borrow_mut(|mapping| *mapping = Some(patch.colors));
        let mut style = (*previous).clone();
        let v = &mut style.visuals;
        v.override_text_color = v.override_text_color.map(color);
        v.panel_fill = color(v.panel_fill);
        v.window_fill = color(v.window_fill);
        v.extreme_bg_color = color(v.extreme_bg_color);
        v.faint_bg_color = color(v.faint_bg_color);
        v.selection.bg_fill = color(v.selection.bg_fill);
        let recolor = |stroke: &mut Stroke| stroke.color = color(stroke.color);
        recolor(&mut v.window_stroke);
        recolor(&mut v.selection.stroke);
        v.window_corner_radius = CornerRadius::same(patch.card);
        let w = &mut v.widgets;
        for widget in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            widget.bg_fill = color(widget.bg_fill);
            widget.weak_bg_fill = color(widget.weak_bg_fill);
            recolor(&mut widget.bg_stroke);
            recolor(&mut widget.fg_stroke);
            widget.corner_radius = CornerRadius::same(patch.field);
        }
        ctx.set_style(style);
        Some(Self {
            id: theme.id().to_owned(),
            previous,
            context: ctx.clone(),
        })
    }
}

impl Drop for SkinPreview {
    fn drop(&mut self) {
        MAPPING.with_borrow_mut(|mapping| *mapping = None);
        self.context.set_style(self.previous.clone());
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
    if data["kind"] != "dark"
        || !data["font"].is_null()
        || data["radius"]["scale"]
            .as_f64()
            .is_some_and(|scale| scale != 1.)
    {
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
    let channel = |name: &str| {
        data["radius"]["steps"][name]
            .as_f64()
            .or_else(|| base.data()["radius"]["steps"][name].as_f64())
            .unwrap_or_default()
            .round() as u8
    };
    let mut colors = BTreeMap::new();
    for (name, stock) in supported {
        let hex = theme_colors[&name].as_str()?.strip_prefix('#')?;
        let shade = u32::from_str_radix(hex, 16).ok()?;
        let alpha = if hex.len() == 8 {
            (shade >> 24) as u8
        } else {
            255
        };
        let shade = Color32::from_rgba_unmultiplied(
            (shade >> 16) as u8,
            (shade >> 8) as u8,
            shade as u8,
            alpha,
        );
        colors.insert(stock.to_array(), shade);
        colors.insert(super::surface(stock, classic).to_array(), shade);
    }
    Some(PalettePatch {
        colors,
        card: channel("card"),
        field: channel("field"),
    })
}
