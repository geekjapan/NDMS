// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, NodeId};
use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};
use ndms_project::ProjectDocument;

struct TransportUi {
    app: Desktop,
    ctx: Context,
    width: f32,
    height: f32,
}

impl TransportUi {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(document, &ctx);
        Self {
            app,
            ctx,
            width: 940.0,
            height: 620.0,
        }
    }

    fn frame(&mut self, time: f64, events: Vec<Event>) -> FullOutput {
        let mut input = RawInput {
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(self.width, self.height),
            )),
            events,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        self.ctx.run(input, |ctx| {
            let mut deferred = Vec::new();
            self.app.shortcuts(ctx, &mut deferred);
            let mut actions = Vec::new();
            self.app.transport(ctx, &mut actions);
            self.app.typing_input(ctx);
            assert!(
                !deferred
                    .iter()
                    .any(|action| matches!(action, Action::PlayStop))
            );
            for action in actions.into_iter().chain(deferred) {
                self.app.dispatch(action, ctx);
            }
        })
    }

    fn bpm(&self) -> f64 {
        self.app.workspace.as_ref().unwrap().song.base_bpm
    }
}

fn tap_control(output: &FullOutput) -> (NodeId, Rect) {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let (id, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Tap tempo"))
        .unwrap();
    let rect = node.bounds().unwrap();
    (
        *id,
        Rect::from_min_max(
            pos2(rect.x0 as f32, rect.y0 as f32),
            pos2(rect.x1 as f32, rect.y1 as f32),
        ),
    )
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(ui: &mut TransportUi, time: f64, pos: Pos2) -> FullOutput {
    ui.frame(time, vec![Event::PointerMoved(pos), pointer(pos, true)]);
    ui.frame(time + 0.01, vec![pointer(pos, false)])
}

fn bounds(output: &FullOutput, label: &str) -> Option<Rect> {
    output
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find_map(|(_, node)| {
            let rect = node.bounds()?;
            (node.label().or(node.value()) == Some(label)).then(|| {
                Rect::from_min_max(
                    pos2(rect.x0 as f32, rect.y0 as f32),
                    pos2(rect.x1 as f32, rect.y1 as f32),
                )
            })
        })
}

fn key(key: Key, pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

fn lit_dots(output: &FullOutput, tap: Rect) -> usize {
    output.shapes.iter().filter(|shape| {
        matches!(&shape.shape, Shape::Circle(dot) if dot.fill == color(AMBER) && tap.contains(dot.center))
    }).count()
}

#[test]
fn f0140_tap_tempo_uses_press_time_and_keeps_the_playhead_time_and_undo_history() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    ui.app.dispatch(Action::Seek(7.25), &ui.ctx);
    ui.app.playback.playing = true;
    let initial = ui.frame(0.0, vec![]);
    let (_, tap) = tap_control(&initial);
    let pos = tap.center();
    assert_eq!(lit_dots(&initial, tap), 0);

    ui.frame(0.1, vec![Event::PointerMoved(pos), pointer(pos, true)]);
    assert_eq!(ui.bpm(), 120.0);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
    assert_eq!(lit_dots(&ui.frame(0.4, vec![pointer(pos, false)]), tap), 1);
    ui.frame(0.7, vec![pointer(pos, true)]);
    assert_eq!(ui.bpm(), 100.0);
    let second = ui.frame(0.71, vec![pointer(pos, false)]);
    assert_eq!(lit_dots(&second, tap), 2);
    let tree = second.platform_output.accesskit_update.unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some("Tempo in BPM") && node.numeric_value() == Some(100.0)
    }));
    ui.frame(0.72, vec![pointer(pos, true), pointer(pos, false)]);
    assert_eq!(lit_dots(&ui.frame(0.73, vec![]), tap), 2);

    for (time, expected_dots) in [(1.3, 3), (1.9, 4), (2.5, 1)] {
        ui.frame(time, vec![pointer(pos, true), pointer(pos, false)]);
        assert_eq!(lit_dots(&ui.frame(time + 0.01, vec![]), tap), expected_dots);
        assert_eq!(ui.bpm(), 100.0);
    }
    assert!(ui.app.playback.playing);
    // The playhead keeps its time, and Undo brings its beat back: reference Transport.h 47-59.
    assert!((ui.app.playback.beat - 7.25 * 100.0 / 120.0).abs() < 1e-9);

    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!((ui.app.playback.beat - 7.25).abs() < 1e-9);
    assert_eq!(ui.bpm(), 120.0);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.bpm(), 100.0);
    assert_eq!(lit_dots(&ui.frame(5.5, vec![]), tap), 0);
    ui.frame(5.6, vec![pointer(pos, true), pointer(pos, false)]);
    assert_eq!(ui.bpm(), 100.0);
    assert_eq!(lit_dots(&ui.frame(5.61, vec![]), tap), 1);
}

