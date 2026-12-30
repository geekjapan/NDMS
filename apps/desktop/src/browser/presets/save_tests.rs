// SPDX-License-Identifier: AGPL-3.0-only
// What NDMS writes for a built-in device, and which file gets it. Nota's side of each rule is
// PresetService.cs:26-134, 261-270 and 928-932 at ea4778c2.

use egui::accesskit;
use ndms_instruments::aurora_authoring::PresetTable;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

const AUDIO: &str =
    "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});";
const MIDI: &str =
    "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});";
const SYNTH: &str = "export default device({kind:'instrument',params:{level:percent(50)},voice:{process(){return [level,level];}}});";

fn library() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap().join("ui/settings.json");
    (temp, path)
}

/// A project with this device alone.
fn project(kind: DeviceKind, builtin: i32) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let track = Command::CreateInstrumentTrack { kind: 0 };
    session.apply(session.stamp(), &[track]).unwrap();
    let track = session.track_id(0).unwrap();
    let source = match kind {
        DeviceKind::Audio => AUDIO,
        DeviceKind::Midi => MIDI,
        DeviceKind::Instrument => SYNTH,
    };
    let command = if preset::is_custom(kind, builtin) {
        Command::InsertCustomDevice {
            track: Some(track),
            kind,
            index: 0,
            source: source.into(),
            samples: vec![],
        }
    } else {
        Command::InsertDevice {
            track,
            kind,
            builtin_kind: builtin,
            index: 0,
        }
    };
    session.apply(session.stamp(), &[command]).unwrap();
    session
}

fn capture(session: &ProjectSession, kind: DeviceKind, name: &str) -> Option<Preset> {
    let device = devices(session, session.track_id(0).unwrap())
        .into_iter()
        .find(|device| device.family.kind() == kind)?;
    Some(device.capture(session, name.into()).unwrap())
}

/// Place the preset like the browser does.
fn place(preset: &Preset) -> Value {
    let kind = preset.family.kind();
    let mut session = project(DeviceKind::Instrument, 0);
    let mut target = PresetTarget::NewTrack;
    if kind != DeviceKind::Instrument {
        target = PresetTarget::Append(session.track_id(0).unwrap());
    }
    let command = preset.device_command(target).unwrap_or_else(|| {
        let patch = preset.load_patch().unwrap();
        let tag = None;
        Command::ApplyDevicePreset { target, patch, tag }
    });
    session.apply(session.stamp(), &[command]).unwrap();
    session.document().manifest().clone()
}

