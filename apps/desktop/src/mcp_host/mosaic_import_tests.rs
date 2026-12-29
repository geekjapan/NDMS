// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

#[path = "../../../../crates/mcp/tests/support/synthetic_sf2.rs"]
mod soundfont_fixture;

#[cfg(unix)]
#[test]
fn mosaic_import_file_authority_rejects_links_and_unselected_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(root.path()).unwrap();
    let pack = base.join("pack");
    fs::create_dir(&pack).unwrap();
    let source = pack.join("entry.sfz");
    let sample = pack.join("selected.wav");
    let outside = base.join("unapproved.wav");
    fs::write(&source, "").unwrap();
    fs::write(&sample, "").unwrap();
    fs::write(&outside, "").unwrap();
    symlink(&outside, pack.join("link.wav")).unwrap();
    symlink(&pack, base.join("link-dir")).unwrap();

    let mut inputs = Inputs {
        source,
        format: MosaicImportFormat::Sfz,
        dependencies: BTreeMap::new(),
    };
    assert!(inputs.add_dependencies(vec![outside]).is_err());
    assert!(
        inputs
            .open()
            .unwrap()
            .1
            .open("selected.wav")
            .unwrap()
            .is_none()
    );
    assert!(
        inputs
            .add_dependencies(vec![pack.join("../unapproved.wav")])
            .is_err()
    );
    inputs
        .add_dependencies(vec![sample, pack.join("link.wav")])
        .unwrap();
    let (_, dependencies) = inputs.open().unwrap();
    assert!(dependencies.open("selected.wav").unwrap().is_some());
    assert!(dependencies.open("link.wav").is_err());
    // Another case names a selected file only when a single one matches.
    assert!(dependencies.open("Selected.WAV").unwrap().is_some());
    assert!(dependencies.open("LINK.wav").is_err());
    assert!(dependencies.open("Unapproved.wav").unwrap().is_none());
    let twin = pack.join("SELECTED.wav");
    fs::write(&twin, "").unwrap();
    let mut both = Inputs {
        source: inputs.source.clone(),
        format: MosaicImportFormat::Sfz,
        dependencies: inputs.dependencies.clone(),
    };
    both.add_dependencies(vec![twin]).unwrap();
    let (_, both) = both.open().unwrap();
    assert!(both.open("Selected.WAV").unwrap().is_none());
    assert!(both.open("SELECTED.wav").unwrap().is_some());
    assert!(open_file(&base.join("link-dir/selected.wav")).is_err());
    assert!(open_file(&pack).is_err());
}

#[cfg(windows)]
#[test]
fn mosaic_import_windows_rejects_unapproved_and_linked_files() {
    let fixture = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(fixture.path()).unwrap();
    let pack = base.join("pack");
    fs::create_dir(&pack).unwrap();
    let source = pack.join("entry.sfz");
    let outside = base.join("unapproved.wav");
    let linked = pack.join("linked.wav");
    fs::write(&source, "").unwrap();
    fs::write(&outside, "").unwrap();
    fs::hard_link(&outside, &linked).unwrap();

    let mut inputs = Inputs {
        source,
        format: MosaicImportFormat::Sfz,
        dependencies: BTreeMap::new(),
    };
    assert!(inputs.add_dependencies(vec![outside]).is_err());
    assert!(
        inputs
            .add_dependencies(vec![pack.join("..\\unapproved.wav")])
            .is_err()
    );
    assert!(
        inputs
            .add_dependencies(vec![pack.join("entry.sfz:hidden")])
            .is_err()
    );
    inputs.add_dependencies(vec![linked.clone()]).unwrap();
    let (_, dependencies) = inputs.open().unwrap();
    assert!(dependencies.open("unapproved.wav").unwrap().is_none());
    assert!(dependencies.open("../unapproved.wav").unwrap().is_none());
    assert!(dependencies.open("linked.wav").is_err());
    inputs.source = linked;
    assert!(inputs.open().is_err());
}

