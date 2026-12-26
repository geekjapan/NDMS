// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use eframe::egui::{self, Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use ndms_session::device_patch::DevicePatch;
use serde_json::Value;

pub(super) fn edit(ui: &mut Ui, source: &mut String) -> bool {
    let Ok(patch) = DevicePatch::parse(source) else {
        return false;
    };
    ui.strong(patch.name());
    if !patch.blocks.is_empty() {
        board(ui, &patch);
    }
    let mut edits = Vec::new();
    egui::CollapsingHeader::new("Patch values").show(ui, |ui| {
        for (index, block) in patch.blocks.iter().enumerate() {
            for (name, value) in &block.params {
                if let Some(mut value) = value.as_f64() {
                    ui.horizontal(|ui| {
                        ui.label(format!("{}.{}", block.id, name));
                        if ui
                            .add(egui::DragValue::new(&mut value).speed(0.01))
                            .changed()
                            && value.is_finite()
                        {
                            edits.push((index, name, value));
                        }
                    });
                }
            }
        }
    });
    let mut wires = Vec::new();
    egui::CollapsingHeader::new("Patch wires").show(ui, |ui| {
        for (index, wire) in patch.wires.iter().enumerate() {
            let (mut from, mut to) = (wire.from.clone(), wire.to.clone());
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let left = ui.add(egui::TextEdit::singleline(&mut from).desired_width(140.0));
                    ui.label("→");
                    let right = ui.add(egui::TextEdit::singleline(&mut to).desired_width(140.0));
                    if left.changed() || right.changed() {
                        wires.push((index, from, to));
                    }
                });
            });
        }
    });
    if edits.is_empty() && wires.is_empty() {
        return false;
    }
    let Ok(mut json) = serde_json::from_str::<Value>(source) else {
        return false;
    };
    for (index, name, value) in edits {
        json["blocks"][index]["params"][name] = value.into();
    }
    for (index, from, to) in wires {
        json["wires"][index]["from"] = from.into();
        json["wires"][index]["to"] = to.into();
    }
    let Ok(edited) = serde_json::to_string_pretty(&json) else {
        return false;
    };
    *source = if edited.len() <= 256 * 1024 {
        edited
    } else {
        json.to_string()
    };
    true
}

fn board(ui: &mut Ui, patch: &DevicePatch) {
    let columns = (ui.available_width() / 152.0).floor().max(1.0) as usize;
    let position = |index: usize| {
        let id = &patch.blocks[index].id;
        let point = patch
            .layout
            .get(id)
            .and_then(Value::as_array)
            .and_then(|xy| Some([xy.first()?.as_f64()?, xy.get(1)?.as_f64()?]));
        point.map_or_else(
            || {
                Vec2::new(
                    (index % columns) as f32 * 152.0,
                    (index / columns) as f32 * 62.0,
                )
            },
            |xy| {
                Vec2::new(
                    xy[0].clamp(-8192.0, 8192.0) as f32,
                    xy[1].clamp(-8192.0, 8192.0) as f32,
                )
            },
        )
    };
    let mut minimum = Vec2::ZERO;
    let mut maximum = Vec2::ZERO;
    for index in 0..patch.blocks.len() {
        let point = position(index);
        minimum = minimum.min(point);
        maximum = maximum.max(point);
    }
    let size = maximum - minimum + Vec2::new(156.0, 68.0);
    egui::ScrollArea::both()
        .id_salt("device-patch-board")
        .max_height(200.0)
        .show(ui, |ui| {
            let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
            let boxes = patch
                .blocks
                .iter()
                .enumerate()
                .map(|(index, block)| {
                    let corner = canvas.min + position(index) - minimum + Vec2::splat(6.0);
                    (
                        block.id.as_str(),
                        Rect::from_min_size(corner, Vec2::new(136.0, 48.0)),
                    )
                })
                .collect::<HashMap<_, _>>();
            let painter = ui.painter();
            let stroke = ui.visuals().widgets.noninteractive.fg_stroke;
            for wire in &patch.wires {
                let endpoint = |name: &str| boxes.get(name.rsplit_once('.')?.0);
                if let (Some(from), Some(to)) = (endpoint(&wire.from), endpoint(&wire.to)) {
                    painter.line_segment([from.right_center(), to.left_center()], stroke);
                }
            }
            for block in &patch.blocks {
                let rect = boxes[block.id.as_str()];
                painter.rect(
                    rect,
                    4.0,
                    ui.visuals().faint_bg_color,
                    Stroke::new(1.0, stroke.color),
                    StrokeKind::Inside,
                );
                for (row, label) in [&block.block_type, &block.id].into_iter().enumerate() {
                    painter.with_clip_rect(rect.shrink(4.0)).text(
                        rect.left_top() + Vec2::new(8.0, 5.0 + 19.0 * row as f32),
                        Align2::LEFT_TOP,
                        label,
                        FontId::monospace(11.0),
                        ui.visuals().text_color(),
                    );
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use ndms_custom::Kind;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use serde_json::json;

    use super::super::{Inspector, validate};

    #[test]
    fn custom_patch_review_stages_verified_graph_without_saving_or_approval() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let before = session.stamp();
        let mut inspector = Inspector::default();
        let source = r#"{
           "format":"nota.patch","formatVersion":1,"kind":"audioEffect",
           "blocks":[{"id":"input","type":"audio.in"},{"id":"output","type":"audio.out"}],
           "wires":[{"from":"input.out","to":"output.in"}]
        }"#;
        let invalid = source.replace("output.in", "output.amount");
        assert!(
            inspector
                .stage_mcp_draft(&session, track, 0, &invalid, "Test")
                .is_err()
        );
        assert!(inspector.mcp_draft.is_none());
        inspector
            .stage_mcp_draft(&session, track, 0, source, "Test")
            .unwrap();
        let (_, draft, request) = inspector.mcp_draft.as_ref().unwrap();
        assert_eq!((draft.source.as_str(), request.as_str()), (source, "Test"));
        assert_eq!(draft.stamp, before);
        assert!(draft.validation.is_none() && !draft.submitted);
        assert!(validate(&draft.source, Kind::Audio).is_ok());
        assert!(validate(&draft.source, Kind::Midi).is_err());
        assert_eq!(session.stamp(), before);
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
    }
}
