// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path, sync::Arc};

use ndms_engine::Renderer;
use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, read_previews};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::{Value, json};

const SAMPLE: &str = "samples/c77135cc006dd58093b2c5161418bae9.wav";

fn session() -> ProjectSession {
    ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1, "name":"First", "instrument":{"kind":5}, "midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}, {"type":1,"name":"Second","instrument":{"kind":5}}]
    })).unwrap())
}

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let pcm = Renderer::prepare(doc, 48_000)
        .unwrap()
        .render(4096, 128)
        .unwrap()
        .frames;
    assert!(pcm.iter().flatten().all(|x| x.is_finite()));
    assert!(pcm.iter().flatten().any(|x| x.abs() > 0.001));
    pcm
}

fn square(level: f32) -> Vec<f32> {
    (0..2048)
        .map(|i| if i < 1024 { level } else { -level })
        .collect()
}

fn install(name: &str, level: f32, origin: u8) -> TableEdit {
    TableEdit::Install(Arc::new(
        ImportedTable::new(name.into(), square(level), origin, origin == 1, origin == 2).unwrap(),
    ))
}

fn change(session: &mut ProjectSession, index: usize, osc: usize, edit: TableEdit) {
    let track = session.track_id(index).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditAuroraWavetable { device, osc, edit }],
        )
        .unwrap();
}

fn instrument(doc: &ProjectDocument) -> &Value {
    &doc.manifest()["tracks"][0]["instrument"]
}

fn save(session: &mut ProjectSession, path: &Path) {
    ndms_storage::save_as(session.document(), path).unwrap();
    let reopened = ProjectDocument::open(path).unwrap();
    assert!(reopened.warnings().is_empty(), "{:?}", reopened.warnings());
    session.mark_saved_as(reopened).unwrap();
    assert!(!session.is_dirty());
}

#[test]
fn one_mono_wav_for_equal_pcm_with_independent_names_and_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session();
    let stock = render(s.document());
    change(&mut s, 0, 1, install("右", 0.5, 2));
    change(&mut s, 0, 1, TableEdit::UseCustom(false));
    change(&mut s, 0, 0, install("左", 0.5, 1));
    change(&mut s, 1, 0, install("other", 0.5, 0));
    let pcm = render(s.document());
    assert_ne!(pcm, stock);
    let bundle = dir.path().join("波形.nota");
    save(&mut s, &bundle);
    let doc = s.document();
    let inst = instrument(doc);
    let tables = &inst["wavetables"];
    assert_eq!(tables[0]["sample"], SAMPLE);
    assert_eq!(tables[1]["sample"], SAMPLE);
    assert_eq!(
        doc.manifest()["tracks"][1]["instrument"]["wavetables"][0]["sample"],
        SAMPLE
    );
    assert_eq!(fs::read_dir(bundle.join("samples")).unwrap().count(), 1);
    assert_eq!(tables[0]["origin"], 1);
    assert_eq!(tables[1]["origin"], 2);
    let [a, b] = read_previews(doc, inst).unwrap();
    assert_eq!(
        (a.name.as_str(), a.active, a.frames, a.truncated),
        ("左", true, 1, true)
    );
    assert_eq!(
        (b.name.as_str(), b.active, b.frames, b.truncated),
        ("右", false, 1, true)
    );
    let bytes = fs::read(bundle.join(SAMPLE)).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(
        u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
        bytes.len() - 8
    );
    assert_eq!(&bytes[8..16], b"WAVEfmt ");
    assert_eq!(&bytes[20..24], &[3, 0, 1, 0]);
    assert_eq!(&bytes[24..28], &44100_u32.to_le_bytes());
    assert_eq!(&bytes[32..40], b"\x04\x00\x20\x00clm ");
    assert_eq!(&bytes[44..82], b"<!>2048 00000000 wavetable (Nota)\0data");
    assert_eq!(
        &bytes[86..],
        square(0.5)
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    let state = fs::read(
        doc.resolve_bundle_file(inst["state"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(state.ends_with(b"AWT1") && state.len() < 1024);
    assert_eq!(render(doc), pcm);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), pcm);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), stock);
    s.redo(s.stamp()).unwrap();
    s.redo(s.stamp()).unwrap();
    assert!(!s.is_dirty());
    assert_eq!(render(s.document()), pcm);
    change(&mut s, 0, 0, TableEdit::Clear);
    save(&mut s, &dir.path().join("cleared.nota"));
    assert_eq!(render(s.document()), stock);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), pcm);
}

