// SPDX-License-Identifier: AGPL-3.0-only

use std::{borrow::Cow, ops::Range};

use eframe::egui::{self, Align, Align2, FontId, Galley, Pos2, Rect, TextEdit, Ui, pos2};
use ndms_scripts::javascript_line_breaks;

use crate::settings::Translation;
use crate::theme;

mod syntax;

pub(super) fn edit(
    ui: &mut Ui,
    source: &mut String,
    hint: &str,
    error_line: Option<usize>,
) -> egui::Response {
    let lines = javascript_line_breaks(source).count() + 1;
    let fonts = syntax::EditorFonts::resolve(ui);
    let gutter = gutter_width(ui, lines, &fonts.regular);
    let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, width: f32| {
        let text = buffer.as_str();
        let mut job = syntax::job(
            &fonts,
            ui.visuals().dark_mode,
            text,
            0..text.len(),
            display_editor_text,
        );
        job.wrap.max_width = width;
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let output = TextEdit::multiline(source)
        .code_editor()
        .font(fonts.regular.clone())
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
        &fonts.regular,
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

/// The size of the text and the place of the caret (Nota.App/Scripting/ScriptsPanel.cs 451-458).
pub(super) fn status(ctx: &egui::Context, editor: egui::Id, source: &str) -> String {
    let caret = egui::text_edit::TextEditState::load(ctx, editor)
        .and_then(|state| state.cursor.char_range())
        .map_or(0, |range| range.primary.index);
    let before = source
        .char_indices()
        .nth(caret)
        .map_or(source, |(offset, _)| &source[..offset]);
    let start = javascript_line_breaks(before).last().unwrap_or(0);
    let lines = javascript_line_breaks(source).count() + 1;
    let line = javascript_line_breaks(before).count() + 1;
    let column = before[start..].chars().count() + 1;
    let text = Translation::shared(ctx);
    let place = text.format("Ln {0}, Col {1}", &[&line.to_string(), &column.to_string()]);
    format!("{} · {place}", text.count("{0} lines", "{0} line", lines))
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
    range: Range<usize>,
    first_line: usize,
    error_line: Option<usize>,
    reveal: bool,
) -> egui::Id {
    let page = &source[range.clone()];
    let lines = javascript_line_breaks(page).count();
    let fonts = syntax::EditorFonts::resolve(ui);
    let mut job = syntax::job(&fonts, ui.visuals().dark_mode, source, range, |text| {
        display_review_text(text).into()
    });
    // Keep an empty final line in the galley even when the editor ends at a line break.
    if page.is_empty() || page.ends_with(['\n', '\r', '\u{2028}', '\u{2029}']) {
        job.append(
            " ",
            0.0,
            egui::TextFormat::simple(fonts.regular.clone(), egui::Color32::PLACEHOLDER),
        );
    }
    let gutter = gutter_width(ui, first_line + lines, &fonts.regular);
    let background = ui.painter().add(egui::Shape::Noop);
    let mut layout = |ui: &Ui, _: &dyn egui::TextBuffer, width: f32| {
        let mut job = job.clone();
        job.wrap.max_width = width;
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let mut display = job.text.as_str();
    let output = TextEdit::multiline(&mut display)
        .font(fonts.regular.clone())
        .desired_rows(1)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin {
            left: gutter as i8,
            right: 4,
            top: 2,
            bottom: 2,
        })
        .frame(false)
        .layouter(&mut layout)
        .show(ui);
    if let Some(marked) = paint_gutter(
        ui,
        &output.galley,
        output.galley_pos,
        output.response.rect,
        first_line,
        error_line,
        &fonts.regular,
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
    output.response.id
}

fn display_review_text(source: &str) -> String {
    let mut text = String::new();
    let mut start = 0;
    for end in javascript_line_breaks(source) {
        let line = &source[start..end];
        text.push_str(&super::display_source(line));
        if !line.ends_with('\n') {
            text.push('\n');
        }
        start = end;
    }
    text.push_str(&super::display_source(&source[start..]));
    text
}

fn gutter_width(ui: &Ui, last_line: usize, font: &FontId) -> f32 {
    let text = last_line.to_string();
    let width = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text, font.clone(), theme::MUTED)
            .size()
            .x
    });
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
    font: &FontId,
) -> Option<Rect> {
    let gutter = Rect::from_min_max(rect.min, pos2(origin.x, rect.bottom()));
    let painter = ui.painter().with_clip_rect(gutter);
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
        theme::install_offscreen(&ctx, false);
        let mut source = format!("{}\r\n\n最後\u{2028}4 source\n", "const ".repeat(20));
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

    #[test]
    fn f2310_editor_paints_tokens_without_changing_selection_or_source() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let original = "const 変数 = nota.describe(\"return\\\" //\");\r\n/* const\nconst comment\ncontinue */\nnota.list();\n\
                        const label = `日本\u{2028}false`; // \"if\"\u{2029}\
                        return [.5e-2, 0xFF, 42];\nconstellation + const\u{301}";
        let mut source = original.to_string();
        let mut draw = |events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let id = edit(ui, &mut source, "JavaScript source", None).id;
                        ui.memory_mut(|memory| memory.request_focus(id));
                    });
                },
            )
        };

        let output = draw(Vec::new());
        let expected = original.replace(['\u{2028}', '\u{2029}'], "\n");
        let painted = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(shape) if shape.galley.text() == expected => Some(shape),
                _ => None,
            })
            .expect("painted source");
        let galley = &painted.galley;
        let job = &galley.job;
        let color = |token: &str| {
            let start = job.text.find(token).expect(token);
            job.sections
                .iter()
                .find(|section| section.byte_range.contains(&start))
                .expect(token)
                .format
                .color
        };
        let keyword = color("const");
        let plain = color("変数");
        let api = color("nota.describe");
        let string = color("\"return");
        let comment = color("/* const");
        let number = color(".5e-2");
        let colors = [keyword, plain, api, string, comment, number];
        for (index, color) in colors.iter().enumerate() {
            assert!(!colors[..index].contains(color));
        }
        assert_eq!(color("continue"), comment);
        assert_eq!(color("//\""), string);
        assert_eq!(color("日本"), string);
        assert_eq!(color("false"), string);
        assert_eq!(color("// \"if\""), comment);
        assert_eq!(color("return ["), keyword);
        assert_eq!(color("0xFF"), number);
        assert_eq!(color("42"), number);
        assert_eq!(color("constellation"), plain);
        assert_eq!(color("const\u{301}"), plain);

        let glyph_o = |token: &str| {
            galley
                .rows
                .iter()
                .find_map(|row| {
                    let row_text = row.text();
                    let start = row_text.find(token)?;
                    let offset = start + token.find('o').unwrap();
                    Some(row.glyphs[row_text[..offset].chars().count()])
                })
                .expect(token)
        };
        let atlas = ctx.fonts(|fonts| fonts.image());
        let ink_coverage = |token| {
            let glyph = glyph_o(token);
            let [x0, y0] = glyph.uv_rect.min.map(usize::from);
            let [x1, y1] = glyph.uv_rect.max.map(usize::from);
            let mut coverage = 0_u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    coverage += u32::from(atlas[(x, y)].a());
                }
            }
            coverage
        };
        let regular = "constellation";
        let plain_ink = ink_coverage(regular);
        assert!(plain_ink > 0);
        assert_eq!(ink_coverage("const comment"), plain_ink);
        for token in ["const 変数", "nota.list"] {
            assert_eq!(glyph_o(token).advance_width, glyph_o(regular).advance_width);
            assert!(ink_coverage(token) > plain_ink);
        }

        let cursor_position = |token: &str| {
            let byte = galley.text().find(token).unwrap();
            let index = galley.text()[..byte].chars().count();
            painted.pos
                + galley
                    .pos_from_cursor(egui::text::CCursor::new(index))
                    .center()
                    .to_vec2()
        };
        let start = cursor_position("変数");
        let end = cursor_position("(\"return");
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(vec![Event::PointerMoved(start), button(start, true)]);
        draw(vec![Event::PointerMoved(end)]);
        draw(vec![button(end, false)]);
        let copied = draw(vec![Event::Copy]);
        assert!(copied.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(text) if text == "変数 = nota.describe")
        }));

        let select_all = Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        let copied = draw(vec![select_all, Event::Copy]);
        assert!(copied.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(text) if text == original)
        }));
        assert_eq!(source, original);
    }

    // Nota.App/Scripting/ScriptsPanel.cs 451-458.
    #[test]
    fn f2310_status_shows_the_size_and_the_caret() {
        let ctx = Context::default();
        let editor = egui::Id::new("editor");
        let source = "one\r\n変数 = 2\nend";
        assert_eq!(status(&ctx, editor, ""), "1 line · Ln 1, Col 1");
        for (caret, place) in [
            (0, "Ln 1, Col 1"),
            (3, "Ln 1, Col 4"),
            (5, "Ln 2, Col 1"),
            (7, "Ln 2, Col 3"),
            (15, "Ln 3, Col 4"),
        ] {
            let mut state = egui::text_edit::TextEditState::default();
            let caret = egui::text::CCursor::new(caret);
            let range = egui::text::CCursorRange::one(caret);
            state.cursor.set_char_range(Some(range));
            state.store(&ctx, editor);
            assert_eq!(status(&ctx, editor, source), format!("3 lines · {place}"));
        }
    }

    #[test]
    fn f2310_review_paints_escaped_page_inside_multiline_comment() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let source = "/* other page\r\nconst 日本\u{2028}*/\r\nnota.describe(\"\\\");\"";
        let start = source.find("const").unwrap();
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                review(ui, source, start..source.len(), 2, Some(3), true);
            });
        });
        let expected = "const \\u{65e5}\\u{672c}\\u{2028}\n*/\\r\\n\nnota.describe(\"\\\\\");\"";
        let galley = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(shape) if shape.galley.text() == expected => Some(&shape.galley),
                _ => None,
            })
            .expect("escaped review text");
        let sections = &galley.job.sections;
        assert_eq!(
            &galley.text()[sections[0].byte_range.clone()],
            "const \\u{65e5}\\u{672c}\\u{2028}\n*/"
        );
        assert_eq!(
            &galley.text()[sections[2].byte_range.clone()],
            "nota.describe"
        );
        assert_ne!(sections[0].format.color, sections[2].format.color);
    }
}
