// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// NotaPalette.cs:34-330 at ea4778c2.

//! Every colour token of the worn theme, read at paint time as Nota's palette slots are.

use std::{cell::RefCell, collections::BTreeMap};

use eframe::egui::Color32;
use serde_json::Value;

use super::{Accent, Palette, accent, color, preview, role_color};

/// The accent of the settings, with the colour that `Accent::Custom` stands for.
type Choice = (Accent, [u8; 3]);

pub(super) const NO_CHOICE: Choice = (Accent::Orange, [0; 3]);

type Tokens = BTreeMap<&'static str, Color32>;

struct Worn {
    tokens: Tokens,
    light: bool,
    /// The look has its own colours for some tokens, because it wears no palette.
    own_look: Option<bool>,
}

thread_local! {
    static PALETTE: RefCell<Worn> = RefCell::new(Worn::new(&studio_dark()["colors"], false, NO_CHOICE));
    static SKIN: RefCell<Option<Worn>> = const { RefCell::new(None) };
}

fn studio_dark() -> &'static Value {
    Palette::StudioDark.data(false)
}

impl Worn {
    fn new(colors: &Value, light: bool, (choice, custom): Choice) -> Self {
        let names = studio_dark()["colors"].as_object().expect("bundled theme");
        let tokens = names
            .keys()
            .filter_map(|name| Some((name.as_str(), preview::file_color(colors, name)?)))
            .chain(accent::worn_tokens(colors, choice, custom))
            .collect();
        Self {
            tokens,
            light,
            own_look: None,
        }
    }
}

/// Slots start in Studio Dark, so anything read before the first theme has a real value.
pub(super) fn wear_palette(palette: Option<Palette>, classic: bool, choice: Choice) {
    let own_look = palette.is_none().then_some(classic);
    let palette = palette.unwrap_or(Palette::StudioDark);
    PALETTE.set(Worn {
        own_look,
        ..Worn::new(&palette.data(classic)["colors"], palette.is_light(), choice)
    });
}

/// Tokens of a theme file that is worn over the palette. Dropping it brings the last ones back.
pub(super) struct Skin(Option<Worn>);

impl Skin {
    pub(super) fn wear(colors: &Value, light: bool, choice: Choice) -> Self {
        Self(SKIN.replace(Some(Worn::new(colors, light, choice))))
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

/// The colour of a theme token, such as `role("Record")`.
pub(crate) fn role(name: &'static str) -> Color32 {
    if let Some(stock) = preview::stock_role(name) {
        return color(stock);
    }
    let (own, own_look) = worn(|worn| {
        let own = worn.tokens.get(name);
        (*own.expect("a token of the theme catalogue"), worn.own_look)
    });
    let look = own_look.and_then(|classic| preview::look_role(name, classic));
    role_color(name, look.map_or(own, color))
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