#[test]
fn legacy_embedded_and_missing_tables_keep_their_names_parameters_and_extensions() {
    use ndms_instruments::aurora_authoring::edit_embedded_wavetable;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("legacy.nota");
    fs::create_dir_all(source.join("plugin-states")).unwrap();
    let params = 0.375_f32.to_le_bytes();
    let embedded = edit_embedded_wavetable(&params, 0, &install("legacy", 0.5, 0)).unwrap();
    fs::write(source.join("plugin-states/old.bin"), &embedded).unwrap();
    let mut manifest = session().document().manifest().clone();
    manifest["formatVersion"] = json!(31);
    manifest["tracks"][0]["instrument"] = json!({
        "kind":5,"state":"plugin-states/old.bin","auroraTableSerials":[9,15],
        "extra":{"future":42},
        "wavetables":[{"osc":1,"missing":true,"name":"unavailable","useCustom":false,"future":{"v":7}}]
    });
    fs::write(source.join("project.json"), manifest.to_string()).unwrap();
    let mut s = ProjectSession::new(ProjectDocument::open(&source).unwrap());
    let original = render(s.document());
    let values =
        ndms_instruments::read_parameter_values(s.document(), instrument(s.document())).unwrap();
    change(&mut s, 0, 0, TableEdit::UseCustom(false));
    assert_ne!(render(s.document()), original);
    change(&mut s, 0, 0, TableEdit::UseCustom(true));
    save(&mut s, &dir.path().join("external.nota"));
    let inst = instrument(s.document());
    assert_eq!(inst["wavetables"][0]["sample"], SAMPLE);
    assert_eq!(
        inst["wavetables"][1],
        manifest["tracks"][0]["instrument"]["wavetables"][0]
    );
    assert_eq!(
        ndms_instruments::read_parameter_values(s.document(), inst).unwrap(),
        values
    );
    assert_eq!(render(s.document()), original);
    s.undo(s.stamp()).unwrap();
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
    s.redo(s.stamp()).unwrap();
    s.redo(s.stamp()).unwrap();
    change(&mut s, 0, 1, install("replaced", -0.25, 2));
    save(&mut s, &dir.path().join("replaced.nota"));
    let inst = instrument(s.document());
    assert_eq!(inst["extra"]["future"], 42);
    assert_eq!(inst["wavetables"][1]["future"]["v"], 7);
    assert_eq!(inst["wavetables"][1]["name"], "replaced");
    assert_eq!(inst["auroraTableSerials"], json!([9, null]));
    assert_eq!(inst["wavetables"][0]["sample"], SAMPLE);
    assert_ne!(inst["wavetables"][1]["sample"], SAMPLE);
    assert_eq!(
        fs::read(source.join("plugin-states/old.bin")).unwrap(),
        embedded
    );
    change(&mut s, 0, 1, TableEdit::UseCustom(false));
    save(&mut s, &dir.path().join("retained.nota"));
    assert_eq!(instrument(s.document())["wavetables"][1]["future"]["v"], 7);
}

#[test]
fn save_with_redo_only_table_and_rejected_edit_preserves_both_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session();
    change(&mut s, 0, 0, install("first", 0.5, 0));
    let original = render(s.document());
    change(&mut s, 0, 0, install("redo", -0.25, 1));
    let changed = render(s.document());
    assert_ne!(changed, original);
    s.undo(s.stamp()).unwrap();
    save(&mut s, &dir.path().join("first.nota"));
    let device = s
        .device_id(s.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let stamp = s.stamp();
    assert!(
        s.apply(
            stamp,
            &[Command::EditAuroraWavetable {
                device,
                osc: 2,
                edit: install("bad", 1.0, 0)
            }]
        )
        .is_err()
    );
    assert_eq!(s.stamp(), stamp);
    assert_eq!(render(s.document()), original);
    s.redo(stamp).unwrap();
    assert_eq!(render(s.document()), changed);
    save(&mut s, &dir.path().join("redo.nota"));
    assert_eq!(render(s.document()), changed);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
}

#[test]
fn native_rack_carries_pcm_and_ungroup_restores_wav_references() {
    use ndms_racks::grouping::Family;
    use ndms_session::RackEdit;

    let dir = tempfile::tempdir().unwrap();
    let mut s = session();
    change(&mut s, 0, 0, install("rack A", 0.5, 0));
    change(&mut s, 0, 1, install("rack B", 0.5, 1));
    change(&mut s, 0, 1, TableEdit::UseCustom(false));
    let original = render(s.document());
    let track = s.track_id(0).unwrap();
    s.group_devices(s.stamp(), Some(track), (-1, 0), true, (-1, 0))
        .unwrap();
    assert_eq!(render(s.document()), original);
    let rack = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    s.apply(
        s.stamp(),
        &[Command::EditRack {
            rack,
            edit: RackEdit::EditAuroraWavetable {
                chain: 0,
                osc: 0,
                edit: install("child", -0.375, 2),
            },
        }],
    )
    .unwrap();
    let changed = render(s.document());
    assert_ne!(changed, original);
    let bundle = dir.path().join("rack.nota");
    save(&mut s, &bundle);
    assert!(!bundle.join("samples").exists());
    assert_eq!(render(s.document()), changed);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
    s.redo(s.stamp()).unwrap();
    s.redo(s.stamp()).unwrap();
    s.ungroup_rack(s.stamp(), Some(track), Family::Instrument, 0)
        .unwrap();
    assert_eq!(render(s.document()), changed);
    save(&mut s, &dir.path().join("ungrouped.nota"));
    let entries = &instrument(s.document())["wavetables"];
    assert_eq!(entries[1]["sample"], SAMPLE);
    assert_eq!(entries[1]["name"], "rack B");
    assert_eq!(entries[1]["useCustom"], false);
    assert_eq!(entries[0]["name"], "child");
    assert_ne!(entries[0]["sample"], SAMPLE);
    assert_eq!(render(s.document()), changed);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), changed);
}

