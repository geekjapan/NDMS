// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::View;
use crate::studio::SessionSelection;

const PRIMARY: egui::PointerButton = egui::PointerButton::Primary;

fn desktop(ctx: &Context, manifest: serde_json::Value, tab: Tab) -> Desktop {
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.browser_visible = true;
    app.show_inspector = false;
    app.show_mixer = false;
    app.workspace = Some(Workspace::new(
        ProjectDocument::new().with_manifest(manifest).unwrap(),
        ctx,
        false,
    ));
    app.browser.tab = tab;
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn bounds(output: &egui::FullOutput, label: &str) -> Rect {
    let bounds = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some(label))
        .filter_map(|(_, node)| node.bounds())
        .find(|bounds| bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0)
        .unwrap_or_else(|| panic!("missing control {label:?}"));
    Rect::from_min_max(
        Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
        Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
    )
}

/// The Arrangement's clickable Master track header, skipping the top transport bar's Master label
/// (which fits at 1200 px once the fader has Nota's 120 px bar, MainWindow.axaml 435).
fn master_header(output: &egui::FullOutput) -> Pos2 {
    let bounds = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.label() == Some("Master") && node.supports_action(accesskit::Action::Click)
        })
        .filter_map(|(_, node)| node.bounds())
        .find(|bounds| bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0)
        .expect("missing clickable Master track header");
    Pos2::new(
        bounds.x0.midpoint(bounds.x1) as f32,
        bounds.y0.midpoint(bounds.y1) as f32,
    )
}

fn search(ctx: &Context, app: &mut Desktop, query: &str) -> egui::FullOutput {
    let frame = desktop_draw(ctx, app, Vec::new());
    let field = text_position(&frame, "Search devices").unwrap();
    desktop_draw(ctx, app, pointer(field, PRIMARY, true));
    desktop_draw(ctx, app, pointer(field, PRIMARY, false));
    desktop_draw(ctx, app, vec![Event::Text(query.into())])
}

fn drop(ctx: &Context, app: &mut Desktop, from: Pos2, to: Pos2) {
    desktop_draw(ctx, app, pointer(from, PRIMARY, true));
    desktop_draw(ctx, app, vec![Event::PointerMoved(to)]);
    assert!(
        egui::DragAndDrop::has_any_payload(ctx),
        "no payload from {from:?} to {to:?}"
    );
    desktop_draw(ctx, app, pointer(to, PRIMARY, false));
}

fn kinds(session: &ProjectSession, track: usize) -> Vec<i64> {
    session.document().manifest()["tracks"][track]["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["builtinKind"].as_i64().unwrap())
        .collect()
}

#[test]
fn f1799_audio_file_drag_selects_the_destination_after_session_commit() {
    for on_edit in [false, true] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({
                "formatVersion":39, "tracks":[{"type":0,"name":"First"},{"type":0,"name":"Second"}]
            }),
            Tab::Files,
        );
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("Shot.wav");
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 48_000],
        }
        .write_wav(&file)
        .unwrap();
        app.browser.preferences.roots.push(root);
        app.browser.library.push(Entry::new(file, String::new()));
        app.browser.preferences.sample_player.auto = false;
        app.view = View::Session;
        let first = session(&app).track_id(0).unwrap();
        let second = session(&app).track_id(1).unwrap();
        app.dispatch(Action::SelectTrack(first), &ctx);
        let before = session(&app).document().manifest().clone();
        let frame = desktop_draw(&ctx, &mut app, vec![]);
        let source = text_position(&frame, "Shot.wav").unwrap();
        let edit = bounds(&frame, "Edit slot on Second in scene 2");
        let at = if on_edit {
            edit.center()
        } else {
            edit.left_center() - vec2(18., 0.)
        };
        drop(&ctx, &mut app, source, at);
        app.poll_panels(&ctx);
        assert!(app.browser.importing_audio());
        assert_eq!(
            app.workspace.as_ref().unwrap().selected_track(),
            Some(first)
        );
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while app.browser.importing_audio() {
            assert!(std::time::Instant::now() < until);
            app.poll_panels(&ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        let after = session(&app).document().manifest().clone();
        assert_eq!(after["tracks"][1]["sessionSlots"][0]["scene"], 1);
        assert_eq!(
            app.workspace.as_ref().unwrap().selected_track(),
            Some(second)
        );
        assert_eq!(
            app.studio.session_selection(session(&app)),
            Some(SessionSelection::Slot {
                track: second,
                scene: 1
            })
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
    }
}

#[test]
fn f1799_drag_indexed_one_shot_from_filter_to_another_arrangement_lane() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39, "transport":{"bpm":100,"key":"D"},
            "tracks":[{"type":0,"name":"First"},{"type":0,"name":"Second"}]
        }),
        Tab::Files,
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("One Shots/Room/Test_120bpm_Am.wav");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 192_000],
    }
    .write_wav(&file)
    .unwrap();
    let bytes = std::fs::read(&file).unwrap();
    app.browser.preferences.sample_player.auto = false;
    app.browser.preferences.match_key = true;
    app.browser.set_pack_roots(&ctx, vec![root]);
    let until = std::time::Instant::now() + Duration::from_secs(15);
    while !app.browser.scans.is_empty() || app.browser.index.analysing() {
        app.poll_panels(&ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    let first = session(&app).track_id(0).unwrap();
    let second = session(&app).track_id(1).unwrap();
    app.dispatch(Action::SelectTrack(first), &ctx);
    let before = session(&app).document().manifest().clone();
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    desktop_draw(&ctx, &mut app, vec![click(&frame, "One-shots")]);
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    let from = bounds(&frame, "Test_120bpm_Am.wav").center();
    let to = bounds(&frame, "Second arrangement lane").center();
    drop(&ctx, &mut app, from, to);
    app.poll_panels(&ctx);
    assert!(app.browser.importing_audio());
    while app.browser.importing_audio() {
        assert!(std::time::Instant::now() < until);
        app.poll_panels(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    let after = session(&app).document().manifest().clone();
    assert_eq!(before["tracks"][0], after["tracks"][0]);
    let clip = &after["tracks"][1]["audioClips"][0];
    assert!(clip["startBeat"].as_f64().unwrap() > 0.);
    assert_ne!(clip["warpEnabled"], 1);
    assert_eq!(clip["pitchSemitones"].as_i64().unwrap_or_default(), 0);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(second)
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
}

#[test]
fn f1799_arrangement_rack_drop_adds_a_track_at_the_drop_beat() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39, "tracks":[{"type":1,"name":"Keep rack","instrument":{"kind":3,"chains":[]}}]
        }),
        Tab::Instruments,
    );
    let frame = search(&ctx, &mut app, "Vol");
    let before = session(&app).document().manifest().clone();
    let at = bounds(&frame, "Keep rack arrangement lane").center();
    drop(&ctx, &mut app, text_position(&frame, "Volt").unwrap(), at);
    let after = session(&app).document().manifest().clone();
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    let created = session(&app).track_id(1).unwrap();
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(created)
    );
    assert_eq!(after["tracks"][1]["instrument"]["kind"], 6);
    assert!(
        after["tracks"][1]["midiClips"][0]["startBeat"]
            .as_f64()
            .unwrap()
            > 0.
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

#[test]
fn f1791_project_tempo_filter_includes_rounded_endpoints() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"transport":{"bpm":123},"tracks":[]}),
        Tab::Files,
    );
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for tempo in [115, 116, 130, 131] {
        let path = root.join(format!("Loop_{tempo}bpm.wav"));
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.2; 2]; 4000],
        }
        .write_wav(&path)
        .unwrap();
    }
    app.browser.set_pack_roots(&ctx, vec![root]);
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !app.browser.scans.is_empty() || app.browser.index.analysing() {
        app.poll_panels(&ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    desktop_draw(&ctx, &mut app, vec![click(&frame, "BPM")]);
    let menu = desktop_draw(&ctx, &mut app, vec![]);
    desktop_draw(&ctx, &mut app, vec![click(&menu, "Project tempo ±5%")]);
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    for tempo in [115, 116, 130, 131] {
        assert_eq!(
            control(
                &frame,
                &format!("Loop_{tempo}bpm.wav"),
                accesskit::Action::Click
            )
            .is_some(),
            matches!(tempo, 116 | 130),
            "{tempo}"
        );
    }
}

#[test]
fn f1791_similar_menu_works_while_the_selected_file_is_waiting_for_analysis() {
    let ctx = context();
    let mut app = desktop(&ctx, json!({"formatVersion":39,"tracks":[]}), Tab::Files);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    app.browser.preferences.roots.push(root.clone());
    for name in ["A_hit.wav", "B_hit.wav", "C_loop.wav"] {
        let path = root.join(name);
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.2; 2]; 4000],
        }
        .write_wav(&path)
        .unwrap();
        app.browser.library.push(Entry::new(path, String::new()));
    }
    app.browser.index.reset(vec![root.clone()]);
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    let at = bounds(&frame, "A_hit.wav").center();
    for pressed in [true, false] {
        desktop_draw(
            &ctx,
            &mut app,
            pointer(at, egui::PointerButton::Secondary, pressed),
        );
    }
    let menu = desktop_draw(&ctx, &mut app, vec![]);
    desktop_draw(&ctx, &mut app, vec![click(&menu, "Show similar sounds")]);
    // A second registered folder finishes scanning while the first waits for analysis.
    let second = tempfile::tempdir().unwrap();
    let another = second.path().canonicalize().unwrap();
    std::fs::copy(root.join("A_hit.wav"), another.join("D_hit.wav")).unwrap();
    app.browser.preferences.roots.push(another.clone());
    app.browser.scan_folder(&ctx, another.clone());
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        app.poll_panels(&ctx);
        if app.browser.scans.is_empty() && !app.browser.index.analysing() {
            break;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut matches = [root.join("B_hit.wav"), another.join("D_hit.wav")];
    matches.sort();
    assert_eq!(app.browser.index.similar().unwrap(), matches);
    assert!(!app.dirty());
}

#[test]
fn f1799_drag_onto_hosted_or_custom_instrument_preserves_track_and_undo() {
    for instrument in [
        json!({"kind":-1,"pluginId":PluginId::Vst3([16;16]),"bypassed":true}),
        json!({"kind":20,"name":"Custom fixture"}),
    ] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{
                "type":1,"name":"Keep track","instrument":instrument,"volume":0.4,
                "devices":[{"builtinKind":0}],"midiClips":[{"startBeat":0.0,"lengthBeats":4.0,"notes":[]}]
            }]}),
            Tab::Instruments,
        );
        let frame = search(&ctx, &mut app, "Vol");
        let before = session(&app).document().manifest().clone();
        let at = bounds(&frame, "Keep track arrangement lane").center();
        drop(&ctx, &mut app, text_position(&frame, "Volt").unwrap(), at);
        assert_eq!(session(&app).document().manifest(), &before);
        let modal = desktop_draw(&ctx, &mut app, vec![]);
        desktop_draw(&ctx, &mut app, vec![click(&modal, "Replace")]);
        let after = session(&app).document().manifest().clone();
        let row = &after["tracks"][0];
        assert_eq!(row["instrument"]["kind"], 6);
        for property in ["volume", "devices", "midiClips"] {
            assert_eq!(row[property], before["tracks"][0][property]);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
    }
}

#[test]
fn f1799_master_accepts_a_bypassed_catalog_effect_and_retains_existing_devices() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":0,"name":"Track"}],
        "master":{"devices":[{"builtinKind":0}]}}),
        Tab::AudioEffects,
    );
    let plugin = PluginId::Vst3([77; 16]);
    app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
        id: plugin,
        name: "Fixture FX".into(),
        instrument: false,
        sidechain: None,
        vendor: None,
        category: None,
        version: 1,
    }];
    let frame = search(&ctx, &mut app, "Fixture");
    let before = session(&app).document().manifest().clone();
    let master = master_header(&frame);
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "Fixture FX").unwrap(),
        master,
    );
    let after = session(&app).document().manifest().clone();
    let fx = &after["master"]["devices"];
    assert_eq!(fx[0], before["master"]["devices"][0]);
    assert_eq!(fx[1]["pluginId"], plugin.to_string());
    assert_eq!(fx[1]["bypassed"], true);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Master.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let (_, index, device) = reopened
        .hosted_effect(ndms_session::HostedEffect::Master(1), plugin)
        .unwrap();
    assert_eq!(index, 1);
    assert_eq!(device, &fx[1]);
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

