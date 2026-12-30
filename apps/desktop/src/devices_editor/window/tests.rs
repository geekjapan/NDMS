// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Context, Event, Key, Modifiers, RawInput, Rect,
    accesskit::{Action as AccessAction, ActionRequest, NodeId, Role, TreeUpdate},
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::json;

use crate::{
    Action, Desktop, Inspector, Modal, Transition, control_automation::Request, settings::Language,
};

mod audition;
mod grain;
mod held;
mod keys;
mod live;
mod rack_keys;
mod rack_meters;
mod recorded;
mod rhythm;
mod sampler;
mod several;
mod space;
mod strata;
mod twin_chain;
mod utility;

const POP_OUT: &str = "Audio Effect Rack: このデバイスを別ウィンドウで開く";
const DOCK: &str = "デバイスエディターをドックに戻す";
const ADD_CHAIN: &str = "Add chain";

mod rack_menu;

struct DesktopTest {
    ctx: Context,
    app: Desktop,
    track: TrackId,
    other_track: TrackId,
    rack: DeviceId,
    other_rack: DeviceId,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl DesktopTest {
    fn new() -> Self {
        Self::with_project(project())
    }

    fn with_project(project: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.set_embed_viewports(true);
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
        ctx.style_mut(|style| style.animation_time = 0.0);
        app.settings.current.language = Language::Japanese;
        app.replace(project, &ctx);
        app.inspector = Inspector::Devices;
        app.show_mixer = false;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let other_track = session.track_id(1).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let other_rack = session
            .device_id(other_track, DeviceKind::Audio, 0)
            .unwrap();
        app.dispatch(Action::SelectTrack(track), &ctx);
        Self {
            ctx,
            app,
            track,
            other_track,
            rack,
            other_rack,
            shapes: Vec::new(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (TreeUpdate, Vec<Action>) {
        self.frame_with_drops(events, Vec::new())
    }

    fn frame_with_drops(
        &mut self,
        events: Vec<Event>,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> (TreeUpdate, Vec<Action>) {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 850.0),
                )),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut actions),
        );
        assert!(
            output
                .viewport_output
                .keys()
                .all(|id| *id == egui::ViewportId::ROOT)
        );
        self.shapes = output.shapes;
        (output.platform_output.accesskit_update.unwrap(), actions)
    }

    fn press(&mut self, id: NodeId) -> Vec<Action> {
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: id,
            data: None,
        })])
        .1
    }

    #[track_caller]
    fn until_visible(&mut self, label: &str) -> (TreeUpdate, NodeId) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (tree, actions) = self.frame(vec![]);
            assert!(actions.is_empty());
            // A page keeps its place with disabled controls while its sample loads.
            let enabled = |id: &NodeId| {
                let node = tree.nodes.iter().find(|(node, _)| node == id);
                node.is_some_and(|(_, node)| !node.is_disabled())
            };
            if let Some(id) = control(&tree, label).filter(enabled) {
                return (tree, id);
            }
            assert!(Instant::now() < deadline, "Missing control {label:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until this many device windows are drawn.
    #[track_caller]
    fn until_windows(&mut self, open: usize) -> TreeUpdate {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (tree, actions) = self.frame(vec![]);
            assert!(actions.is_empty());
            let shown = count(&tree, "Dock device editor");
            if shown == open {
                return tree;
            }
            assert!(Instant::now() < deadline, "{shown} device windows");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[track_caller]
    fn click_text(&mut self, text: &str) -> Vec<Action> {
        let (_, actions) = self.frame(vec![]);
        assert!(actions.is_empty());
        let point = self
            .shapes
            .iter()
            .rev()
            .find_map(|shape| {
                crate::devices_editor::tests::find_text_position(std::slice::from_ref(shape), text)
            })
            .unwrap_or_else(|| panic!("Missing pointer target {text:?}"));
        self.click_at(point)
    }

    fn wells(&self) -> Vec<Rect> {
        let well = crate::theme::color(crate::theme::WELL);
        let rect = |shape: &egui::epaint::ClippedShape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == well => Some(rect.rect),
            _ => None,
        };
        self.shapes.iter().filter_map(rect).collect()
    }

    /// The Sampler's pitch wheel has a caption that reads the same as the tab.
    fn open_pitch_page(&mut self) {
        let (tree, _) = self.frame(vec![]);
        let tab = tree.nodes.iter().find_map(|(id, node)| {
            (node.role() == Role::Button && node.label() == Some("Pitch")).then_some(*id)
        });
        assert!(self.press(tab.expect("the Pitch tab")).is_empty());
    }

    /// The Sampler's keyboard starts at C2 for a root around C4 (SamplerViews.cs:607-690).
    fn click_root_key(&mut self, note: u8) -> Vec<Action> {
        let (_, actions) = self.frame(vec![]);
        assert!(actions.is_empty());
        let board = (self.wells().into_iter())
            .find(|rect| (rect.height() - 72.0).abs() < 0.1)
            .unwrap_or_else(|| panic!("no root keyboard in {:?}", self.wells()));
        let key = f32::from(note - 36) + 0.5;
        self.click_at(egui::pos2(
            board.left() + 4.0 + key * (board.width() - 8.0) / 49.0,
            board.bottom() - 10.0,
        ))
    }

    fn click_at(&mut self, point: egui::Pos2) -> Vec<Action> {
        for pressed in [true, false] {
            let (_, mut actions) = self.frame(vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
            // A press also asks the automation lane to follow the control.
            actions.retain(|action| {
                !matches!(action, Action::ControlAutomation(_, Request::Follow(_)))
            });
            if !actions.is_empty() {
                return actions;
            }
        }
        Vec::new()
    }

    #[track_caller]
    fn open_control(&mut self, label: &str) {
        let (_, id) = self.until_visible(label);
        let actions = self.press(id);
        self.dispatch(actions);
    }

    fn dispatch(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    #[track_caller]
    fn detach(&mut self) -> NodeId {
        let (tree, origin) = self.until_visible(POP_OUT);
        assert!(control(&tree, ADD_CHAIN).is_none(), "Rack starts collapsed");
        assert!(self.press(origin).is_empty());
        let (tree, dock) = self.until_visible(DOCK);
        assert_eq!(tree.focus, dock);
        origin
    }
}

fn control(tree: &TreeUpdate, label: &str) -> Option<NodeId> {
    tree.nodes.iter().find_map(|(id, node)| {
        (node.label().or(node.value()).map(str::trim_end) == Some(label)).then_some(*id)
    })
}

fn controls(tree: &TreeUpdate, label: &str) -> Vec<NodeId> {
    let label = Some(label);
    // egui repeats the text of some labels in a node below them.
    let run = egui::accesskit::Role::TextRun;
    tree.nodes
        .iter()
        .filter(|(_, node)| node.role() != run)
        .filter(|(_, node)| node.label().or(node.value()).map(str::trim_end) == label)
        .map(|(id, _)| *id)
        .collect()
}

fn count(tree: &TreeUpdate, label: &str) -> usize {
    controls(tree, label).len()
}

fn project() -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        { "type": 0, "name": "First", "devices": [{"builtinKind": 5}, {"builtinKind": 4}] },
        { "type": 0, "name": "Second", "devices": [{"builtinKind": 5}] },
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn detached_collapsed_rack_edits_original_device_and_docks_with_keyboard_focus() {
    let mut test = DesktopTest::new();
    let origin = test.detach();
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::MoveDevice {
            device: test.rack,
            index: 1,
        }],
    )]);
    assert_eq!(
        test.session().device_id(test.track, DeviceKind::Audio, 1),
        Some(test.rack)
    );
    test.dispatch(vec![Action::SelectTrack(test.other_track)]);
    let (_, add) = test.until_visible(ADD_CHAIN);
    let before = test.session().stamp();
    let edit = test.press(add);
    assert!(
        matches!(edit.as_slice(), [Action::PanelCommands(stamp, commands)]
        if *stamp == before && matches!(commands.as_slice(), [Command::EditRack { rack, edit: RackEdit::AddChain { .. } }] if *rack == test.rack))
    );
    test.dispatch(edit);
    assert_eq!(test.session().stamp().revision, before.revision + 1);
    assert_eq!(
        test.session().rack_state(test.rack).unwrap().chains.len(),
        1
    );
    assert!(
        test.session()
            .rack_state(test.other_rack)
            .unwrap()
            .chains
            .is_empty()
    );
    assert_eq!(
        test.app.workspace.as_ref().unwrap().selected_track(),
        Some(test.other_track)
    );
    let (_, chain) = test.until_visible("Chain 1");
    assert!(test.press(chain).is_empty());
    test.until_visible("Chain settings");

    test.dispatch(vec![Action::SelectTrack(test.track)]);
    let (_, dock) = test.until_visible(DOCK);
    test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: dock,
        data: None,
    })]);
    let (_, edits) = test.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(edits.is_empty());
    let (tree, _) = test.until_visible("Chain settings");
    assert_eq!(tree.focus, origin);
    assert!(control(&tree, DOCK).is_none());
    test.dispatch(vec![Action::Undo]);
    assert!(
        test.session()
            .rack_state(test.rack)
            .unwrap()
            .chains
            .is_empty()
    );
}

#[test]
fn detach_close_discards_stale_edits_on_removal_replacement_and_quit() {
    let mut test = DesktopTest::new();
    let origin = test.detach();
    let (_, close) = test.until_visible("Close window");
    assert!(test.press(close).is_empty());
    let (tree, _) = test.until_visible(ADD_CHAIN);
    assert_eq!(tree.focus, origin);
    assert!(control(&tree, DOCK).is_none());

    assert!(test.press(origin).is_empty());
    let (_, add) = test.until_visible(ADD_CHAIN);
    test.dispatch(vec![Action::Rename]);
    assert!(matches!(test.app.modal, Some(Modal::Rename { .. })));
    let (blocked, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&blocked, ADD_CHAIN).is_none());
    assert!(test.press(add).is_empty());
    assert!(test.app.modal.take().is_some());

    let (_, add) = test.until_visible(ADD_CHAIN);
    let late = test.press(add);
    assert_eq!(late.len(), 1);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::RemoveDevice { device: test.rack }],
    )]);
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&tree, DOCK).is_none());
    test.dispatch(late);
    assert!(test.app.notice.take().unwrap().error);
    test.dispatch(vec![Action::SelectTrack(test.other_track), Action::Undo]);
    assert_eq!(
        test.app.workspace.as_ref().unwrap().selected_track(),
        Some(test.other_track)
    );
    assert!(
        test.session()
            .rack_state(test.rack)
            .unwrap()
            .chains
            .is_empty()
    );
    assert!(
        test.session()
            .rack_state(test.other_rack)
            .unwrap()
            .chains
            .is_empty()
    );

    let (_, pop_out) = test.until_visible(POP_OUT);
    assert!(test.press(pop_out).is_empty());
    let (_, add) = test.until_visible(ADD_CHAIN);
    let late = test.press(add);
    assert_eq!(late.len(), 1);
    test.app.replace(project(), &test.ctx);
    let (tree, _) = test.frame(vec![]);
    assert!(control(&tree, DOCK).is_none());
    let stamp = test.session().stamp();
    test.dispatch(late);
    assert_eq!(test.session().stamp(), stamp);
    assert!(test.app.notice.take().unwrap().error);

    test.track = test.session().track_id(0).unwrap();
    test.app.inspector = Inspector::Devices;
    test.dispatch(vec![Action::SelectTrack(test.track)]);
    test.detach();
    test.dispatch(vec![Action::Transition(Transition::Quit)]);
    assert!(test.app.exit_approved);
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(control(&tree, DOCK).is_none());
}

fn child_project() -> ProjectDocument {
    child_project_with_pad(
        ndms_racks::Child::default(),
        vec![ndms_racks::Child {
            kind: 4,
            ..Default::default()
        }],
    )
}