#[test]
fn f0140_tap_tempo_accepts_focused_keys_and_accessibility_but_ignores_repeats_and_modals() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"]["automation"] = serde_json::json!([
        {"target": 6, "points": [{"beat": 0, "value": 140}]}
    ]);
    let mut ui = TransportUi::new(document.with_manifest(manifest).unwrap());
    let initial = ui.frame(0.0, vec![]);
    let (tap, rect) = tap_control(&initial);
    assert!(ui.app.workspace.as_ref().unwrap().song.automated_tempo);
    for n in 1..=20 {
        let output = ui.frame(
            f64::from(n) / 100.0,
            vec![key(Key::Tab, true, false), key(Key::Tab, false, false)],
        );
        if output.platform_output.accesskit_update.unwrap().focus == tap {
            break;
        }
    }
    assert!(project_control_focused(&ui.ctx));

    ui.frame(0.3, vec![key(Key::Space, true, false)]);
    assert_eq!(ui.bpm(), 120.0);
    ui.frame(0.5, vec![key(Key::Space, true, true)]);
    assert_eq!(ui.bpm(), 120.0);
    ui.frame(0.51, vec![key(Key::Space, false, false)]);
    ui.frame(
        0.9,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: tap,
            data: None,
        })],
    );
    assert_eq!(ui.bpm(), 100.0);
    let workspace = ui.app.workspace.as_ref().unwrap();
    assert!(!workspace.song.automated_tempo);
    assert_eq!(workspace.song.tempo.bpm_at(0.0), 100.0);

    let pos = rect.center();
    ui.app.modal = Some(Modal::Recovery);
    ui.frame(
        1.7,
        vec![
            Event::PointerMoved(pos),
            pointer(pos, true),
            pointer(pos, false),
        ],
    );
    ui.app.dispatch(Action::TapTempo(1.8), &ui.ctx);
    ui.app.modal = None;
    assert_eq!(ui.bpm(), 100.0);
    assert_eq!(lit_dots(&ui.frame(1.9, vec![]), rect), 2);
}

#[test]
fn f0140_tap_tempo_discards_gaps_older_than_the_last_eight() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    let pos = tap_control(&ui.frame(0.0, vec![])).1.center();
    for time in [0.1, 0.7, 1.2, 1.7, 2.2, 2.7, 3.2, 3.7, 4.2] {
        ui.frame(
            time,
            vec![
                Event::PointerMoved(pos),
                pointer(pos, true),
                pointer(pos, false),
            ],
        );
    }
    assert_eq!(ui.bpm(), 117.0);
    ui.frame(4.6, vec![pointer(pos, true), pointer(pos, false)]);
    assert_eq!(ui.bpm(), 123.0);
    ui.frame(5.15, vec![pointer(pos, true), pointer(pos, false)]);
    assert_eq!(ui.bpm(), 122.0);
}

#[test]
fn f0140_tap_controls_keep_a_running_take_and_set_its_tempo_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"recordInput":-1}]
        }))
        .unwrap();
    let mut ui = TransportUi::new(document);
    ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(tmp.path()));
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    ui.app.playback.connect_recording_test_clock(session);
    ui.app.dispatch(
        Action::Recording(crate::record::RecordingAction::Start),
        &ui.ctx,
    );
    assert!(ui.app.recording.capturing());

    let press = |ui: &mut TransportUi, time, pos| {
        ui.frame(time, vec![Event::PointerMoved(pos), pointer(pos, true)]);
        ui.app.recording_tick(&ui.ctx);
        ui.frame(time + 0.01, vec![pointer(pos, false)])
    };
    let chip = tap_control(&ui.frame(0.0, vec![])).1;
    press(&mut ui, 0.1, chip.center());
    let output = press(&mut ui, 0.6, chip.center());
    assert_eq!(lit_dots(&output, chip), 2);

    ui.width = 470.0;
    ui.frame(0.7, vec![]);
    let output = ui.frame(0.8, vec![]);
    let menu = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("More transport controls"))
        .and_then(|(_, node)| node.bounds())
        .unwrap();
    let menu = pos2(
        (menu.x0 + menu.x1) as f32 / 2.0,
        (menu.y0 + menu.y1) as f32 / 2.0,
    );
    press(&mut ui, 0.9, menu);
    let entry = tap_control(&ui.frame(0.95, vec![])).1;
    press(&mut ui, 1.0, entry.center());
    press(&mut ui, 1.4, entry.center());
    let output = ui.frame(1.5, vec![]);
    assert_eq!(lit_dots(&output, tap_control(&output).1), 4);
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "Tap tempo · 138 BPM"
    );

    assert!(ui.app.recording.capturing());
    // Nota EngineRecordingMidi.cpp 402-407: tapping during a running Arrangement take writes a
    // step to the master Tempo lane rather than changing base_bpm.
    let beat = ui.app.playback.beat;
    let map = ui
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .playback_tempo()
        .unwrap();
    assert!(map.has_tempo_lane());
    assert_eq!(map.clock_bpm(beat), 138.0);
    assert_ne!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
    ui.app.dispatch(Action::Stop, &ui.ctx);
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while ui.app.recording.capturing() {
        ui.app.recording_tick(&ui.ctx);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let after = ui
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .playback_tempo()
        .unwrap();
    assert!(after.has_tempo_lane());
    assert_eq!(after.clock_bpm(beat), 138.0);
}