#[test]
fn f1799_card_boundaries_insert_and_center_requires_confirmation_to_replace() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[{
                "type":0, "name":"Card target",
                "devices":[{"builtinKind":0},{"builtinKind":1}]
            }]
        }),
        Tab::AudioEffects,
    );
    let track = session(&app).track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(track), &ctx);
    app.settings.current.dock_placement.detail = crate::workspace_ui::dock::DetailPlacement::Center;
    app.show_devices_detail();

    let frame = search(&ctx, &mut app, "Pris");
    let source = text_position(&frame, "Prism").unwrap();
    let card = bounds(&frame, "Compressor");
    // The cards stand side by side, so the gap is at the left (DeviceChainView.cs:230).
    let gap = Pos2::new(card.left() - 8.0, card.center().y);
    let before = session(&app).document().manifest().clone();
    let first = session(&app)
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let second = session(&app)
        .device_id(track, DeviceKind::Audio, 1)
        .unwrap();
    let prism = crate::devices_editor::available_devices(DeviceKind::Audio)
        .into_iter()
        .find(|&(_, name)| name == "prism")
        .unwrap()
        .0 as i64;
    drop(&ctx, &mut app, source, gap);
    assert_eq!(kinds(session(&app), 0), [0, prism, 1]);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Audio, 0),
        Some(first)
    );
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Audio, 2),
        Some(second)
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);

    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let title = bounds(&frame, "EQ");
    let bypass = bounds(&frame, "Bypass EQ");
    let card = frame
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Rect(panel) = &shape.shape else {
                return None;
            };
            (panel.rect.contains_rect(title)
                && panel.rect.contains_rect(bypass)
                && shape.clip_rect.contains(panel.rect.center()))
            .then_some(panel.rect)
        })
        .min_by(|a, b| a.area().total_cmp(&b.area()))
        .expect("visible EQ card");
    let at = card.center();
    drop(&ctx, &mut app, text_position(&frame, "Prism").unwrap(), at);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(
        matches!(app.modal, Some(crate::Modal::BrowserDeviceDrop { .. })),
        "expected replacement confirmation at {at:?} in {card:?}, title {title:?}, bypass {bypass:?}"
    );
    let modal = desktop_draw(&ctx, &mut app, Vec::new());
    desktop_draw(&ctx, &mut app, vec![click(&modal, "Replace")]);
    assert_eq!(kinds(session(&app), 0), [prism, 1]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn f1799_factory_preset_drops_on_return_and_master_with_one_undo_each() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"name":"Unselected source"},
                {"type":2,"name":"Room return","returnIndex":0}
            ]
        }),
        Tab::AudioEffects,
    );
    let room = session(&app).track_id(1).unwrap();
    let before = session(&app).document().manifest().clone();
    let frame = search(&ctx, &mut app, "Master Til");
    let source = text_position(&frame, "Master Tilt").unwrap();
    let return_lane = bounds(&frame, "Room return arrangement lane").center();
    drop(&ctx, &mut app, source, return_lane);
    assert_eq!(app.workspace.as_ref().unwrap().selected_track(), Some(room));
    let preset = ndms_session::preset::state(session(&app), room, DeviceKind::Audio, 0);
    assert_eq!(preset.id, "eq/Master Tilt");
    assert!(!preset.modified);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);

    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let master = master_header(&frame);
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "Master Tilt").unwrap(),
        master,
    );
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    let device = &session(&app).document().manifest()["master"]["devices"][0];
    assert_eq!(device["builtinKind"], 0);
    assert_eq!(device["preset"]["id"], "eq/Master Tilt");
    assert!(!device["params"].as_array().unwrap().is_empty());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);

    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    desktop_draw(&ctx, &mut app, vec![click(&frame, "Master Tilt")]);
    assert_eq!(
        session(&app).document().manifest()["master"]["devices"][0]["preset"]["id"],
        "eq/Master Tilt"
    );
}

#[test]
fn f1799_session_drop_replaces_instrument_and_selects_exact_slot() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,"name":"Instrument target", "instrument":{"kind":9,"folded":true},
                "volume":0.42,"devices":[{"builtinKind":0}],
                "midiClips":[{"startBeat":0.0,"lengthBeats":4.0,"name":"Retain","notes":[]}]
            }]
        }),
        Tab::Instruments,
    );
    app.view = View::Session;
    let track = session(&app).track_id(0).unwrap();
    let old = session(&app).document().manifest()["tracks"][0].clone();
    let frame = search(&ctx, &mut app, "Vol");
    let target = bounds(&frame, "Edit slot on Instrument target in scene 2").center();
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "Volt").unwrap(),
        target,
    );
    assert_eq!(session(&app).document().manifest()["tracks"][0], old);
    let modal = desktop_draw(&ctx, &mut app, vec![]);
    desktop_draw(&ctx, &mut app, vec![click(&modal, "Replace")]);
    let landed = session(&app);
    let row = &landed.document().manifest()["tracks"][0];
    assert_eq!(row["instrument"]["kind"], 6);
    assert_eq!(row["midiClips"], old["midiClips"]);
    assert_eq!(row["volume"], old["volume"]);
    assert_eq!(row["devices"], old["devices"]);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(track)
    );
    assert!(matches!(app.studio.session_selection(landed),
        Some(SessionSelection::Slot { track: id, scene: 1 }) if id == track));
}

#[test]
fn f1799_drag_started_before_an_edit_cannot_change_the_new_revision() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[{"type":0,"name":"Target"}]
        }),
        Tab::AudioEffects,
    );
    let frame = search(&ctx, &mut app, "Pris");
    let source = text_position(&frame, "Prism").unwrap();
    let target = bounds(&frame, "Target arrangement lane").center();
    desktop_draw(&ctx, &mut app, pointer(source, PRIMARY, true));
    desktop_draw(&ctx, &mut app, vec![Event::PointerMoved(target)]);
    assert!(egui::DragAndDrop::has_any_payload(&ctx));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let changed = session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 131.0 }])
        .unwrap();
    desktop_draw(&ctx, &mut app, pointer(target, PRIMARY, false));
    assert_eq!(self::session(&app).stamp(), changed);
    assert!(self::session(&app).document().manifest()["tracks"][0]["devices"].is_null());
}

#[test]
fn f1799_instrument_dropped_on_audio_column_creates_selected_track_after_it() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[{"type":0,"name":"Audio target"},{"type":1,"name":"Following track"}]
        }),
        Tab::Instruments,
    );
    app.view = View::Session;
    let frame = search(&ctx, &mut app, "Vol");
    let before = session(&app).document().manifest().clone();
    let after = session(&app).track_id(1).unwrap();
    let at = bounds(&frame, "Edit slot on Audio target in scene 1").center();
    drop(&ctx, &mut app, text_position(&frame, "Volt").unwrap(), at);
    let created = session(&app).track_id(1).unwrap();
    assert_eq!(session(&app).track_id(2), Some(after));
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(created)
    );
    let row = &session(&app).document().manifest()["tracks"][1];
    assert_eq!(row["instrument"]["kind"], 6);
    assert_eq!(row["midiClips"][0]["startBeat"], 0.0);
    assert_eq!(row["midiClips"][0]["lengthBeats"], 4.0);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn f1799_user_preset_drops_onto_another_track_and_keeps_the_source() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"name":"Preset source","devices":[{"builtinKind":0}]},
                {"type":0,"name":"Preset destination"}
            ]
        }),
        Tab::Presets,
    );
    let source = session(&app).track_id(0).unwrap();
    let destination = session(&app).track_id(1).unwrap();
    let before = session(&app).document().manifest().clone();
    let (_, mut values) =
        ndms_session::preset::capture(session(&app), source, DeviceKind::Audio, 0).unwrap();
    values[0] = 1.0;
    app.browser.preferences.presets.push(
        serde_json::from_value(json!({
            "name":"User fixture",
            "family":"Audio",
            "kind":0,
            "params":values
        }))
        .unwrap(),
    );
    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "User fixture").unwrap(),
        bounds(&frame, "Preset destination arrangement lane").center(),
    );
    let landed = session(&app);
    assert_eq!(
        landed.document().manifest()["tracks"][0],
        before["tracks"][0]
    );
    let preset = ndms_session::preset::state(landed, destination, DeviceKind::Audio, 0);
    assert_eq!(preset.name, "User fixture");
    let (_, actual) =
        ndms_session::preset::capture(landed, destination, DeviceKind::Audio, 0).unwrap();
    assert_eq!(actual, values);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

