// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Nota Accent.cs:104-280 at ea4778c2, for the accent colors that NDMS paints.

use eframe::egui::Color32;
use serde_json::Value;

use super::preview::file_color;
use super::{Accent, Palette};

const BUILT_IN: [Palette; 4] = [
    Palette::StudioDark,
    Palette::StudioLight,
    Palette::EmberGraphite,
    Palette::EmberPaper,
];
const STATES: [&str; 4] = ["Record", "Mute", "Solo", "Success"];
/// The tokens that are the accent itself, which move with its lightness (Accent.cs:96-101).
const SOLID: [&str; 11] = [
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
/// The accent washed over the theme's surfaces, which keeps the theme's lightness.
const BLEND: [&str; 5] = [
    "AccentDim",
    "AccentEdge",
    "AccentMute",
    "AccentSubtle",
    "BorderBrass",
];
const INK_DARK: Color32 = Color32::from_rgb(0x17, 0x18, 0x1A);
const MIN_CHROMA: f64 = 0.05;
const STEP: f64 = 0.005;

/// Lightness, chroma and hue in degrees.
type OkLch = [f64; 3];

/// A theme's accent colors, re-colored for the accent that the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AccentShades {
    pub(super) accent: Color32,
    pub(super) bright: Color32,
    pub(super) soft: Color32,
    pub(super) ink: Color32,
}

impl AccentShades {
    /// The theme's own accent.
    pub(super) fn of_theme(colors: &Value) -> Option<Self> {
        Some(Self {
            accent: opaque(colors, "Accent")?,
            bright: opaque(colors, "AccentBright")?,
            soft: opaque(colors, "AccentSoft")?,
            ink: opaque(colors, "TextOnAccent")?,
        })
    }

    /// How a theme wears a choice. None when the theme keeps its own accent, because the choice
    /// is Orange or this theme cannot wear it.
    pub(super) fn worn(colors: &Value, choice: Accent, custom: [u8; 3]) -> Option<Self> {
        let (shades, _) = Self::wear(colors, choice, custom)?.ok()?;
        Some(shades)
    }

    /// A preset keeps the theme's lightness; either kind moves it by the smallest step that
    /// stays readable. Says whether it moved.
    fn wear(
        colors: &Value,
        choice: Accent,
        custom: [u8; 3],
    ) -> Option<Result<(Self, bool), Refusal>> {
        let theme = Self::of_theme(colors)?;
        let (target, moved) = match Self::target_step(colors, choice, custom)? {
            Ok(found) => found,
            Err(refusal) => return Some(Err(refusal)),
        };
        Some(Ok((theme.tint(target), moved)))
    }

    fn target_step(
        colors: &Value,
        choice: Accent,
        custom: [u8; 3],
    ) -> Option<Result<(OkLch, bool), Refusal>> {
        let theme = Self::of_theme(colors)?;
        let (target, reach) = match choice {
            Accent::Orange => return None,
            Accent::Custom => {
                let custom = Color32::from_rgb(custom[0], custom[1], custom[2]);
                let target = oklch(custom);
                if target[1] < MIN_CHROMA {
                    return Some(Err(Refusal::Grey));
                }
                if let Some(state) = clash(colors, custom) {
                    return Some(Err(Refusal::Clash(state)));
                }
                (target, 0.12)
            }
            preset => {
                let [chroma, hue] = preset.chroma_and_hue()?;
                ([oklch(theme.accent)[0], chroma, hue], 0.40)
            }
        };
        let steps = (reach / STEP).round() as i32;
        let worn = (0..=steps)
            .flat_map(|step| {
                [step, -step]
                    .into_iter()
                    .take(if step == 0 { 1 } else { 2 })
            })
            .map(|step| (step, target[0] + f64::from(step) * STEP))
            .filter(|(_, lightness)| *lightness > 0.2 && *lightness < 0.95)
            .map(|(step, lightness)| ([lightness, target[1], target[2]], step != 0))
            .find(|(target, _)| {
                theme
                    .tint(*target)
                    .readable(colors, choice != Accent::Custom)
            });
        Some(worn.ok_or(Refusal::Unreadable))
    }

    fn tint(&self, target: OkLch) -> Self {
        let shade = |color, solid| shade(color, oklch(self.accent), target, solid);
        let accent = shade(self.accent, true);
        Self {
            accent,
            bright: shade(self.bright, true),
            soft: shade(self.soft, false),
            ink: ink_on(accent),
        }
    }

    fn readable(&self, colors: &Value, over_tracks: bool) -> bool {
        let theme = |name: &str| opaque(colors, name);
        ["BgApp", "Panel", "BgSunken"]
            .into_iter()
            .filter_map(theme)
            .all(|ground| contrast(self.bright, ground) >= 2.3)
            && contrast(self.ink, self.accent) >= 4.5
            && clash(colors, self.accent).is_none()
            && (!over_tracks
                || (1..=9)
                    .filter_map(|track| theme(&format!("Track{track}")))
                    .all(|track| distance(lab(self.accent), lab(track)) >= 15.))
    }
}

