// SPDX-License-Identifier: AGPL-3.0-only
// The file fields follow PresetDocument in Nota PresetModel.cs at ea4778c2.

use super::*;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::PreparedFactoryMosaicPreset;
use serde_json::json;

fn band_text(text: &[(usize, &str, &str)]) -> Vec<u8> {
    let mut bytes = b"NEQ1".to_vec();
    for band in 0..8 {
        let found = text.iter().find(|(at, ..)| *at == band);
        let (label, note) = found.map_or(("", ""), |(_, label, note)| (*label, *note));
        for text in [label, note] {
            bytes.extend((text.len() as u16).to_le_bytes());
            bytes.extend(text.as_bytes());
        }
    }
    bytes
}

fn effect(kind: u32, state: Option<&[u8]>) -> ProjectSession {
    let mut document = ProjectDocument::new();
    let mut device = json!({"builtinKind": kind, "name": "Synthetic"});
    if let Some(state) = state {
        let (next, reference) = document.with_plugin_state(state).unwrap();
        document = next;
        device["state"] = json!(reference);
    }
    ProjectSession::new(
        document
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"devices":[device]}]}))
            .unwrap(),
    )
}

fn instrument(kind: u32) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
        .unwrap();
    session
}

fn custom(kind: DeviceKind, source: &str) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    if kind != DeviceKind::Instrument {
        session = instrument(0);
    }
    session
        .apply(
            session.stamp(),
            &[Command::InsertCustomDevice {
                track: session.track_id(0),
                kind,
                index: 0,
                source: source.into(),
                samples: vec![],
            }],
        )
        .unwrap();
    session
}

fn first(session: &ProjectSession, kind: DeviceKind) -> Device<'_> {
    devices(session, session.track_id(0).unwrap())
        .into_iter()
        .find(|device| device.family.kind() == kind)
        .expect("the Browser offers this device")
}

/// Save the captured device and reopen the settings. A preset with the same name asks first
/// and is then replaced, because Nota keeps one file for each name (PresetService.cs:261-270).
pub(super) fn save_capture(
    panel: &mut PresetState,
    session: &mut ProjectSession,
    path: &Path,
) -> Result<Preset, String> {
    let mut settings = Preferences::load(path)?;
    let count = settings.presets.len();
    let result = panel.pump(session, &mut settings.presets)?;
    if let Some(PresetDialog::ConfirmReplace { identity, preset }) = panel.dialog.take() {
        assert_eq!((result, settings.presets.len()), ((false, false), count));
        StorageAction::Replace { identity, preset }.move_preset(&mut settings, path)?;
        assert_eq!(Preferences::load(path)?.presets.len(), count);
    } else {
        assert_eq!(result, (false, true));
        settings.save(path)?;
    }
    Ok(Preferences::load(path)?.presets.pop().unwrap())
}

/// Save through the panel, reopen the settings and return the file beside them.
fn save(session: &mut ProjectSession, kind: DeviceKind, path: &Path) -> (Preset, Value) {
    let device = first(session, kind);
    let mut panel = PresetState {
        capture: Some(Capture {
            stamp: session.stamp(),
            track: device.track,
            device: device.id,
            name: "合成 Preset".into(),
        }),
        ..Default::default()
    };
    let saved = save_capture(&mut panel, session, path).unwrap();
    let (directory, name, _) = saved.checked_preset_file(path, false).unwrap();
    assert!(name.ends_with(".notapreset"), "{name}");
    let file = std::fs::read(directory.path().join(name)).unwrap();
    (saved, serde_json::from_slice(&file).unwrap())
}

pub(super) fn apply(session: &mut ProjectSession, kind: DeviceKind, preset: &Preset) {
    let commands = first(session, kind).commands(preset).unwrap();
    assert_eq!(commands.len(), 1);
    let mut panel = PresetState {
        apply: Some(PendingApply {
            stamp: session.stamp(),
            commands,
            usage: None,
        }),
        ..Default::default()
    };
    assert_eq!(panel.pump(session, &mut vec![]), Ok((true, false)));
}

fn settings() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap().join("ui/settings.json");
    (temp, path)
}