#[test]
fn device_and_track_copies_survive_undo_and_save_as_between_copy_and_paste() {
    use ndms_session::{DeviceClipboardDestination, DeviceClipboardSource};
    let dir = tempfile::tempdir().unwrap();
    let mut s = session();
    let source = s.track_id(0).unwrap();
    let device = s.device_id(source, DeviceKind::Instrument, 0).unwrap();
    change(&mut s, 0, 0, install("copied", 0.5, 2));
    let pcm = render(s.document());
    let device_copy = s
        .snapshot_device(DeviceClipboardSource::Track(device))
        .unwrap();
    let track_copy = s.copy_tracks(&[source]).unwrap();
    s.undo(s.stamp()).unwrap();
    save(&mut s, &dir.path().join("empty.nota"));
    s.apply(
        s.stamp(),
        &[Command::PasteDeviceClipboard {
            destination: DeviceClipboardDestination::Track {
                track: source,
                index: 0,
            },
            snapshot: device_copy,
        }],
    )
    .unwrap();
    assert_eq!(render(s.document()), pcm);
    s.paste_tracks(s.stamp(), &track_copy, Some(source))
        .unwrap();
    drop(track_copy);
    save(&mut s, &dir.path().join("copies.nota"));
    for row in &s.document().manifest()["tracks"].as_array().unwrap()[..2] {
        let entry = &row["instrument"]["wavetables"][0];
        assert_eq!(entry["name"], "copied");
        assert_eq!(entry["sample"], SAMPLE);
    }
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), pcm);
}

#[test]
fn portable_preset_reinstalls_tables_into_a_different_project() {
    use ndms_instruments::aurora_authoring::capture_tables;
    use ndms_session::preset::{PresetPatch, PresetTarget, capture};
    let mut source = session();
    let track = source.track_id(0).unwrap();
    change(&mut source, 0, 0, install("Preset", 0.5, 0));
    let pcm = render(source.document());
    let (_, values) = capture(&source, track, DeviceKind::Instrument, 0).unwrap();
    let tables = capture_tables(source.document(), instrument(source.document())).unwrap();
    let patch = PresetPatch::from_values(
        DeviceKind::Instrument,
        5,
        &values.into_iter().map(f64::from).collect::<Vec<_>>(),
    )
    .unwrap()
    .with_aurora_tables(tables)
    .unwrap();
    drop(source);
    let mut s = session();
    let track = s.track_id(0).unwrap();
    let dir = tempfile::tempdir().unwrap();
    s.apply(
        s.stamp(),
        &[Command::ApplyDevicePreset {
            target: PresetTarget::InPlace { track, index: 0 },
            patch,
            tag: None,
        }],
    )
    .unwrap();
    assert_eq!(render(s.document()), pcm);
    save(&mut s, &dir.path().join("preset.nota"));
    assert_eq!(instrument(s.document())["wavetables"][0]["sample"], SAMPLE);
    assert_eq!(render(s.document()), pcm);
    s.undo(s.stamp()).unwrap();
    assert_ne!(render(s.document()), pcm);
    s.redo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), pcm);
}

fn legacy_stereo_project(source: &Path) -> ProjectSession {
    fs::create_dir_all(source.join("samples")).unwrap();
    let path = source.join("samples/legacy.wav");
    ndms_media::Audio {
        sample_rate: 48000,
        frames: square(0.5)
            .into_iter()
            .map(|level| [1.5 * level, 0.5 * level])
            .collect(),
    }
    .write_wav(&path)
    .unwrap();
    let mut manifest = session().document().manifest().clone();
    manifest["tracks"][0]["instrument"]["wavetables"] = json!([
        {"sample":"samples/legacy.wav","frames":1,"name":"old"}
    ]);
    fs::write(source.join("project.json"), manifest.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(source).unwrap())
}

