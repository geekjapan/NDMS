// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

fn project(ctx: &Context, track: Value) -> Desktop {
    let mut app = desktop(ctx);
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
        sidechain: None,
        id: PluginId::Vst3([9; 16]),
        name: "Synthetic prism".into(),
        vendor: Some("Fixture".into()),
        category: None,
        instrument: true,
        version: 1,
    }];
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn reopened(app: &Desktop) -> ProjectDocument {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("palette.nota");
    ndms_storage::save_as(session(app).document(), &path).unwrap();
    ProjectDocument::open(&path).unwrap()
}

fn click(app: &mut Desktop, ctx: &Context, label: &str) {
    let (nodes, _) = frame(app, ctx, vec![]);
    let target = nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("missing {label}"));
    let (_, actions) = frame(
        app,
        ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target,
            data: None,
        })],
    );
    for action in actions {
        app.dispatch(action, ctx);
    }
}

fn review(app: &mut Desktop, ctx: &Context, modifiers: Modifiers) {
    let stamp = session(app).stamp();
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, modifiers)]);
    for action in actions {
        app.dispatch(action, ctx);
    }
    assert_eq!(session(app).stamp(), stamp);
    let (nodes, _) = frame(app, ctx, vec![]);
    node(&nodes, "Replace");
    node(&nodes, "Cancel");
}

#[test]
fn external_instrument_requires_confirmation_and_round_trips_in_one_edit() {
    let ctx = Context::default();
    let mut app = project(
        &ctx,
        json!({
            "type":1,"name":"Keys","instrument":{"kind":6,"params":[0.26,0.73],"presetName":"My tone"},
            "devices":[{"builtinKind":4}],"automation":[
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
                {"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":1,"value":0.7}]}
            ]
        }),
    );
    let before = session(&app).document().manifest().clone();
    let track = session(&app).track_id(0).unwrap();
    let old = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("+synthetic prism".into())],
    );
    node(&nodes, "→ Keys · replace Volt");
    review(&mut app, &ctx, Modifiers::NONE);
    click(&mut app, &ctx, "Cancel");
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
    review(&mut app, &ctx, Modifiers::NONE);
    click(&mut app, &ctx, "Replace");
    assert!(app.palette.is_none());
    let after = session(&app).document().manifest().clone();
    let mut expected = before.clone();
    expected["tracks"][0]["instrument"] = json!({
        "kind":-1, "pluginId":PluginId::Vst3([9;16]),"pluginName":"Synthetic prism","bypassed":true
    });
    expected["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    assert_eq!(after, expected);
    assert_eq!(reopened(&app).manifest()["tracks"], after["tracks"]);
    assert!(app.device_editor.poll_runtime_approval().is_none());
    let new = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    assert_ne!(old, new);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    assert!(!session(&app).can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Instrument, 0),
        Some(new)
    );
}

#[test]
fn replacement_rechecks_catalog_and_project_after_review() {
    for changed_project in [false, true] {
        let ctx = Context::default();
        let mut app = project(
            &ctx,
            json!({"type":1,"name":"Keys","instrument":{"kind":-1,
            "pluginId":PluginId::Vst2(412),"pluginName":"Old prism","bypassed":true}}),
        );
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("+synthetic prism".into())],
        );
        node(&nodes, "→ Keys · replace Old prism");
        review(&mut app, &ctx, Modifiers::NONE);
        if changed_project {
            let track = session(&app).track_id(0).unwrap();
            app.dispatch(
                Action::Commands(vec![ndms_session::Command::RenameTrack {
                    track,
                    name: "Edited".into(),
                }]),
                &ctx,
            );
        } else {
            app.device_editor.palette_catalog_fixture[0].version += 1;
        }
        let before = session(&app).document().manifest().clone();
        click(&mut app, &ctx, "Replace");
        assert_eq!(session(&app).document().manifest(), &before);
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        node(
            &nodes,
            if changed_project {
                "The project changed before the palette item could be inserted."
            } else {
                "The plug-in is no longer available in the approved catalog."
            },
        );
    }
}

