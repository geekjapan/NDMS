// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};
use serde_json::json;

mod commands;
mod envelope_edits;
#[cfg(any(
    target_os = "macos",
    all(target_os = "linux", target_pointer_width = "64")
))]
mod recording;
mod replacement;
mod saved_presets;
mod session;

#[derive(Default)]
struct Storage(std::collections::HashMap<String, String>);

impl eframe::Storage for Storage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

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
fn f0268_grid_palette_finds_all_ids_and_aliases_and_uses_the_live_binding() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.settings.current = serde_json::from_value(json!({
        "shortcuts": {"grid.snap": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6)}
    }))
    .unwrap();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let initial_clip = app.settings.current.clip_grid;
    for (query, title, step, snap) in [
        ("grid.narrower", "Narrow grid", 0.25, true),
        ("grid.wider", "Widen grid", 0.5, true),
        ("grid.triplets", "Triplets", 2. / 3., true),
        ("grid.snap", "Snap to grid", 2. / 3., false),
        ("grid.adaptive", "Adaptive grid", 2. / 3., false),
        ("magnet free", "Snap to grid", 2. / 3., true),
        ("finer smaller", "Narrow grid", 1. / 3., true),
    ] {
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(format!(">{query}"))]);
        let caption = format!("{title}   ·   Grid");
        let hit = nodes
            .iter()
            .find_map(|(_, result)| {
                result
                    .label()
                    .is_some_and(|label| label.starts_with(&caption))
                    .then_some(result)
            })
            .unwrap_or_else(|| panic!("missing {caption} for {query}"));
        assert!(!hit.is_disabled());
        if query == "grid.snap" {
            assert!(hit.label().unwrap().ends_with("F6"));
        }
        let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(actions.len(), 1, "{query}");
        for action in actions {
            app.dispatch(action, &ctx);
        }
        let prefs = &app.settings.current;
        let grid = crate::edit_grid::EditGrid {
            meter: &ndms_transport::MeterMap::default(),
            settings: prefs.arrangement_grid,
            zoom: 32.,
            bar: 4.,
        };
        assert!((grid.step() - step).abs() < 1e-9, "{query}");
        assert_eq!(grid.settings.snap, snap, "{query}");
        assert_eq!(prefs.clip_grid, initial_clip);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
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
        [Action::RunPaletteCommand(Shortcut::RollRandomize, ..)]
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

    form.fields[0] = Field::Number("many".into());
    let (nodes, outcome) = show(
        &mut form,
        Some(&tool),
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(node(&nodes, "Run").is_disabled());
    assert!(matches!(outcome, FormOutcome::Wait));
    // Nota.App/Scripting/UserToolForm.cs 153-156 rounds an integer and keeps it in its range.
    for (typed, count) in [("1.75", 2), ("-1", 0)] {
        form.fields[0] = Field::Number(typed.into());
        let (nodes, outcome) = show(
            &mut form,
            Some(&tool),
            vec![key(Key::Enter, Modifiers::NONE)],
        );
        assert!(!node(&nodes, "Run").is_disabled());
        let FormOutcome::Run(action) = outcome else {
            panic!("Enter must submit {typed:?}");
        };
        assert_eq!(action.synthetic_form_arguments().unwrap()["count"], count);
    }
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
fn f0140_palette_taps_set_bpm_from_activation_time_and_keep_the_playhead_time() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.dispatch(Action::Seek(2.25), &ctx);
    app.playback.playing = true;
    // 1.125 seconds are beat 1.875 at 100 BPM: reference Transport.h 47-59.
    for (time, bpm, beat) in [(10.0, 120.0, 2.25), (10.6, 100.0, 1.875)] {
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
        assert!((app.playback.beat - beat).abs() < 1e-9);
        assert_eq!(workspace.session.can_undo(), bpm == 100.0);
    }
}

