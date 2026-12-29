// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// NotaPalette.cs:34-330 and Accent.cs:104-200 at ea4778c2.

//! Every colour token of the worn theme, read at paint time as Nota's palette slots are.

use std::{cell::RefCell, collections::BTreeMap};

use eframe::egui::Color32;
use serde_json::Value;

use super::{AMBER, Palette, color, preview, role_color};

type Tokens = BTreeMap<&'static str, Color32>;

struct Worn {
    tokens: Tokens,
    light: bool,
    /// The look has its own colours for some tokens, because it wears no palette.
    own_look: Option<bool>,
}

thread_local! {
    static PALETTE: RefCell<Worn> = RefCell::new(Worn::new(&studio_dark()["colors"], false));
    static SKIN: RefCell<Option<Worn>> = const { RefCell::new(None) };
}

fn studio_dark() -> &'static Value {
    Palette::StudioDark.data(false)
}

impl Worn {
    fn new(colors: &Value, light: bool) -> Self {
        let names = studio_dark()["colors"].as_object().expect("bundled theme");
        let tokens = names
            .keys()
            .filter_map(|name| Some((name.as_str(), preview::file_color(colors, name)?)))
            .collect();
        Self {
            tokens,
            light,
            own_look: None,
        }
    }
}

/// Slots start in Studio Dark, so anything read before the first theme has a real value.
pub(super) fn wear_palette(palette: Option<Palette>, classic: bool) {
    let own_look = palette.is_none().then_some(classic);
    let palette = palette.unwrap_or(Palette::StudioDark);
    PALETTE.set(Worn {
        own_look,
        ..Worn::new(&palette.data(classic)["colors"], palette.is_light())
    });
}

/// Tokens of a theme file that is worn over the palette. Dropping it brings the last ones back.
pub(super) struct Skin(Option<Worn>);

impl Skin {
    pub(super) fn wear(colors: &Value, light: bool) -> Self {
        Self(SKIN.replace(Some(Worn::new(colors, light))))
    }
}

impl Drop for Skin {
    fn drop(&mut self) {
        SKIN.set(self.0.take());
    }
}

fn worn<T>(read: impl FnOnce(&Worn) -> T) -> T {
    SKIN.with_borrow(|skin| match skin {
        Some(skin) => read(skin),
        None => PALETTE.with_borrow(read),
    })
}

/// The accent and the tokens that move with its lightness (Accent.cs:104-109).
const ACCENT_SOLID: [&str; 11] = [
    "AccentBright",
    "AccentHover",
    "AccentDeep",
    "AccentPale",
    "SystemAccent",
    "SystemAccentLight1",
    "SystemAccentLight2",
    "SystemAccentLight3",
    "SystemAccentDark1",
    "SystemAccentDark2",
    "SystemAccentDark3",
];
/// The accent washed over the theme's surfaces: these keep the theme's lightness.
const ACCENT_BLEND: [&str; 5] = [
    "AccentDim",
    "AccentEdge",
    "AccentMute",
    "AccentSubtle",
    "BorderBrass",
];

/// The colour of a theme token, such as `role("Record")`.
pub(crate) fn role(name: &'static str) -> Color32 {
    if let Some(stock) = preview::stock_role(name) {
        return color(stock);
    }
    let (own, accent, own_look) = worn(|worn| {
        let token = |name| {
            *worn
                .tokens
                .get(name)
                .expect("a token of the theme catalogue")
        };
        (token(name), token("Accent"), worn.own_look)
    });
    if let Some(look) = own_look.and_then(|classic| preview::look_role(name, classic)) {
        return role_color(name, color(look));
    }
    let chosen = color(AMBER);
    let default = if chosen == accent || chosen == AMBER {
        own
    } else if ACCENT_SOLID.contains(&name) {
        tint(own, accent, chosen, true)
    } else if ACCENT_BLEND.contains(&name) {
        tint(own, accent, chosen, false)
    } else if name == "TextOnAccent" {
        ink_on(chosen)
    } else {
        own
    };
    role_color(name, default)
}