#[test]
fn replacing_hosted_or_custom_instruments_preserves_original_data_on_undo() {
    for (current, label) in [
        (
            json!({"kind":-1, "pluginName":"Old prism", "pluginId":PluginId::Vst2(33),
            "bypassed":true, "opaqueState":{"futureFlag":true}}),
            "Old prism",
        ),
        (
            json!({"kind":20,"bypassed":true,"params":[0.42]}),
            "Custom Instrument",
        ),
    ] {
        let ctx = Context::default();
        let mut app = project(&ctx, json!({"type":1,"name":"Keys","instrument":current}));
        let before = session(&app).document().manifest().clone();
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+volt".into())]);
        node(&nodes, &format!("→ Keys · replace {label}"));
        review(&mut app, &ctx, Modifiers::SHIFT);
        click(&mut app, &ctx, "Replace");
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["instrument"],
            json!({"kind":6})
        );
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        node(&nodes, "→ Keys · replace Volt");
        frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert_eq!(reopened(&app).manifest()["tracks"], before["tracks"]);
        assert!(!session(&app).can_undo());
    }
}

fn select_card(app: &mut Desktop, ctx: &Context, label: &str) {
    app.show_devices_detail();
    frame(app, ctx, vec![]);
    click(app, ctx, label);
    open(app, ctx);
}

#[test]
fn alt_enter_replaces_hosted_and_custom_cards_and_undo_restores_saved_bytes() {
    let bytes = [0x77, 0x00, 0xff, 0x1f];
    for (field, old, label, query) in [
        (
            "devices",
            json!({"builtinKind":-1,"pluginId":PluginId::Vst2(92),"pluginName":"Fixture FX","bypassed":true}),
            "Fixture FX",
            "+compressor",
        ),
        (
            "devices",
            json!({"builtinKind":28,"bypassed":true,"params":[0.56]}),
            "Custom Audio Effect",
            "+compressor",
        ),
        (
            "midiEffects",
            json!({"kind":7,"bypassed":true,"params":[0.49]}),
            "Custom MIDI Effect",
            "+chord",
        ),
    ] {
        let ctx = Context::default();
        let (doc, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
        let mut card = old;
        card["state"] = json!(state);
        let document = doc
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"name":"FX",field:[card]}
            ]}))
            .unwrap();
        let mut app = desktop(&ctx);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let before = session(&app).document().manifest().clone();
        select_card(&mut app, &ctx, label);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(query.into())]);
        node(&nodes, &format!("→ FX · after {label}"));
        review(&mut app, &ctx, Modifiers::ALT);
        click(&mut app, &ctx, "Replace");
        let after = session(&app).document().manifest().clone();
        let chain = after["tracks"][0][field].as_array().unwrap();
        assert_eq!(chain.len(), 1);
        let key = if field == "devices" {
            "builtinKind"
        } else {
            "kind"
        };
        assert_eq!(chain[0][key], 1);
        assert!(chain[0]["state"].is_null());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("restored.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        assert_eq!(
            ProjectDocument::open(&path).unwrap().manifest()["tracks"],
            before["tracks"]
        );
        assert_eq!(std::fs::read(path.join(state)).unwrap(), bytes);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
    }
}