/// Nota ea4778c2 edits the project while it records (MainWindow.Commands.cs 52-74).
#[test]
fn a_running_take_opens_the_project_controls_and_keeps_the_clock_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"recordInput":-1}]
        }))
        .unwrap();
    let mut ui = TransportUi::new(document);
    ui.width = 1_800.0;
    ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(tmp.path()));
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app.playback.connect_recording_test_clock(session);
    ui.app.dispatch(
        Action::Recording(crate::record::RecordingAction::Start),
        &ui.ctx,
    );
    assert!(ui.app.recording.capturing());
    assert!(!ui.app.panels_blocked());
    assert!(ui.app.device_editing_blocked());

    ui.frame(0.0, vec![]);
    let output = ui.frame(0.1, vec![]);
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    let control = |label: &str| {
        nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| {
                let labels = nodes.iter().filter_map(|(_, node)| node.label());
                panic!("{label}: {:?}", labels.collect::<Vec<_>>())
            })
            .1
            .clone()
    };
    assert!(!control("Click").is_disabled());
    assert!(control("Metronome settings").is_disabled());
    assert!(control("Playhead beat").is_disabled());

    let rect = control("Click").bounds().unwrap();
    let click = pos2(
        (rect.x0 + rect.x1) as f32 / 2.0,
        (rect.y0 + rect.y1) as f32 / 2.0,
    );
    ui.frame(0.2, vec![Event::PointerMoved(click), pointer(click, true)]);
    ui.frame(0.3, vec![pointer(click, false)]);
    let manifest = ui.app.workspace.as_ref().unwrap().session.document();
    assert_eq!(manifest.manifest()["transport"]["metronomeOn"], true);
    ui.app.recording_tick(&ui.ctx);
    assert!(ui.app.recording.capturing());
}

#[test]
fn the_tempo_field_changes_a_running_take_at_once_unless_the_take_holds_its_tempo() {
    for held in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "transport":{"bpm":120,"loopOn":held,"loopStart":0,"loopEnd":64},
                "tracks":[{"type":0,"armed":true,"recordInput":-1}]
            }))
            .unwrap();
        let mut ui = TransportUi::new(document);
        ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(tmp.path()));
        let session = &ui.app.workspace.as_ref().unwrap().session;
        ui.app.playback.connect_recording_test_clock(session);
        ui.app.dispatch(
            Action::Recording(crate::record::RecordingAction::Start),
            &ui.ctx,
        );
        assert!(ui.app.recording.capturing());
        // The take opens on the first callback.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while (ui.app.playback.input_clock()).is_none_or(|(_, frame)| frame < 4_800) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        ui.app.recording_tick(&ui.ctx);

        let output = ui.frame(0.0, vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let (_, field) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Tempo in BPM"))
            .unwrap();
        assert_eq!(field.is_disabled(), held);
        let rect = field.bounds().unwrap();
        let from = pos2(
            (rect.x0 + rect.x1) as f32 / 2.0,
            (rect.y0 + rect.y1) as f32 / 2.0,
        );
        let to = from - vec2(0.0, 40.0);
        ui.frame(0.1, vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(0.2, vec![Event::PointerMoved(to)]);
        ui.app.recording_tick(&ui.ctx);
        ui.frame(0.3, vec![pointer(to, false)]);
        ui.app.recording_tick(&ui.ctx);
        assert!(ui.app.recording.capturing());
        let beat = ui.app.playback.beat;
        let map = ui
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .playback_tempo()
            .unwrap();
        assert_eq!(map.has_tempo_lane(), !held);
        let bpm = map.clock_bpm(beat);
        assert_eq!(bpm > 120.0, !held, "{bpm} BPM");

        ui.app.dispatch(Action::Stop, &ui.ctx);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while ui.app.recording.capturing() {
            ui.app.recording_tick(&ui.ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let after = ui
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .playback_tempo()
            .unwrap()
            .clock_bpm(beat);
        assert_eq!(after, bpm);
    }
}

#[test]
fn f2090_transport_menu_scale_applies_and_round_trips_the_appearance_preference() {
    fn node(output: &FullOutput, label: &str) -> (NodeId, Rect) {
        let (id, node) = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
            .unwrap_or_else(|| panic!("Missing control {label}"));
        let rect = node.bounds().unwrap();
        (
            *id,
            Rect::from_min_max(
                pos2(rect.x0 as f32, rect.y0 as f32),
                pos2(rect.x1 as f32, rect.y1 as f32),
            ),
        )
    }

    fn activate(id: NodeId) -> Vec<Event> {
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: id,
            data: None,
        })]
    }

    for width in [420.0, 2200.0] {
        let mut ui = TransportUi::new(ProjectDocument::new());
        ui.width = width;
        let output = ui.frame(0.0, vec![]);
        let (_, bounds) = node(&output, "More transport controls");
        assert!(bounds.right() <= width && bounds.left() > width - 60.0);
        let quick = bounds.center();
        ui.frame(0.1, vec![Event::PointerMoved(quick), pointer(quick, true)]);
        ui.frame(0.2, vec![pointer(quick, false)]);
        let output = ui.frame(0.3, vec![]);
        let (entry, _) = node(&output, "Interface scale 100%");
        ui.frame(0.4, activate(entry));
        let output = ui.frame(0.5, vec![]);
        for scale in SCALES {
            node(&output, &format!("{scale}%"));
        }
        let (scale, _) = node(&output, "150%");
        ui.frame(0.6, activate(scale));
        ui.frame(0.7, vec![]);
        assert_eq!(ui.ctx.zoom_factor(), 1.5);
        assert_eq!(ui.app.settings.preview().appearance.scale, 150);
        let encoded = serde_json::to_value(&ui.app.settings.current).unwrap();
        let reopened: Preferences = serde_json::from_value(encoded).unwrap();
        assert_eq!(reopened.appearance.scale, 150);
    }
}