pub(crate) fn synthetic_selection(
    directory: &std::path::Path,
    format: MosaicImportFormat,
    stamp: Stamp,
) -> Selection {
    let root = fs::canonicalize(directory).unwrap();
    let source = root.join(match format {
        MosaicImportFormat::Sf2 => "original.sf2",
        MosaicImportFormat::Sfz => "original.sfz",
    });
    let mut inputs = Inputs {
        source,
        format,
        dependencies: BTreeMap::new(),
    };
    let options = match format {
        MosaicImportFormat::Sf2 => {
            fs::write(&inputs.source, soundfont_fixture::synthetic_sf2()).unwrap();
            "Synthetic".into()
        }
        MosaicImportFormat::Sfz => {
            fs::write(&inputs.source, "<region> sample=layers/original.wav key=60").unwrap();
            let layers = root.join("layers");
            fs::create_dir(&layers).unwrap();
            let wav = layers.join("original.wav");
            Audio {
                sample_rate: 48_000,
                frames: (0..4800)
                    .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
                    .collect(),
            }
            .write_wav_with_channels(&wav, 1)
            .unwrap();
            inputs.add_dependencies(vec![wav]).unwrap();
            String::new()
        }
    };
    Selection {
        inputs,
        stamp,
        purpose: Purpose::Script,
        options,
        error: None,
    }
}

#[test]
fn mosaic_import_saved_projects_reopen_and_render_without_source_files() {
    let output = tempfile::tempdir().unwrap();
    for format in [MosaicImportFormat::Sf2, MosaicImportFormat::Sfz] {
        let fixture = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
                    "startBeat":0,"lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
                }]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let selection = synthetic_selection(fixture.path(), format, session.stamp());
        let inputs = selection.inputs;
        let options = inputs.options(selection.options);
        let target = session
            .prepare_mosaic_program(session.stamp(), session.track_id(0))
            .unwrap();
        let edit = {
            let (source, dependencies) = inputs.open().unwrap();
            prepare_local_mosaic_import(
                target,
                &options,
                source,
                |name| dependencies.open(name),
                || false,
            )
            .unwrap()
        };
        edit.commit(&mut session).unwrap();
        let render = |document: &ProjectDocument| {
            Renderer::prepare(document, 48_000)
                .unwrap()
                .render(2400, 120)
                .unwrap()
                .frames
        };
        let before = render(session.document());
        assert!(before.iter().flatten().any(|sample| sample.abs() > 0.001));
        let bundle = output.path().join(format!("{}.nota", format.label()));
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        drop(session);
        drop(fixture);
        let reopened = ProjectDocument::open(&bundle).unwrap();
        let path = reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"][0]["sample"]
            .as_str()
            .unwrap();
        assert!(path.starts_with("samples/") && path.ends_with(".wav"));
        assert!(!path.contains("original"));
        assert_eq!(render(&reopened), before);
    }
}

