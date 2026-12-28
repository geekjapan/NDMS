// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use eframe::egui::accesskit::{Node, TreeUpdate};
use eframe::egui::{
    self, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2,
};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;

use super::*;
use crate::arrangement::{Arrangement, add_track::TrackMenu};
use crate::song::{Assets, Song};
use crate::studio::{StudioRuntime, StudioState};

const TRACK_MENU: TrackMenu<'static> = TrackMenu {
    language: crate::settings::Language::English,
    recent: &[],
};

fn context() -> Context {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx
}

fn frame<T>(
    ctx: &Context,
    events: Vec<Event>,
    mut show: impl FnMut(&mut egui::Ui) -> T,
) -> (T, TreeUpdate) {
    let mut result = None;
    let modifiers = events
        .iter()
        .find_map(|event| match event {
            Event::PointerButton { modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or(Modifiers::NONE);
    let output = ctx.run(
        RawInput {
            events,
            modifiers,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1320., 750.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| result = Some(show(ui)));
        },
    );
    (
        result.unwrap(),
        output.platform_output.accesskit_update.unwrap(),
    )
}

fn control<'a>(tree: &'a TreeUpdate, label: &str) -> Option<&'a Node> {
    tree.nodes
        .iter()
        .find_map(|(_, node)| (node.label().or(node.value()) == Some(label)).then_some(node))
}

fn center(tree: &TreeUpdate, label: &str) -> Pos2 {
    let bounds = control(tree, label)
        .unwrap_or_else(|| panic!("Missing control {label}"))
        .bounds()
        .unwrap();
    pos2(
        ((bounds.x0 + bounds.x1) / 2.) as f32,
        ((bounds.y0 + bounds.y1) / 2.) as f32,
    )
}

fn click<T>(
    run: &mut impl FnMut(Vec<Event>) -> (T, TreeUpdate),
    pos: Pos2,
    button: PointerButton,
) -> (T, TreeUpdate) {
    run(vec![
        Event::PointerMoved(pos),
        press(pos, button, true, Modifiers::NONE),
    ]);
    run(vec![press(pos, button, false, Modifiers::NONE)])
}

fn press(pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    }
}

#[test]
fn arrangement_menu_reverses_only_selected_audio_in_one_undo_step() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion": 39,
        "tracks": [
            {"type":3,"name":"Group","editLink":true},
            {"type":0,"name":"A","groupId":0,"audioClips":[
                {"name":"Forward","sample":"first.wav","lengthFrames":48000,"startBeat":1},
                {"name":"Reversed","sample":"second.wav","lengthFrames":48000,"startBeat":4,"reversed":true}
            ]},
            {"type":0,"name":"B","groupId":0,"audioClips":[
                {"name":"Peer","sample":"peer.wav","lengthFrames":48000,"startBeat":1}
            ]},
            {"type":1,"name":"M","midiClips":[
                {"name":"Phrase","startBeat":1,"lengthBeats":2}
            ]}
        ]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let original = session.document().manifest().clone();
    let ctx = context();
    let assets = Assets::empty(false);
    let mut view = Arrangement::default();
    let mut run = |events| {
        let song = Song::read(&session, &assets);
        let (input, tree) = frame(&ctx, events, |ui| {
            view.show(
                ui,
                &session,
                &song,
                &assets,
                (0., false),
                TRACK_MENU,
                &crate::mixer::CueOutput::Disabled,
            )
        });
        if !input.commands.is_empty() {
            session.apply(session.stamp(), &input.commands).unwrap();
        }
        ((), tree)
    };
    let (_, initial) = run(vec![]);
    let forward = center(&initial, "Forward");
    let reversed = center(&initial, "Reversed");
    let midi = center(&initial, "Phrase");
    click(&mut run, forward, PointerButton::Primary);
    for pos in [reversed, midi] {
        run(vec![
            Event::PointerMoved(pos),
            press(pos, PointerButton::Primary, true, Modifiers::SHIFT),
        ]);
        run(vec![press(
            pos,
            PointerButton::Primary,
            false,
            Modifiers::SHIFT,
        )]);
    }
    click(&mut run, reversed, PointerButton::Secondary);
    let (_, menu) = run(vec![]);
    assert!(control(&menu, "Locate ⏵").is_none());
    click(
        &mut run,
        center(&menu, "Un-reverse"),
        PointerButton::Primary,
    );
    let (_, timeline) = run(vec![]);
    click(
        &mut run,
        center(&timeline, "Reversed"),
        PointerButton::Secondary,
    );
    let (_, menu) = run(vec![]);
    click(
        &mut run,
        center(&menu, "Un-reverse"),
        PointerButton::Primary,
    );

    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["audioClips"][0]["reversed"], false);
    assert_eq!(tracks[1]["audioClips"][1]["reversed"], false);
    assert_eq!(tracks[2]["audioClips"][0]["reversed"], false);
    assert_eq!(tracks[3], original["tracks"][3]);
    session.undo(session.stamp()).unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["audioClips"][0]["reversed"], true);
    assert_eq!(tracks[1]["audioClips"][1]["reversed"], true);
    assert_eq!(tracks[2]["audioClips"][0]["reversed"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);

    let song = Song::read(&session, &assets);
    let mut run = |events| {
        frame(&ctx, events, |ui| {
            view.show(
                ui,
                &session,
                &song,
                &assets,
                (0., false),
                TRACK_MENU,
                &crate::mixer::CueOutput::Disabled,
            )
        })
    };
    click(&mut run, midi, PointerButton::Secondary);
    let (_, menu) = run(vec![]);
    assert!(control(&menu, "Reverse").is_none());
    assert!(control(&menu, "Un-reverse").is_none());
    assert!(control(&menu, "Locate ⏵").is_none());
}