#[test]
fn alt_enter_replaces_only_the_selected_rack_and_restores_midi_learn() {
    use ndms_session::{Command, LaunchMapping, LaunchSource, RackEdit};
    for (stage, name, query) in [
        (DeviceKind::Audio, "Audio Effect Rack", "+compressor"),
        (DeviceKind::Midi, "MIDI Effect Rack", "+chord"),
    ] {
        let ctx = Context::default();
        let mut app = project(
            &ctx,
            json!({"type":1,"name":"Bus","devices":[{"builtinKind":5},{"builtinKind":4}],
            "midiEffects":[{"kind":6},{"kind":4}]}),
        );
        let track = session(&app).track_id(0).unwrap();
        let mut setup = Vec::new();
        for (kind, number) in [(DeviceKind::Audio, 24), (DeviceKind::Midi, 31)] {
            let rack = session(&app).device_id(track, kind, 0).unwrap();
            for edit in [
                RackEdit::AddChain {
                    instrument_kind: None,
                },
                RackEdit::SetChainMidiMapping {
                    chain: 0,
                    solo: false,
                    mapping: Some(LaunchMapping::new(LaunchSource::Cc { channel: 1, number })),
                },
            ] {
                setup.push(Command::EditRack { rack, edit });
            }
        }
        app.dispatch(Action::Commands(setup), &ctx);
        let rack = session(&app).device_id(track, stage, 0).unwrap();
        let neighbor = session(&app).device_id(track, stage, 1).unwrap();
        let before = session(&app).document().manifest().clone();
        let routes = session(&app).document().midi_map_rows().to_vec();
        assert_eq!(routes.len(), 2);
        select_card(&mut app, &ctx, name);
        frame(&mut app, &ctx, vec![egui::Event::Text(query.into())]);
        review(&mut app, &ctx, Modifiers::ALT);
        frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
        assert_eq!(session(&app).document().manifest(), &before);
        assert_eq!(session(&app).document().midi_map_rows(), routes);
        review(&mut app, &ctx, Modifiers::ALT);
        click(&mut app, &ctx, "Replace");
        assert_eq!(session(&app).device_id(track, stage, 1), Some(neighbor));
        assert_ne!(session(&app).device_id(track, stage, 0), Some(rack));
        let after = session(&app).document().manifest().clone();
        let surviving = if stage == DeviceKind::Audio {
            &routes[1]
        } else {
            &routes[0]
        };
        assert_eq!(
            session(&app).document().midi_map_rows(),
            std::slice::from_ref(surviving)
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).device_id(track, stage, 0), Some(rack));
        assert_eq!(session(&app).document().manifest(), &before);
        assert_eq!(session(&app).document().midi_map_rows(), routes);
        assert_eq!(reopened(&app).midi_map_rows(), routes);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
        assert_eq!(
            session(&app).document().midi_map_rows(),
            std::slice::from_ref(surviving)
        );
    }
}

