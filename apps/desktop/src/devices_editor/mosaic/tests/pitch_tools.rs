// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Pitch tab root keyboard and Detect from file name: MosaicInstrumentCard.cs 633-641 at ea4778c2.

use super::*;
use eframe::egui::{
    PointerButton,
    accesskit::{Action, ActionRequest},
};

fn harness_with_program(program: &str) -> Harness {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Pitch test", "instrument": {"kind": 17}}],
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 256],
    };
    let sample = PreparedAudio::stage(Arc::new(audio), 1).unwrap();
    let (preview, _) = session
        .prepare_mosaic_preset(session.stamp(), Some(track), None, "Pitch")
        .unwrap()
        .unwrap()
        .prepare(Some(program), vec![sample], &[])
        .unwrap();
    session.commit_preview(preview).unwrap();
    Harness::with_session(session)
}

fn keyboard_rect(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == theme::color(theme::WELL)
                    && (shape.rect.height() - 72.0).abs() < 0.5 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("root keyboard rect")
}

fn open_pitch_tab(h: &mut Harness) -> FullOutput {
    let tree = h.render().platform_output.accesskit_update.unwrap();
    let (pitch_target, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Pitch"))
        .expect("Pitch tab");
    let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *pitch_target,
        action: Action::Click,
        data: None,
    })]);
    assert!(commands.is_empty());
    h.render()
}

#[test]
fn f1273_clicking_a_key_on_the_root_keyboard_sets_the_zones_root() {
    let program = "mosaic 1\nfile bundleSample:0\ngroup\n\
        zone f=0 root=60 klo=48 khi=72 vlo=0 vhi=127 named=67\n";
    let mut h = harness_with_program(program);
    let output = open_pitch_tab(&mut h);
    let rect = keyboard_rect(&output);
    // lowest(60) == 36, 49 keys across rect.width() - 8.0. Key 64 (E4) is index 28.
    let key_width = (rect.width() - 8.0) / 49.0;
    let target = Pos2::new(
        rect.left() + 4.0 + (28.0 + 0.5) * key_width,
        rect.center().y,
    );
    let _ = h.frame(vec![
        Event::PointerMoved(target),
        Event::PointerButton {
            pos: target,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    let (_, commands) = h.frame(vec![
        Event::PointerMoved(target),
        Event::PointerButton {
            pos: target,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    assert_eq!(commands.len(), 1);
    h.session.apply(h.session.stamp(), &commands).unwrap();
    let layout = h.session.mosaic_layout(h.track).unwrap();
    assert_eq!(layout.zones[0].root, 64);
}

#[test]
fn f1273_detect_from_file_name_sets_the_root_and_disables_without_a_note() {
    let named = "mosaic 1\nfile bundleSample:0\ngroup\n\
        zone f=0 root=60 klo=48 khi=72 vlo=0 vhi=127 named=67\n";
    let mut h = harness_with_program(named);
    let tree = open_pitch_tab(&mut h)
        .platform_output
        .accesskit_update
        .unwrap();
    let (target, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Detect from file name"))
        .expect("Detect from file name button");
    assert!(!node.is_disabled());
    let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *target,
        action: Action::Click,
        data: None,
    })]);
    assert_eq!(commands.len(), 1);
    h.session.apply(h.session.stamp(), &commands).unwrap();
    assert_eq!(h.session.mosaic_layout(h.track).unwrap().zones[0].root, 67);

    // Without a detected note in the file name, the button is disabled.
    let unnamed = "mosaic 1\nfile bundleSample:0\ngroup\n\
        zone f=0 root=60 klo=48 khi=72 vlo=0 vhi=127\n";
    let mut h = harness_with_program(unnamed);
    let tree = open_pitch_tab(&mut h)
        .platform_output
        .accesskit_update
        .unwrap();
    let (_, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Detect from file name"))
        .expect("Detect from file name button");
    assert!(node.is_disabled());
}
