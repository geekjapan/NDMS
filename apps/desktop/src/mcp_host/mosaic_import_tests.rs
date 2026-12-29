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
