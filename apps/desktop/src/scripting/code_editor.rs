// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;

use eframe::egui::{self, Align, Align2, Galley, Pos2, Rect, TextEdit, TextStyle, Ui, pos2};
use ndms_scripts::javascript_line_breaks;

use crate::theme;

pub(super) fn edit(
    ui: &mut Ui,
    source: &mut String,
    hint: &str,
    error_line: Option<usize>,
) -> egui::Response {
    let lines = javascript_line_breaks(source).count() + 1;
    let gutter = gutter_width(ui, lines);
    let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, width: f32| {
        let format = TextStyle::Monospace.resolve(ui.style());
        ui.fonts_mut(|fonts| {
            fonts.layout(
                display_editor_text(buffer.as_str()).into_owned(),
                format,
                egui::Color32::PLACEHOLDER,
                width,
            )
        })
    };
    let output = TextEdit::multiline(source)
        .code_editor()
        .hint_text(hint)
        .desired_rows(9)
        .desired_width(f32::INFINITY)
        .char_limit(256 * 1024)
        .margin(egui::Margin {
            left: gutter as i8,
            right: 4,
            top: 2,
            bottom: 2,
        })
        .layouter(&mut layout)
        .show(ui);
    let response = &output.response;
    if response.enabled()
        && ui.input(|input| {
            input.has_accesskit_action_request(response.id, egui::accesskit::Action::Click)
        })
    {
        response.request_focus();
    }
    if let Some(marked) = paint_gutter(
        ui,
        &output.galley,
        output.galley_pos,
        response.rect,
        1,
        if response.changed() { None } else { error_line },
    ) {
        let gutter = Rect::from_min_max(
            response.rect.min,
            pos2(output.galley_pos.x, response.rect.bottom()),
        );
        ui.painter().rect_stroke(
            marked.intersect(gutter),
            0.0,
            egui::Stroke::new(1.0, theme::DANGER),
            egui::StrokeKind::Inside,
        );
    }
    output.response.on_hover_text(hint)
}

fn display_editor_text(source: &str) -> Cow<'_, str> {
    if !source.contains(['\r', '\u{2028}', '\u{2029}']) {
        return source.into();
    }
    // Keep one character per source character for egui's cursor, selection and IME.
    let mut chars = source.chars().peekable();
    let mut text = String::with_capacity(source.len());
    while let Some(character) = chars.next() {
        text.push(match character {
            '\r' if chars.peek() == Some(&'\n') => '\r',
            '\r' | '\u{2028}' | '\u{2029}' => '\n',
            other => other,
        });
    }
    text.into()
}

pub(super) fn review(
    ui: &mut Ui,
    source: &str,
    first_line: usize,
    error_line: Option<usize>,
    reveal: bool,
) {
    let mut text = String::new();
    let mut start = 0;
    let mut lines = first_line;
    for end in javascript_line_breaks(source) {
        let line = &source[start..end];
        text.push_str(&super::display_source(line));
        if !line.ends_with('\n') {
            text.push('\n');
        }
        start = end;
        lines += 1;
    }
    text.push_str(&super::display_source(&source[start..]));
    // Keep an empty final line in the galley even when the editor ends at a line break.
    if source.is_empty() || start == source.len() {
        text.push(' ');
    }
    let gutter = gutter_width(ui, lines);
    let background = ui.painter().add(egui::Shape::Noop);
    let mut display = text.as_str();
    let output = TextEdit::multiline(&mut display)
        .font(TextStyle::Monospace)
        .desired_rows(1)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin {
            left: gutter as i8,
            right: 4,
            top: 2,
            bottom: 2,
        })
        .frame(false)
        .show(ui);
    if let Some(marked) = paint_gutter(
        ui,
        &output.galley,
        output.galley_pos,
        output.response.rect,
        first_line,
        error_line,
    ) {
        let wash = theme::DANGER.gamma_multiply(0.20);
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(marked, 0.0, wash),
        );
        if reveal {
            ui.scroll_to_rect(marked, Some(Align::Center));
        }
    }
}