#[test]
fn f1952_transport_overflow_fits_and_executes_shed_controls() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    ui.ctx.data_mut(|data| {
        data.insert_temp(egui::Id::new("app-menu-test-platform"), true);
    });
    let open = "More transport controls";
    for width in [420.0, 470.0, 655.0, 940.0, 2200.0] {
        ui.width = width;
        ui.frame(f64::from(width), vec![]);
        let output = ui.frame(f64::from(width) + 0.1, vec![]);
        for label in [
            open,
            "Stop",
            "Switch between bars and time",
            "Tempo in BPM",
            "Click",
        ] {
            let rect = bounds(&output, label).unwrap_or_else(|| panic!("{width}: missing {label}"));
            assert!(
                rect.left() >= 0.0 && rect.right() <= width && rect.bottom() <= 86.0,
                "{width}: clipped {label} {rect:?}"
            );
        }
        assert_eq!(bounds(&output, "Tap tempo").is_some(), width >= 940.0);
    }

    ui.width = 470.0;
    ui.frame(2201.0, vec![]);
    let output = ui.frame(2201.1, vec![]);
    click(&mut ui, 2201.2, bounds(&output, open).unwrap().center());
    let output = ui.frame(2201.3, vec![]);
    let tap = bounds(&output, "Tap tempo").unwrap().center();
    click(&mut ui, 2201.4, tap);
    click(&mut ui, 2202.0, tap);
    assert_eq!(ui.bpm(), 100.0);
    assert!(egui::Popup::is_any_open(&ui.ctx));

    let output = ui.frame(2202.1, vec![]);
    let meter = bounds(&output, "Time signature · 4/4").unwrap().center();
    click(&mut ui, 2202.2, meter);
    let output = ui.frame(2202.3, vec![]);
    let three = bounds(&output, "3/4").unwrap().center();
    click(&mut ui, 2202.4, three);
    let workspace = ui.app.workspace.as_ref().unwrap();
    assert_eq!(workspace.song.meter.at_beat(0.0).marker.numerator, 3);
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let workspace = ui.app.workspace.as_ref().unwrap();
    assert_eq!(workspace.song.meter.at_beat(0.0).marker.numerator, 4);

    let output = ui.frame(2202.5, vec![]);
    click(&mut ui, 2202.6, bounds(&output, open).unwrap().center());
    let output = ui.frame(2202.7, vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    let (master, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some("Master") && node.supports_action(AccessAction::SetValue)
        })
        .expect("accessible Master fader");
    ui.frame(
        2202.8,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: *master,
            data: Some(egui::accesskit::ActionData::NumericValue(0.5)),
        })],
    );
    let master = |ui: &TransportUi| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["masterVolume"]
            .as_f64()
            .unwrap_or(1.0)
    };
    assert_eq!(master(&ui), 0.5);
    assert!(egui::Popup::is_any_open(&ui.ctx));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(master(&ui), 1.0);

    ui.app.browser_visible = false;
    let output = ui.frame(2202.9, vec![]);
    click(
        &mut ui,
        2203.0,
        bounds(&output, "MIDI Learn").unwrap().center(),
    );
    assert!(ui.app.browser_visible);
    assert!(!egui::Popup::is_any_open(&ui.ctx));

    ui.width = 2200.0;
    ui.frame(2203.1, vec![]);
    let output = ui.frame(2203.2, vec![]);
    click(&mut ui, 2203.3, bounds(&output, open).unwrap().center());
    let output = ui.frame(2203.4, vec![]);
    assert!(bounds(&output, "Time signature · 4/4").is_none());
    assert!(bounds(&output, "Interface scale 100%").is_some());
}

