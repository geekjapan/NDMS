// SPDX-License-Identifier: AGPL-3.0-only

use ndms_plugins::{BinaryFormat, PluginId};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{Command, DeviceKind, RackEdit, RackHostedAddress};
use serde_json::{Value, json};

use super::*;
use crate::{
    Desktop,
    devices_editor::HostedApproval,
    mcp_host::appearance::http_tests::{call, result, start},
};

const NOTE: PluginId = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
const FX: PluginId = PluginId::Vst2(0x4e444732);

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn rpc(app: &mut Desktop, ctx: &Context, tool: &str, args: Value) -> Value {
    call(app, ctx, tool, args, |app| app.mcp_reviews(ctx))
}

fn read(app: &mut Desktop, ctx: &Context, device: &Value) -> Value {
    rpc(
        app,
        ctx,
        "get_device_state",
        json!({"device":device,"raw":true}),
    )
}

fn set(app: &mut Desktop, ctx: &Context, device: &Value, id: &str, value: f32) -> Value {
    rpc(
        app,
        ctx,
        "set_device_params",
        json!({"device":device,"raw":[{"id":id,"value":value}]}),
    )
}

fn rejected(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
}

fn value(reply: &Value) -> Value {
    result(reply)["parameters"][0]["value"].clone()
}

fn toggle_parameters(app: &mut Desktop, ctx: &Context) {
    ctx.enable_accesskit();
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.mcp.host.plugins.controls(ui));
            },
        )
    };
    let nodes = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let target = nodes
        .into_iter()
        .find(|(_, n)| {
            n.label()
                .is_some_and(|s| s.starts_with("Read parameters in isolated"))
        })
        .unwrap()
        .0;
    frame(vec![egui::Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        },
    )]);
}

fn approve_note(app: &mut Desktop, ctx: &Context) {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let binary = app.device_editor.scan_test_effect(
        session,
        BinaryFormat::Vst3,
        "NDMS_TEST_VST3_INSTRUMENT",
    );
    app.playback
        .approve_hosted(
            session,
            HostedApproval {
                stamp: session.stamp(),
                track,
                device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                plugin_id: NOTE,
                binary: Some(binary),
            },
        )
        .unwrap();
    app.device_editor
        .sync_hosted_loading(ctx, Some(session), &mut app.playback);
}

#[test]
#[ignore = "requires self-built Linux VST3 instrument, scanner and host"]
fn f2252_plugin_read_write_consent_history_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":NOTE,"bypassed":true}}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "plugins,devices,instruments", doc);
    let device = json!({"track":session(&app).track_id(0).unwrap(),"chain":"instrument"});
    app.mcp.host.plugins.share_catalog = true;
    approve_note(&mut app, &ctx);
    rejected(&read(&mut app, &ctx, &device));
    toggle_parameters(&mut app, &ctx);
    assert!(app.mcp.host.plugins.parameters);
    let info = result(&rpc(
        &mut app,
        &ctx,
        "describe_device",
        json!({"device":device,"limit":1}),
    ));
    assert_eq!(info["identity"]["name"], "NDMS VST3 Note");
    assert_eq!(info["parameters"][0]["name"], "Linear gain");
    assert_eq!(info["parameters"][0]["id"], "0");
    assert_eq!(info["parameters"][0]["details"]["display"], "50 %");
    let before = session(&app).stamp();
    rejected(&set(&mut app, &ctx, &device, "0", 0.25));
    assert_eq!(session(&app).stamp(), before);
    app.mcp.host.plugins.permissions.edit_project = true;
    let reply = call(
        &mut app,
        &ctx,
        "set_device_params",
        json!({"device":device,"raw":[{"index":0,"value":0.75}]}),
        |app| {
            if app.device_editor.pending_mcp_parameters() {
                app.mcp.host.plugins.permissions.edit_project = false;
            }
            app.mcp_reviews(&ctx);
        },
    );
    rejected(&reply);
    assert!(!app.mcp.host.plugins.permissions.edit_project);
    assert_eq!(session(&app).stamp(), before);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.5);
    app.mcp.host.plugins.permissions.edit_project = true;
    assert_eq!(value(&set(&mut app, &ctx, &device, "0", 0.25)), 0.25);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.25);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.5);
    app.dispatch(crate::Action::Redo, &ctx);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.25);
    let path = temp.path().join("test.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    app.settings.current.plugin_visibility =
        serde_json::from_value(json!({"disabled":[NOTE.to_string()]})).unwrap();
    rejected(&read(&mut app, &ctx, &device));
    app.settings.current.plugin_visibility = Default::default();
    let current = &app.workspace.as_ref().unwrap().session;
    app.device_editor
        .scan_test_effect(current, BinaryFormat::Vst3, "NDMS_TEST_VST3_INSTRUMENT");
    rejected(&read(&mut app, &ctx, &device));
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    assert!(app.mcp.server.is_none());
    app.mcp.port = 0;
    app.mcp.toolsets = "plugins,devices,instruments".into();
    app.start_mcp(&ctx);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.parameters = true;
    let device = json!({"track":session(&app).track_id(0).unwrap(),"chain":"instrument"});
    rejected(&read(&mut app, &ctx, &device));
    approve_note(&mut app, &ctx);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.25);
    toggle_parameters(&mut app, &ctx);
    rejected(&read(&mut app, &ctx, &device));
}