/// Add the preset to the saved ones and return the file of the last one.
fn save(path: &Path, preset: Preset) -> std::path::PathBuf {
    let mut settings = Preferences::load(path).unwrap();
    settings.presets.push(preset);
    settings.save(path).unwrap();
    let settings = Preferences::load(path).unwrap();
    let saved = settings.presets.last().unwrap();
    let (directory, name, _) = saved.checked_preset_file(path, false).unwrap();
    directory.path().join(name)
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn files(path: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn every_built_in_device_saves_a_nota_file_that_reads_back_the_same() {
    let (temp, path) = library();
    for (kind, label, count) in [
        (DeviceKind::Audio, "builtin-effect", 31),
        (DeviceKind::Midi, "builtin-midi-effect", 8),
        (DeviceKind::Instrument, "builtin-instrument", 21),
    ] {
        for builtin in 0..count {
            let session = project(kind, builtin);
            let name = format!("{label} {builtin}");
            let Some(preset) = capture(&session, kind, &name) else {
                // Nota has nothing to save for External MIDI (PresetService.cs:48-49).
                assert_eq!(
                    (kind, builtin),
                    (DeviceKind::Instrument, preset::EXTERNAL_MIDI)
                );
                continue;
            };
            let file = save(&path, preset.clone());
            let stem = file.file_name().unwrap().to_str().unwrap();
            assert_eq!(stem, format!("{name}.notapreset"));
            let saved = read(&file);
            // The members that Nota always writes, in the order of PresetModel.cs.
            let text = std::fs::read_to_string(&file).unwrap();
            let mut from = 0;
            for member in [
                "FormatVersion",
                "DisplayName",
                "Type",
                "DeviceName",
                "BuiltinKind",
                "Params",
                "PluginId",
                "StateBase64",
            ] {
                let at = text[from..].find(&format!("\n  \"{member}\": "));
                from += at.unwrap_or_else(|| panic!("{name}: {member}"));
            }
            assert!(
                saved
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|value| !value.is_null())
            );
            assert_eq!(
                (
                    &saved["FormatVersion"],
                    &saved["DisplayName"],
                    &saved["Type"]
                ),
                (&json!(1), &json!(name), &json!(label))
            );
            assert_eq!(
                (&saved["BuiltinKind"], &saved["PluginId"]),
                (&json!(builtin), &json!(""))
            );
            assert!(!saved["DeviceName"].as_str().unwrap().is_empty());
            // The file on another computer is the same preset.
            let copy = temp.path().join("Copy.notapreset");
            std::fs::copy(&file, &copy).unwrap();
            let read = Preset::import(&copy, &[]).unwrap();
            assert_eq!(read.notice(), format!("Imported preset “{name}”."));
            assert_eq!(place(&read.preset), place(&preset), "{name}");
            let again = read.preset.document(&path.with_file_name("preset-samples"));
            let again = serde_json::to_value(again.unwrap().unwrap()).unwrap();
            assert_eq!(
                document::comparable(&again.to_string()).unwrap(),
                document::comparable(&text).unwrap(),
                "{name}"
            );
        }
    }
}

#[test]
fn aurora_tables_and_grain_samples_travel_in_the_file() {
    let (temp, path) = library();
    let frame = |level: f32| {
        let samples = (0..PresetTable::FRAME_BYTES / 4).map(|i| (i % 64) as f32 * level);
        samples.flat_map(f32::to_le_bytes).collect::<Vec<_>>()
    };
    let data = [frame(0.01), frame(0.005)].concat();
    let table = json!({
        "Osc": 1, "Name": "Synthetic", "Origin": 2, "Frames": 2, "UseCustom": false,
        "Data": STANDARD.encode(data),
    });
    let source = temp.path().join("From Nota.notapreset");
    let write = |file: Value| std::fs::write(&source, file.to_string()).unwrap();
    write(json!({
        "Type": "builtin-instrument", "BuiltinKind": 5, "DisplayName": "Table",
        "AuroraTables": [table],
    }));
    let preset = Preset::import(&source, &[]).unwrap().preset;
    assert_eq!(read(&save(&path, preset))["AuroraTables"], json!([table]));

    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..480).map(|i| [(i % 96) as f32 / 200.0; 2]).collect(),
    };
    let mut wav = Vec::new();
    audio.write_wav_to(&mut wav, 1).unwrap();
    let sample = temp.path().join("grain.wav");
    std::fs::write(&sample, &wav).unwrap();
    write(json!({
        "Type": "builtin-instrument", "BuiltinKind": 10, "DisplayName": "Grain",
        "GrainSample": sample, "GrainRootNote": 50,
    }));
    let preset = Preset::import(&source, &[]).unwrap().preset;
    std::fs::remove_file(&sample).unwrap();
    let saved = read(&save(&path, preset));
    // Nota reads the sample from the path (PresetService.cs:538-551).
    let kept = Path::new(saved["GrainSample"].as_str().unwrap());
    assert!(kept.is_absolute() && saved.get("GrainSource").is_none());
    assert_eq!(
        (std::fs::read(kept).unwrap(), &saved["GrainRootNote"]),
        (wav, &json!(50))
    );
}

