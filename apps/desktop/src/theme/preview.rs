// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use eframe::egui::{self, Color32, CornerRadius, Stroke, Style};
use ndms_mcp::{AppearanceLook, ThemeDraft, ThemeTemplates, theme_template};
use serde_json::{Value, json};

use super::accent::AccentShades;
use super::track_palette::{RETURN_A, RETURN_B, SHADE_DOWN, SHADE_UP};
use super::typography::{self, Typography};
use super::{
    AMBER, AMBER_WELL, BASE, CANVAS, CONTROL, DANGER, GREEN, GRID, INK, LINE, MUTED, PANEL,
    Palette, SELECTED, SOLO, SUBTLE, TRACKS, WARNING, WELL,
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

fn paint_roles(classic: bool) -> [(&'static str, Color32); 22] {
    [
        ("SurfaceAbyss", WELL),
        ("SurfaceCard", PANEL),
        ("SurfaceActive", super::surface(AMBER_WELL, classic)),
        ("TrackOff", WELL),
        ("GridSubBeat", super::mix(CANVAS, GRID, 0.55)),
        ("GridBeat", super::mix(CANVAS, GRID, 0.80)),
        ("GridBar", GRID),
        ("TextHeading", INK),
        ("TextStrong", INK),
        ("TextSecondary", MUTED),
        ("TextDisabled", SUBTLE),
        ("TextFaint", SUBTLE),
        ("DangerBright", DANGER),
        ("Seam", LINE),
        ("GraphBorder", LINE),
        (
            "TextOnAccent",
            super::contrast_ink(super::surface(AMBER, classic)),
        ),
        ("BorderDefault", LINE),
        ("BorderStrong", SUBTLE),
        ("TrackHeaderSelected", SELECTED),
        ("MeterSafe", GREEN),
        ("MeterHot", WARNING),
        ("MeterOver", DANGER),
    ]
}

#[derive(Clone, Copy)]
pub(crate) enum RadiusStep {
    Card,
    Group,
    Field,
    Cell,
    ValueBar,
    Switch,
    Fine,
}

struct Radii {
    scale: f64,
    steps: [Option<f64>; 7],
}

impl Radii {
    /// Classic's corners, for a theme that sets none (Looks.cs 61-80).
    const CLASSIC: Self = Self {
        scale: 0.4,
        steps: [
            Some(3.0),
            Some(3.0),
            Some(3.0),
            Some(2.0),
            Some(2.0),
            Some(2.0),
            Some(2.0),
        ],
    };

    fn from_theme(data: &Value) -> Self {
        let radius = &data["radius"];
        Self {
            scale: radius["scale"].as_f64().unwrap_or(1.0),
            steps: [
                "card", "group", "field", "cell", "valueBar", "switch", "fine",
            ]
            .map(|step| radius["steps"][step].as_f64()),
        }
    }

    fn pixels(&self, step: RadiusStep, default: u8) -> u8 {
        self.steps[step as usize]
            .unwrap_or(f64::from(default) * self.scale)
            .round() as u8
    }
}

const CONTROL_ROLES: [&str; 9] = [
    "KeyWhite",
    "KeyBlack",
    "Well",
    "KnobTrack",
    "VizInk",
    "AccentBright",
    "MarkerHot",
    "TooltipBg",
    "TooltipText",
];

thread_local! {
    static BUILTIN_ROLES: RefCell<BTreeMap<&'static str, Color32>> = const { RefCell::new(BTreeMap::new()) };
    static MAPPING: RefCell<Option<PalettePatch>> = const { RefCell::new(None) };
    static CLASSIC: Cell<bool> = const { Cell::new(false) };
}

/// The file of the theme in use. Without a palette that is the look's own.
pub(crate) fn theme_colors(palette: Option<Palette>, classic: bool) -> &'static Value {
    static LOOKS: OnceLock<Arc<ThemeTemplates>> = OnceLock::new();
    let data = palette.map_or_else(
        || {
            let looks = LOOKS.get_or_init(templates);
            if classic {
                &looks.classic
            } else {
                &looks.studio
            }
            .data()
        },
        |palette| palette.data(classic),
    );
    &data["colors"]
}

pub(super) fn set_builtin_roles(
    palette: Option<Palette>,
    classic: bool,
    worn: Option<AccentShades>,
) {
    CLASSIC.set(classic);
    BUILTIN_ROLES.with_borrow_mut(|roles| {
        roles.clear();
        if let Some(palette) = palette {
            let colors = &palette.data(classic)["colors"];
            for role in paint_roles(classic)
                .map(|(name, _)| name)
                .into_iter()
                .chain(CONTROL_ROLES)
            {
                roles.insert(role, file_color(colors, role).expect("bundled Nota color"));
            }
        }
        if let Some(worn) = worn {
            roles.insert("AccentBright", worn.bright);
            roles.insert("TextOnAccent", worn.ink);
        }
    });
}

pub(super) fn color_override(stock: Color32) -> Option<Color32> {
    MAPPING.with_borrow(|mapping| {
        mapping
            .as_ref()
            .and_then(|patch| patch.colors.get(&stock.to_array()).copied())
    })
}

pub(crate) fn role_color(role: &str, default: Color32) -> Color32 {
    MAPPING.with_borrow(|mapping| {
        mapping
            .as_ref()
            .and_then(|patch| patch.role_colors.get(role).copied())
            .or_else(|| BUILTIN_ROLES.with_borrow(|roles| roles.get(role).copied()))
            .unwrap_or(default)
    })
}

pub(crate) fn radius(step: RadiusStep, default: u8) -> u8 {
    MAPPING.with_borrow(|mapping| match mapping {
        Some(patch) => patch.radii.pixels(step, default),
        None if CLASSIC.get() => Radii::CLASSIC.pixels(step, default),
        None => default,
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
    let palette = if classic {
        Palette::EmberGraphite
    } else {
        Palette::StudioDark
    };
    let mut theme = palette.data(classic).clone();
    theme["id"] = json!(look.theme_id());
    theme["name"] = json!(look.label());
    theme["formatVersion"] = json!(2);
    let (card, field) = super::corner_radii(classic);
    theme["radius"] = json!({"steps":{"card":card,"field":field}});
    for (name, color) in supported_names()
        .map(|(name, stock)| (name, super::surface(stock, classic)))
        .chain(paint_roles(classic).map(|(name, color)| (name.to_owned(), color)))
    {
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
    previous_patch: Option<PalettePatch>,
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
        MAPPING.with_borrow(|mapping| {
            if let Some(previous) = mapping.as_ref() {
                for (&stock, &color) in &previous.colors {
                    patch.colors.entry(stock).or_insert(color);
                }
                for (&role, &color) in &previous.role_colors {
                    patch.role_colors.entry(role).or_insert(color);
                }
            }
        });
        Some(Self::wear(ctx, look, theme, patch, theme_accent))
    }

    pub(crate) fn wear_user(
        ctx: &egui::Context,
        look: AppearanceLook,
        theme: &ThemeDraft,
        theme_accent: bool,
    ) -> Option<Self> {
        let mut patch = palette_patch(look, theme, |_| true)?;
        let colors = &theme.data()["colors"];
        for role in CONTROL_ROLES {
            patch.role_colors.insert(role, file_color(colors, role)?);
        }
        patch
            .colors
            .insert(GRID.to_array(), file_color(colors, "GridBeat")?);
        Some(Self::wear(ctx, look, theme, patch, theme_accent))
    }

    fn wear(
        ctx: &egui::Context,
        look: AppearanceLook,
        theme: &ThemeDraft,
        mut patch: PalettePatch,
        theme_accent: bool,
    ) -> Self {
        let colors = &theme.data()["colors"];
        if !theme_accent
            && let Some(shades) =
                super::builtin::accent_on(colors).or_else(|| AccentShades::of_theme(colors))
        {
            let classic = look == AppearanceLook::Classic;
            for (stock, shade) in [(AMBER, shades.accent), (AMBER_WELL, shades.soft)] {
                for color in [stock, super::surface(stock, classic), shade] {
                    patch.colors.insert(color.to_array(), shade);
                }
            }
            patch.role_colors.insert("AccentBright", shades.bright);
            patch.role_colors.insert("TextOnAccent", shades.ink);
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
                .unwrap_or_else(|| super::worn_surface(stock, look == AppearanceLook::Classic))
        };
        let mut style = super::appearance_style(ctx, look == AppearanceLook::Classic, light, shade);
        let v = &mut style.visuals;
        let (card, field) = super::corner_radii(look == AppearanceLook::Classic);
        let border = patch.role_colors.get("BorderDefault").copied();
        let stroke = |stock: Color32| {
            patch
                .colors
                .get(&stock.to_array())
                .copied()
                .unwrap_or_else(|| super::builtin::color(stock).unwrap_or(stock))
        };
        v.window_stroke = Stroke::new(1.0, border.unwrap_or_else(|| stroke(LINE)));
        v.selection.stroke = Stroke::new(1.0, stroke(AMBER));
        v.text_cursor.stroke = v.selection.stroke;
        v.window_corner_radius = CornerRadius::same(patch.radii.pixels(RadiusStep::Card, card));
        let widgets = &mut v.widgets;
        if let Some(border) = border {
            widgets.noninteractive.bg_stroke.color = border;
            widgets.inactive.bg_stroke.color = border;
        }
        if let Some(border) = patch.role_colors.get("BorderStrong") {
            widgets.hovered.bg_stroke.color = *border;
        }
        if let Some(fill) = patch.role_colors.get("SurfaceActive") {
            widgets.active.bg_fill = *fill;
            widgets.active.weak_bg_fill = *fill;
        }
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(patch.radii.pixels(RadiusStep::Field, field));
        }
        let previous_patch = MAPPING.with_borrow_mut(|mapping| mapping.replace(patch));
        ctx.set_style(style);
        ctx.request_repaint();
        Self {
            id: theme.id().to_owned(),
            previous,
            previous_preference,
            previous_typography,
            previous_patch,
            context: ctx.clone(),
        }
    }
}

impl Drop for SkinPreview {
    fn drop(&mut self) {
        MAPPING.with_borrow_mut(|mapping| *mapping = self.previous_patch.take());
        self.context.set_style(self.previous.clone());
        self.context.set_theme(self.previous_preference);
        self.context.request_repaint();
        typography::wear(&self.context, std::mem::take(&mut self.previous_typography));
    }
}

struct PalettePatch {
    colors: BTreeMap<[u8; 4], Color32>,
    role_colors: BTreeMap<&'static str, Color32>,
    radii: Radii,
}

fn role_names(classic: bool) -> impl Iterator<Item = &'static str> {
    paint_roles(classic)
        .into_iter()
        .map(|(role, _)| role)
        .chain(["WellTrack", "SurfaceDeep", "VizInk", "AccentBright"])
}

fn prepare(look: AppearanceLook, theme: &ThemeDraft) -> Option<PalettePatch> {
    let classic = look == AppearanceLook::Classic;
    let templates = templates();
    let bases = if classic {
        [&templates.classic, &templates.studio]
    } else {
        [&templates.studio, &templates.classic]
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
    let theme_colors = data["colors"].as_object()?;
    let unchanged = |base: &ThemeDraft, name: &str| {
        matches!(
            (base.data()["colors"][name].as_str(), theme_colors.get(name).and_then(Value::as_str)),
            (Some(stock), Some(shade)) if stock.eq_ignore_ascii_case(shade)
        )
    };
    let base = bases.into_iter().find(|base| {
        theme_colors.keys().all(|name| {
            supported.contains_key(name)
                || role_names(classic).any(|role| role == name)
                || unchanged(base, name)
        })
    })?;
    let mut patch = palette_patch(look, theme, |name| {
        !unchanged(base, name)
            || match name {
                "TextOnAccent" | "AccentBright" => !unchanged(base, "Accent"),
                "SurfaceActive" => !unchanged(base, "AccentSoft"),
                _ => false,
            }
    })?;
    if data["radius"] == base.data()["radius"] {
        // Native controls use their local defaults, even when they share a radius role.
        patch.radii = if classic {
            Radii::CLASSIC
        } else {
            Radii::from_theme(&Value::Null)
        };
    }
    Some(patch)
}

fn palette_patch(
    look: AppearanceLook,
    theme: &ThemeDraft,
    include: impl Fn(&str) -> bool,
) -> Option<PalettePatch> {
    let classic = look == AppearanceLook::Classic;
    let data = theme.data();
    let mut colors = BTreeMap::new();
    for (name, stock) in supported_names().filter(|(name, _)| include(name)) {
        let shade = file_color(&data["colors"], &name)?;
        colors.insert(stock.to_array(), shade);
        colors.insert(super::surface(stock, classic).to_array(), shade);
    }
    let role_colors = role_names(classic)
        .filter(|role| include(role))
        .map(|role| Some((role, file_color(&data["colors"], role)?)))
        .collect::<Option<_>>()?;
    Some(PalettePatch {
        colors,
        role_colors,
        radii: if classic && !data["radius"].is_object() {
            Radii::CLASSIC
        } else {
            Radii::from_theme(data)
        },
    })
}

pub(super) fn file_color(colors: &Value, role: &str) -> Option<Color32> {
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
    pub(crate) card_radius: u8,
}

impl CardPreview {
    pub(crate) fn new(data: &Value, appearance: super::Appearance, classic: bool) -> Self {
        let shade = |role| file_color(&data["colors"], role).expect("validated theme color");
        let panel = shade("Panel");
        let (_, field) = super::corner_radii(classic);
        let radii = Radii::from_theme(data);
        Self {
            background: shade("BgApp"),
            canvas: shade("CanvasBg"),
            panel,
            control: shade("SurfaceRaised"),
            card: shade("SurfaceCard"),
            text: shade("TextPrimary"),
            muted: shade("TextMuted"),
            accent: AccentShades::worn(
                &data["colors"],
                appearance.accent,
                appearance.custom_accent,
            )
            .map_or_else(|| shade("Accent"), |worn| worn.accent),
            tracks: ["Track1", "Track2", "Track3", "Track4"].map(shade),
            field_radius: radii.pixels(RadiusStep::Field, field),
            card_radius: radii.pixels(RadiusStep::Card, field),
        }
    }
}