/// The other tokens that a choice replaces, for a theme that wears it (Accent.cs:151-164).
pub(super) fn worn_tokens(
    colors: &Value,
    choice: Accent,
    custom: [u8; 3],
) -> impl Iterator<Item = (&'static str, Color32)> {
    let worn = AccentShades::target_step(colors, choice, custom)
        .and_then(Result::ok)
        .and_then(|(target, _)| Some((oklch(opaque(colors, "Accent")?), target)));
    worn.into_iter().flat_map(move |(accent, target)| {
        SOLID
            .map(|name| (name, true))
            .into_iter()
            .chain(BLEND.map(|name| (name, false)))
            .filter_map(move |(name, solid)| {
                Some((name, shade(opaque(colors, name)?, accent, target, solid)))
            })
    })
}

/// One of the theme's shades of its accent, moved as the accent moves.
fn shade(own: Color32, from: OkLch, to: OkLch, solid: bool) -> Color32 {
    let [l, c, h] = oklch(own);
    let lightness = if solid { l + to[0] - from[0] } else { l };
    let chroma = if from[1] > 1e-6 {
        c * (to[1] / from[1])
    } else {
        to[1]
    };
    in_gamut([lightness, chroma, h + (to[2] - from[2])])
}

/// Why a theme turns a custom accent down (Accent.cs:84-86).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Grey,
    /// It could be mistaken for this state color.
    Clash(&'static str),
    Unreadable,
}

/// How each built-in theme takes a custom accent: the accent it wears and whether its
/// lightness moved. Every one of them must be able to wear it.
pub(crate) type CustomAccent = [(Palette, Result<(Color32, bool), Refusal>); 4];

pub(crate) fn custom_accent(color: [u8; 3]) -> CustomAccent {
    BUILT_IN.map(|palette| {
        let colors = &palette.data(false)["colors"];
        let worn = AccentShades::wear(colors, Accent::Custom, color)
            .expect("a built-in theme has an accent")
            .map(|(shades, moved)| (shades.accent, moved));
        (palette, worn)
    })
}

/// A theme file may give a color some transparency, which its accent does not keep.
fn opaque(colors: &Value, name: &str) -> Option<Color32> {
    let [r, g, b, _] = file_color(colors, name)?.to_srgba_unmultiplied();
    Some(Color32::from_rgb(r, g, b))
}

/// The theme's state color that a color could be mistaken for, lighter or darker.
fn clash(colors: &Value, color: Color32) -> Option<&'static str> {
    let [l, a, b] = lab(color);
    STATES.into_iter().find(|state| {
        opaque(colors, state).map(lab).is_some_and(|state| {
            distance([l, a, b], state) < 15. || distance([0., a, b], [0., state[1], state[2]]) < 15.
        })
    })
}

