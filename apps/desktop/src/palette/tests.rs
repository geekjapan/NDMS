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

fn activate_device(app: &mut Desktop, ctx: &Context, modifiers: Modifiers) {
    let (_, mut actions) = frame(app, ctx, vec![key(Key::Enter, modifiers)]);
    assert!(matches!(actions.as_slice(), [Action::InsertPaletteItem(_)]));
    app.dispatch(actions.remove(0), ctx);
}

fn audio_kinds(app: &Desktop) -> Vec<i64> {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|device| device["builtinKind"].as_i64().unwrap())
        .collect()
}

#[test]
fn f1880_palette_accessible_factory_insertion_keeps_open_and_undoes_one_edit() {
    use ndms_session::{Command, DeviceKind, preset};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let track = app.workspace.as_ref().unwrap().selected_track().unwrap();
    app.dispatch(
        Action::Commands(vec![Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 4,
            index: 0,
        }]),
        &ctx,
    );
    open(&mut app, &ctx);
    let (nodes, actions) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#sub rumble filter".into())],
    );
    assert!(actions.is_empty());
    assert!(!node(&nodes, "Sub Rumble Filter   ·   Factory preset").is_disabled());
    node(&nodes, "→ Synthetic keys · after Utility");

    activate_device(&mut app, &ctx, Modifiers::SHIFT);
    assert_eq!(audio_kinds(&app), [4, 0]);
    assert!(app.palette.is_some());
    let session = &app.workspace.as_ref().unwrap().session;
    let preset = preset::state(session, track, DeviceKind::Audio, 1);
    assert_eq!(preset.id, "eq/Sub Rumble Filter");
    assert!(!preset.modified);

    activate_device(&mut app, &ctx, Modifiers::NONE);
    assert_eq!(audio_kinds(&app), [4, 0, 0]);
    assert!(app.palette.is_none());
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let undo = nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some("Undo palette insertion")).then_some(*id))
        .expect("Palette undo toast");
    let (_, actions) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: undo,
            data: None,
        })],
    );
    assert!(matches!(actions.as_slice(), [Action::UndoPaletteItem(_)]));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(audio_kinds(&app), [4, 0]);
}

#[test]
fn f1880_palette_instrument_shortcut_creates_and_selects_one_undoable_track() {
    use ndms_session::DeviceKind;

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let first = app.workspace.as_ref().unwrap().selected_track().unwrap();
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+vlot".into())]);
    assert!(!node(&nodes, "Volt   ·   Instrument").is_disabled());
    let (nodes, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::COMMAND)]);
    let labels: Vec<_> = nodes
        .iter()
        .filter_map(|(_, node)| node.label().or(node.value()))
        .filter(|label| label.starts_with('→'))
        .collect();
    assert!(labels.contains(&"→ New instrument track"), "{labels:?}");
    assert!(matches!(actions.as_slice(), [Action::InsertPaletteItem(_)]));
    assert!(app.palette.is_some());
    for action in actions {
        app.dispatch(action, &ctx);
    }

    let workspace = app.workspace.as_ref().unwrap();
    let added = workspace.selected_track().unwrap();
    assert_ne!(
        first,
        added,
        "{:?}",
        app.palette
            .as_ref()
            .and_then(|palette| palette.device_notice.as_deref())
    );
    let session = &workspace.session;
    assert_eq!(session.track_id(1), Some(added));
    assert_eq!(
        session.document().manifest()["tracks"][1]["instrument"]["kind"],
        6
    );
    assert!(
        session
            .clip_id(added, ndms_session::ClipKind::Midi, 0)
            .is_some()
    );
    let device = session.device_id(added, DeviceKind::Instrument, 0).unwrap();
    assert_eq!(
        app.device_editor.palette_anchor(session, added),
        Some(device)
    );
    app.dispatch(Action::Undo, &ctx);
    assert!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .track_index(added)
            .is_none()
    );
}

