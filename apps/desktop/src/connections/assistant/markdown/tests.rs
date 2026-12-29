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
