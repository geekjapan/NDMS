// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use egui::accesskit::TreeUpdate;
use egui::{DroppedFile, Event, Modifiers, PointerButton, Pos2, RawInput, pos2, vec2};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::{View, Workspace, studio::SessionSelection};

fn project(ctx: &Context) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "name": "Keys", "sessionSlots": [{"scene": 0, "name": "Phrase", "lengthBeats": 2}]},
        {"type": 0, "name": "Audio track"}
    ]);
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        document.with_manifest(manifest).unwrap(),
        ctx,
        false,
    ));
    app.show_inspector = false;
    app.show_mixer = false;
    app
}

fn midi(path: &Path) {
    fs::write(
        path,
        b"MThd\0\0\0\x06\0\0\0\x01\0\x78MTrk\0\0\0\x0c\0\x90\x3c\x64\x78\x80\x3c\0\0\xff\x2f\0",
    )
    .unwrap();
}

fn frame(
    app: &mut Desktop,
    ctx: &Context,
    events: Vec<Event>,
    path: Option<PathBuf>,
    time: f64,
) -> TreeUpdate {
    ctx.run(
        RawInput {
            events,
            time: Some(time),
            dropped_files: path
                .into_iter()
                .map(|path| DroppedFile {
                    path: Some(path),
                    ..Default::default()
                })
                .collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn center(tree: &TreeUpdate, label: &str) -> Option<Pos2> {
    let bounds = tree.nodes.iter().find_map(|(_, node)| {
        (node.label() == Some(label))
            .then(|| node.bounds())
            .flatten()
    })?;
    Some(pos2(
        (bounds.x0 + bounds.x1) as f32 * 0.5,
        (bounds.y0 + bounds.y1) as f32 * 0.5,
    ))
}

fn first_slot(tree: &TreeUpdate) -> Pos2 {
    let edit = center(tree, "Edit slot on Keys in scene 1").expect("visible first Session slot");
    edit - vec2(78.0, 0.0)
}

fn click(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn finish(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(app.midi_drop.is_some(), "the drop did not start an import");
    while app.midi_drop.is_some() {
        app.tick_midi_drop(ctx);
        assert!(Instant::now() < deadline, "the import did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn tracks(app: &Desktop) -> &Value {
    &app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"]
}

#[test]
fn native_file_drop_routes_to_arrangement_and_session_without_clicking_playback() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    app.browser_visible = false;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Finder.MID");
    midi(&path);
    let tree = frame(&mut app, &ctx, vec![], None, 0.0);
    let keys = center(&tree, "Keys").expect("visible arrangement track");
    // Past the first beat beside a header 252 wide (ArrangementView.Sizing.cs:41).
    let position = pos2(308.0, keys.y);
    frame(
        &mut app,
        &ctx,
        vec![Event::PointerMoved(position)],
        Some(path.clone()),
        0.1,
    );
    finish(&mut app, &ctx);
    assert_eq!(tracks(&app).as_array().unwrap().len(), 2);
    let clip = &tracks(&app)[0]["midiClips"][0];
    assert_eq!(clip["name"], "Finder");
    assert!(clip["startBeat"].as_f64().unwrap() > 0.0);
    assert_eq!(clip["notes"][0]["pitch"], 60);

    app.view = View::Session;
    let tree = frame(&mut app, &ctx, vec![], None, 0.2);
    let slot = first_slot(&tree);
    let events = if cfg!(any(target_os = "macos", windows)) {
        #[cfg(any(target_os = "macos", windows))]
        native_cursor::record_position(&ctx, &mut RawInput::default(), Some(slot));
        vec![Event::PointerGone]
    } else {
        vec![Event::PointerMoved(slot)]
    };
    frame(&mut app, &ctx, events, Some(path), 0.3);
    finish(&mut app, &ctx);
    let clip = &tracks(&app)[0]["sessionSlots"][0];
    assert_eq!(clip["lengthBeats"], 4.0);
    assert_eq!(clip["notes"][0]["pitch"], 60);
    assert_eq!(tracks(&app)[0]["midiClips"].as_array().unwrap().len(), 1);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.studio.session_selection(session),
        Some(SessionSelection::Slot {
            track: session.track_id(0).unwrap(),
            scene: 0
        })
    );
}

#[test]
fn browser_lists_midi_drags_to_a_slot_and_double_clicks_into_a_new_track() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    app.browser_visible = true;
    app.view = View::Session;
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().canonicalize().unwrap();
    let path = folder.join("Browser.mid");
    midi(&path);
    app.browser.set_pack_roots(&ctx, vec![folder]);
    let deadline = Instant::now() + Duration::from_secs(5);
    let (source, slot) = loop {
        let session = &mut app.workspace.as_mut().unwrap().session;
        app.browser.pump(&ctx, session, None, 0.0).unwrap();
        let tree = frame(&mut app, &ctx, vec![], None, 0.0);
        if let Some(source) = center(&tree, "Browser.mid") {
            let slot = first_slot(&tree);
            break (source, slot);
        }
        assert!(Instant::now() < deadline, "Browser.mid was never indexed");
        std::thread::sleep(Duration::from_millis(1));
    };
    frame(
        &mut app,
        &ctx,
        vec![Event::PointerMoved(source), click(source, true)],
        None,
        0.1,
    );
    frame(&mut app, &ctx, vec![Event::PointerMoved(slot)], None, 0.2);
    frame(&mut app, &ctx, vec![click(slot, false)], None, 0.3);
    finish(&mut app, &ctx);
    assert_eq!(tracks(&app)[0]["sessionSlots"][0]["notes"][0]["pitch"], 60);
    assert_eq!(tracks(&app).as_array().unwrap().len(), 2);

    for (time, pressed) in [(1.0, true), (1.1, false), (1.2, true), (1.3, false)] {
        frame(
            &mut app,
            &ctx,
            vec![Event::PointerMoved(source), click(source, pressed)],
            None,
            time,
        );
    }
    finish(&mut app, &ctx);
    assert_eq!(tracks(&app).as_array().unwrap().len(), 3);
    assert_eq!(tracks(&app)[2]["name"], "Browser");
    assert_eq!(tracks(&app)[2]["midiClips"][0]["startBeat"], 0.0);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.browser.last_instrument(),
        Some((session.stamp().generation, session.track_id(2).unwrap()))
    );
}

#[test]
fn shutdown_drains_a_late_midi_import_without_reopening_the_project() {
    let ctx = Context::default();
    let mut app = project(&ctx);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let (send, result) = std::sync::mpsc::channel();
    app.midi_drop = Some(Pending {
        target: MidiImportTarget::Arrangement {
            track: None,
            beat: 0.,
        },
        result,
    });
    app.perform(crate::Transition::Quit, &ctx);
    let before = ctx.run(Default::default(), |ctx| app.poll_shutdown(ctx));
    assert!(
        !before.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert!(send.send(Err("synthetic read failure".into())).is_ok());
    let after = ctx.run(Default::default(), |ctx| app.poll_shutdown(ctx));
    assert!(
        after.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
