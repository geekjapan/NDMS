// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use eframe::egui::{self, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, SessionError};
use serde_json::json;

use crate::settings::Language;
use crate::studio::{StudioInput, StudioState};

mod cables;
mod cv;
mod master;
mod modulate;
mod modulators;
mod racks;
mod routes;
mod scope;
mod search;
mod status;
mod track;
mod zoom;

fn project(tracks: serde_json::Value) -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    document.with_manifest(manifest).unwrap()
}

struct Surface {
    ctx: egui::Context,
    tree: accesskit::TreeUpdate,
    shapes: Vec<egui::epaint::ClippedShape>,
    studio: StudioState,
    devices: crate::devices_editor::DeviceEditor,
    selected: Option<ndms_session::TrackId>,
    editable: bool,
    language: Language,
}

impl Surface {
    fn new(session: &ProjectSession) -> Self {
        Self::with_studio(session, StudioState::default())
    }

    fn with_studio(session: &ProjectSession, mut studio: StudioState) -> Self {
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let selected = session.track_id(0);
        let mut devices = Default::default();
        let (_, output) = frame(
            &ctx,
            &mut studio,
            session,
            selected,
            &mut devices,
            (None, true, Language::English),
            vec![],
        );
        let mut surface = Self {
            ctx,
            tree: output.platform_output.accesskit_update.unwrap(),
            shapes: output.shapes,
            studio,
            devices,
            selected,
            editable: true,
            language: Language::English,
        };
        if surface.studio.routing.view != super::View::Global {
            surface.click(session, "Routing graph");
            surface.frame(session, vec![]);
        }
        surface
    }

    fn frame(&mut self, session: &ProjectSession, events: Vec<egui::Event>) -> StudioInput {
        self.frame_with_cv(session, None, events)
    }

    fn frame_with_cv(
        &mut self,
        session: &ProjectSession,
        cv: Option<crate::playback::cv_monitors::CvReadback<'_>>,
        events: Vec<egui::Event>,
    ) -> StudioInput {
        let (input, output) = frame(
            &self.ctx,
            &mut self.studio,
            session,
            self.selected,
            &mut self.devices,
            (cv, self.editable, self.language),
            events,
        );
        self.tree = output.platform_output.accesskit_update.unwrap();
        self.shapes = output.shapes;
        input
    }

    fn node(&self, name: &str) -> (accesskit::NodeId, &accesskit::Node) {
        self.tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .map(|(id, node)| (*id, node))
            .unwrap_or_else(|| panic!("missing graph control {name}"))
    }

    fn click(&mut self, session: &ProjectSession, name: &str) -> StudioInput {
        let target = self.node(name).0;
        self.frame(
            session,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                },
            )],
        )
    }

    fn bounds(&self, name: &str) -> egui::Rect {
        let bounds = self.node(name).1.bounds().unwrap();
        egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    }

    fn drag(&mut self, session: &ProjectSession, from: egui::Pos2, to: egui::Pos2) -> Vec<Command> {
        let mut commands = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(from)],
            vec![pointer(from, true)],
            vec![egui::Event::PointerMoved(from.lerp(to, 0.5))],
            vec![egui::Event::PointerMoved(to)],
            vec![pointer(to, false)],
        ] {
            commands.extend(self.frame(session, events).commands);
        }
        commands
    }

    fn patch(&mut self, session: &ProjectSession, from: &str, to: &str) -> Vec<Command> {
        self.drag(
            session,
            self.bounds(from).center(),
            self.bounds(to).center(),
        )
    }
}

fn frame(
    ctx: &egui::Context,
    studio: &mut StudioState,
    session: &ProjectSession,
    selected: Option<ndms_session::TrackId>,
    devices: &mut crate::devices_editor::DeviceEditor,
    (cv, editable, language): (
        Option<crate::playback::cv_monitors::CvReadback<'_>>,
        bool,
        Language,
    ),
    events: Vec<egui::Event>,
) -> (StudioInput, egui::FullOutput) {
    let mut input = StudioInput::default();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 860.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                input = studio.show_modular(
                    ui,
                    session,
                    selected,
                    None,
                    language,
                    crate::studio::ModularCards {
                        headers: None,
                        shortcuts: Some(&Default::default()),
                        activity: None,
                        editor: devices,
                        editable,
                        cv_readback: cv,
                    },
                );
            });
        },
    );
    (input, output)
}

fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires sibling scanner and self-built VST fixtures"]
fn f0442_plugin_jack_tracks_scanned_class_even_without_project_edits() {
    use ndms_plugins::BinaryFormat;
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source"},
        {"type":0,"name":"Sink","devices":[
            {"builtinKind":-1,"pluginName":"Stereo","pluginId":"vst3:4e444d53544553544741494e56335431"},
            {"builtinKind":-1,"pluginName":"Plain","pluginId":"vst2:4e444732"}
        ]}
    ])));
    let mut graph = Surface::new(&session);
    let stamp = session.stamp();
    let jack = "Stereo · Sidechain in";
    let has = |surface: &Surface, name: &str| {
        surface
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
    };
    assert!(!has(&graph, jack));
    graph
        .devices
        .scan_test_effect(&session, BinaryFormat::Vst2, "NDMS_TEST_VST2_FIXTURE");
    graph
        .devices
        .scan_test_effect(&session, BinaryFormat::Vst3, "NDMS_TEST_VST3_KEY");
    graph.frame(&session, vec![]);
    assert!(has(&graph, jack));
    assert!(!has(&graph, "Plain · Sidechain in"));
    assert_eq!(stamp, session.stamp());
    graph.selected = session.track_id(1);
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    assert!(
        has(&graph, "1 · Stereo"),
        "{:?}",
        graph
            .tree
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or(n.value()))
            .collect::<Vec<_>>()
    );
    assert!(!has(
        &graph,
        "No top-level sidechain-capable effects on this track."
    ));
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    let commands = graph.patch(&session, "Source · Output · Sidechain out", jack);
    assert_eq!(commands.len(), 1);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let saved = session.document().manifest().clone();
    assert_eq!(saved["tracks"][1]["devices"][0]["sidechainSource"], 0);
    graph.frame(&session, vec![]);
    graph
        .devices
        .scan_test_effect(&session, BinaryFormat::Vst3, "NDMS_TEST_VST3_FIXTURE");
    graph.frame(&session, vec![]);
    assert!(!has(&graph, jack));
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    assert!(has(
        &graph,
        "No top-level sidechain-capable effects on this track."
    ));
    assert_eq!(session.document().manifest(), &saved);
    session.undo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &saved);
}