/// The identity hue of one visualiser, given as its value on dark themes. A light theme gets
/// the same hue, darkened to read on its ground (NotaPalette.cs:176-245).
pub(crate) fn ink(dark: u32) -> Color32 {
    let named = match dark {
        0xD8A03D => Some("Accent"),
        0x5B9E9C => Some("Teal"),
        0xB57286 => Some("Rose"),
        0x6D8FB5 => Some("Steel"),
        0xB8862E => Some("Threshold"),
        0x2A2317 => Some("AccentSubtle"),
        _ => {
            let hex = format!("#{dark:06X}");
            studio_dark()["colors"]
                .as_object()
                .and_then(|tokens| tokens.iter().find(|(_, value)| **value == hex))
                .map(|(name, _)| name.as_str())
        }
    };
    if let Some(name) = named {
        return role(name);
    }
    let [_, r, g, b] = dark.to_be_bytes();
    if !worn(|worn| worn.light) {
        return Color32::from_rgb(r, g, b);
    }
    match dark {
        0x8A8F98 => Color32::from_rgb(0x5A, 0x60, 0x68),
        0xCDEEF8 => Color32::from_rgb(0x0E, 0x54, 0x70),
        0x12181B => Color32::from_rgb(0xDC, 0xE6, 0xE8),
        0x1A2B31 => Color32::from_rgb(0xC8, 0xDE, 0xE4),
        _ => {
            let [h, s, l] = hsl([r, g, b]);
            from_hsl([
                h,
                (s * 1.12).min(100.0),
                (73.3 - 0.545 * l).clamp(18.0, 58.0),
            ])
        }
    }
}

/// Dark ink or white, whichever reads better on a fill (NotaPalette.cs:124-126).
pub(crate) fn ink_on(fill: Color32) -> Color32 {
    let dark = Color32::from_rgb(0x17, 0x18, 0x1A);
    let luminance = |color: Color32| {
        let [r, g, b] = linear(color, 0.03928);
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let contrast = |ink| {
        let (ink, fill): (f64, f64) = (luminance(ink), luminance(fill));
        ink.max(fill) / ink.min(fill)
    };
    if contrast(dark) >= contrast(Color32::WHITE) {
        dark
    } else {
        Color32::WHITE
    }
}

fn linear(color: Color32, knee: f64) -> [f64; 3] {
    [color.r(), color.g(), color.b()].map(|channel| {
        let value = f64::from(channel) / 255.0;
        if value <= knee {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
}

/// One of the theme's own accent shades, moved as its accent moved to the chosen one
/// (Accent.cs:178-191).
fn tint(own: Color32, from: Color32, to: Color32, solid: bool) -> Color32 {
    let [[l, c, h], from, to] = [own, from, to].map(oklch);
    let lightness = if solid { l + to[0] - from[0] } else { l };
    let chroma = if from[1] > 1e-6 {
        c * to[1] / from[1]
    } else {
        to[1]
    };
    in_gamut([lightness, chroma, h + to[2] - from[2]])
}

/// Lightness, chroma and hue in radians (Accent.cs:254-267).
fn oklch(color: Color32) -> [f64; 3] {
    let [r, g, b] = linear(color, 0.04045);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
    let lightness = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    [lightness, a.hypot(b), b.atan2(a)]
}

/// The nearest sRGB colour: chroma shrinks until it fits (Accent.cs:269-291).
fn in_gamut([lightness, chroma, hue]: [f64; 3]) -> Color32 {
    let lightness = lightness.clamp(0.0, 1.0);
    let rgb = |chroma: f64| {
        let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
        let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s = (lightness - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        [
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        ]
    };
    let fits = |rgb: &[f64; 3]| rgb.iter().all(|value| (-1e-4..=1.0 + 1e-4).contains(value));
    let [r, g, b] = (0..60)
        .map(|step| rgb(chroma * 0.95_f64.powi(step)))
        .find(fits)
        .unwrap_or_else(|| rgb(0.0))
        .map(|value| {
            let value = value.clamp(0.0, 1.0);
            let gamma = if value <= 0.0031308 {
                12.92 * value
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            (gamma.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8
        });
    Color32::from_rgb(r, g, b)
}

fn hsl(color: [u8; 3]) -> [f64; 3] {
    let [r, g, b] = color.map(|channel| f64::from(channel) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (span, l) = (max - min, (max + min) / 2.0);
    if span == 0.0 {
        return [0.0, 0.0, l * 100.0];
    }
    let hue = if max == r {
        60.0 * (((g - b) / span) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / span + 2.0)
    } else {
        60.0 * ((r - g) / span + 4.0)
    };
    let saturation = span / (1.0 - (2.0 * l - 1.0).abs());
    [(hue + 360.0) % 360.0, saturation * 100.0, l * 100.0]
}

fn from_hsl([h, s, l]: [f64; 3]) -> Color32 {
    let (s, l) = (s / 100.0, l / 100.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let rgb = match h {
        h if h < 60.0 => [c, x, 0.0],
        h if h < 120.0 => [x, c, 0.0],
        h if h < 180.0 => [0.0, c, x],
        h if h < 240.0 => [0.0, x, c],
        h if h < 300.0 => [x, 0.0, c],
        _ => [c, 0.0, x],
    };
    let [r, g, b] = rgb.map(|value| ((value + m) * 255.0).round_ties_even() as u8);
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests;