fn child_project_with_pad(
    pad_instrument: ndms_racks::Child,
    pad_effects: Vec<ndms_racks::Child>,
) -> ProjectDocument {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        name: "Lead FX".into(),
        effects: vec![
            Child {
                kind: 4,
                ..Child::default()
            },
            Child {
                kind: 1,
                ..Child::default()
            },
        ],
        ..Chain::default()
    });
    let mut instrument = RackState::empty(RackKind::Instrument);
    let view = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 0)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "view")
        .unwrap();
    instrument.chains.push(Chain {
        name: "Lead synth".into(),
        instrument: Child {
            kind: 0,
            payload: Payload::Bytes(
                ndms_instruments::with_parameter_value(0, None, view, 0.0).unwrap(),
            ),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        name: "Test pad".into(),
        trigger: 36,
        instrument: pad_instrument,
        effects: pad_effects,
        ..Default::default()
    });
    instrument.chains.push(Chain {
        name: "Percussion".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Default::default()
    });
    instrument.chains.push(Chain {
        name: "Warm layer".into(),
        instrument: Child {
            kind: 5,
            ..Default::default()
        },
        ..Default::default()
    });
    let doc = project();
    let (doc, audio_reference) = doc.with_plugin_state(&audio.encode().unwrap()).unwrap();
    let (doc, instrument_reference) = doc
        .with_plugin_state(&instrument.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": audio_reference}]);
    manifest["tracks"].as_array_mut().unwrap().extend([
        json!({"type": 1, "name": "Keys", "instrument": {"kind": 3, "state": instrument_reference}, "devices": [{"builtinKind": 4}]}),
        json!({"type": 1, "name": "Beats", "instrument": {"kind": 12}}),
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn rack_child_direct_params_opens_from_a_collapsed_slot_and_restores_keyboard_focus() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    let before = test.session().stamp();
    let (tree, params) = test.until_visible("Utility: Device parameters");
    assert!(control(&tree, "Remove device").is_none());
    assert!(control(&tree, "Utility: Dedicated device editor").is_some());
    assert!(test.press(params).is_empty());

    let (tree, gui) = test.until_visible("Dedicated device editor");
    assert!(control(&tree, "Balance C").is_none());
    assert!(control(&tree, "Gain · dB").is_some());
    assert!(test.press(gui).is_empty());
    test.until_visible("Balance C");
    test.open_control("Dock device editor");
    let (tree, returned) = test.until_visible("Utility: Device parameters");
    assert_eq!(returned, params);
    assert_eq!(tree.focus, params);
    assert_eq!(test.session().stamp(), before);
    let key = Event::Key {
        key: Key::Enter,
        physical_key: Some(Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let (_, actions) = test.frame(vec![key]);
    assert!(actions.is_empty());
    let (tree, _) = test.until_visible("Dedicated device editor");
    assert!(control(&tree, "Gain · dB").is_some());
    assert!(control(&tree, "Balance C").is_none());
}

#[test]
fn rack_mosaic_offers_gui_and_params_for_instrument_chains_and_drum_pads() {
    use super::{ChildAddress, PageMode};
    use ndms_racks::RackKind;
    let modes = |outer_chain, parent| {
        ChildAddress::Rack {
            outer_chain,
            chain: 1,
            stage: DeviceKind::Instrument,
            slot: 0,
        }
        .rack_modes(parent, super::super::mosaic::KIND)
    };
    assert_eq!(
        modes(None, RackKind::Instrument),
        &[PageMode::Gui, PageMode::Params]
    );
    assert_eq!(
        modes(None, RackKind::Drum),
        &[PageMode::Gui, PageMode::Params]
    );
    assert_eq!(
        modes(Some(0), RackKind::Drum),
        &[PageMode::Gui, PageMode::Params]
    );
    assert_eq!(modes(Some(0), RackKind::Instrument), &[PageMode::Params]);
    assert_eq!(modes(None, RackKind::Audio), &[PageMode::Params]);
}

#[test]
fn aurora_rack_child_opens_gui_and_params_and_edits_the_same_instrument() {
    use eframe::egui::accesskit::ActionData;

    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Warm layer");
    let (tree, params) = test.until_visible("Aurora: Device parameters");
    assert!(control(&tree, "Aurora: Dedicated device editor").is_some());
    assert!(test.press(params).is_empty());

    let (tree, gui) = test.until_visible("Dedicated device editor");
    assert!(control(&tree, "Keys · Instrument Rack · Chain 3 · Warm layer").is_some());
    assert!(control(&tree, "Oscillator 1").is_none());
    let (_, position) = test.until_visible("position");
    let before = test.session().rack_state(rack).unwrap();
    let actions = test
        .frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: position,
            data: Some(ActionData::NumericValue(0.25)),
        })])
        .1;
    assert_eq!(actions.len(), 1);
    test.dispatch(actions);

    assert!(test.press(gui).is_empty());
    let (tree, _) = test.until_visible("Oscillator 1");
    let (position, _) = tree
        .nodes
        .iter()
        .filter_map(|(id, node)| {
            // Named after the parameter and stored 0–1, as Knob.cs:141-143 types it.
            if node.label() == Some("Osc1 Position") && node.supports_action(AccessAction::SetValue)
            {
                Some((*id, node.bounds()?))
            } else {
                None
            }
        })
        .min_by(|(_, a), (_, b)| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)))
        .expect("oscillator 1 position field");
    let actions = test
        .frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: position,
            data: Some(ActionData::NumericValue(0.65)),
        })])
        .1;
    assert_eq!(actions.len(), 1);
    test.dispatch(actions);

    let read_position = |state: &ndms_racks::RackState| {
        ndms_instruments::parameter_values(5, state.chains[2].instrument.payload.bytes()).unwrap()
            [1]
    };
    let after = test.session().rack_state(rack).unwrap();
    assert_eq!(&after.chains[..2], &before.chains[..2]);
    assert_eq!(read_position(&after), 0.65);
    let edited = test.session().stamp();
    test.dispatch(vec![Action::Undo]);
    assert_eq!(
        read_position(&test.session().rack_state(rack).unwrap()),
        0.25
    );
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    test.open_control("Dock device editor");
    let release = test
        .app
        .device_editor
        .racks
        .hold_previous_read(edited, rack);
    for _ in 0..2 {
        let (tree, actions) = test.frame(vec![]);
        assert!(actions.is_empty());
        assert!(control(&tree, "Aurora: Device parameters").is_none());
    }
    release();
    let (tree, restored) = test.until_visible("Aurora: Device parameters");
    assert_eq!(restored, params);
    assert_eq!(tree.focus, params);
}

#[test]
fn aurora_drum_pad_edit_imports_into_the_selected_pad_and_rejects_a_stale_target() {
    use ndms_instruments::aurora_authoring::{KIND, read_embedded_previews};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let files = tempfile::tempdir().unwrap();
    let wave = files.path().join("Synthetic pad.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..2048)
            .map(|i| [((i % 64) as f32 - 32.0) / 64.0; 2])
            .collect(),
    }
    .write_pcm16(&wave)
    .unwrap();

    for nested in [false, true] {
        let mut drum = RackState::empty(RackKind::Drum);
        for trigger in [36, 37] {
            drum.chains.push(Chain {
                trigger,
                instrument: Child {
                    kind: KIND,
                    ..Child::default()
                },
                ..Chain::default()
            });
        }
        let (root, kind, outer_chain) = if nested {
            let mut root = RackState::empty(RackKind::Instrument);
            root.chains.push(Chain::default());
            root.chains.push(Chain {
                name: "Percussion".into(),
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            (root, 3, Some(1))
        } else {
            (drum, 4, None)
        };
        let (doc, state) = project()
            .with_plugin_state(&root.encode().unwrap())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type": 1, "name": "Beats", "instrument": {"kind": kind, "state": state}
        }));
        let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
        test.app.settings.current.language = Language::English;
        let track = test.session().track_id(2).unwrap();
        let rack = test
            .session()
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        test.dispatch(vec![Action::SelectTrack(track)]);
        if nested {
            test.open_control("Instrument Rack");
            test.open_control("Percussion");
            test.open_control("Drum Rack: Dedicated device editor");
            test.until_visible("Dock device editor");
        } else {
            test.open_control("Drum Rack");
        }
        test.open_control("Chain");
        test.open_control("Aurora: Dedicated device editor");
        let (tree, _) = test.until_visible("Oscillator 1");
        assert!(control(&tree, "Device parameters").is_some());

        let (tree, _) = test.until_visible("Wavetable");
        let bounds = tree
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                (node.label() == Some("Wavetable"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .min_by(|a, b| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)))
            .expect("oscillator 1 wavetable bounds");
        let point = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        assert!(
            test.frame_with_drops(
                vec![Event::PointerMoved(point)],
                vec![egui::DroppedFile {
                    path: Some(wave.clone()),
                    ..Default::default()
                }],
            )
            .1
            .is_empty()
        );

        let due = Instant::now() + Duration::from_secs(3);
        let actions = loop {
            let (_, actions) = test.frame(Vec::new());
            if !actions.is_empty() {
                break actions;
            }
            assert!(Instant::now() < due, "rack Aurora import did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        let [Action::PanelCommands(stamp, commands)] = actions.as_slice() else {
            panic!("expected one wavetable import");
        };
        let late = Action::PanelCommands(*stamp, commands.clone());
        test.dispatch(actions);
        test.until_visible("Synthetic pad.wav");
        let after = test.session().rack_state(rack).unwrap();
        fn drum_state(state: &RackState, outer_chain: Option<usize>) -> &RackState {
            match outer_chain {
                Some(outer) => state.chains[outer].instrument.payload.rack().unwrap(),
                None => state,
            }
        }
        let edited = drum_state(&after, outer_chain);
        assert_eq!(edited.chains[1], drum_state(&root, outer_chain).chains[1]);
        let [first, second] =
            read_embedded_previews(edited.chains[0].instrument.payload.bytes().unwrap()).unwrap();
        assert_eq!(
            (first.name.as_str(), first.frames, first.active),
            ("Synthetic pad.wav", 1, true)
        );
        assert!(!second.active);

        let bundle = files
            .path()
            .join(if nested { "Nested.nota" } else { "Direct.nota" });
        ndms_storage::save_as(test.session().document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let reopened_rack = reopened
            .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(reopened_rack).unwrap(), after);
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), root);

        let edit = RackEdit::RemoveChain { chain: 0 };
        let removed = match outer_chain {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            },
            None => Command::EditRack { rack, edit },
        };
        test.dispatch(vec![Action::PanelCommands(
            test.session().stamp(),
            vec![removed],
        )]);
        let remaining = test.session().rack_state(rack).unwrap();
        assert_eq!(
            drum_state(&remaining, outer_chain).chains[0],
            drum_state(&root, outer_chain).chains[1]
        );
        let (tree, edits) = test.frame(Vec::new());
        assert!(edits.is_empty());
        // Nota keeps the window without its device (DeviceEditTarget.cs, RackCardView.cs 254).
        assert!(control(&tree, "This device is no longer in the rack.").is_some());
        test.dispatch(vec![late]);
        assert!(test.app.notice.take().unwrap().error);
        assert_eq!(test.session().rack_state(rack).unwrap(), remaining);
    }
}

/// Nota's large cards are 700 wide (AutoFilterDeviceBody.cs:54, ForgeDeviceBody.cs:49 and
/// PrismDeviceBody.cs:60), so their own window opens wide enough for the columns.
#[test]
fn filter_forge_and_prism_windows_open_with_the_right_panel_beside_the_graph() {
    for (kind, name, centre, right) in [
        (7, "Auto Filter", "Morph", "Drive"),
        (17, "Forge", "Dry/wet %", "Shape · Stage 1"),
        (21, "Prism", "Low/Mid Hz", "3 bands"),
    ] {
        let mut manifest = project().manifest().clone();
        manifest["tracks"][0]["devices"][0]["builtinKind"] = json!(kind);
        let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut test = DesktopTest::with_project(doc);
        test.open_control(&format!("{name}: このデバイスを別ウィンドウで開く"));
        test.until_visible(DOCK);
        for _ in 0..3 {
            test.frame(vec![]);
        }
        let at = |label| crate::devices_editor::tests::text_position(&test.shapes, label);
        assert!(at(right).x > at(centre).x + 40., "{name}");
        assert!(at(right).y < at(centre).y + 260., "{name}");
    }
}

#[test]
fn dedicated_effect_panels_edit_only_the_open_rack_slot_with_one_undo() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    for (kind, name, button, index, value) in [
        (6, "Amp", "Bright", 21, 1.),
        (8, "Vintage", "Character", 14, 0.),
        (12, "Crush", "Anti-alias", 8, 1.),
        (27, "Color", "A#", 19, 0.),
    ] {
        let mut rack = RackState::empty(RackKind::Audio);
        let child = Child {
            kind,
            ..Default::default()
        };
        rack.chains.push(Chain {
            name: "Two inserts".into(),
            effects: vec![child.clone(), child],
            ..Default::default()
        });
        let (doc, state) = project()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["devices"][0]["state"] = json!(state);
        let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
        test.app.settings.current.language = Language::English;
        test.open_control("Audio Effect Rack");
        test.open_control("Two inserts");
        // The access tree does not guarantee insertion order for identical labels.
        let label = format!("{name}: Dedicated device editor");
        let (tree, _) = test.until_visible(&label);
        let (first_slot, _) = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(label.as_str()))
            .min_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0))
            .unwrap();
        let actions = test.press(*first_slot);
        test.dispatch(actions);
        test.until_visible("Dock device editor");
        let read = |test: &DesktopTest| test.session().rack_state(test.rack).unwrap();
        let before = read(&test);
        let edits = test.click_text(button);
        assert_eq!(edits.len(), 1, "{name}");
        test.dispatch(edits);
        let after = read(&test);
        let first = &after.chains[0].effects[0];
        assert_eq!(first.params.get(index), Some(&value), "{name} {after:?}");
        if kind == 27 {
            assert_eq!(first.params[1], 1., "Color also switches to Custom");
        }
        assert_eq!(after.chains[0].effects[1], before.chains[0].effects[1]);
        test.dispatch(vec![Action::Undo]);
        assert_eq!(read(&test), before);
        test.dispatch(vec![Action::Redo]);
        assert_eq!(read(&test), after);
    }
}

#[test]
fn child_window_edits_rack_insert_presets_and_bypass_with_undo_and_stale_guard() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    test.open_control("Utility: Dedicated device editor");
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(
        control(
            &tree,
            "First · Audio Effect Rack · Chain 1 · Lead FX · Effect 1/2"
        )
        .is_some(),
        "window location labels: {:?}",
        tree.nodes
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()))
            .filter(|text| text.contains("Chain")
                || text.contains("First")
                || text.contains("Effect 1"))
            .collect::<Vec<_>>()
    );
    assert!(control(&tree, "UTILITY").is_some());
    assert!(
        tree.nodes
            .iter()
            .all(|(_, node)| node.label().is_none_or(|text| !text.ends_with(" voices")))
    );

    let commands = test.click_text("‹");
    assert_eq!(commands.len(), 1);
    test.dispatch(commands);
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(
        control(&tree, "True-Peak Safety").is_some(),
        "Previous from Init wraps to the last factory preset"
    );
    assert!(test.session().rack_state(test.rack).unwrap().chains[0].effects[0].params[15] > 0.5);
    let preset_state = test.session().rack_state(test.rack).unwrap();
    let before_bypass = test.session().stamp().revision;
    let commands = test.click_text("Bypass");
    assert_eq!(commands.len(), 1);
    test.dispatch(commands);
    assert_eq!(test.session().stamp().revision, before_bypass + 1);
    let state = test.session().rack_state(test.rack).unwrap();
    assert!(state.chains[0].effects[0].bypassed);
    assert!(!state.chains[0].effects[1].bypassed);
    test.dispatch(vec![Action::Undo]);
    test.until_visible("Dock device editor");
    assert_eq!(test.session().rack_state(test.rack).unwrap(), preset_state);
    test.dispatch(vec![Action::Redo]);
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "True-Peak Safety").is_some());
    assert_eq!(test.session().rack_state(test.rack).unwrap(), state);
    test.dispatch(vec![Action::Undo]);
    test.until_visible("Dock device editor");

    let late = test.click_text("Bypass");
    assert_eq!(late.len(), 1);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::MoveRackChild {
            rack: test.rack,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 1,
        }],
    )]);
    let moved = test.session().rack_state(test.rack).unwrap();
    assert_eq!(moved.chains[0].effects[0].kind, 1);
    let (tree, actions) = test.frame(vec![]);
    assert!(actions.is_empty());
    // The window follows its device (DeviceEditTarget.cs).
    let followed = "First · Audio Effect Rack · Chain 1 · Lead FX · Effect 2/2";
    assert!(control(&tree, followed).is_some());
    test.dispatch(late);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), moved);
    assert!(test.app.notice.take().unwrap().error);
}