#[test]
fn patches_main_send_and_sidechain_through_session_validation_and_undo() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source"},
        {"type":0, "name":"Sink", "devices":[{"name":"Compressor", "builtinKind":1}]},
        {"type":2, "name":"Room", "returnIndex":0}
    ])));
    let mut graph = Surface::new(&session);
    assert!(graph.click(&session, "Sink · Output").select_track == session.track_id(1));
    for (source, target, field, expected) in [
        (
            "Source · Output · Main out",
            "Sink · Input · Audio in",
            "/0/mainOutput",
            json!(1),
        ),
        (
            "Source · Output · Send out",
            "Room · Input · Audio in",
            "/0/sends/0",
            json!(1.0),
        ),
        (
            "Source · Output · Sidechain out",
            "Compressor · Sidechain in",
            "/1/devices/0/sidechainSource",
            json!(0),
        ),
    ] {
        graph.frame(&session, vec![]);
        let before = session.document().manifest().clone();
        let commands = graph.patch(&session, source, target);
        assert_eq!(commands.len(), 1, "{source} → {target}");
        session.apply_manual(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"].pointer(field),
            Some(&expected)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    let commands = graph.patch(&session, "Source · Output · Main out", "Master · Audio in");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["mainOutput"], -2);
    session.undo(session.stamp()).unwrap();
    graph.frame(&session, vec![]);

    let commands = graph.patch(
        &session,
        "Source · Output · Send out",
        "Sink · Input · Audio in",
    );
    assert!(commands.is_empty());
    let commands = graph.patch(
        &session,
        "Source · Output · Main out",
        "Sink · Input · Audio in",
    );
    session.apply(session.stamp(), &commands).unwrap();
    graph.frame(&session, vec![]);
    let commands = graph.patch(
        &session,
        "Sink · Output · Main out",
        "Source · Input · Audio in",
    );
    let stamp = session.stamp();
    assert_eq!(commands.len(), 1);
    assert!(matches!(
        session.apply(stamp, &commands),
        Err(SessionError::InvalidEdit(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest()["tracks"][0]["mainOutput"], 1);
}

#[test]
fn midi_patch_hint_cancel_and_replace_keep_the_other_source_and_history() {
    let mut session = ProjectSession::new(project(json!([
        {"type":1,"name":"Keys"},
        {"type":1,"name":"Pads"},
        {"type":1,"name":"Lead","instrument":{"kind":0,"name":"Voice"},"midiFromTracks":[0,1]},
        {"type":1,"name":"New keys"}
    ])));
    let mut graph = Surface::new(&session);
    let from = graph.bounds("Keys · Input · MIDI out").center();
    let input = "Voice · MIDI in";
    let to = graph.bounds(input).center();
    for events in [
        vec![egui::Event::PointerMoved(from)],
        vec![pointer(from, true)],
        vec![egui::Event::PointerMoved(from.lerp(to, 0.5))],
        vec![egui::Event::PointerMoved(to)],
    ] {
        assert!(graph.frame(&session, events).commands.is_empty());
    }
    assert!(graph.tree.nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|text| text.contains("another instrument"))
            || node
                .label()
                .is_some_and(|text| text.contains("another instrument"))
    }));
    let cancel = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    graph.frame(&session, vec![cancel]);
    assert!(
        graph
            .frame(&session, vec![pointer(to, false)])
            .commands
            .is_empty()
    );
    graph.click(&session, input);
    graph.frame(&session, vec![]);
    graph.click(&session, "MIDI source · Keys");
    graph.frame(&session, vec![]);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Pads"))
    );
    let replace = graph.click(&session, "New keys");
    assert_eq!(replace.commands.len(), 1);
    session.apply(session.stamp(), &replace.commands).unwrap();
    let routes =
        |s: &ProjectSession| s.document().manifest()["tracks"][2]["midiFromTracks"].clone();
    assert_eq!(routes(&session), json!([3, 1]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(routes(&session), json!([0, 1]));
    session.redo(session.stamp()).unwrap();
    assert_eq!(routes(&session), json!([3, 1]));
    graph.frame(&session, vec![]);
    graph.click(&session, input);
    graph.frame(&session, vec![]);
    let disconnect = graph.click(&session, "Disconnect Pads");
    session
        .apply(session.stamp(), &disconnect.commands)
        .unwrap();
    assert_eq!(routes(&session), json!([3]));
}

#[test]
fn midi_patch_preserves_other_sources_and_can_be_disconnected() {
    let mut session = ProjectSession::new(project(json!([
        {"type":1, "name":"Keys", "midiEffects":[{"name":"Transpose","kind":0}]},
        {"type":1, "name":"Pads"},
        {"type":1, "name":"Lead", "instrument":{"kind":0,"name":"Lead voice"}, "midiFromTracks":[1]}
    ])));
    let mut graph = Surface::new(&session);
    let source = "Transpose · MIDI out";
    let target = "Lead voice · MIDI in";
    let commands = graph.patch(&session, source, target);
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][2]["midiFromTracks"],
        json!([1, 0])
    );
    graph.frame(&session, vec![]);
    let pos = graph.bounds(source).center();
    for pressed in [true, false] {
        graph.frame(
            &session,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Secondary,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    graph.frame(&session, vec![]);
    let disconnect = graph.click(&session, "Disconnect Lead voice");
    assert_eq!(disconnect.commands.len(), 1);
    session
        .apply(session.stamp(), &disconnect.commands)
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][2]["midiFromTracks"],
        json!([1])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][2]["midiFromTracks"],
        json!([1, 0])
    );
}