#[test]
fn external_instrument_adds_an_unapproved_chain_or_free_drum_pad_without_replacing_the_rack() {
    use ndms_session::{Command, LaunchMapping, LaunchSource, RackEdit, RackHostedAddress};

    for (kind, target) in [(3, "new rack chain"), (4, "new drum pad")] {
        let ctx = Context::default();
        let mut app = project(
            &ctx,
            json!({"type":1,"name":"Layers","instrument":{"kind":kind}}),
        );
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut setup = vec![
            RackEdit::AddChain {
                instrument_kind: Some(6),
            },
            RackEdit::SetChainMidiMapping {
                chain: 0,
                solo: true,
                mapping: Some(LaunchMapping::new(LaunchSource::Cc {
                    channel: 1,
                    number: 17,
                })),
            },
        ];
        if kind == 4 {
            setup.push(RackEdit::SetChainTrigger { chain: 0, note: 36 });
        }
        app.dispatch(
            Action::Commands(
                setup
                    .into_iter()
                    .map(|edit| Command::EditRack { rack, edit })
                    .collect(),
            ),
            &ctx,
        );
        let before = session(&app).rack_state(rack).unwrap();
        let routes = session(&app).document().midi_map_rows().to_vec();
        assert_eq!(routes.len(), 1);
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("+synthetic prism".into())],
        );
        node(&nodes, &format!("→ Layers · {target}"));
        activate_device(&mut app, &ctx, Modifiers::ALT);
        let after = session(&app).rack_state(rack).unwrap();
        assert_eq!(after.chains.len(), 2);
        assert_eq!(after.chains[0], before.chains[0]);
        let child = &after.chains[1].instrument;
        assert_eq!(child.kind, -1);
        assert_eq!(child.plugin_id, PluginId::Vst3([9; 16]).to_string());
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        assert!(app.playback.rack_hosted_approvals(session(&app)).is_empty());
        if kind == 4 {
            assert_eq!(after.chains[1].trigger, 37);
        }
        let addr = RackHostedAddress {
            drum: None,
            chain: 1,
            slot: None,
        };
        assert!(session(&app).rack_hosted_id(rack, addr).is_none());
        assert_eq!(session(&app).document().midi_map_rows(), routes);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("rack.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let loaded_rack = loaded
            .device_id(loaded.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(loaded.rack_state(loaded_rack).unwrap(), after);
        assert!(loaded.rack_hosted_id(loaded_rack, addr).is_none());
        assert_eq!(loaded.document().midi_map_rows(), routes);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), after);
        assert!(session(&app).rack_hosted_id(rack, addr).is_none());
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[test]
fn unapproved_rack_instrument_is_silent_after_save_and_keeps_the_existing_sound() {
    use ndms_engine::{Renderer, StreamingPolicy};

    fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
        let mut graph = Renderer::prepare_with_loading_hosted_sources(
            document,
            48_000,
            Vec::new(),
            &Default::default(),
            StreamingPolicy::Memory,
        )
        .unwrap();
        let mut frames = vec![[0.0; 2]; 4096];
        for block in frames.chunks_mut(128) {
            graph.process(block);
        }
        frames
    }
    let ctx = Context::default();
    let mut app = project(
        &ctx,
        json!({
            "type":1,"name":"Layers","instrument":{"kind":3},
            "midiClips":[{"startBeat":0,"lengthBeats":2,
                "notes":[{"pitch":64,"start":0,"length":1,"velocity":0.65}]}]
        }),
    );
    let add = |app: &mut Desktop, query: &str| {
        open(app, &ctx);
        frame(app, &ctx, vec![egui::Event::Text(query.into())]);
        activate_device(app, &ctx, Modifiers::NONE);
    };
    add(&mut app, "+synthetic prism");
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("off.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    let loaded = ProjectDocument::open(&path).unwrap();
    assert!(render(&loaded).iter().flatten().all(|&v| v == 0.0));
    app.dispatch(Action::Undo, &ctx);
    add(&mut app, "+volt");
    let original = render(session(&app).document());
    assert!(original.iter().flatten().any(|&v| v.abs() > 1.0e-5));
    add(&mut app, "+synthetic prism");
    assert!(render(session(&app).document()) == original);
}

#[test]
fn hosted_chain_edit_rejects_effect_racks_non_instruments_and_serialized_commands() {
    use ndms_session::{Command, RackEdit};
    let ctx = Context::default();
    let app = project(
        &ctx,
        json!({"type":1,"instrument":{"kind":3},"devices":[{"builtinKind":5}],"midiEffects":[{"kind":6}]}),
    );
    let session = session(&app);
    let track = session.track_id(0).unwrap();
    for (kind, plugin_id) in [
        (DeviceKind::Audio, PluginId::Vst2(3)),
        (DeviceKind::Midi, PluginId::Vst3([7; 16])),
        (DeviceKind::Instrument, PluginId::AppleLowPass),
    ] {
        let rack = session.device_id(track, kind, 0).unwrap();
        let edit = RackEdit::AddHostedInstrumentChain { plugin_id };
        assert!(serde_json::to_value(&edit).is_err());
        assert!(
            session
                .preview(session.stamp(), &[Command::EditRack { rack, edit }])
                .is_err()
        );
    }
    assert!(
        serde_json::from_value::<RackEdit>(
            json!({"op":"add_hosted_instrument_chain","plugin_id":PluginId::Vst2(3)})
        )
        .is_err()
    );
}