fn track_transfer_desktop(
    ctx: &Context,
    view: View,
    frozen: Option<usize>,
) -> (Desktop, TrackId, TrackId) {
    let mut manifest = json!({
        "formatVersion": 39,
        "tracks": [
            {"type":1,"name":"Source","instrument":{"kind":0,"folded":true,"bypassed":true},
             "midiEffects":[{"kind":4,"folded":true,"params":[0.5]}],
             "devices":[{"builtinKind":1,"folded":true,"sidechainSource":2,"sidechainTapPre":true},
                        {"builtinKind":4,"folded":true,"params":[0.4]}],
             "midiClips":[{"startBeat":0.0,"lengthBeats":4.0,"notes":[]}],
             "automation":[
                {"target":4,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":0.3}]},
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
                {"target":2,"deviceIndex":1,"paramIndex":0,"points":[{"beat":2,"value":0.7}]}
             ]},
            {"type":1,"name":"Destination","instrument":{"kind":6},
             "midiEffects":[{"kind":1}],"devices":[{"builtinKind":3}],
             "midiClips":[{"startBeat":4.0,"lengthBeats":4.0,"notes":[]}]},
            {"type":0,"name":"Sidechain key"}
        ]
    });
    if let Some(track) = frozen {
        manifest["tracks"][track]["frozenState"] = json!("plugin-states/synthetic-freeze.bin");
    }
    let mut app = desktop(ctx, manifest, Tab::AudioEffects);
    let source = session(&app).track_id(0).unwrap();
    let target = session(&app).track_id(1).unwrap();
    app.view = view;
    app.browser_visible = false;
    app.dispatch(Action::SelectTrack(source), ctx);
    app.devices_detail_visible = false;
    app.show_inspector = true;
    app.inspector = crate::Inspector::Devices;
    (app, source, target)
}

fn transfer_frame(
    ctx: &Context,
    app: &mut Desktop,
    events: Vec<Event>,
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    let focused = !events
        .iter()
        .any(|event| matches!(event, Event::WindowFocused(false)));
    let mut raw = input(events, 1200.0);
    raw.focused = focused;
    raw.screen_rect.as_mut().unwrap().max.y = 900.0;
    raw.modifiers = modifiers;
    ctx.run(raw, |ctx| {
        let mut actions = Vec::new();
        app.shortcuts(ctx, &mut actions);
        app.draw(ctx, &mut actions);
        for action in actions {
            app.dispatch(action, ctx);
        }
    })
}

fn transfer_pointer(
    ctx: &Context,
    app: &mut Desktop,
    pos: Pos2,
    buttons: &[bool],
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    let events = std::iter::once(Event::PointerMoved(pos))
        .chain(buttons.iter().map(|&pressed| Event::PointerButton {
            pos,
            button: PRIMARY,
            pressed,
            modifiers,
        }))
        .collect();
    transfer_frame(ctx, app, events, modifiers)
}

fn transfer_drag(ctx: &Context, app: &mut Desktop, from: Pos2, to: Pos2, copy: bool) {
    use egui::Modifiers;

    transfer_pointer(ctx, app, from, &[true], Modifiers::NONE);
    transfer_pointer(ctx, app, to, &[], Modifiers::NONE);
    assert!(
        egui::DragAndDrop::has_any_payload(ctx),
        "no drag payload from {from:?} to {to:?}"
    );
    transfer_pointer(
        ctx,
        app,
        to,
        &[false],
        if copy {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        },
    );
}

fn select_transfer_range(ctx: &Context, app: &mut Desktop) -> egui::FullOutput {
    let frame = transfer_frame(ctx, app, vec![], egui::Modifiers::NONE);
    let frame = transfer_pointer(
        ctx,
        app,
        text_position(&frame, "Velocity").unwrap(),
        &[true, false],
        egui::Modifiers::NONE,
    );
    transfer_pointer(
        ctx,
        app,
        text_position(&frame, "Utility").unwrap(),
        &[true, false],
        egui::Modifiers::SHIFT,
    )
}

#[test]
fn f0463_device_header_drag_moves_in_arrangement_and_option_copies_in_session() {
    use egui::Modifiers;
    for (view, target_label, copy) in [
        (View::Arrangement, "Destination arrangement lane", false),
        (View::Session, "Edit slot on Destination in scene 2", true),
    ] {
        let ctx = context();
        let (mut app, source, target) = track_transfer_desktop(&ctx, view, None);
        let before = session(&app).document().manifest().clone();
        let stamp = session(&app).stamp();
        let moved = [
            (DeviceKind::Midi, 0, 1),
            (DeviceKind::Instrument, 0, 0),
            (DeviceKind::Audio, 0, 1),
            (DeviceKind::Audio, 1, 2),
        ]
        .map(|(kind, old, new)| {
            (
                kind,
                new,
                session(&app).device_id(source, kind, old).unwrap(),
            )
        });

        let frame = select_transfer_range(&ctx, &mut app);
        let from = text_position(&frame, if copy { "Utility" } else { "Synth" }).unwrap();
        let to = bounds(&frame, target_label).center();
        transfer_drag(&ctx, &mut app, from, to, copy);

        // Nota asks before the track goes and never for a copy (MainWindow.DeviceMoves.cs:68-77,
        // 113-115).
        transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let heading = "Move 4 devices to track";
        assert_eq!(
            text_position(&frame, heading).is_some(),
            !copy,
            "{heading} after drop on {target_label}. Status: {:?}",
            app.notice.as_ref().map(|notice| &notice.message),
        );
        if !copy {
            assert_eq!(session(&app).stamp(), stamp);
            assert!(!session(&app).can_undo());
            transfer_frame(
                &ctx,
                &mut app,
                vec![click(&frame, "Confirm move")],
                Modifiers::NONE,
            );
        }

        let landed = session(&app);
        let destination =
            &landed.document().manifest()["tracks"][landed.track_index(target).unwrap()];
        assert_eq!(
            app.workspace.as_ref().unwrap().selected_track(),
            Some(target)
        );
        assert_eq!(destination["instrument"], before["tracks"][0]["instrument"]);
        assert_eq!(
            destination["midiEffects"][1],
            before["tracks"][0]["midiEffects"][0]
        );
        assert_eq!(destination["devices"][2], before["tracks"][0]["devices"][1]);
        assert_eq!(
            destination["devices"][1]["sidechainSource"],
            if copy { 2 } else { 1 }
        );
        assert_eq!(destination["devices"][1]["sidechainTapPre"], true);
        assert_eq!(destination["midiClips"], before["tracks"][1]["midiClips"]);
        for (kind, index, id) in moved {
            assert_eq!(landed.device_id(target, kind, index).unwrap() == id, !copy);
        }
        if copy {
            assert_eq!(
                landed.document().manifest()["tracks"][0],
                before["tracks"][0]
            );
            assert!(destination["automation"].is_null());
        } else {
            assert!(landed.track_index(source).is_none());
            assert_eq!(
                destination["automation"],
                json!([
                    {"target":4,"deviceIndex":1,"paramIndex":0,"points":[{"beat":0,"value":0.3}]},
                    {"target":2,"deviceIndex":2,"paramIndex":0,"points":[{"beat":2,"value":0.7}]},
                    {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]}
                ])
            );
        }

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f0463_a_dragged_instrument_asks_only_when_clips_go_with_its_track() {
    use egui::Modifiers;
    // MainWindow.DeviceMoves.cs:44-51 and 106-138.
    let clip = json!([{"startBeat":0.0,"lengthBeats":4.0,"notes":[]}]);
    let slot = json!([{"scene":0,"lengthBeats":4.0,"notes":[]}]);
    for (clips, slots, no_stop, copy, asks) in [
        (json!([]), json!([]), json!([1]), false, false),
        (clip.clone(), json!([]), json!([]), false, true),
        (json!([]), slot, json!([]), false, true),
        (clip, json!([]), json!([]), true, false),
    ] {
        let ctx = context();
        let (mut app, ..) = track_transfer_desktop(&ctx, View::Arrangement, None);
        let mut manifest = session(&app).document().manifest().clone();
        manifest["tracks"][0]["midiClips"] = clips;
        manifest["tracks"][0]["sessionSlots"] = slots;
        manifest["tracks"][0]["sessionNoStop"] = no_stop;
        let document = session(&app).document().with_manifest(manifest).unwrap();
        app.replace(document, &ctx);
        let [source, target] = [0, 1].map(|index| session(&app).track_id(index).unwrap());
        app.dispatch(Action::SelectTrack(source), &ctx);
        app.inspector = crate::Inspector::Devices;
        let before = session(&app).document().manifest().clone();
        for _ in 0..3 {
            transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        }
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let from = text_position(&frame, "Synth").unwrap();
        let to = bounds(&frame, "Destination arrangement lane").center();
        transfer_drag(&ctx, &mut app, from, to, copy);
        transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        assert_eq!(
            text_position(&frame, "Confirm move").is_some(),
            asks,
            "{before}"
        );
        if asks {
            assert_eq!(session(&app).document().manifest(), &before);
            continue;
        }
        let landed = session(&app);
        assert_eq!(landed.track_index(source).is_some(), copy);
        let row = &landed.document().manifest()["tracks"][landed.track_index(target).unwrap()];
        assert_eq!(row["instrument"], before["tracks"][0]["instrument"]);
        assert_eq!(row["devices"], before["tracks"][1]["devices"]);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f0463_device_header_drag_rejects_incompatible_and_stale_track_drops() {
    use egui::Modifiers;
    let ctx = context();
    let (mut app, _, target) = track_transfer_desktop(&ctx, View::Arrangement, None);
    let frame = select_transfer_range(&ctx, &mut app);
    let source = text_position(&frame, "Synth").unwrap();
    let incompatible = bounds(&frame, "Sidechain key arrangement lane").center();
    let before = session(&app).document().manifest().clone();

    transfer_pointer(&ctx, &mut app, source, &[true], Modifiers::NONE);
    transfer_pointer(&ctx, &mut app, incompatible, &[], Modifiers::NONE);
    assert!(egui::DragAndDrop::has_any_payload(&ctx));
    transfer_pointer(&ctx, &mut app, incompatible, &[false], Modifiers::NONE);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(text_position(&frame, "Confirm move").is_none());
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());

    let destination = bounds(&frame, "Destination arrangement lane").center();
    transfer_pointer(&ctx, &mut app, source, &[true], Modifiers::NONE);
    transfer_pointer(&ctx, &mut app, destination, &[], Modifiers::NONE);
    assert!(egui::DragAndDrop::has_any_payload(&ctx));
    app.dispatch(
        Action::PanelCommands(
            session(&app).stamp(),
            vec![Command::DeleteTrack { track: target }],
        ),
        &ctx,
    );
    let stamp = session(&app).stamp();
    assert!(session(&app).track_index(target).is_none());
    transfer_pointer(&ctx, &mut app, destination, &[false], Modifiers::NONE);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(text_position(&frame, "Confirm move").is_none());
    assert_eq!(self::session(&app).stamp(), stamp);
    assert_eq!(
        self::session(&app).document().manifest()["tracks"][0]["instrument"],
        before["tracks"][0]["instrument"]
    );
}

#[test]
fn f0463_device_header_drag_moves_effects_together_and_reports_a_cleared_sidechain_key() {
    use egui::Modifiers;
    let ctx = context();
    let (mut app, source, target) = track_transfer_desktop(&ctx, View::Arrangement, None);
    let before = session(&app).document().manifest().clone();
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let compressor = text_position(&frame, "Compressor").unwrap();
    let utility = text_position(&frame, "Utility").unwrap();
    transfer_pointer(&ctx, &mut app, compressor, &[true, false], Modifiers::NONE);
    let frame = transfer_pointer(&ctx, &mut app, utility, &[true, false], Modifiers::SHIFT);
    let key = bounds(&frame, "Sidechain key arrangement lane").center();
    transfer_drag(&ctx, &mut app, utility, key, false);
    // Nota clears a key on the new track and reports it (EngineDeviceTransfer.cpp 126-137,
    // MainWindow.DeviceMoves.cs 134).
    let moved = &session(&app).document().manifest()["tracks"][2]["devices"];
    assert_eq!(kinds(session(&app), 2), [1, 4]);
    assert_eq!(moved[0]["sidechainSource"], -1);
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Moved 2 devices to Sidechain key. Disconnected: 1 sidechain."
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(source)
    );
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());

    // The move opened the device panel below. Look at the inspector again, where the undo
    // shows the source chain with both cards selected.
    app.devices_detail_visible = false;
    app.show_inspector = true;
    app.inspector = crate::Inspector::Devices;
    transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let utility = text_position(&frame, "Utility").unwrap();
    let destination = bounds(&frame, "Destination arrangement lane").center();
    transfer_drag(&ctx, &mut app, utility, destination, false);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(target)
    );
    assert_eq!(session(&app).track_index(source), Some(0));
    assert!(kinds(session(&app), 0).is_empty());
    assert_eq!(kinds(session(&app), 1), [3, 1, 4]);
    assert_eq!(
        session(&app).document().manifest()["tracks"][1]["devices"][1]["sidechainSource"],
        2
    );

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
}

#[test]
fn f0463_device_header_drag_interruption_cannot_move_effect_on_a_later_click() {
    use egui::Modifiers;

    for interruption in [
        Some(Event::WindowFocused(false)),
        Some(Event::PointerGone),
        None,
    ] {
        let ctx = context();
        let (mut app, _, _) = track_transfer_desktop(&ctx, View::Arrangement, None);
        let before = session(&app).document().manifest().clone();
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let from = text_position(&frame, "Utility").unwrap();
        let to = bounds(&frame, "Destination arrangement lane").center();
        transfer_pointer(&ctx, &mut app, from, &[true], Modifiers::NONE);
        transfer_pointer(&ctx, &mut app, to, &[], Modifiers::NONE);
        assert!(egui::DragAndDrop::has_any_payload(&ctx));
        if let Some(event) = interruption.clone() {
            transfer_frame(&ctx, &mut app, vec![event], Modifiers::NONE);
        }
        transfer_pointer(&ctx, &mut app, to, &[true], Modifiers::NONE);
        transfer_pointer(&ctx, &mut app, to, &[false], Modifiers::NONE);

        assert_eq!(
            session(&app).document().manifest(),
            &before,
            "{interruption:?}"
        );
        assert!(!session(&app).can_undo());
        assert!(!egui::DragAndDrop::has_any_payload(&ctx));
    }
}