#[test]
fn child_window_follows_when_undo_reorders_identical_compressors_with_different_routes() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        effects: vec![
            Child {
                kind: 1,
                ..Child::default()
            };
            2
        ],
        ..Chain::default()
    });
    let (doc, state) = project()
        .with_plugin_state(&audio.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": state}]);
    manifest["tracks"][0]["nestedSidechains"] =
        json!([{"host": 0, "chain": 0, "slot": 0, "source": 1}]);
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;

    let slot = |test: &DesktopTest| {
        test.session().document().manifest()["tracks"][0]["nestedSidechains"][0]["slot"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(slot(&test), 0);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::MoveRackChild {
            rack: test.rack,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 1,
        }],
    )]);
    assert_eq!(slot(&test), 1);

    let session = &test.app.workspace.as_ref().unwrap().session;
    let tracks = super::array(&session.document().manifest()["tracks"]);
    let node = &tracks[0];
    let parent = super::find_card(session, test.track, node, test.rack).unwrap();
    assert_eq!(parent.value["state"], state);
    test.app.device_editor.open_child(
        &test.ctx,
        parent,
        super::Chain {
            session,
            track: test.track,
            tracks,
            node,
            len: 1,
            language: Language::English,
        },
        super::ChildOpen {
            address: super::ChildAddress::Rack {
                outer_chain: None,
                chain: 0,
                stage: DeviceKind::Audio,
                slot: 1,
            },
            mode: super::PageMode::Gui,
        },
    );
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "First · Audio Effect Rack · Chain 1 · Effect 2/2").is_some());
    let late_bypass = test.click_text("Bypass");
    let late_preset = test.click_text("›");
    assert_eq!(late_bypass.len(), 1);
    assert_eq!(late_preset.len(), 1);

    test.dispatch(vec![Action::Undo]);
    assert_eq!(slot(&test), 0);
    assert_eq!(
        test.session().document().manifest()["tracks"][0]["devices"][0]["state"],
        state
    );
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    assert!(
        control(&tree, "First · Audio Effect Rack · Chain 1 · Effect 1/2").is_some(),
        "Undo moved the routed compressor back to slot 0. The window goes with it, as \
         DeviceEditTarget.cs does by identity."
    );
    let stamp = test.session().stamp();
    test.dispatch(late_bypass);
    test.dispatch(late_preset);
    assert_eq!(test.session().stamp(), stamp);
    assert!(test.app.notice.take().unwrap().error);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), audio);
}

#[test]
fn child_window_stays_open_after_an_edit_elsewhere() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    test.open_control("Utility: Dedicated device editor");
    test.until_visible("Dock device editor");

    let before = test.session().rack_state(test.rack).unwrap();
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::RenameTrack {
            track: test.other_track,
            name: "Renamed".into(),
        }],
    )]);
    assert_eq!(
        test.session().document().manifest()["tracks"][1]["name"],
        "Renamed"
    );
    let (tree, edits) = test.frame(vec![]);
    assert!(edits.is_empty());
    // RackCardView.cs 254: only the user closes the window.
    assert!(control(&tree, "Dock device editor").is_some());
    assert_eq!(test.session().rack_state(test.rack).unwrap(), before);
}

#[test]
fn child_window_changes_instrument_size_and_applies_a_selected_preset() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Lead synth");
    test.open_control("Synth: Dedicated device editor");
    test.until_visible("Dock device editor");

    let edits = test.click_text("S");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "SUBTRACTIVE").is_some());
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 0)
        .unwrap();
    let view = registration
        .parameters
        .iter()
        .position(|parameter| parameter.id == "view")
        .unwrap();
    let attack = registration
        .parameters
        .iter()
        .position(|parameter| parameter.id == "attack")
        .unwrap();
    let values = |test: &DesktopTest| {
        let state = test.session().rack_state(rack).unwrap();
        ndms_instruments::parameter_values(0, state.chains[0].instrument.payload.bytes()).unwrap()
    };
    assert_eq!(values(&test)[view], 1.0);
    assert!(test.click_text("Init").is_empty());
    let edits = test.click_text("Warm Pad");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    test.until_visible("Dock device editor");
    assert_eq!(values(&test)[view], 1.0);
    assert_eq!(values(&test)[attack], 0.55);
    test.dispatch(vec![Action::Undo]);
    test.until_visible("Dock device editor");
    assert_eq!(values(&test)[view], 1.0);
    assert_eq!(
        values(&test)[attack],
        registration.parameters[attack].default
    );
}

#[test]
fn child_window_applies_preset_to_rhythm_voice_effect_only() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(3).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![
            Command::EditRhythm {
                track,
                edit: ndms_session::RhythmEdit::AddVoiceFx { voice: 0, kind: 4 },
            },
            Command::EditRhythm {
                track,
                edit: ndms_session::RhythmEdit::AddVoiceFx { voice: 1, kind: 4 },
            },
        ],
    )]);
    test.open_control("Rhythm");
    // The tab counts the voice's effects. RhythmInstrumentCard.cs 364, Nota ea4778c2.
    test.open_control("FX 1");
    test.open_control("Utility");
    test.open_control("Utility: Open this device in a separate window");
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "Beats · Nota Rhythm · Voice 1 · Effect 1/1").is_some());
    let other = test.session().rhythm_voice_fx(track, 1).unwrap();
    // The first factory member is Init; the second is Stereo Widener.
    for _ in 0..2 {
        let edits = test.click_text("›");
        assert_eq!(edits.len(), 1);
        test.dispatch(edits);
    }
    let inserts = test.session().rhythm_voice_fx(track, 0).unwrap();
    let width = ndms_effects::builtin_parameters(4)
        .unwrap()
        .iter()
        .position(|parameter| parameter.name == "Width")
        .unwrap();
    assert_eq!(inserts[0].parameters[width], 175.0);
    assert_eq!(test.session().rhythm_voice_fx(track, 1).unwrap(), other);
}

#[test]
fn detached_nested_drum_rack_can_open_a_pad_effect_and_edit_its_bypass() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Percussion");
    test.open_control("Drum Rack: Dedicated device editor");
    test.until_visible("Dock device editor");
    test.open_control("Chain");
    let top_level = test.session().document().manifest()["tracks"][2]["devices"].clone();
    let stamp = test.session().stamp();
    test.open_control("Utility: Device parameters");
    let (tree, gui) = test.until_visible("Dedicated device editor");
    assert!(
        control(
            &tree,
            "Keys · Instrument Rack · Chain 2 · Drum Rack · Pad C2 · Test pad · Effect 1/1"
        )
        .is_some()
    );
    assert!(control(&tree, "Balance C").is_none());
    assert!(control(&tree, "Gain · dB").is_some());
    assert_eq!(test.session().stamp(), stamp);
    assert!(test.press(gui).is_empty());
    test.until_visible("Balance C");
    let (_, large) = test.until_visible("Large device view");
    let edits = test.press(large);
    test.dispatch(edits);
    let before = test.session().rack_state(rack).unwrap();
    test.until_visible("Mono");
    assert!(test.click_text("Mono").is_empty());
    test.until_visible("60 Hz");
    let (_, params) = test.until_visible("Device parameters");
    assert!(test.press(params).is_empty());
    let (_, gui) = test.until_visible("Dedicated device editor");
    assert!(test.press(gui).is_empty());
    test.until_visible("60 Hz");
    let edits = test.click_text("60 Hz");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    test.until_visible("Mono below 60 Hz");
    let root = test.session().rack_state(rack).unwrap();
    let nested = root.chains[1].instrument.payload.rack().unwrap();
    assert_eq!(nested.chains[0].effects[0].params[4], 60.0);
    assert_eq!(nested.chains[0].effects[0].params[5], 1.0);
    assert_eq!(
        test.session().document().manifest()["tracks"][2]["devices"],
        top_level
    );
    test.dispatch(vec![Action::Undo]);
    test.until_visible("60 Hz");
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    let edits = test.click_text("Bypass");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    let root = test.session().rack_state(rack).unwrap();
    let nested = root.chains[1].instrument.payload.rack().unwrap();
    assert!(nested.chains[0].effects[0].bypassed);
}

#[cfg(target_os = "macos")]
#[test]
fn detached_nested_drum_rack_keeps_showing_pad_plugin_after_approval() {
    assert_detached_pad_approval(ndms_plugins::PluginId::AppleLowPass, None);
}

#[cfg(target_os = "macos")]
#[test]
fn detached_nested_drum_rack_keeps_showing_pad_instrument_after_approval() {
    use ndms_plugins::{BinaryFormat, PluginId, StagedBinary};

    let directory = tempfile::tempdir().unwrap();
    let fixture = directory.path().join("Fixture.so");
    std::fs::write(&fixture, b"synthetic binary identity").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &fixture)
        .unwrap()
        .approve();
    assert_detached_pad_approval(PluginId::Vst2(42), Some(binary));
}

#[cfg(target_os = "macos")]
fn assert_detached_pad_approval(
    plugin: ndms_plugins::PluginId,
    instrument_binary: Option<ndms_plugins::ApprovedBinary>,
) {
    use crate::playback::hosted_loading::Status;
    use ndms_racks::{Child, Payload};
    use ndms_session::RackHostedAddress;

    let bypassed_effect = instrument_binary.is_none();
    let child = Child {
        kind: -1,
        plugin_id: plugin.to_string(),
        bypassed: bypassed_effect,
        payload: Payload::Bytes(b"synthetic saved state".to_vec()),
        ..Default::default()
    };
    let (instrument, effects, slot, loading_caption) = if instrument_binary.is_some() {
        (child, vec![], None, "Instrument is silent until it loads.")
    } else {
        (
            Child::default(),
            vec![child],
            Some(0),
            "Effect passes audio through until it loads.",
        )
    };
    let mut test = DesktopTest::with_project(child_project_with_pad(instrument, effects));
    if let Some(binary) = instrument_binary {
        let generation = test.session().stamp().generation;
        test.app
            .device_editor
            .plugins
            .seed_reviewed_test_plugin(generation, plugin, true, binary);
    }
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let address = RackHostedAddress {
        drum: Some(1),
        chain: 0,
        slot,
    };
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Percussion");
    test.open_control("Drum Rack: Dedicated device editor");
    let (_, dock) = test.until_visible("Dock device editor");
    test.open_control("Chain");
    let title = if bypassed_effect {
        format!("{plugin} · Bypassed")
    } else {
        plugin.to_string()
    };
    test.open_control(&title);
    let (_, allow) = test.until_visible("Allow this plug-in to process audio");
    let revision = test.session().stamp().revision;
    assert!(test.press(allow).is_empty());
    let (request, binary) = test
        .app
        .device_editor
        .take_rack_hosted_request(true)
        .unwrap();
    test.dispatch(vec![Action::RackHosted(request, binary)]);

    assert_eq!(test.session().stamp().revision, revision + 1);
    let device = test.session().rack_hosted_id(rack, address).unwrap();
    assert!(
        !test
            .session()
            .hosted_rack_child(track, rack, device, plugin)
            .unwrap()
            .bypassed
    );
    let desktop = &mut test.app;
    desktop.device_editor.sync_hosted_loading(
        &test.ctx,
        desktop
            .workspace
            .as_ref()
            .map(|workspace| &workspace.session),
        &mut desktop.playback,
    );
    let (tree, _) = test.until_visible("Revoke processing approval");
    assert_eq!(control(&tree, "Dock device editor"), Some(dock));
    assert!(control(&tree, "Allow this plug-in to process audio").is_none());

    test.app
        .device_editor
        .plugins
        .playback_loads
        .insert((track, device), Status::Loading);
    let (tree, _) = test.until_visible("Loading plug-in for playback…");
    assert_eq!(control(&tree, "Dock device editor"), Some(dock));
    assert!(control(&tree, loading_caption).is_some());

    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::RenameTrack {
            track: test.other_track,
            name: "Renamed".into(),
        }],
    )]);
    let (tree, actions) = test.frame(vec![]);
    assert!(actions.is_empty());
    assert!(control(&tree, "Dock device editor").is_none());
}

#[test]
fn detached_track_device_keeps_its_own_panel() {
    let mut test = DesktopTest::new();
    test.app.settings.current.language = Language::English;
    test.open_control("Utility");
    test.open_control("Utility: Open this device in a separate window");
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "Dedicated device editor").is_none());
    assert!(control(&tree, "Device parameters").is_none());
    test.until_visible("Mono");
    assert!(test.click_text("Mono").is_empty());
    test.until_visible("60 Hz");
    let edits = test.click_text("60 Hz");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    let manifest = test.session().document().manifest();
    assert_eq!(manifest["tracks"][0]["devices"][1]["params"][4], 60.0);
    assert_eq!(manifest["tracks"][0]["devices"][1]["params"][5], 1.0);
    assert!(
        test.session()
            .rack_state(test.rack)
            .unwrap()
            .chains
            .is_empty()
    );
}

