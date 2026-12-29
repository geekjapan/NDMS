// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::{collections::BTreeMap, sync::OnceLock};

use eframe::egui::{self, Color32};
use ndms_mcp::BuiltInTheme;
use serde::{Deserialize, Serialize};

use super::track_palette::{RETURN_A, RETURN_B, SHADE_DOWN, SHADE_UP};
use super::{
    AMBER, AMBER_WELL, BASE, CANVAS, CONTROL, DANGER, GREEN, GRID, INK, LINE, MUTED, PANEL,
    SELECTED, SOLO, SUBTLE, TRACKS, WARNING, WELL,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ColorMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Palette {
    StudioDark,
    EmberGraphite,
    StudioLight,
    EmberPaper,
}

impl Palette {
    pub(crate) const DARK: [Self; 2] = [Self::StudioDark, Self::EmberGraphite];
    pub(crate) const LIGHT: [Self; 2] = [Self::StudioLight, Self::EmberPaper];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::StudioDark => "Studio Dark",
            Self::EmberGraphite => "Ember Graphite",
            Self::StudioLight => "Studio Light",
            Self::EmberPaper => "Ember Paper",
        }
    }

    pub(crate) fn is_light(self) -> bool {
        matches!(self, Self::StudioLight | Self::EmberPaper)
    }

    /// The id that theme files, MCP and scripts use.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::StudioDark => BuiltInTheme::StudioDark,
            Self::EmberGraphite => BuiltInTheme::EmberGraphite,
            Self::StudioLight => BuiltInTheme::StudioLight,
            Self::EmberPaper => BuiltInTheme::EmberPaper,
        }
        .id()
    }

    pub(super) fn tokens(self, classic: bool) -> &'static [u32; 26] {
        match (self, classic) {
            (Self::StudioDark, false) => &STUDIO_DARK,
            (Self::StudioDark, true) => &STUDIO_DARK_CLASSIC,
            (Self::StudioLight, false) => &STUDIO_LIGHT,
            (Self::StudioLight, true) => &STUDIO_LIGHT_CLASSIC,
            (Self::EmberGraphite, false) => &EMBER_GRAPHITE,
            (Self::EmberGraphite, true) => &EMBER_GRAPHITE_CLASSIC,
            (Self::EmberPaper, false) => &EMBER_PAPER,
            (Self::EmberPaper, true) => &EMBER_PAPER_CLASSIC,
        }
    }

    pub(crate) fn data(self, classic: bool) -> &'static serde_json::Value {
        static PALETTES: OnceLock<[[serde_json::Value; 2]; 4]> = OnceLock::new();
        &PALETTES.get_or_init(|| {
            [
                Self::StudioDark,
                Self::EmberGraphite,
                Self::StudioLight,
                Self::EmberPaper,
            ]
            .map(|palette| {
                [false, true].map(|classic| {
                    serde_json::from_str(palette.document(classic)).expect("bundled Nota theme")
                })
            })
        })[self as usize][usize::from(classic)]
    }

    // Nota DAW theme files at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.
    fn document(self, classic: bool) -> &'static str {
        match (self, classic) {
            (Self::StudioDark, false) => include_str!("appearance-base.json"),
            (Self::StudioLight, false) => include_str!("palettes/studio-light.json"),
            (Self::EmberGraphite, false) => include_str!("palettes/ember-graphite.json"),
            (Self::EmberPaper, false) => include_str!("palettes/ember-paper.json"),
            (Self::StudioDark, true) => include_str!("palettes/classic/studio-dark.json"),
            (Self::StudioLight, true) => include_str!("palettes/classic/studio-light.json"),
            (Self::EmberGraphite, true) => include_str!("palettes/classic/ember-graphite.json"),
            (Self::EmberPaper, true) => include_str!("palettes/classic/ember-paper.json"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Accent {
    #[default]
    Orange,
    Lime,
    Aqua,
    Sky,
    Violet,
    Magenta,
    Pink,
    Custom,
}

impl Accent {
    pub(crate) const PRESETS: [(Self, &'static str); 7] = [
        (Self::Orange, "Orange"),
        (Self::Lime, "Lime"),
        (Self::Aqua, "Aqua"),
        (Self::Sky, "Sky"),
        (Self::Violet, "Violet"),
        (Self::Magenta, "Magenta"),
        (Self::Pink, "Pink"),
    ];

    pub(super) fn override_color(self, custom: [u8; 3]) -> Option<Color32> {
        Some(match self {
            Self::Orange => return None,
            Self::Lime => rgb(0x9EC052),
            Self::Aqua => rgb(0x39BBAA),
            Self::Sky => rgb(0x43A8DE),
            Self::Violet => rgb(0xA98DF5),
            Self::Magenta => rgb(0xD676CD),
            Self::Pink => rgb(0xE778A4),
            Self::Custom => Color32::from_rgb(custom[0], custom[1], custom[2]),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ClipStyle {
    #[default]
    FollowLook,
    Solid,
    Tinted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum WaveformStyle {
    #[default]
    Smooth,
    Solid,
    Bars,
}

pub(crate) const SCALES: [u16; 5] = [75, 100, 125, 150, 200];
pub(crate) const TEXT_STEPS: [(i8, &str); 4] = [
    (-1, "Smaller"),
    (0, "Default"),
    (1, "Larger"),
    (2, "Largest"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Appearance {
    pub(crate) color_mode: ColorMode,
    pub(crate) dark: Option<Palette>,
    pub(crate) light: Palette,
    pub(crate) accent: Accent,
    pub(crate) custom_accent: [u8; 3],
    pub(crate) has_custom_accent: bool,
    pub(crate) clip_style: ClipStyle,
    pub(crate) waveform_style: WaveformStyle,
    pub(crate) scale: u16,
    pub(crate) text_step: i8,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            color_mode: ColorMode::Dark,
            dark: Some(Palette::StudioDark),
            light: Palette::StudioLight,
            accent: Accent::Orange,
            custom_accent: [169, 141, 245],
            has_custom_accent: false,
            clip_style: ClipStyle::FollowLook,
            waveform_style: WaveformStyle::Smooth,
            scale: 100,
            text_step: 0,
        }
    }
}

impl Appearance {
    pub(crate) fn normalize(&mut self) {
        if self.dark.is_none_or(Palette::is_light) {
            self.dark = Some(Palette::StudioDark);
        }
        if !self.light.is_light() {
            self.light = Palette::StudioLight;
        }
        if self.accent == Accent::Custom || self.custom_accent != Self::default().custom_accent {
            self.has_custom_accent = true;
        }
        if !SCALES.contains(&self.scale) {
            self.scale = 100;
        }
        if !TEXT_STEPS.iter().any(|&(step, _)| step == self.text_step) {
            self.text_step = 0;
        }
    }

    pub(crate) fn active(self, os: Option<egui::Theme>) -> Option<Palette> {
        if self.color_mode == ColorMode::Light
            || (self.color_mode == ColorMode::System && os == Some(egui::Theme::Light))
        {
            Some(self.light)
        } else {
            self.dark
        }
    }

    pub(crate) fn solid_clips(self, classic: bool) -> bool {
        match self.clip_style {
            ClipStyle::FollowLook => classic,
            ClipStyle::Solid => true,
            ClipStyle::Tinted => false,
        }
    }
}

impl From<BuiltInTheme> for Palette {
    fn from(theme: BuiltInTheme) -> Self {
        match theme {
            BuiltInTheme::StudioDark => Self::StudioDark,
            BuiltInTheme::EmberGraphite => Self::EmberGraphite,
            BuiltInTheme::StudioLight => Self::StudioLight,
            BuiltInTheme::EmberPaper => Self::EmberPaper,
        }
    }
}

thread_local! {
    static COLORS: RefCell<BTreeMap<[u8; 4], Color32>> = const { RefCell::new(BTreeMap::new()) };
    static TEXT_STEP: Cell<i8> = const { Cell::new(0) };
    static WAVEFORM_STYLE: Cell<WaveformStyle> = const { Cell::new(WaveformStyle::Smooth) };
    static SOLID_CLIPS: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn color(stock: Color32) -> Option<Color32> {
    COLORS.with_borrow(|map| map.get(&stock.to_array()).copied())
}

pub(super) fn text_step() -> f32 {
    f32::from(TEXT_STEP.get())
}

/// Call on a card's child UI. Its style is local, but painter fonts also read TEXT_STEP.
#[must_use]
pub(crate) fn device_card_text(ui: &mut egui::Ui) -> impl Drop + use<> {
    struct Restore(i8);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEXT_STEP.set(self.0);
        }
    }
    let restore = Restore(TEXT_STEP.replace(0));
    if restore.0 != 0 {
        super::text_styles(ui.style_mut());
    }
    restore
}

pub(crate) fn solid_clips() -> bool {
    SOLID_CLIPS.get()
}

pub(crate) fn waveform_style() -> WaveformStyle {
    WAVEFORM_STYLE.get()
}

pub(super) fn wear(look: bool, appearance: Appearance, palette: Option<Palette>) {
    TEXT_STEP.set(appearance.text_step);
    SOLID_CLIPS.set(appearance.solid_clips(look));
    WAVEFORM_STYLE.set(appearance.waveform_style);
    COLORS.with_borrow_mut(|colors| {
        colors.clear();
        if let Some(palette) = palette {
            for (stock, shade) in STOCK.into_iter().chain(TRACKS).zip(palette.tokens(look)) {
                colors.insert(stock.to_array(), rgb(*shade));
            }
            let (lighter, darker, second_return) = match palette {
                Palette::StudioDark => (0xFFFFFF, 0x17181A, 0x7A889A),
                Palette::StudioLight => (0xFFFFFF, 0x16171A, 0x4E5B6D),
                Palette::EmberGraphite => (0xFFFFFF, 0x141210, 0x6B907B),
                Palette::EmberPaper => (0xFFFCF2, 0x3A3227, 0x3E6A4D),
            };
            for (stock, shade) in [
                (SHADE_UP, lighter),
                (SHADE_DOWN, darker),
                (
                    RETURN_A,
                    palette.tokens(look)[STOCK.len() + TRACKS.len() - 1],
                ),
                (RETURN_B, second_return),
            ] {
                colors.insert(stock.to_array(), rgb(shade));
            }
        }
        if let Some(accent) = appearance.accent.override_color(appearance.custom_accent) {
            let panel = colors
                .get(&PANEL.to_array())
                .copied()
                .unwrap_or_else(|| super::surface(PANEL, look));
            let accent = readable_accent(accent, panel);
            let soft = super::mix(panel, accent, 0.20);
            colors.insert(AMBER.to_array(), accent);
            colors.insert(AMBER_WELL.to_array(), soft);
        }
    });
}

pub(crate) fn contrast_ink(background: Color32) -> Color32 {
    if luminance(background) > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

pub(super) fn readable_accent(accent: Color32, panel: Color32) -> Color32 {
    let panel = luminance(panel);
    let toward = if panel > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    for step in 0..20 {
        let candidate = super::mix(accent, toward, step as f32 / 20.0);
        let candidate_luminance = luminance(candidate);
        if (panel.max(candidate_luminance) + 0.05) / (panel.min(candidate_luminance) + 0.05) >= 3.0
        {
            return candidate;
        }
    }
    toward
}

fn luminance(color: Color32) -> f32 {
    let [r, g, b] = linear([color.r(), color.g(), color.b()]);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn linear(color: [u8; 3]) -> [f32; 3] {
    color.map(|byte| {
        let channel = f32::from(byte) / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn lab_ab([r, g, b]: [f32; 3]) -> [f32; 2] {
    let convert = |t: f32| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let x = convert((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047);
    let y = convert(0.2126 * r + 0.7152 * g + 0.0722 * b);
    let z = convert((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883);
    [500.0 * (x - y), 200.0 * (y - z)]
}

// Nota checks against the state colors even when shifting accent lightness.
pub(crate) fn invalid_custom_accent(color: [u8; 3]) -> Option<&'static str> {
    let rgb = linear(color);
    let [r, g, b] = rgb;
    let l = (0.41222147 * r + 0.53633255 * g + 0.05144599 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    let a = 1.9779985 * l - 2.4285922 * m + 0.4505937 * s;
    let b = 0.025904037 * l + 0.78277177 * m - 0.80867577 * s;
    if a.hypot(b) < 0.05 {
        return Some("Choose a colour with more saturation.");
    }
    let [a, b] = lab_ab(rgb);
    for state in STATES {
        let [sa, sb] = lab_ab(linear([
            (state >> 16) as u8,
            (state >> 8) as u8,
            state as u8,
        ]));
        if (a - sa).hypot(b - sb) < 15.0 {
            return Some("This colour is too close to a record, mute, solo or meter colour.");
        }
    }
    None
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const STOCK: [Color32; 17] = [
    BASE, CANVAS, WELL, PANEL, CONTROL, SELECTED, LINE, GRID, INK, MUTED, SUBTLE, AMBER_WELL,
    AMBER, WARNING, DANGER, GREEN, SOLO,
];

// Colors from the Nota built-in themes, © 2026 Nota DAW Team and contributors.
const STUDIO_DARK: [u32; 26] = [
    0x1E1F22, 0x1E1F22, 0x17181A, 0x26282C, 0x303237, 0x393C41, 0x45484E, 0x2A2C30, 0xE8E9EB,
    0xA4A9B0, 0x92969D, 0x4A3B28, 0xFF9F1C, 0xF2B53C, 0xF06A6E, 0x6CC673, 0x6A9FD8, 0x7FB87A,
    0x5FB3A8, 0x5AA6C4, 0x6A9FD8, 0xE0A84A, 0x9D90C9, 0xD77A8F, 0xB3B45E, 0x8E9DB0,
];
const STUDIO_LIGHT: [u32; 26] = [
    0xC9CBCF, 0xC9CBCF, 0xD6D8DB, 0xE4E5E7, 0xEEEFF1, 0xF7F8F9, 0xB3B6BB, 0xBDC0C4, 0x16171A,
    0x4F535A, 0x65696F, 0xFBE3C4, 0xEF8A0C, 0x7A4F00, 0xB3262C, 0x22692B, 0x3F78B8, 0x4A7F46,
    0x3A8A7F, 0x357C99, 0x3F78B8, 0xB8862F, 0x7363A8, 0xB4566B, 0x7E7F2F, 0x5D6C80,
];
const EMBER_GRAPHITE: [u32; 26] = [
    0x0B0A09, 0x121110, 0x100F0D, 0x141310, 0x1C1A16, 0x252219, 0x3A362D, 0x1E1C18, 0xE9E4D8,
    0x8F897C, 0x716D60, 0x2F281B, 0xD8A03D, 0xD9C34C, 0xC2554A, 0x58B368, 0x6D8FB5, 0x58B368,
    0x4E9E7A, 0x3E8E8E, 0x5AA0B8, 0xC77F55, 0x7A6FB0, 0xB05A7A, 0x9AA64A, 0x7FA88E,
];
const EMBER_PAPER: [u32; 26] = [
    0xDCD6C5, 0xE6E1D3, 0xE4DFD1, 0xEAE5D7, 0xF8F5EC, 0xE7E1D0, 0xBDB5A0, 0xDED8C8, 0x241F17,
    0x625B50, 0x7E786C, 0xE8DDCA, 0xAD7716, 0x837010, 0xB13E33, 0x2C7A3E, 0x3E6288, 0x328140,
    0x306F53, 0x256464, 0x317187, 0x985127, 0x4B4082, 0x7F3450, 0x6C752C, 0x598C69,
];
const STUDIO_DARK_CLASSIC: [u32; 26] = [
    0x1E1F22, 0x1E1F22, 0x17181A, 0x2B2D31, 0x34363B, 0x393C41, 0x45484E, 0x2A2C30, 0xE8E9EB,
    0xA4A9B0, 0x92969D, 0x4D3F2E, 0xFF9F1C, 0xF2B53C, 0xF06A6E, 0x6CC673, 0x6A9FD8, 0x7FB87A,
    0x5FB3A8, 0x5AA6C4, 0x6A9FD8, 0xE0A84A, 0x9D90C9, 0xD77A8F, 0xB3B45E, 0x8E9DB0,
];
const STUDIO_LIGHT_CLASSIC: [u32; 26] = [
    0xC9CBCF, 0xC9CBCF, 0xD6D8DB, 0xE4E5E7, 0xEEEFF1, 0xF7F8F9, 0xB3B6BB, 0xBDC0C4, 0x16171A,
    0x4F535A, 0x65696F, 0xE6D6C4, 0xEF8A0C, 0x7A4F00, 0xB3262C, 0x22692B, 0x3F78B8, 0x4A7F46,
    0x3A8A7F, 0x357C99, 0x3F78B8, 0xB8862F, 0x7363A8, 0xB4566B, 0x7E7F2F, 0x5D6C80,
];
const EMBER_GRAPHITE_CLASSIC: [u32; 26] = [
    0x0B0A09, 0x121110, 0x100F0D, 0x141310, 0x1C1A16, 0x252219, 0x3A362D, 0x1E1C18, 0xE9E4D8,
    0x8F897C, 0x716D60, 0x241F17, 0xD8A03D, 0xD9C34C, 0xC2554A, 0x58B368, 0x6D8FB5, 0x58B368,
    0x4E9E7A, 0x3E8E8E, 0x5AA0B8, 0xC77F55, 0x7A6FB0, 0xB05A7A, 0x9AA64A, 0x7FA88E,
];
const EMBER_PAPER_CLASSIC: [u32; 26] = [
    0xDCD6C5, 0xE6E1D3, 0xE4DFD1, 0xEAE5D7, 0xF8F5EC, 0xE7E1D0, 0xBDB5A0, 0xDED8C8, 0x241F17,
    0x625B50, 0x7E786C, 0xF2E4C4, 0xAD7716, 0x837010, 0xB13E33, 0x2C7A3E, 0x3E6288, 0x328140,
    0x306F53, 0x256464, 0x317187, 0x985127, 0x4B4082, 0x7F3450, 0x6C752C, 0x598C69,
];

const STATES: [u32; 17] = [
    0x22692B, 0x2C7A3E, 0x3E6288, 0x3F78B8, 0x58B368, 0x6A9FD8, 0x6CC673, 0x6D8FB5, 0x7A4F00,
    0x837010, 0xB3262C, 0xB54A32, 0xBE563E, 0xD9C34C, 0xE0A030, 0xF06A6E, 0xF2B53C,
];