fn pending_replacement(ctx: &Context) -> Desktop {
    let mut app = project(ctx, json!({"type":1,"name":"Keys","instrument":{"kind":6}}));
    open(&mut app, ctx);
    frame(
        &mut app,
        ctx,
        vec![egui::Event::Text("+synthetic prism".into())],
    );
    review(&mut app, ctx, Modifiers::NONE);
    app
}

#[test]
fn confirmation_survives_ime_input_and_escape_returns_to_the_search() {
    let ctx = Context::default();
    let mut app = pending_replacement(&ctx);
    let before = session(&app).stamp();
    app.ime_active = true;
    click(&mut app, &ctx, "Replace");
    app.ime_active = false;
    let (nodes, actions) = frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    node(&nodes, "Replace");
    assert!(actions.is_empty());
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "→ Keys · replace Volt");
    assert_eq!(session(&app).stamp(), before);
    assert!(!session(&app).can_undo());
}

#[test]
fn explicit_cancel_click_alongside_ime_shutdown_returns_to_the_search() {
    let ctx = Context::default();
    let mut app = pending_replacement(&ctx);
    let before = session(&app).stamp();
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let rect = node(&nodes, "Cancel").bounds().unwrap();
    let pos = egui::pos2(
        ((rect.x0 + rect.x1) / 2.0) as f32,
        ((rect.y0 + rect.y1) / 2.0) as f32,
    );
    let pointer = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    app.ime_input = true;
    frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::Ime(egui::ImeEvent::Disabled),
            egui::Event::PointerMoved(pos),
            pointer(true),
            pointer(false),
        ],
    );
    app.ime_input = false;
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "→ Keys · replace Volt");
    assert_eq!(session(&app).stamp(), before);
}

fn wait_for_kit(app: &mut Desktop, ctx: &Context, previous: Stamp) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while session(app).stamp() == previous {
        app.poll_panels(ctx);
        assert!(std::time::Instant::now() < deadline, "kit did not finish");
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    assert_eq!(session(app).stamp().revision, previous.revision + 1);
    assert!(app.palette_kit.is_none());
    assert_eq!(
        app.palette_undo.as_ref().unwrap().stamp,
        session(app).stamp()
    );
}

#[test]
fn f1880_drum_kits_search_both_surfaces_commit_once_and_follow_the_original_target() {
    for (device, kind) in [("drum rack", 4), ("rhythm", 12)] {
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        let before = session(&app).document().manifest().clone();
        let start = session(&app).stamp();
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text(format!("#volta {device}"))],
        );
        node(&nodes, "→ New instrument track");
        activate_device(&mut app, &ctx, Modifiers::SHIFT);
        assert!(app.palette.is_some());
        wait_for_kit(&mut app, &ctx, start);
        let track = session(&app).track_id(1).unwrap();
        let rendered = session(&app).document().manifest().clone();
        assert_eq!(rendered["tracks"][0], before["tracks"][0]);
        assert_eq!(rendered["tracks"][1]["instrument"]["kind"], kind);
        assert_eq!(rendered["tracks"][1]["midiClips"][0]["lengthBeats"], 4.);
        assert!(
            matches!(app.palette_usage.recent.first(),Some(UsageKey::Kit(k,id)) if *k==kind && id=="volta")
        );
        assert_eq!(
            app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        let hint = nodes
            .iter()
            .filter_map(|(_, n)| n.label().or(n.value()))
            .find(|text| text.starts_with("→ "));
        assert!(
            hint.is_some_and(|s| s.starts_with("→ Volta · apply to")),
            "{device}: {hint:?}"
        );
        assert_eq!(
            reopened(&app).manifest()["tracks"][1]["instrument"]["kind"],
            kind
        );
        app.toggle_palette(&ctx);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &rendered);
    }
}

