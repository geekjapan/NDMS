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
    let (fallback, channels) = kit.load_pcm24_pad(0).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(files.ensure().unwrap(), 16);
    let path = files.path(0).unwrap();
    assert!(path.starts_with(state.canonicalize().unwrap().join("kits/volta")));
    let expected = Audio::read(path).unwrap();
    assert_eq!(expected.frames, fallback.frames);
    assert_eq!(kit.load_pcm24_pad(0).unwrap().0.frames, expected.frames);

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