#[test]
fn f0463_device_header_drag_uses_the_release_event_target_and_option_state() {
    use egui::Modifiers;

    let ctx = context();
    let (mut app, _, _) = track_transfer_desktop(&ctx, View::Arrangement, None);
    let before = session(&app).document().manifest().clone();
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let from = text_position(&frame, "Utility").unwrap();
    let released_at = bounds(&frame, "Destination arrangement lane").center();
    let moved_to = bounds(&frame, "Sidechain key arrangement lane").center();
    transfer_pointer(&ctx, &mut app, from, &[true], Modifiers::NONE);
    transfer_pointer(&ctx, &mut app, released_at, &[], Modifiers::ALT);
    assert!(egui::DragAndDrop::has_any_payload(&ctx));
    transfer_frame(
        &ctx,
        &mut app,
        vec![
            Event::PointerButton {
                pos: released_at,
                button: PRIMARY,
                pressed: false,
                modifiers: Modifiers::ALT,
            },
            Event::PointerMoved(moved_to),
        ],
        Modifiers::NONE,
    );

    let landed = session(&app);
    assert_eq!(
        landed.document().manifest()["tracks"][0],
        before["tracks"][0]
    );
    assert_eq!(kinds(landed, 1), [3, 4]);
    assert_eq!(
        landed.document().manifest()["tracks"][2],
        before["tracks"][2]
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
}

#[test]
fn f0463_device_header_drag_does_not_offer_a_transfer_with_a_frozen_track() {
    use egui::Modifiers;

    for frozen in [0, 1] {
        let ctx = context();
        let (mut app, _, _) = track_transfer_desktop(&ctx, View::Arrangement, Some(frozen));
        let before = session(&app).document().manifest().clone();
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let from = text_position(&frame, "Utility").unwrap();
        let to = bounds(&frame, "Destination arrangement lane").center();
        transfer_pointer(&ctx, &mut app, from, &[true], Modifiers::NONE);
        let hover = transfer_pointer(&ctx, &mut app, to, &[], Modifiers::NONE);
        assert_ne!(hover.platform_output.cursor_icon, egui::CursorIcon::Move);
        transfer_pointer(&ctx, &mut app, to, &[false], Modifiers::NONE);

        assert_eq!(
            session(&app).document().manifest(),
            &before,
            "track {frozen}"
        );
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f0463_device_header_drag_pointer_loss_preserves_only_completed_drops() {
    use egui::Modifiers;

    for cross_track in [true, false] {
        for outcome in [
            "release first",
            "pointer gone first",
            "pointer gone only",
            "focus lost",
        ] {
            let ctx = context();
            let (mut app, _, _) = track_transfer_desktop(&ctx, View::Arrangement, None);
            let before = session(&app).document().manifest().clone();
            let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
            let from = text_position(&frame, "Utility").unwrap();
            let to = if cross_track {
                bounds(&frame, "Destination arrangement lane").center()
            } else {
                text_position(&frame, "Compressor").unwrap() - egui::vec2(0.0, 5.0)
            };
            transfer_pointer(&ctx, &mut app, from, &[true], Modifiers::NONE);
            transfer_pointer(&ctx, &mut app, to, &[], Modifiers::NONE);
            assert!(egui::DragAndDrop::has_any_payload(&ctx));
            let release = Event::PointerButton {
                pos: to,
                button: PRIMARY,
                pressed: false,
                modifiers: Modifiers::NONE,
            };
            let events = match outcome {
                "release first" => vec![release, Event::PointerGone],
                "pointer gone first" => vec![Event::PointerGone, release],
                "pointer gone only" => vec![Event::PointerGone],
                "focus lost" => vec![release, Event::WindowFocused(false)],
                _ => unreachable!(),
            };
            transfer_frame(&ctx, &mut app, events, Modifiers::NONE);

            assert!(!egui::DragAndDrop::has_any_payload(&ctx));
            if outcome == "release first" {
                let (source, target): (&[i64], &[i64]) = if cross_track {
                    (&[1], &[3, 4])
                } else {
                    (&[4, 1], &[3])
                };
                assert_eq!(
                    kinds(session(&app), 0),
                    source,
                    "cross track: {cross_track}"
                );
                assert_eq!(
                    kinds(session(&app), 1),
                    target,
                    "cross track: {cross_track}"
                );
                assert!(session(&app).can_undo());
                app.dispatch(Action::Undo, &ctx);
            }
            assert_eq!(
                session(&app).document().manifest(),
                &before,
                "{outcome}, cross track: {cross_track}"
            );
            assert!(!session(&app).can_undo());
        }
    }
}

#[test]
fn f0463_master_headers_move_copy_reorder_and_restore_master_in_the_dock() {
    use egui::Modifiers;
    let ctx = context();
    let (mut app, source, target) = track_transfer_desktop(&ctx, View::Arrangement, None);
    let before = session(&app).document().manifest().clone();
    let utility = session(&app)
        .device_id(source, DeviceKind::Audio, 1)
        .unwrap();
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let master = master_header(&frame);
    transfer_drag(
        &ctx,
        &mut app,
        text_position(&frame, "Synth").unwrap(),
        master,
        false,
    );
    assert_eq!(session(&app).document().manifest(), &before);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    transfer_drag(
        &ctx,
        &mut app,
        text_position(&frame, "Utility").unwrap(),
        master,
        false,
    );
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    assert_eq!(session(&app).master_audio_device_id(0), Some(utility));
    let first = session(&app).document().manifest().clone();
    assert_eq!(first["master"]["automation"][0]["deviceIndex"], 0);
    assert_eq!(
        first["master"]["automation"][0]["points"],
        before["tracks"][0]["automation"][2]["points"]
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    assert_eq!(session(&app).document().manifest(), &first);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let from = text_position(&frame, "Utility").unwrap();
    let to = bounds(&frame, "Destination arrangement lane").center();
    transfer_drag(&ctx, &mut app, from, to, true);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(target)
    );
    assert_ne!(
        session(&app)
            .device_id(target, DeviceKind::Audio, 1)
            .unwrap(),
        utility
    );
    let copied = session(&app).document().manifest().clone();
    assert_eq!(copied["master"], first["master"]);
    assert_eq!(
        copied["tracks"][1]["devices"][1],
        first["master"]["devices"][0]
    );
    assert!(copied["tracks"][1]["automation"].is_null());
    app.devices_detail_visible = false;
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    transfer_drag(
        &ctx,
        &mut app,
        text_position(&frame, "Delay").unwrap(),
        master_header(&frame),
        true,
    );
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    let before_reorder = session(&app).document().manifest().clone();
    assert_eq!(before_reorder["tracks"], copied["tracks"]);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let first_card = bounds(&frame, "Utility");
    transfer_drag(
        &ctx,
        &mut app,
        text_position(&frame, "Delay").unwrap(),
        first_card.center_top() + vec2(0., 3.),
        false,
    );
    assert_eq!(session(&app).master_audio_device_id(1), Some(utility));
    assert_eq!(
        session(&app).document().manifest()["master"]["automation"][0]["deviceIndex"],
        1
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before_reorder);
    let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
    transfer_drag(
        &ctx,
        &mut app,
        text_position(&frame, "Utility").unwrap(),
        bounds(&frame, "Source arrangement lane").center(),
        false,
    );
    assert_eq!(
        session(&app).device_id(source, DeviceKind::Audio, 1),
        Some(utility)
    );
    assert_eq!(
        session(&app).document().manifest()["tracks"][0]["automation"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        &before["tracks"][0]["automation"][2]
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before_reorder);
}

#[test]
fn f0317_modular_headers_take_browser_effects_on_tracks_returns_and_master() {
    // Modular shows the Arrangement's own column, which takes drops on the tracks, on the
    // footer and below the tracks (ArrangementView.cs:426-429, 473-476).
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"Shown"},
            {"type":0,"name":"Other"},
            {"type":2,"name":"Room","returnIndex":0}
        ]}),
        Tab::AudioEffects,
    );
    app.view = crate::View::Modular;
    let shown = session(&app).track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(shown), &ctx);
    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let diagram = text_position(&frame, "Track diagram").unwrap();
    desktop_draw(&ctx, &mut app, pointer(diagram, PRIMARY, true));
    desktop_draw(&ctx, &mut app, pointer(diagram, PRIMARY, false));
    app.browser.tab = Tab::AudioEffects;
    let frame = search(&ctx, &mut app, "Master Til");
    let effect = text_position(&frame, "Master Tilt").unwrap();
    for (name, path) in [
        ("Other", "/tracks/1/devices/0/preset/id"),
        ("Room", "/tracks/2/devices/0/preset/id"),
        ("Master", "/master/devices/0/preset/id"),
    ] {
        let before = session(&app).stamp();
        let frame = desktop_draw(&ctx, &mut app, Vec::new());
        let header = bounds(&frame, &format!("Arrangement volume {name}")).center();
        drop(&ctx, &mut app, effect, header);
        let manifest = session(&app).document().manifest();
        assert_eq!(
            manifest.pointer(path).and_then(|id| id.as_str()),
            Some("eq/Master Tilt"),
            "{name}"
        );
        assert_eq!(session(&app).stamp().revision, before.revision + 1);
    }
    assert!(
        session(&app).document().manifest()["tracks"][0]["devices"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "the shown track keeps its own devices"
    );
}

#[test]
fn f0317_modular_headers_refuse_instruments_on_returns_and_add_tracks_below() {
    // An instrument has no home on a Return, while dropping below the tracks starts a new one
    // (ArrangementView.cs:426-429, 1644-1645).
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"Shown"},
            {"type":2,"name":"Room","returnIndex":0}
        ]}),
        Tab::Instruments,
    );
    app.view = crate::View::Modular;
    let shown = session(&app).track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(shown), &ctx);
    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let diagram = text_position(&frame, "Track diagram").unwrap();
    desktop_draw(&ctx, &mut app, pointer(diagram, PRIMARY, true));
    desktop_draw(&ctx, &mut app, pointer(diagram, PRIMARY, false));
    app.browser.tab = Tab::Instruments;
    let frame = search(&ctx, &mut app, "Vol");
    let volt = text_position(&frame, "Volt").unwrap();
    let before = session(&app).document().manifest().clone();
    let room = bounds(&frame, "Arrangement volume Room").center();
    drop(&ctx, &mut app, volt, room);
    assert_eq!(session(&app).document().manifest(), &before);

    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let shown = bounds(&frame, "Arrangement volume Shown");
    let room = bounds(&frame, "Arrangement volume Room");
    let below = egui::pos2(shown.center().x, shown.bottom().midpoint(room.top()));
    drop(&ctx, &mut app, volt, below);
    let after = session(&app).document().manifest();
    assert_eq!(after["tracks"].as_array().unwrap().len(), 3);
    assert_eq!(after["tracks"][2]["instrument"]["kind"], 6);
}

#[test]
fn f0463_browser_master_drop_still_selects_master_and_reopens_its_headers_in_inspector() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":0,"name":"Audio"}]}),
        Tab::AudioEffects,
    );
    app.show_inspector = true;
    app.inspector = crate::Inspector::Devices;
    app.devices_detail_visible = false;
    let track = session(&app).track_id(0).unwrap();
    app.dispatch(Action::SelectTrack(track), &ctx);
    let frame = search(&ctx, &mut app, "Master Til");
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "Master Tilt").unwrap(),
        master_header(&frame),
    );
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    assert_eq!(
        session(&app).document().manifest()["master"]["devices"][0]["preset"]["id"],
        "eq/Master Tilt"
    );
    app.browser_visible = false;
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    assert!(text_position(&frame, "EQ").is_some());
    let audio = bounds(&frame, "Audio arrangement lane").center();
    desktop_draw(&ctx, &mut app, pointer(audio, PRIMARY, true));
    let frame = desktop_draw(&ctx, &mut app, pointer(audio, PRIMARY, false));
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(track)
    );
    let master = master_header(&frame);
    desktop_draw(&ctx, &mut app, pointer(master, PRIMARY, true));
    desktop_draw(&ctx, &mut app, pointer(master, PRIMARY, false));
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    assert!(text_position(&frame, "EQ").is_some());
}

/// `BrowserView.cs` 382 at ea4778c2.
#[test]
fn f1734_a_new_window_opens_the_browser_on_instruments() {
    let app = crate::Desktop::initialize(&context(), vec![], None, None, Default::default());
    assert!(app.browser.tab == Tab::Instruments);
}

/// `TrackInspectorView.cs` 171-176 at ea4778c2.
#[test]
fn f1741_the_inspector_says_what_the_master_is() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":0,"name":"Audio"}],"master":{"name":"Mix"}}),
        Tab::TrackInspector,
    );
    let generation = session(&app).stamp().generation;
    app.dispatch(Action::SelectMixerMaster(generation), &ctx);
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    let note = "Every track ends up here. Its devices are in the Devices panel.";
    assert!(text_position(&frame, "Mix").is_some());
    assert!(text_position(&frame, note).is_some());

    // The Effects tab offers plug-ins for Master too (F1814).
    app.browser.select_tab(Tab::AudioEffects);
    let frame = desktop_draw(&ctx, &mut app, vec![]);
    let hint = "Activate an effect to add it to Master.";
    assert!(text_position(&frame, hint).is_some());
}

