// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ndms_effects::ParameterInfo;
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_midi_effects::MidiEffectKind;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{
    Command, DeviceKind, PreparedSampleTarget, ProjectSession, SampleInstrumentKind,
    preset::{FactoryPreset, PresetTarget, factory_catalog, state},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogRow {
    id: String,
    category: String,
    kind: DeviceKind,
    builtin_kind: i32,
    named_params: BTreeMap<String, f32>,
}

fn shipped_rows() -> impl Iterator<Item = CatalogRow> {
    include_str!("../src/device/preset/factory.jsonl")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| serde_json::from_str(line).unwrap())
}

#[test]
fn every_shipped_parameter_preset_is_listed_under_its_device() {
    // (group, built-in kind, count), from Nota ea4778c2 FactoryPresetCatalog and VoltPort.
    // Sample-bearing Mosaic rows are excluded. twin_factory.rs checks the notes and motion of
    // the Twin sequences.
    type PresetCount = (&'static str, i32, usize);
    let inventory: [(DeviceKind, &[PresetCount]); 3] = [
        (
            DeviceKind::Instrument,
            &[
                ("synth", 0, 25),
                ("sampler", 1, 30),
                ("physical", 2, 32),
                ("aurora", 5, 25),
                ("volt", 6, 74),
                ("bass", 7, 25),
                ("pendulum", 8, 28),
                ("operator", 9, 25),
                ("grain", 10, 50),
                ("flux", 11, 25),
                ("monolith", 13, 20),
                ("pentad", 14, 40),
                ("consort", 15, 28),
                ("keys", 16, 40),
                ("mosaic", 17, 1),
                ("twin", 18, 117),
            ],
        ),
        (
            DeviceKind::Midi,
            &[
                ("arp", 0, 30),
                ("chord", 1, 34),
                ("scale", 2, 35),
                ("notelength", 3, 32),
                ("velocity", 4, 32),
                ("random", 5, 32),
            ],
        ),
        (
            DeviceKind::Audio,
            &[
                ("eq", 0, 34),
                ("comp", 1, 31),
                ("reverb", 2, 30),
                ("delay", 3, 30),
                ("util", 4, 30),
                ("amp", 6, 31),
                ("autofilter", 7, 30),
                ("vintage", 8, 30),
                ("autopan", 9, 31),
                ("autoshift", 10, 34),
                ("beatrepeat", 11, 31),
                ("crush", 12, 33),
                ("dyneq", 13, 33),
                ("ceiling", 14, 32),
                ("strata", 15, 6),
                ("eq3", 16, 30),
                ("forge", 17, 32),
                ("autogain", 18, 30),
                ("shutter", 19, 45),
                ("chamber", 20, 22),
                ("prism", 21, 12),
                ("lens", 22, 32),
                ("flanger", 23, 31),
                ("phaser", 24, 35),
                ("chorus", 25, 34),
                ("vocoder", 26, 7),
                ("color", 27, 6),
                ("fusion", 29, 18),
                ("shifter", 30, 6),
            ],
        ),
    ];
    let catalog = factory_catalog();
    let by_id: BTreeMap<_, _> = catalog.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut seen = BTreeSet::new();
    let mut counts = BTreeMap::new();
    for row in shipped_rows() {
        let preset = by_id
            .get(row.id.as_str())
            .unwrap_or_else(|| panic!("missing {}", row.id));
        assert_eq!(
            (preset.kind, preset.builtin_kind, &preset.category),
            (row.kind, row.builtin_kind, &row.category),
            "{}",
            row.id
        );
        assert!(preset.patch(false).is_some(), "{}", row.id);
        let names: BTreeSet<_> = control_table(&row).into_iter().map(|p| p.name).collect();
        for name in row.named_params.keys() {
            assert!(
                names.contains(name),
                "{} has no control named {name}",
                row.id
            );
        }
        assert!(seen.insert(row.id), "duplicate shipped ID");
        let group = preset.id.split_once('/').unwrap().0;
        *counts.entry(group).or_insert(0) += 1;
    }
    assert_eq!(seen.len(), catalog.len());
    for (family, devices) in inventory {
        for &(group, kind, count) in devices {
            assert_eq!(counts.remove(group), Some(count), "{group}");
            assert!(
                catalog
                    .iter()
                    .filter(|row| row.id.split_once('/').unwrap().0 == group)
                    .all(|row| row.kind == family && row.builtin_kind == kind),
                "{group}"
            );
        }
    }
    assert!(counts.is_empty(), "{counts:?}");
}

struct Control {
    name: String,
    min: f32,
    max: f32,
    default: f32,
    editable: bool,
    comparable: bool,
}

fn control_table(row: &CatalogRow) -> Vec<Control> {
    match row.kind {
        DeviceKind::Instrument => ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == row.builtin_kind)
            .unwrap()
            .parameters
            .iter()
            .map(|p| Control {
                name: p.id.into(),
                min: 0.,
                max: 1.,
                default: p.default,
                editable: p.id != "view",
                comparable: p.id != "view",
            })
            .collect(),
        DeviceKind::Midi => {
            let kind = MidiEffectKind::ALL[row.builtin_kind as usize];
            (0..kind.param_count())
                .map(|i| {
                    let p = kind.param(i).unwrap();
                    let editable = !matches!(p.name.as_ref(), "View" | "Learn");
                    Control {
                        name: p.name.into_owned(),
                        min: p.min,
                        max: p.max,
                        default: p.default,
                        editable,
                        comparable: editable,
                    }
                })
                .collect()
        }
        DeviceKind::Audio => ndms_effects::builtin_parameters(row.builtin_kind as u32)
            .unwrap()
            .iter()
            .map(|p| {
                let editable =
                    p.flags & (ParameterInfo::EDITOR_VIEW | ParameterInfo::NO_PRESET) == 0;
                Control {
                    name: p.name.into(),
                    min: p.minimum,
                    max: p.maximum,
                    default: p.default,
                    editable,
                    comparable: editable && p.flags & ParameterInfo::DISPLAY_STATE == 0,
                }
            })
            .collect(),
    }
}

