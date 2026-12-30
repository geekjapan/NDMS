// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::{Language, Preferences};
use egui::{FullOutput, RawInput, Rect, accesskit::Role};

fn bar(app: &mut Desktop, ctx: &Context, width: f32) -> FullOutput {
    let mut output = None;
    for _ in 0..3 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0))),
            ..Default::default()
        };
        output = Some(ctx.run(input, |ctx| app.draw(ctx, &mut Vec::new())));
    }
    output.unwrap()
}

/// The controls above the transport.
fn controls(output: &FullOutput, transport: &str) -> Vec<(String, Rect)> {
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    let all: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, node)| matches!(node.role(), Role::Button | Role::Label))
        .filter_map(|(_, node)| {
            let area = node.bounds()?;
            let rect = Rect::from_min_max(
                egui::pos2(area.x0 as f32, area.y0 as f32),
                egui::pos2(area.x1 as f32, area.y1 as f32),
            );
            let name = node.label().or(node.value()).unwrap_or_default();
            (rect.width() > 0.0).then(|| (name.to_owned(), rect))
        })
        .collect();
    let stop = all.iter().find(|(name, _)| name == transport);
    let bottom = stop.expect("the transport follows the bar").1.top();
    let above = all.into_iter();
    above.filter(|(_, rect)| rect.bottom() <= bottom).collect()
}

#[test]
fn the_top_bar_keeps_its_controls_apart_at_every_window_width() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current = Preferences::default();
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39, "tracks": [{"type": 1, "name": "Keys"}]
        }))
        .unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    let stamp = workspace.session.stamp();
    let command = ndms_session::Command::SetTempo { bpm: 97.0 };
    workspace.session.apply(stamp, &[command]).unwrap();
    app.workspace = Some(workspace);
    let mut failures = Vec::new();
    let cases = [Language::English, Language::Japanese].map(|text| [(text, false), (text, true)]);
    for (language, menus) in cases.into_iter().flatten() {
        app.settings.current.language = language;
        app.settings.current.show_menu_bar = menus;
        let save = language.text("Save as…");
        let record = "Recording…";
        // The smallest window (main.rs) up to one where everything fits.
        for width in (940..=1700).step_by(40).chain([1352]) {
            let output = bar(&mut app, &ctx, width as f32);
            let found = controls(&output, language.text("Return to start"));
            let mut names = vec![save, record, "Untitled"];
            names.extend(menus.then(|| language.text("File")));
            for name in names {
                if !found.iter().any(|(label, _)| label == name) {
                    failures.push(format!("{language:?} {menus} {width}: no {name}"));
                }
            }
            for (index, (name, rect)) in found.iter().enumerate() {
                let over = found[index + 1..]
                    .iter()
                    .find(|(_, other)| rect.intersect(*other).is_positive());
                if let Some((other, _)) = over {
                    failures.push(format!("{language:?} {menus} {width}: {name} | {other}"));
                }
                if rect.right() > width as f32 {
                    failures.push(format!("{language:?} {menus} {width}: {name} is cut"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
