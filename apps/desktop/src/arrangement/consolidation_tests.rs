// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use egui::accesskit::{ActionRequest, TreeUpdate};
use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::SessionError;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, View, Workspace};

fn fixture(ctx: &Context) -> (tempfile::TempDir, Desktop) {
    crate::theme::install_offscreen(ctx, false);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Consolidate.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    Audio {
        sample_rate: 24_000,
        frames: vec![[0.5, -0.25]; 24_000],
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [
                {"type": 0, "name": "Audio", "volume": 0.42,
                 "audioClips": [{"sample": "samples/input.wav", "startBeat": 1, "lengthFrames": 24000}]},
                {"type": 1, "name": "MIDI",
                 "midiClips": [{"name": "Phrase", "startBeat": 1, "lengthBeats": 6,
                                "controllers":[
                                    {"ctl":64,"beats":[0.5,5.5],"values":[0.625,0]},
                                    {"ctl":128,"beats":[0,2],"values":[0,-0.5]},
                                    {"ctl":129,"beats":[2,4],"values":[0.75,0.25],"curves":[0.5,0]}
                                ],
                                "velocityEnvelope":[{"beat":0,"value":0.5}],
                                "notes": [{"pitch": 60, "start": 3, "length": 1, "velocity":0.75}]}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut desktop = Desktop::empty(None, vec![]);
    desktop.workspace = Some(Workspace::new(
        ProjectDocument::open(&root).unwrap(),
        ctx,
        false,
    ));
    (temp, desktop)
}

fn frame(app: &mut Desktop, ctx: &Context, modifiers: Modifiers, events: Vec<Event>) -> TreeUpdate {
    ctx.run(
        RawInput {
            events,
            modifiers,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 360.0))),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.shortcuts(ctx, &mut actions);
            egui::CentralPanel::default().show(ctx, |ui| {
                let workspace = app.workspace.as_mut().unwrap();
                let input = workspace.arrangement.show(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &workspace.assets,
                    (0., false),
                    crate::arrangement::add_track::TrackMenu {
                        language: crate::settings::Language::English,
                        recent: &[],
                    },
                    &crate::mixer::CueOutput::Disabled,
                );
                if input.consolidate {
                    actions.push(Action::ConsolidateClips);
                }
            });
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
    .platform_output
    .accesskit_update
    .expect("accessibility tree")
}

fn wait_for_consolidation(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(app.consolidation.is_some(), "consolidation never started");
    while app.consolidation.is_some() {
        app.tick_consolidation(ctx);
        assert!(Instant::now() < deadline, "consolidation did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn consolidation_context_menu_uses_dragged_range_and_undo_restores_audio_and_midi() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let (_temp, mut app) = fixture(&ctx);
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let start = pos2(
        8. + HEADER + 2. * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 4.,
    );
    let end = pos2(8. + HEADER + 6. * 28., start.y + ROW);
    let pointer = |pos, button, pressed, modifiers| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    frame(
        &mut app,
        &ctx,
        Modifiers::SHIFT,
        vec![
            Event::PointerMoved(start),
            pointer(start, PointerButton::Primary, true, Modifiers::SHIFT),
        ],
    );
    frame(
        &mut app,
        &ctx,
        Modifiers::SHIFT,
        vec![Event::PointerMoved(end)],
    );
    frame(
        &mut app,
        &ctx,
        Modifiers::SHIFT,
        vec![pointer(
            end,
            PointerButton::Primary,
            false,
            Modifiers::SHIFT,
        )],
    );
    let workspace = app.workspace.as_ref().unwrap();
    let scope = workspace
        .arrangement
        .consolidation_selection(&workspace.session, &workspace.song)
        .unwrap();
    assert_eq!((scope.start, scope.end, scope.tracks.len()), (2., 6., 2));

    let inside = pos2(8. + HEADER + 4. * 28., end.y + 22.);
    frame(
        &mut app,
        &ctx,
        Modifiers::NONE,
        vec![
            Event::PointerMoved(inside),
            pointer(inside, PointerButton::Secondary, true, Modifiers::NONE),
        ],
    );
    frame(
        &mut app,
        &ctx,
        Modifiers::NONE,
        vec![pointer(
            inside,
            PointerButton::Secondary,
            false,
            Modifiers::NONE,
        )],
    );
    let menu = frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    let target = menu
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.label().or(node.value()) == Some("Consolidate selection")).then_some(*id)
        })
        .expect("consolidation in the time-range context menu");
    frame(
        &mut app,
        &ctx,
        Modifiers::NONE,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        })],
    );
    wait_for_consolidation(&mut app, &ctx);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.session.stamp().revision, 1);
    let document = workspace.session.document();
    assert_eq!(document.manifest()["tracks"][0]["volume"], 0.42);
    let audio = crate::song::array(&document.manifest()["tracks"][0]["audioClips"]);
    assert_eq!(audio.len(), 2);
    assert_eq!(audio[0]["sample"], "samples/input.wav");
    assert_eq!(audio[0]["lengthFrames"], 12_000);
    assert_eq!(audio[1]["startBeat"], 2.);
    let bounce = Audio::read(
        &document
            .resolve_sample(audio[1]["sample"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bounce.sample_rate, 48_000);
    assert_eq!(bounce.frames.len(), 96_000);
    assert_eq!(bounce.frames[1_000], [0.5, -0.25]);
    assert_eq!(bounce.frames[48_000], [0., 0.]);

    let midi = crate::song::array(&document.manifest()["tracks"][1]["midiClips"]);
    assert_eq!(
        midi.iter()
            .map(|clip| clip["startBeat"].as_f64().unwrap())
            .collect::<Vec<_>>(),
        [1., 6., 2.]
    );
    assert_eq!(midi[2]["name"], "Phrase");
    assert_eq!(midi[2]["notes"][0]["pitch"], 60);
    assert_eq!(midi[2]["notes"][0]["velocity"], 0.375);
    let controllers = &midi[2]["controllers"];
    assert_eq!(controllers[0]["beats"], json!([0., 4.]));
    assert_eq!(controllers[0]["values"], json!([0.625, 0.]));
    assert_eq!(controllers[1]["values"], json!([-0.25, -0.5, 0.]));
    assert_eq!(controllers[2]["beats"], json!([1., 3., 4.]));
    assert_eq!(controllers[2]["curves"], json!([0.5, 0., 0.]));
    let after = document.manifest().clone();
    let placed = workspace
        .arrangement
        .selected_scope(&workspace.session, &workspace.song);
    assert_eq!(
        placed
            .iter()
            .map(|clip| (clip.track.number, clip.index))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 2)]
    );

    app.dispatch(Action::Undo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    app.dispatch(Action::Redo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn consolidation_shortcut_stays_in_arrangement_and_rejects_a_stale_worker_result() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let (_temp, mut app) = fixture(&ctx);
    let workspace = app.workspace.as_mut().unwrap();
    let track = &workspace.song.tracks[1];
    let track_id = track.id;
    workspace.arrangement.selection = Some(Selection {
        track: track_id,
        clip: Some(0),
    });
    workspace.arrangement.selected_clip = clip_id(&workspace.session, track, 0);

    let key = || Event::Key {
        key: Key::J,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    app.view = View::Session;
    frame(&mut app, &ctx, Modifiers::COMMAND, vec![key()]);
    assert!(app.consolidation.is_none());

    app.view = View::Arrangement;
    frame(
        &mut app,
        &ctx,
        Modifiers::COMMAND,
        vec![
            Event::Key {
                key: Key::J,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            },
            key(),
        ],
    );
    assert!(app.consolidation.is_some());
    app.dispatch(
        Action::Commands(vec![Command::RenameTrack {
            track: track_id,
            name: "Edited while rendering".into(),
        }]),
        &ctx,
    );
    let workspace = app.workspace.as_ref().unwrap();
    let changed = workspace.session.document().manifest().clone();
    let changed_stamp = workspace.session.stamp();
    wait_for_consolidation(&mut app, &ctx);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.session.document().manifest(), &changed);
    assert_eq!(workspace.session.stamp(), changed_stamp);
    let error = app.notice.as_ref().unwrap();
    assert!(error.error && error.message.contains("project changed"));
}

#[test]
fn consolidation_snapshot_refuses_to_commit_to_a_replaced_project() {
    let ctx = Context::default();
    let (_temp, mut app) = fixture(&ctx);
    let workspace = app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    let before = session.stamp();
    let prepare = session.prepare_consolidation(vec![session.track_id(1).unwrap()], 2., 6., 48_000);
    session.replace(ProjectDocument::new());
    let current = session.stamp();
    let preview = prepare().unwrap();
    assert!(matches!(
        session.commit_preview(preview),
        Err(SessionError::Stale { expected, current: actual })
            if expected == before && actual == current
    ));
    assert!(!session.can_undo());
}