#[test]
fn compact_header_and_footer_fit_with_a_long_chain_name() {
    let ctx = egui::Context::default();
    let width = 260.0;
    let location = "Track name · Instrument Rack · Chain 1 · A very long chain name";
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 280.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                let chosen = super::controls::child_preset(
                    ui,
                    Language::English,
                    DeviceKind::Instrument,
                    0,
                    Some("synth/Warm Pad"),
                );
                assert!(chosen.is_none());
                super::controls::footer(ui, Language::English, location, Some(2), "Subtractive");
                assert!(
                    ui.min_rect().right() <= right,
                    "Controls extend past the compact window: {:?}",
                    ui.min_rect()
                );
            });
        },
    );
    assert!(crate::devices_editor::tests::find_text_position(&output.shapes, "2 voices").is_some());
    assert!(
        crate::devices_editor::tests::find_text_position(&output.shapes, "SUBTRACTIVE").is_some()
    );
}

const MOSAIC_TEST_PROGRAM: &str =
    "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=65 klo=56 khi=70\n";

fn mosaic_card_fixture() -> (ProjectSession, TrackId, ndms_project::PreparedAudio) {
    let sample = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 32],
        }),
        1,
    )
    .unwrap();
    let mut session = ProjectSession::new(project());
    let (preview, track) = session
        .preview_mosaic_program(
            session.stamp(),
            None,
            "Synthetic Mosaic",
            MOSAIC_TEST_PROGRAM,
            vec![sample.clone()],
            &[("volume", 0.25), ("view", 1.0)],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    (session, track, sample)
}

fn assert_mosaic_card_defaults(state: Option<&[u8]>) {
    assert_eq!(ndms_instruments::mosaic_program_text(state).unwrap(), "");
    let mut defaults = ndms_instruments::parameter_values(17, None).unwrap();
    let view = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 17)
        .unwrap()
        .parameters
        .iter()
        .position(|param| param.id == "view")
        .unwrap();
    defaults[view] = 1.0;
    assert_eq!(
        ndms_instruments::parameter_values(17, state).unwrap(),
        defaults
    );
}

#[test]
fn mosaic_card_init_resets_program_in_place_and_catalog_init_keeps_it() {
    use ndms_session::preset::{PresetTarget, factory_catalog};
    use std::path::Path;

    assert!(
        serde_json::from_value::<ndms_session::MosaicEdit>(json!({"kind": "reset_card"})).is_err()
    );
    let (mut session, track, sample) = mosaic_card_fixture();
    let factory = factory_catalog()
        .iter()
        .find(|item| item.id == "mosaic/Init")
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: factory.patch(true).unwrap(),
                tag: Some((factory.id.clone(), "Init".into())),
            }],
        )
        .unwrap();
    assert_eq!(session.mosaic_zone_layout(track).unwrap()[0].root, 65);
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.25,
            }],
        )
        .unwrap();

    let folder = tempfile::tempdir().unwrap();
    let external = folder.path().join("untouched.wav");
    std::fs::copy(sample.path(), &external).unwrap();
    let direct_program =
        MOSAIC_TEST_PROGRAM.replace("bundleSample:0", sample.path().to_str().unwrap());
    let direct_state = ndms_instruments::with_mosaic_program(None, &direct_program).unwrap();
    let (document, direct_ref) = session.document().with_plugin_state(&direct_state).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1, "name": "Direct sample",
        "instrument": {"kind": 17, "state": direct_ref}
    }));
    manifest["tracks"][2]["instrument"]["mosaicSamples"]
        .as_array_mut()
        .unwrap()
        .push(json!({"sample": external}));
    manifest["tracks"][2]["instrument"]["bypassed"] = json!(true);
    let mut test = DesktopTest::with_project(document.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let device = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let before = test.session().document().manifest()["tracks"][2]["instrument"].clone();
    let assert_reset = |test: &DesktopTest| {
        let session = test.session();
        let instrument = &session.document().manifest()["tracks"][2]["instrument"];
        assert_eq!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(device)
        );
        assert_eq!(instrument["bypassed"], true);
        assert!(instrument.get("mosaicSamples").is_none());
        assert!(instrument.get("preset").is_none());
        assert!(session.mosaic_zone_layout(track).unwrap().is_empty());
        assert_mosaic_card_defaults(
            session
                .document()
                .staged_plugin_bytes(instrument["state"].as_str().unwrap()),
        );
        assert!(
            session
                .command_snapshot()
                .mosaic_zone_sample(session.track_id(3).unwrap(), 0)
                .unwrap()
                .is_some()
        );
        assert!(Path::new(&external).is_file());
    };
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Mosaic");
    let stamp = test.session().stamp();
    test.open_control("Init");
    assert_eq!(test.session().stamp().revision, stamp.revision + 1);
    assert_reset(&test);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(
        test.session().document().manifest()["tracks"][2]["instrument"],
        before
    );
    assert_eq!(
        test.session().mosaic_zone_layout(track).unwrap()[0].root,
        65
    );
    assert!(
        test.session()
            .command_snapshot()
            .mosaic_zone_sample(track, 0)
            .unwrap()
            .is_some()
    );

    test.open_control("Mosaic: Open this device in a separate window");
    test.until_visible("Dock device editor");
    test.open_control("Previous preset");
    assert_reset(&test);

    let bundle = folder.path().join("Reset.nota");
    ndms_storage::save_as(test.session().document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert!(
        reopened
            .mosaic_zone_layout(reopened.track_id(2).unwrap())
            .unwrap()
            .is_empty()
    );
    let instrument = &reopened.document().manifest()["tracks"][2]["instrument"];
    let state = std::fs::read(
        reopened
            .document()
            .resolve_bundle_file(instrument["state"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_mosaic_card_defaults(Some(&state));
    assert!(Path::new(&external).is_file());
}

#[test]
fn mosaic_card_init_on_rack_children_preserves_sibling_program_and_pad() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("unavailable.wav");
    let pad_sample = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.375; 2]; 32],
        }),
        1,
    )
    .unwrap();
    let (session, _, layer_sample) = mosaic_card_fixture();
    let document = session.document();
    let source = &document.manifest()["tracks"][2]["instrument"];
    let state = document
        .staged_plugin_bytes(source["state"].as_str().unwrap())
        .unwrap();
    let mosaic = |slot: u8| Child {
        kind: 17,
        payload: Payload::Bytes(
            ndms_instruments::with_mosaic_program(
                Some(state),
                &MOSAIC_TEST_PROGRAM.replace("bundleSample:0", &format!("bundleSample:{slot}")),
            )
            .unwrap(),
        ),
        ..Child::default()
    };
    let mut drums = RackState::empty(RackKind::Drum);
    drums.chains.push(Chain {
        name: "Mosaic pad".into(),
        trigger: 36,
        instrument: mosaic(2),
        ..Chain::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    for (slot, name) in [(1, "Keep layer"), (0, "Reset layer")] {
        let mut instrument = mosaic(slot);
        let program = if slot == 0 {
            format!("{MOSAIC_TEST_PROGRAM}file bundleSample:1\n")
        } else {
            let path = pad_sample.path().to_str().unwrap();
            format!(
                "{}file {path}\nfile samples:{}\nzone f=1 root=66\nzone f=2 root=67\n",
                MOSAIC_TEST_PROGRAM.replace("bundleSample:0", "%62undleSample%3A1"),
                path.replacen('/', "%2F", 1),
            )
        };
        instrument.payload =
            Payload::Bytes(ndms_instruments::with_mosaic_program(Some(state), &program).unwrap());
        rack.chains.push(Chain {
            name: name.into(),
            instrument,
            ..Chain::default()
        });
    }
    rack.chains.push(Chain {
        name: "Nested pads".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drums)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let (document, reference) = document
        .with_prepared_audio_asset(pad_sample.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][2]["instrument"] = json!({
        "kind": 3,
        "state": reference,
        "mosaicSamples": [
            {"sample": missing},
            {"sample": layer_sample.path()},
            {"sample": pad_sample.path()}
        ]
    });
    let mut test = DesktopTest::with_project(document.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack_id = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let rows = |test: &DesktopTest| {
        test.session().document().manifest()["tracks"][2]["instrument"]["mosaicSamples"].clone()
    };
    let before_rows = rows(&test);
    assert!(
        ndms_storage::save_as(
            test.session().document(),
            &folder.path().join("Missing sample.nota")
        )
        .is_err()
    );
    let rack = test.session().rack_state(rack_id).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Reset layer");
    test.open_control("Mosaic");
    test.open_control("Init");
    assert!(
        test.session()
            .rack_mosaic_zone_layout(rack_id, 1)
            .unwrap()
            .is_empty()
    );
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack_id).unwrap(), rack);
    test.open_control("Mosaic: Dedicated device editor");
    test.until_visible("Dock device editor");
    // The list is Init, the program that is no preset, then the factory sounds
    // (RackCardView.cs:445-453, DeviceChainView.Instruments.cs:156-168).
    test.open_control("Previous preset");

    let after = test.session().rack_state(rack_id).unwrap();
    assert_eq!(rows(&test), json!([before_rows[1], before_rows[2]]));
    assert_eq!(after.chains[0].name, rack.chains[0].name);
    assert_eq!(after.chains[2].name, rack.chains[2].name);
    assert_mosaic_card_defaults(after.chains[1].instrument.payload.bytes());
    assert!(
        test.session()
            .rack_mosaic_zone_layout(rack_id, 1)
            .unwrap()
            .is_empty()
    );
    assert!(
        test.session()
            .command_snapshot()
            .rack_mosaic_zone_sample(rack_id, 0, 0)
            .unwrap()
            .is_some()
    );
    let compacted = folder.path().join("Compacted rack.nota");
    ndms_storage::save_as(test.session().document(), &compacted).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&compacted).unwrap());
    let reopened_rack = reopened
        .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let assert_sample = |sample: ndms_instruments::MosaicZoneSample, expected: f32| {
        let audio = match sample.source {
            ndms_instruments::MosaicWaveformSource::Audio(audio) => audio,
            ndms_instruments::MosaicWaveformSource::Wav(path) => std::sync::Arc::new(
                ndms_media::Audio::read_wav_file(&std::fs::File::open(path).unwrap())
                    .unwrap()
                    .0,
            ),
        };
        assert_eq!(audio.frames[0][0], expected);
    };
    let snapshot = reopened.command_snapshot();
    assert_sample(
        snapshot
            .rack_mosaic_zone_sample(reopened_rack, 0, 0)
            .unwrap()
            .unwrap(),
        0.125,
    );
    assert_sample(
        snapshot
            .rack_mosaic_zone_sample_at(reopened_rack, Some(2), 0, 0)
            .unwrap()
            .unwrap(),
        0.375,
    );

    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack_id).unwrap(), rack);
    assert_eq!(rows(&test), before_rows);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(rows(&test), json!([before_rows[1], before_rows[2]]));
    let kept_layers = test.session().rack_state(rack_id).unwrap();

    test.open_control("Dock device editor");
    test.open_control("Nested pads");
    let (tree, _) = test.until_visible("Drum Rack: Dedicated device editor");
    let docked = controls(&tree, "Mosaic: Dedicated device editor");
    test.open_control("Drum Rack: Dedicated device editor");
    test.until_visible("Dock device editor");
    test.open_control("Chain");
    let (tree, _) = test.frame(vec![]);
    let elsewhere = controls(&tree, "Previous preset");
    // The dock still shows the key of the other chain.
    let key = "Mosaic: Dedicated device editor";
    let mut keys = controls(&tree, key);
    keys.retain(|id| !docked.contains(id));
    assert_eq!(keys.len(), 1);
    assert!(test.press(keys[0]).is_empty());
    let tree = test.until_windows(2);
    let mut previous = controls(&tree, "Previous preset");
    previous.retain(|id| !elsewhere.contains(id));
    assert_eq!(previous.len(), 1);
    let actions = test.press(previous[0]);
    test.dispatch(actions);
    let after = test.session().rack_state(rack_id).unwrap();
    assert_eq!(&after.chains[..2], &kept_layers.chains[..2]);
    assert_eq!(rows(&test), json!([before_rows[1]]));
    let pad = &after.chains[2].instrument.payload.rack().unwrap().chains[0];
    assert_eq!(pad.trigger, 36);
    assert_mosaic_card_defaults(pad.instrument.payload.bytes());
    for zone in [1, 2] {
        assert_sample(
            test.session()
                .command_snapshot()
                .rack_mosaic_zone_sample(rack_id, 0, zone)
                .unwrap()
                .unwrap(),
            0.375,
        );
    }

    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::EditRack {
            rack: rack_id,
            edit: RackEdit::EditMosaic {
                chain: 0,
                edit: ndms_session::MosaicEdit::ResetCard,
            },
        }],
    )]);
    assert!(rows(&test).is_null());
    let bundle = folder.path().join("Reset rack.nota");
    ndms_storage::save_as(test.session().document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reopened_rack = reopened
        .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert!(
        reopened
            .rack_mosaic_zone_layout(reopened_rack, 0)
            .unwrap()
            .is_empty()
    );
    assert!(
        reopened
            .rack_mosaic_zone_layout_at(reopened_rack, Some(2), 0)
            .unwrap()
            .is_empty()
    );
    assert!(reopened.document().manifest()["tracks"][2]["instrument"]["mosaicSamples"].is_null());
    test.dispatch(vec![Action::Undo]);
    assert_eq!(rows(&test), json!([before_rows[1]]));
}