#[test]
#[ignore = "requires self-built Linux VST3 instrument, VST2 effect, scanner and host"]
fn f2237_rack_child_state_macros_replace_and_revoke() {
    check_rack_children(RackKind::Instrument, 3);
}

#[test]
#[ignore = "requires self-built Linux VST3 instrument, VST2 effect, scanner and host"]
fn f2237_drum_pad_child_state_macros_replace_and_revoke() {
    check_rack_children(RackKind::Drum, 4);
}

fn check_rack_children(kind: RackKind, code: i32) {
    use crate::devices_editor::RackHostedRequest;
    let mut rack_state = RackState::empty(kind);
    rack_state.chains.push(Chain {
        instrument: Child {
            plugin_id: NOTE.to_string(),
            ..Default::default()
        },
        effects: vec![Child {
            plugin_id: FX.to_string(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let (doc, r) = ProjectDocument::new()
        .with_plugin_state(&rack_state.encode().unwrap())
        .unwrap();
    let doc = doc
        .with_manifest(
            json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":code,"state":r}}]}),
        )
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, temp.path(), "plugins,devices,instruments", doc);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.parameters = true;
    app.mcp.host.plugins.permissions.edit_project = true;
    let track = session(&app).track_id(0).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let note = json!({"track":track,"chain":"instrument","rack":{"chain":0,"kind":"instrument"}});
    let fx = json!({"track":track,"chain":"instrument","rack":{"chain":0,"kind":"audio","slot":0}});
    let approval = |stamp, slot, plugin, enabled| RackHostedRequest {
        stamp,
        track,
        rack,
        rack_slot: None,
        address: RackHostedAddress {
            chain: 0,
            drum: None,
            slot,
        },
        plugin,
        enabled,
    };
    for (slot, plugin, format, env, device) in [
        (
            None,
            NOTE,
            BinaryFormat::Vst3,
            "NDMS_TEST_VST3_INSTRUMENT",
            &note,
        ),
        (
            Some(0),
            FX,
            BinaryFormat::Vst2,
            "NDMS_TEST_VST2_FIXTURE",
            &fx,
        ),
    ] {
        let current = &mut app.workspace.as_mut().unwrap().session;
        current
            .apply(
                current.stamp(),
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::ActivateHostedChild {
                        chain: 0,
                        slot,
                        plugin_id: plugin,
                    },
                }],
            )
            .unwrap();
        let binary = app.device_editor.scan_test_effect(current, format, env);
        rejected(&read(&mut app, &ctx, device));
        let current = &app.workspace.as_ref().unwrap().session;
        app.playback
            .set_rack_hosted(
                current,
                approval(current.stamp(), slot, plugin, true),
                Some(binary),
            )
            .unwrap();
        app.device_editor
            .sync_hosted_loading(&ctx, Some(current), &mut app.playback);
    }
    let snapshot = result(&rpc(&mut app, &ctx, "get_rack", json!({"trackId":track})));
    assert_eq!(snapshot["chains"][0]["instrumentName"], "NDMS VST3 Note");
    assert_eq!(value(&set(&mut app, &ctx, &note, "0", 0.125)), 0.125);
    assert_eq!(value(&set(&mut app, &ctx, &fx, "vst2-p0", 0.875)), 0.875);
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.125);
    assert_eq!(value(&read(&mut app, &ctx, &fx)), 0.875);
    let add = |app: &mut Desktop, device: i32, index: usize, min: f32, max: f32| {
        rpc(
            app,
            &ctx,
            "add_macro_mapping",
            json!({"trackId":track,"macro":0,"chain":0,"deviceIndex":device,"paramIndex":index,"rangeMin":min,"rangeMax":max}),
        )
    };
    let before = session(&app).stamp();
    rejected(&add(&mut app, -1, 999, 0., 1.));
    assert_eq!(session(&app).stamp(), before);
    assert_eq!(result(&add(&mut app, -1, 0, 1., 0.)), 0);
    assert_eq!(result(&add(&mut app, 0, 0, 0., 1.)), 1);
    let edit = |app: &mut Desktop, tool, args: Value| {
        let mut args = args;
        args["trackId"] = json!(track);
        result(&rpc(app, &ctx, tool, args))
    };
    assert_eq!(
        edit(
            &mut app,
            "set_macro_curve",
            json!({"macro":0,"curve":"exp"})
        ),
        2
    );
    edit(&mut app, "set_macro", json!({"macro":0,"value":2.0}));
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.0);
    assert_eq!(value(&read(&mut app, &ctx, &fx)), 1.0);
    edit(&mut app, "set_macro", json!({"macro":0,"value":0.5}));
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.75);
    assert_eq!(value(&read(&mut app, &ctx, &fx)), 0.25);
    let path = temp.path().join("rack.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    let restored = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let root = restored
        .device_id(restored.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(
        restored.rack_state(root).unwrap(),
        session(&app).rack_state(rack).unwrap()
    );
    assert!(
        restored
            .rack_hosted_id(root, approval(restored.stamp(), None, NOTE, true).address)
            .is_none()
    );
    rejected(&set(&mut app, &ctx, &note, "0", 0.25));
    edit(&mut app, "duplicate_rack_chain", json!({"chain":0}));
    let mut copy = note.clone();
    copy["rack"]["chain"] = json!(1);
    rejected(&read(&mut app, &ctx, &copy));
    app.dispatch(crate::Action::Undo, &ctx);
    edit(
        &mut app,
        "set_chain_instrument",
        json!({"chain":0,"instrumentKind":0}),
    );
    let mappings = edit(&mut app, "list_macro_mappings", json!({}));
    assert_eq!(mappings.as_array().unwrap().len(), 1);
    assert_eq!(value(&read(&mut app, &ctx, &fx)), 0.25);
    app.dispatch(crate::Action::Undo, &ctx);
    // History restores the child and its mappings. A removed instance loses consent.
    rejected(&read(&mut app, &ctx, &note));
    let current = &app.workspace.as_ref().unwrap().session;
    let binary = app.device_editor.rack_plugin_approval(NOTE, true).unwrap();
    app.playback
        .set_rack_hosted(current, approval(current.stamp(), None, NOTE, true), binary)
        .unwrap();
    app.device_editor
        .sync_hosted_loading(&ctx, Some(current), &mut app.playback);
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.75);
    edit(&mut app, "remove_macro_mapping", json!({"index":0}));
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.125);
    let current = &app.workspace.as_ref().unwrap().session;
    app.playback
        .set_rack_hosted(current, approval(current.stamp(), Some(0), FX, false), None)
        .unwrap();
    rejected(&read(&mut app, &ctx, &fx));
    assert_eq!(value(&read(&mut app, &ctx, &note)), 0.125);
}