/// `MainWindow.axaml.cs` 971: one fader for the bar and the menu, applied on every change.
#[test]
fn f1952_the_master_faders_of_the_bar_and_the_menu_are_heard_while_they_are_dragged() {
    for (width, name) in [(2600.0, "Master volume"), (470.0, "Master")] {
        let mut ui = TransportUi::new(ProjectDocument::new());
        // The menu must fit, so that the pointer reaches its last rows.
        (ui.width, ui.height) = (width, 1600.0);
        ui.frame(1.0, vec![]);
        let slider = |output: &FullOutput, name: &str| {
            let tree = output.platform_output.accesskit_update.as_ref().unwrap();
            let node = tree.nodes.iter().find(|(_, node)| {
                node.label() == Some(name)
                    && (name.starts_with("More") || node.supports_action(AccessAction::SetValue))
            });
            node.and_then(|(_, node)| node.bounds()).map(|rect| {
                Rect::from_min_max(
                    pos2(rect.x0 as f32, rect.y0 as f32),
                    pos2(rect.x1 as f32, rect.y1 as f32),
                )
            })
        };
        let output = ui.frame(1.1, vec![]);
        if name == "Master" {
            let more = slider(&output, "More transport controls").expect("the ⋯ menu");
            let at = more.center();
            ui.frame(1.2, vec![Event::PointerMoved(at), pointer(at, true)]);
            ui.frame(1.21, vec![pointer(at, false)]);
            ui.frame(1.3, vec![]);
        }
        let output = ui.frame(1.4, vec![]);
        let rail = slider(&output, name).unwrap_or_else(|| panic!("{name}"));
        let at = |part: f32| pos2(rail.left() + part * rail.width(), rail.center().y);
        let stamp = |ui: &TransportUi| ui.app.workspace.as_ref().unwrap().session.stamp();
        let before = stamp(&ui);
        let held =
            |ui: &TransportUi| crate::mixer::map_mix_previews(&ui.ctx, before).collect::<Vec<_>>();
        let touches = |ui: &TransportUi| {
            ui.ctx
                .data_mut(|data| {
                    data.remove_temp::<Vec<(ndms_session::Stamp, Command, bool)>>(egui::Id::new(
                        "ndms-automation-record-touches",
                    ))
                })
                .unwrap_or_default()
        };
        let _ = touches(&ui);
        ui.frame(
            2.0,
            vec![Event::PointerMoved(at(0.6)), pointer(at(0.6), true)],
        );
        let mut volumes = Vec::new();
        for (step, part) in [0.4, 0.2].into_iter().enumerate() {
            ui.frame(2.1 + step as f64 * 0.1, vec![Event::PointerMoved(at(part))]);
            let [(ndms_remote::Fader::MasterVolume, volume)] = held(&ui)[..] else {
                panic!("{name}: the output does not follow the fader");
            };
            let recorded = touches(&ui);
            assert!(
                recorded.iter().any(|(s, command, released)| {
                    *s == before
                        && !released
                        && matches!(command, &Command::SetMasterVolume { volume: v } if v == volume)
                }),
                "{name}: automation write does not see the drag ({recorded:?})"
            );
            volumes.push(volume);
        }
        assert!(
            volumes[0] > volumes[1] && volumes[1] < 1.,
            "{name} {volumes:?}"
        );
        assert_eq!(stamp(&ui), before, "{name}: saved before the release");
        ui.frame(2.4, vec![pointer(at(0.2), false)]);
        let released = touches(&ui);
        assert!(
            released.iter().any(|(s, command, done)| {
                *s == before
                    && *done
                    && matches!(command, &Command::SetMasterVolume { volume: v } if v == volumes[1])
            }),
            "{name}: automation write does not see the release ({released:?})"
        );
        assert!(held(&ui).is_empty(), "{name}");
        assert_eq!(stamp(&ui).revision, before.revision + 1, "{name}");
        let session = &ui.app.workspace.as_ref().unwrap().session;
        let saved = &session.document().manifest()["transport"]["masterVolume"];
        assert_eq!(saved.as_f64(), Some(volumes[1]), "{name}");
    }
}

#[test]
fn f1952_master_fader_keeps_fine_volume_and_cancels_on_escape() {
    let fine = 0.7079457843841379_f64;
    let doc = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "transport": { "masterVolume": fine },
            "tracks": [{ "type": 0, "name": "Track 1" }]
        }))
        .unwrap();
    let mut ui = TransportUi::new(doc);
    (ui.width, ui.height) = (2600.0, 1600.0);
    let stamp = |ui: &TransportUi| ui.app.workspace.as_ref().unwrap().session.stamp();
    let saved = |ui: &TransportUi| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["masterVolume"]
            .as_f64()
    };
    let initial = stamp(&ui);
    for t in [1.0, 1.1, 1.2] {
        ui.frame(t, vec![]);
    }
    assert_eq!(stamp(&ui), initial, "drawing must not round fine volume");
    assert_eq!(saved(&ui), Some(fine));

    // Undoing back to a fine volume must stay undone and keep redo available.
    ui.app.dispatch(
        Action::PanelCommands(initial, vec![Command::SetMasterVolume { volume: 0.5 }]),
        &ui.ctx,
    );
    ui.frame(1.3, vec![]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let after_undo = stamp(&ui);
    for t in [1.4, 1.5] {
        ui.frame(t, vec![]);
    }
    assert_eq!(stamp(&ui), after_undo);
    assert_eq!(saved(&ui), Some(fine));
    assert!(ui.app.workspace.as_ref().unwrap().session.can_redo());

    // Pressing Escape while dragging cancels without saving.
    let output = ui.frame(1.6, vec![]);
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let rail = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some("Master volume") && node.supports_action(AccessAction::SetValue)
        })
        .and_then(|(_, node)| node.bounds())
        .map(|rect| {
            Rect::from_min_max(
                pos2(rect.x0 as f32, rect.y0 as f32),
                pos2(rect.x1 as f32, rect.y1 as f32),
            )
        })
        .expect("bar master slider");
    let at = |part: f32| pos2(rail.left() + part * rail.width(), rail.center().y);
    ui.frame(
        2.0,
        vec![Event::PointerMoved(at(0.5)), pointer(at(0.5), true)],
    );
    ui.frame(2.1, vec![Event::PointerMoved(at(0.2))]);
    ui.frame(2.2, vec![key(Key::Escape, true, false)]);
    ui.frame(
        2.3,
        vec![key(Key::Escape, false, false), pointer(at(0.2), false)],
    );
    assert_eq!(stamp(&ui), after_undo, "Escape must not save the drag");
    assert_eq!(saved(&ui), Some(fine));
}

