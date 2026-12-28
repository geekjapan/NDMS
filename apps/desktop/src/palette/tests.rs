// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};
use serde_json::json;

fn desktop(ctx: &Context) -> Desktop {
    theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1,
                "name": "Synthetic keys",
                "midiClips": [{
                    "startBeat": 0, "lengthBeats": 4,
                    "notes": [{"pitch": 64, "start": 0.2, "length": 1, "velocity": 0.8}]
                }]
            }]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.show_welcome = false;
    app
}

fn frame(
    app: &mut Desktop,
    ctx: &Context,
    events: Vec<egui::Event>,
) -> (Vec<(NodeId, Node)>, Vec<Action>) {
    frame_at(app, ctx, events, None)
}

fn frame_at(
    app: &mut Desktop,
    ctx: &Context,
    mut events: Vec<egui::Event>,
    time: Option<f64>,
) -> (Vec<(NodeId, Node)>, Vec<Action>) {
    let released: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            egui::Event::Key {
                key,
                physical_key,
                modifiers,
                pressed: true,
                ..
            } => Some(egui::Event::Key {
                key: *key,
                physical_key: *physical_key,
                modifiers: *modifiers,
                pressed: false,
                repeat: false,
            }),
            _ => None,
        })
        .collect();
    events.extend(released);
    let mut actions = Vec::new();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            time,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx, &mut actions);
            app.draw(ctx, &mut actions);
        },
    );
    (
        output.platform_output.accesskit_update.unwrap().nodes,
        actions,
    )
}

fn key(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn node<'a>(nodes: &'a [(NodeId, Node)], label: &str) -> &'a Node {
    nodes
        .iter()
        .find_map(|(_, node)| (node.label().or(node.value()) == Some(label)).then_some(node))
        .unwrap_or_else(|| panic!("Missing control {label}"))
}

fn open(app: &mut Desktop, ctx: &Context) {
    let (_, actions) = frame(
        app,
        ctx,
        vec![key(Key::P, Modifiers::COMMAND | Modifiers::SHIFT)],
    );
    assert!(matches!(actions.as_slice(), [Action::TogglePalette]));
    for action in actions {
        app.dispatch(action, ctx);
    }
    frame(app, ctx, vec![]);
}

#[test]
fn search_opens_existing_randomize_controls_only_for_the_selected_midi_clip() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let randomize = "Randomize   ·   Piano roll · Transform";
    open(&mut app, &ctx);
    let (nodes, actions) = frame(&mut app, &ctx, vec![egui::Event::Text("randomize".into())]);
    assert!(actions.is_empty());
    assert!(node(&nodes, randomize).is_disabled());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(actions.is_empty());
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);

    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track,
        clip: Some(0),
    });
    let stamp = workspace.session.stamp();
    app.show_devices_detail();
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("randomize".into())]);
    assert!(!node(&nodes, randomize).is_disabled());
    assert!(!nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.contains("Arpeggiate"))
    }));
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::OpenPaletteTransform(_, _, "Randomize")]
    ));
    for action in actions {
        app.dispatch(action, &ctx);
    }

    let (nodes, actions) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Randomize");
    node(&nodes, "Apply");
    node(&nodes, "Cancel");
    assert!(actions.is_empty());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn palette_form_checks_typed_arguments_and_does_not_submit_after_review_changes() {
    let ctx = Context::default();
    let app = desktop(&ctx);
    let workspace = app.workspace.as_ref().unwrap();
    let tool = PaletteTool::synthetic_form(
        &workspace.session,
        serde_json::from_value(json!({
            "name": "Synthetic trim",
            "can": "destroy",
            "params": {
                "count": {"type":"int", "min": 0, "default": 3},
                "gain": {"type":"number", "min": 0, "max": 1, "default": 0.5},
                "name": {"type":"text", "default": "synthetic"},
                "on": {"type":"bool", "default": true},
                "shape": {"type":"choice", "options": ["line", "bend"], "default": "bend"},
                "track": {"type":"track"}
            }
        }))
        .unwrap(),
    );
    let mut form = Form::new(tool.clone());
    let show = |form: &mut Form, current: Option<&PaletteTool>, events: Vec<egui::Event>| {
        let mut outcome = FormOutcome::Wait;
        let nodes = ctx
            .run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(650.0, 550.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| outcome = form.show(ui, current, workspace));
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        (nodes, outcome)
    };
    let (nodes, _) = show(&mut form, Some(&tool), vec![]);
    node(
        &nodes,
        "Can delete project content. Destructive edits require confirmation.",
    );
    let track = u32::try_from(u64::from(workspace.session.track_id(0).unwrap())).unwrap();
    form.fields[5] = Field::Track(Some(track));
    assert!(!node(&nodes, "Run").is_disabled());
    let (_, outcome) = show(
        &mut form,
        Some(&tool),
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    let FormOutcome::Run(action) = outcome else {
        panic!("Enter must submit valid fields");
    };
    assert_eq!(action.synthetic_form_arguments().unwrap(), &json!({
        "count": 3, "gain": 0.5, "name": "synthetic", "on": true, "shape": "bend", "track": track
    }).as_object().unwrap().clone());

    form.fields[0] = Field::Number("1.75".into());
    let (nodes, outcome) = show(
        &mut form,
        Some(&tool),
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(node(&nodes, "Run").is_disabled());
    assert!(matches!(outcome, FormOutcome::Wait));
    form.fields[0] = Field::Number("-1".into());
    let (nodes, _) = show(&mut form, Some(&tool), vec![]);
    assert!(node(&nodes, "Run").is_disabled());
    form.fields[0] = Field::Number("7".into());
    let (nodes, outcome) = show(&mut form, None, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(node(&nodes, "Run").is_disabled());
    assert!(matches!(outcome, FormOutcome::Wait));

    let cancel = nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some("Cancel")).then_some(*id))
        .unwrap();
    let (_, outcome) = show(
        &mut form,
        None,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: cancel,
            data: None,
        })],
    );
    assert!(matches!(outcome, FormOutcome::Cancel));
}

#[test]
fn f0140_palette_taps_set_bpm_from_activation_time_and_keep_the_playhead() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.dispatch(Action::Seek(2.25), &ctx);
    app.playback.playing = true;
    for (time, bpm) in [(10.0, 120.0), (10.6, 100.0)] {
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("bpm tap".into())]);
        assert!(!node(&nodes, "Tap tempo   ·   Transport").is_disabled());
        let (_, actions) = frame_at(
            &mut app,
            &ctx,
            vec![key(Key::Enter, Modifiers::NONE)],
            Some(time),
        );
        for action in actions {
            app.dispatch(action, &ctx);
        }
        assert!(app.palette.is_none());
        let workspace = app.workspace.as_ref().unwrap();
        assert!((workspace.song.base_bpm - bpm).abs() < 1e-9);
        assert_eq!(app.playback.beat, 2.25);
        assert_eq!(workspace.session.can_undo(), bpm == 100.0);
    }
}
