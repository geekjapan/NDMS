// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontDefinitions, FontFamily, FontId, Frame, Margin,
    RichText, Stroke, TextStyle, Vec2, Visuals,
};

mod accent;
mod builtin;
pub(crate) mod glyph;
#[cfg(any(test, target_os = "windows", target_os = "linux"))]
mod japanese_fonts;
pub(crate) mod menu;
pub(crate) mod palette;
mod preview;
mod tokens;
pub(crate) mod track_palette;
mod typography;
#[cfg(test)]
pub(crate) use typography::mock_fonts;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use typography::use_installed_fonts;
pub(crate) use typography::{card_font, list_card_fonts};
pub(crate) mod user;
pub(crate) use accent::{Refusal, custom_accent, ink_on};
pub(crate) use builtin::{
    Accent, Appearance, ClipStyle, ColorMode, Palette, SCALES, TEXT_STEPS, WaveformStyle,
    contrast_ink, device_card_text, solid_clips, waveform_style,
};
pub(crate) use preview::{
    CardPreview, RadiusStep, SkinPreview, radius, role_color, templates, theme_colors,
};
pub(crate) use tokens::{ink, role};

pub const BASE: Color32 = Color32::from_rgb(20, 22, 25);
pub const CANVAS: Color32 = Color32::from_rgb(24, 26, 29);
pub const WELL: Color32 = Color32::from_rgb(17, 19, 22);
pub const PANEL: Color32 = Color32::from_rgb(31, 34, 38);
pub const CONTROL: Color32 = Color32::from_rgb(40, 44, 49);
pub const SELECTED: Color32 = Color32::from_rgb(44, 48, 53);
pub const LINE: Color32 = Color32::from_rgb(52, 56, 61);
pub const GRID: Color32 = Color32::from_rgb(44, 48, 52);
pub const INK: Color32 = Color32::from_rgb(237, 239, 241);
pub const MUTED: Color32 = Color32::from_rgb(167, 175, 184);
pub const SUBTLE: Color32 = Color32::from_rgb(127, 136, 146);
pub const AMBER: Color32 = Color32::from_rgb(255, 183, 117);
pub const AMBER_WELL: Color32 = Color32::from_rgb(71, 49, 34);
pub const WARNING: Color32 = Color32::from_rgb(253, 182, 108);
pub const DANGER: Color32 = Color32::from_rgb(252, 144, 135);
pub const GREEN: Color32 = Color32::from_rgb(135, 213, 166);
pub const SOLO: Color32 = Color32::from_rgb(153, 202, 243);

pub(crate) const TRACKS: [Color32; 9] = [
    Color32::from_rgb(123, 196, 186),
    Color32::from_rgb(136, 171, 225),
    Color32::from_rgb(190, 159, 223),
    Color32::from_rgb(202, 159, 182),
    Color32::from_rgb(220, 173, 136),
    Color32::from_rgb(181, 189, 128),
    Color32::from_rgb(128, 179, 216),
    Color32::from_rgb(163, 192, 155),
    Color32::from_rgb(212, 156, 146),
];

pub(crate) const SCRIPT_REGULAR: &str = "script-regular";
pub(crate) const SCRIPT_SEMIBOLD: &str = "script-semibold";

fn display_family() -> FontFamily {
    FontFamily::Name("display".into())
}

pub fn readable(size: f32) -> FontId {
    FontId::new(size + builtin::text_step(), FontFamily::Proportional)
}

pub fn display(size: f32) -> FontId {
    FontId::new(size + builtin::text_step(), display_family())
}

pub fn numeric(size: f32) -> FontId {
    FontId::monospace(size + builtin::text_step())
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(display(size)).color(color(INK))
}

pub fn secondary(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(readable(12.0))
        .color(role_color("TextSecondary", color(MUTED)))
}

pub fn digits(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(numeric(size)).color(color(INK))
}

pub fn track_color(index: usize) -> Color32 {
    track_palette::paint(index)
}

pub fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let interpolate = |x: u8, y: u8| (f32::from(x) * (1.0 - amount) + f32::from(y) * amount) as u8;
    Color32::from_rgb(
        interpolate(a.r(), b.r()),
        interpolate(a.g(), b.g()),
        interpolate(a.b(), b.b()),
    )
}

pub fn panel(fill: Color32, horizontal: i8, vertical: i8) -> Frame {
    Frame::new()
        .fill(color(fill))
        .inner_margin(Margin::symmetric(horizontal, vertical))
}

pub fn quiet_button(label: impl Into<String>) -> Button<'static> {
    Button::new(secondary(label)).min_size(Vec2::new(0.0, 28.0))
}