#[test]
fn f1880_palette_user_preset_uses_saved_values_and_rejects_stale_actions() {
    use ndms_session::{Command, DeviceKind, preset};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let temp = tempfile::tempdir().unwrap();
    app.browser.configure(Some(temp.path().into()));
    let track = app.workspace.as_ref().unwrap().selected_track().unwrap();
    app.dispatch(
        Action::Commands(vec![
            Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index: 0,
            },
            Command::SetBuiltinDeviceParameters {
                track,
                chain: DeviceKind::Audio,
                device_index: 0,
                values: vec![(0, 0.25)],
            },
        ]),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let (_, expected) = preset::capture(session, track, DeviceKind::Audio, 0).unwrap();
    assert_eq!(
        app.browser.mcp_save_preset(
            session,
            &ndms_mcp::PresetSave {
                track,
                kind: DeviceKind::Audio,
                index: 0,
                display_name: "Synthetic Quiet Trim".into(),
            }
        ),
        Ok(true)
    );
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#quiet trim".into())],
    );
    assert!(!node(&nodes, "Synthetic Quiet Trim   ·   User preset").is_disabled());
    let (_, mut actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    let stale = actions.remove(0);
    app.dispatch(
        Action::Commands(vec![Command::SetTempo { bpm: 134.0 }]),
        &ctx,
    );
    let revised = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(stale, &ctx);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), revised);
    assert_eq!(audio_kinds(&app), [4]);

    let (_, mut actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(actions.as_slice(), [Action::InsertPaletteItem(_)]));
    let saved_library = std::mem::take(&mut app.browser);
    app.dispatch(actions.remove(0), &ctx);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), revised);
    assert_eq!(audio_kinds(&app), [4]);
    app.browser = saved_library;

    activate_device(&mut app, &ctx, Modifiers::NONE);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        preset::capture(session, track, DeviceKind::Audio, 1)
            .unwrap()
            .1,
        expected
    );
    assert_eq!(
        preset::state(session, track, DeviceKind::Audio, 1).name,
        "Synthetic Quiet Trim"
    );
}

#[test]
fn f1880_palette_replaces_the_focused_chain_card_and_preserves_its_neighbor() {
    use ndms_session::{Command, DeviceKind};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let track = app.workspace.as_ref().unwrap().selected_track().unwrap();
    app.dispatch(
        Action::Commands(
            [4, 7]
                .into_iter()
                .enumerate()
                .map(|(index, builtin_kind)| Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind,
                    index,
                })
                .collect(),
        ),
        &ctx,
    );
    app.show_devices_detail();
    frame(&mut app, &ctx, vec![]);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let utility = nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some("Utility")).then_some(*id))
        .expect("Utility device card");
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: utility,
            data: None,
        })],
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.device_editor.palette_anchor(session, track),
        session.device_id(track, DeviceKind::Audio, 0)
    );
    let focus = ctx.memory(|memory| memory.focused());
    assert_eq!(focus.map(|id| NodeId(id.value())), Some(utility));
    open(&mut app, &ctx);
    assert_eq!(app.palette_return_focus, focus);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("+compressor".into())],
    );
    let labels: Vec<_> = nodes
        .iter()
        .filter_map(|(_, node)| node.label().or(node.value()))
        .filter(|label| label.starts_with('→'))
        .collect();
    assert!(
        labels.contains(&"→ Synthetic keys · after Utility"),
        "{labels:?}"
    );
    activate_device(&mut app, &ctx, Modifiers::ALT);
    assert_eq!(audio_kinds(&app), [1, 7]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(audio_kinds(&app), [4, 7]);
}

#[test]
fn palette_fade_at_splits_commits_one_edit_to_both_sides() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{
                "type": 0,
                "audioClips": ([0, 2].map(|start| json!({
                    "sample": "samples/synthetic.wav", "startBeat": start, "lengthFrames": 48_000
                })))
            }]
        }))
        .unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    workspace.assets.waveforms.insert(
        "samples/synthetic.wav".into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.0; 2]; 48_000],
            },
        ))),
    );
    workspace.song = crate::song::Song::read(&workspace.session, &workspace.assets);
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track: workspace.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    let before = workspace.session.document().manifest().clone();
    app.workspace = Some(workspace);

    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("fade at splits".into())],
    );
    assert!(!node(&nodes, "Fade at splits   ·   Arrangement").is_disabled());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(
        matches!(actions.as_slice(), [Action::PanelCommands(_, commands)] if commands.len() == 2)
    );
    for action in actions {
        app.dispatch(action, &ctx);
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let clips = &session.document().manifest()["tracks"][0]["audioClips"];
    assert_eq!(clips[0]["adsr"]["release"], 0.008);
    assert_eq!(clips[1]["adsr"]["attack"], 0.008);
    app.dispatch(Action::Undo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}