/// Nota opens its generic parameter window for a plug-in that has no window of its own.
#[test]
#[ignore = "requires self-built Linux VST3 instrument, scanner and host"]
fn open_plugin_editor_shows_the_parameters_of_a_plugin_without_a_window() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":NOTE,"bypassed":true}}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "plugins", doc);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.permissions.editors = true;
    approve_note(&mut app, &ctx);
    let track = session(&app).track_id(0).unwrap();
    let mut texts = Vec::new();
    let mut request = |app: &mut Desktop, tool, open| {
        let mut events = vec![];
        let args = json!({"trackId":track,"deviceIndex":-1});
        let reply = call(app, &ctx, tool, args, |app| {
            let input = egui::RawInput {
                events: std::mem::take(&mut events),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                // Closing first keeps the settings for the project, as each frame does.
                app.tick_live_plugin_moves(ctx);
                app.poll_plugin_editor(ctx, &mut vec![]);
                app.mcp_reviews(ctx);
            });
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            texts = nodes
                .iter()
                .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
                .collect();
            events.extend(
                nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some("Approve"))
                    .map(|&(target, _)| {
                        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                            action: egui::accesskit::Action::Click,
                            target,
                            data: None,
                        })
                    }),
            );
        });
        assert_eq!(result(&reply), Value::Null, "{tool}");
        assert_eq!(app.device_editor.has_plugin_editor(), open, "{tool}");
        for _ in 0..3 {
            let output = ctx.run(Default::default(), |ctx| {
                app.poll_plugin_editor(ctx, &mut vec![]);
            });
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            texts = nodes
                .iter()
                .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
                .collect();
        }
        let shown = texts.iter().any(|text| text.contains("Linear gain"));
        assert_eq!(shown, open, "{tool}: {texts:?}");
    };
    request(&mut app, "open_plugin_editor", true);
    request(&mut app, "open_plugin_editor", true);
    request(&mut app, "close_plugin_editor", false);
}