pub(crate) fn move_card_focus(cards: &[egui::Response], radio_group: bool) -> Option<usize> {
    use egui::Key::*;
    let index = cards.iter().position(egui::Response::has_focus)?;
    let ctx = &cards[index].ctx;
    let forward = ctx.input_mut(|input| {
        let mut pressed = |key| input.consume_key(egui::Modifiers::NONE, key);
        if pressed(ArrowRight) || radio_group && pressed(ArrowDown) {
            Some(true)
        } else if pressed(ArrowLeft) || radio_group && pressed(ArrowUp) {
            Some(false)
        } else {
            None
        }
    })?;
    ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    let next = if forward {
        (index + 1 < cards.len()).then_some(index + 1)
    } else {
        index.checked_sub(1)
    };
    let next = next.or_else(|| radio_group.then_some(if forward { 0 } else { cards.len() - 1 }))?;
    let card = &cards[next];
    card.request_focus();
    card.scroll_to_me(None);
    ctx.request_repaint();
    Some(next)
}

pub fn primary_button(label: impl Into<String>) -> Button<'static> {
    let fill = color(AMBER);
    let ink = role_color("TextOnAccent", contrast_ink(fill));
    Button::new(strong(label, 13.0).color(ink))
        .fill(fill)
        .stroke(Stroke::NONE)
        .min_size(Vec2::new(0.0, 30.0))
}

fn builtin_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let proportional = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(display_family(), proportional);
    fonts
}

#[cfg(test)]
pub(crate) fn install_offscreen(ctx: &egui::Context, classic: bool) {
    apply(ctx, classic);
}

pub fn install(ctx: &egui::Context) {
    apply(ctx, false);
}

fn platform_fonts() -> FontDefinitions {
    let mut fonts = builtin_fonts();

    #[cfg(all(not(test), target_os = "macos"))]
    {
        use egui::FontData;
        use std::sync::Arc;

        // Use the installed faces so Japanese editing needs no bundled system fonts.
        let add = |fonts: &mut FontDefinitions,
                   family: FontFamily,
                   name: &str,
                   data: FontData,
                   first: bool| {
            fonts.font_data.insert(name.into(), Arc::new(data));
            let list = fonts.families.entry(family).or_default();
            if first {
                list.insert(0, name.into());
            } else {
                list.push(name.into());
            }
        };
        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/HelveticaNeue.ttc") {
            let mut weight = FontData::from_owned(bytes.clone());
            weight.index = 10;
            add(
                &mut fonts,
                FontFamily::Proportional,
                "system-ui",
                FontData::from_owned(bytes),
                true,
            );
            add(&mut fonts, display_family(), "system-display", weight, true);
        }
        if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Menlo.ttc") {
            add(
                &mut fonts,
                FontFamily::Monospace,
                "system-numeric",
                FontData::from_owned(bytes),
                true,
            );
        }
        let japanese = [
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        if let Some(bytes) = japanese.iter().find_map(|path| std::fs::read(path).ok()) {
            fonts.font_data.insert(
                "system-japanese".into(),
                Arc::new(FontData::from_owned(bytes)),
            );
            for family in [
                FontFamily::Proportional,
                display_family(),
                FontFamily::Monospace,
            ] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("system-japanese".into());
            }
        }
    }

    #[cfg(all(not(test), any(target_os = "windows", target_os = "linux")))]
    japanese_fonts::add_installed(&mut fonts);

    for (name, bytes) in [
        (
            SCRIPT_REGULAR,
            include_bytes!("../fonts/GeistMono-Regular.ttf").as_slice(),
        ),
        (
            SCRIPT_SEMIBOLD,
            include_bytes!("../fonts/GeistMono-SemiBold.ttf").as_slice(),
        ),
    ] {
        let mut faces = fonts.families[&FontFamily::Monospace].clone();
        faces.insert(0, name.to_owned());
        fonts.families.insert(FontFamily::Name(name.into()), faces);
        fonts
            .font_data
            .insert(name.to_owned(), typography::geist(bytes));
    }

    fonts
}

// Classic Ember Graphite palette from Nota, © 2026 Nota DAW Team and contributors.
pub fn surface(fill: Color32, classic: bool) -> Color32 {
    if !classic {
        return fill;
    }
    match fill {
        BASE => Color32::from_rgb(11, 10, 9),
        PANEL => Color32::from_rgb(20, 19, 16),
        CANVAS => Color32::from_rgb(18, 17, 16),
        CONTROL => Color32::from_rgb(28, 26, 22),
        SELECTED => Color32::from_rgb(37, 34, 25),
        LINE => Color32::from_rgb(44, 41, 35),
        WELL => Color32::from_rgb(16, 15, 13),
        AMBER => Color32::from_rgb(216, 160, 61),
        AMBER_WELL => Color32::from_rgb(36, 31, 23),
        INK => Color32::from_rgb(233, 228, 216),
        _ => fill,
    }
}