/// `MainWindow.TransportOverflow.cs` 148, 173, 189 and 276.
#[test]
fn f1952_the_menu_shows_the_values_and_the_keys_of_its_entries() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    (ui.width, ui.height) = (470.0, 1600.0);
    ui.frame(1.0, vec![]);
    let output = ui.frame(1.1, vec![]);
    let more = bounds(&output, "More transport controls").unwrap();
    click(&mut ui, 1.2, more.center());
    ui.frame(1.3, vec![]);
    let output = ui.frame(1.4, vec![]);
    let row = |entry: &str| {
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text(), text.visual_bounding_rect())),
            _ => None,
        });
        let texts: Vec<_> = texts.collect();
        let (_, at) = texts
            .iter()
            .find(|(text, _)| text.starts_with(entry))
            .unwrap_or_else(|| panic!("{entry}"));
        let line = texts.iter().filter(|(_, rect)| {
            (rect.center().y - at.center().y).abs() < 6.0 && rect.left() >= at.left()
        });
        line.map(|(text, _)| (*text).to_owned()).collect::<Vec<_>>()
    };
    assert!(row("Grid")[0].starts_with("Grid · Auto · 1/"));
    assert!(row("Tap tempo").contains(&"120 BPM".to_owned()));
    for (entry, shortcut) in [
        ("Loop ", Shortcut::Loop),
        ("Follow", Shortcut::Follow),
        ("Snap to grid", Shortcut::GridSnap),
        ("Automation", Shortcut::AutomationMode),
        ("Mixer", Shortcut::ShowMixer),
        ("MIDI Learn", Shortcut::MidiLearn),
    ] {
        let keys = ui.app.settings.current.label(&ui.ctx, shortcut);
        // CommandCatalog.cs 90 and 96: these two have no key until the user sets one.
        let unset = matches!(shortcut, Shortcut::Follow | Shortcut::MidiLearn);
        assert_eq!(keys.is_empty(), unset, "{entry}");
        assert!(
            unset || row(entry).contains(&keys),
            "{entry}: {:?}",
            row(entry)
        );
        // A screen reader hears the name of the entry alone.
        let name = entry.trim_end();
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let names = tree.nodes.iter().filter_map(|(_, node)| node.label());
        let names: Vec<_> = names.filter(|label| label.contains(name)).collect();
        assert!(
            names.contains(&name) || name == "Loop",
            "{entry}: {names:?}"
        );
    }
}

#[test]
fn f1952_transport_menu_matches_the_hidden_controls_in_bar_order() {
    const PARTS: &[(&str, &str)] = &[
        ("Loop ", "Loop "),
        ("MIDI loop recording mode", "MIDI loop recording mode"),
        ("Tap tempo", "Tap tempo"),
        ("Undo", "Undo"),
        ("Redo", "Redo"),
        ("Time signature numerator", "Time signature ·"),
        ("Project key", "Project key"),
        ("Grid", "Grid"),
        ("Follow", "Follow"),
        ("Snap to grid", "Snap to grid"),
        ("Automation", "Automation"),
        ("Mixer", "Mixer"),
        ("MIDI Learn", "MIDI Learn"),
        ("Remote Control…", "Remote Control…"),
        ("DSP monitor", "DSP monitor"),
        ("Master volume", "Master"),
        ("Automation Record", "Automation Record"),
        ("Playhead beat", "Playhead beat"),
        ("Inspector", "Inspector"),
    ];
    fn control(output: &FullOutput, name: &str) -> Option<(NodeId, Rect)> {
        output
            .platform_output
            .accesskit_update
            .as_ref()?
            .nodes
            .iter()
            .find_map(|(id, node)| {
                let label = node.label()?;
                let matches = if name == "Automation" {
                    label == name
                } else {
                    label.starts_with(name)
                };
                if !matches {
                    return None;
                }
                let rect = node.bounds()?;
                Some((
                    *id,
                    Rect::from_min_max(
                        pos2(rect.x0 as f32, rect.y0 as f32),
                        pos2(rect.x1 as f32, rect.y1 as f32),
                    ),
                ))
            })
    }

    let mut previous = Vec::new();
    for (width, height, scale) in [
        (2200.0, 620.0, 100),
        (780.0, 620.0, 100),
        (470.0, 310.0, 200),
    ] {
        let mut ui = TransportUi::new(ProjectDocument::new());
        ui.ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("app-menu-test-platform"), true);
        });
        ui.ctx.set_zoom_factor(f32::from(scale) / 100.0);
        ui.app.settings.current.appearance.scale = scale;
        ui.width = width;
        ui.height = height;
        ui.frame(0.0, vec![]);
        let bar = ui.frame(0.1, vec![]);
        let hidden: Vec<_> = PARTS
            .iter()
            .filter_map(|&(name, menu)| control(&bar, name).is_none().then_some(menu))
            .collect();
        if width == 2200.0 {
            assert!(hidden.is_empty(), "missing on the wide bar: {hidden:?}");
        } else {
            assert!(hidden.len() > previous.len(), "{width}: {hidden:?}");
            assert!(
                previous.iter().all(|part| hidden.contains(part)),
                "{width}: {hidden:?}"
            );
            assert!(
                hidden.len() < PARTS.len(),
                "the least shed DSP still fits at {width}"
            );
        }
        previous = hidden.clone();

        for name in [
            "Menu",
            "Stop",
            "Record",
            "Switch between bars and time",
            "Tempo in BPM",
            "Click",
        ]
        .into_iter()
        .chain(
            PARTS
                .iter()
                .map(|(name, _)| *name)
                .filter(|name| control(&bar, name).is_some()),
        ) {
            let (_, rect) =
                control(&bar, name).unwrap_or_else(|| panic!("{width}: missing {name}"));
            assert!(
                rect.left() >= 0.0 && rect.right() <= width && rect.bottom() <= 86.0,
                "{width}: clipped {name} {rect:?}"
            );
        }
        let (more, _) = control(&bar, "More transport controls").unwrap();
        ui.frame(
            0.2,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action: AccessAction::Click,
                target: more,
                data: None,
            })],
        );
        let shown = ui.frame(0.3, vec![]);
        let mut menu: Vec<_> = PARTS
            .iter()
            .filter_map(|&(_, name)| {
                let (_, rect) = control(&shown, name)?;
                // Exclude buttons that remained on either transport row.
                (control(&bar, name).map(|(_, old)| old) != Some(rect))
                    .then_some((name, rect.top()))
            })
            .collect();
        menu.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(
            menu.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
            hidden,
            "{width}"
        );
        let (_, scale_menu) = control(&shown, &format!("Interface scale {scale}%")).unwrap();
        assert!(
            scale_menu.bottom() <= height && scale_menu.right() <= width,
            "{width}: scale menu clipped: {scale_menu:?}"
        );
    }
}