/// Rhythm waits for its default kit, then comes back through the frame as one device request.
fn wait_for_rhythm(app: &mut Desktop, ctx: &Context, previous: Stamp, track: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while session(app).stamp() == previous {
        let (_, actions) = frame(app, ctx, vec![]);
        for action in actions {
            app.dispatch(action, ctx);
        }
        assert!(std::time::Instant::now() < deadline, "kit did not finish");
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    assert_eq!(session(app).stamp().revision, previous.revision + 1);
    let track = session(app).track_id(track).unwrap();
    assert_eq!(
        session(app)
            .rhythm_state(track)
            .unwrap()
            .factory_kit_id
            .as_deref(),
        Some(crate::browser::DEFAULT_RHYTHM_KIT)
    );
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(track)
    );
}

#[test]
fn rhythm_from_the_palette_has_its_default_kit_in_one_undo() {
    for (instrument, modifiers, row, tracks) in [
        (json!({"kind":-2}), Modifiers::NONE, 0, 1),
        (json!({"kind":6}), Modifiers::NONE, 0, 1),
        (json!({"kind":6}), Modifiers::SHIFT, 0, 1),
        (json!({"kind":6}), Modifiers::COMMAND, 1, 2),
    ] {
        let ctx = Context::default();
        let mut app = project(
            &ctx,
            json!({"type":1,"name":"Keys","instrument":instrument}),
        );
        let before = session(&app).document().manifest().clone();
        let start = session(&app).stamp();
        open(&mut app, &ctx);
        frame(&mut app, &ctx, vec![egui::Event::Text("+rhythm".into())]);
        if instrument["kind"] == 6 && row == 0 {
            review(&mut app, &ctx, modifiers);
            click(&mut app, &ctx, "Replace");
        } else {
            activate_device(&mut app, &ctx, modifiers);
        }
        assert_eq!(app.palette.is_some(), modifiers == Modifiers::SHIFT);
        wait_for_rhythm(&mut app, &ctx, start, row);
        let after = session(&app).document().manifest().clone();
        assert_eq!(after["tracks"].as_array().unwrap().len(), tracks);
        if row == 1 {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert_eq!(after["tracks"][1]["name"], "Rhythm");
            assert_eq!(after["tracks"][1]["midiClips"][0]["lengthBeats"], 4.);
        }
        assert_eq!(
            app.palette_undo.as_ref().unwrap().stamp,
            session(&app).stamp()
        );
        assert!(app.palette_kit.is_none());
        assert!(matches!(
            app.palette_usage.recent.as_slice(),
            [UsageKey::Builtin(ndms_session::DeviceKind::Instrument, 12)]
        ));
        if app.palette.is_some() {
            app.toggle_palette(&ctx);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f1880_kit_replacement_is_confirmed_and_new_track_override_preserves_the_original() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let start = session(&app).stamp();
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#volta rhythm".into())],
    );
    activate_device(&mut app, &ctx, Modifiers::NONE);
    wait_for_kit(&mut app, &ctx, start);
    let first = session(&app).document().manifest().clone();
    open(&mut app, &ctx);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#kompakt drum rack".into())],
    );
    review(&mut app, &ctx, Modifiers::NONE);
    let start = session(&app).stamp();
    click(&mut app, &ctx, "Replace");
    wait_for_kit(&mut app, &ctx, start);
    let track = session(&app).track_id(1).unwrap();
    assert_eq!(
        session(&app)
            .rhythm_state(track)
            .unwrap()
            .factory_kit_id
            .as_deref(),
        Some("kompakt")
    );
    assert!(session(&app).track_id(2).is_none());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &first);
    let start = session(&app).stamp();
    open(&mut app, &ctx);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("#kompakt drum rack".into())],
    );
    activate_device(&mut app, &ctx, Modifiers::COMMAND);
    wait_for_kit(&mut app, &ctx, start);
    let after = session(&app).document().manifest();
    assert_eq!(after["tracks"][1], first["tracks"][1]);
    assert_eq!(after["tracks"][2]["instrument"]["kind"], 4);
}