#[test]
fn f0140_palette_taps_during_a_take_set_its_tempo_at_once() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = desktop(&ctx);
    app.recording.use_test_recording_input(tmp.path());
    let workspace = app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetArmed { track, value: true }],
        )
        .unwrap();
    app.playback.connect_recording_test_clock(session);
    workspace.refresh();
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app.recording.can_retry_take() {
        app.recording_tick(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    let mut tapped_beat = 0.0;
    for (time, bpm) in [(10.0, 120.0), (10.6, 100.0)] {
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("bpm tap".into())]);
        assert!(!node(&nodes, "Tap tempo   ·   Transport").is_disabled());
        let enter = vec![key(Key::Enter, Modifiers::NONE)];
        let (_, actions) = frame_at(&mut app, &ctx, enter, Some(time));
        for action in actions {
            app.dispatch(action, &ctx);
        }
        app.recording_tick(&ctx);
        assert!(app.recording.capturing());
        // Nota EngineRecordingMidi.cpp 402-407: tapping during a running Arrangement take writes
        // a step to the master Tempo lane rather than changing base_bpm.
        tapped_beat = app.playback.beat;
        let tempo = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .playback_tempo()
            .unwrap()
            .clock_bpm(tapped_beat);
        assert!((tempo - bpm).abs() < 1e-9, "{tempo} BPM");
    }
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    while app.recording.capturing() {
        app.recording_tick(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    let map = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .playback_tempo()
        .unwrap();
    assert!(map.has_tempo_lane());
    assert!((map.clock_bpm(tapped_beat) - 100.0).abs() < 1e-9);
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
            },
            &[]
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

fn master_kinds(app: &Desktop) -> Vec<i64> {
    let session = &app.workspace.as_ref().unwrap().session;
    crate::song::array(&session.document().manifest()["master"]["devices"])
        .iter()
        .map(|device| device["builtinKind"].as_i64().unwrap())
        .collect()
}

/// Master with a Utility and an Auto Filter, shown in the device chain.
fn master_chain(ctx: &Context) -> Desktop {
    let mut app = desktop(ctx);
    let effects =
        [4, 7].map(|kind| ndms_session::Command::AppendMasterBuiltinEffect { kind, preset: None });
    app.dispatch(Action::Commands(effects.to_vec()), ctx);
    app.workspace.as_mut().unwrap().arrangement.select_master();
    app.show_devices_detail();
    frame(&mut app, ctx, vec![]);
    app
}

#[test]
fn f1880_palette_adds_audio_effects_to_the_master_chain() {
    let ctx = Context::default();
    let mut app = master_chain(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("+compressor".into())],
    );
    node(&nodes, "→ Master · after Auto Filter");
    activate_device(&mut app, &ctx, Modifiers::SHIFT);
    assert_eq!(master_kinds(&app), [4, 7, 1]);
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    assert!(app.palette.is_some());

    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "→ Master · after Compressor");
    activate_device(&mut app, &ctx, Modifiers::NONE);
    assert_eq!(master_kinds(&app), [4, 7, 1, 1]);
    assert!(app.palette.is_none());
    assert!(app.palette_undo.is_some());
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(master_kinds(&app), [4, 7]);
    assert!(audio_kinds(&app).is_empty());
}

#[test]
fn f1880_palette_places_a_preset_beside_the_selected_master_card_or_replaces_it() {
    use ndms_session::{DeviceKind, TrackId};

    let ctx = Context::default();
    for (modifiers, kinds) in [
        (Modifiers::NONE, vec![4, 0, 7]),
        (Modifiers::ALT, vec![0, 7]),
    ] {
        let mut app = master_chain(&ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        // The mixer strip above the chain lists the same device.
        let utility = nodes
            .iter()
            .filter(|(_, node)| {
                node.label() == Some("Utility") && node.supports_action(AccessAction::Click)
            })
            .max_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0))
            .map(|(id, _)| *id)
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
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("#sub rumble filter".into())],
        );
        node(&nodes, "→ Master · after Utility");
        activate_device(&mut app, &ctx, modifiers);
        assert_eq!(master_kinds(&app), kinds);
        let session = &app.workspace.as_ref().unwrap().session;
        let index = kinds.iter().position(|kind| *kind == 0).unwrap();
        let master = &session.document().manifest()["master"]["devices"][index];
        assert_eq!(master["preset"]["id"], "eq/Sub Rumble Filter");
        assert_eq!(
            app.device_editor.palette_anchor(session, TrackId::MASTER),
            session.device_id(TrackId::MASTER, DeviceKind::Audio, index)
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(master_kinds(&app), [4, 7]);
    }
}

#[test]
fn f1880_palette_keeps_midi_effects_off_the_master_and_starts_a_track_for_instruments() {
    let ctx = Context::default();
    let mut app = master_chain(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("+arpeggiator".into())],
    );
    node(&nodes, "MIDI effects require an instrument track.");
    app.dispatch(Action::TogglePalette, &ctx);

    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+keys".into())]);
    node(&nodes, "→ New instrument track");
    activate_device(&mut app, &ctx, Modifiers::NONE);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(
        crate::song::array(&workspace.session.document().manifest()["tracks"]).len(),
        2
    );
    assert_eq!(master_kinds(&app), [4, 7]);
}