#[test]
fn f1760_the_window_of_a_rack_mosaic_loads_a_factory_sound_into_its_chain() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let state = ndms_instruments::with_mosaic_program(None, "mosaic 1\nname Kept\n").unwrap();
    let mut rack = RackState::empty(RackKind::Instrument);
    for name in ["Keep layer", "Sound layer"] {
        rack.chains.push(Chain {
            name: name.into(),
            instrument: Child {
                kind: 17,
                payload: Payload::Bytes(state.clone()),
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let (document, reference) = project()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1, "name": "Layers", "instrument": {"kind": 3, "state": reference}
    }));
    let mut test = DesktopTest::with_project(document.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack_id = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let before = test.session().rack_state(rack_id).unwrap();
    let name = |test: &DesktopTest, chain| {
        test.session()
            .rack_mosaic_layout_at(rack_id, None, chain)
            .unwrap()
            .name
    };
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Sound layer");
    test.open_control("Mosaic: Dedicated device editor");
    test.until_visible("Dock device editor");
    test.until_visible("Kept");
    let stamp = test.session().stamp();
    // Init comes before the program that is no preset, and the last sound before Init.
    test.open_control("Previous preset");
    assert_eq!(name(&test, 1), "");
    test.open_control("Previous preset");
    let deadline = Instant::now() + Duration::from_secs(60);
    while test.session().stamp().revision == stamp.revision + 1 {
        assert!(Instant::now() < deadline, "the sound never loaded");
        std::thread::sleep(Duration::from_millis(5));
        let (_, actions) = test.frame(vec![]);
        test.dispatch(actions);
    }
    assert_eq!(test.session().stamp().revision, stamp.revision + 2);
    assert_eq!(name(&test, 1), "Warm Pad Filtered");
    test.until_visible("Warm Pad Filtered");
    let after = test.session().rack_state(rack_id).unwrap();
    assert_eq!(after.chains[0], before.chains[0]);
    let values =
        ndms_instruments::parameter_values(17, after.chains[1].instrument.payload.bytes()).unwrap();
    let cutoff = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 17)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "cutoff")
        .unwrap();
    assert_eq!(values[cutoff], 0.55);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(name(&test, 1), "");
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack_id).unwrap(), before);
}

#[test]
fn mosaic_card_init_preserves_loaded_slot_metadata_and_resets_oversized_state() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let (session, _, sample) = mosaic_card_fixture();
    let folder = tempfile::tempdir().unwrap();
    for oversized in [false, true] {
        let mut state = ndms_instruments::with_mosaic_program(None, MOSAIC_TEST_PROGRAM).unwrap();
        let mut row = json!({"sample": sample.path()});
        if oversized {
            let size_at = state.len() - MOSAIC_TEST_PROGRAM.len() - 4;
            state.truncate(size_at);
            let size = 8 * 1024 * 1024 + 1;
            state.extend_from_slice(&(size as u32).to_le_bytes());
            state.extend_from_slice(MOSAIC_TEST_PROGRAM.as_bytes());
            state.resize(size_at + 4 + size, b' ');
        } else {
            row["vendorData"] = json!({"retained": 1});
        }
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument: Child {
                kind: 17,
                payload: Payload::Bytes(state),
                ..Child::default()
            },
            ..Chain::default()
        });
        let (document, reference) = session
            .document()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = document.manifest().clone();
        manifest["tracks"][2]["instrument"] =
            json!({"kind": 3, "state": reference, "mosaicSamples": [row]});
        let document = document.with_manifest(manifest).unwrap();
        let original = folder.path().join(format!("Original {oversized}.nota"));
        ndms_storage::save_as(&document, &original).unwrap();
        let mut opened = ProjectSession::new(ProjectDocument::open(&original).unwrap());
        let rack = opened
            .device_id(opened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let before =
            opened.document().manifest()["tracks"][2]["instrument"]["mosaicSamples"].clone();
        opened
            .apply(
                opened.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::EditMosaic {
                        chain: 0,
                        edit: ndms_session::MosaicEdit::ResetCard,
                    },
                }],
            )
            .unwrap();
        assert!(opened.rack_mosaic_zone_layout(rack, 0).unwrap().is_empty());
        assert_eq!(
            opened.document().manifest()["tracks"][2]["instrument"]["mosaicSamples"],
            before
        );
        let new_path = folder.path().join(format!("Reset {oversized}.nota"));
        ndms_storage::save_as(opened.document(), &new_path).unwrap();
        let saved = ProjectDocument::open(&new_path).unwrap();
        assert_eq!(
            saved.manifest()["tracks"][2]["instrument"]["mosaicSamples"],
            before
        );
    }
}

#[test]
fn child_window_edits_only_the_selected_rack_mosaic_and_rejects_a_removed_chain() {
    use std::sync::Arc;

    use eframe::egui::accesskit::ActionData;
    use ndms_media::Audio;
    use ndms_project::PreparedAudio;
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut state = RackState::empty(RackKind::Instrument);
    for name in ["First layer", "Second layer"] {
        state.chains.push(Chain {
            name: name.into(),
            instrument: Child {
                kind: 17,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let (document, reference) = project()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1,
        "name": "Layered keys",
        "instrument": {"kind": 3, "state": reference}
    }));
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(2).unwrap();
    for (chain, root) in [60, 65].into_iter().enumerate() {
        let sample = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48_000,
                frames: (0..128)
                    .map(|frame| [(frame % 8) as f32 * 0.04; 2])
                    .collect(),
            }),
            1,
        )
        .unwrap();
        let program =
            format!("mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root={root} klo=56 khi=70\n");
        let (preview, _) = session
            .prepare_mosaic_preset(session.stamp(), Some(track), Some(chain), "Synthetic")
            .unwrap()
            .unwrap()
            .prepare(Some(&program), vec![sample], &[])
            .unwrap();
        session.commit_preview(preview).unwrap();
    }

    let mut test = DesktopTest::with_project(session.document().clone());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Second layer");
    test.open_control("Mosaic: Dedicated device editor");
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(
        control(
            &tree,
            "Layered keys · Instrument Rack · Chain 2 · Second layer"
        )
        .is_some()
    );

    let edit = |test: &mut DesktopTest, label, value| {
        let (tree, _) = test.until_visible(label);
        let (field, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label) && node.supports_action(AccessAction::SetValue)
            })
            .expect("Mosaic value is accessible as a numeric control");
        test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: *field,
            data: Some(ActionData::NumericValue(value)),
        })])
        .1
    };
    let before = test.session().rack_state(rack).unwrap();
    let stamp = test.session().stamp();
    let actions = edit(&mut test, "Key low", 52.0);
    assert_eq!(actions.len(), 1);
    test.dispatch(actions);

    let map_edit = test.session().rack_state(rack).unwrap();
    assert_eq!(test.session().stamp().revision, stamp.revision + 1);
    assert_eq!(map_edit.chains[0], before.chains[0]);
    let zones = test.session().rack_mosaic_zone_layout(rack, 1).unwrap();
    assert_eq!(zones[0].root, 65);
    assert_eq!(zones[0].keys, [52, 70]);

    let session = &test.app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    test.app.device_editor.device_meters = crate::playback::DeviceMeters::observe(
        &mut renderer,
        ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        },
    )
    .unwrap();
    renderer
        .queue_live_midi(&[ndms_engine::LiveMidiEvent::new(
            ndms_engine::MidiWireEvent {
                frame_offset: 0,
                track: 2,
                role: 0,
                channel: 0,
                kind: ndms_engine::LiveMidiKind::NoteOn {
                    note_id: 1,
                    pitch: 53,
                    velocity: ndms_midi::normalized_velocity(100),
                },
            },
        )])
        .unwrap();
    let mut audio = [[0.0; 2]; 32];
    renderer.process_live_preview(&mut audio, None);
    assert!(audio.iter().flatten().any(|sample| sample.abs() > 0.001));
    let output = test.ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 850.0),
            )),
            ..Default::default()
        },
        |ctx| {
            test.app.device_editor.show_window(
                ctx,
                session,
                Language::English,
                false,
                &mut Vec::new(),
                |_, _| {},
            )
        },
    );
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape,
        // MosaicViews.cs:275.
        egui::Shape::Rect(rect) if rect.fill == crate::theme::role("Accent")
    )));

    let stamp = test.session().stamp();
    let actions = edit(&mut test, "Sample start", 32.0);
    assert_eq!(actions.len(), 1);
    test.dispatch(actions);
    let after = test.session().rack_state(rack).unwrap();
    assert_eq!(test.session().stamp().revision, stamp.revision + 1);
    assert_eq!(after.chains[0], before.chains[0]);
    let read_markers = |session: &ProjectSession, rack, chain| {
        session
            .command_snapshot()
            .rack_mosaic_zone_sample(rack, chain, 0)
            .unwrap()
            .unwrap()
            .markers
    };
    assert_eq!(
        read_markers(test.session(), rack, 0),
        [0.0, -1.0, -1.0, -1.0]
    );
    assert_eq!(
        read_markers(test.session(), rack, 1),
        [32.0, -1.0, -1.0, -1.0]
    );

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Edited Mosaic rack.nota");
    ndms_storage::save_as(test.session().document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reopened_rack = reopened
        .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(reopened_rack).unwrap(), after);
    assert_eq!(
        reopened.rack_mosaic_zone_layout(reopened_rack, 1).unwrap(),
        zones
    );

    assert_eq!(
        read_markers(&reopened, reopened_rack, 1),
        [32.0, -1.0, -1.0, -1.0]
    );
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), map_edit);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    test.dispatch(vec![Action::Redo]);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), after);
    let late = edit(&mut test, "Key low", 50.0);
    assert_eq!(late.len(), 1);
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::EditRack {
            rack,
            edit: RackEdit::RemoveChain { chain: 1 },
        }],
    )]);
    let remaining = test.session().rack_state(rack).unwrap();
    assert_eq!(remaining.chains, vec![before.chains[0].clone()]);
    assert!(test.session().rack_mosaic_zone_layout(rack, 1).is_err());
    let (tree, actions) = test.frame(vec![]);
    assert!(actions.is_empty());
    assert!(control(&tree, "Dock device editor").is_none());
    test.dispatch(late);
    assert!(test.app.notice.take().unwrap().error);
    assert_eq!(test.session().rack_state(rack).unwrap(), remaining);
}

#[test]
fn nested_drum_mosaic_graphically_edits_only_the_selected_pad() {
    use std::sync::Arc;

    use ndms_media::Audio;
    use ndms_project::PreparedAudio;
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::{MosaicEdit, MosaicZoneEdit};

    let mut doc = project();
    let mut drum = RackState::empty(RackKind::Drum);
    let mut samples = Vec::new();
    for (index, trigger) in [36, 37].into_iter().enumerate() {
        let sample = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48_000,
                frames: vec![[0.125; 2]; 128 * (index + 1)],
            }),
            1,
        )
        .unwrap();
        samples.push(json!({ "sample": sample.path() }));
        doc = doc.with_prepared_audio_asset(sample).unwrap();
        let root = 60 + index;
        let program = format!(
            "mosaic 1
file bundleSample:{index}
group
zone f=0 root={root} klo=56 khi=70
"
        );
        drum.chains.push(Chain {
            trigger,
            instrument: Child {
                kind: 17,
                payload: Payload::Bytes(
                    ndms_instruments::with_mosaic_program(None, &program).unwrap(),
                ),
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain::default());
    root.chains.push(Chain {
        name: "Percussion".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let (doc, state) = doc.with_plugin_state(&root.encode().unwrap()).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1, "name": "Keys", "instrument": {"kind": 3, "state": state, "mosaicSamples": samples}
    }));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Percussion");
    test.open_control("Drum Rack: Dedicated device editor");
    test.until_visible("Dock device editor");
    test.open_control("Chain");
    test.open_control("Mosaic: Device parameters");
    let (tree, gui) = test.until_visible("Dedicated device editor");
    assert!(control(&tree, "Key low").is_none());
    assert!(test.press(gui).is_empty());
    test.until_visible("Sample start");

    let before = test.session().rack_state(rack).unwrap();
    let stamp = test.session().stamp();
    let tile = test
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.width == 1.5
                    && rect.stroke.color == crate::theme::role("AccentBright") =>
            // MosaicViews.cs:238.
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("the nested pad map draws its selected zone");
    let from = tile.left_center();
    let to = from - egui::vec2(tile.width() / 15.0 * 4.0, 0.0);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    assert!(
        test.frame(vec![Event::PointerMoved(from), button(from, true)])
            .1
            .is_empty()
    );
    assert!(test.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    let (_, actions) = test.frame(vec![button(to, false)]);
    let [Action::PanelCommands(expected, commands)] = actions.as_slice() else {
        panic!("the pad drag must commit exactly one edit");
    };
    assert_eq!(*expected, stamp);
    assert_eq!(
        commands.as_slice(),
        &[Command::EditNestedDrumRack {
            rack,
            outer_chain: 1,
            edit: RackEdit::EditMosaic {
                chain: 0,
                edit: MosaicEdit::ZoneStackBounds {
                    index: 0,
                    keys: [52, 70],
                    velocities: [0, 127],
                },
            },
        }]
    );
    let late = Action::PanelCommands(*expected, commands.clone());
    test.dispatch(actions);

    let after = test.session().rack_state(rack).unwrap();
    assert_eq!(test.session().stamp().revision, stamp.revision + 1);
    assert_eq!(after.chains[0], before.chains[0]);
    assert_eq!(
        after.chains[1].instrument.payload.rack().unwrap().chains[1],
        before.chains[1].instrument.payload.rack().unwrap().chains[1]
    );
    let read = |session: &ProjectSession, pad| {
        session
            .rack_mosaic_zone_layout_at(rack, Some(1), pad)
            .unwrap()[0]
    };
    assert_eq!(
        (read(test.session(), 0).root, read(test.session(), 0).keys),
        (60, [52, 70])
    );
    assert_eq!(
        (read(test.session(), 1).root, read(test.session(), 1).keys),
        (61, [56, 70])
    );
    for (pad, frames) in [(0, 128), (1, 256)] {
        let sample = test
            .session()
            .command_snapshot()
            .rack_mosaic_zone_sample_at(rack, Some(1), pad, 0)
            .unwrap()
            .unwrap();
        let ndms_instruments::MosaicWaveformSource::Audio(audio) = sample.source else {
            panic!("Mosaic pad did not select the prepared sample");
        };
        assert_eq!(audio.frames.len(), frames);
    }

    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), after);

    for (outer_chain, chain) in [(0, 0), (1, 2)] {
        let session = test.session();
        assert!(
            session
                .rack_mosaic_zone_layout_at(rack, Some(outer_chain), chain)
                .is_err()
        );
        assert!(
            session
                .preview(
                    session.stamp(),
                    &[Command::EditNestedDrumRack {
                        rack,
                        outer_chain,
                        edit: RackEdit::EditMosaic {
                            chain,
                            edit: MosaicEdit::Zone {
                                index: 0,
                                changes: Some(MosaicZoneEdit {
                                    key_lo: Some(50),
                                    ..Default::default()
                                }),
                            },
                        },
                    }]
                )
                .is_err()
        );
        assert_eq!(session.rack_state(rack).unwrap(), after);
    }

    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![Command::EditNestedDrumRack {
            rack,
            outer_chain: 1,
            edit: RackEdit::RemoveChain { chain: 0 },
        }],
    )]);
    let (tree, actions) = test.frame(vec![]);
    assert!(actions.is_empty());
    // Nota keeps the window without its device (DeviceEditTarget.cs, RackCardView.cs 254).
    assert!(control(&tree, "This device is no longer in the rack.").is_some());
    test.dispatch(vec![late]);
    assert!(test.app.notice.take().unwrap().error);
    let remaining = test.session().rack_state(rack).unwrap();
    assert_eq!(
        remaining.chains[1]
            .instrument
            .payload
            .rack()
            .unwrap()
            .chains,
        vec![before.chains[1].instrument.payload.rack().unwrap().chains[1].clone()]
    );
}

