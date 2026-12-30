// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action, ActionRequest, Role};

#[test]
fn reply_formats_prose_and_tables_but_leaves_code_and_escapes_literal() {
    let markdown = r#"~~removed~~ next (https://example.org/a_(b)). <https://example.org/end>

| ~~old~~ | Reference |
| --- | --- |
| `~~keep~~|https://code.test` | https://example.org/table?x=2&y=3, |
| \~\~literal\~\~ | `[code](https://code.test)` |

``~~a~~ `b` <kbd>C</kbd> https://code.test``

````text
```
~~block~~ [link](https://code.test)
````

~~~md
~~fenced~~ https://code.test
~~~

    ~~indented~~ https://code.test

~~unfinished `~~code~~` and \~\~.

[Manual](nota-manual:en/basics/projects) [unsafe](file:///tmp/a) http://x.test javascript:foo"#;
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(950.0, 900.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| reply(ui, markdown));
            },
        )
    };
    frame(vec![]);
    let output = frame(vec![]);
    assert!(output.platform_output.commands.is_empty());
    let mut struck = Vec::new();
    let mut visible = String::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            let job = &text.galley.job;
            visible.push_str(&job.text);
            for span in &job.sections {
                if span.format.strikethrough.width > 0.0 {
                    struck.push(&job.text[span.byte_range.clone()]);
                }
            }
        }
    }
    assert_eq!(struck, ["removed", "old"]);
    for literal in [
        "~~keep~~|https://code.test",
        "~~literal~~",
        "[code](https://code.test)",
        "~~a~~ `b` <kbd>C</kbd> https://code.test",
        "```\n~~block~~ [link](https://code.test)",
        "~~fenced~~ https://code.test",
        "~~indented~~ https://code.test",
        "~~unfinished ~~code~~ and ~~.",
    ] {
        assert!(visible.contains(literal), "{visible:?} lacks {literal:?}");
    }
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let mut links: Vec<_> = nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::Link)
        .map(|(id, n)| (*id, n.label().unwrap()))
        .collect();
    links.sort_unstable_by_key(|(_, label)| *label);
    assert_eq!(
        links.iter().map(|(_, label)| *label).collect::<Vec<_>>(),
        [
            "Manual",
            "https://example.org/a_(b)",
            "https://example.org/end",
            "https://example.org/table?x=2&y=3",
        ]
    );
    let click = |target| {
        frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })])
        .platform_output
        .commands
    };
    for (target, label) in links {
        let expected = if label == "Manual" {
            "https://nota-daw.github.io/nota-docs/basics/projects/"
        } else {
            label
        };
        assert_eq!(
            click(target),
            vec![egui::OutputCommand::OpenUrl(OpenUrl::same_tab(expected))]
        );
    }
    let copy = nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Copy reply"))
        .unwrap()
        .0;
    assert_eq!(
        click(copy),
        vec![egui::OutputCommand::CopyText(markdown.into())]
    );
}

struct Page {
    /// Each drawn text with its place.
    texts: Vec<(String, egui::Rect)>,
    /// The tinted rows of the tables.
    stripes: Vec<egui::Rect>,
    italic: Vec<String>,
    strong: Vec<String>,
    struck: Vec<String>,
    links: Vec<String>,
}

impl Page {
    fn new(markdown: &str) -> Self {
        let ctx = egui::Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let frame = || {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show(ui, markdown);
                    });
                },
            )
        };
        frame();
        let output = frame();
        let mut page = Self {
            texts: vec![],
            stripes: vec![],
            italic: vec![],
            strong: vec![],
            struck: vec![],
            links: output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .filter(|(_, node)| node.role() == Role::Link)
                .map(|(_, node)| node.label().unwrap().to_owned())
                .collect(),
        };
        let tint = ctx.style().visuals.faint_bg_color;
        for shape in &output.shapes {
            let text = match &shape.shape {
                egui::Shape::Text(text) => text,
                // The page itself has the same tint.
                egui::Shape::Rect(stripe) if stripe.fill == tint && stripe.rect.min.x > 0.0 => {
                    page.stripes.push(stripe.rect);
                    continue;
                }
                _ => continue,
            };
            let job = &text.galley.job;
            let place = egui::Rect::from_min_size(text.pos, text.galley.size());
            page.texts.push((job.text.clone(), place));
            for span in &job.sections {
                let words = job.text[span.byte_range.clone()].to_owned();
                if span.format.strikethrough.width > 0.0 {
                    page.struck.push(words.clone());
                }
                if span.format.italics {
                    page.italic.push(words);
                } else if span.format.font_id.size == 14.0 {
                    page.strong.push(words);
                }
            }
        }
        page
    }

    fn at(&self, text: &str) -> egui::Pos2 {
        self.texts
            .iter()
            .find(|(drawn, _)| drawn == text)
            .unwrap_or_else(|| panic!("{:?} lacks {text:?}", self.texts))
            .1
            .min
    }

    fn words(&self) -> Vec<&str> {
        self.texts.iter().map(|(text, _)| text.as_str()).collect()
    }
}