pub(crate) fn color(stock: Color32) -> Color32 {
    preview::color_override(stock).unwrap_or_else(|| builtin::color(stock).unwrap_or(stock))
}

pub(crate) fn worn_surface(fill: Color32, classic: bool) -> Color32 {
    preview::color_override(fill)
        .or_else(|| builtin::color(fill))
        .unwrap_or_else(|| surface(fill, classic))
}

/// The accent and its quiet fill as a theme with these colors wears the choice. None when the theme
/// keeps its own.
pub(crate) fn worn_accent(
    colors: &serde_json::Value,
    (accent, custom): (Accent, [u8; 3]),
) -> Option<[Color32; 2]> {
    let worn = accent::AccentShades::worn(colors, accent, custom)?;
    Some([worn.accent, worn.soft])
}

pub(crate) fn corner_radii(classic: bool) -> (u8, u8) {
    if classic { (3, 3) } else { (8, 4) }
}

pub fn apply(ctx: &egui::Context, classic: bool) {
    apply_appearance(ctx, classic, Appearance::default());
}

pub(crate) fn apply_appearance(ctx: &egui::Context, classic: bool, appearance: Appearance) {
    let palette = appearance.active(ctx.system_theme());
    let light = palette.is_some_and(Palette::is_light);
    let worn = accent::AccentShades::worn(
        preview::theme_colors(palette, classic),
        appearance.accent,
        appearance.custom_accent,
    );
    builtin::wear(classic, appearance, palette, worn);
    preview::set_builtin_roles(palette, classic, worn);
    tokens::wear_palette(
        palette,
        classic,
        (appearance.accent, appearance.custom_accent),
    );
    typography::wear(ctx, typography::Typography::stock(classic));
    ctx.set_theme(if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.set_zoom_factor(f32::from(appearance.scale) / 100.0);
    let style = appearance_style(ctx, classic, light, |stock| worn_surface(stock, classic));
    ctx.set_style(style);
    ctx.request_repaint();
}

fn text_styles(style: &mut egui::Style) {
    style.text_styles.insert(TextStyle::Body, readable(13.0));
    style.text_styles.insert(TextStyle::Button, readable(13.0));
    style.text_styles.insert(TextStyle::Heading, display(20.0));
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0 + builtin::text_step(), typography::code_family()),
    );
    style.text_styles.insert(TextStyle::Small, readable(11.0));
    number_fields(style, 13.0);
}

/// A number that can be typed wears the values typeface, like every readout (NotaFonts.cs:58).
pub(crate) fn number_fields(style: &mut egui::Style, size: f32) {
    let values = TextStyle::Name("values".into());
    style.text_styles.insert(values.clone(), numeric(size));
    style.drag_value_text_style = values;
}

fn appearance_style(
    ctx: &egui::Context,
    classic: bool,
    light: bool,
    shade: impl Fn(Color32) -> Color32,
) -> egui::Style {
    let (card, field) = corner_radii(classic);
    let mut style = (*ctx.style()).clone();
    style.visuals = if light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    text_styles(&mut style);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(9.0, 4.0);
    style.spacing.interact_size = Vec2::new(36.0, 28.0);
    let visuals = &mut style.visuals;
    visuals.override_text_color = Some(shade(INK));
    visuals.panel_fill = shade(BASE);
    visuals.window_fill = shade(PANEL);
    visuals.window_stroke = Stroke::new(1.0, builtin::color(LINE).unwrap_or(LINE));
    visuals.window_corner_radius = CornerRadius::same(card);
    visuals.extreme_bg_color = shade(WELL);
    visuals.faint_bg_color = shade(CANVAS);
    visuals.selection.bg_fill = shade(AMBER_WELL);
    visuals.selection.stroke = Stroke::new(1.0, builtin::color(AMBER).unwrap_or(AMBER));
    visuals.text_cursor.stroke = visuals.selection.stroke;
    visuals.hyperlink_color = shade(AMBER); // MarkdownView.cs:345
    let widgets = &mut visuals.widgets;
    for (widget, fill, outline, ink) in [
        (&mut widgets.noninteractive, PANEL, LINE, MUTED),
        (&mut widgets.inactive, CONTROL, LINE, INK),
        (&mut widgets.hovered, SELECTED, SUBTLE, INK),
        (&mut widgets.active, AMBER_WELL, AMBER, INK),
        (&mut widgets.open, CONTROL, AMBER, INK),
    ] {
        widget.bg_fill = shade(fill);
        widget.weak_bg_fill = shade(fill);
        widget.bg_stroke = Stroke::new(1.0, shade(outline));
        widget.fg_stroke = Stroke::new(1.0, shade(ink));
        widget.corner_radius = CornerRadius::same(field);
        widget.expansion = 0.0;
    }
    style
}

