// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Rack & detached window audition, S-size zones/RAM, and import result counts (F1273).

use eframe::egui::{
    PointerButton, ViewportId,
    accesskit::{Action, ActionRequest},
};
use ndms_instruments::{MosaicProgress, read_mosaic_program};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

use super::*;

#[test]
fn f1273_map_keyboard_auditions_inside_a_rack_and_detached_window() {
    // 1. Inside an Instrument Rack.
    let state = ndms_instruments::with_mosaic_program(None, PROGRAM).unwrap();
    let rack_state = RackState {
        chains: vec![Chain {
            name: "Mosaic chain".into(),
            instrument: Child {
                kind: KIND,
                payload: Payload::Bytes(state),
                ..Child::default()
            },
            ..Chain::default()
        }],
        ..RackState::empty(RackKind::Instrument)
    };
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack_state.encode().unwrap())
        .unwrap();
    let session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Rack Mosaic", "instrument": {"kind": 3, "state": reference}}],
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let target = Target::Rack {
        rack,
        outer_chain: None,
        chain: 0,
    };

    let ctx = test_context();
    let mut editor = Editor::default();
    let mut commands = Vec::new();
    let mut draw =
        |editor: &mut Editor, ctx: &Context, viewport: ViewportId, events: Vec<Event>| {
            let mut audition = None;
            let output = ctx.run(
                egui::RawInput {
                    viewport_id: viewport,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, &session, target, &[], &mut commands, Live::default());
                    });
                    audition = take_audition(ctx, &session);
                },
            );
            (output, audition)
        };

    // Find the keyboard area under the zone map plot.
    let (initial, _) = draw(&mut editor, &ctx, ViewportId::ROOT, vec![]);
    let plot = initial
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == theme::color(theme::WELL)
                    && (shape.rect.height() - 110.0).abs() < 2.0 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("mosaic map plot");
    let key_pos = Pos2::new(plot.center().x, plot.bottom() + 6.0);

    // Press in root viewport (inside rack).
    let (_, audition) = draw(
        &mut editor,
        &ctx,
        ViewportId::ROOT,
        vec![
            Event::PointerMoved(key_pos),
            Event::PointerButton {
                pos: key_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let (track_index, pitch) = audition.expect("rack mosaic keyboard audition");
    assert_eq!(track_index, 0);
    assert!((36..=84).contains(&pitch));

    // Release.
    let (_, released) = draw(
        &mut editor,
        &ctx,
        ViewportId::ROOT,
        vec![Event::PointerButton {
            pos: key_pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(released, None);

    // 2. Press from a detached window viewport (non-ROOT ViewportId).
    let detached = ViewportId::from_hash_of("detached-mosaic-window");
    let detached_input = |events| egui::RawInput {
        viewport_id: detached,
        viewports: [(detached, egui::ViewportInfo::default())]
            .into_iter()
            .collect(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 400.0))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(detached_input(vec![]), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            editor.show(ui, &session, target, &[], &mut commands, Live::default());
        });
    });
    let _ = ctx.run(
        detached_input(vec![
            Event::PointerMoved(key_pos),
            Event::PointerButton {
                pos: key_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]),
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, &session, target, &[], &mut commands, Live::default());
            });
        },
    );
    // Root viewport drains the audition on the same root frame.
    let (track_index, detached_pitch) =
        take_audition(&ctx, &session).expect("detached window mosaic audition");
    assert_eq!(track_index, 0);
    assert_eq!(detached_pitch, pitch);
}

#[test]
fn f1273_mini_card_shows_zone_count_and_ram_usage() {
    let mut h = Harness::new();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    let reg = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
        .unwrap();
    let view_index = reg.parameters.iter().position(|p| p.id == "view").unwrap();
    let mut values: Vec<f32> = reg.parameters.iter().map(|p| p.default).collect();
    values[view_index] = 1.0;
    let mut loaded = read_mosaic_program(
        h.session.document(),
        "mosaic 1\nfile samples:a.wav\ngroup\nzone f=0 root=60\n",
    )
    .unwrap();
    loaded.pcm_bytes = 2 * 1024 * 1024 + 512 * 1024;
    loaded.missing = 0;
    let mut commands = Vec::new();
    let params = crate::devices_editor::parameters::parameters(
        DeviceKind::Instrument,
        &h.session.document().manifest()["tracks"][0]["instrument"],
        Some(&Ok(values)),
    )
    .unwrap();
    let output = h.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 240.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                h.editor.mosaic.show(
                    ui,
                    &h.session,
                    Target::Track {
                        track: h.track,
                        device,
                    },
                    &params,
                    &mut commands,
                    Live {
                        scope: &[],
                        loaded: Some(&loaded),
                    },
                );
            });
        },
    );
    let tree = output.platform_output.accesskit_update.unwrap();
    let has = |text: &str| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(text))
    };
    let expected_layers = h
        .session
        .mosaic_layout(h.track)
        .unwrap()
        .summary
        .velocity_layers;
    assert_eq!(expected_layers, 2);
    assert!(has("4 zones · 2 layers"));
    assert!(has("2.5\u{2009}MB"));

    // Loading state shows percentage and decoded / estimated bytes.
    h.editor.mosaic.loading = Some((
        (
            h.session.stamp(),
            Target::Track {
                track: h.track,
                device,
            },
        ),
        MosaicProgress {
            files_done: 1,
            files_total: 2,
            pcm_bytes: 512 * 1024,
            disk_total: 1024 * 1024,
            disk_done: 512 * 1024,
        },
    ));
    let output = h.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 240.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                h.editor.mosaic.show(
                    ui,
                    &h.session,
                    Target::Track {
                        track: h.track,
                        device,
                    },
                    &params,
                    &mut commands,
                    Live::default(),
                );
            });
        },
    );
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label().or(n.value()) == Some("Loading 50%"))
    );
}

#[test]
fn f1273_import_report_shows_imported_zones_and_counts() {
    let program = "mosaic 1\nname Strings\nsource sfz\n\
        ccs 110=64\n\
        report file=Strings.sfz reg=12 imp=10 grp=3 inc=2 pf=1 miss=2\n\
        rign lfo 4\n\
        file samples:a.wav\ngroup\nzone f=0 root=60 klo=48 khi=72\n";
    let state = ndms_instruments::with_mosaic_program(None, program).unwrap();
    let (doc, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Strings", "instrument": {"kind": 17, "state": reference}}],
        }))
        .unwrap();
    let mut h = Harness::with_session(ProjectSession::new(doc));
    let loaded = read_mosaic_program(h.session.document(), program).unwrap();
    assert_eq!(loaded.missing, 1);

    let output = h.render();
    let tree = output.platform_output.accesskit_update.unwrap();
    let has = |tree: &eframe::egui::accesskit::TreeUpdate, text: &str| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(text))
    };
    assert!(has(&tree, "Imported 10 zones; ignored: lfo (4)"));
    let (report_btn, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Report"))
        .expect("Report collapsing header");
    let (expanded, _) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *report_btn,
        action: Action::Click,
        data: None,
    })]);
    let tree = expanded.platform_output.accesskit_update.unwrap();
    for expected in [
        "Regions",
        "12",
        "Imported",
        "10",
        "Groups",
        "3",
        "#include",
        "2",
        "CC sets",
        "1 · via set_cc",
        "Paths ..\\ → /",
        "1",
        "Missing",
        "Ignored",
        "lfo",
        "4",
    ] {
        assert!(has(&tree, expected), "missing report text: {expected}");
    }
}