#[test]
fn f2013_rack_sampler_popup_edits_only_its_own_sample_and_rejects_stale_edits() {
    use ndms_instruments::{SamplerPlayback, sampler_controls, sampler_editor_program};
    use ndms_racks::{Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState};

    fn sampler_chain(name: &str, root: i32, trigger: i32, frames: i64) -> Chain {
        Chain {
            name: name.into(),
            trigger,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                channels: 1,
                root,
                loop_enabled: true,
                frames,
                sample_rate: 48_000.0,
                samples: (0..frames)
                    .map(|frame| {
                        if (frames / 4..frames * 3 / 4).contains(&frame) {
                            if frame % 16 < 8 { 0.7 } else { -0.7 }
                        } else {
                            0.0
                        }
                    })
                    .collect(),
            }),
            ..Chain::default()
        }
    }

    for nested in [false, true] {
        let mut root = RackState::empty(RackKind::Instrument);
        let mut samplers = RackState::empty(if nested {
            RackKind::Drum
        } else {
            RackKind::Instrument
        });
        samplers.chains = vec![
            sampler_chain("Selected sampler", 60, if nested { 36 } else { -1 }, 4_800),
            sampler_chain("Untouched sampler", 67, if nested { 37 } else { -1 }, 2_400),
        ];
        samplers.mappings.push(MacroMapping {
            macro_index: 0,
            chain: 0,
            device: -1,
            parameter: 21,
            min: 0.0,
            max: 1.0,
            curve: 0,
        });
        if nested {
            root.chains.push(Chain {
                name: "Percussion".into(),
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(samplers)),
                    ..Child::default()
                },
                ..Chain::default()
            });
        } else {
            root = samplers;
        }
        let (document, state) = project()
            .with_plugin_state(&root.encode().unwrap())
            .unwrap();
        let source_pcm: Vec<[f32; 2]> = (0..960)
            .map(|frame| [0.25 + frame as f32 / 4000.0, -0.5])
            .collect();
        let staged = ndms_project::PreparedAudio::stage(
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: source_pcm.clone(),
            }),
            2,
        )
        .unwrap();
        let source = staged.path().to_str().unwrap().to_owned();
        let document = document.with_prepared_audio_asset(staged).unwrap();
        let mut manifest = document.manifest().clone();
        manifest["tracks"][0]["audioClips"] = json!([
            { "sample": source, "name": "Drop source", "startBeat": 0.0, "gain": 0.5,
              "sourceOffsetFrames": 240, "lengthFrames": 480, "reversed": true }
        ]);
        manifest["tracks"][0]["sessionSlots"] = json!([
            { "scene": 0, "audio": { "sample": source, "name": "Loader source", "gain": 0.5,
              "sourceOffsetFrames": 240, "lengthFrames": 480 } }
        ]);
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type": 1, "name": "Samples", "instrument": {"kind": 3, "state": state}
        }));
        let mut test = DesktopTest::with_project(document.with_manifest(manifest).unwrap());
        test.app.settings.current.language = Language::English;
        let track = test.session().track_id(2).unwrap();
        let rack = test
            .session()
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        test.dispatch(vec![Action::SelectTrack(track)]);
        test.open_control("Instrument Rack");
        if nested {
            test.open_control("Percussion");
            test.open_control("Drum Rack: Dedicated device editor");
            test.until_visible("Dock device editor");
            test.open_control("Chain");
        } else {
            test.open_control("Selected sampler");
        }
        test.open_control("Sampler: Device parameters");
        let (tree, gui) = test.until_visible("Dedicated device editor");
        assert!(control(&tree, "Zoom in").is_none());
        assert!(test.press(gui).is_empty());
        test.until_visible("Zoom in");

        let sample_rack = |rack: RackState| {
            if nested {
                rack.chains[0].instrument.payload.rack().unwrap().clone()
            } else {
                rack
            }
        };
        let before = test.session().rack_state(rack).unwrap();
        let before_samplers = sample_rack(before.clone());
        test.open_control("Next preset");
        let initialized = sample_rack(test.session().rack_state(rack).unwrap());
        let child = &initialized.chains[0];
        let embedded = child.sampler.as_ref().unwrap();
        assert_eq!(Some(embedded), before_samplers.chains[0].sampler.as_ref());
        assert_eq!(
            sampler_controls(
                &embedded.editor_settings(),
                child.instrument.payload.bytes()
            )
            .unwrap()[7],
            0.0
        );
        assert_eq!(initialized.chains[1], before_samplers.chains[1]);
        assert_eq!(initialized.mappings, before_samplers.mappings);

        test.open_control("Device parameters");
        let (tree, _) = test.until_visible("loopstart");
        let id = tree
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.label() == Some("loopstart") && node.supports_action(AccessAction::SetValue))
                    .then_some(*id)
            })
            .expect("loop start is an editable numeric control");
        let (_, actions) = test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: id,
            data: Some(egui::accesskit::ActionData::NumericValue(1.0)),
        })]);
        assert_eq!(actions.len(), 1);
        test.dispatch(actions);
        test.open_control("Next preset"); // One-Shot leaves the sample range and loop mode intact.
        let stamp = test.session().stamp();
        let loop_off = test.session().rack_state(rack).unwrap();
        let sampler = sample_rack(loop_off.clone());
        let child = &sampler.chains[0];
        let parameters = sampler_controls(
            &child.sampler.as_ref().unwrap().editor_settings(),
            child.instrument.payload.bytes(),
        )
        .unwrap();
        assert_eq!(
            [parameters[5], parameters[7], parameters[8]],
            [1.0, 0.0, 1.0]
        );
        test.open_control("Next preset"); // Gated Hold requests a loop with no playable frames.
        assert!(test.app.notice.take().unwrap().error);
        assert_eq!(test.session().stamp(), stamp);
        assert_eq!(test.session().rack_state(rack).unwrap(), loop_off);
        test.dispatch(vec![Action::Undo, Action::Undo, Action::Undo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), before);
        test.open_control("Dedicated device editor");
        test.until_visible("Zoom in");

        let source_track = test.session().track_id(0).unwrap();
        let source_track_before = test.session().document().manifest()["tracks"][0].clone();
        let source_clip = test
            .session()
            .clip_id(source_track, ndms_session::ClipKind::Audio, 0)
            .unwrap();
        let queue_drop = |test: &mut DesktopTest| {
            let point =
                crate::devices_editor::tests::text_position(&test.shapes, "Choose project clip");
            egui::DragAndDrop::set_payload(
                &test.ctx,
                crate::browser::ClipSample {
                    stamp: test.session().stamp(),
                    clip: source_clip,
                },
            );
            // A press in the frame of a move drags the page by that move.
            assert!(test.frame(vec![Event::PointerMoved(point)]).1.is_empty());
            for pressed in [true, false] {
                let button = Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                assert!(test.frame(vec![button]).1.is_empty());
            }
        };
        if nested {
            queue_drop(&mut test);
        } else {
            assert!(test.click_text("Choose project clip").is_empty());
            assert!(test.click_text("Loader source").is_empty());
        }
        let stamp = test.session().stamp();
        assert_eq!(test.session().rack_state(rack).unwrap(), before);
        test.app.tick_card_job(&test.ctx);
        let deadline = Instant::now() + Duration::from_secs(3);
        while test.app.card_job.is_some() {
            assert!(Instant::now() < deadline);
            test.app.tick_card_job(&test.ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        let notice = test.app.notice.take().expect("clip assignment status");
        assert!(!notice.error, "{}", notice.message);
        assert_eq!(test.session().stamp().revision, stamp.revision + 1);
        assert_eq!(
            test.session().document().manifest()["tracks"][0],
            source_track_before
        );
        let imported_rack = test.session().rack_state(rack).unwrap();
        let imported = sample_rack(imported_rack.clone());
        assert_eq!(imported.chains[1], before_samplers.chains[1]);
        assert_eq!(imported.mappings, before_samplers.mappings);
        let sample = imported.chains[0].sampler.as_ref().unwrap();
        assert_eq!((sample.channels, sample.frames, sample.root), (2, 480, 60));
        // ClipAudioExport.cs copies the trimmed source frames. Gain and the 3 ms edge fade
        // belong to clip playback, so neither may be baked into the Sampler's PCM.
        let mut trimmed = source_pcm[240..720].to_vec();
        if nested {
            trimmed.reverse();
        }
        assert_eq!(sample.samples, trimmed.as_flattened());
        let source_audio = |document: &ProjectDocument| {
            let sample = document.manifest()["tracks"][0]["audioClips"][0]["sample"]
                .as_str()
                .unwrap();
            ndms_media::Audio::read(&document.resolve_sample(sample).unwrap())
                .unwrap()
                .frames
        };
        assert_eq!(source_audio(test.session().document()), source_pcm);
        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Imported Rack Sampler.nota");
        ndms_storage::save_as(test.session().document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let id = reopened
            .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(id).unwrap(), imported_rack);
        assert_eq!(source_audio(reopened.document()), source_pcm);
        test.until_visible("Zoom in");
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), before);
        test.dispatch(vec![Action::Redo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), imported_rack);
        test.dispatch(vec![Action::Undo]);
        test.until_visible("Zoom in");

        let marker = test
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.fill == crate::theme::role("BgSunken")
                        && rect.rect.height() == 116.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("embedded sample waveform");
        let from = marker.left_top() + egui::vec2(1.0, 7.0);
        let to = egui::pos2(marker.center().x, from.y);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let stamp = test.session().stamp();
        assert!(
            test.frame(vec![Event::PointerMoved(from), button(from, true)])
                .1
                .is_empty()
        );
        assert!(test.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let (_, actions) = test.frame(vec![button(to, false)]);
        assert_eq!(actions.len(), 1);
        test.dispatch(actions);
        assert_eq!(test.session().stamp().revision, stamp.revision + 1);
        let trimmed = test.session().rack_state(rack).unwrap();
        let edited = sample_rack(trimmed.clone());
        let selected = &edited.chains[0];
        let asset = selected.sampler.as_ref().unwrap();
        assert_eq!(Some(asset), before_samplers.chains[0].sampler.as_ref());
        let values = sampler_controls(
            &asset.editor_settings(),
            selected.instrument.payload.bytes(),
        )
        .unwrap();
        assert_eq!([values[4], values[7], values[8]], [0.5, 0.5, 0.5]);

        test.open_pitch_page();
        let actions = test.click_root_key(61);
        assert!(
            matches!(actions.as_slice(), [Action::PanelCommands(_, commands)]
                if matches!(commands.as_slice(),
                    [Command::EditRack { edit: RackEdit::EditSampler { root: Some(61), .. }, .. }]
                    | [Command::EditNestedDrumRack { edit: RackEdit::EditSampler { root: Some(61), .. }, .. }])
            )
        );
        test.dispatch(actions);
        assert_eq!(
            sample_rack(test.session().rack_state(rack).unwrap()).chains[0]
                .sampler
                .as_ref()
                .unwrap()
                .root,
            61,
        );
        test.until_visible("Dock device editor");
        test.open_control("Sample");
        assert!(test.click_text("Repitch").is_empty());
        let actions = test.click_text("Stretch");
        assert_eq!(actions.len(), 1);
        test.dispatch(actions);
        let after = test.session().rack_state(rack).unwrap();
        let samplers = sample_rack(after.clone());
        assert_eq!(samplers.chains[1], before_samplers.chains[1]);
        assert_eq!(samplers.mappings, before_samplers.mappings);
        let sample = samplers.chains[0].sampler.as_ref().unwrap();
        assert_eq!(sample.root, 61);
        assert_eq!(sample.samples, asset.samples);
        let payload = samplers.chains[0].instrument.payload.bytes();
        assert_eq!(
            sampler_controls(&sample.editor_settings(), payload).unwrap(),
            values
        );
        assert_eq!(
            sampler_editor_program(&sample.editor_settings(), payload)
                .unwrap()
                .playback,
            SamplerPlayback::Stretch,
        );

        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Rack Sampler.nota");
        ndms_storage::save_as(test.session().document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let reopened_rack = reopened
            .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(reopened_rack).unwrap(), after);

        let preset =
            ndms_session::preset::capture_rack(test.session(), track, DeviceKind::Instrument, 0)
                .unwrap();
        let mut fresh = ProjectSession::new(ProjectDocument::new());
        fresh
            .apply(
                fresh.stamp(),
                &[Command::ApplyRackPreset {
                    target: ndms_session::preset::PresetTarget::NewTrack,
                    kind: DeviceKind::Instrument,
                    builtin_kind: 3,
                    preset: std::sync::Arc::new(preset),
                }],
            )
            .unwrap();
        let fresh_rack = fresh
            .device_id(fresh.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(fresh.rack_state(fresh_rack).unwrap(), after);
        let edit = RackEdit::DuplicateChain { chain: 0, index: 1 };
        let duplicate = if nested {
            Command::EditNestedDrumRack {
                rack: fresh_rack,
                outer_chain: 0,
                edit,
            }
        } else {
            Command::EditRack {
                rack: fresh_rack,
                edit,
            }
        };
        fresh.apply(fresh.stamp(), &[duplicate]).unwrap();
        let copied = sample_rack(fresh.rack_state(fresh_rack).unwrap());
        assert_eq!(copied.chains[1], samplers.chains[0]);
        assert_eq!(copied.chains[2], samplers.chains[1]);

        test.dispatch(vec![Action::Undo, Action::Undo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), trimmed);
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), before);
        test.dispatch(vec![Action::Redo, Action::Redo, Action::Redo]);
        assert_eq!(test.session().rack_state(rack).unwrap(), after);

        test.open_pitch_page();
        let late = test.click_root_key(62);
        test.open_control("Sample");
        test.until_visible("Zoom in");
        queue_drop(&mut test);
        assert!(
            matches!(late.as_slice(), [Action::PanelCommands(stamp, commands)]
            if *stamp == test.session().stamp() && !commands.is_empty())
        );
        let edit = RackEdit::RemoveChain { chain: 0 };
        let remove = if nested {
            Command::EditNestedDrumRack {
                rack,
                outer_chain: 0,
                edit,
            }
        } else {
            Command::EditRack { rack, edit }
        };
        test.dispatch(vec![Action::PanelCommands(
            test.session().stamp(),
            vec![remove],
        )]);
        let (tree, actions) = test.frame(vec![]);
        assert!(actions.is_empty());
        // Nota keeps the window without its sampler (RackCardView.cs 505).
        assert!(control(&tree, "This device is no longer in the rack.").is_some());
        test.dispatch(late);
        assert!(test.app.notice.take().unwrap().error);
        test.app.tick_card_job(&test.ctx);
        assert!(test.app.notice.take().unwrap().error);
        assert!(test.app.card_job.is_none());
        let remaining = sample_rack(test.session().rack_state(rack).unwrap());
        assert_eq!(remaining.chains, vec![before_samplers.chains[1].clone()]);
    }
}