fn device<'a>(doc: &'a ProjectDocument, preset: &FactoryPreset) -> &'a Value {
    let track = &doc.manifest()["tracks"][0];
    match preset.kind {
        DeviceKind::Instrument => &track["instrument"],
        DeviceKind::Midi => &track["midiEffects"][0],
        DeviceKind::Audio => &track["devices"][0],
    }
}

fn values(doc: &ProjectDocument, preset: &FactoryPreset, controls: &[Control]) -> Vec<f32> {
    let device = device(doc, preset);
    match preset.kind {
        DeviceKind::Instrument => ndms_instruments::read_parameter_values(doc, device).unwrap(),
        DeviceKind::Midi => ndms_midi_effects::parameter_values(device).unwrap(),
        DeviceKind::Audio => controls
            .iter()
            .enumerate()
            .map(|(index, p)| {
                device["params"][index]
                    .as_f64()
                    .map(|v| v as f32)
                    .unwrap_or(p.default)
            })
            .collect(),
    }
}

fn render(doc: &ProjectDocument, id: &str) -> [[f32; 2]; 128] {
    let mut played = [[f32::NAN; 2]; 128];
    assert!(
        Renderer::render_audition(doc, 48_000, &mut played, || false)
            .unwrap_or_else(|e| panic!("{id}: {e}")),
        "{id}"
    );
    played
}

fn expected_value(row: &CatalogRow, control: &Control, before: f32) -> f32 {
    if !control.editable {
        return before;
    }
    let named = &row.named_params;
    let fallback = match (row.kind, row.builtin_kind, control.name.as_str()) {
        (DeviceKind::Audio, 22, "Graph") => named.get("View").copied(),
        (DeviceKind::Audio, 16, "Range") => Some(0.),
        (DeviceKind::Instrument, 1, "start" | "end" | "loopstart" | "loopend") => Some(before),
        (DeviceKind::Instrument, 1, "fattack" | "fdecay" | "fsustain" | "frelease")
            if !["fattack", "fdecay", "fsustain", "frelease"]
                .iter()
                .any(|key| named.contains_key(*key)) =>
        {
            named.get(&control.name[1..]).copied()
        }
        _ => None,
    };
    named
        .get(&control.name)
        .copied()
        .or(fallback)
        .unwrap_or(control.default)
        .clamp(control.min, control.max)
}