#[test]
fn f0463_arp_header_transfer_preserves_steps_and_detaches_only_the_old_local_target() {
    use egui::Modifiers;
    let mut params = vec![0.; 127];
    params[111] = 45.;
    params[126] = 1.;
    let lane = json!({"target":4,"deviceIndex":0,"paramIndex":111,"points":[{"beat":0,"value":64,"curve":0.25}]});
    let arp = json!({"kind":0,"folded":true,"params":params,"ccDestDevice":0,"ccDestParam":0,"ccDepth":0.375});
    let neighbor = json!({"kind":0,"folded":true,"ccDestDevice":0,"ccDestParam":0,"ccDepth":0.625});
    for (copy, view) in [(false, View::Arrangement), (true, View::Session)] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[
            {"type":1,"name":"Source","instrument":{"kind":0},"midiEffects":[arp,neighbor],
             "devices":[{"builtinKind":4}],"automation":[lane,{"target":4,"deviceIndex":1,"paramIndex":0,"points":[]}]},
            {"type":1,"name":"Destination","instrument":{"kind":0},"midiEffects":[{"kind":1}],
             "devices":[{"builtinKind":4}]}]}),
            Tab::AudioEffects,
        );
        app.view = view;
        app.browser_visible = false;
        app.show_inspector = true;
        app.inspector = crate::Inspector::Devices;
        let source = session(&app).track_id(0).unwrap();
        let target = session(&app).track_id(1).unwrap();
        app.dispatch(Action::SelectTrack(source), &ctx);
        app.devices_detail_visible = false;
        let id = session(&app)
            .device_id(source, DeviceKind::Midi, 0)
            .unwrap();
        let before = session(&app).document().manifest().clone();
        let frame = transfer_frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let to = if copy {
            "Edit slot on Destination in scene 2"
        } else {
            "Destination arrangement lane"
        };
        transfer_drag(
            &ctx,
            &mut app,
            text_position(&frame, "Arpeggiator").unwrap(),
            bounds(&frame, to).center(),
            copy,
        );
        let after = session(&app).document().manifest().clone();
        let dst = &after["tracks"][1];
        let mut detached = arp.clone();
        detached["ccDestDevice"] = json!(-1);
        detached["ccDestParam"] = json!(-1);
        assert_eq!(dst["midiEffects"][1], detached);
        assert_eq!(
            session(&app)
                .device_id(target, DeviceKind::Midi, 1)
                .unwrap()
                == id,
            !copy
        );
        if copy {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert!(dst["automation"].is_null());
        } else {
            let mut moved = lane.clone();
            moved["deviceIndex"] = json!(1);
            assert_eq!(dst["automation"], json!([moved]));
            assert_eq!(after["tracks"][0]["midiEffects"], json!([neighbor]));
            assert_eq!(
                after["tracks"][0]["automation"],
                json!([{"target":4,"deviceIndex":0,"paramIndex":0,"points":[]}])
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Arp.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        assert_eq!(
            ProjectDocument::open(&path).unwrap().manifest()["tracks"],
            after["tracks"]
        );
    }
}

#[test]
fn f1706_dragging_a_reopened_plugin_preset_appends_to_the_target_without_enabling_it() {
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"name":"Current"},
                {"type":0,"name":"Preset destination","devices":[{"builtinKind":0}]}
            ]
        }),
        Tab::Presets,
    );
    let dir = tempfile::tempdir().unwrap();
    let plugin = PluginId::Vst2(0x4e444732);
    let state = ndms_plugins::PluginState::from_bytes(plugin, vec![0, 255, 2]).unwrap();
    app.browser.configure(Some(dir.path().into()));
    app.browser
        .save_plugin_preset(
            "Drop fixture",
            DeviceKind::Audio,
            "Gain".into(),
            state.clone(),
        )
        .unwrap();
    app.browser.configure(Some(dir.path().into()));
    app.browser.tab = Tab::Presets;
    app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
        sidechain: None,
        id: plugin,
        name: "Gain".into(),
        vendor: None,
        category: None,
        version: 1,
        instrument: false,
    }];
    let before = session(&app).document().manifest().clone();
    let destination = session(&app).track_id(1).unwrap();
    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    drop(
        &ctx,
        &mut app,
        text_position(&frame, "Drop fixture").unwrap(),
        bounds(&frame, "Preset destination arrangement lane").center(),
    );
    let landed = session(&app);
    assert_eq!(kinds(landed, 1), [0, -1]);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(destination)
    );
    let id = landed.device_id(destination, DeviceKind::Audio, 1).unwrap();
    let (_, node) = landed.hosted_device(destination, id, plugin).unwrap();
    assert_eq!(node["bypassed"], true);
    assert_eq!(node["preset"]["name"], "Drop fixture");
    let recalled = ndms_session::read_hosted_plugin_state(
        landed.document(),
        plugin,
        node["state"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(recalled.as_bytes(), state.as_bytes());
    let after = landed.document().manifest().clone();
    assert_eq!(before["tracks"][0], after["tracks"][0]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

fn rack_drop_target(
    ctx: &Context,
    app: &mut Desktop,
    output: &mut egui::FullOutput,
    label: &str,
) -> Pos2 {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(3);
    let target = loop {
        if let Some(id) = control(output, label, accesskit::Action::Click) {
            break id;
        }
        assert!(Instant::now() < deadline, "rack did not load {label}");
        std::thread::sleep(Duration::from_millis(5));
        *output = desktop_draw(ctx, app, Vec::new());
    };
    // The short Devices dock may still be scrolling to the newly selected card.
    desktop_draw(
        ctx,
        app,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            target,
            action: accesskit::Action::ScrollIntoView,
            data: None,
        })],
    );
    let mut previous = None;
    loop {
        *output = desktop_draw(ctx, app, Vec::new());
        let position = text_position(output, label);
        if let Some(at) = position
            && previous == position
        {
            return at;
        }
        assert!(Instant::now() < deadline, "unsettled rack target {label}");
        previous = position;
    }
}

#[test]
fn f1613_external_instrument_drag_layers_over_empty_and_populated_racks_without_approval() {
    use ndms_session::{RackEdit, RackHostedAddress};
    for (kind, initial, target, note) in [
        (3, None, None, -1),
        (3, Some(6), None, -1),
        (4, Some(6), None, 37),
        (3, None, Some("Add chain"), -1),
        (3, Some(-1), Some("Chain 1"), -1),
        (3, Some(6), Some("Chain 1"), -1),
    ] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"name":"Layers","instrument":{"kind":kind}}]}),
            Tab::Instruments,
        );
        if target.is_none() {
            app.view = View::Session;
        }
        let plugin = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            id: plugin,
            name: "Layer fixture".into(),
            sidechain: None,
            vendor: None,
            category: None,
            version: 1,
            instrument: true,
        }];
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        if let Some(instrument) = initial {
            let mut setup = vec![RackEdit::AddChain {
                instrument_kind: Some(instrument),
            }];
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
        }
        let before = session(&app).rack_state(rack).unwrap();
        let revision = session(&app).stamp().revision;
        if target.is_some() {
            app.dispatch(Action::SelectTrack(track), &ctx);
            app.settings.current.dock_placement.detail =
                crate::workspace_ui::dock::DetailPlacement::Center;
            app.show_devices_detail();
            let stamp = session(&app).stamp();
            app.device_editor.select_palette_device(stamp, track, rack);
        }
        let mut output = search(&ctx, &mut app, "Layer fixt");
        let to = if let Some(label) = target {
            rack_drop_target(&ctx, &mut app, &mut output, label)
        } else {
            bounds(&output, "Edit slot on Layers in scene 1").center()
        };
        let source = text_position(&output, "Layer fixture").expect("plug-in browser row");
        drop(&ctx, &mut app, source, to);
        assert_eq!(
            session(&app).stamp().revision,
            revision + 1,
            "{target:?} over {initial:?}"
        );
        let after = session(&app).rack_state(rack).unwrap();
        let chain = before.chains.len();
        assert_eq!(after.chains.len(), chain + 1);
        assert_eq!(after.chains[..chain], before.chains);
        assert_eq!(after.chains[chain].instrument.plugin_id, plugin.to_string());
        assert_eq!(after.chains[chain].trigger, note);
        let address = RackHostedAddress {
            drum: None,
            chain,
            slot: None,
        };
        assert!(session(&app).rack_hosted_id(rack, address).is_none());
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        assert!(app.playback.rack_hosted_approvals(session(&app)).is_empty());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layers.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let id = loaded
            .device_id(loaded.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(loaded.rack_state(id).unwrap(), after);
        assert!(loaded.rack_hosted_id(id, address).is_none());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), after);
    }
}

/// PresetService.cs:191-200 loads the notes and motion of a sequence in a chain too.
#[test]
fn a_twin_sequence_dropped_on_a_rack_brings_its_notes() {
    use ndms_instruments::twin_authoring::TwinProgram;
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":1,"name":"Layers","instrument":{"kind":3}}]}),
        Tab::Instruments,
    );
    app.view = View::Session;
    let track = session(&app).track_id(0).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let before = session(&app).document().manifest().clone();
    search(&ctx, &mut app, "Morph Seq");
    let output = desktop_draw(&ctx, &mut app, Vec::new());
    let source = text_position(&output, "Morph Sequence").unwrap();
    let slot = bounds(&output, "Edit slot on Layers in scene 1").center();
    drop(&ctx, &mut app, source, slot);
    let state = session(&app).rack_state(rack).unwrap();
    let chain = &state.chains.last().unwrap().instrument;
    assert_eq!(chain.kind, 18);
    let program = TwinProgram::read(chain.payload.bytes()).unwrap();
    let preset = ndms_session::preset::factory_catalog()
        .iter()
        .find(|preset| preset.id == "twin/Morph Sequence")
        .unwrap();
    assert_eq!(
        Some(&program.preset_patterns().unwrap()),
        preset.patch(true).unwrap().twin_patterns()
    );
    let pattern = program.pattern(0).unwrap();
    assert!(pattern.sequencer_on && !pattern.motion.is_empty());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn f1613_external_instrument_dropped_on_a_rack_lane_starts_an_unapproved_track() {
    for kind in [3, 4] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"name":"Keep rack","instrument":{"kind":kind}}]}),
            Tab::Instruments,
        );
        let plugin = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
        app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            id: plugin,
            name: "Layer fixture".into(),
            sidechain: None,
            vendor: None,
            category: None,
            version: 1,
            instrument: true,
        }];
        let frame = search(&ctx, &mut app, "Layer fixt");
        let before = session(&app).document().manifest().clone();
        let source = text_position(&frame, "Layer fixture").expect("plug-in browser row");
        let lane = bounds(&frame, "Keep rack arrangement lane").center();
        drop(&ctx, &mut app, source, lane);
        let after = session(&app).document().manifest().clone();
        assert_eq!(after["tracks"].as_array().unwrap().len(), 2);
        assert_eq!(after["tracks"][0], before["tracks"][0]);
        let created = &after["tracks"][1];
        assert_eq!(created["instrument"]["pluginId"], plugin.to_string());
        assert_eq!(created["instrument"]["bypassed"], true);
        assert!(created["midiClips"][0]["startBeat"].as_f64().unwrap() > 0.);
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        assert_eq!(
            app.playback.track_hosted_approvals(session(&app)).count(),
            0
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &after);
    }
}