#[test]
fn f2013_rack_sampler_replacement_keeps_the_activated_fx_identity() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{ClipKind, PreparedSampleTarget, RackHostedAddress};

    let plugin = ndms_plugins::PluginId::AppleLowPass;
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        effects: vec![Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let source = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.2; 2]; 960],
        }),
        1,
    )
    .unwrap();
    let mut document = ProjectDocument::new()
        .with_prepared_audio_asset(source.clone())
        .unwrap();
    let (with_state, reference) = document
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    document = with_state.with_manifest(json!({
        "formatVersion": 39,
        "tracks": [
            { "type": 0, "audioClips": [{ "sample": source.path(), "startBeat": 0, "lengthFrames": 480 }] },
            { "type": 1, "instrument": { "kind": 3, "state": reference } }
        ]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let address = RackHostedAddress {
        drum: None,
        chain: 0,
        slot: Some(0),
    };
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::ActivateHostedChild {
                    chain: 0,
                    slot: Some(0),
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let fx = session.rack_hosted_id(rack, address).unwrap();
    let before = session.rack_state(rack).unwrap();
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let prepare = session
        .prepare_clip_sample(
            session.stamp(),
            clip,
            PreparedSampleTarget::RackSamplerPopup {
                rack,
                outer_chain: None,
                chain: 0,
            },
        )
        .unwrap();
    session.commit_preview(prepare().unwrap()).unwrap();
    let after = session.rack_state(rack).unwrap();
    assert_eq!(after.chains[0].sampler.as_ref().unwrap().frames, 480);
    assert_eq!(after.chains[0].effects, before.chains[0].effects);

    let assert_binding = |session: &ProjectSession| {
        assert_eq!(session.rack_hosted_id(rack, address), Some(fx));
        let binding = session.hosted_rack_child(track, rack, fx, plugin).unwrap();
        assert_eq!(binding.address, address);
        assert!(!binding.bypassed);
    };
    assert_binding(&session);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    assert_binding(&session);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
    assert_binding(&session);
}

#[test]
fn f1121_rack_children_show_live_envelopes_consort_notes_and_pitch_wheels() {
    use crate::devices_editor::{DeviceEditor, tests::text_position};
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Instrument);
    let kinds = [15, 6, 7, 9, 14, 13, 18, 5, 1, 17, 2];
    let noise_index = |id: &str| {
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == 2)
            .unwrap()
            .parameters
            .iter()
            .position(|p| p.id == id)
            .unwrap()
    };
    for kind in kinds {
        let bytes = match kind {
            2 => {
                // Hold the noise burst through the whole trip around the rack.
                let loud =
                    ndms_instruments::with_parameter_value(2, None, noise_index("noisevol"), 0.75)
                        .unwrap();
                ndms_instruments::with_parameter_value(2, Some(&loud), noise_index("noisea"), 1.)
                    .unwrap()
            }
            17 => ndms_instruments::with_mosaic_program(
                None,
                "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=61 klo=0 khi=127\n",
            )
            .unwrap(),
            _ => vec![],
        };
        rack.chains.push(ndms_racks::Chain {
            instrument: ndms_racks::Child {
                kind,
                payload: ndms_racks::Payload::Bytes(bytes),
                ..Default::default()
            },
            sampler: (kind == 1).then(|| ndms_racks::EmbeddedSample {
                root: 61,
                loop_enabled: true,
                channels: 1,
                frames: 1024,
                sample_rate: 48000.,
                samples: vec![0.1; 1024],
            }),
            ..Default::default()
        });
    }
    let sample = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48000,
            frames: vec![[0.1; 2]; 48000],
        }),
        1,
    )
    .unwrap();
    let row = json!({"sample":sample.path()});
    let (doc, state) = ProjectDocument::new()
        .with_prepared_audio_asset(sample)
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39, "tracks": [{
                "type": 1, "instrument": {"kind": 3, "state": state, "mosaicSamples":[row]},
                "midiClips": [{"startBeat": 0, "lengthBeats": 2, "active": true,
                    "notes": [{"pitch": 61, "start": 0, "length": 1, "velocity": 0.8}]}]
            }]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let tracks = super::array(&session.document().manifest()["tracks"]);
    let parent = super::find_card(&session, track, &tracks[0], device).unwrap();
    let ctx = crate::devices_editor::tests::test_context();
    ctx.set_embed_viewports(true);
    ctx.enable_accesskit();
    let mut editor = DeviceEditor::default();
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    let meters = editor
        .device_meters
        .as_ref()
        .unwrap()
        .rack(&session, track, ndms_engine::RackAddress::Instrument)
        .unwrap()
        .clone();
    let mut preview = crate::devices_editor::VoltBendPreview::default();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    for _ in 0..12 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let mut submitted = Vec::new();
    for (chain, kind) in kinds.into_iter().enumerate() {
        editor.close_windows();
        editor.open_child(
            &ctx,
            parent,
            super::Chain {
                session: &session,
                track,
                tracks,
                node: &tracks[0],
                len: 1,
                language: Language::English,
            },
            super::ChildOpen {
                address: super::ChildAddress::Rack {
                    outer_chain: None,
                    chain,
                    stage: DeviceKind::Instrument,
                    slot: 0,
                },
                mode: super::PageMode::Gui,
            },
        );
        let mut draw = |events| {
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 2100.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let mut actions = Vec::new();
                    editor.show_window(
                        ctx,
                        &session,
                        Language::English,
                        false,
                        &mut actions,
                        |_, _| {},
                    );
                    submitted.extend(actions);
                    preview.update(ctx, Some(&mut control), Some(&session), true);
                },
            );
            audio.process(&mut [[0.0; 2]; 128]);
            assert_eq!(control.delivered_controller(0, 128), None);
            out
        };
        draw(vec![]);
        draw(vec![]);
        let mut out = draw(vec![]);
        if kind == 17 {
            let mut scope = [0.; 138];
            assert_eq!(meters.instrument_scope(chain, &mut scope), 138);
            assert_ne!(scope[136], 4., "Mosaic idle {scope:?}");
            // The map and zone tools fill the initial viewport.
            let zones = text_position(&out.shapes, "Zones");
            draw(vec![
                Event::PointerMoved(zones),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -800.),
                    modifiers: Modifiers::NONE,
                },
            ]);
            out = draw(vec![]);
        }
        if chain == 2 {
            // Bass keeps its two envelopes on the Mod page: BassInstrumentCard.cs:44.
            let page = text_position(&out.shapes, "Mod");
            let button = |pressed| Event::PointerButton {
                pos: page,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(vec![Event::PointerMoved(page), button(true), button(false)]);
            out = draw(vec![]);
        }
        if chain == 0 {
            text_position(&out.shapes, &crate::editor::note_name(61));
            text_position(&out.shapes, "Osc · Mix");
        }
        if chain == 2 {
            text_position(&out.shapes, "Mod wheel");
            text_position(&out.shapes, "±2 st");
            assert_eq!(out.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if (c.radius - 3.2).abs() < 0.01)).count(), 2);
            let tree = out.platform_output.accesskit_update.unwrap();
            let bounds = tree
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some("Pitch bend") && !node.is_disabled())
                        .then(|| node.bounds())
                        .flatten()
                })
                .expect("rack pitch wheel");
            let pos = egui::pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                bounds.y0 as f32 + 9.0,
            );
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            let pitch = || {
                let mut values = [0.; 6];
                assert_eq!(meters.instrument_scope(chain, &mut values), 6);
                values[4]
            };
            draw(vec![Event::PointerMoved(pos), button(true)]);
            assert!(pitch() > 0.6);
            draw(vec![]);
            assert!(pitch() > 0.6);
            draw(vec![button(false)]);
            assert_eq!(pitch(), 0.5);
            assert_eq!(session.stamp(), stamp);
        } else if matches!(kind, 1 | 5 | 6 | 9 | 14 | 15) {
            let at = text_position(&out.shapes, "Env");
            let click = |pressed| Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(vec![Event::PointerMoved(at), click(true), click(false)]);
            let env = draw(vec![]);
            text_position(&env.shapes, "Exp");
            assert_eq!(env.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if (c.radius - 3.2).abs() < 0.01)).count(), if matches!(kind,1|9) {1} else {2},"kind {kind}");
        } else {
            let expected = match kind {
                2 | 17 => 1,
                18 => 3,
                _ => 2,
            };
            assert_eq!(out.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if (c.radius - 3.2).abs() < 0.01)).count(),expected,"kind {kind}");
            let at = text_position(&out.shapes, "Exp");
            if kind == 2 {
                let click = |pressed| Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                draw(vec![Event::PointerMoved(at), click(true), click(false)]);
            }
        }
    }
    assert_eq!(submitted.len(), 1, "{submitted:?}");
    let before = session.rack_state(device).unwrap();
    session.apply(session.stamp(), &submitted).unwrap();
    let after = session.rack_state(device).unwrap();
    let noise = kinds.len() - 1;
    assert_eq!(before.chains[..noise], after.chains[..noise]);
    let physical =
        ndms_instruments::parameter_values(2, after.chains[noise].instrument.payload.bytes())
            .unwrap();
    assert_eq!(physical[noise_index("noiseenvexp")], 1.);
    assert_eq!(physical[noise_index("noisea")], 1.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), after);
}

#[test]
fn f1257_nested_consort_filters_and_mixer_edit_only_the_open_pad() {
    let project = child_project_with_pad(
        ndms_racks::Child {
            kind: 15,
            ..Default::default()
        },
        vec![],
    );
    let mut test = DesktopTest::with_project(project);
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    for label in [
        "Instrument Rack",
        "Percussion",
        "Drum Rack: Dedicated device editor",
        "Chain",
        "Consort: Dedicated device editor",
    ] {
        test.open_control(label);
    }
    let before = test.session().rack_state(rack).unwrap();
    let mut expected = ndms_instruments::parameter_values(15, None).unwrap();
    for (label, param) in [
        ("Mixer drive", Some(38)),
        ("Filters", None),
        ("Bass comp", Some(45)),
    ] {
        test.until_visible(label);
        let edits = test.click_text(label);
        assert_eq!(edits.len(), usize::from(param.is_some()), "{label}");
        test.dispatch(edits);
        if let Some(index) = param {
            expected[index] = 1.;
        }
    }
    let after = test.session().rack_state(rack).unwrap();
    assert_eq!(after.chains[0], before.chains[0]);
    assert_eq!(after.chains[2], before.chains[2]);
    let drum = after.chains[1].instrument.payload.rack().unwrap();
    let selected = &drum.chains[0].instrument;
    assert_eq!(selected.kind, 15);
    assert_eq!(
        ndms_instruments::parameter_values(15, selected.payload.bytes()).unwrap(),
        expected
    );
    test.dispatch(vec![Action::Undo, Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    test.dispatch(vec![Action::Redo, Action::Redo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), after);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("consort-pad.nota");
    ndms_storage::save_as(test.session().document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = reopened
        .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(id).unwrap(), after);
}

#[test]
fn saved_bass_pad_opens_its_panel_and_edits_only_the_nested_instrument() {
    let project = child_project_with_pad(
        ndms_racks::Child {
            kind: 7,
            ..Default::default()
        },
        vec![],
    );
    let mut test = DesktopTest::with_project(project);
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Percussion");
    test.open_control("Drum Rack: Dedicated device editor");
    test.until_visible("Dock device editor");
    test.open_control("Chain");
    test.open_control("Bass: Dedicated device editor");
    test.until_visible("Mod wheel");
    let before = test.session().rack_state(rack).unwrap();
    let edits = test.click_text("±12");
    assert_eq!(edits.len(), 1);
    test.dispatch(edits);
    let after = test.session().rack_state(rack).unwrap();
    assert_eq!(after.chains[0], before.chains[0]);
    assert_eq!(after.chains[2], before.chains[2]);
    let drum = after.chains[1].instrument.payload.rack().unwrap();
    let selected = &drum.chains[0].instrument;
    assert_eq!(selected.kind, 7);
    let params = ndms_instruments::parameter_values(7, selected.payload.bytes()).unwrap();
    assert_eq!(&params[34..37], &[0.5, 1., 0.]);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), after);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Bass.nota");
    ndms_storage::save_as(test.session().document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = reopened
        .device_id(reopened.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(id).unwrap(), after);
}

#[test]
fn pentad_rack_editor_switches_between_gui_and_named_params_and_preserves_siblings() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    let mut rack = RackState::empty(RackKind::Instrument);
    for (name, kind) in [("Layer", 14), ("Spare", 0)] {
        rack.chains.push(Chain {
            name: name.into(),
            instrument: Child {
                kind,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    let (doc, state) = project()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":1,"name":"Lab","instrument":{"kind":3,"state":state}
    }));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let parent = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Layer");
    test.open_control("Pentad: Device parameters");
    test.until_visible("Voice Count");
    test.open_control("Dedicated device editor");
    test.until_visible("Oscillators");
    test.open_control("Poly Mod");
    test.open_control("Osc A PW");
    let edited = test.session().rack_state(parent).unwrap();
    let mut expected = rack.clone();
    expected.chains[0].instrument = edited.chains[0].instrument.clone();
    assert_eq!(edited, expected);
    let data = ndms_instruments::parameter_values(14, edited.chains[0].instrument.payload.bytes())
        .unwrap();
    assert_eq!(data[74], 1.);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(parent).unwrap(), rack);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_state(parent).unwrap(), edited);
}

