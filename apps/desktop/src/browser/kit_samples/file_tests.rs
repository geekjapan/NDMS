// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_project::ProjectDocument;
use ndms_session::{FactoryKitDestination, ProjectSession};

#[test]
fn factory_sound_file_and_fallback_survive_history_and_portable_save() {
    const CHILD: &str = "NDMS_TEST_FACTORY_KIT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(CHILD, "1")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && output.contains("1 passed"),
            "{output} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    let library = KitLibrary::install(&state).unwrap();
    assert!(!library.root().exists());
    let kit = &factory_kits()[0];
    let files = kit.files().unwrap();
    assert!(published_folder(Path::new(ROOT)).is_none());
    assert!(published_folder(Path::new("Nota Kits/Volta")).is_none());
    let (fallback, channels) = kit.load_pcm24_pad(0).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(files.ensure().unwrap(), 16);
    let path = files.path(0).unwrap();
    assert!(path.starts_with(state.canonicalize().unwrap().join("kits/volta")));
    let expected = Audio::read(path).unwrap();
    assert_eq!(expected.frames, fallback.frames);
    assert_eq!(kit.load_pcm24_pad(0).unwrap().0.frames, expected.frames);

    let sound = Sound::find(Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
    let prepared = sound.prepare().unwrap();
    assert_ne!(prepared.path(), path);
    assert!(
        prepared.audio().frames == expected.frames,
        "drop must use the PCM24 file"
    );
    assert!(published_folder(Path::new("Nota Kits/Kompakt")).is_none());
    assert!(published_folder(Path::new("Nota Kits/Volta/..")).is_none());
    check_kit_folders(&state, files.directory());
    check_preview_and_menu(&state, path);
    let mut tree = Files::default();
    tree.roots.push(state.canonicalize().unwrap());
    let scanned = Entry::new(path.to_owned(), String::new());
    let unrelated = Entry::new(path.with_file_name("User.wav"), String::new());
    let mut found = vec![Row::file(&scanned, 0), Row::file(&unrelated, 0)];
    rows(&mut found, &tree, true, false, |_| true);
    assert_eq!(found.iter().filter(|row| row.file.is_some()).count(), 401);
    assert!(found.iter().any(|row| row.path == unrelated.path));
    assert!(!found.iter().any(|row| row.path == path));
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    for destination in [
        FactoryKitDestination::NewRhythm,
        FactoryKitDestination::NewDrumRack,
    ] {
        session
            .prepare_factory_kit(session.stamp(), destination)
            .unwrap()
            .prepare("volta", || false)
            .unwrap()
            .commit(&mut session)
            .unwrap();
    }
    let after = session.document().manifest().clone();
    std::fs::remove_file(path).unwrap();
    assert!(files.read(0).is_none());
    let (synth, _, encoding) = sound.preview();
    assert_eq!(encoding, None);
    assert_eq!(synth.frames, kit.render_pad(0).unwrap().0.frames);
    assert_eq!(prepared.audio().frames, expected.frames);
    assert_eq!(kit.load_pcm24_pad(0).unwrap().0.frames, expected.frames);
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &before);
    for _ in 0..2 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &after);
    let bundle = temp.path().join("Saved kits.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    drop(session);
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let voice = &reopened.manifest()["tracks"][0]["instrument"]["voiceSamples"][0];
    let sample = reopened
        .resolve_sample(voice["sample"].as_str().unwrap())
        .unwrap();
    assert!(sample.starts_with(&bundle));
    assert_eq!(Audio::read(&sample).unwrap().frames, expected.frames);
}