#[test]
fn f1613_row_drop_layers_instruments_and_rechecks_approval_before_replacing_a_drum_pad() {
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_racks::RackKind;
    use ndms_session::RackEdit;
    for kind in [RackKind::Instrument, RackKind::Drum] {
        let ctx = context();
        let code = if kind == RackKind::Instrument { 3 } else { 4 };
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":code}}]}),
            Tab::Instruments,
        );
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut setup = vec![RackEdit::AddChain {
            instrument_kind: Some(6),
        }];
        if kind == RackKind::Drum {
            setup.push(RackEdit::SetChainTrigger { chain: 0, note: 46 });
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
        let stamp = session(&app).stamp();
        let plugin = PluginId::Vst2(12345);
        let descriptor = PluginDescriptor {
            id: plugin,
            name: "Test".into(),
            sidechain: None,
            version: 1,
            instrument: true,
            vendor: None,
            category: None,
        };
        let target = Target::Rack {
            track,
            rack: RackTarget {
                device: rack,
                outer_chain: None,
                kind,
                placement: RackPlacement::Chain(0),
            },
        };
        Source::Plugin(DeviceKind::Instrument, plugin, descriptor.name.clone())
            .queue(&ctx, stamp, target);
        let request = Request::take(&ctx).unwrap();
        app.browser_device_drop(&ctx, request.clone(), false);
        assert_eq!(session(&app).stamp(), stamp);
        app.device_editor.palette_catalog_fixture = vec![descriptor];
        app.browser_device_drop(&ctx, request.clone(), false);
        if kind == RackKind::Drum {
            assert!(matches!(
                app.modal.take(),
                Some(crate::Modal::BrowserDeviceDrop { .. })
            ));
            assert_eq!(session(&app).stamp(), stamp);
            let approved = std::mem::take(&mut app.device_editor.palette_catalog_fixture);
            app.browser_device_drop(&ctx, request.clone(), true);
            assert_eq!(session(&app).stamp(), stamp);
            app.device_editor.palette_catalog_fixture = approved;
            app.browser_device_drop(&ctx, request.clone(), true);
        }
        let after = session(&app).rack_state(rack).unwrap();
        if kind == RackKind::Drum {
            assert_eq!(after.chains.len(), 1);
            assert_eq!(after.chains[0].trigger, 46);
        } else {
            assert_eq!(after.chains.len(), 2);
            assert_eq!(after.chains[0], before.chains[0]);
        }
        assert_eq!(
            after.chains.last().unwrap().instrument.plugin_id,
            plugin.to_string()
        );
        app.browser_device_drop(&ctx, request, true);
        assert_eq!(session(&app).stamp().revision, stamp.revision + 1);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), after);
    }
}

#[test]
fn f1613_drops_fill_the_first_sixteen_drum_pads_then_need_a_named_pad() {
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_racks::RackKind;
    use ndms_session::RackEdit;
    let plugin = PluginId::Vst2(12345);
    let descriptor = PluginDescriptor {
        id: plugin,
        name: "Test".into(),
        sidechain: None,
        version: 1,
        instrument: true,
        vendor: None,
        category: None,
    };
    for source in [
        Source::Builtin(DeviceKind::Instrument, 6),
        Source::Plugin(DeviceKind::Instrument, plugin, descriptor.name.clone()),
    ] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":4}}]}),
            Tab::Instruments,
        );
        app.device_editor.palette_catalog_fixture = vec![descriptor.clone()];
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let setup: Vec<_> = (36..51)
            .enumerate()
            .flat_map(|(chain, note)| {
                [
                    RackEdit::AddChain {
                        instrument_kind: Some(6),
                    },
                    RackEdit::SetChainTrigger { chain, note },
                ]
            })
            .map(|edit| Command::EditRack { rack, edit })
            .collect();
        app.dispatch(Action::Commands(setup), &ctx);
        let drop = |app: &mut Desktop, pad| {
            source.clone().queue(
                &ctx,
                session(app).stamp(),
                Target::Rack {
                    track,
                    rack: RackTarget {
                        device: rack,
                        outer_chain: None,
                        kind: RackKind::Drum,
                        placement: RackPlacement::NewChain { pad },
                    },
                },
            );
            app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);
        };
        let pads = |app: &Desktop| -> Vec<_> {
            let state = session(app).rack_state(rack).unwrap();
            state.chains.iter().map(|chain| chain.trigger).collect()
        };

        drop(&mut app, None);
        assert_eq!(pads(&app), (36..52).collect::<Vec<_>>());
        let full = session(&app).stamp();
        drop(&mut app, None);
        assert_eq!(pads(&app), (36..52).collect::<Vec<_>>());
        assert_eq!(session(&app).stamp(), full);
        assert_eq!(
            app.notice.as_ref().unwrap().message,
            "All 16 drum pads are used."
        );
        drop(&mut app, Some(52));
        assert_eq!(pads(&app), (36..53).collect::<Vec<_>>());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(pads(&app), (36..52).collect::<Vec<_>>());
    }
}

#[test]
fn f1659_master_rack_chains_accept_effect_drops_and_keep_master_selected() {
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_racks::RackKind;
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":0}],"master":{"devices":[{"builtinKind":5}]}}),
        Tab::AudioEffects,
    );
    let plugin = PluginId::Vst3([77; 16]);
    app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
        id: plugin,
        name: "Fixture FX".into(),
        instrument: false,
        sidechain: None,
        vendor: None,
        category: None,
        version: 1,
    }];
    let rack = session(&app)
        .device_id(TrackId::MASTER, DeviceKind::Audio, 0)
        .unwrap();
    let before = session(&app).rack_state(rack).unwrap();
    for (source, placement) in [
        (
            Source::Plugin(DeviceKind::Audio, plugin, "Fixture FX".into()),
            RackPlacement::NewChain { pad: None },
        ),
        (
            Source::Builtin(DeviceKind::Audio, 1),
            RackPlacement::Chain(0),
        ),
    ] {
        source.queue(
            &ctx,
            session(&app).stamp(),
            Target::Rack {
                track: TrackId::MASTER,
                rack: RackTarget {
                    device: rack,
                    outer_chain: None,
                    kind: RackKind::Audio,
                    placement,
                },
            },
        );
        app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);
        assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
    }
    let after = session(&app).rack_state(rack).unwrap();
    let effects = &after.chains[0].effects;
    assert_eq!(effects[0].plugin_id, plugin.to_string());
    assert!(effects[0].bypassed);
    assert_eq!((effects[1].kind, effects.len()), (1, 2));
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap(), before);
    app.dispatch(Action::Redo, &ctx);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap(), after);
}

#[test]
fn f1814_custom_over_a_mapped_instrument_asks_first_and_comes_back_in_one_undo() {
    use device_drop::{Placement, Request, Source, Target};
    use ndms_session::{LaunchMapping, LaunchSource, SongMidiTarget};

    let volt = json!({"kind":6,"params":[0.25]});
    let lane = json!([{"target":3,"deviceIndex":-1,"paramIndex":0,
                       "points":[{"beat":1,"value":0.5}]}]);
    let cable = json!([{"sourceKind":0,"targetTrack":0,"targetKind":1,"device":-1,"param":0}]);
    for (instrument, automation, cables, mapped) in [
        (&volt, &lane, &json!([]), false),
        (&volt, &json!([]), &cable, false),
        (&volt, &json!([]), &json!([]), true),
        // An untouched instrument has no settings, but something can still point at it.
        (&json!({"kind":0}), &lane, &json!([]), false),
        (&volt, &lane, &cable, true),
    ] {
        let label = format!("{instrument} {automation} {cables} {mapped}");
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[
                {"type":1,"name":"Keys","instrument":instrument,"automation":automation},
                {"type":0,"name":"Source","cvLinks":cables}
            ]}),
            Tab::Instruments,
        );
        let track = session(&app).track_id(0).unwrap();
        let device = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        if mapped {
            let learn = Command::SetSongMidiMapping {
                target: SongMidiTarget::Device {
                    device,
                    parameter: 0,
                    custom: None,
                },
                mapping: Some(LaunchMapping::new(LaunchSource::Cc {
                    channel: 0,
                    number: 21,
                })),
                name: "Level".into(),
            };
            app.dispatch(Action::Commands(vec![learn]), &ctx);
            assert_eq!(session(&app).document().midi_map_rows().len(), 1, "{label}");
        }
        let stamp = session(&app).stamp();
        let manifest = session(&app).document().manifest().clone();
        let rows = session(&app).document().midi_map_rows().to_vec();
        let ask = |app: &mut Desktop, answer| {
            Source::Builtin(DeviceKind::Instrument, 20).queue(
                &ctx,
                session(app).stamp(),
                Target::Track {
                    track,
                    scene: 0,
                    placement: Placement::ReplaceInstrument { ask: true },
                },
            );
            app.dispatch(
                Action::BrowserDeviceDrop(Request::take(&ctx).unwrap(), false),
                &ctx,
            );
            assert!(
                matches!(app.modal, Some(crate::Modal::BrowserDeviceDrop { .. })),
                "{label}"
            );
            let modal = desktop_draw(&ctx, app, Vec::new());
            desktop_draw(&ctx, app, vec![click(&modal, answer)]);
            assert!(app.modal.is_none(), "{label}");
        };

        ask(&mut app, "Cancel");
        assert_eq!(session(&app).stamp(), stamp, "{label}");
        assert_eq!(session(&app).document().manifest(), &manifest, "{label}");
        assert_eq!(session(&app).document().midi_map_rows(), rows, "{label}");

        ask(&mut app, "Replace");
        let after = &session(&app).document().manifest()["tracks"];
        assert_eq!(after[0]["instrument"]["kind"], 20, "{label}");
        assert_eq!(after[0]["automation"], json!([]), "{label}");
        assert!(
            after[1]["cvLinks"].as_array().is_none_or(Vec::is_empty),
            "{label}"
        );
        assert!(
            session(&app).document().midi_map_rows().is_empty(),
            "{label}"
        );

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &manifest, "{label}");
        assert_eq!(session(&app).document().midi_map_rows(), rows, "{label}");
        assert_eq!(
            session(&app).device_id(track, DeviceKind::Instrument, 0),
            Some(device),
            "{label}"
        );
    }
}

/// Nota inserts a plug-in effect on a chain of any rack; only a Rhythm voice and a MIDI rack
/// refuse it (RackCardView.cs:806-816, IRackAccess.cs:76, 329, 388).
#[test]
fn f1613_a_plugin_effect_lands_bypassed_on_instrument_drum_and_nested_chains() {
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_racks::RackKind;
    use ndms_session::{RackEdit, RackHostedAddress};
    let plugin = PluginId::Vst3([77; 16]);
    for (code, outer_chain, placement) in [
        (3, None, RackPlacement::Chain(0)),
        (3, None, RackPlacement::NewChain { pad: None }),
        (4, None, RackPlacement::Chain(0)),
        (3, Some(1), RackPlacement::Chain(0)),
    ] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"name":"Rack","instrument":{"kind":code}}]}),
            Tab::AudioEffects,
        );
        app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            id: plugin,
            name: "Fixture FX".into(),
            instrument: false,
            sidechain: None,
            vendor: None,
            category: None,
            version: 1,
        }];
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut setup = vec![RackEdit::AddChain {
            instrument_kind: Some(6),
        }];
        if code == 4 {
            setup.push(RackEdit::SetChainTrigger { chain: 0, note: 36 });
        }
        if outer_chain.is_some() {
            setup.push(RackEdit::AddChain {
                instrument_kind: Some(4),
            });
        }
        let mut setup: Vec<_> = setup
            .into_iter()
            .map(|edit| Command::EditRack { rack, edit })
            .collect();
        if let Some(outer_chain) = outer_chain {
            setup.push(Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit: RackEdit::AddChain {
                    instrument_kind: Some(1),
                },
            });
        }
        app.dispatch(Action::Commands(setup), &ctx);
        let before = session(&app).rack_state(rack).unwrap();
        let kind = if code == 4 || outer_chain.is_some() {
            RackKind::Drum
        } else {
            RackKind::Instrument
        };
        Source::Plugin(DeviceKind::Audio, plugin, "Fixture FX".into()).queue(
            &ctx,
            session(&app).stamp(),
            Target::Rack {
                track,
                rack: RackTarget {
                    device: rack,
                    outer_chain,
                    kind,
                    placement,
                },
            },
        );
        app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);

        let after = session(&app).rack_state(rack).unwrap();
        let chain = match placement {
            RackPlacement::Chain(chain) => chain,
            RackPlacement::NewChain { .. } => before.chains.len(),
        };
        let address = RackHostedAddress {
            drum: outer_chain,
            chain,
            slot: Some(0),
        };
        let child = address
            .child(&after)
            .unwrap_or_else(|| panic!("no effect on {kind:?} {outer_chain:?} chain {chain}"));
        assert_eq!(child.plugin_id, plugin.to_string());
        assert!(child.bypassed, "a new plug-in waits for its approval");
        assert!(session(&app).rack_hosted_id(rack, address).is_none());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rack.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let id = loaded
            .device_id(loaded.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(loaded.rack_state(id).unwrap(), after);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).rack_state(rack).unwrap(), after);
    }
}