#[test]
fn arrangement_and_session_menu_reveal_original_then_bundle_without_launching() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let root = dir.join("Test.nota");
    let bundle = root.join("samples/asset.wav");
    let original = dir.join("original - $(test).wav");
    fs::create_dir_all(bundle.parent().unwrap()).unwrap();
    fs::write(&bundle, b"synthetic bundle file").unwrap();
    fs::write(&original, b"synthetic source file").unwrap();
    let clip = json!({"sample":"samples/asset.wav","source":original,"lengthFrames":48000});
    let mut arrangement_clip = clip.clone();
    arrangement_clip["name"] = json!("Cut");
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion":39,"sceneCount":1,
            "tracks":[{"type":0,"name":"Audio","audioClips":[arrangement_clip],
                "sessionSlots":[{"scene":0,"name":"Take","audio":clip}]}]
        })
        .to_string(),
    )
    .unwrap();
    let document = ProjectDocument::open(&root)
        .unwrap()
        .with_sample_file(&dir, &original)
        .unwrap();
    let session = ProjectSession::new(document);
    let ctx = context();
    let mut view = Arrangement::default();
    let assets = Assets::empty(false);
    let song = Song::read(&session, &assets);
    let mut run = |events| {
        let (input, tree) = frame(&ctx, events, |ui| {
            view.show(
                ui,
                &session,
                &song,
                &assets,
                (0., false),
                TRACK_MENU,
                &crate::mixer::CueOutput::Disabled,
            )
        });
        (input.clip_location, tree)
    };
    let (_, initial) = run(vec![]);
    click(&mut run, center(&initial, "Cut"), PointerButton::Secondary);
    let (_, menu) = run(vec![]);
    click(&mut run, center(&menu, "Locate ⏵"), PointerButton::Primary);
    let (_, choices) = run(vec![]);
    let (location, _) = click(
        &mut run,
        center(&choices, "In browser"),
        PointerButton::Primary,
    );
    assert!(matches!(location, Some(ClipLocation::Browser(reference))
        if session.document().resolve_sample(&reference).unwrap() == original));

    let (_, timeline) = run(vec![]);
    click(&mut run, center(&timeline, "Cut"), PointerButton::Secondary);
    let reference = choose_file_manager(&mut run, true).unwrap();
    assert_eq!(
        session.document().resolve_sample(&reference).unwrap(),
        original
    );

    fs::remove_file(&original).unwrap();
    let ctx = context();
    let mut studio = StudioState::default();
    let runtime = StudioRuntime {
        launch: Err("Playback graph offline".into()),
        session_recording: false,
        connectable: false,
    };
    let mut run = |events| {
        let (input, tree) = frame(&ctx, events, |ui| {
            studio.show_session_with_layout(
                ui,
                &session,
                &runtime,
                TRACK_MENU,
                Default::default(),
                &crate::mixer::CueOutput::Disabled,
            )
        });
        assert!(input.playback.is_none());
        (input.clip_location, tree)
    };
    let (_, initial) = run(vec![]);
    let slot = center(
        &initial,
        "Take on Audio in scene 1 · Start playback and wait for the Session audio graph.",
    );
    click(&mut run, slot, PointerButton::Secondary);
    let reference = choose_file_manager(&mut run, false).unwrap();
    assert_eq!(
        session.document().resolve_sample(&reference).unwrap(),
        bundle
    );
    assert_eq!(
        studio.session_selection(&session),
        Some(crate::studio::SessionSelection::Slot {
            track: session.track_id(0).unwrap(),
            scene: 0,
        })
    );
}