#[test]
fn f1952_transport_keeps_the_remote_icon_when_only_its_label_is_shed() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    let folder = tempfile::tempdir().unwrap();
    let pack = folder.path().join("transport.json");
    let remote_label = "Télécommande de test de la lecture du projet";
    std::fs::write(
        &pack,
        serde_json::json!({
            "formatVersion": 2,
            "code": "fr-ca",
            "name": "Synthetic Remote caption",
            "plural": "one_is_0_1",
            "strings": {"main.remote": remote_label},
        })
        .to_string(),
    )
    .unwrap();
    ui.app.settings.current.import_test_translation(&pack);
    let control = |output: &FullOutput, label: &str| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node.bounds())))
    };
    let mut time = 0.0;
    let mut resize = |ui: &mut TransportUi, width| {
        time += 0.1;
        ui.width = width;
        ui.frame(time, vec![])
    };
    let painted = |output: &FullOutput, label: &str| {
        output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
    };
    let full = resize(&mut ui, 2200.0);
    assert!(painted(&full, "↗"));
    assert!(painted(&full, remote_label));
    // Find the smallest width with all controls still on the bar. The exact width
    // depends on font metrics, but Inspector is the first complete control to go.
    let (mut narrow, mut wide) = (780, 2200);
    while wide - narrow > 1 {
        let width = (narrow + wide) / 2;
        let bar = resize(&mut ui, width as f32);
        if control(&bar, "Inspector").is_some() {
            wide = width;
        } else {
            narrow = width;
        }
    }
    let bar = resize(&mut ui, wide as f32);
    assert!(control(&bar, "Inspector").is_some());
    assert!(control(&bar, "Remote Control…").is_some());
    assert!(painted(&bar, "↗"), "missing compact Remote glyph at {wide}");
    assert!(!painted(&bar, remote_label));
    let dot_count = |output: &FullOutput| {
        let rect = control(output, "More transport controls")
            .unwrap()
            .1
            .unwrap();
        lit_dots(
            output,
            Rect::from_min_max(
                pos2(rect.x0 as f32, rect.y0 as f32),
                pos2(rect.x1 as f32, rect.y1 as f32),
            ),
        )
    };
    assert_eq!(dot_count(&full), 0);
    assert_eq!(
        dot_count(&bar),
        1,
        "the dot also marks label-only compaction"
    );
    let bar = resize(&mut ui, narrow as f32);
    assert!(control(&bar, "Inspector").is_none());
    assert_eq!(dot_count(&bar), 1, "the menu now contains a hidden control");
}

#[test]
fn f1952_transport_controls_and_keyboard_menu_fit_minimum_japanese_viewport() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    ui.app.settings.current.language = Language::Japanese;
    ui.app.settings.current.appearance.scale = 200;
    ui.ctx.set_zoom_factor(2.0);
    ui.width = 470.0;
    ui.height = 310.0;
    let control = |output: &FullOutput, label: &str| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label) || node.value() == Some(label))
                    .then(|| (*id, node.bounds().unwrap()))
            })
            .unwrap_or_else(|| panic!("Missing control {label}"))
    };
    ui.frame(0.0, vec![]);
    let bar = ui.frame(0.1, vec![]);
    for label in [
        "停止",
        "録音",
        "小節表示と時間表示を切り替え",
        "テンポ（BPM）",
        "クリック",
    ] {
        let (_, rect) = control(&bar, label);
        assert!(
            rect.x0 >= 0.0 && rect.x1 <= 470.0 && rect.y1 <= 86.0,
            "{label}: {rect:?}"
        );
    }
    let (more, _) = control(&bar, "その他のトランスポート操作");
    ui.frame(
        0.2,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target: more,
            data: None,
        })],
    );
    ui.frame(0.3, vec![key(Key::Space, true, false)]);
    let menu = ui.frame(0.4, vec![key(Key::Space, false, false)]);
    let (_, scale) = control(&menu, "表示倍率 200%");
    assert!(scale.x1 <= 470.0 && scale.y1 <= 310.0, "{scale:?}");
    let closed = ui.frame(0.5, vec![key(Key::Escape, true, false)]);
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    assert_eq!(closed.platform_output.accesskit_update.unwrap().focus, more);
}