/// The add menu of a chain lists the installed effect plug-ins in every rack that hosts them
/// (RackCardView.cs:209-223).
#[test]
fn f1613_the_add_menu_of_an_instrument_rack_chain_lists_effect_plugins() {
    use device_drop::Request;
    use ndms_session::RackEdit;
    let plugin = PluginId::Vst3([77; 16]);
    for kind in [3, 4] {
        let ctx = context();
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[{"type":1,"name":"Rack","instrument":{"kind":kind}}]}),
            Tab::AudioEffects,
        );
        app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
            id: plugin,
            name: "Fixture FX".into(),
            instrument: false,
            sidechain: None,
            vendor: None,
            category: None,
            version: 1,
        }];
        let track = session(&app).track_id(0).unwrap();
        let rack = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut setup = vec![
            RackEdit::AddChain {
                instrument_kind: Some(6),
            },
            RackEdit::SetChainName {
                chain: 0,
                name: "First row".into(),
            },
        ];
        if kind == 4 {
            setup.push(RackEdit::SetChainTrigger { chain: 0, note: 36 });
        }
        let setup = setup
            .into_iter()
            .map(|edit| Command::EditRack { rack, edit });
        app.dispatch(Action::Commands(setup.collect()), &ctx);
        app.dispatch(Action::SelectTrack(track), &ctx);
        app.settings.current.dock_placement.detail =
            crate::workspace_ui::dock::DetailPlacement::Center;
        app.show_devices_detail();
        let stamp = session(&app).stamp();
        app.device_editor.select_palette_device(stamp, track, rack);
        let mut output = desktop_draw(&ctx, &mut app, Vec::new());
        let press = |at| [pointer(at, PRIMARY, true), pointer(at, PRIMARY, false)].concat();
        let row = rack_drop_target(&ctx, &mut app, &mut output, "First row");
        desktop_draw(&ctx, &mut app, press(row));
        if kind == 4 {
            let view = rack_drop_target(&ctx, &mut app, &mut output, "Chain");
            desktop_draw(&ctx, &mut app, press(view));
        }
        let add = rack_drop_target(&ctx, &mut app, &mut output, "Add chain audio effect");
        desktop_draw(&ctx, &mut app, press(add));
        let output = desktop_draw(&ctx, &mut app, Vec::new());
        let menu = text_position(&output, "Plug-ins").expect("a plug-in submenu");
        desktop_draw(&ctx, &mut app, press(menu));
        let output = desktop_draw(&ctx, &mut app, Vec::new());
        let entry = text_position(&output, "Fixture FX (VST3)").expect("the installed effect");
        desktop_draw(&ctx, &mut app, press(entry));
        assert!(Request::take(&ctx).is_none(), "the request was carried out");
        let after = session(&app).rack_state(rack).unwrap();
        assert_eq!(after.chains[0].effects[0].plugin_id, plugin.to_string());
        assert!(after.chains[0].effects[0].bypassed);
    }
}

/// Several files from the system fill the pad under the pointer and the ones after it, up to
/// the last pad of the bank, as one undo step (RackCardView.Drum.cs:301-311).
#[test]
fn f1621_several_dropped_files_fill_the_pads_after_the_first_as_one_step() {
    use ndms_session::RackEdit;
    let ctx = context();
    let mut app = desktop(
        &ctx,
        json!({"formatVersion":39,"tracks":[{"type":1,"name":"Kit","instrument":{"kind":4}}]}),
        Tab::Files,
    );
    let track = session(&app).track_id(0).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let setup = [
        RackEdit::AddChain {
            instrument_kind: Some(6),
        },
        RackEdit::SetChainTrigger { chain: 0, note: 48 },
        RackEdit::SetChainName {
            chain: 0,
            name: "First pad".into(),
        },
        RackEdit::SetChainPad {
            chain: 0,
            choke: Some(3),
            tune: None,
            decay: None,
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 4,
        },
    ];
    app.dispatch(
        Action::Commands(
            setup
                .into_iter()
                .map(|edit| Command::EditRack { rack, edit })
                .collect(),
        ),
        &ctx,
    );
    app.dispatch(Action::SelectTrack(track), &ctx);
    app.settings.current.dock_placement.detail = crate::workspace_ui::dock::DetailPlacement::Center;
    app.show_devices_detail();
    let stamp = session(&app).stamp();
    app.device_editor.select_palette_device(stamp, track, rack);
    let before = session(&app).rack_state(rack).unwrap();

    let dir = tempfile::tempdir().unwrap();
    // The third file cannot be read. The fifth would land past the bank.
    let files: Vec<_> = (0..5)
        .map(|index: usize| {
            let path = dir.path().join(format!("hit-{index}.wav"));
            if index == 2 {
                std::fs::write(&path, b"not audio").unwrap();
            } else {
                ndms_media::Audio {
                    sample_rate: 48_000,
                    frames: vec![[0.25, -0.5]; 100 * (index + 1)],
                }
                .write_wav(&path)
                .unwrap();
            }
            path
        })
        .collect();
    let drop_files = |app: &mut Desktop, paths: &[std::path::PathBuf]| {
        let mut output = desktop_draw(&ctx, app, Vec::new());
        let at = rack_drop_target(&ctx, app, &mut output, "First pad");
        let raw = egui::RawInput {
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                })
                .collect(),
            ..input(vec![Event::PointerMoved(at)], 1200.0)
        };
        let _ = ctx.run(raw, |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        });
        app.tick_card_job(&ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while app.card_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.tick_card_job(&ctx);
            std::thread::yield_now();
        }
    };

    drop_files(&mut app, &files[2..3]);
    assert_eq!(
        session(&app).stamp(),
        stamp,
        "an unreadable file edits nothing"
    );

    drop_files(&mut app, &files);
    assert_eq!(session(&app).stamp().revision, stamp.revision + 1);
    let after = session(&app).rack_state(rack).unwrap();
    let pads: Vec<_> = after
        .chains
        .iter()
        .map(|chain| {
            let sample = chain.sampler.as_ref().unwrap();
            (chain.trigger, sample.root, sample.frames)
        })
        .collect();
    assert_eq!(pads, [(48, 48, 100), (49, 49, 200), (51, 51, 400)]);
    assert_eq!(after.chains[0].choke_group, 3);
    assert_eq!(after.chains[0].effects, before.chains[0].effects);
    let notice = &app.notice.as_ref().unwrap().message;
    assert!(notice.contains("could not be read"), "{notice}");

    let path = dir.path().join("kit.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = loaded
        .device_id(loaded.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(loaded.rack_state(id).unwrap(), after);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap(), before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap(), after);
}

/// Import a preset file that Nota could have written.
fn import_preset(app: &mut Desktop, folder: &std::path::Path, file: serde_json::Value) {
    let name = file["DisplayName"].as_str().unwrap();
    let path = folder.join(format!("{name}.notapreset"));
    std::fs::write(&path, file.to_string()).unwrap();
    app.browser.import_preset(&path).unwrap();
}

/// A rack with one chain that holds an effect of `kind`.
fn portable_rack(rack: ndms_racks::RackKind, kind: i32) -> String {
    use base64::Engine;
    let mut state = ndms_racks::RackState::empty(rack);
    let child = ndms_racks::Child {
        kind,
        ..Default::default()
    };
    let mut chain = ndms_racks::Chain::default();
    match rack {
        ndms_racks::RackKind::Midi => chain.midi.push(child),
        ndms_racks::RackKind::Audio => chain.effects.push(child),
        _ => chain.instrument = child,
    }
    state.chains.push(chain);
    base64::engine::general_purpose::STANDARD.encode(state.encode().unwrap())
}

fn preset_drop_desktop(
    ctx: &Context,
    folder: &std::path::Path,
    manifest: serde_json::Value,
    file: serde_json::Value,
) -> Desktop {
    let mut app = desktop(ctx, manifest, Tab::Presets);
    app.browser.configure(Some(folder.join("state")));
    app.browser.tab = Tab::Presets;
    import_preset(&mut app, folder, file);
    app
}

fn drop_preset(ctx: &Context, app: &mut Desktop, name: &str, lane: &str) {
    let frame = desktop_draw(ctx, app, Vec::new());
    let target = if lane == "Master" {
        master_header(&frame)
    } else {
        bounds(&frame, &format!("{lane} arrangement lane")).center()
    };
    drop(ctx, app, text_position(&frame, name).unwrap(), target);
}

#[test]
fn dragged_effect_rack_presets_join_a_track_or_master_in_one_edit() {
    use ndms_racks::RackKind;
    let ctx = context();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().canonicalize().unwrap();
    let file = json!({
        "DisplayName":"Rack fixture", "Type":"builtin-effect", "BuiltinKind":5,
        "StateBase64":portable_rack(RackKind::Audio, 1)
    });
    let mut app = preset_drop_desktop(
        &ctx,
        &folder,
        json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"Audio target","devices":[{"builtinKind":0}]},
            {"type":0,"name":"Later"}
        ]}),
        file,
    );
    let before = session(&app).document().manifest().clone();
    drop_preset(&ctx, &mut app, "Rack fixture", "Audio target");
    assert_eq!(kinds(session(&app), 0), [0, 5]);
    let track = session(&app).track_id(0).unwrap();
    let rack = session(&app).device_id(track, DeviceKind::Audio, 1);
    let state = session(&app).rack_state(rack.unwrap()).unwrap();
    assert_eq!(state.chains[0].effects[0].kind, 1);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);

    // Nota's Master is a track too (DeviceInsertService.cs:134 and 603-638).
    drop_preset(&ctx, &mut app, "Rack fixture", "Master");
    let after = session(&app).document().manifest().clone();
    assert_eq!(after["tracks"], before["tracks"]);
    assert_eq!(after["master"]["devices"][0]["builtinKind"], 5);
    let rack = session(&app).device_id(TrackId::MASTER, DeviceKind::Audio, 0);
    let master = session(&app).rack_state(rack.unwrap()).unwrap();
    assert_eq!(master, state);
    ndms_engine::Renderer::prepare(session(&app).document(), 48_000).unwrap();
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

