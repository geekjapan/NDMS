// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use eframe::egui::{CentralPanel, Context};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::appearance::http_tests::{call, result, start};
use crate::{Desktop, settings::Language};

const RATE: u32 = 48_000;

fn render(app: &Desktop) -> Vec<[f32; 2]> {
    let document = app.workspace.as_ref().unwrap().session.document();
    Renderer::prepare(document, RATE)
        .unwrap()
        .render(4200, 128)
        .unwrap()
        .frames
}

fn master_card(app: &mut Desktop, ctx: &Context, title: &str) {
    let mut commands = Vec::new();
    let output = ctx.run(Default::default(), |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            app.device_editor.show_master_chain(
                ui,
                &app.workspace.as_ref().unwrap().session,
                Language::English,
                &mut commands,
            );
        });
    });
    assert!(commands.is_empty());
    assert!(
        output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(title)),
        "Missing {title}"
    );
}

#[test]
fn master_inserts_keep_their_detector_in_a_saved_effect_rack_and_in_playback() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("Input.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    let mut key = vec![[0.; 2]; 4096];
    key[777..2800].fill([0.8; 2]);
    for (name, frames) in [("key.wav", key), ("program.wav", vec![[0.05; 2]; 4096])] {
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join("samples").join(name))
        .unwrap();
    }
    // The key is inaudible and its post-insert signal is silent.
    fs::write(
        root.join("project.json"),
        json!({"formatVersion":39,"tracks":[
            {"audioClips":[{"sample":"samples/program.wav"}]},
            {"mainOutput":-1,"audioClips":[{"sample":"samples/key.wav"}],
             "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]}
        ]})
        .to_string(),
    )
    .unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(
        &ctx,
        fixture.path(),
        "core,devices",
        ProjectDocument::open(&root).unwrap(),
    );
    let tool = |app: &mut Desktop, name, args| result(&call(app, &ctx, name, args, |_| {}));
    let source = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    let device = json!({"track":0,"chain":"audio","index":0});
    let raw: Vec<_> = [-35., 8., 0.1, 20., 0., 0., 100., 1.]
        .into_iter()
        .enumerate()
        .map(|(index, value)| json!({"index":index,"value":value}))
        .collect();
    assert_eq!(
        tool(&mut app, "add_device", json!({"trackId":0,"kind":1})),
        0
    );
    master_card(&mut app, &ctx, "Compressor");
    tool(
        &mut app,
        "set_device_params",
        json!({"device":device,"raw":raw}),
    );
    let route = |app: &mut Desktop, tap_pre| {
        tool(
            app,
            "set_device_sidechain",
            json!({
                "trackId":0,"deviceIndex":0,"sourceTrackId":source,"gainDb":-3,"tapPre":tap_pre
            }),
        )
    };
    route(&mut app, false);
    let post = render(&app);
    route(&mut app, true);
    let pre = render(&app);
    assert_eq!(pre[..777], post[..777]);
    // ea4778c2 track center pan, Compressor and Utility at 128 frames per block.
    for (actual, expected) in [(pre[1024][0], 0.001711), (post[1024][0], 0.0353553)] {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }
    tool(&mut app, "add_device", json!({"trackId":0,"kind":4}));
    tool(
        &mut app,
        "group_devices",
        json!({"trackId":0,"fxFirst":0,"fxCount":2}),
    );
    master_card(&mut app, &ctx, "Audio Effect Rack");
    let child =
        json!({"track":0,"chain":"audio","index":0,"rack":{"chain":0,"kind":"audio","slot":1}});
    tool(
        &mut app,
        "set_device_params",
        json!({"device":child,"raw":[{"index":0,"value":-6}]}),
    );
    tool(
        &mut app,
        "set_effect_rack_volume",
        json!({"trackId":0,"deviceIndex":0,"value":0.5}),
    );
    let wet = render(&app);
    assert!((wet[400][0] / pre[400][0] - 0.25).abs() < 0.01);
    assert!(wet[1024][0] < wet[400][0] / 10.);
    tool(
        &mut app,
        "set_device_bypass",
        json!({"trackId":0,"deviceIndex":0,"bypassed":true}),
    );
    assert!(render(&app)[1024][0] > 0.02);
    for action in ["undo", "redo", "undo"] {
        assert_eq!(tool(&mut app, action, json!({})), true);
        assert_eq!(render(&app) == wet, action == "undo");
    }
    let path = fixture.path().join("Saved.nota");
    let session = &mut app.workspace.as_mut().unwrap().session;
    ndms_storage::save_as(session.document(), &path).unwrap();
    session.replace(ProjectDocument::open(&path).unwrap());
    let mut engine = Renderer::prepare(session.document(), RATE).unwrap();
    let mut live = vec![[f32::NAN; 2]; wet.len()];
    for block in live.chunks_mut(257) {
        engine.process(block);
    }
    assert!(!engine.faulted());
    for (index, (expected, actual)) in wet.iter().zip(live).enumerate() {
        assert_eq!(*expected, actual, "PCM differs at frame {index}");
    }
    let rack = tool(
        &mut app,
        "get_effect_rack",
        json!({"trackId":0,"deviceIndex":0}),
    );
    assert_eq!(rack["volume"], 0.5);
    assert_eq!(rack["chains"][0]["deviceCount"], 2);
    assert_eq!(
        tool(
            &mut app,
            "get_device_state",
            json!({"device":child,"raw":true})
        )["parameters"][0]["value"],
        -6.
    );
    master_card(&mut app, &ctx, "Audio Effect Rack");
    app.stop_mcp();
}
