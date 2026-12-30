// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::Command;

use super::{DeviceKind, Editor, device, project};
use crate::custom_devices::{Review, starter};

const KIND: DeviceKind = DeviceKind::Instrument;
const SILENT: [[f32; 2]; 128] = [[0.0; 2]; 128];

/// A track with a plain synth and one note at beat 0.
fn open(root: &std::path::Path) -> Editor {
    let path = root.join("source.nota");
    let (session, _) = project(&path);
    let mut manifest = session.document().manifest().clone();
    let track = &mut manifest["tracks"][0];
    track["instrument"] = serde_json::json!({"kind": -2});
    track["midiEffects"] = serde_json::json!([]);
    track["devices"] = serde_json::json!([]);
    super::super::asset(
        &path,
        "project.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
    Editor::open(&path)
}

/// What the instrument menu, the browser and the palette send.
fn insert(editor: &Editor) -> Command {
    Command::InsertDevice {
        track: editor.session().track_id(0).unwrap(),
        kind: KIND,
        builtin_kind: 20,
        index: 0,
    }
}

/// What the device library sends for a saved instrument.
fn with_source(editor: &Editor, text: &str) -> Command {
    Command::InsertCustomDevice {
        track: editor.session().track_id(0),
        kind: KIND,
        index: 0,
        source: text.into(),
        samples: Vec::new(),
    }
}

fn act(editor: &mut Editor, action: crate::Action) {
    editor.app.dispatch(action, &editor.ctx);
    editor.frame(vec![]);
}

/// Nota gives a new Custom instrument its starter as part of the add, and allows it
/// (CustomDeviceCard.cs:52, CustomDeviceService.cs:55-78).
#[test]
fn f2392_an_added_instrument_plays_the_bundled_program_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut editor = open(&root);
    assert_eq!(editor.render(), SILENT);
    let before = editor.session().stamp();
    let command = insert(&editor);
    act(&mut editor, crate::Action::Commands(vec![command]));
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    assert!(editor.approved(KIND, 0));
    let sound = editor.render();
    assert!(sound.iter().flatten().any(|sample| sample.abs() > 1e-3));
    let review = Review::read(editor.session(), device(editor.session(), KIND)).unwrap();
    assert_eq!(review.source, starter::INSTRUMENT);
    let program = review.validation.as_ref().unwrap();
    assert_eq!(program.voices, 8);
    let names: Vec<_> = program.parameters.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["cutoff", "detune", "release"]);

    // The add is one step. Its approval returns with it, but not once it is revoked.
    act(&mut editor, crate::Action::Undo);
    assert_eq!(editor.render(), SILENT);
    act(&mut editor, crate::Action::Redo);
    assert!(editor.approved(KIND, 0));
    assert_eq!(editor.render(), sound);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Revoke approval");
    editor.frame(vec![]);
    for action in [crate::Action::Undo, crate::Action::Redo] {
        act(&mut editor, action);
        assert_eq!(editor.render(), SILENT);
    }
    assert!(!editor.approved(KIND, 0));
}