/// Read the file again as a new preset, as when it comes from another computer.
fn import(file: &Value, root: &Path) -> Result<Preset, String> {
    let path = root.join("From Nota.notapreset");
    std::fs::write(&path, serde_json::to_vec_pretty(file).unwrap()).unwrap();
    Preset::import(&path, &[]).map(|imported| imported.preset)
}

fn assert_common(file: &Value, kind: &str, builtin: i32, device: &str) {
    assert_eq!(file["FormatVersion"], 1);
    assert_eq!(file["DisplayName"], "合成 Preset");
    assert_eq!(file["Type"], kind);
    assert_eq!(file["BuiltinKind"], builtin);
    assert_eq!(file["DeviceName"], device);
    assert_eq!(file["PluginId"], "");
}

#[test]
fn labelled_eqs_save_reopen_apply_and_undo_in_the_nota_file_shape() {
    let text = band_text(&[(1, "Mud", "Cut here\n二行目"), (7, "", "Only a note")]);
    let other = band_text(&[(4, "Gone", "Replaced")]);
    for (kind, device) in [(0, "Nota EQ-8"), (13, "Nota Dynamic EQ-8")] {
        let (temp, path) = settings();
        let (preset, file) = save(&mut effect(kind, Some(&text)), DeviceKind::Audio, &path);
        assert_common(&file, "builtin-effect", kind as i32, device);
        assert_eq!(
            file["BandText"],
            json!([
                {"Band":2,"Label":"Mud","Note":"Cut here\n二行目"},
                {"Band":8,"Label":"","Note":"Only a note"},
            ])
        );
        assert_eq!(file["StateBase64"], "");
        assert!(!file["NamedParams"].as_object().unwrap().is_empty());
        for preset in [&preset, &import(&file, temp.path()).unwrap()] {
            let mut session = effect(kind, Some(&other));
            let before = session.document().manifest().clone();
            apply(&mut session, DeviceKind::Audio, preset);
            let track = session.track_id(0).unwrap();
            let state =
                |session: &ProjectSession| preset::capture_effect_state(session, track, 0).unwrap();
            assert_eq!(&state(&session)[..], text);
            session.undo(session.stamp()).unwrap();
            assert_eq!(*session.document().manifest(), before);
            assert_eq!(&state(&session)[..], other);
            session.redo(session.stamp()).unwrap();
            assert_eq!(&state(&session)[..], text);
        }
    }
}

#[test]
fn fusion_state_is_saved_only_when_the_device_has_one() {
    let (temp, path) = settings();
    let (preset, file) = save(
        &mut effect(29, Some(b"fusion state")),
        DeviceKind::Audio,
        &path,
    );
    assert_common(&file, "builtin-effect", 29, "Nota Fusion");
    assert_eq!(file["StateBase64"], STANDARD.encode(b"fusion state"));
    assert!(file.get("BandText").is_none());
    for preset in [&preset, &import(&file, temp.path()).unwrap()] {
        assert_eq!(preset.load_patch().unwrap().effect_state(), b"fusion state");
        let mut changed = preset.clone();
        changed.params[0] = 0.25;
        let mut session = effect(29, None);
        let before = session.document().manifest().clone();
        apply(&mut session, DeviceKind::Audio, &changed);
        let after = session.document().manifest().clone();
        assert_ne!(after, before);
        // Nota's Fusion ignores a restored state (Device.h:92-93). The project must still play.
        ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), after);
    }
}

#[test]
fn rhythm_saves_its_kit_controls_by_nota_id() {
    let (temp, path) = settings();
    let mut source = instrument(12);
    let device = first(&source, DeviceKind::Instrument).id;
    source
        .apply(
            source.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.7,
            }],
        )
        .unwrap();
    let (preset, file) = save(&mut source, DeviceKind::Instrument, &path);
    assert_common(&file, "builtin-instrument", 12, "Nota Rhythm");
    let named = file["NamedParams"].as_object().unwrap();
    for id in ["v0_start", "v7_reverse", "bank", "bank_switch"] {
        assert!(named.contains_key(id), "{id}");
    }
    for preset in [&preset, &import(&file, temp.path()).unwrap()] {
        let mut session = instrument(12);
        apply(&mut session, DeviceKind::Instrument, preset);
        let track = session.track_id(0).unwrap();
        assert_eq!(session.rhythm_state(track).unwrap().parameters[0], 0.7);
        session.undo(session.stamp()).unwrap();
        assert_ne!(session.rhythm_state(track).unwrap().parameters[0], 0.7);
    }
}