#[test]
fn dragged_instrument_rack_presets_replace_a_sound_but_never_a_rack() {
    use ndms_racks::RackKind;
    let ctx = context();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().canonicalize().unwrap();
    let file = json!({
        "DisplayName":"Rack fixture", "Type":"builtin-instrument", "BuiltinKind":3,
        "StateBase64":portable_rack(RackKind::Instrument, 9)
    });
    let mut app = preset_drop_desktop(
        &ctx,
        &folder,
        json!({"formatVersion":39,"tracks":[
            {"type":1,"name":"Fresh synth","instrument":{"kind":0}},
            {"type":1,"name":"Used rack","instrument":{"kind":3}}
        ]}),
        file,
    );
    let before = session(&app).document().manifest().clone();
    let state = |app: &Desktop, track: usize| {
        let track = session(app).track_id(track).unwrap();
        let rack = session(app).device_id(track, DeviceKind::Instrument, 0);
        session(app).rack_state(rack.unwrap()).unwrap()
    };
    drop_preset(&ctx, &mut app, "Rack fixture", "Fresh synth");
    if app.modal.is_some() {
        let modal = desktop_draw(&ctx, &mut app, Vec::new());
        desktop_draw(&ctx, &mut app, vec![click(&modal, "Replace")]);
    }
    let tracks = &session(&app).document().manifest()["tracks"];
    assert_eq!(tracks.as_array().unwrap().len(), 2);
    assert_eq!(
        (&tracks[0]["name"], &tracks[1]),
        (&json!("Fresh synth"), &before["tracks"][1])
    );
    assert_eq!(state(&app, 0).chains[0].instrument.kind, 9);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);

    // A track with a rack keeps it. The preset gets a track of its own
    // (DeviceInsertService.cs:139-141 and 610-625).
    drop_preset(&ctx, &mut app, "Rack fixture", "Used rack");
    let tracks = &session(&app).document().manifest()["tracks"];
    assert_eq!(tracks.as_array().unwrap().len(), 3);
    assert_eq!(
        [&tracks[0], &tracks[1]],
        [&before["tracks"][0], &before["tracks"][1]]
    );
    assert_eq!(state(&app, 2).chains[0].instrument.kind, 9);
    let selected = app.workspace.as_ref().unwrap().selected_track();
    assert_eq!(selected, session(&app).track_id(2));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn dragged_midi_rack_presets_need_an_instrument_track() {
    let ctx = context();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().canonicalize().unwrap();
    let file = json!({
        "DisplayName":"Rack fixture", "Type":"builtin-midi-effect", "BuiltinKind":6,
        "StateBase64":portable_rack(ndms_racks::RackKind::Midi, 2)
    });
    let mut app = preset_drop_desktop(
        &ctx,
        &folder,
        json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"Audio target"},
            {"type":1,"name":"Notes","instrument":{"kind":0},"midiEffects":[{"kind":4}]}
        ]}),
        file,
    );
    let before = session(&app).document().manifest().clone();
    drop_preset(&ctx, &mut app, "Rack fixture", "Audio target");
    assert_eq!(session(&app).document().manifest(), &before);
    drop_preset(&ctx, &mut app, "Rack fixture", "Notes");
    let rows = &session(&app).document().manifest()["tracks"][1]["midiEffects"];
    assert_eq!((&rows[0]["kind"], &rows[1]["kind"]), (&json!(4), &json!(6)));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn dragged_custom_presets_wait_for_approval_or_a_script() {
    use base64::Engine;
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target};
    use ndms_session::preset::CustomPreset;
    let ctx = context();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().canonicalize().unwrap();
    let source =
        "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});";
    let mut author = ProjectSession::new(ProjectDocument::new());
    let track = Command::CreateInstrumentTrack { kind: 0 };
    author.apply(author.stamp(), &[track]).unwrap();
    let track = author.track_id(0).unwrap();
    let insert = Command::InsertCustomDevice {
        track: Some(track),
        kind: DeviceKind::Midi,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    author.apply(author.stamp(), &[insert]).unwrap();
    let custom = CustomPreset::capture(&author, track, DeviceKind::Midi, 0).unwrap();
    let state = base64::engine::general_purpose::STANDARD.encode(&custom.state);
    let file = json!({
        "DisplayName":"Script fixture", "Type":"builtin-midi-effect", "BuiltinKind":7,
        "StateBase64":state, "CustomScripts":custom.scripts
    });
    let mut app = preset_drop_desktop(
        &ctx,
        &folder,
        json!({"formatVersion":39,"tracks":[
            {"type":1,"name":"Notes","instrument":{"kind":0}},
            {"type":0,"name":"Rack track","devices":[{"builtinKind":5}]}
        ]}),
        file,
    );
    drop_preset(&ctx, &mut app, "Script fixture", "Notes");
    let track = session(&app).track_id(0).unwrap();
    let placed = CustomPreset::capture(session(&app), track, DeviceKind::Midi, 0).unwrap();
    assert_eq!(placed, custom);
    assert!(!app.playback.has_remembered_custom_approvals());

    // Nota writes a Custom audio effect without its script (PresetService.cs:88-104).
    import_preset(
        &mut app,
        &folder,
        json!({"DisplayName":"Bare fixture","Type":"builtin-effect","BuiltinKind":28}),
    );
    let before = session(&app).document().manifest().clone();
    drop_preset(&ctx, &mut app, "Bare fixture", "Rack track");
    assert_eq!(kinds(session(&app), 1), [5, 28]);
    app.dispatch(Action::Undo, &ctx);
    let track = session(&app).track_id(1).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let target = Target::Rack {
        track,
        rack: RackTarget {
            device: rack,
            outer_chain: None,
            kind: ndms_racks::RackKind::Audio,
            placement: RackPlacement::NewChain { pad: None },
        },
    };
    let whole = |preset| {
        Source::Whole(device_drop::WholeDevice::Custom {
            kind: DeviceKind::Audio,
            preset,
        })
    };
    whole(Default::default()).queue(&ctx, session(&app).stamp(), target);
    app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);
    let state = session(&app).rack_state(rack).unwrap();
    assert_eq!(state.chains.last().unwrap().effects[0].kind, 28);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    // Master does not take a script from a preset, and no chain takes an unreadable state.
    for target in [target, Target::Master] {
        let preset = std::sync::Arc::new(CustomPreset {
            state: vec![1],
            ..CustomPreset::default()
        });
        whole(preset).queue(&ctx, session(&app).stamp(), target);
        app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);
        assert_eq!(session(&app).document().manifest(), &before);
    }
}

/// Nota drops both on a chain (RackCard.Chains.cs:283-385).
#[test]
fn dragged_drum_rack_and_custom_presets_land_on_rack_chains() {
    use base64::Engine;
    use device_drop::{RackPlacement, RackTarget, Request, Source, Target, WholeDevice};
    use ndms_racks::RackKind;
    use ndms_session::preset::{CustomPreset, RackPreset};
    use std::sync::Arc;
    let ctx = context();
    let mut author = ProjectSession::new(ProjectDocument::new());
    let track = Command::CreateInstrumentTrack { kind: 0 };
    author.apply(author.stamp(), &[track]).unwrap();
    let insert = Command::InsertCustomDevice {
        track: author.track_id(0),
        kind: DeviceKind::Audio,
        index: 0,
        source: "export default device({process(l,r){return [0,0];}});".into(),
        samples: vec![],
    };
    author.apply(author.stamp(), &[insert]).unwrap();
    let track = author.track_id(0).unwrap();
    let script = Arc::new(CustomPreset::capture(&author, track, DeviceKind::Audio, 0).unwrap());
    let kit = |kind, builtin, rack, leaf| {
        let state = base64::engine::general_purpose::STANDARD
            .decode(portable_rack(rack, leaf))
            .unwrap();
        let read = |program: &str| Ok(program.to_owned());
        let preset =
            RackPreset::from_state(kind, builtin, &state, &Default::default(), &mut { read });
        Source::Whole(WholeDevice::Rack {
            kind,
            builtin,
            preset: Arc::new(preset.unwrap().0),
        })
    };
    let drums = kit(DeviceKind::Instrument, 4, RackKind::Drum, 9);
    let layers = kit(DeviceKind::Instrument, 3, RackKind::Instrument, 9);
    let effects = kit(DeviceKind::Audio, 5, RackKind::Audio, 1);
    let custom = Source::Whole(WholeDevice::Custom {
        kind: DeviceKind::Audio,
        preset: script.clone(),
    });
    for (builtin, kind) in [(3, RackKind::Instrument), (4, RackKind::Drum)] {
        let mut app = desktop(
            &ctx,
            json!({"formatVersion":39,"tracks":[
                {"type":1,"name":"Notes","instrument":{"kind":builtin}}
            ]}),
            Tab::Presets,
        );
        let track = session(&app).track_id(0).unwrap();
        let device = session(&app)
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let send = |app: &mut Desktop, source: &Source, placement| {
            let rack = RackTarget {
                device,
                outer_chain: None,
                kind,
                placement,
            };
            let stamp = session(app).stamp();
            source
                .clone()
                .queue(&ctx, stamp, Target::Rack { track, rack });
            app.browser_device_drop(&ctx, Request::take(&ctx).unwrap(), false);
            if app.modal.is_some() {
                let modal = desktop_draw(&ctx, app, Vec::new());
                desktop_draw(&ctx, app, vec![click(&modal, "Replace")]);
            }
            session(app).rack_state(device).unwrap()
        };
        let free = RackPlacement::NewChain { pad: None };
        let drum = kind == RackKind::Drum;
        // A pad cannot hold a rack, and no chain holds the other racks.
        let empty = send(&mut app, &layers, free);
        assert!(empty.chains.is_empty());
        assert!(send(&mut app, &effects, free).chains.is_empty());
        let state = send(&mut app, &drums, free);
        assert_eq!(state.chains.len(), usize::from(!drum));
        let first = if drum {
            let synth = Source::Builtin(DeviceKind::Instrument, 0);
            send(&mut app, &synth, free)
        } else {
            let nested = state.chains[0].instrument.payload.rack().unwrap();
            assert_eq!(nested.chains[0].instrument.kind, 9);
            state
        };
        let before = session(&app).document().manifest().clone();
        let state = send(&mut app, &custom, RackPlacement::Chain(0));
        assert_eq!(state.chains[0].instrument, first.chains[0].instrument);
        let child = &state.chains[0].effects[0];
        assert_eq!(child.payload.bytes().unwrap(), script.state);
        assert!(!app.playback.has_remembered_custom_approvals());
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        if !drum {
            // The kit takes the place of a sound after a question.
            let synth = Source::Builtin(DeviceKind::Instrument, 0);
            send(&mut app, &synth, free);
            let state = send(&mut app, &drums, RackPlacement::Chain(1));
            assert_eq!(state.chains.len(), 2);
            let nested = state.chains[1].instrument.payload.rack().unwrap();
            assert_eq!(nested.chains[0].instrument.kind, 9);
        }
    }
}

/// DeviceInsertService.cs:237-297: a saved device lands on a lane or a Session column like
/// any other device. An instrument replaces one, or starts its own track.
#[test]
fn f2402_patch_rows_drop_on_lanes_and_session_columns() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    for (tab, kind, program) in [
        (
            Tab::AudioEffects,
            "audioEffect",
            "process(l,r){return [l,r];}",
        ),
        (
            Tab::Instruments,
            "instrument",
            "kind:'instrument',voice:{process(){return [0,0];}}",
        ),
    ] {
        let path = root.join(format!("{kind}.notadevice"));
        let package = json!({
            "format":"nota.device", "formatVersion":1, "id":"cb188481-6179-457a-a53b-cd1c824961c0",
            "kind":kind, "name":"Saved Fixture", "source":format!("export default device({{{program}}});"),
        });
        std::fs::write(&path, package.to_string()).unwrap();
        for (view, to, label) in [
            (View::Arrangement, 0, "Keys arrangement lane"),
            (View::Arrangement, 1, "Voice arrangement lane"),
            (View::Session, 0, "Edit slot on Keys in scene 1"),
            (View::Session, 1, "Edit slot on Voice in scene 1"),
        ] {
            let ctx = context();
            let manifest = json!({"formatVersion":39,"tracks":[
                {"type":1,"name":"Keys","instrument":{"kind":0}},
                {"type":0,"name":"Voice"},
                {"type":0,"name":"Last"},
            ]});
            let mut app = desktop(&ctx, manifest, tab);
            let library = &mut app.browser.saved_devices;
            library.configure(Some(&root.join(kind))).unwrap();
            if library.entries().is_empty() {
                library.import(&path).unwrap();
            }
            app.view = view;
            let before = session(&app).document().manifest().clone();
            let frame = search(&ctx, &mut app, "Saved Fix");
            let row = text_position(&frame, "Saved Fixture").unwrap();
            drop(&ctx, &mut app, row, bounds(&frame, label).center());
            desktop_draw(&ctx, &mut app, vec![]);
            let after = session(&app).document().manifest().clone();
            let tracks = after["tracks"].as_array().unwrap();
            if kind == "audioEffect" {
                assert_eq!(tracks.len(), 3, "{label}");
                assert_eq!(kinds(session(&app), to), [28], "{label}");
            } else {
                let landed = match (to, view) {
                    (0, _) => 0,
                    (_, View::Session) => 2,
                    _ => 3,
                };
                assert_eq!(tracks.len(), 3 + to, "{label}");
                assert_eq!(tracks[landed]["instrument"]["kind"], 20, "{label}");
            }
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(session(&app).document().manifest(), &before);
            assert!(!session(&app).can_undo());
        }
    }
}