#[test]
fn mosaic_profile_edits_survive_desktop_history_render_and_save() {
    use crate::mcp_host::appearance::http_tests::{call, result, start};
    use serde_json::Value;

    let state = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
                "startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":60,"start":0,"length":0.08,"velocity":0.8}]
            }]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let mut inputs =
        synthetic_selection(fixture.path(), MosaicImportFormat::Sfz, session.stamp()).inputs;
    let second = inputs.source.with_file_name("second.wav");
    Audio {
        sample_rate: 48_000,
        frames: (0..4800)
            .map(|i| [((i % 27) as f32 - 13.) / 64.; 2])
            .collect(),
    }
    .write_wav_with_channels(&second, 1)
    .unwrap();
    inputs.add_dependencies(vec![second]).unwrap();
    fs::write(
        &inputs.source,
        "<group> group_label=Held\n<region> sample=layers/original.wav key=60 hivel=79\n\
        <region> sample=second.wav key=60 lovel=80\n\
        <group> trigger=release\n<region> sample=layers/original.wav key=60\n",
    )
    .unwrap();
    let target = session
        .prepare_mosaic_program(session.stamp(), session.track_id(0))
        .unwrap();
    let import = {
        let (source, dependencies) = inputs.open().unwrap();
        prepare_local_mosaic_import(
            target,
            &inputs.options(String::new()),
            source,
            |name| dependencies.open(name),
            || false,
        )
        .unwrap()
    };
    import.commit(&mut session).unwrap();
    drop(fixture);

    let mut app = start(
        &ctx,
        state.path(),
        "core,instruments",
        session.document().clone(),
    );
    let device = |app: &Desktop| {
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        json!({"track":track,"chain":"instrument"})
    };
    let render = |app: &Desktop| {
        Renderer::prepare(app.workspace.as_ref().unwrap().session.document(), 48_000)
            .unwrap()
            .render(8192, 120)
            .unwrap()
            .frames
    };
    let run =
        |app: &mut Desktop, name: &str, args: Value| result(&call(app, &ctx, name, args, |_| {}));
    let read = |app: &mut Desktop| {
        let args = json!({"device":device(app),"raw":true,"options":{"includeZones":true}});
        run(app, "get_device_state", args)
    };
    let address = device(&app);
    let track = &address["track"];
    let mut saved = read(&mut app);
    let r = &saved["readouts"];
    assert_eq!(r["source"], "sfz");
    assert_eq!(r["files"], 2);
    assert_eq!(r["zones"], 3);
    assert_eq!(r["groups"][1]["release"], true);
    assert!(!saved.to_string().contains("original.wav"));
    assert!(!saved.to_string().contains("second.wav"));
    let mut pcm = render(&app);
    assert!(pcm.iter().flatten().any(|s| s.abs() > 0.001));
    for (name, args) in [
        (
            "set_mosaic_group",
            json!({"trackId":track,"group":r["groups"][0]["index"],"name":"Sustain",
            "gainDb":-3,"tuneCents":25,"roundRobinMode":"Random"}),
        ),
        (
            "set_mosaic_zone",
            json!({"trackId":track,"zone":r["zoneList"][1]["index"],
            "pan":-0.25,"loop":"Ping","tuneCents":-15}),
        ),
        (
            "set_device_params",
            json!({"device":address,"values":{"volumeDb":-6,"voiceMode":"Mono",
            "polyphony":32,"perKey":3,"attackMs":12,"filter":"LP","cutoffHz":6000,"releaseDropDb":12}}),
        ),
    ] {
        let receipt = run(&mut app, name, args);
        let after = read(&mut app);
        let changed = render(&app);
        assert_ne!(after, saved, "{name}");
        assert!(changed != pcm, "{name}");
        assert!(changed.iter().flatten().any(|s| s.abs() > 0.001));
        if name == "set_mosaic_zone" {
            assert_eq!(after["readouts"]["zoneList"][1]["loop"], "Ping");
            let peak = |channel: usize| {
                changed[..1024]
                    .iter()
                    .map(|frame| frame[channel].abs())
                    .fold(0.0, f32::max)
            };
            assert!(peak(0) > peak(1));
        }
        if name == "set_device_params" {
            assert_eq!(receipt["readouts"]["voiceLimit"], 32);
            assert_eq!(receipt["readouts"]["groups"], after["readouts"]["groups"]);
            assert_eq!(after["readouts"]["zoneList"], saved["readouts"]["zoneList"]);
            assert!(
                after["readouts"]["summary"]
                    .as_str()
                    .unwrap()
                    .ends_with(" · Mono")
            );
        }
        assert_eq!(run(&mut app, "undo", json!({})), true);
        assert_eq!(read(&mut app), saved);
        assert_eq!(render(&app), pcm);
        assert_eq!(run(&mut app, "redo", json!({})), true);
        assert_eq!(read(&mut app), after);
        assert_eq!(render(&app), changed);
        saved = after;
        pcm = changed;
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let layout = session.mosaic_layout(session.track_id(0).unwrap()).unwrap();
    assert_eq!(layout.groups[0].name, "Sustain");
    assert_eq!(layout.zones[1].pan, -0.25);
    let path = state.path().join("edited.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    app.stop_mcp();
    let mut reopened = start(
        &ctx,
        state.path(),
        "core,instruments",
        ProjectDocument::open(&path).unwrap(),
    );
    assert_eq!(read(&mut reopened), saved);
    assert_eq!(render(&reopened), pcm);
    reopened.stop_mcp();
}