#[test]
fn f2392_only_the_exact_bundled_program_that_the_user_adds_is_approved() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();

    // The same text from a device file, and a text with one other character.
    let changed = starter::INSTRUMENT.replace("2400", "2401");
    for text in [starter::INSTRUMENT, &changed] {
        let folder = tempfile::tempdir().unwrap();
        let mut editor = open(&folder.path().canonicalize().unwrap());
        let command = with_source(&editor, text);
        act(&mut editor, crate::Action::Commands(vec![command]));
        assert!(!editor.approved(KIND, 0));
        assert_eq!(editor.render(), SILENT);
    }

    // MCP and scripts edit the session themselves.
    let folder = tempfile::tempdir().unwrap();
    let mut editor = open(&folder.path().canonicalize().unwrap());
    let command = insert(&editor);
    let session = &mut editor.app.workspace.as_mut().unwrap().session;
    session.apply(session.stamp(), &[command]).unwrap();
    let source = Command::SetCustomDeviceSource {
        device: device(session, KIND).id,
        source: starter::INSTRUMENT.into(),
    };
    session.apply(session.stamp(), &[source]).unwrap();
    editor.app.revision_changed(&editor.ctx);
    assert!(!editor.approved(KIND, 0));
    assert_eq!(editor.render(), SILENT);

    // An edit that fails approves nothing that a later edit brings.
    let mut editor = open(&root);
    let stale = editor.session().stamp();
    let command = insert(&editor);
    let rename = Command::RenameTrack {
        track: editor.session().track_id(0).unwrap(),
        name: "Later".into(),
    };
    act(&mut editor, crate::Action::Commands(vec![rename]));
    act(
        &mut editor,
        crate::Action::PanelCommands(stale, vec![command.clone()]),
    );
    let outside = with_source(&editor, starter::INSTRUMENT);
    act(&mut editor, crate::Action::Commands(vec![outside]));
    assert!(!editor.approved(KIND, 0));
    act(&mut editor, crate::Action::Undo);

    // The approval belongs to the device that was added, in this session of the app.
    act(&mut editor, crate::Action::Commands(vec![command]));
    assert!(editor.approved(KIND, 0));
    let saved = root.join("saved.nota");
    assert!(editor.app.save_to(&editor.ctx, &saved, false));
    let mut reopened = Editor::open(&saved);
    assert!(!reopened.approved(KIND, 0));
    assert_eq!(reopened.render(), SILENT);

    // An edit from elsewhere ends it. The user's undo brings back the exact version.
    let edit = Command::SetCustomDeviceSource {
        device: device(editor.session(), KIND).id,
        source: changed,
    };
    act(&mut editor, crate::Action::Commands(vec![edit]));
    assert!(!editor.approved(KIND, 0));
    act(&mut editor, crate::Action::Undo);
    assert!(editor.approved(KIND, 0));

    // So does a sample from elsewhere, although the source stays the same.
    let sample = Command::SetCustomDeviceSample {
        device: device(editor.session(), KIND).id,
        slot: 0,
        wav: Some(super::mono_wav()),
    };
    let session = &mut editor.app.workspace.as_mut().unwrap().session;
    session.apply(session.stamp(), &[sample]).unwrap();
    editor.app.revision_changed(&editor.ctx);
    assert!(!editor.approved(KIND, 0));
    assert_eq!(editor.render(), SILENT);
}

#[test]
fn f2356_added_audio_and_midi_custom_devices_load_and_approve_their_starters() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut editor = open(&root);
    let track = editor.session().track_id(0).unwrap();

    // Custom Audio Effect (builtinKind 28) starts with gain starter and is approved at once.
    act(
        &mut editor,
        crate::Action::Commands(vec![Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 28,
            index: 0,
        }]),
    );
    assert!(editor.approved(DeviceKind::Audio, 0));
    let review = Review::read(
        editor.session(),
        device(editor.session(), DeviceKind::Audio),
    )
    .unwrap();
    assert_eq!(review.source, starter::AUDIO);
    let names: Vec<_> = review
        .validation
        .as_ref()
        .unwrap()
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["gain"]);

    // Custom MIDI Effect (kind 7) starts with interval/delay starter and is approved at once.
    act(
        &mut editor,
        crate::Action::Commands(vec![Command::InsertDevice {
            track,
            kind: DeviceKind::Midi,
            builtin_kind: 7,
            index: 0,
        }]),
    );
    assert!(editor.approved(DeviceKind::Midi, 0));
    let review =
        Review::read(editor.session(), device(editor.session(), DeviceKind::Midi)).unwrap();
    assert_eq!(review.source, starter::MIDI);
    let names: Vec<_> = review
        .validation
        .as_ref()
        .unwrap()
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["interval", "delay"]);
}