#[test]
fn explicit_init_clears_only_the_preset_tag_through_history_and_reopen() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": [{"builtinKind": 4, "bypassed": true}]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let preset = factory_catalog()
        .iter()
        .find(|p| p.id == "util/Init")
        .unwrap();
    let apply = |tag| Command::ApplyDevicePreset {
        target: PresetTarget::InPlace { track, index: 0 },
        patch: preset.patch(true).unwrap(),
        tag,
    };
    for (id, name) in [("", "User preset"), ("legacy", "")] {
        session
            .apply(session.stamp(), &[apply(Some((id.into(), name.into())))])
            .unwrap();
        session.apply(session.stamp(), &[apply(None)]).unwrap();
        let tag = &device(session.document(), preset)["preset"];
        assert_eq!(tag["id"], id);
        assert_eq!(tag["name"], name);
    }
    let tagged = device(session.document(), preset).clone();
    let mut reset = tagged.clone();
    reset.as_object_mut().unwrap().remove("preset");
    session
        .apply(session.stamp(), &[apply(Some(Default::default()))])
        .unwrap();
    assert_eq!(device(session.document(), preset), &reset);
    session.undo(session.stamp()).unwrap();
    assert_eq!(device(session.document(), preset), &tagged);
    session.redo(session.stamp()).unwrap();
    assert_eq!(device(session.document(), preset), &reset);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("init.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    assert_eq!(
        device(&ProjectDocument::open(&path).unwrap(), preset),
        &reset
    );
}

#[test]
fn shutter_presets_survive_recall_edits_history_and_reopen() {
    let rows: Vec<_> = shipped_rows()
        .filter(|row| row.kind == DeviceKind::Audio && row.builtin_kind == 19)
        .collect();
    assert_eq!(rows.len(), 45);
    assert_eq!(
        rows.iter().filter(|row| row.category == "Pattern").count(),
        15
    );
    for preset in factory_catalog()
        .iter()
        .filter(|p| p.kind == DeviceKind::Audio && p.builtin_kind == 19)
    {
        assert_eq!(
            preset.patch(true).unwrap().values[27],
            None,
            "{}",
            preset.id
        );
    }
    verify_recall(rows.into_iter());
}

#[test]
#[ignore = "opens and renders every preset bundle"]
fn shipped_parameter_presets_recall_in_session_and_survive_edits_and_reopen() {
    verify_recall(shipped_rows());
}

#[test]
fn reverb_and_chamber_presets_survive_edit_history_and_reopen() {
    verify_recall(
        shipped_rows()
            .filter(|row| row.kind == DeviceKind::Audio && matches!(row.builtin_kind, 2 | 20)),
    );
}

#[test]
#[ignore = "opens and renders every Grain and Pendulum preset bundle"]
fn grain_and_pendulum_presets_survive_edit_history_and_reopen() {
    verify_recall(
        shipped_rows()
            .filter(|row| row.kind == DeviceKind::Instrument && matches!(row.builtin_kind, 8 | 10)),
    );
}