fn check_preview_and_menu(state: &Path, disk: &Path) {
    use crate::browser::BrowserState;
    use egui::{Event, PointerButton, Pos2, vec2};
    use std::time::{Duration, Instant};

    let key = Path::new("Nota Kits/Volta/Kick.wav");
    std::fs::create_dir(state.join("browser")).unwrap();
    let settings = state.join("browser/settings.json");
    std::fs::write(
        &settings,
        br#"{
        "favorites":["Nota Kits/Volta/Kick.wav"],"favorites_only":true,
        "tags":{"Nota Kits/Volta/Kick.wav":["old tag"]},
        "sample_player":{"auto":false},"show_waveform":false
    }"#,
    )
    .unwrap();
    let original = std::fs::read(&settings).unwrap();
    let mut browser = BrowserState::default();
    browser.configure(Some(state.to_owned()));
    assert!(browser.preferences.roots.is_empty());
    browser.query = "old tag".into();
    browser.files.cursor = Some(key.to_owned());
    browser.select_sample(Some(key.to_owned()));
    let session = ProjectSession::new(ProjectDocument::new());
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut playback = crate::Playback::default();
    let mut frame = |events| {
        browser
            .sample_player
            .pump(&ctx, &browser.preferences.sample_player, &mut playback);
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(720., 580.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| browser.show_files(ui, &session, None, 0.));
            },
        )
    };
    let label = |output: &egui::FullOutput, name: &str| {
        output.shapes.iter().find_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if text.galley.text() == name => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let row = loop {
        let output = frame(vec![]);
        if label(&output, "1.89 s · 48k · 24-bit · M").is_some() {
            break label(&output, disk.file_name().unwrap().to_str().unwrap()).unwrap();
        }
        assert!(Instant::now() < deadline, "no PCM24 preview for favorite");
        std::thread::yield_now();
    };
    let button = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(row),
            button(row, PointerButton::Secondary, pressed),
        ]);
    }
    let menu = frame(vec![]);
    let reveal = format!("Show in {}", crate::file_reveal::manager_name());
    assert!(label(&menu, &reveal).is_some());
    let copy = label(&menu, "Copy path").unwrap();
    frame(vec![
        Event::PointerMoved(copy),
        button(copy, PointerButton::Primary, true),
    ]);
    let output = frame(vec![button(copy, PointerButton::Primary, false)]);
    assert!(output.platform_output.commands.iter().any(|command| {
        matches!(command, egui::OutputCommand::CopyText(path) if Path::new(path)==disk)
    }));
    assert_eq!(std::fs::read(settings).unwrap(), original);
    assert!(!session.can_undo());
}

fn check_kit_folders(state: &Path, directory: &Path) {
    use crate::browser::{BrowserState, Request};
    use egui::{Event, PointerButton, Pos2, vec2};

    let mut browser = BrowserState::default();
    browser.configure(Some(state.to_path_buf()));
    browser.files.change_mode(Mode::Browse, None);
    browser.preferences.sample_player.auto = false;
    let ctx = egui::Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.style_mut(|style| style.animation_time = 0.);
    let session = ProjectSession::new(ProjectDocument::new());
    let frame = |browser: &mut BrowserState, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(720., 720.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| browser.show_files(ui, &session, None, 0.));
            },
        )
    };
    let click = |browser: &mut BrowserState, label: &str, button| {
        let output = frame(browser, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label} in {:?}", browser.files.location));
        let event = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(browser, vec![Event::PointerMoved(pos)]);
        frame(browser, vec![event(true)]);
        frame(browser, vec![event(false)])
    };
    let library = KitLibrary::active().unwrap();
    for (label, disk) in [("▸ Nota Kits", library.root()), ("▸ Volta", directory)] {
        click(&mut browser, label, PointerButton::Secondary);
        let output = click(&mut browser, "Copy path", PointerButton::Primary);
        assert!(output.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(path) if Path::new(path)==disk)
        }));
        click(&mut browser, label, PointerButton::Primary);
    }
    click(&mut browser, "01 Kick.wav", PointerButton::Primary);
    assert_eq!(
        browser.selected.as_deref(),
        Some(Path::new("Nota Kits/Volta/Kick.wav"))
    );
    browser.browse_to(Some(ROOT.into()));
    click(&mut browser, "▸ Volta", PointerButton::Secondary);
    click(
        &mut browser,
        &format!("Show in {}", crate::file_reveal::manager_name()),
        PointerButton::Primary,
    );
    assert!(
        matches!(browser.requests.as_slice(), [Request::RevealFile(key)] if key == Path::new("Nota Kits/Volta"))
    );
    assert!(browser.preferences.roots.is_empty());
    assert!(!session.can_undo());
}
