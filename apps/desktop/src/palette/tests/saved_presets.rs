// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, capture_tables};
use ndms_plugins::{PluginDescriptor, PluginId, PluginState};
use ndms_session::{Command, DeviceKind, ProjectSession, preset};

fn library(app: &mut Desktop) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    app.browser.configure(Some(directory.path().into()));
    directory
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn save(app: &mut Desktop, kind: DeviceKind, name: &str) {
    let workspace = app.workspace.as_ref().unwrap();
    let save = ndms_mcp::PresetSave {
        track: workspace.selected_track().unwrap(),
        kind,
        index: 0,
        display_name: name.into(),
    };
    assert_eq!(
        app.browser.mcp_save_preset(&workspace.session, &save),
        Ok(true)
    );
}

/// Insert the only palette result for `query`, answering the replacement question if there is one.
fn insert(app: &mut Desktop, ctx: &Context, query: &str) {
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(query.into())]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    for action in actions {
        app.dispatch(action, ctx);
    }
    if app.palette.is_some() {
        let (nodes, _) = frame(app, ctx, vec![]);
        let target = nodes
            .iter()
            .find_map(|(id, node)| (node.label() == Some("Replace")).then_some(*id))
            .expect("the preset was not inserted");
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
    assert!(app.palette.is_none());
}

#[test]
fn f1880_an_aurora_preset_brings_its_own_wavetables_in_one_edit() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let _library = library(&mut app);
    let track = app.workspace.as_ref().unwrap().selected_track().unwrap();
    let commit = |app: &mut Desktop, commands: Vec<Command>| {
        app.dispatch(Action::Commands(commands), &ctx);
    };
    commit(
        &mut app,
        vec![Command::ReplaceBuiltinInstrument { track, kind: 5 }],
    );
    let device = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let samples = (0..2048)
        .map(|index| if index < 1024 { 0.5 } else { -0.5 })
        .collect();
    let table = ImportedTable::new("Square".into(), samples, 1, false, false).unwrap();
    let edit = |edit| Command::EditAuroraWavetable {
        device,
        osc: 0,
        edit,
    };
    commit(&mut app, vec![edit(TableEdit::Install(table.into()))]);
    let tables = |app: &Desktop| {
        let document = session(app).document();
        capture_tables(document, &document.manifest()["tracks"][0]["instrument"]).unwrap()
    };
    let saved = tables(&app);
    save(&mut app, DeviceKind::Instrument, "Own table");
    commit(&mut app, vec![edit(TableEdit::Clear)]);
    let cleared = tables(&app);
    assert_ne!(cleared, saved);

    insert(&mut app, &ctx, "#own table");
    assert_eq!(tables(&app), saved);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(tables(&app), cleared);
}

fn open_project(app: &mut Desktop, ctx: &Context, tracks: Value) {
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
}

fn tracks(app: &Desktop) -> Vec<Value> {
    let manifest = session(app).document().manifest();
    manifest["tracks"].as_array().unwrap().clone()
}

/// What a saved rack or Custom device brings, read back from the project.
fn contents(app: &Desktop, track: usize, kind: DeviceKind, index: usize) -> String {
    let session = session(app);
    let track = session.track_id(track).unwrap();
    match preset::capture_rack(session, track, kind, index) {
        Ok(rack) => format!("{rack:?}"),
        Err(error) => preset::CustomPreset::capture(session, track, kind, index).map_or_else(
            |custom| panic!("{kind:?} {index}: {error}, {custom}"),
            |custom| format!("{custom:?}"),
        ),
    }
}

fn source(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Instrument => {
            "export default device({kind:'instrument',params:{level:number(0.25,0,1)},voice:{process(){return [level,level];}}});"
        }
        DeviceKind::Midi => {
            "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});"
        }
        DeviceKind::Audio => {
            "export default device({params:{gain:number(0.5,0,1)},process(l,r){return [l*gain,r*gain];}});"
        }
    }
}

/// Save a device of its own kind as "Kept device" and return its contents.
fn keep_device(app: &mut Desktop, ctx: &Context, kind: DeviceKind, builtin: i32) -> String {
    open_project(app, ctx, json!([{"type":1,"name":"Origin"}]));
    let track = session(app).track_id(0).unwrap();
    let commands = if preset::is_custom(kind, builtin) {
        vec![Command::InsertCustomDevice {
            track: Some(track),
            kind,
            index: 0,
            source: source(kind).into(),
            samples: Vec::new(),
        }]
    } else {
        vec![Command::InsertDevice {
            track,
            kind,
            builtin_kind: builtin,
            index: 0,
        }]
    };
    app.dispatch(Action::Commands(commands), ctx);
    if !preset::is_custom(kind, builtin) {
        let rack = session(app).device_id(track, kind, 0).unwrap();
        let edit = ndms_session::RackEdit::SetMacro {
            index: 0,
            value: Some(0.625),
            name: Some("Kept".into()),
        };
        app.dispatch(
            Action::Commands(vec![Command::EditRack { rack, edit }]),
            ctx,
        );
    }
    save(app, kind, "Kept device");
    contents(app, 0, kind, 0)
}