#[test]
fn f1880_palette_adds_an_approved_plugin_to_the_master_bypassed() {
    use ndms_plugins::{PluginDescriptor, PluginId};

    let ctx = Context::default();
    let mut app = master_chain(&ctx);
    let plugin = PluginDescriptor {
        sidechain: None,
        id: PluginId::Vst2(12),
        name: "Synthetic echo".into(),
        vendor: Some("Synthetic Audio".into()),
        category: Some("Delay".into()),
        instrument: false,
        version: 1,
    };
    app.device_editor.palette_catalog_fixture = vec![plugin.clone()];
    open(&mut app, &ctx);
    frame(&mut app, &ctx, vec![egui::Event::Text("+echo vst2".into())]);
    activate_device(&mut app, &ctx, Modifiers::NONE);
    let session = &app.workspace.as_ref().unwrap().session;
    let saved = &session.document().manifest()["master"]["devices"][2];
    assert_eq!(saved["pluginId"], plugin.id.to_string());
    assert_eq!(saved["pluginName"], "Synthetic echo");
    assert_eq!(saved["bypassed"], true);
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
    assert_eq!(actions.len(), 1);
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

#[test]
fn f1880_palette_commands_use_the_live_view_and_project_history() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let search = |app: &mut Desktop, query: &str| {
        open(app, &ctx);
        frame(app, &ctx, vec![egui::Event::Text(query.into())]).0
    };
    let enter = |app: &mut Desktop| frame(app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]).1;
    let dispatch = |app: &mut Desktop, actions: Vec<Action>| {
        assert_eq!(actions.len(), 1);
        for action in actions {
            app.dispatch(action, &ctx);
        }
    };
    let metronome = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["metronomeOn"]
            .as_bool()
            .unwrap_or(false)
    };
    frame(&mut app, &ctx, vec![]);
    let label = |name, shortcut| format!("{name} {}", app.settings.current.label(&ctx, shortcut));
    let undo = label("Undo   ·   Edit", Shortcut::Undo);
    let redo = label("Redo   ·   Edit", Shortcut::Redo);
    let metronome_row = label("Metronome   ·   Transport", Shortcut::Metronome);
    let show_playhead = label("Show playhead   ·   View", Shortcut::ShowPlayhead);
    let nodes = search(&mut app, ">undo");
    assert!(node(&nodes, &undo).is_disabled());
    node(&nodes, "Nothing to undo");
    assert!(enter(&mut app).is_empty());
    assert!(app.palette.is_some());
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);

    let nodes = search(&mut app, ">metronome");
    assert!(!node(&nodes, &metronome_row).is_disabled());
    let stale = enter(&mut app);
    app.dispatch(Action::ToggleMetronome, &ctx);
    dispatch(&mut app, stale);
    assert!(metronome(&app));

    // The metronome is not an undo step (EngineTransport.cpp:203-208), so it keeps its state.
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::SetVolume {
            track,
            value: 0.25,
        }]),
        &ctx,
    );
    let volume = |app: &Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        session.document().manifest()["tracks"][0]["volume"].as_f64()
    };
    for (query, label, clicks, level, notice) in [
        (">undo", &undo, true, None, Some("Undo")),
        (">redo", &redo, true, Some(0.25), Some("Redo")),
        (">metronome", &metronome_row, false, Some(0.25), None),
    ] {
        let nodes = search(&mut app, query);
        assert!(!node(&nodes, label).is_disabled());
        let actions = enter(&mut app);
        dispatch(&mut app, actions);
        assert_eq!((metronome(&app), volume(&app)), (clicks, level));
        // MainWindow.Menu.cs:61-72
        let shown = app.notice.as_ref().map(|notice| notice.message.as_str());
        assert_eq!(shown, notice);
        assert!(app.palette.is_none());
    }
    for (query, label, expected) in [
        (">show session", "Show Session   ·   View", View::Session),
        (">show modular", "Show Modular   ·   View", View::Modular),
        (
            ">show arrangement",
            "Show Arrangement   ·   View",
            View::Arrangement,
        ),
    ] {
        let nodes = search(&mut app, query);
        assert!(!node(&nodes, label).is_disabled());
        let actions = enter(&mut app);
        dispatch(&mut app, actions);
        assert_eq!(app.view, expected);
    }
    let nodes = search(&mut app, ">show playhead");
    assert!(!node(&nodes, &show_playhead).is_disabled());
    let arrangement = &mut app.workspace.as_mut().unwrap().arrangement;
    arrangement.follow = true;
    assert!(!arrangement.piano_should_center());
    let actions = enter(&mut app);
    dispatch(&mut app, actions);
    assert!(
        app.workspace
            .as_mut()
            .unwrap()
            .arrangement
            .piano_should_center()
    );

    app.dispatch(Action::ShowWorkspaceView(View::Session), &ctx);
    let nodes = search(&mut app, ">show playhead");
    assert!(node(&nodes, &show_playhead).is_disabled());
    assert!(enter(&mut app).is_empty());
}