#[test]
#[ignore = "requires self-built Linux VST3 instrument, scanner and host"]
fn f2252_failed_restore_preserves_the_opaque_payload_and_history() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&[1, 2, 3])
        .unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":-1,"pluginId":NOTE,"state":reference}}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "plugins", doc);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.parameters = true;
    app.mcp.host.plugins.permissions.edit_project = true;
    approve_note(&mut app, &ctx);
    let device = json!({"track":session(&app).track_id(0).unwrap(),"chain":"instrument"});
    let before = session(&app).stamp();
    rejected(&read(&mut app, &ctx, &device));
    rejected(&set(&mut app, &ctx, &device, "0", 0.75));
    assert_eq!(session(&app).stamp(), before);
    assert_eq!(
        session(&app).document().manifest()["tracks"][0]["instrument"]["state"],
        reference
    );
    assert!(!session(&app).can_undo());
}

#[test]
#[ignore = "requires self-built Linux VST2 instrument, scanner and host"]
fn f2204_scanned_vst2_instrument_replacement_and_history_keep_consent_local() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0},"name":"Fixture"}]
        }))
        .unwrap();
    let mut app = start(&ctx, temp.path(), "plugins,instruments", doc);
    let current = &app.workspace.as_ref().unwrap().session;
    let track = current.track_id(0).unwrap();
    let device = json!({"track":track,"chain":"instrument"});
    let binary = app.device_editor.scan_test_effect(
        current,
        BinaryFormat::Vst2,
        "NDMS_TEST_VST2_INSTRUMENT_FIXTURE",
    );
    let plugin = PluginId::Vst2(0x4e444e32);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.parameters = true;
    app.mcp.host.plugins.permissions.edit_project = true;
    let listing = result(&rpc(&mut app, &ctx, "list_plugins", json!({})));
    assert_eq!(listing[0]["id"], json!(plugin));
    assert!(
        listing[0]["description"]
            .as_str()
            .unwrap()
            .starts_with("NDMS Note | VST2 | inst | NDMS | ")
    );
    let index = result(&rpc(
        &mut app,
        &ctx,
        "find_plugin",
        json!({"identifier":plugin}),
    ));
    assert_eq!(listing[0]["index"], index);
    result(&rpc(
        &mut app,
        &ctx,
        "set_track_instrument_plugin",
        json!({"trackId":track,"catalogIndex":index}),
    ));
    rejected(&read(&mut app, &ctx, &device));
    let current = &app.workspace.as_ref().unwrap().session;
    let id = current.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert_eq!(
        current.document().manifest()["tracks"][0]["instrument"]["bypassed"],
        true
    );
    app.playback
        .approve_hosted(
            current,
            HostedApproval {
                stamp: current.stamp(),
                track,
                device: id,
                plugin_id: plugin,
                binary: Some(binary),
            },
        )
        .unwrap();
    app.device_editor
        .sync_hosted_loading(&ctx, Some(current), &mut app.playback);
    assert_eq!(
        value(&set(&mut app, &ctx, &device, "vst2-p0", 0.375)),
        0.375
    );
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.375);
    let before = session(&app).document().manifest().clone();
    assert_eq!(
        result(&rpc(
            &mut app,
            &ctx,
            "set_track_instrument",
            json!({"trackId":track,"kind":4})
        )),
        true
    );
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Instrument, 0),
        Some(id)
    );
    rejected(&read(&mut app, &ctx, &device));
    app.dispatch(crate::Action::Redo, &ctx);
    assert_eq!(
        session(&app).document().manifest()["tracks"][0]["instrument"]["kind"],
        4
    );
}

