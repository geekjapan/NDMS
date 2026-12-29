// SPDX-License-Identifier: AGPL-3.0-only

//! The stock constants only name palette slots. Nota paints every slot live, so one that
//! reaches the painter unresolved keeps its dark colour on a light palette.

use std::collections::BTreeSet;

use egui::Color32;

use super::*;

const STOCK: [(&str, Color32); 17] = [
    ("BASE", BASE),
    ("CANVAS", CANVAS),
    ("WELL", WELL),
    ("PANEL", PANEL),
    ("CONTROL", CONTROL),
    ("SELECTED", SELECTED),
    ("LINE", LINE),
    ("GRID", GRID),
    ("INK", INK),
    ("MUTED", MUTED),
    ("SUBTLE", SUBTLE),
    ("AMBER", AMBER),
    ("AMBER_WELL", AMBER_WELL),
    ("WARNING", WARNING),
    ("DANGER", DANGER),
    ("GREEN", GREEN),
    ("SOLO", SOLO),
];

fn inks(shape: &Shape, out: &mut Vec<(Color32, Rect)>) {
    let mut add = |ink| out.push((ink, shape.visual_bounding_rect()));
    match shape {
        Shape::Vec(shapes) => shapes.iter().for_each(|shape| inks(shape, out)),
        Shape::LineSegment { stroke, .. } => add(stroke.color),
        Shape::Rect(rect) => {
            add(rect.fill);
            add(rect.stroke.color);
        }
        Shape::Circle(circle) => {
            add(circle.fill);
            add(circle.stroke.color);
        }
        Shape::Path(path) => {
            add(path.fill);
            if let egui::epaint::ColorMode::Solid(ink) = path.stroke.color {
                add(ink);
            }
        }
        Shape::Text(text) => {
            for section in &text.galley.job.sections {
                add(text.override_text_color.unwrap_or(section.format.color));
            }
        }
        _ => {}
    }
}

/// Every stock colour on screen outside the NDMS mark, which keeps its own (F1926).
fn stock_paint(output: &FullOutput) -> BTreeSet<String> {
    let mut paint = Vec::new();
    for entry in &output.shapes {
        inks(&entry.shape, &mut paint);
    }
    let mark = paint
        .iter()
        .find(|(ink, rect)| *ink == AMBER_WELL && rect.width() == rect.height())
        .expect("NDMS mark")
        .1;
    paint
        .iter()
        .filter(|(_, rect)| !mark.expand(1.0).contains_rect(*rect))
        .filter_map(|(ink, rect)| {
            let (name, _) = STOCK.iter().find(|(_, stock)| stock == ink)?;
            Some(format!("{name} at {rect:?}"))
        })
        .collect()
}