fn gutter_width(ui: &Ui, last_line: usize) -> f32 {
    let font = TextStyle::Monospace.resolve(ui.style());
    let text = last_line.to_string();
    let width = ui.fonts_mut(|fonts| fonts.layout_no_wrap(text, font, theme::MUTED).size().x);
    (width + 12.0)
        .ceil()
        .min((ui.available_width() * 0.45).max(0.0))
}

fn paint_gutter(
    ui: &Ui,
    galley: &Galley,
    origin: Pos2,
    rect: Rect,
    first_line: usize,
    error_line: Option<usize>,
) -> Option<Rect> {
    let gutter = Rect::from_min_max(rect.min, pos2(origin.x, rect.bottom()));
    let painter = ui.painter().with_clip_rect(gutter);
    let font = TextStyle::Monospace.resolve(ui.style());
    let mut line = first_line;
    let mut starts_line = true;
    let mut marked: Option<Rect> = None;
    for visual in &galley.rows {
        let row = {
            let bounds = visual.rect().translate(origin.to_vec2());
            Rect::from_x_y_ranges(rect.x_range(), bounds.y_range())
        };
        if error_line == Some(line) {
            marked = Some(marked.map_or(row, |previous| previous.union(row)));
        }
        if starts_line && row.intersects(painter.clip_rect()) {
            painter.text(
                pos2(gutter.right() - 5.0, row.center().y),
                Align2::RIGHT_CENTER,
                line.to_string(),
                font.clone(),
                if error_line == Some(line) {
                    theme::DANGER
                } else {
                    theme::MUTED
                },
            );
        }
        starts_line = visual.ends_with_newline;
        line += usize::from(starts_line);
    }
    marked
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{
        CentralPanel, Context, Event, Key, Modifiers, PointerButton, RawInput, ScrollArea, Shape,
    };

    #[test]
    fn f2310_editor_gutter_tracks_logical_lines_through_wrap_scroll_and_ime() {
        let ctx = Context::default();
        let mut source = format!("{}\r\n\n最後\u{2028}4 source\n", "wrap ".repeat(20));
        let mut editor = Rect::NOTHING;
        let mut time = 0.;
        let mut draw = |events, source: &mut String| {
            time += 0.1;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(150.0, 220.0))),
                    time: Some(time),
                    events,
                    ..RawInput::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        ScrollArea::vertical().max_height(100.0).show(ui, |ui| {
                            editor = edit(ui, source, "JavaScript source", None).rect;
                        });
                    });
                },
            );
            (output, editor)
        };
        let numbers = |output: egui::FullOutput| {
            output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    let Shape::Text(text) = shape.shape else {
                        return None;
                    };
                    let bounds = text.galley.rect.translate(text.pos.to_vec2());
                    (bounds.intersects(shape.clip_rect) && text.galley.text().len() == 1)
                        .then(|| (text.galley.text().to_owned(), text.pos))
                })
                .collect::<Vec<_>>()
        };
        let (first, rect) = draw(Vec::new(), &mut source);
        let first = numbers(first);
        assert_eq!(first.iter().filter(|(number, _)| number == "1").count(), 1);
        assert!(rect.right() <= 150.0);
        let point = rect.left_top() + egui::vec2(60.0, 30.0);
        let scroll = vec![
            Event::PointerMoved(point),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -500.0),
                modifiers: Modifiers::NONE,
            },
        ];
        draw(scroll, &mut source);
        let (scrolled, _) = draw(Vec::new(), &mut source);
        let scrolled = numbers(scrolled);
        assert!(!scrolled.iter().any(|(number, _)| number == "1"));
        assert!(scrolled.iter().any(|(number, _)| number == "5"));

        let pointer = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(vec![pointer(true)], &mut source);
        draw(vec![pointer(false)], &mut source);
        let previous = source.clone();
        let original = source.clone();
        draw(
            vec![
                Event::Ime(egui::ImeEvent::Enabled),
                Event::Ime(egui::ImeEvent::Preedit("こ".into())),
            ],
            &mut source,
        );
        draw(
            vec![Event::Ime(egui::ImeEvent::Commit("日本".into()))],
            &mut source,
        );
        assert_eq!(source.matches("日本").count(), 1);
        assert_eq!(source.replace("日本", ""), previous);
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        draw(vec![key(Key::Z, Modifiers::COMMAND)], &mut source);
        assert_eq!(source, original);
    }
}