#[test]
fn mosaic_saves_its_program_with_samples_that_nota_can_open() {
    let (temp, path) = settings();
    let mut source = instrument(17);
    let track = source.track_id(0).unwrap();
    let audio = Audio {
        sample_rate: 48_000,
        frames: (0..480).map(|i| [(i % 96) as f32 / 200.0; 2]).collect(),
    };
    let sample = PreparedAudio::stage(Arc::new(audio), 1).unwrap();
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    let preset = PreparedFactoryMosaicPreset::from_import(program.into(), vec![sample], vec![]);
    source
        .apply(
            source.stamp(),
            &[Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset: preset.unwrap(),
            }],
        )
        .unwrap();
    let expected = preset::MosaicPreset::capture(&source, track)
        .unwrap()
        .unwrap();
    let (preset, file) = save(&mut source, DeviceKind::Instrument, &path);
    assert_common(&file, "builtin-instrument", 17, "Nota Mosaic");
    let program = file["MosaicProgram"].as_str().unwrap();
    let reference = program
        .lines()
        .find_map(|line| line.strip_prefix("file "))
        .unwrap();
    // MosaicPaths.Resolve reads an absolute path as it stands.
    let sample = std::path::PathBuf::from(reference.replace("%20", " "));
    assert!(sample.is_absolute(), "{reference}");
    assert_eq!(std::fs::read(&sample).unwrap(), expected.samples[0]);
    for preset in [&preset, &import(&file, temp.path()).unwrap()] {
        let mut session = instrument(17);
        apply(&mut session, DeviceKind::Instrument, preset);
        let track = session.track_id(0).unwrap();
        let loaded =
            |session: &ProjectSession| preset::MosaicPreset::capture(session, track).unwrap();
        assert_eq!(loaded(&session).as_ref(), Some(&expected));
        session.undo(session.stamp()).unwrap();
        assert_eq!(loaded(&session), None);
        session.redo(session.stamp()).unwrap();
        assert_eq!(loaded(&session).as_ref(), Some(&expected));
    }
    // Nota sets the program as it stands (PresetService.cs:689-690), plays the zones it can and
    // counts the files it cannot read (MosaicProgram.cpp 163-233).
    let mut partial = file.clone();
    let program = format!(
        "mosaic 1\nfile {}/absent.wav\nfile {reference}\ngroup\nzone f=0 root=48\nzone root=60 f=1\n",
        reference.rsplit_once('/').unwrap().0
    );
    partial["MosaicProgram"] = program.into();
    #[cfg(unix)]
    {
        let mut device = file.clone();
        device["MosaicProgram"] = "mosaic 1\nfile /dev/zero\ngroup\nzone f=0 root=60\n".into();
        // The device is not read. It counts as a missing sample.
        let device = import(&device, temp.path()).unwrap();
        let device = &device.mosaic.as_ref().unwrap().0;
        assert!(device.samples.is_empty() && !device.is_complete());
    }
    let mut session = instrument(17);
    let partial = import(&partial, temp.path()).unwrap();
    apply(&mut session, DeviceKind::Instrument, &partial);
    let layout = session.mosaic_layout(session.track_id(0).unwrap()).unwrap();
    assert_eq!(layout.file_slots, [None, Some(0)]);
    assert_eq!(layout.zones.len(), 2);
    assert_eq!([layout.zones[1].file, layout.zones[1].root.into()], [1, 60]);

    std::fs::remove_file(&sample).unwrap();
    // LoadMosaicProgram (PresetService.cs:678-692) keeps a program whose samples are missing.
    let bare = import(&file, temp.path()).unwrap();
    let bare = &bare.mosaic.as_ref().unwrap().0;
    assert!(bare.samples.is_empty() && !bare.is_complete());
    assert!(bare.program.contains(&format!("file {reference}")));
}