#[test]
fn f1880_saved_racks_and_custom_devices_land_where_nota_puts_them() {
    use DeviceKind::{Audio, Instrument, Midi};
    let volt = json!({"kind":6,"params":[0.26,0.73]});
    let rack = json!({"kind":3});
    // The saved device, the instrument of the target track, and where the device lands.
    for (kind, builtin, instrument, (track, index)) in [
        (Instrument, 3, &volt, (0, 0)),
        (Instrument, 4, &volt, (0, 0)),
        (Instrument, 20, &volt, (0, 0)),
        // A rack keeps its place (DeviceInsertService.cs:587 and 613-630).
        (Instrument, 3, &rack, (1, 0)),
        (Instrument, 20, &rack, (1, 0)),
        (Audio, 5, &volt, (0, 1)),
        (Audio, 28, &volt, (0, 1)),
        (Midi, 6, &volt, (0, 1)),
        (Midi, 7, &volt, (0, 1)),
    ] {
        let label = format!("{kind:?} {builtin} on {instrument}");
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        let _library = library(&mut app);
        let saved = keep_device(&mut app, &ctx, kind, builtin);
        open_project(
            &mut app,
            &ctx,
            json!([{
                "type":1,"name":"Keys","instrument":instrument,
                "midiEffects":[{"kind":2}],"devices":[{"builtinKind":4}]
            }]),
        );
        let before = tracks(&app);
        insert(&mut app, &ctx, "#kept device");
        let after = tracks(&app);
        assert_eq!(after.len(), track + 1, "{label}");
        assert_eq!(contents(&app, track, kind, index), saved, "{label}");
        if track == 1 {
            assert_eq!(after[0], before[0], "{label}");
            assert!(
                after[1]["midiClips"].as_array().is_none_or(Vec::is_empty),
                "{label}"
            );
        } else if kind == Instrument {
            assert_eq!(after[0]["devices"], before[0]["devices"], "{label}");
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(tracks(&app), before, "{label}");
        assert!(!session(&app).can_undo(), "{label}");
    }
}

#[test]
fn f1880_a_saved_plugin_lands_bypassed_and_needs_the_approved_catalog() {
    for (instrument, chain) in [(true, "instrument"), (false, "devices")] {
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        let _library = library(&mut app);
        let id = PluginId::Vst3([9; 16]);
        let stage = if instrument {
            DeviceKind::Instrument
        } else {
            DeviceKind::Audio
        };
        let state = PluginState::from_bytes(id, vec![0, 7, 255]).unwrap();
        app.browser
            .save_plugin_preset("Kept device", stage, "Synthetic prism".into(), state)
            .unwrap();
        app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            sidechain: None,
            id,
            name: "Synthetic prism".into(),
            vendor: Some("Fixture".into()),
            category: None,
            instrument,
            version: 1,
        }];
        let before = tracks(&app);

        // A preset is found by the name of its plug-in too.
        insert(&mut app, &ctx, "#synthetic prism");
        let after = tracks(&app);
        assert_eq!(after.len(), 1);
        let device = if instrument {
            &after[0][chain]
        } else {
            &after[0][chain][0]
        };
        assert_eq!(device["pluginId"], json!(id));
        assert_eq!(device["bypassed"], true);
        let bytes = ndms_session::read_hosted_plugin_state(
            session(&app).document(),
            id,
            device["state"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(bytes.as_bytes(), [0, 7, 255]);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(tracks(&app), before);

        app.device_editor.palette_catalog_fixture[0].id = PluginId::Vst3([8; 16]);
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("#kept device".into())],
        );
        assert!(node(&nodes, "Kept device   ·   User preset").is_disabled());
        let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
        assert!(actions.is_empty());
    }
}

/// Nota adds the starter clip with an instrument, not with a preset (DeviceInsertService.cs:188
/// and 613-630).
#[test]
fn f1880_a_preset_on_a_new_track_brings_no_clip() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    frame(&mut app, &ctx, vec![egui::Event::Text("#warm pad".into())]);
    activate_device(&mut app, &ctx, Modifiers::COMMAND);
    let after = tracks(&app);
    assert_eq!(after.len(), 2);
    assert!(after[1]["midiClips"].as_array().is_none_or(Vec::is_empty));
}