#[test]
fn lists_keep_their_markers_order_and_nesting() {
    let page = Page::new(
        "* Drums\n  * Kick\n    goes on\n    * Deep\n  * Snare\n* Bass\n\n\
         3. Third\n   - Under third\n4. Fourth\n\n+ Plus\n\t- Tab",
    );
    assert_eq!(
        page.words(),
        [
            "•",
            "Drums",
            "•",
            "Kick goes on",
            "•",
            "Deep",
            "•",
            "Snare",
            "•",
            "Bass",
            "3.",
            "Third",
            "•",
            "Under third",
            "4.",
            "Fourth",
            "•",
            "Plus",
            "•",
            "Tab",
        ]
    );
    assert!(page.italic.is_empty());
    let left = |text| page.at(text).x;
    assert_eq!(left("Drums"), left("Bass"));
    assert_eq!(left("Kick goes on"), left("Snare"));
    assert!(left("Drums") < left("Kick goes on") && left("Kick goes on") < left("Deep"));
    assert!(left("Third") < left("Under third") && left("Plus") < left("Tab"));
}

#[test]
fn a_list_item_holds_code_and_later_paragraphs() {
    let page = Page::new(
        "1. Run\n\n   ```\n   a\n     b\n   ```\n\n   Then stop.\n2. Next\nlazy end\n\nOutside",
    );
    assert_eq!(
        page.words(),
        [
            "1.",
            "Run",
            "a\n  b",
            "Then stop.",
            "2.",
            "Next lazy end",
            "Outside"
        ]
    );
    assert_eq!(page.at("Run").x, page.at("Then stop.").x);
    assert!(page.at("Outside").x < page.at("Run").x);
}

#[test]
fn prose_that_only_looks_like_a_list_stays_prose() {
    let page = Page::new("Made in\n1986. A -6 dB pad\n\n***\n\n*Soft* start\n\n-6 dB");
    assert_eq!(
        page.words(),
        ["Made in 1986. A -6 dB pad", "Soft start", "-6 dB"]
    );
    assert_eq!(page.italic, ["Soft"]);
}

#[test]
fn emphasis_follows_word_edges() {
    let page = Page::new(
        "_soft_ __loud__ ***both*** **a *b* c** file_name_here 2 * 3 * 4 _open and snake_case_",
    );
    assert_eq!(
        page.italic,
        ["soft", "both", "b", "open and snake", "_", "case"]
    );
    assert_eq!(page.strong, ["loud", "a ", " c"]);
    let text = page.words().concat();
    assert_eq!(
        text,
        "soft loud both a b c file_name_here 2 * 3 * 4 open and snake_case"
    );
}

// MarkdownPipeline.cs 14-18 turns these marks on, and MarkdownView.cs 266-274 styles them.
#[test]
fn f2024_replies_style_the_extra_marks_of_nota_markdown() {
    let page = Page::new(
        "a^up^ H~2~O ~~gone~~ ++new++ ==key== C++ and C++, 1 + 2 == 3, ~5 dB, x+=1, +one+ =two= \\^3\\^",
    );
    assert_eq!(page.italic, ["up"]);
    assert_eq!(page.struck, ["2", "gone"]);
    assert_eq!(page.strong, ["new", "key"]);
    assert_eq!(
        page.words().concat(),
        "aup H2O gone new key C++ and C++, 1 + 2 == 3, ~5 dB, x+=1, +one+ =two= ^3^"
    );
}

#[test]
fn f2024_replies_show_the_characters_that_html_entities_stand_for() {
    let page = Page::new(
        "Q&amp;A &lt;b&gt; &#39;x&#x27; 5&nbsp;dB &rarr; &#0; &unknown; AT&T & Co; `&amp;` \\&amp; \
         [A&amp;B](https://example.org/?a=1&amp;b=2)",
    );
    assert_eq!(
        page.words().concat().trim_end(),
        "Q&A <b> 'x' 5\u{a0}dB → \u{fffd} &unknown; AT&T & Co; &amp; &amp; A&B"
    );
    assert_eq!(
        inline::targets("[A](https://example.org/?a=1&amp;b=2) [B](java&#115;cript:x)"),
        ["https://example.org/?a=1&b=2"]
    );
}