#[test]
fn f1880_palette_settings_commands_open_the_named_pages() {
    for (query, label) in [
        (">settings audio", "Settings: Audio   ·   Settings"),
        (">hotkeys", "Settings: Shortcuts   ·   Settings"),
    ] {
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(query.into())]);
        assert!(!node(&nodes, label).is_disabled());
        let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(actions.len(), 1);
        for action in actions {
            app.dispatch(action, &ctx);
        }
        assert!(app.settings.is_open());
        assert!(app.palette.is_none());
        if query == ">hotkeys" {
            assert!(app.settings.showing_shortcuts());
        } else {
            let (nodes, _) = frame(&mut app, &ctx, vec![]);
            node(&nodes, "Stream arrangement WAVs from disk");
        }
    }
}

#[test]
fn f1880_palette_navigates_return_master_and_tracks_and_remembers_recent() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::CreateTrack {
            kind: ndms_session::TrackKind::Return,
            name: "Hall return".into(),
        }]),
        &ctx,
    );
    let hall = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    app.show_mixer = false;
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("@hall".into())]);
    assert!(!node(&nodes, "Hall return   ·   Return").is_disabled());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(app.workspace.as_ref().unwrap().selected_track(), Some(hall));
    // Picking a return selects it and opens nothing, MainWindow.Palette.cs 228-233.
    assert!(!app.show_mixer);

    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Recent");
    assert!(!node(&nodes, "Hall return   ·   Return").is_disabled());
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("@master".into())]);
    node(&nodes, "Master   ·   Track");
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    let workspace = app.workspace.as_ref().unwrap();
    assert!(workspace.arrangement.master_selected);
    assert!(workspace.selected_track().is_none());

    app.devices_detail_visible = false;
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("@synthetic".into())]);
    node(&nodes, "Synthetic keys   ·   MIDI");
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::COMMAND)]);
    assert_eq!(actions.len(), 1);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(app.devices_detail_visible);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        app.workspace.as_ref().unwrap().session.track_id(0)
    );
}

#[test]
fn f1880_palette_layout_correction_and_tab_filters_use_the_live_search() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    frame(&mut app, &ctx, vec![key(Key::Tab, Modifiers::NONE)]);
    frame(&mut app, &ctx, vec![key(Key::Tab, Modifiers::NONE)]);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("ынтеруешс".into())]);
    node(&nodes, "Keyboard layout · synthetic");
    node(&nodes, "Synthetic keys   ·   MIDI");

    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+кумуки".into())]);
    node(&nodes, "Keyboard layout · reverb");
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label().is_some_and(|text| {
                text.to_lowercase().contains("reverb") && text.ends_with("Audio effect")
            }))
    );
}

#[test]
fn f1880_palette_semantic_search_explains_english_and_russian_matches() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.device_editor.palette_catalog_fixture = vec![ndms_plugins::PluginDescriptor {
        sidechain: None,
        id: ndms_plugins::PluginId::Vst2(12),
        name: "Decapitator".into(),
        vendor: Some("Soundtoys".into()),
        category: None,
        instrument: false,
        version: 1,
    }];
    for (query, label) in [
        (
            "#warm pad",
            "Velvet Pad   ·   Factory preset   ·   warm · pad",
        ),
        (
            "+reverb for vocals",
            "Chamber   ·   Audio effect   ·   reverb · vocals",
        ),
        (
            "+кумуки для вокала",
            "Chamber   ·   Audio effect   ·   reverb · vocals",
        ),
        (
            "#ntgksq pad",
            "Velvet Pad   ·   Factory preset   ·   warm · pad",
        ),
        (
            "+компрессор на барабанах",
            "Compressor   ·   Audio effect   ·   compressor · drums",
        ),
        (
            "+бархатный грязный",
            "Decapitator   ·   Soundtoys · VST2   ·   warm · gritty",
        ),
    ] {
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(query.into())]);
        assert!(!node(&nodes, label).is_disabled());
        if query == "#warm pad" {
            node(&nodes, "Warm Pad   ·   Factory preset");
            activate_device(&mut app, &ctx, Modifiers::NONE);
            let workspace = app.workspace.as_ref().unwrap();
            let track = workspace.selected_track().unwrap();
            assert_eq!(
                ndms_session::preset::state(&workspace.session, track, DeviceKind::Instrument, 0)
                    .name,
                "Warm Pad"
            );
        } else {
            frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
        }
    }
}

