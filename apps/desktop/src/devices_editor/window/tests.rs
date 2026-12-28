// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Context, Event, Key, Modifiers, RawInput, Rect,
    accesskit::{Action as AccessAction, ActionRequest, NodeId, TreeUpdate},
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::json;

use crate::{Action, Desktop, Inspector, Modal, Transition, settings::Language};

const POP_OUT: &str = "Audio Effect Rack: このデバイスを別ウィンドウで開く";
const DOCK: &str = "デバイスエディターをドックに戻す";
const ADD_CHAIN: &str = "Add chain";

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
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 850.0),
                )),
                events,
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

    fn until_visible(&mut self, label: &str) -> (TreeUpdate, NodeId) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (tree, actions) = self.frame(vec![]);
            assert!(actions.is_empty());
            if let Some(id) = control(&tree, label) {
                return (tree, id);
            }
            assert!(Instant::now() < deadline, "Missing control {label:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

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
        for pressed in [true, false] {
            let (_, actions) = self.frame(vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
            if !actions.is_empty() {
                return actions;
            }
        }
        Vec::new()
    }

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
fn rack_mosaic_only_offers_a_gui_for_direct_instrument_chains() {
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
    assert_eq!(modes(None, RackKind::Drum), &[PageMode::Params]);
    assert_eq!(modes(Some(0), RackKind::Drum), &[PageMode::Params]);
}

#[test]
fn rack_child_without_a_dedicated_editor_opens_only_params() {
    let mut test = DesktopTest::with_project(child_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Warm layer");
    let (tree, params) = test.until_visible("Aurora: Device parameters");
    assert!(control(&tree, "Aurora: Dedicated device editor").is_none());
    assert!(test.press(params).is_empty());
    let (tree, _) = test.until_visible("Dock device editor");
    assert!(control(&tree, "Dedicated device editor").is_none());
    assert!(control(&tree, "Keys · Instrument Rack · Chain 3 · Warm layer").is_some());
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
    assert!(control(&tree, "Dock device editor").is_none());
    test.dispatch(late);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), moved);
    assert!(test.app.notice.take().unwrap().error);
}

#[test]
fn child_window_closes_when_undo_reorders_identical_compressors_with_different_routes() {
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
        control(&tree, "Dock device editor").is_none(),
        "Undo moved the routed compressor back to slot 0. Slot 1 must no longer be editable."
    );
    let stamp = test.session().stamp();
    test.dispatch(late_bypass);
    test.dispatch(late_preset);
    assert_eq!(test.session().stamp(), stamp);
    assert!(test.app.notice.take().unwrap().error);
    assert_eq!(test.session().rack_state(test.rack).unwrap(), audio);
}

#[test]
fn child_window_closes_after_an_unrecognized_edit_even_when_the_child_is_unchanged() {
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
    assert!(control(&tree, "Dock device editor").is_none());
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
    test.open_control("FX");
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
            .seed_reviewed_test_instrument(generation, plugin, binary);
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
                let chosen = super::controls::picker(
                    ui,
                    Language::English,
                    DeviceKind::Instrument,
                    0,
                    "synth/Warm Pad",
                    "Warm Pad",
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
        egui::Shape::Rect(rect) if rect.fill == crate::theme::color(crate::theme::AMBER).gamma_multiply(0.9)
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
