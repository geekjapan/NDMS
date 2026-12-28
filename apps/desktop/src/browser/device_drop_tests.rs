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
    let gap = Pos2::new(card.center().x, card.top() - 4.0);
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
    let master = text_position(&frame, "Master").unwrap();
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
        text_position(&frame, "User fixture  ·  Audio effect").unwrap(),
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