#[test]
fn f1952_transport_uses_active_translation_pack_in_bar_and_menu() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    let folder = tempfile::tempdir().unwrap();
    let pack = folder.path().join("transport.json");
    std::fs::write(
        &pack,
        r#"{
            "formatVersion": 2,
            "code": "fr-ca",
            "name": "Synthetic transport",
            "plural": "one_is_0_1",
            "strings": {
                "main.more": "Commandes de test",
                "preferences.interface_scale": "Échelle de test",
                "main.master_volume": "Volume principal de test",
                "common.master": "Sortie de test",
                "main.transport_overflow.key": "Tonalité",
                "main.no_key": "Aucune tonalité",
                "main.tap": "Taper",
                "main.transport_overflow.tap_tempo": "Tempo de test"
            }
        }"#,
    )
    .unwrap();
    ui.app.settings.current.import_test_translation(&pack);
    let painted = |output: &FullOutput, label: &str| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label),
        )
    };
    let find = |output: &FullOutput, label| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
    };
    ui.width = 2200.0;
    let wide = ui.frame(0.0, vec![]);
    assert!(find(&wide, "Volume principal de test").is_some());
    assert!(find(&wide, "Tempo de test").is_some());
    assert!(painted(&wide, "Taper"));
    let project_key = find(&wide, "Tonalité · —").unwrap();
    ui.frame(
        0.02,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: project_key,
            data: None,
        })],
    );
    let chooser = ui.frame(0.04, vec![]);
    assert!(find(&chooser, "Aucune tonalité").is_some());
    egui::Popup::close_all(&ui.ctx);
    ui.width = 470.0;
    let narrow = ui.frame(0.1, vec![]);
    assert!(find(&narrow, "Tempo de test").is_none());
    let target = find(&narrow, "Commandes de test").unwrap();
    ui.frame(
        0.2,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target,
            data: None,
        })],
    );
    let menu = ui.frame(0.3, vec![]);
    assert!(find(&menu, "Échelle de test 100%").is_some());
    assert!(find(&menu, "Tempo de test").is_some());
    assert!(painted(&menu, "Tempo de test"));
    assert!(find(&menu, "Sortie de test").is_some());
    assert!(find(&menu, "Tonalité · —").is_some());
}

#[test]
fn f0120_session_transport_displays_scene_clock_and_pauses_on_the_followed_beat() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["session"] = serde_json::json!({
        "launchQuant": 0.0,
        "scenes": [{"index": 0, "tempo": 160.0, "sigNum": 7, "sigDen": 8}]
    });
    manifest["tracks"] = serde_json::json!([{
        "type": 1,
        "instrument": {"kind": 0},
        "sessionSlots": [{"scene": 0, "lengthBeats": 4, "loop": true, "notes": []}]
    }]);
    let mut ui = TransportUi::new(document.with_manifest(manifest).unwrap());
    ui.app.view = View::Session;
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace.assets.validation = Some(Ok(0));
    ui.app
        .playback
        .connect_recording_test_clock(&workspace.session);
    ui.app.dispatch(Action::Seek(2.0), &ui.ctx);
    ui.app.dispatch(
        Action::Studio(crate::studio::StudioPlayback::LaunchScene(0)),
        &ui.ctx,
    );
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let workspace = ui.app.workspace.as_mut().unwrap();
        ui.app.playback.tick(
            &ui.ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            workspace.song.end_beat,
            Default::default(),
            |_| {},
        );
        if ui
            .app
            .playback
            .listener_session_clock()
            .is_some_and(|snapshot| snapshot.active_scene == Some(0) && snapshot.session_beat > 2.0)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "synthetic Session scene did not launch"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let before_pause = ui.app.playback.beat;
    let workspace = ui.app.workspace.as_ref().unwrap();
    let export = ExportForm::open(workspace, &ui.app.playback);
    assert_eq!(export.tail_beats, 7.0);
    assert_eq!(ExportForm::new(workspace).tail_beats, 4.0);
    let output = ui.frame(0.0, vec![]);
    let tree = output.platform_output.accesskit_update.unwrap();
    for (label, expected) in [
        ("Tempo in BPM", 160.0),
        ("Time signature numerator", 7.0),
        ("Time signature denominator", 8.0),
    ] {
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label)
                    && node.numeric_value() == Some(expected)),
            "{label} did not show {expected}"
        );
    }
    let shift_space = Event::Key {
        key: Key::Space,
        physical_key: Some(Key::Space),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::SHIFT,
    };
    ui.frame(0.1, vec![shift_space]);
    assert!(!ui.app.playback.playing);
    assert!(ui.app.playback.beat >= before_pause);
    #[cfg(not(target_os = "linux"))]
    {
        ui.app.dispatch(Action::PlayStop, &ui.ctx);
        assert!(
            ui.app.playback.playing,
            "validated Session should resume on the silent output"
        );
        assert!(ui.app.playback.beat >= before_pause);
        ui.app.dispatch(Action::Stop, &ui.ctx);
        assert!(!ui.app.playback.playing);
        assert!(ui.app.playback.beat >= before_pause);
    }
}
