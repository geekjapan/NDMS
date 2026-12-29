// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn piano_roll_articulation_menu_edits_the_selected_notes_and_paints_colours_and_missing_ids() {
    let (source, ctx) = fixture();
    check_articulation_menu(source, ctx);
}

#[cfg(target_os = "macos")]
#[test]
fn piano_roll_articulation_menu_keeps_the_same_hit_target_with_bundled_fonts() {
    let (source, ctx) = fixture();
    crate::theme::install_offscreen(&ctx, false);
    check_articulation_menu(source, ctx);
}

fn check_articulation_menu(source: ProjectSession, ctx: Context) {
    let mut manifest = source.document().manifest().clone();
    manifest["tracks"][0]["articulationMap"] = json!({
        "format":"nota-articulation-map","version":1,
        "id":"strings","name":"Strings","defaultArticulationId":1,
        "articulations":[
            {"id":1,"name":"Long","colorArgb":0xff329c61u32},
            {"id":2,"name":"Staccato","colorArgb":0xffa3427cu32}
        ]
    });
    manifest["tracks"][0]["midiClips"][0]["notes"] = json!([
        {"pitch":60,"start":0.25,"length":0.5,"velocity":0.8},
        {"pitch":61,"start":1.25,"length":0.5,"velocity":0.8},
        {"pitch":62,"start":2.25,"length":0.5,"velocity":0.8,"articulation":9}
    ]);
    ctx.enable_accesskit();
    let mut session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let selection = Selection {
        track,
        clip: Some(0),
    };
    let assets = Assets::load(session.document(), &ctx);
    let mut editor = Editor::default();
    let mut tick = 0;
    let mut frame = |session: &ProjectSession, events| {
        tick += 1;
        edit_frame(
            &ctx,
            tick,
            &mut editor,
            session,
            &Song::read(session, &assets),
            &assets,
            selection,
            events,
        )
    };
    let button = |at, button, pressed, modifiers| {
        vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers,
            },
        ]
    };
    let label = |output: &egui::FullOutput, expected| {
        output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) if text.galley.text() == expected => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {expected:?}"))
    };
    let initial = frame(&session, vec![]).0;
    let display = initial
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.label() == Some("Display") && node.supports_action(egui::accesskit::Action::Click)
        })
        .unwrap()
        .0;
    assert!(
        frame(
            &session,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    target: display,
                    action: egui::accesskit::Action::Click,
                    data: None,
                }
            )]
        )
        .1
        .is_empty()
    );
    let opened = frame(&session, vec![]).0;
    let colours = label(&opened, "Colour by articulation");
    for pressed in [true, false] {
        frame(
            &session,
            button(colours, PointerButton::Primary, pressed, Modifiers::NONE),
        );
    }
    let colour_frame = frame(&session, vec![]).0;
    assert!(colour_frame.shapes.iter().any(
        // PianoRollView.cs:2807
        |entry| matches!(&entry.shape, Shape::Circle(circle) if circle.fill == role("Warning"))
    ));
    let notes: Vec<_> = colour_frame
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            Shape::Rect(rect) if rect.fill == egui::Color32::from_rgb(0x32, 0x9c, 0x61) => {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 2);
    for (at, modifiers) in [(notes[0], Modifiers::NONE), (notes[1], Modifiers::SHIFT)] {
        for pressed in [true, false] {
            assert!(
                frame(
                    &session,
                    button(at, PointerButton::Primary, pressed, modifiers)
                )
                .1
                .is_empty()
            );
        }
    }
    for pressed in [true, false] {
        assert!(
            frame(
                &session,
                button(notes[1], PointerButton::Secondary, pressed, Modifiers::NONE)
            )
            .1
            .is_empty()
        );
    }
    let menu = frame(&session, vec![]).0;
    let submenu = label(&menu, "Articulation");
    for pressed in [true, false] {
        frame(
            &session,
            button(submenu, PointerButton::Primary, pressed, Modifiers::NONE),
        );
    }
    let menu = frame(&session, vec![]).0;
    let technique = label(&menu, "Staccato");
    frame(
        &session,
        button(technique, PointerButton::Primary, true, Modifiers::NONE),
    );
    let (_, commands) = frame(
        &session,
        button(technique, PointerButton::Primary, false, Modifiers::NONE),
    );
    let saved = serde_json::to_value(editor.clip_panel).unwrap();
    let restored: ClipPanelPreferences = serde_json::from_value(saved).unwrap();
    assert!(restored.articulation_colours);
    let before = session.stamp();
    assert_eq!(commands.len(), 2);
    session.apply(before, &commands).unwrap();
    let notes = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert_eq!(notes[0]["articulation"], 2);
    assert_eq!(notes[1]["articulation"], 2);
    assert_eq!(notes[2]["articulation"], 9);
    assert_eq!(session.stamp().revision, before.revision + 1);
    session.undo(session.stamp()).unwrap();
    let notes = &session.document().manifest()["tracks"][0]["midiClips"][0]["notes"];
    assert!(notes[0]["articulation"].is_null());
    assert!(notes[1]["articulation"].is_null());
    assert_eq!(notes[2]["articulation"], 9);
}