#[test]
fn f1880_palette_user_preset_usage_ranks_browser_hits_and_restores_recent() {
    use crate::browser::device_drop::{Request, Source, Target};
    use ndms_session::{Command, DeviceKind, preset};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let temp = tempfile::tempdir().unwrap();
    app.browser.configure(Some(temp.path().into()));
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
    let session = &app.workspace.as_ref().unwrap().session;
    for name in ["Alpha Tiebreak Wide", "Zulu Tiebreak Wide"] {
        assert_eq!(
            app.browser.mcp_save_preset(
                session,
                &ndms_mcp::PresetSave {
                    track,
                    kind: DeviceKind::Audio,
                    index: 0,
                    display_name: name.into(),
                },
                &[]
            ),
            Ok(true)
        );
    }
    let patch = app
        .browser
        .palette_presets()
        .find(|(name, _)| *name == "Zulu Tiebreak Wide")
        .unwrap()
        .1;
    Source::User(patch, "Zulu Tiebreak Wide".into()).queue(
        &ctx,
        session.stamp(),
        Target::track(track),
    );
    let request = Request::take(&ctx).unwrap();
    app.dispatch(Action::BrowserDeviceDrop(request, false), &ctx);
    assert_eq!(audio_kinds(&app), [4, 4]);

    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    assert!(
        !nodes
            .iter()
            .any(|(_, row)| row.label() == Some("Zulu Tiebreak Wide   ·   User preset"))
    );
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#широкий tiebreak".into())],
    );
    node(&nodes, "Zulu Tiebreak Wide   ·   User preset   ·   wide");
    activate_device(&mut app, &ctx, Modifiers::NONE);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        preset::state(session, track, DeviceKind::Audio, 2).name,
        "Zulu Tiebreak Wide"
    );

    app.palette_usage = Usage::default();
    app.dispatch(
        Action::Commands(vec![Command::SetBuiltinDeviceParameters {
            track,
            chain: DeviceKind::Audio,
            device_index: 0,
            values: vec![(0, 0.25)],
        }]),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        preset::capture(session, track, DeviceKind::Audio, 0)
            .unwrap()
            .1[0],
        0.25
    );

    app.browser_visible = true;
    let activate_browser_control = |app: &mut Desktop, label: &str, action| {
        let (nodes, _) = frame(app, &ctx, vec![]);
        let (target, _) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
            .unwrap_or_else(|| panic!("Missing browser control {label}"));
        frame(
            app,
            &ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action,
                target: *target,
                data: None,
            })],
        );
    };
    activate_browser_control(&mut app, "Presets", AccessAction::Click);
    activate_browser_control(&mut app, "Search presets", AccessAction::Focus);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("Zulu Tiebreak".into())],
    );
    assert!(
        nodes
            .iter()
            .any(|(_, row)| { row.label() == Some("Utility") && row.is_expanded() == Some(true) })
    );
    assert!(
        !nodes
            .iter()
            .any(|(_, row)| row.label() == Some("Alpha Tiebreak Wide"))
    );
    activate_browser_control(&mut app, "Zulu Tiebreak Wide", AccessAction::Click);
    activate_browser_control(&mut app, "Apply preset", AccessAction::Click);
    app.browser_visible = false;
    let _ = ctx.run(egui::RawInput::default(), |ctx| app.poll_panels(ctx));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        preset::capture(session, track, DeviceKind::Audio, 0)
            .unwrap()
            .1[0],
        0.0
    );

    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    assert!(!nodes.iter().any(|(_, row)| row.label() == Some("Recent")));
    frame(&mut app, &ctx, vec![egui::Event::Text("#tiebreak".into())]);
    activate_device(&mut app, &ctx, Modifiers::NONE);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        preset::state(session, track, DeviceKind::Audio, 3).name,
        "Zulu Tiebreak Wide"
    );

    let mut storage = Storage::default();
    eframe::App::save(&mut app, &mut storage);
    let next_context = Context::default();
    let mut app = Desktop::initialize_preferences(
        &next_context,
        None,
        crate::settings::Preferences::load(Some(&storage)),
        Some(&storage),
    );
    app.workspace = desktop(&next_context).workspace;
    app.browser.configure(Some(temp.path().into()));
    open(&mut app, &next_context);
    let (nodes, _) = frame(&mut app, &next_context, vec![]);
    node(&nodes, "Recent");
    assert!(!node(&nodes, "Zulu Tiebreak Wide   ·   User preset").is_disabled());

    app.browser = Default::default();
    let (nodes, actions) = frame(
        &mut app,
        &next_context,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(
        !nodes
            .iter()
            .any(|(_, row)| row.label() == Some("Zulu Tiebreak Wide   ·   User preset"))
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::InsertPaletteItem(_)))
    );
}