#[test]
fn untouched_legacy_stereo_table_keeps_its_reference_bytes_and_sound_on_save_as() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("stereo.nota");
    let mut s = legacy_stereo_project(&source);
    let bytes = fs::read(source.join("samples/legacy.wav")).unwrap();
    let original = render(s.document());
    let tables = instrument(s.document())["wavetables"].clone();
    for name in ["copy.nota", "again.nota"] {
        let target = dir.path().join(name);
        save(&mut s, &target);
        assert_eq!(instrument(s.document())["wavetables"], tables);
        assert_eq!(fs::read_dir(target.join("samples")).unwrap().count(), 1);
        assert_eq!(fs::read(target.join("samples/legacy.wav")).unwrap(), bytes);
        assert_eq!(render(&ProjectDocument::open(&target).unwrap()), original);
    }
    assert_eq!(fs::read(source.join("samples/legacy.wav")).unwrap(), bytes);
}

#[test]
fn stereo_exception_requires_native_aurora_and_matching_frame_count() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("stereo.nota");
    let s = legacy_stereo_project(&source);
    for (kind, plugin, frames) in [
        (0, Value::Null, 1),
        (5, json!("external"), 1),
        (5, Value::Null, 2),
    ] {
        let mut manifest = s.document().manifest().clone();
        manifest["tracks"][0]["instrument"]["kind"] = json!(kind);
        manifest["tracks"][0]["instrument"]["pluginId"] = plugin;
        manifest["tracks"][0]["instrument"]["wavetables"][0]["frames"] = json!(frames);
        let doc = s.document().with_manifest(manifest).unwrap();
        let target = dir.path().join("invalid.nota");
        assert!(matches!(
            ndms_storage::save_as(&doc, &target),
            Err(ndms_storage::SaveError::Reference(_))
        ));
        assert!(!target.exists());
    }
}

#[test]
fn legacy_stereo_reference_keeps_its_mono_mix_when_the_other_oscillator_changes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("stereo.nota");
    let mut s = legacy_stereo_project(&source);
    let path = source.join("samples/legacy.wav");
    let before = fs::read(&path).unwrap();
    let original = render(s.document());
    change(&mut s, 0, 1, install("second", 0.5, 1));
    change(&mut s, 0, 1, TableEdit::UseCustom(false));
    assert_eq!(render(s.document()), original);
    save(&mut s, &dir.path().join("mono.nota"));
    let entries = &instrument(s.document())["wavetables"];
    assert_eq!(entries[0]["sample"], SAMPLE);
    assert_eq!(entries[1]["sample"], SAMPLE);
    assert_eq!(entries[0]["name"], "old");
    assert_eq!(render(s.document()), original);
    assert_eq!(fs::read(&path).unwrap(), before);
    s.undo(s.stamp()).unwrap();
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
}

#[test]
fn conflicting_content_name_aborts_save_without_publishing_or_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("conflict.nota");
    let mut s = session();
    save(&mut s, &source);
    fs::create_dir_all(source.join("samples")).unwrap();
    let path = source.join(SAMPLE);
    ndms_media::Audio {
        sample_rate: 44100,
        frames: vec![[0.25; 2]; 2048],
    }
    .write_wav_with_channels(&path, 1)
    .unwrap();
    let original = fs::read(&path).unwrap();
    change(&mut s, 0, 0, install("new", 0.5, 0));
    let expected = render(s.document());
    let destination = dir.path().join("failed.nota");
    assert!(matches!(
        ndms_storage::save_as(s.document(), &destination),
        Err(ndms_storage::SaveError::AssetCollision(_))
    ));
    assert!(!destination.exists());
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(render(s.document()), expected);
    assert!(s.is_dirty());
}

#[test]
fn portable_slots_share_identical_tables_without_losing_source_flags_or_names() {
    use ndms_instruments::aurora_authoring::{capture_tables, read_embedded_previews};

    let mut s = session();
    change(&mut s, 0, 0, install("same", 0.5, 1));
    change(&mut s, 0, 1, install("same", 0.5, 1));
    change(&mut s, 0, 1, TableEdit::UseCustom(false));
    let tables = capture_tables(s.document(), instrument(s.document())).unwrap();
    let [a, b] = read_embedded_previews(tables.bytes()).unwrap();
    assert!(a.active && !b.active && a.truncated && b.truncated);
    assert_eq!((a.name.as_str(), b.name.as_str()), ("same", "same"));
    assert!(tables.bytes().len() < 2 * 2048 * size_of::<f32>());

    change(&mut s, 0, 1, install("other", 0.5, 0));
    let tables = capture_tables(s.document(), instrument(s.document())).unwrap();
    let [a, b] = read_embedded_previews(tables.bytes()).unwrap();
    assert!(a.active && b.active && a.truncated && !b.truncated);
    assert_eq!((a.name.as_str(), b.name.as_str()), ("same", "other"));
}