#[test]
fn dragged_and_resized_node_is_cosmetic_and_follows_track_through_save_as() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let source = root.join("Input.nota");
    let destination = root.join("Copy.nota");
    let project = project(json!([{"name":"Guitar", "type":0}, {"name":"Keys", "type":0}]));
    let saved = ndms_storage::save_as(&project, &source).unwrap();
    fs::write(
        source.join("modular-global-layout.json"),
        br#"{"Nodes":{"0/-1/-1/5/-1":[205,45,3],"rack-future":[1,2]},"Scale":0.85,"PanX":12,"PanY":34,"Future":{"valid":true}}"#,
    ).unwrap();
    let ctx = egui::Context::default();
    let mut desktop = crate::Desktop::empty(None, Vec::new());
    desktop.replace(saved, &ctx);
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    session
        .apply(session.stamp(), &[Command::MoveTrack { track, index: 1 }])
        .unwrap();
    let mut graph = Surface::with_studio(session, std::mem::take(&mut desktop.studio));
    let stamp_before_layout = session.stamp();
    let header = graph.bounds("Guitar · Output");
    let grip = graph.bounds("Resize Guitar · Output").center();
    let delta = egui::vec2(42.0, 20.0);
    assert!(
        graph
            .drag(session, header.center(), header.center() + delta)
            .is_empty()
    );
    let moved = graph.bounds("Guitar · Output");
    assert_eq!(moved.min, header.min + delta);
    let delta_size = egui::vec2(34.0, 16.0);
    assert!(
        graph
            .drag(session, grip + delta, grip + delta + delta_size)
            .is_empty()
    );
    let resized = graph.bounds("Guitar · Output");
    assert_eq!(resized.width(), header.width() + delta_size.x);
    assert_eq!(session.stamp(), stamp_before_layout);
    desktop.studio = graph.studio;
    assert!(desktop.save_to(&ctx, &destination, false));
    let sidecar: serde_json::Value =
        serde_json::from_slice(&fs::read(destination.join("modular-global-layout.json")).unwrap())
            .unwrap();
    assert_eq!(sidecar["Future"], json!({"valid":true}));
    assert_eq!(sidecar["Nodes"]["rack-future"], json!([1, 2]));
    assert_eq!(sidecar["Scale"], 0.85);
    assert_eq!(sidecar["PanX"], 12);
    assert!(sidecar["Nodes"]["0/-1/-1/5/-1"].is_null());
    assert_eq!(sidecar["Nodes"]["1/-1/-1/5/-1"], json!([247.0, 65.0, 3]));

    let reopened = ProjectSession::new(ProjectDocument::open(&destination).unwrap());
    assert_eq!(
        reopened.document().manifest()["tracks"][1]["name"],
        "Guitar"
    );
    let reopen = Surface::new(&reopened);
    assert_eq!(reopen.bounds("Guitar · Output"), resized);
    assert!(!reopened.is_dirty());

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let unchanged = reopened.document().manifest().clone();
        let session = &desktop.workspace.as_ref().unwrap().session;
        let mut graph = Surface::with_studio(session, std::mem::take(&mut desktop.studio));
        let header = graph.bounds("Guitar · Output").center();
        assert!(
            graph
                .drag(session, header, header + egui::vec2(30.0, 15.0))
                .is_empty()
        );
        assert!(!session.is_dirty());
        let expected = graph.bounds("Guitar · Output");
        desktop.studio = graph.studio;
        assert!(desktop.save_working_copy(&ctx));
        let reopened = ProjectSession::new(ProjectDocument::open(&destination).unwrap());
        assert_eq!(reopened.document().manifest(), &unchanged);
        assert_eq!(Surface::new(&reopened).bounds("Guitar · Output"), expected);
    }
}