#[test]
#[ignore = "requires self-built Linux VST3 effect, scanner and host"]
fn f2252_audio_rack_uses_the_approved_insert_for_values_and_macro_ranges() {
    check_audio_rack(false);
}

#[test]
#[ignore = "requires self-built Linux VST3 effect, scanner and host"]
fn f1659_master_rack_shares_an_approved_plugin_with_mcp_until_the_project_reopens() {
    check_audio_rack(true);
}

fn check_audio_rack(on_master: bool) {
    use crate::devices_editor::RackHostedRequest;
    use ndms_session::TrackId;
    let plugin = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            plugin_id: plugin.to_string(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let (doc, r) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let bus = json!({"devices":[{"builtinKind":5,"state":r}]});
    let manifest = if on_master {
        json!({"formatVersion":39,"tracks":[],"master":bus})
    } else {
        json!({"formatVersion":39,"tracks":[{"type":0,"devices":bus["devices"]}]})
    };
    let doc = doc.with_manifest(manifest).unwrap();
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, temp.path(), "plugins,devices,instruments", doc);
    app.mcp.host.plugins.share_catalog = true;
    app.mcp.host.plugins.parameters = true;
    app.mcp.host.plugins.permissions.edit_project = true;
    let current = &mut app.workspace.as_mut().unwrap().session;
    let track = current.track_id(0).unwrap_or(TrackId::MASTER);
    assert_eq!(track == TrackId::MASTER, on_master);
    let rack = current.device_id(track, DeviceKind::Audio, 0).unwrap();
    let slot = Some(0);
    current
        .apply(
            current.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::ActivateHostedChild {
                    chain: 0,
                    slot,
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let binary =
        app.device_editor
            .scan_test_effect(current, BinaryFormat::Vst3, "NDMS_TEST_VST3_FIXTURE");
    let request = RackHostedRequest {
        stamp: current.stamp(),
        track,
        rack,
        rack_slot: Some(0),
        address: RackHostedAddress {
            drum: None,
            chain: 0,
            slot,
        },
        plugin,
        enabled: true,
    };
    app.playback
        .set_rack_hosted(current, request, Some(binary))
        .unwrap();
    app.device_editor
        .sync_hosted_loading(&ctx, Some(current), &mut app.playback);
    let device =
        json!({"track":track,"chain":"audio","index":0,"rack":{"chain":0,"kind":"audio","slot":0}});
    assert_eq!(value(&set(&mut app, &ctx, &device, "0", 0.125)), 0.125);
    let info = result(&rpc(
        &mut app,
        &ctx,
        "describe_device",
        json!({"device":device}),
    ));
    assert_eq!(info["identity"]["name"], "NDMS VST3 Gain");
    assert_eq!(info["parameters"][0]["value"], 0.125);
    let mut edit = |tool, mut args: Value| {
        args["trackId"] = json!(track);
        args["deviceIndex"] = json!(0);
        result(&rpc(&mut app, &ctx, tool, args))
    };
    assert_eq!(
        edit(
            "add_effect_rack_mapping",
            json!({"macro":7,"chain":0,"targetDevice":0,"paramIndex":0})
        ),
        0
    );
    edit("set_effect_rack_macro", json!({"macro":7,"value":0.25}));
    edit(
        "set_mapping_range",
        json!({"index":0,"rangeMin":1.0,"rangeMax":0.0}),
    );
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.75);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.25);
    app.dispatch(crate::Action::Redo, &ctx);
    assert_eq!(value(&read(&mut app, &ctx, &device)), 0.75);

    let path = temp.path().join("Shared.nota");
    let saved = session(&app).rack_state(rack).unwrap();
    // History restores the plug-in, but not the processing approval it had.
    let remove = Command::EditRack {
        rack,
        edit: RackEdit::RemoveChain { chain: 0 },
    };
    app.dispatch(crate::Action::Commands(vec![remove]), &ctx);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap(), saved);
    rejected(&read(&mut app, &ctx, &device));

    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    let root = session(&app).device_id(track, DeviceKind::Audio, 0);
    let Some(root) = root.or_else(|| {
        let track = session(&app).track_id(0)?;
        session(&app).device_id(track, DeviceKind::Audio, 0)
    }) else {
        panic!("the reopened project has its rack");
    };
    assert_eq!(session(&app).rack_state(root).unwrap(), saved);
    // Reopening stops the server and forgets every approval.
    app.start_mcp(&ctx);
    rejected(&read(&mut app, &ctx, &device));
    app.stop_mcp();
}