#[test]
fn f1898_docked_timeline_roll_and_mixer_paint_no_stock_colour_in_studio_light() {
    const SAMPLE: &str = "samples/synthetic-panel.wav";
    let mut ui = DesktopWindows::new();
    apply_appearance(
        &ui.ctx,
        false,
        Appearance {
            color_mode: ColorMode::Light,
            ..Default::default()
        },
    );
    assert!(STOCK.iter().all(|(_, stock)| color(*stock) != *stock));
    let document = ndms_project::ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"] =
        serde_json::json!({"bpm": 120, "loopOn": true, "loopStart": 1, "loopEnd": 3});
    manifest["master"]["automation"] = serde_json::json!([{"target": 6, "points": [
        {"beat": 0, "value": 120}, {"beat": 8, "value": 90}
    ]}]);
    manifest["tracks"] = serde_json::json!([
        {"type": 1, "name": "Keys", "midiClips": [
            {"name": "Opening", "startBeat": 0, "lengthBeats": 4, "notes": [
                {"pitch": 60, "start": 0.5, "length": 1, "velocity": 0.8},
                {"pitch": 64, "start": 2, "length": 1, "velocity": 0.5}
            ]},
            {"name": "Ending", "startBeat": 5, "lengthBeats": 3, "notes": []}
        ]},
        {"type": 0, "name": "Sample", "audioClips": [
            {"name": "Signal", "sample": SAMPLE, "startBeat": 0, "lengthFrames": 48000,
             "volumeEnvelope": [{"beat": 0.5, "value": 0.8}, {"beat": 1.5, "value": 0.4}]}
        ]}
    ]);
    ui.app
        .replace(document.with_manifest(manifest).unwrap(), &ui.ctx);
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace.assets = crate::song::Assets::empty(false);
    workspace.assets.waveforms.insert(
        SAMPLE.into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.1, 0.2]; 48_000],
            },
        ))),
    );
    workspace.song = crate::song::Song::read(&workspace.session, &workspace.assets);
    workspace
        .arrangement
        .show_meter_track(true, crate::settings::Language::English);
    ui.idle(ROOT);

    let mut stock = BTreeSet::new();
    let mut check = |ui: &mut DesktopWindows, view: &str| {
        ui.idle(ROOT);
        stock.extend(
            stock_paint(&ui.root)
                .into_iter()
                .map(|paint| format!("{view}: {paint}")),
        );
    };
    check(&mut ui, "arrangement");
    for alpha in [0x66, 0x14] {
        // Nota's loop wears AccentBright (ArrangementView.cs:3681-3684), #C46A00 in Studio Light.
        let band = Color32::from_rgba_unmultiplied(0xC4, 0x6A, 0x00, alpha);
        assert!(
            ui.root
                .shapes
                .iter()
                .any(|entry| matches!(&entry.shape, Shape::Rect(rect) if rect.fill == band)),
            "loop band at {alpha:#x}"
        );
    }
    ui.click(ROOT, "Opening");
    ui.app.dispatch(Action::OpenClipEditor, &ui.ctx);
    ui.idle(ROOT);
    check(&mut ui, "piano roll");
    ui.click(ROOT, "Track mode");
    check(&mut ui, "track mode");
    ui.click(ROOT, "Signal");
    check(&mut ui, "audio clip");
    ui.click(ROOT, "Envelope");
    check(&mut ui, "clip envelope");
    ui.app.workspace.as_mut().unwrap().arrangement.show_time = true;
    check(&mut ui, "time ruler");
    assert_eq!(stock, BTreeSet::new());
}

#[test]
fn f1898_remote_window_paints_no_stock_colour_in_studio_light() {
    let mut ui = DesktopWindows::new();
    apply_appearance(
        &ui.ctx,
        false,
        Appearance {
            color_mode: ColorMode::Light,
            ..Default::default()
        },
    );
    ui.app.dispatch(Action::OpenRemote, &ui.ctx);
    ui.idle(ROOT);
    ui.click(ROOT, "Private network · unencrypted HTTP");
    ui.idle(ROOT);
    let mut stock = stock_paint(&ui.root);
    ui.click(ROOT, "Start on this computer");
    ui.click(ROOT, "New pairing code");
    ui.idle(ROOT);
    let listening = ui.root.shapes.iter().any(
        |entry| matches!(&entry.shape, Shape::Text(text) if text.galley.text().starts_with("Listening")),
    );
    assert!(listening);
    stock.extend(stock_paint(&ui.root));
    assert_eq!(stock, BTreeSet::new());
}

#[test]
fn f2024_guide_outline_wears_the_palette_accent() {
    let mut ui = DesktopWindows::new();
    apply_appearance(
        &ui.ctx,
        false,
        Appearance {
            color_mode: ColorMode::Light,
            ..Default::default()
        },
    );
    ui.app.dispatch(Action::OpenAssistant, &ui.ctx);
    ui.idle(ROOT);
    let rings = |ui: &DesktopWindows| -> BTreeSet<[u8; 4]> {
        ui.root
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                Shape::Rect(rect)
                    if rect.stroke.width == 2.0 && rect.fill == Color32::TRANSPARENT =>
                {
                    Some(rect.stroke.color.to_array())
                }
                _ => None,
            })
            .collect()
    };
    let idle = rings(&ui);
    let action = ui
        .app
        .assistant
        .start_manual_topic("nota-manual:en/views/mixer#compact-strips");
    ui.app.dispatch(Action::Assistant(action), &ui.ctx);
    ui.idle(ROOT);
    let added: Vec<_> = rings(&ui).difference(&idle).copied().collect();
    assert_eq!(added, [color(AMBER).to_array()]);
    assert_ne!(color(AMBER), AMBER);
}