#[test]
fn f2024_an_underlined_line_is_a_heading_and_a_hard_break_starts_a_line() {
    let page = Page::new(
        "Mix\nbus\n===\nLevels\n---\ntext\n\n---\n\n- item\n===\n\none  \ntwo\\\nthree\nfour\\\\\nfive",
    );
    assert_eq!(page.strong, ["Mix bus", "Levels"]);
    assert_eq!(
        page.words(),
        [
            "Mix bus",
            "Levels",
            "text",
            "•",
            "item",
            "===",
            "one\ntwo\nthree four\\ five"
        ]
    );
}

#[test]
fn f2024_a_picture_in_a_reply_is_a_link_to_it() {
    let mut page = Page::new(
        "![Wave](https://example.org/w.png) ![](https://example.org/v.png) ![No](file:///tmp/a.png)",
    );
    page.links.sort_unstable();
    assert_eq!(page.links, ["Wave", "https://example.org/v.png"]);
    assert!(page.words().concat().ends_with("No"));
}

#[test]
fn tables_need_no_outer_pipes() {
    let page = Page::new(
        "Levels:\nName | Peak\n:--- | ---:\nKick | -3\n`a|b` | _-6_\n\nafter | all\n\n- a | b\n  --|--\n  c | d",
    );
    assert_eq!(
        page.words(),
        [
            "Levels:",
            "Name",
            "Peak",
            "Kick",
            "-3",
            "a|b",
            "-6",
            "after | all",
            "•",
            "a",
            "b",
            "c",
            "d"
        ]
    );
    assert_eq!(page.strong, ["Name", "Peak", "a", "b"]);
    assert_eq!(page.at("Name").x, page.at("Kick").x);
    assert_eq!(page.at("Kick").y, page.at("-3").y);
    assert!(page.at("Kick").x < page.at("-3").x);
}

/// egui centres a cell of no height on its row, which hid half of each text behind the next row.
#[test]
fn f2024_each_table_row_stands_on_its_own_stripe() {
    let page = Page::new(
        "Do this | To\n---|---\nDouble-click the lane | Add a point (also between two points)\nDrag a point | Move it\nDouble-click a point | Delete it",
    );
    for (row, texts) in [
        ["Do this", "To"],
        [
            "Double-click the lane",
            "Add a point (also between two points)",
        ],
        ["Drag a point", "Move it"],
        ["Double-click a point", "Delete it"],
    ]
    .into_iter()
    .enumerate()
    {
        for text in texts {
            let (_, place) = page.texts.iter().find(|(drawn, _)| drawn == text).unwrap();
            let stripes = &page.stripes;
            let (inside, touched) = stripes.iter().fold((0, 0), |(inside, touched), stripe| {
                (
                    inside + usize::from(stripe.contains_rect(*place)),
                    touched + usize::from(stripe.intersects(*place)),
                )
            });
            assert_eq!(
                (inside, touched),
                (row % 2, row % 2),
                "{text} {place:?} {stripes:?}"
            );
        }
    }
}

/// Nota gives the marker and its text one line height (MarkdownView.cs 117-122).
#[test]
fn f2024_a_list_marker_stands_beside_its_first_line() {
    let page = Page::new(
        "- the dot turns into a hollow grey ring\n- the lane turns grey\n\n1. Open the lane\n2. Draw a point",
    );
    let middle = |text: &str| {
        let (_, place) = page.texts.iter().find(|(drawn, _)| drawn == text).unwrap();
        place.center().y
    };
    for (marker, text) in [
        ("•", "the dot turns into a hollow grey ring"),
        ("1.", "Open the lane"),
        ("2.", "Draw a point"),
    ] {
        let apart = middle(text) - middle(marker);
        assert!(apart.abs() <= 1.0, "{marker} {text}: {apart}");
    }
}

#[test]
fn bare_addresses_link_only_where_the_reply_may_open_them() {
    let mut page = Page::new(
        "See www.example.org/a_b, _https://example.org/c_ and http://plain.test \
         www.nodot mailto:a@b.test ftp://f.test awww.example.org",
    );
    page.links.sort_unstable();
    assert_eq!(page.links, ["https://example.org/c", "www.example.org/a_b"]);
    assert_eq!(
        inline::targets("See www.example.org/a_b and [it](https://example.org)"),
        ["https://www.example.org/a_b", "https://example.org"]
    );
}

#[test]
fn quotes_hold_lists_and_deep_nesting_ends() {
    let page = Page::new("> [!TIP]\n> Try\n>\n> * one\n> * two");
    assert_eq!(page.words(), ["Tip", "Try", "•", "one", "•", "two"]);
    let deep = format!("{}end", "> ".repeat(5000));
    assert!(Page::new(&deep).words().concat().ends_with("end"));
    let deep = format!("{}end", "- ".repeat(5000));
    assert!(Page::new(&deep).words().concat().ends_with("end"));
    Page::new(&"*a **b _c ".repeat(5000));
}