#[test]
fn invalid_layout_keeps_the_project_copy_and_pending_edits_without_replacing_the_sidecar() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Input.nota");
    let destination = root.path().join("Copy.nota");
    let saved =
        ndms_storage::save_as(&project(json!([{"name":"Guitar", "type":0}])), &source).unwrap();
    let sidecar = "modular-global-layout.json";
    let invalid = b"{broken sidecar";
    fs::write(source.join(sidecar), invalid).unwrap();

    let ctx = egui::Context::default();
    let mut desktop = crate::Desktop::empty(None, Vec::new());
    desktop.replace(saved, &ctx);
    let session = &desktop.workspace.as_ref().unwrap().session;
    let mut graph = Surface::new(session);
    let header = graph.bounds("Guitar · Output").center();
    assert!(
        graph
            .drag(session, header, header + egui::vec2(35.0, 0.0))
            .is_empty()
    );
    desktop.studio = graph.studio;

    assert!(!desktop.save_to(&ctx, &destination, false));
    assert_eq!(
        desktop.workspace.as_ref().unwrap().path(),
        Some(destination.as_path())
    );
    assert!(desktop.studio.routing_layout_changed());
    assert!(
        desktop
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("routing layout could not be saved")
    );
    assert_eq!(fs::read(source.join(sidecar)).unwrap(), invalid);
    assert_eq!(fs::read(destination.join(sidecar)).unwrap(), invalid);
    assert!(ProjectDocument::open(&destination).is_ok());
}

#[test]
fn modular_view_can_detach_and_dock_without_leaving_the_selected_track() {
    let session = ProjectSession::new(project(json!([
        {"type": 0, "name": "Synth", "devices": [{"builtinKind": 4, "name": "Wide"}]}
    ])));
    let mut graph = Surface::new(&session);
    graph.ctx.set_embed_viewports(true);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    assert!(
        graph
            .click(&session, "Open Modular window")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![]);
    graph.node("Wide");
    assert!(graph.click(&session, "Dock Modular").commands.is_empty());
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![]);
    graph.node("Wide");
    graph.node("Open Modular window");
}

#[test]
fn midi_patch_repairs_a_missing_source_without_losing_the_other_cables() {
    for replace in [false, true] {
        let mut session = ProjectSession::new(project(json!([
            {"type":1,"name":"Keys"},
            {"type":1,"name":"Pads"},
            {"type":1,"name":"Lead","instrument":{"kind":0,"name":"Voice"},"midiFromTracks":[99,1]}
        ])));
        let mut graph = Surface::new(&session);
        graph.click(&session, "Voice · MIDI in");
        graph.frame(&session, vec![]);
        let edit = if replace {
            graph.click(&session, "MIDI source · Missing MIDI source");
            graph.frame(&session, vec![]);
            graph.click(&session, "Keys")
        } else {
            graph.click(&session, "Disconnect Missing MIDI source")
        };
        session.apply(session.stamp(), &edit.commands).unwrap();
        let routes =
            |s: &ProjectSession| s.document().manifest()["tracks"][2]["midiFromTracks"].clone();
        let expected = if replace { json!([0, 1]) } else { json!([1]) };
        assert_eq!(routes(&session), expected);
        session.undo(session.stamp()).unwrap();
        assert_eq!(routes(&session), json!([99, 1]));
        session.redo(session.stamp()).unwrap();
        assert_eq!(routes(&session), expected);
    }
}

#[test]
fn global_track_summaries_count_the_chain_and_open_the_selected_track_without_edits() {
    let session = ProjectSession::new(project(json!([
        {"type":0,"name":"Mic"},
        {"type":1,"name":"Keys","midiEffects":[{"kind":0},{"kind":1}],
        "instrument":{"kind":0,"name":"Lead"},"devices":[{"builtinKind":4,"name":"Gain"}],
        "modulators":[{"id":1,"kind":0}]}
    ])));
    let mut graph = Surface::new(&session);
    graph.click(&session, "Track summaries");
    graph.frame(&session, vec![]);
    graph.node("Mic · 2 nodes · 0 MIDI FX · Audio in → 0 devices → Out · 0 modulators · 0 CV");
    let response = graph.click(
        &session,
        "Keys · 6 nodes · 2 MIDI FX · Lead → 1 device → Out · 1 modulator · 0 CV",
    );
    assert_eq!(response.select_track, session.track_id(1));
    assert!(response.commands.is_empty());
    graph.selected = response.select_track;
    graph.frame(&session, vec![]);
    graph.node("Bypass Lead");
    graph.node("Bypass Gain");
    assert!(!session.can_undo());
}