fn verify_recall(rows: impl Iterator<Item = CatalogRow>) {
    let folder = tempfile::tempdir().unwrap();
    let audio = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4096)
                .map(|i| [((i % 32) as f32 - 16.) / 32.; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let by_id: BTreeMap<_, _> = factory_catalog()
        .iter()
        .map(|p| (p.id.as_str(), p))
        .collect();
    for (case, row) in rows.enumerate() {
        let preset = by_id[row.id.as_str()];
        let controls = control_table(&row);
        let mut target = json!({
            "type":1, "name":"Target", "instrument":{"kind":0}, "midiClips":[{
                "startBeat":0, "lengthBeats":1,
                "notes":[{"pitch":48,"start":0,"length":1,"velocity":0.8}]
            }]
        });
        let builtin = preset.builtin_kind;
        match preset.kind {
            DeviceKind::Instrument => target["instrument"] = json!({"kind":builtin}),
            DeviceKind::Midi => target["midiEffects"] = json!([{"kind":builtin}]),
            DeviceKind::Audio => {
                let defaults: Vec<_> = controls.iter().map(|p| p.default).collect();
                target["devices"] =
                    json!([{"type":"builtin","builtinKind":builtin,"params":defaults}]);
            }
        }
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[target, {"type":0,"name":"Unrelated track"}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let device_id = session.device_id(track, preset.kind, 0).unwrap();
        let sample_kind = match (preset.kind, builtin) {
            (DeviceKind::Instrument, 1) => Some(SampleInstrumentKind::Sampler),
            (DeviceKind::Instrument, 10) => Some(SampleInstrumentKind::Grain),
            _ => None,
        };
        if let Some(kind) = sample_kind {
            session
                .assign_prepared_sample(
                    session.stamp(),
                    PreparedSampleTarget::Instrument { track, kind },
                    audio.clone(),
                    48,
                    "Sample 1",
                )
                .unwrap_or_else(|e| panic!("{}: {e}", row.id));
        }
        let before = values(session.document(), preset, &controls);
        assert_eq!(before.len(), controls.len(), "{}", row.id);
        let expected: Vec<_> = controls
            .iter()
            .zip(&before)
            .map(|(control, &before)| expected_value(&row, control, before))
            .collect();
        let original = session.document().manifest().clone();
        let tag =
            |session: &ProjectSession| state(session, session.track_id(0).unwrap(), preset.kind, 0);
        let assert_recalled = |session: &ProjectSession| {
            let current = tag(session);
            assert_eq!(
                (current.id.as_str(), current.name.as_str(), current.modified),
                (row.id.as_str(), preset.name(), false),
                "{}",
                row.id
            );
            let actual = values(session.document(), preset, &controls);
            for ((&actual, &expected), control) in actual.iter().zip(&expected).zip(&controls) {
                assert_eq!(actual, expected, "{} {}", row.id, control.name);
            }
            assert_eq!(actual.len(), expected.len(), "{}", row.id);
            assert_eq!(
                session.document().manifest()["tracks"][0]["midiClips"],
                original["tracks"][0]["midiClips"],
                "{}",
                row.id
            );
            assert_eq!(
                session.document().manifest()["tracks"][1],
                original["tracks"][1],
                "{}",
                row.id
            );
        };
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: preset.patch(true).unwrap(),
                    tag: Some((preset.id.clone(), preset.name().into())),
                }],
            )
            .unwrap_or_else(|e| panic!("{}: {e}", row.id));
        assert_eq!(session.device_id(track, preset.kind, 0), Some(device_id));
        assert_recalled(&session);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original, "{}", row.id);
        session.redo(session.stamp()).unwrap();
        assert_recalled(&session);

        let index = controls
            .iter()
            .position(|p| {
                p.comparable
                    && p.max > p.min
                    && !matches!(p.name.as_str(), "start" | "end" | "loopstart" | "loopend")
            })
            .unwrap();
        let p = &controls[index];
        let edited = if expected[index] == p.min {
            p.max
        } else {
            p.min
        };
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device: device_id,
                    index,
                    value: f64::from(edited),
                }],
            )
            .unwrap_or_else(|e| panic!("{} {}: {e}", row.id, p.name));
        assert_eq!(
            values(session.document(), preset, &controls)[index],
            edited,
            "{}",
            row.id
        );
        assert!(tag(&session).modified, "{} {}", row.id, p.name);
        session.undo(session.stamp()).unwrap();
        assert_recalled(&session);
        session.redo(session.stamp()).unwrap();
        assert!(tag(&session).modified, "{}", row.id);
        session.undo(session.stamp()).unwrap();

        let bundle = folder.path().join(format!("{case}.nota"));
        ndms_storage::save_as(session.document(), &bundle)
            .unwrap_or_else(|e| panic!("{}: {e}", row.id));
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        assert_recalled(&reopened);
        if let Some(kind) = sample_kind {
            let info = |session: &ProjectSession| {
                session
                    .sample_instrument_info(session.track_id(0).unwrap(), kind)
                    .unwrap()
                    .unwrap()
            };
            assert_eq!(info(&reopened), info(&session), "{}", row.id);
            let source = device(reopened.document(), preset)["sampler"]["sample"]
                .as_str()
                .unwrap();
            let path = reopened.document().resolve_sample(source).unwrap();
            let expected_audio = if let Some(source) = preset.grain_source {
                let (asset, root) = source.prepare().unwrap();
                assert_eq!(info(&reopened).root, root, "{}", row.id);
                assert_eq!(
                    ndms_session::preset::GrainSource::from_sampler(
                        &device(reopened.document(), preset)["sampler"]
                    ),
                    Some(source),
                    "{}",
                    row.id
                );
                asset
            } else {
                audio.clone()
            };
            assert!(
                Audio::read_with_channels(&path).unwrap().0.frames == expected_audio.audio().frames,
                "unexpected saved sample for {}",
                row.id
            );
        }
        let played = render(reopened.document(), &row.id);
        assert!(
            played.iter().flatten().all(|sample| sample.is_finite()),
            "{}",
            row.id
        );
        assert_recalled(&reopened);
    }
}

#[test]
fn auto_shift_factory_presets_survive_edit_history_and_reopen() {
    let rows = shipped_rows()
        .filter(|row| row.kind == DeviceKind::Audio && row.builtin_kind == 10)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 34);
    verify_recall(rows.into_iter());
}