// AccessKit presses can arrive without a pointer position. egui otherwise misses text focus.
pub(crate) fn text_edit(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let response = ui.add(edit);
    if response.enabled()
        && ui.input(|input| {
            input.has_accesskit_action_request(response.id, egui::accesskit::Action::Click)
        })
    {
        response.request_focus();
    }
    response
}

#[cfg(test)]
mod accessibility_tests {
    use super::*;
    use egui::{
        Event, RawInput,
        accesskit::{Action, ActionRequest},
    };

    #[test]
    fn accessible_press_focuses_only_enabled_editors_without_a_pointer() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let id = egui::Id::new("search");
        let press = || {
            Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: id.value().into(),
                data: None,
            })
        };
        let mut value = String::new();
        let mut frame = |events: Vec<Event>, enabled| {
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            text_edit(ui, egui::TextEdit::singleline(&mut value).id(id));
                        });
                    });
                },
            );
        };
        frame(vec![], false);
        frame(vec![press()], false);
        assert!(!ctx.memory(|m| m.has_focus(id)));
        frame(vec![], true);
        frame(vec![press()], true);
        assert!(ctx.memory(|m| m.has_focus(id)));
        frame(vec![Event::Text("検索".into())], true);
        assert_eq!(value, "検索");
    }

    #[test]
    fn f1898_a_theme_file_can_change_the_bright_accent_and_the_curve_ink() {
        let ctx = egui::Context::default();
        let look = ndms_mcp::AppearanceLook::New;
        let mut draft = templates().studio.data().clone();
        draft["colors"]["AccentBright"] = serde_json::json!("#52DDB2");
        draft["colors"]["VizInk"] = serde_json::json!("#112233");
        let file = ndms_mcp::ThemeDraft::parse(&draft.to_string()).unwrap();
        assert!(SkinPreview::applicable(&file));
        let roles = || ["AccentBright", "VizInk"].map(|role| role_color(role, AMBER));
        let shades = |hexes: [[u8; 3]; 2]| hexes.map(|[r, g, b]| Color32::from_rgb(r, g, b));

        install_offscreen(&ctx, false);
        let normal = roles();
        let preview = SkinPreview::apply(&ctx, look, &file, true).unwrap();
        assert_eq!(roles(), shades([[0x52, 0xDD, 0xB2], [0x11, 0x22, 0x33]]));
        drop(preview);
        assert_eq!(roles(), normal);

        // A chosen accent re-colors the file's own bright accent and leaves its other colors
        // (Accent.cs:150-166).
        let appearance = Appearance {
            accent: Accent::Sky,
            ..Default::default()
        };
        apply_appearance(&ctx, false, appearance);
        let colors = &file.data()["colors"];
        let sky = accent::AccentShades::worn(colors, Accent::Sky, [0; 3]).unwrap();
        assert_ne!(sky.bright, Color32::from_rgb(0x52, 0xDD, 0xB2));
        let preview = SkinPreview::apply(&ctx, look, &file, false).unwrap();
        assert_eq!(roles(), [sky.bright, Color32::from_rgb(0x11, 0x22, 0x33)]);
        assert_eq!(color(AMBER), sky.accent);
        assert_eq!(color(AMBER_WELL), sky.soft);
        drop(preview);
    }

    #[test]
    fn f1916_focused_combo_uses_the_live_skin_border_and_reverts() {
        let ctx = egui::Context::default();
        install_offscreen(&ctx, false);
        let normal = ctx.style().visuals.selection.stroke;
        let mut draft = templates().studio.data().clone();
        draft["colors"]["Accent"] = serde_json::json!("#52DDB2");
        let file = ndms_mcp::ThemeDraft::parse(&draft.to_string()).unwrap();
        let combo = |focus| {
            let mut rect = egui::Rect::NOTHING;
            let output = ctx.run(RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = egui::ComboBox::from_id_salt("input")
                        .selected_text("Track")
                        .show_ui(ui, |ui| ui.label("Track"))
                        .response;
                    if focus {
                        response.request_focus();
                    }
                    rect = response.rect;
                });
            });
            output
                .shapes
                .into_iter()
                .find_map(|shape| match shape.shape {
                    egui::Shape::Rect(button) if button.rect == rect => Some(button.stroke),
                    _ => None,
                })
        };
        let preview = SkinPreview::apply(&ctx, ndms_mcp::AppearanceLook::New, &file, true).unwrap();
        let accent = Stroke::new(1.0, Color32::from_rgb(0x52, 0xdd, 0xb2));
        assert_ne!(combo(true), Some(accent));
        assert_eq!(combo(false), Some(accent));
        drop(preview);
        assert_eq!(combo(false), Some(normal));
    }
}