#[test]
fn missing_midi_sources_stay_visible_with_their_wires_and_cannot_start_patches() {
    use super::{Graph, Jack, NodeId};
    let mut session = ProjectSession::new(project(json!([
        {"type":1,"name":"Keys"},
        {"type":1,"name":"Lead","instrument":{"kind":0,"name":"Voice"},"midiFromTracks":[99,0]}
    ])));
    let mut view = Surface::new(&session);
    view.node("Missing MIDI source · 100");
    let count = |session: &ProjectSession| {
        let graph = Graph::read(session, &super::super::strips(session), None);
        let target = session
            .device_id(
                session.track_id(1).unwrap(),
                ndms_session::DeviceKind::Instrument,
                0,
            )
            .unwrap();
        graph
            .wires
            .iter()
            .filter(|wire| {
                wire.to == (NodeId::Device(target), Jack::Midi)
                    && graph.nodes.iter().any(|node| {
                        node.id == wire.from.0
                            && node.owner.is_none()
                            && !graph.can_patch(node, Jack::Midi)
                    })
            })
            .count()
    };
    assert_eq!(count(&session), 1);
    view.click(&session, "Voice · MIDI in");
    view.frame(&session, vec![]);
    let edit = view.click(&session, "Disconnect Missing MIDI source");
    session.apply(session.stamp(), &edit.commands).unwrap();
    assert_eq!(count(&session), 0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(count(&session), 1);
    session.redo(session.stamp()).unwrap();
    assert_eq!(count(&session), 0);
}

/// ModularView.cs 2077-2099 and 2194 at ea4778c2.
#[test]
fn f2154_space_drag_and_middle_drag_pan_over_a_node_without_moving_it() {
    let session = ProjectSession::new(project(json!([
        {"name":"Guitar", "type":0}, {"name":"Keys", "type":0}, {"name":"Drums", "type":0},
        {"name":"Bass", "type":0}, {"name":"Pad", "type":0}, {"name":"Choir", "type":0}
    ])));
    let mut graph = Surface::new(&session);
    let space = |pressed| egui::Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let middle = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let names = ["Guitar · Output", "Keys · Output"];
    let delta = egui::vec2(0.0, -40.0);
    for held in [true, false] {
        let button = |pos, pressed| {
            if held {
                pointer(pos, pressed)
            } else {
                middle(pos, pressed)
            }
        };
        let before = names.map(|name| graph.bounds(name).min);
        let from = graph.bounds(names[1]).center();
        graph.frame(&session, vec![egui::Event::PointerMoved(from)]);
        if held {
            graph.frame(&session, vec![space(true)]);
        }
        graph.frame(&session, vec![button(from, true)]);
        for step in [0.5, 1.0] {
            let to = from + delta * step;
            graph.frame(&session, vec![egui::Event::PointerMoved(to)]);
        }
        let input = graph.frame(&session, vec![button(from + delta, false)]);
        assert!(input.commands.is_empty() && input.select_track.is_none());
        graph.frame(&session, vec![space(false)]);
        graph.frame(&session, vec![]);
        for (name, before) in names.into_iter().zip(before) {
            let moved = graph.bounds(name).min - before;
            assert!((moved - delta).length() < 0.6, "{name}: {moved:?}");
        }
        assert!(
            !graph
                .studio
                .routing
                .layout
                .as_ref()
                .unwrap()
                .positions
                .contains_key(
                    &graph
                        .studio
                        .routing
                        .projection
                        .as_ref()
                        .unwrap()
                        .1
                        .nodes
                        .iter()
                        .find(|node| node.title == names[1])
                        .unwrap()
                        .id
                )
        );
    }
}