#[test]
fn custom_devices_save_their_script_and_stay_off_until_approved() {
    let audio =
        "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});";
    let midi = "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});";
    let synth = "export default device({kind:'instrument',params:{level:percent(50)},voice:{process(){return [level,level];}}});";
    for (kind, source, label, builtin) in [
        (DeviceKind::Audio, audio, "builtin-effect", 28),
        (DeviceKind::Midi, midi, "builtin-midi-effect", 7),
        (DeviceKind::Instrument, synth, "builtin-instrument", 20),
    ] {
        let (temp, path) = settings();
        let mut session = custom(kind, source);
        let track = session.track_id(0).unwrap();
        let expected = preset::CustomPreset::capture(&session, track, kind, 0).unwrap();
        let (preset, file) = save(&mut session, kind, &path);
        assert_eq!(
            (&file["Type"], &file["BuiltinKind"]),
            (&json!(label), &json!(builtin))
        );
        assert_eq!(file["StateBase64"], STANDARD.encode(&expected.state));
        assert_eq!(file["CustomScripts"], json!(expected.scripts));
        assert_eq!(file["NamedParams"].as_object().unwrap().len(), 1);
        assert_eq!(
            file.get("CustomSamples"),
            (kind == DeviceKind::Instrument).then_some(&json!({}))
        );
        for preset in [&preset, &import(&file, temp.path()).unwrap()] {
            assert!(preset.load_patch().is_none());
            let mut other = custom(kind, &source.replace("50", "25"));
            let before = other.document().manifest().clone();
            apply(&mut other, kind, preset);
            let track = other.track_id(0).unwrap();
            let loaded = preset::CustomPreset::capture(&other, track, kind, 0).unwrap();
            assert_eq!(loaded, expected);
            other.undo(other.stamp()).unwrap();
            assert_eq!(*other.document().manifest(), before);
        }
        // Nota writes no script for a Custom audio effect (PresetService.cs:88-104). Its file
        // places a device that waits for a script (886-905).
        let mut bare = file.clone();
        bare["StateBase64"] = json!("");
        bare.as_object_mut().unwrap().remove("CustomScripts");
        let waiting = import(&bare, temp.path()).unwrap();
        let waiting = &waiting.custom.as_ref().unwrap().0;
        assert!(waiting.state.is_empty() && waiting.scripts.is_empty() && !waiting.is_complete());
    }
}

#[test]
fn state_presets_survive_trash_and_restore() {
    let text = band_text(&[(0, "Low", "Keep")]);
    let (_temp, path) = settings();
    let (_, file) = save(&mut effect(0, Some(&text)), DeviceKind::Audio, &path);
    let mut settings = Preferences::load(&path).unwrap();
    let identity = settings.presets[0].identity.clone();
    StorageAction::Trash(identity)
        .move_preset(&mut settings, &path)
        .unwrap();
    let identity = settings.preset_trash[0].identity.clone();
    StorageAction::Restore(identity)
        .move_preset(&mut settings, &path)
        .unwrap();
    let saved = Preferences::load(&path).unwrap().presets.pop().unwrap();
    let (directory, name, _) = saved.checked_preset_file(&path, false).unwrap();
    let restored: Value =
        serde_json::from_slice(&std::fs::read(directory.path().join(name)).unwrap()).unwrap();
    assert_eq!(restored, file);
}