fn distance(from: [f64; 3], to: [f64; 3]) -> f64 {
    (0..3)
        .map(|axis| (from[axis] - to[axis]).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Dark ink or white, whichever reads better on a fill (Accent.cs:204).
pub(crate) fn ink_on(fill: Color32) -> Color32 {
    if contrast(INK_DARK, fill) >= contrast(Color32::WHITE, fill) {
        INK_DARK
    } else {
        Color32::WHITE
    }
}

fn contrast(a: Color32, b: Color32) -> f64 {
    let luminance = |color: Color32| {
        let [r, g, b] = channels(color).map(|channel| linear(channel, 0.03928));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn channels(color: Color32) -> [f64; 3] {
    [color.r(), color.g(), color.b()].map(|channel| f64::from(channel) / 255.)
}

fn linear(channel: f64, knee: f64) -> f64 {
    if channel <= knee {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(channel: f64) -> f64 {
    if channel <= 0.003_130_8 {
        12.92 * channel
    } else {
        1.055 * channel.powf(1. / 2.4) - 0.055
    }
}

fn lab(color: Color32) -> [f64; 3] {
    let [r, g, b] = channels(color).map(|channel| linear(channel, 0.04045));
    let curve = |t: f64| {
        if t > 0.008_856 {
            t.cbrt()
        } else {
            7.787 * t + 16. / 116.
        }
    };
    let x = curve((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047);
    let y = curve(0.2126 * r + 0.7152 * g + 0.0722 * b);
    let z = curve((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883);
    [116. * y - 16., 500. * (x - y), 200. * (y - z)]
}

fn oklch(color: Color32) -> OkLch {
    let [r, g, b] = channels(color).map(|channel| linear(channel, 0.04045));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    let lightness = 0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s;
    let a = 1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s;
    let b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s;
    [
        lightness,
        a.hypot(b),
        b.atan2(a).to_degrees().rem_euclid(360.),
    ]
}

/// Linear sRGB, which may lie outside the gamut.
fn from_oklch([lightness, chroma, hue]: OkLch) -> [f64; 3] {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (chroma * cos, chroma * sin);
    let l = (lightness + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m = (lightness - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s = (lightness - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ]
}

/// The nearest sRGB color: the chroma falls until it fits.
fn in_gamut([lightness, chroma, hue]: OkLch) -> Color32 {
    let lightness = lightness.clamp(0., 1.);
    let fits = |rgb: &[f64; 3]| rgb.iter().all(|c| (-1e-4..=1. + 1e-4).contains(c));
    let rgb = std::iter::successors(Some(chroma), |chroma| Some(chroma * 0.95))
        .take(60)
        .map(|chroma| from_oklch([lightness, chroma, hue]))
        .find(fits)
        .unwrap_or_else(|| from_oklch([lightness, 0., hue]));
    let [r, g, b] = rgb.map(|channel| (gamma(channel.clamp(0., 1.)).clamp(0., 1.) * 255.).round());
    Color32::from_rgb(r as u8, g as u8, b as u8)
}

#[cfg(test)]
mod tests {
    use super::super::Palette;
    use super::*;

    fn rgb(hex: u32) -> Color32 {
        Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    /// Accent, AccentBright, AccentSoft and TextOnAccent, printed by the formulas of Accent.cs.
    #[test]
    fn every_theme_wears_a_chosen_accent_as_nota_does() {
        use Accent::*;
        const DARK: u32 = 0x17181A;
        let cases = [
            (Palette::StudioDark, Lime, [0xA2C854, 0xA5D87B, 0x384230]),
            (Palette::StudioDark, Aqua, [0x45D1C2, 0x66DBD7, 0x2E4341]),
            (Palette::StudioDark, Sky, [0x40C9F6, 0x7AD2FD, 0x2E414A]),
            (Palette::StudioDark, Violet, [0xBEA8FE, 0xD2B6FD, 0x413A4D]),
            (Palette::StudioDark, Magenta, [0xF190E9, 0xFDA3E5, 0x4A3745]),
            (Palette::StudioDark, Pink, [0xFE90BD, 0xFEA9C0, 0x4D373D]),
            (Palette::StudioLight, Lime, [0x8EB33D, 0x758D21, 0xD9EFD2]),
            (Palette::StudioLight, Aqua, [0x1DB8AA, 0x039383, 0xCDEFEF]),
            (Palette::StudioLight, Pink, [0xEE7BAB, 0xBF608D, 0xFFDDE2]),
            (Palette::EmberGraphite, Sky, [0x2BBCE8, 0x7CD5FD, 0x1C2B33]),
            (Palette::EmberPaper, Violet, [0x8C6FD4, 0x5C4890, 0xE2DAF2]),
            (Palette::EmberPaper, Magenta, [0xBB5FB5, 0x7E3D7B, 0xEFD6E8]),
        ];
        for (palette, choice, [accent, bright, soft]) in cases {
            let colors = &palette.data(false)["colors"];
            assert_eq!(
                AccentShades::worn(colors, choice, [0; 3]),
                Some(AccentShades {
                    accent: rgb(accent),
                    bright: rgb(bright),
                    soft: rgb(soft),
                    ink: rgb(DARK),
                }),
                "{palette:?} {choice:?}"
            );
        }
    }

    #[test]
    fn a_custom_accent_moves_only_as_far_as_a_theme_needs() {
        let worn = |palette: Palette, custom| {
            let colors = &palette.data(false)["colors"];
            AccentShades::worn(colors, Accent::Custom, custom)
                .map(|shades| [shades.accent, shades.bright, shades.soft, shades.ink])
        };
        let shades = |hexes: [u32; 4]| Some(hexes.map(rgb));
        let blue = [0x33, 0x55, 0xFF];
        assert_eq!(
            worn(Palette::StudioDark, blue),
            shades([0x3355FF, 0x5B64FC, 0x353C5B, 0xFFFFFF])
        );
        let mint = [0x52, 0xDD, 0xB2];
        assert_eq!(
            worn(Palette::StudioLight, mint),
            shades([0x1FBB91, 0x12956E, 0xCBF0E9, 0x17181A])
        );
        assert_eq!(
            worn(Palette::EmberPaper, mint),
            shades([0x46D3A9, 0x3B9B7B, 0xCAE6DD, 0x17181A])
        );
        let rust = [0x88, 0x33, 0x11];
        assert_eq!(
            worn(Palette::StudioDark, rust),
            shades([0x8D3716, 0x934B24, 0x4A3A32, 0xFFFFFF])
        );
        // Too close to this theme's record red, and a gray: the theme keeps its own accent.
        assert_eq!(worn(Palette::EmberPaper, rust), None);
        assert_eq!(worn(Palette::StudioDark, [0x80; 3]), None);

        // Studio Dark cannot lift the navy far enough, nor Studio Light darken the pink.
        let refusal = |color| custom_accent(color).into_iter().find_map(|(_, r)| r.err());
        for unreadable in [[0x00, 0x00, 0x44], [0xFF, 0xD0, 0xF0]] {
            assert_eq!(refusal(unreadable), Some(Refusal::Unreadable));
        }
        assert_eq!(refusal(rust), Some(Refusal::Clash("Record")));
        assert_eq!(refusal([0x80; 3]), Some(Refusal::Grey));
        for accepted in [blue, mint, [0xAA, 0x33, 0xFF]] {
            assert_eq!(refusal(accepted), None);
        }
    }
}