#[test]
fn a_file_has_the_name_of_its_preset() {
    // Path.GetInvalidFileNameChars has two characters on Linux and macOS.
    let (_temp, path) = library();
    let session = project(DeviceKind::Audio, 3);
    let folder = path.with_file_name("presets");
    let long = "音".repeat(100);
    let mut expected = Vec::new();
    for (name, file) in [
        ("Warm: \"dark\" <1>?*|\\", None),
        ("a/b", Some("a_b.notapreset")),
        ("../outside", Some(".._outside.notapreset")),
        ("  Spaces  ", Some("Spaces.notapreset")),
        ("日本語 プリセット", Some("日本語 プリセット.notapreset")),
        // Windows and macOS would keep one file for both names.
        ("warm", Some("warm.notapreset")),
        ("WARM", Some("WARM (2).notapreset")),
        ("a_b", Some("a_b (2).notapreset")),
    ] {
        let saved = save(&path, capture(&session, DeviceKind::Audio, name).unwrap());
        assert_eq!(saved.parent().unwrap(), folder);
        let file = match file {
            Some(file) => file.to_owned(),
            None if cfg!(windows) => continue,
            None => format!("{name}.notapreset"),
        };
        assert_eq!(saved.file_name().unwrap().to_str().unwrap(), file);
        // The name itself stays as it is.
        assert_eq!(read(&saved)["DisplayName"], name);
        expected.push(file);
    }
    let blank = save(&path, capture(&session, DeviceKind::Audio, " ").unwrap());
    assert_eq!(blank.file_name().unwrap(), "Preset.notapreset");
    let cut = save(&path, capture(&session, DeviceKind::Audio, &long).unwrap());
    let cut = cut.file_name().unwrap().to_str().unwrap();
    assert!(cut.len() <= 255 && long.starts_with(cut.trim_end_matches(".notapreset")));
    // A file that belongs to the user stays.
    std::fs::write(folder.join("Mine.notapreset"), "mine").unwrap();
    let mine = save(&path, capture(&session, DeviceKind::Audio, "Mine").unwrap());
    assert_eq!(mine.file_name().unwrap(), "Mine (2).notapreset");
    assert_eq!(
        std::fs::read(folder.join("Mine.notapreset")).unwrap(),
        b"mine"
    );
    let names = files(&folder);
    assert!(
        expected.iter().all(|name| names.contains(name)),
        "{names:?}"
    );
}

#[test]
fn files_from_before_keep_their_names_and_bytes() {
    let (_temp, path) = library();
    let folder = path.with_file_name("presets");
    std::fs::create_dir_all(&folder).unwrap();
    // What earlier versions wrote: a record for controls, and a Nota file for a state.
    let record = json!({"name":"Old delay","family":"Audio","kind":3,"params":[0.25]});
    let session = project(DeviceKind::Instrument, 12);
    let rhythm = capture(&session, DeviceKind::Instrument, "Old kit").unwrap();
    let kit = rhythm.document(&path.with_file_name("preset-samples"));
    let kit = serde_json::to_string_pretty(&kit.unwrap().unwrap()).unwrap();
    let mut settings = serde_json::to_value(Preferences::default()).unwrap();
    let numbered = |mut record: Value, id: u64| {
        record["file_id"] = id.into();
        record
    };
    settings["presets"] = json!([
        numbered(record.clone(), 1),
        numbered(serde_json::to_value(&rhythm).unwrap(), 2),
    ]);
    std::fs::write(&path, settings.to_string()).unwrap();
    let preset: Preset = serde_json::from_value(record).unwrap();
    let old = [
        (
            "Preset-00000001.json",
            serde_json::to_string_pretty(&preset).unwrap(),
        ),
        ("Preset-00000002.notapreset", kit),
    ];
    for (name, text) in &old {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let unchanged = |folder: &Path| {
        for (name, text) in &old {
            assert_eq!(&std::fs::read_to_string(folder.join(name)).unwrap(), text);
        }
    };
    let session = project(DeviceKind::Audio, 3);
    let new = save(&path, capture(&session, DeviceKind::Audio, "New").unwrap());
    assert_eq!(new.file_name().unwrap(), "New.notapreset");
    unchanged(&folder);
    // Both still open, and both go to Preset Trash and back under their own names.
    let mut settings = Preferences::load(&path).unwrap();
    assert_eq!(settings.presets[0].params, [0.25]);
    assert_eq!(settings.presets[1].load_patch(), rhythm.load_patch());
    for _ in 0..2 {
        let identity = settings.presets[0].identity.clone();
        let action = StorageAction::Trash(identity);
        action.move_preset(&mut settings, &path).unwrap();
    }
    unchanged(&path.with_file_name("preset-trash"));
    assert_eq!(files(&folder), ["New.notapreset"]);
    for _ in 0..2 {
        let identity = settings.preset_trash[0].identity.clone();
        let action = StorageAction::Restore(identity);
        action.move_preset(&mut settings, &path).unwrap();
    }
    unchanged(&folder);
    assert_eq!(files(&folder).len(), 3);
}

/// Draw the panel once and click the button.
fn click(panel: &mut PresetState, session: &ProjectSession, settings: &Preferences, label: &str) {
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    if !label.is_ascii() {
        let mut preferences = crate::settings::Preferences::default();
        preferences.language = crate::settings::Language::Japanese;
        preferences.translation().share(&ctx);
    }
    let mut draw = |events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(370., 600.),
            )),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut rows = crate::browser::audition::rows::Rows::new(None);
                let target = crate::browser::BrowserTarget {
                    session,
                    selected_track: session.track_id(0),
                    plugins: &[],
                    plugin_visibility: &Default::default(),
                    master_selected: false,
                    blocked: false,
                };
                let stored = (&settings.presets[..], &settings.preset_trash[..]);
                panel.show(ui, &target, stored, true, &mut rows, |_| {});
            });
        })
    };
    let nodes = draw(vec![]).platform_output.accesskit_update.unwrap().nodes;
    let clicks = |node: &accesskit::Node| node.supports_action(accesskit::Action::Click);
    let target = nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(label) && clicks(&node)).then_some(id))
        .unwrap_or_else(|| panic!("no button {label}"));
    let press = accesskit::ActionRequest {
        target,
        action: accesskit::Action::Click,
        data: None,
    };
    draw(vec![egui::Event::AccessKitActionRequest(press)]);
}