fn choose_file_manager(
    run: &mut impl FnMut(Vec<Event>) -> (Option<ClipLocation>, TreeUpdate),
    browser_enabled: bool,
) -> Option<String> {
    let (_, menu) = run(vec![]);
    click(run, center(&menu, "Locate ⏵"), PointerButton::Primary);
    let (_, choices) = run(vec![]);
    assert_eq!(
        control(&choices, "In browser").unwrap().is_disabled(),
        !browser_enabled
    );
    let label = format!("In {}", manager_name());
    let (action, _) = click(run, center(&choices, &label), PointerButton::Primary);
    match action {
        Some(ClipLocation::FileManager(path)) => Some(path),
        _ => None,
    }
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn file_manager_command_reveals_only_canonical_existing_files_with_literal_arguments() {
    use std::ffi::OsStr;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let name = "literal - $(test) ' clip.wav";
    let file = root.join(name);
    fs::write(&file, b"synthetic").unwrap();
    let open = command(&file).unwrap();
    #[cfg(target_os = "macos")]
    {
        assert_eq!(open.get_program(), OsStr::new("/usr/bin/open"));
        assert_eq!(
            open.get_args().collect::<Vec<_>>(),
            [OsStr::new("-R"), file.as_os_str()]
        );
    }
    #[cfg(target_os = "linux")]
    {
        assert_eq!(open.get_program(), OsStr::new("xdg-open"));
        assert_eq!(open.get_args().collect::<Vec<_>>(), [root.as_os_str()]);
    }
    assert!(command(Path::new(name)).is_err());
    assert!(command(&root).is_err());
    let link = root.join("alias.wav");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(command(&link).is_err());
    fs::remove_file(&file).unwrap();
    assert!(command(&file).is_err());
}

#[test]
#[cfg(unix)]
fn clip_menu_does_not_offer_missing_escaping_or_staged_files_in_an_unsaved_project() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let root = dir.join("approved");
    fs::create_dir(&root).unwrap();
    let outside = dir.join("outside.wav");
    fs::write(&outside, b"synthetic").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("escape.wav")).unwrap();
    let staged = dir.join("staged.wav");
    fs::write(&staged, b"synthetic").unwrap();
    let document = ProjectDocument::new()
        .with_asset_roots(&[root])
        .unwrap()
        .with_sample_file(&dir, &staged)
        .unwrap();
    for clip in [
        json!({"source": outside, "sample": "escape.wav"}),
        json!({"sample": staged}),
    ] {
        let ctx = context();
        let mut run = |events| {
            frame(&ctx, events, |ui| {
                let mut location = None;
                clip_menu(ui, &document, &clip, &mut location);
                location
            })
        };
        let (_, initial) = run(vec![]);
        click(&mut run, center(&initial, "Locate"), PointerButton::Primary);
        let (_, choices) = run(vec![]);
        assert!(control(&choices, "In browser").unwrap().is_disabled());
        let label = format!("In {}", manager_name());
        assert!(control(&choices, &label).unwrap().is_disabled());
        let (action, _) = click(&mut run, center(&choices, &label), PointerButton::Primary);
        assert!(action.is_none());
    }
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn f1839_folder_command_passes_one_existing_canonical_literal_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Presets - $(literal) ' data");
    fs::create_dir(&folder).unwrap();
    let open = command_for(&folder, true).unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(open.get_program(), "/usr/bin/open");
    #[cfg(target_os = "linux")]
    assert_eq!(open.get_program(), "xdg-open");
    assert_eq!(open.get_args().collect::<Vec<_>>(), [folder.as_os_str()]);
    let reveal = command_for_location(&folder, true, true).unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(
        reveal.get_args().collect::<Vec<_>>(),
        ["-R".as_ref(), folder.as_os_str()]
    );
    #[cfg(target_os = "linux")]
    assert_eq!(reveal.get_args().collect::<Vec<_>>(), [root.as_os_str()]);

    let link = root.join("alias");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    assert!(command_for(&link, true).is_err());
    assert!(command_for(&root.join("missing"), true).is_err());
}