#[test]
fn importing_a_file_stores_one_preset_and_a_damaged_file_changes_nothing() {
    let text = band_text(&[(0, "Low", "Keep")]);
    let (temp, path) = settings();
    let (_, file) = save(&mut effect(0, Some(&text)), DeviceKind::Audio, &path);
    let root = temp.path().canonicalize().unwrap().join("other");
    let open = || {
        let mut browser = super::super::BrowserState::default();
        browser.configure(Some(root.clone()));
        browser
    };
    let picked = temp.path().join("From Nota 日本語.notapreset");
    let write = |file: &Value| std::fs::write(&picked, file.to_string()).unwrap();
    write(&file);
    let mut browser = open();
    browser.import_preset(&picked).unwrap();
    let stored = open();
    assert_eq!(stored.preferences.presets.len(), 1);
    assert_eq!(stored.preferences.presets[0].name(), "合成 Preset");

    let damaged = |field: &str, value: Value| {
        let mut case = file.clone();
        case[field] = value;
        case
    };
    for case in [
        json!([]),
        damaged("Type", json!("plugin-effect")),
        damaged("BuiltinKind", json!(9000)),
    ] {
        write(&case);
        assert!(browser.import_preset(&picked).is_err(), "{case}");
        assert_eq!(browser.preferences.presets.len(), 1);
    }
    // Nota loads each of these (PresetService.cs:385-407, 448-462 and PresetModel.cs:13-122).
    for case in [
        damaged("BuiltinKind", json!(5)),
        damaged("NamedParams", json!(null)),
        damaged("NamedParams", json!({"No such control": 1})),
        damaged("DisplayName", json!("../outside")),
        damaged("FormatVersion", json!(2)),
        damaged("SamplerSource", json!({"Name": "Sample 1"})),
    ] {
        write(&case);
        let mut browser = super::super::BrowserState::default();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("other");
        browser.configure(Some(root.clone()));
        browser.import_preset(&picked).unwrap();
        // Neither the import nor its name reaches another folder.
        let folders: Vec<_> = std::fs::read_dir(temp.path()).unwrap().collect();
        assert_eq!((folders.len(), browser.preferences.presets.len()), (1, 1));
        let stored = std::fs::read_dir(root.join("browser/presets")).unwrap();
        assert_eq!(stored.count(), 1, "{case}");
    }
    // Nota drops control characters and cuts long labels when it loads band text.
    write(&damaged(
        "BandText",
        json!([{"Band":1,"Label":format!(" {}\u{1}", "あ".repeat(30))}]),
    ));
    browser.import_preset(&picked).unwrap();
    let patch = browser.preferences.presets[1].load_patch().unwrap();
    let label = "あ".repeat(23);
    assert_eq!(patch.effect_state(), band_text(&[(0, &label, "")]));
}

// Nota BrowserView.cs, lines 836 and 896: every row below a top folder is quieter.
#[test]
fn saved_presets_and_their_device_folders_use_secondary_ink() {
    let (_temp, path) = settings();
    let mut session = effect(0, Some(&band_text(&[(0, "Low", "")])));
    let (preset, _) = save(&mut session, DeviceKind::Audio, &path);
    let device = preset.device_label();
    let presets = [preset];
    let ctx = egui::Context::default();
    theme::install_offscreen(&ctx, false);
    let mut panel = PresetState::default();
    let mut draw = || {
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut rows = crate::browser::audition::rows::Rows::new(None);
                let target = crate::browser::BrowserTarget {
                    session: &session,
                    selected_track: session.track_id(0),
                    plugins: &[],
                    plugin_visibility: &Default::default(),
                    master_selected: false,
                    blocked: false,
                };
                panel.show(ui, &target, (&presets, &[]), false, &mut rows, |_| {});
            });
        })
    };
    draw();
    let output = draw();
    let secondary = theme::role_color("TextSecondary", egui::Color32::PLACEHOLDER);
    let quiet: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|paint| match &paint.shape {
            egui::Shape::Text(text) => Some(text),
            _ => None,
        })
        .map(|text| {
            let color = text.galley.job.sections[0].format.color;
            (
                text.galley.text(),
                text.override_text_color.unwrap_or(color) == secondary,
            )
        })
        .filter(|(text, _)| ["Audio Effects", &*device, "合成 Preset"].contains(text))
        .collect();
    for (name, expected) in [
        ("Audio Effects", false),
        (&*device, true),
        ("合成 Preset", true),
    ] {
        assert!(quiet.contains(&(name, expected)), "{name}: {quiet:?}");
        assert!(!quiet.contains(&(name, !expected)), "{name}: {quiet:?}");
    }
}