fn ask(panel: &mut PresetState, session: &mut ProjectSession, settings: &mut Preferences) {
    let track = session.track_id(0).unwrap();
    panel.capture = Some(Capture {
        stamp: session.stamp(),
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        name: "Echo".into(),
    });
    let count = settings.presets.len();
    let saved = panel.pump(session, &mut settings.presets).unwrap();
    // Nothing is saved before the answer.
    assert_eq!((saved, settings.presets.len()), ((false, false), count));
    assert!(matches!(
        panel.dialog,
        Some(PresetDialog::ConfirmReplace { .. })
    ));
}

#[test]
fn a_used_name_is_replaced_only_after_the_question() {
    let (_temp, path) = library();
    let [folder, trash] = ["presets", "preset-trash"].map(|name| path.with_file_name(name));
    let old = project(DeviceKind::Audio, 3);
    let first = save(&path, capture(&old, DeviceKind::Audio, "Echo").unwrap());
    save(&path, capture(&old, DeviceKind::Audio, "Other").unwrap());
    let old_text = std::fs::read_to_string(&first).unwrap();
    // Nota has one file for the name, whatever the device is.
    let mut session = project(DeviceKind::Audio, 2);
    let mut settings = Preferences::load(&path).unwrap();
    let mut panel = PresetState::default();
    ask(&mut panel, &mut session, &mut settings);
    click(&mut panel, &session, &settings, "Cancel");
    assert!(panel.dialog.is_none() && panel.take_storage_action().is_none());
    // The question is in the chosen language.
    ask(&mut panel, &mut session, &mut settings);
    click(&mut panel, &session, &settings, "プリセットを置き換え");
    assert!(panel.dialog.is_none() && panel.take_storage_action().is_some());
    assert_eq!(std::fs::read_to_string(&first).unwrap(), old_text);
    assert_eq!(settings.presets[0].kind, 3);

    ask(&mut panel, &mut session, &mut settings);
    click(&mut panel, &session, &settings, "Replace preset");
    let action = panel.take_storage_action().unwrap();
    action.move_preset(&mut settings, &path).unwrap();
    // The new preset has the place and the file of the old one, which waits in Preset Trash.
    let reopened = Preferences::load(&path).unwrap();
    let rows: Vec<_> = reopened
        .presets
        .iter()
        .map(|preset| (preset.name(), preset.kind))
        .collect();
    assert_eq!(rows, [("Echo", 2), ("Other", 3)]);
    assert_eq!(files(&folder), ["Echo.notapreset", "Other.notapreset"]);
    assert_eq!(read(&first)["BuiltinKind"], 2);
    let [moved] = &files(&trash)[..] else {
        panic!("one file in Preset Trash")
    };
    assert_eq!(
        std::fs::read_to_string(trash.join(moved)).unwrap(),
        old_text
    );
    // It can come back beside the new one.
    let identity = settings.preset_trash[0].identity.clone();
    let action = StorageAction::Restore(identity);
    action.move_preset(&mut settings, &path).unwrap();
    let kinds: Vec<_> = settings.presets.iter().map(|preset| preset.kind).collect();
    assert_eq!((kinds.len(), files(&folder).len()), (3, 3));
    assert_eq!(kinds.iter().filter(|kind| **kind == 3).count(), 2);
}