#[test]
fn rack_chamber_drop_is_bound_to_the_open_editor_until_the_ir_is_ready() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: "Room FX".into(),
        effects: vec![
            Child {
                kind: 4,
                ..Default::default()
            },
            Child {
                kind: 20,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let (doc, state) = project()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"][0]["state"] = json!(state);
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Room FX");
    test.open_control("Chamber: Dedicated device editor");
    test.until_visible("Load IR…");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private.wav");
    let mut frames = vec![[0.0; 2]; 1024];
    frames[0] = [0.5, -0.25];
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let before = test.session().stamp();
    let begin = |test: &mut DesktopTest, path: &std::path::Path, external| {
        let (tree, _) = test.frame(vec![]);
        let bounds = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Impulse response · Drag to trim · Double-click to reset"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        let point = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        );
        if external {
            let (_, edits) = test.frame_with_drops(
                vec![Event::PointerMoved(point)],
                vec![egui::DroppedFile {
                    path: Some(path.to_owned()),
                    ..Default::default()
                }],
            );
            assert!(edits.is_empty());
        } else {
            let button = |pressed| Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            test.frame(vec![Event::PointerMoved(point), button(true)]);
            egui::DragAndDrop::set_payload(
                &test.ctx,
                crate::browser::BrowserAudio(path.to_owned()),
            );
            test.frame(vec![Event::PointerMoved(point)]);
            let (_, edits) = test.frame(vec![button(false)]);
            assert!(edits.is_empty());
        }
        let request = test
            .app
            .device_editor
            .effect_request
            .take()
            .expect("rack IR request");
        test.app.card_request(&test.ctx, request).unwrap();
        assert!(test.app.card_job.is_some());
    };
    let finish = |test: &mut DesktopTest, error| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while test.app.card_job.is_some() {
            assert!(Instant::now() < deadline);
            test.app.tick_card_job(&test.ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        let notice = test.app.notice.take().unwrap();
        assert_eq!(notice.error, error, "{}", notice.message);
    };
    begin(&mut test, &path, false);
    finish(&mut test, false);
    assert_eq!(test.session().stamp().revision, before.revision + 1);
    let loaded = test.session().rack_state(test.rack).unwrap();
    assert_eq!(loaded.chains[0].effects[0], rack.chains[0].effects[0]);
    let chamber = &loaded.chains[0].effects[1];
    assert_eq!(chamber.params[6], 1.0);
    assert_eq!(&chamber.payload.bytes().unwrap()[16..24], b"Sample 2");
    test.until_visible("Load IR…");
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), rack);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), loaded);
    test.until_visible("Load IR…");
    crate::devices_editor::tests::text_position(&test.shapes, "48 kHz · stereo");
    crate::devices_editor::tests::text_position(&test.shapes, "Sample 2");
    assert!(
        crate::devices_editor::tests::find_text_position(&test.shapes, "IR waveform unavailable")
            .is_none()
    );
    // The codec fixtures are sparse synthetic impulses, with four distinct
    // convolution paths in the FLAC and a gapless mono impulse in the MP3.
    for (filename, bytes, label, channels) in [
        (
            "quad.flac",
            include_bytes!("../../../../../crates/import/tests/fixtures/chamber-quad.flac")
                .as_slice(),
            "48 kHz · 4-ch",
            4,
        ),
        (
            "mono.mp3",
            include_bytes!("../../../../../crates/import/tests/fixtures/impulses.mp3").as_slice(),
            "44.1 kHz · mono",
            1,
        ),
    ] {
        let source = dir.path().join(filename);
        std::fs::write(&source, bytes).unwrap();
        begin(&mut test, &source, true);
        finish(&mut test, false);
        std::fs::remove_file(source).unwrap();
        test.until_visible("Load IR…");
        crate::devices_editor::tests::text_position(&test.shapes, label);
        let state = test.session().rack_state(test.rack).unwrap();
        let bytes = state.chains[0].effects[1].payload.bytes().unwrap();
        let preview = ndms_effects::ChamberIrPreview::from_state(bytes)
            .unwrap()
            .unwrap();
        assert_eq!(preview.channels, channels);
        assert!(preview.peaks.contains(&1.0));
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().rack_state(test.rack).unwrap(), loaded);
    }
    begin(&mut test, &path, true);
    test.app.device_editor.close_windows();
    finish(&mut test, true);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), loaded);
}

#[test]
fn f1547_rack_vocoder_keeps_its_internal_carrier_across_size_changes() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    for kind in [RackKind::Audio, RackKind::Instrument] {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            name: "Test voice".into(),
            instrument: if kind == RackKind::Instrument {
                Child {
                    kind: 0,
                    ..Default::default()
                }
            } else {
                Child::default()
            },
            effects: vec![Child {
                kind: 26,
                ..Default::default()
            }],
            ..Default::default()
        });
        let (doc, state) = project()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut data = doc.manifest().clone();
        if kind == RackKind::Audio {
            data["tracks"][0]["devices"][0]["state"] = json!(state);
        } else {
            data["tracks"].as_array_mut().unwrap().push(json!({
                "type":1, "name":"Keys", "instrument":{"kind":3,"state":state}
            }));
        }
        let mut test = DesktopTest::with_project(doc.with_manifest(data).unwrap());
        test.app.settings.current.language = Language::English;
        let id = if kind == RackKind::Audio {
            test.open_control("Audio Effect Rack");
            test.rack
        } else {
            let track = test.session().track_id(2).unwrap();
            test.dispatch(vec![Action::SelectTrack(track)]);
            test.open_control("Instrument Rack");
            test.session()
                .device_id(track, DeviceKind::Instrument, 0)
                .unwrap()
        };
        test.open_control("Test voice");
        test.open_control("Vocoder: Dedicated device editor");
        let (tree, _) = test.until_visible("Dock device editor");
        // The carrier menu also works inside a rack (VocoderDeviceBody.cs:152-215).
        assert!(control(&tree, "Carrier track").is_some());
        let before = test.session().rack_state(id).unwrap();
        for (button, carrier, view) in [("Noise", 0.5, 0.), ("S", 0.5, 1.), ("Saw", 0., 1.)] {
            let edits = test.click_text(button);
            assert_eq!(edits.len(), 1, "{kind:?} {button}");
            test.dispatch(edits);
            test.until_visible("Dock device editor");
            let state = test.session().rack_state(id).unwrap();
            let params = &state.chains[0].effects[0].params;
            assert_eq!(params[8], carrier);
            assert_eq!(params.get(15).copied().unwrap_or_default(), view);
        }
        test.dispatch(vec![Action::Undo, Action::Undo, Action::Undo]);
        assert_eq!(test.session().rack_state(id).unwrap(), before);
        test.dispatch(vec![Action::Redo]);
        assert_eq!(
            test.session().rack_state(id).unwrap().chains[0].effects[0].params[8],
            0.5
        );
    }
}

#[test]
fn f1659_master_rack_plugin_is_approved_from_its_card_and_again_after_reopening() {
    use ndms_plugins::{BinaryFormat, PluginId, StagedBinary};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    const ALLOW: &str = "Allow this plug-in to process audio";
    let directory = tempfile::tempdir().unwrap();
    let fixture = directory
        .path()
        .join(if cfg!(windows) { "Gain.dll" } else { "Gain.so" });
    std::fs::write(&fixture, b"synthetic binary identity").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &fixture)
        .unwrap()
        .approve();
    let plugin = PluginId::Vst2(42);
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            payload: Payload::Bytes(b"saved gain".to_vec()),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (document, reference) = project()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] =
        json!([{"builtinKind": 1}, {"builtinKind": 5, "state": reference}]);
    let mut test = DesktopTest::with_project(document.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let open = |test: &mut DesktopTest, suffix: &str| {
        let generation = test.session().stamp().generation;
        test.app.device_editor.plugins.seed_reviewed_test_plugin(
            generation,
            plugin,
            false,
            binary.clone(),
        );
        test.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .select_master();
        test.app.show_devices_detail();
        let rack = test
            .session()
            .device_id(TrackId::MASTER, DeviceKind::Audio, 1)
            .unwrap();
        test.open_control("Audio Effect Rack");
        test.open_control("Chain 1");
        test.open_control(&format!("{plugin}{suffix}"));
        rack
    };
    let approve = |test: &mut DesktopTest| {
        let (_, allow) = test.until_visible(ALLOW);
        assert!(test.press(allow).is_empty());
        let (request, binary) = test
            .app
            .device_editor
            .take_rack_hosted_request(true)
            .unwrap();
        test.dispatch(vec![Action::RackHosted(request, binary)]);
    };
    let active = |test: &DesktopTest| {
        test.app
            .playback
            .hosted_plan(test.session())
            .unwrap()
            .is_active()
    };

    let rack = open(&mut test, " · Bypassed");
    assert!(!active(&test));
    approve(&mut test);
    assert!(active(&test));
    let device = test.session().rack_effect_id(rack, 0, 0).unwrap();
    assert!(
        test.app
            .playback
            .rack_hosted_approvals(test.session())
            .contains_key(&device)
    );
    test.dispatch(vec![Action::Undo]);
    assert!(!active(&test));
    assert_eq!(test.session().rack_state(rack).unwrap(), state);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.session().rack_effect_id(rack, 0, 0), Some(device));
    assert!(!active(&test), "Redo must not restore an approval");
    approve(&mut test);
    assert!(active(&test));

    let path = directory.path().join("Master.nota");
    ndms_storage::save_as(test.session().document(), &path).unwrap();
    test.app
        .replace(ProjectDocument::open(&path).unwrap(), &test.ctx);
    test.app.inspector = Inspector::Devices;
    let rack = open(&mut test, "");
    let saved = test.session().rack_state(rack).unwrap();
    assert!(!saved.chains[0].effects[0].bypassed);
    assert_eq!(
        saved.chains[0].effects[0].payload,
        state.chains[0].effects[0].payload
    );
    assert!(!active(&test));
    approve(&mut test);
    assert!(active(&test));
}

#[test]
fn a_grain_inside_a_rack_opens_its_own_card() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    // The pinned rack builds the instrument's whole card in its window: RackCardView.cs:229-262.
    let grain = |name: &str| Chain {
        name: name.into(),
        instrument: Child {
            kind: 10,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![grain("Built in"), grain("Cloud")];
    let sample = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.3; 2]; 12_000],
        }),
        1,
    )
    .unwrap();
    let row = json!({"deviceIndex": -1, "chain": 1, "rootNote": 51, "sample": sample.path()});
    let (doc, state) = project()
        .with_prepared_audio_asset(sample)
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1, "name": "Keys",
        "instrument": {"kind": 3, "state": state, "rackGrainSamples": [row]}
    }));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    let rack = test
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Cloud");
    test.open_control("Grain: Dedicated device editor");
    // This chain's own sample and root, not the built-in pad of the other one.
    test.until_visible("0.25 s · 48.0 kHz");
    test.open_control("Pitch");
    test.until_visible(&crate::editor::note_name(51));
    let (_, coarse) = test.until_visible("Coarse");
    let coarse = {
        let (tree, _) = test.frame(vec![]);
        tree.nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some("Coarse") && node.supports_action(AccessAction::SetValue)
            })
            .map_or(coarse, |(id, _)| *id)
    };
    let before = test.session().rack_state(rack).unwrap();
    let actions = test
        .frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::SetValue,
            target: coarse,
            data: Some(egui::accesskit::ActionData::NumericValue(0.75)),
        })])
        .1;
    assert_eq!(actions.len(), 1);
    test.dispatch(actions);
    let index = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 10)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "coarse")
        .unwrap();
    let read = |state: &RackState, chain: usize| {
        ndms_instruments::parameter_values(10, state.chains[chain].instrument.payload.bytes())
            .unwrap()[index]
    };
    let after = test.session().rack_state(rack).unwrap();
    assert_eq!((read(&after, 0), read(&after, 1)), (read(&before, 0), 0.75));
    assert_eq!(after.chains[0], before.chains[0]);

    let folder = tempfile::tempdir().unwrap();
    let path = folder
        .path()
        .canonicalize()
        .unwrap()
        .join("Rack Grain.nota");
    ndms_storage::save_as(test.session().document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(2).unwrap();
    let saved = reopened
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(read(&reopened.rack_state(saved).unwrap(), 1), 0.75);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().rack_state(rack).unwrap(), before);
}