#[test]
fn f1880_palette_modular_nodes_keep_target_and_are_individually_undoable() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("~macro".into())]);
    node(&nodes, "No matching results");
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);

    app.view = crate::View::Modular;
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("~macro".into())]);
    assert!(!node(&nodes, "Macro   ·   Modular").is_disabled());
    node(&nodes, "→ Synthetic keys · canvas, unconnected");
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::SHIFT)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AddPaletteModulator(..)]
    ));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(app.palette.is_some());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AddPaletteModulator(..)]
    ));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(app.palette.is_none());
    let track = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]
            .clone()
    };
    assert_eq!(
        track(&app)["modulators"],
        json!([{"id":0,"kind":4}, {"id":1,"kind":4}])
    );
    assert!(track(&app)["cvLinks"].is_null());
    frame(&mut app, &ctx, vec![]);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Macro 1"))
    );

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(track(&app)["modulators"], json!([{"id":0,"kind":4}]));
    app.dispatch(Action::Undo, &ctx);
    assert!(track(&app)["modulators"].is_null());
}

#[test]
fn f1880_palette_uses_known_plugin_metadata_and_revalidates_catalog_before_insert() {
    use ndms_plugins::{PluginDescriptor, PluginId};

    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let plugin = PluginDescriptor {
        sidechain: None,
        id: PluginId::Vst2(12),
        name: "Synthetic echo".into(),
        vendor: Some("Synthetic Audio".into()),
        category: Some("Delay".into()),
        instrument: false,
        version: 1,
    };
    app.device_editor.palette_catalog_fixture = vec![plugin.clone()];
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+echo vst2".into())]);
    assert!(!node(&nodes, "Synthetic echo   ·   Synthetic Audio · VST2").is_disabled());

    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(actions.as_slice(), [Action::InsertPaletteItem(_)]));
    app.device_editor.palette_catalog_fixture.clear();
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert!(audio_kinds(&app).is_empty());
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(
        &nodes,
        "The plug-in is no longer available in the approved catalog.",
    );

    app.device_editor.palette_catalog_fixture = vec![plugin.clone()];
    frame(&mut app, &ctx, vec![]);
    activate_device(&mut app, &ctx, Modifiers::NONE);
    let workspace = app.workspace.as_ref().unwrap();
    let saved = &workspace.session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(saved["pluginName"], "Synthetic echo");
    assert_eq!(saved["pluginId"], plugin.id.to_string());
    assert_eq!(saved["bypassed"], true);
    assert!(saved["state"].is_null());
    app.dispatch(Action::Undo, &ctx);
    assert!(audio_kinds(&app).is_empty());
}

#[test]
fn f1880_palette_places_an_unconnected_node_at_the_modular_pointer() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.view = crate::View::Modular;
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let (graph, _) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Track diagram"))
        .expect("Track diagram button");
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: *graph,
            data: None,
        })],
    );
    let point = egui::pos2(620.0, 410.0);
    frame(&mut app, &ctx, vec![egui::Event::PointerMoved(point)]);
    open(&mut app, &ctx);
    frame(&mut app, &ctx, vec![egui::Event::Text("~lfo".into())]);
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AddPaletteModulator(..)]
    ));
    for action in actions {
        app.dispatch(action, &ctx);
    }
    frame(&mut app, &ctx, vec![]);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let bounds = node(&nodes, "LFO 0")
        .bounds()
        .expect("Placed node header bounds");
    assert!(
        ((bounds.x0 + bounds.x1) * 0.5 - f64::from(point.x)).abs() < 2.0,
        "{bounds:?}"
    );
    assert!(
        (bounds.y0 + 60.0 - f64::from(point.y)).abs() < 2.0,
        "{bounds:?}"
    );
}