#[test]
fn a_failed_replacement_keeps_the_old_preset() {
    let (_temp, path) = library();
    let old = project(DeviceKind::Audio, 3);
    let first = save(&path, capture(&old, DeviceKind::Audio, "Echo").unwrap());
    let mut session = project(DeviceKind::Audio, 2);
    let mut settings = Preferences::load(&path).unwrap();
    let mut panel = PresetState::default();
    ask(&mut panel, &mut session, &mut settings);
    click(&mut panel, &session, &settings, "Replace preset");
    let action = panel.take_storage_action().unwrap();
    // The file changed outside NDMS after the question.
    std::fs::write(&first, "outside edit").unwrap();
    let stored = std::fs::read(&path).unwrap();
    assert!(action.move_preset(&mut settings, &path).is_err());
    assert_eq!(std::fs::read(&first).unwrap(), b"outside edit");
    assert_eq!(std::fs::read(&path).unwrap(), stored);
    assert_eq!((settings.presets.len(), settings.presets[0].kind), (1, 3));
    assert!(settings.preset_trash.is_empty());
}

#[test]
fn a_plug_in_preset_with_a_used_name_is_replaced_on_request() {
    use ndms_plugins::{PluginId, PluginState};
    let temp = tempfile::tempdir().unwrap();
    let mut browser = super::super::BrowserState::default();
    browser.configure(Some(temp.path().canonicalize().unwrap()));
    let id = PluginId::Vst2(0x4e44_4732);
    let state = |byte| PluginState::from_bytes(id, vec![byte]).unwrap();
    let name = || "Gain".to_owned();
    let kind = DeviceKind::Audio;
    let bytes = |preset: &Preset| preset.plugin_state().unwrap().as_bytes().to_vec();
    assert!(!browser.has_preset("Echo"));
    assert!(
        browser
            .replace_with_plugin_preset("Echo", kind, name(), state(1))
            .is_err()
    );
    browser
        .save_plugin_preset("Echo", kind, name(), state(1))
        .unwrap();
    assert!(browser.has_preset("Echo"));
    assert!(
        browser
            .save_plugin_preset("Echo", kind, name(), state(2))
            .is_err()
    );
    assert_eq!(bytes(&browser.preferences.presets[0]), [1]);
    browser
        .replace_with_plugin_preset("Echo", kind, name(), state(2))
        .unwrap();
    let mut reopened = super::super::BrowserState::default();
    reopened.configure(Some(temp.path().canonicalize().unwrap()));
    let settings = &reopened.preferences;
    assert_eq!(
        (settings.presets.len(), settings.preset_trash.len()),
        (1, 1)
    );
    assert_eq!(bytes(&settings.presets[0]), [2]);
    assert_eq!(bytes(&settings.preset_trash[0]), [1]);
}
