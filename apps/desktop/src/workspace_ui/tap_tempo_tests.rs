// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, NodeId};
use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};
use ndms_project::ProjectDocument;

struct TransportUi {
    app: Desktop,
    ctx: Context,
    width: f32,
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
        }
    }

    fn frame(&mut self, time: f64, events: Vec<Event>) -> FullOutput {
        let mut input = RawInput {
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(self.width, 620.0))),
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
        matches!(&shape.shape, Shape::Circle(dot) if dot.fill == AMBER && tap.contains(dot.center))
    }).count()
}

#[test]
fn f0140_tap_tempo_uses_press_time_and_keeps_the_playhead_and_undo_history() {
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
    assert_eq!(ui.app.playback.beat, 7.25);

    ui.app.dispatch(Action::Undo, &ui.ctx);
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