#[test]
fn f1666_palette_inserts_approved_binary_instruments_bypassed() {
    use ndms_plugins::{PluginDescriptor, PluginId};

    for (id, format) in [
        (PluginId::Vst2(23), "VST2"),
        (PluginId::Vst3([5; 16]), "VST3"),
        ("au:aumu:NDN1:Ndms".parse().unwrap(), "AU"),
    ] {
        let plugin = PluginDescriptor {
            sidechain: None,
            id,
            name: "Synthetic note".into(),
            vendor: Some("Fixture".into()),
            category: Some("Synth".into()),
            instrument: true,
            version: 1,
        };
        if format == "AU" && !cfg!(target_os = "macos") {
            assert!(devices::plugin_entry(&plugin).is_none());
            continue;
        }
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        app.device_editor.palette_catalog_fixture = vec![plugin];
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text(format!("+synthetic note {format}"))],
        );
        assert!(!node(&nodes, &format!("Synthetic note   ·   Fixture · {format}")).is_disabled());
        activate_device(&mut app, &ctx, Modifiers::COMMAND);
        let workspace = app.workspace.as_ref().unwrap();
        let added = workspace
            .session
            .track_index(workspace.selected_track().unwrap())
            .unwrap();
        let saved = &workspace.session.document().manifest()["tracks"][added]["instrument"];
        assert_eq!(saved["pluginId"], id.to_string());
        assert_eq!(saved["bypassed"], true);
        assert!(saved["state"].is_null());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn audio_envelope_palette_and_remapped_shortcut_obey_editor_context_and_undo() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let initial = json!([
        {"beat": 0.0, "value": 0.2, "curve": 0.4},
        {"beat": 1.0, "value": 0.35, "curve": -0.6},
        {"beat": 4.0, "value": 0.8, "curve": 0.0}
    ]);
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm":120},
            "tracks": [
                {"type": 0, "audioClips": [{"sample": "synthetic.wav", "lengthFrames": 96_000,
                    "volumeEnvelope": initial,
                    "panEnvelope": [{"beat": 0.0, "value": 0.5}],
                    "adsr": {"attack": 0.2}}]},
                {"type": 1, "midiClips": [{"startBeat": 0, "lengthBeats": 4,
                    "notes": [{"pitch": 64, "start": 0.0, "length": 1.0}]}]}
            ]
        }))
        .unwrap();
    let mut ws = Workspace::new(doc, &ctx, false);
    ws.assets.waveforms.insert(
        "synthetic.wav".into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.2; 2]; 96_000],
            },
        ))),
    );
    ws.song = crate::song::Song::read(&ws.session, &ws.assets);
    let audio_track = ws.session.track_id(0).unwrap();
    let midi_track = ws.session.track_id(1).unwrap();
    ws.arrangement.selection = Some(crate::arrangement::Selection {
        track: audio_track,
        clip: Some(0),
    });
    app.workspace = Some(ws);
    app.editor_visible = true;
    let chord = egui::KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::R);
    app.settings.current = serde_json::from_value(json!({
        "shortcuts": {"envelope.reverseTime": chord}
    }))
    .unwrap();

    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let envelope = nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Envelope"))
        .unwrap()
        .0;
    let request = |action, target| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data: None,
        })
    };
    frame(&mut app, &ctx, vec![request(AccessAction::Click, envelope)]);

    let result = |nodes: &[(NodeId, Node)], caption: &str| {
        nodes
            .iter()
            .find(|(_, node)| node.label().is_some_and(|label| label.starts_with(caption)))
            .map(|(_, node)| node.is_disabled())
            .unwrap_or_else(|| {
                panic!(
                    "Missing {caption}: {:?}",
                    nodes
                        .iter()
                        .filter_map(|(_, node)| node.label())
                        .collect::<Vec<_>>()
                )
            })
    };
    let select = "Select all envelope points   ·   Audio envelope";
    let reverse = "Reverse envelope time   ·   Audio envelope";
    let search = |app: &mut Desktop, text: &str| {
        open(app, &ctx);
        frame(app, &ctx, vec![egui::Event::Text(text.into())]).0
    };
    assert!(result(
        &search(&mut app, "> reverse envelope time"),
        reverse
    ));
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(!result(
        &search(&mut app, "> select all envelope points"),
        select
    ));
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AudioEnvelopeCommand(_, EnvelopeCommand::SelectAll)]
    ));
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    let (_, actions) = frame(&mut app, &ctx, vec![]);
    assert!(actions.is_empty());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let (_, actions) = frame(
        &mut app,
        &ctx,
        vec![key(chord.logical_key, chord.modifiers | Modifiers::SHIFT)],
    );
    assert!(actions.is_empty());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let (nodes, actions) = frame(
        &mut app,
        &ctx,
        vec![key(chord.logical_key, chord.modifiers)],
    );
    assert!(
        matches!(actions.as_slice(), [Action::PanelCommands(_, edits)] if edits.len() == 1),
        "{:?}",
        nodes
            .iter()
            .filter_map(|(_, n)| n.label())
            .collect::<Vec<_>>()
    );
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    let manifest = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone()
    };
    assert_eq!(
        manifest(&app)["tracks"][0]["audioClips"][0]["volumeEnvelope"][0],
        json!({"beat":0.0,"value":0.8,"curve":0.6})
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        manifest(&app)["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        initial
    );
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let reset = "Reset all envelopes of the clip   ·   Audio envelope";
    frame(&mut app, &ctx, vec![]);
    assert!(
        !node(
            &search(&mut app, "> reset all envelopes of the clip"),
            reset
        )
        .is_disabled()
    );
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    let (_, actions) = frame(&mut app, &ctx, vec![]);
    assert!(matches!(actions.as_slice(), [Action::PanelCommands(_, edits)] if edits.len() == 3));
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    let cleared = manifest(&app);
    let clip = &cleared["tracks"][0]["audioClips"][0];
    assert!(
        ["volumeEnvelope", "panEnvelope", "adsr"]
            .iter()
            .all(|field| clip[*field].is_null())
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        manifest(&app)["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        initial
    );
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let shapes = "Insert envelope shape…   ·   Audio envelope";
    frame(&mut app, &ctx, vec![]);
    assert!(!result(
        &search(&mut app, "> insert envelope shape"),
        shapes
    ));
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AudioEnvelopeCommand(
            _,
            EnvelopeCommand::InsertShape
        )]
    ));
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    frame(&mut app, &ctx, vec![]);
    let (nodes, actions) = frame(&mut app, &ctx, vec![]);
    assert!(actions.is_empty());
    node(&nodes, "Insert shape");
    let waveform = nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Audio clip envelope"))
        .unwrap()
        .0;
    let (nodes, actions) = frame(&mut app, &ctx, vec![request(AccessAction::Focus, waveform)]);
    assert!(actions.is_empty());
    node(&nodes, "Insert shape");
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let cleanup = "Clean up envelope…   ·   Audio envelope";
    assert!(!result(&search(&mut app, "> clean up envelope"), cleanup));
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(
        actions.as_slice(),
        [Action::AudioEnvelopeCommand(_, EnvelopeCommand::CleanUp)]
    ));
    actions
        .into_iter()
        .for_each(|action| app.dispatch(action, &ctx));
    frame(&mut app, &ctx, vec![]);
    let (nodes, actions) = frame(&mut app, &ctx, vec![]);
    assert!(actions.is_empty());
    node(&nodes, "Apply clean up");

    app.workspace.as_mut().unwrap().arrangement.selection = Some(crate::arrangement::Selection {
        track: midi_track,
        clip: Some(0),
    });
    let (_, actions) = frame(
        &mut app,
        &ctx,
        vec![key(chord.logical_key, chord.modifiers)],
    );
    assert!(actions.is_empty());
    assert!(result(
        &search(&mut app, "> reverse envelope time"),
        reverse
    ));
}

#[test]
fn f1880_palette_pages_through_results_and_stops_at_the_list_ends() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    frame(&mut app, &ctx, vec![egui::Event::Text("+".into())]);
    let mut step = |key_code| {
        let (_, actions) = frame(&mut app, &ctx, vec![key(key_code, Modifiers::NONE)]);
        assert!(actions.is_empty());
        app.palette.as_ref().unwrap().index
    };
    assert_eq!(step(Key::PageDown), 10);
    assert_eq!(step(Key::PageUp), 0);
    let last = step(Key::End);
    assert!(last > 10);
    assert_eq!(step(Key::PageDown), last);
    assert_eq!(step(Key::Home), 0);
    assert_eq!(step(Key::PageUp), 0);
}

#[test]
fn f0100_palette_finds_the_save_version_command_and_checks_history_settings() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let label = format!(
        "Save version with note…   ·   File {}",
        app.settings
            .current
            .label(&ctx, Shortcut::SaveVersionWithNote)
    );
    for enabled in [false, true] {
        app.settings.current.record_version_history = enabled;
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text(">file.saveVersion".into())],
        );
        assert_eq!(node(&nodes, &label).is_disabled(), !enabled);
        let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
        if enabled {
            assert_eq!(actions.len(), 1);
            for action in actions {
                app.dispatch(action, &ctx);
            }
            assert!(matches!(app.modal, Some(crate::Modal::VersionNote { .. })));
        } else {
            assert!(actions.is_empty());
            frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
            assert!(app.modal.is_none());
        }
    }
}

// Nota.App/Scripting/UserToolForm.cs 153-156 and 190-201.
#[test]
fn f2320_a_tool_form_names_its_fields_and_moves_numbers_into_their_range() {
    for (name, label) in [
        ("keepDownbeats", "Keep downbeats"),
        ("keep_downbeats", "Keep downbeats"),
        ("bpm", "Bpm"),
        ("trackID", "Track id"),
        ("_wet__mix_", "Wet mix"),
    ] {
        assert_eq!(parameter_label(name), label);
    }
    for (parameter, typed, value) in [
        (json!({"type":"int","max":200}), "400", Ok(json!(200))),
        (json!({"type":"int","min":10}), "-3", Ok(json!(10))),
        (json!({"type":"int"}), "4.5", Ok(json!(4))),
        (json!({"type":"int"}), "5.5", Ok(json!(6))),
        (json!({"type":"number","min":0.5}), "0.25", Ok(json!(0.5))),
        (json!({"type":"number","min":0.5}), "0.75", Ok(json!(0.75))),
        (json!({"type":"number"}), "wide", Err("enter a number")),
    ] {
        let parameter: ToolParameter = serde_json::from_value(parameter).unwrap();
        let value = value.map(Some);
        assert_eq!(Field::Number(typed.into()).value(&parameter), value);
    }
}
