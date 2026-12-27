// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ndms_project::{ProjectDocument, ProjectError};
use serde_json::{Value, json};

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("ndms-project-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
    }

    fn bundle(&self, name: &str, manifest: Value) -> PathBuf {
        let path = self.0.join(format!("{name}.nota"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("project.json"), manifest.to_string()).unwrap();
        path
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                files.insert(relative, None);
                visit(root, &path, files);
            } else {
                files.insert(relative, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn opens_the_reference_bundle_without_changing_it() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let before = snapshot(&path);
    let document = ProjectDocument::open(&path).unwrap();
    let manifest = document.manifest();
    assert_eq!(document.original_version(), 39);
    assert_eq!(manifest["transport"]["bpm"], 120);
    assert_eq!(manifest["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["tracks"][0]["volume"], 0.5);
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());
    let sample = manifest["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    assert_eq!(
        document.resolve_sample(sample).unwrap(),
        path.join(sample).canonicalize().unwrap()
    );
    assert_eq!(before, snapshot(&path));
}

#[test]
fn accepts_all_supported_versions_and_missing_version_matches_v1() {
    let temp = TestDirectory::new();
    let absent = temp.bundle("absent", json!({ "futureOption": [7, { "data": true }] }));
    let absent_document = ProjectDocument::open(&absent).unwrap();
    assert_eq!(absent_document.original_version(), 1);
    for version in 1..=39 {
        let path = temp.bundle(
            &format!("v{version}"),
            json!({
                "formatVersion": version,
                "futureOption": [7, { "data": true }]
            }),
        );
        let document = ProjectDocument::open(&path).unwrap();
        assert_eq!(document.original_version(), version);
        assert_eq!(document.manifest()["formatVersion"], 39);
        assert_eq!(
            document.manifest()["transport"]["bpm"].as_f64(),
            Some(120.0)
        );
        assert_eq!(document.manifest()["tracks"], json!([]));
        assert_eq!(
            document.manifest()["futureOption"],
            json!([7, { "data": true }])
        );
        if version == 1 {
            assert_eq!(absent_document.manifest(), document.manifest());
        }
    }
}

#[test]
fn v5_warped_clip_keeps_its_sample_and_legacy_fields() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "uniform-warp",
        json!({
            "formatVersion": 5,
            "transport": { "bpm": 104 },
            "tracks": [{
                "type": 0,
                "audioClips": [{
                    "sample": "samples/impulse.wav", "startBeat": 4,
                    "pitchSemitones": -3, "warpEnabled": 1, "warpMode": 3, "warpBeats": 2
                }]
            }]
        }),
    );
    let samples = path.join("samples");
    fs::create_dir(&samples).unwrap();
    let sample = samples.join("impulse.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, -0.5], [0.0, 0.0]],
    }
    .write_wav(&sample)
    .unwrap();
    let before = snapshot(&path);

    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.original_version(), 5);
    let clip = &document.manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["active"], true);
    assert_eq!(clip["pitchSemitones"], -3);
    assert_eq!(clip["warpEnabled"], 1);
    assert_eq!(clip["warpMode"], 3);
    assert_eq!(clip["warpBeats"], 2);
    assert!(clip.get("warpMarkers").is_none());
    assert_eq!(
        document
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap(),
        sample.canonicalize().unwrap()
    );
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());
    assert_eq!(snapshot(&path), before);
}

#[test]
fn v20_supplies_legacy_balance_only_if_mixer_is_missing() {
    let temp = TestDirectory::new();
    let path = temp.bundle("implicit", json!({ "formatVersion": 20 }));
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        document.manifest()["mixer"],
        json!({ "panLaw": "balance", "panLawLegacy": true })
    );

    let mixer = json!({ "panLaw": "stereo", "panLawLegacy": false, "other": [1] });
    let path = temp.bundle("explicit", json!({ "formatVersion": 20, "mixer": mixer }));
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.manifest()["mixer"], mixer);
}

#[test]
fn v33_preserves_arrival_and_departure_at_same_beat() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "step",
        json!({
            "formatVersion": 33,
            "transport": { "bpm": 120 },
            "master": { "automation": [{ "target": 5, "points": [] }], "extension": 3 },
            "tempoPoints": [{ "beat": 0, "bpm": 100 }, { "beat": 4, "bpm": 140 }]
        }),
    );
    let document = ProjectDocument::open(&path).unwrap();
    let manifest = document.manifest();
    assert_eq!(manifest["transport"]["bpm"].as_f64(), Some(100.0));
    assert_eq!(manifest["master"]["extension"], 3);
    assert_eq!(manifest["master"]["automation"][0]["target"], 5);
    let lane = &manifest["master"]["automation"][1];
    assert_eq!(lane["deviceIndex"], -1);
    assert_eq!(lane["paramIndex"], -1);
    assert_eq!(lane["target"], 6);
    let points = lane["points"].as_array().unwrap();
    let pairs: Vec<_> = points
        .iter()
        .map(|point| {
            (
                point["beat"].as_f64().unwrap(),
                point["value"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(pairs, [(0.0, 100.0), (4.0, 100.0), (4.0, 140.0)]);
    assert!(manifest.get("tempoPoints").is_none());
}

#[test]
fn v33_retains_unknown_tempo_point_data_and_reports_clamping() {
    let temp = TestDirectory::new();
    let path = temp.bundle("curves", json!({
        "formatVersion": 33,
        "transport": { "bpm": 120 },
        "tempoPoints": [
            { "beat": 0, "bpm": 400, "shape": 2, "x1": 0.25, "x2": 0.75, "future": { "value": true } },
            { "beat": 16, "bpm": 10, "incomingBpm": 80 }
        ]
    }));
    let document = ProjectDocument::open(&path).unwrap();
    let manifest = document.manifest();
    assert_eq!(manifest["tempoPoints"][0]["future"]["value"], true);
    assert_eq!(manifest["tempoClamped"], true);
    assert_eq!(manifest["transport"]["bpm"].as_f64(), Some(300.0));
    let points = manifest["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert!(points.len() > 3);
    assert!(
        points
            .iter()
            .any(|point| point["curve"].as_f64().unwrap().abs() > 0.00001)
    );
    assert_eq!(points[points.len() - 2]["beat"].as_f64(), Some(16.0));
    assert_eq!(points[points.len() - 2]["value"].as_f64(), Some(80.0));
    assert_eq!(points.last().unwrap()["value"].as_f64(), Some(20.0));
    assert!(
        document
            .warnings()
            .iter()
            .any(|warning| warning.contains("limited"))
    );
}

#[test]
fn v33_tempo_with_null_master_survives_manifest_round_trip() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "null-master",
        json!({
            "formatVersion": 33,
            "transport": { "bpm": 97, "timeSigNumerator": 7, "timeSigDenominator": 8 },
            "master": null,
            "tempoPoints": [
                { "beat": 0, "bpm": 100, "shape": 1 },
                { "beat": 4, "bpm": 140, "incomingBpm": 120 }
            ],
            "extraProbe": { "keep": true }
        }),
    );
    let before = snapshot(&path);
    let document = ProjectDocument::open(&path).unwrap();
    let manifest = document.manifest();
    assert_eq!(document.original_version(), 33);
    assert_eq!(manifest["transport"]["bpm"].as_f64(), Some(100.0));
    assert_eq!(manifest["transport"]["timeSigNumerator"], 7);
    assert_eq!(manifest["transport"]["timeSigDenominator"], 8);
    assert_eq!(manifest["extraProbe"], json!({ "keep": true }));
    assert!(manifest.get("tempoPoints").is_none());
    let lane = &manifest["master"]["automation"][0];
    assert_eq!(lane["target"], 6);
    let points: Vec<_> = lane["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            (
                point["beat"].as_f64().unwrap(),
                point["value"].as_f64().unwrap(),
                point["curve"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        points,
        [(0.0, 100.0, 0.0), (4.0, 120.0, 0.0), (4.0, 140.0, 0.0)]
    );
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());

    let copy = temp.bundle("migrated", manifest.clone());
    let reopened = ProjectDocument::open(&copy).unwrap();
    assert_eq!(reopened.original_version(), 39);
    assert_eq!(reopened.manifest(), manifest);
    assert_eq!(snapshot(&path), before);
}

#[test]
fn malformed_v33_tempo_leaves_base_tempo_and_legacy_payload() {
    let temp = TestDirectory::new();
    let tempo = json!([{ "beat": 4, "bpm": 140, "unknown": "keep" }]);
    let path = temp.bundle(
        "invalid-tempo",
        json!({
            "formatVersion": 33, "transport": { "bpm": 97 }, "tempoPoints": tempo
        }),
    );
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.manifest()["transport"]["bpm"], 97);
    assert_eq!(document.manifest()["tempoPoints"], tempo);
    assert!(document.manifest().get("master").is_none());
    assert!(
        document
            .warnings()
            .iter()
            .any(|warning| warning.contains("Invalid legacy tempoPoints"))
    );
}

#[test]
fn sections_sidecar_and_unknown_metadata_are_available_without_rewriting() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "sections",
        json!({
            "formatVersion": 23,
            "extraProbe": { "nested": { "value": 7 } },
            "tracks": [{ "ext": { "audio": [{ "sample": "opaque metadata" }] } }],
        }),
    );
    fs::write(
        path.join("sections.json"),
        r#"[{"Start":4,"Length":8,"Name":"Intro","extra":{"label":"keep"}}]"#,
    )
    .unwrap();
    let before = snapshot(&path);
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        document.manifest()["sections"],
        json!([
            { "start": 4, "length": 8, "name": "Intro", "extra": { "label": "keep" } }
        ])
    );
    assert_eq!(document.manifest()["extraProbe"]["nested"]["value"], 7);
    assert_eq!(
        document.manifest()["tracks"][0]["ext"]["audio"][0]["sample"],
        "opaque metadata"
    );
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());
    assert_eq!(before, snapshot(&path));
    let mut manifest = document.manifest().clone();
    manifest["sections"] = json!([]);
    assert_eq!(
        document.with_manifest(manifest).unwrap().manifest()["sections"],
        json!([])
    );
}

#[test]
fn sections_already_in_manifest_take_precedence() {
    let temp = TestDirectory::new();
    let path = temp.bundle("inline-sections", json!({ "sections": [] }));
    fs::write(path.join("sections.json"), b"corrupt").unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.manifest()["sections"], json!([]));
    assert!(document.warnings().is_empty());
}

#[test]
fn missing_sample_is_listed_with_its_manifest_location() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "missing",
        json!({
            "tracks": [{ "audioClips": [{ "sample": "samples/absent.wav" }] }]
        }),
    );
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.warnings().len(), 1);
    let warning = &document.warnings()[0];
    assert!(warning.contains("tracks[0].audioClips[0].sample"));
    assert!(warning.contains("samples/absent.wav"));
    assert!(matches!(
        document.resolve_sample("samples/absent.wav"),
        Err(ProjectError::MissingSample(_))
    ));
}

#[test]
fn external_roots_are_explicit_and_absolute_references_remain_scoped() {
    let temp = TestDirectory::new();
    let search = temp.0.join("external");
    fs::create_dir_all(search.join("samples")).unwrap();
    let sample = search.join("samples/offline.wav");
    fs::write(&sample, b"sample").unwrap();
    let outside = temp.0.join("outside.wav");
    fs::write(&outside, b"outside").unwrap();

    let path = temp.bundle("explicit-root", json!({
        "tracks": [{ "audioClips": [{ "sample": "samples/offline.wav" }, { "sample": sample }] }]
    }));
    let closed = ProjectDocument::open(&path).unwrap();
    assert_eq!(closed.warnings().len(), 2);
    let canonical_root = search.canonicalize().unwrap();
    let allowed = ProjectDocument::open_with_roots(&path, &[search]).unwrap();
    assert!(allowed.warnings().is_empty());
    assert!(allowed.asset_roots().eq([canonical_root.as_path()]));
    let expected = sample.canonicalize().unwrap();
    assert_eq!(
        allowed.resolve_sample("samples\\offline.wav").unwrap(),
        expected
    );
    assert_eq!(
        allowed.resolve_sample(sample.to_str().unwrap()).unwrap(),
        expected
    );
    assert_eq!(
        allowed.resolve_sample(expected.to_str().unwrap()).unwrap(),
        expected
    );
    assert!(matches!(
        allowed.resolve_sample(outside.to_str().unwrap()),
        Err(ProjectError::UnsafeReference(_))
    ));
    assert!(matches!(
        allowed.resolve_sample("../outside.wav"),
        Err(ProjectError::UnsafeReference(_))
    ));
    assert!(matches!(
        allowed.resolve_sample("samples\\..\\..\\outside.wav"),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[cfg(unix)]
#[test]
fn escaping_and_cyclic_links_are_rejected_before_accepting_samples() {
    use std::os::unix::fs::symlink;

    let temp = TestDirectory::new();
    let path = temp.bundle(
        "links",
        json!({
            "tracks": [{ "audioClips": [{ "sample": "samples/away.wav" }] }]
        }),
    );
    let samples = path.join("samples");
    fs::create_dir(&samples).unwrap();
    let outside = temp.0.join("outside.wav");
    fs::write(&outside, b"outside").unwrap();
    symlink("../../outside.wav", samples.join("away.wav")).unwrap();
    symlink(&temp.0, samples.join("away-dir")).unwrap();
    symlink("cycle.wav", samples.join("cycle.wav")).unwrap();
    fs::write(samples.join("local.wav"), b"valid sample").unwrap();
    symlink("local.wav", samples.join("local-link.wav")).unwrap();
    fs::create_dir(samples.join("sub")).unwrap();
    symlink("../local.wav", samples.join("sub/parent-link.wav")).unwrap();
    symlink("away-dir/../outside.wav", samples.join("tricky.wav")).unwrap();

    let document = ProjectDocument::open(&path).unwrap();
    assert!(document.warnings()[0].contains("permitted directory"));
    for link in [
        "away.wav",
        "away-dir/outside.wav",
        "cycle.wav",
        "tricky.wav",
    ] {
        assert!(matches!(
            document.resolve_sample(&format!("samples/{link}")),
            Err(ProjectError::UnsafeReference(_))
        ));
    }
    let local = samples.join("local.wav").canonicalize().unwrap();
    assert_eq!(
        document.resolve_sample("samples/local-link.wav").unwrap(),
        local
    );
    assert_eq!(
        document
            .resolve_sample("samples/sub/parent-link.wav")
            .unwrap(),
        local
    );
    assert_eq!(fs::read(&outside).unwrap(), b"outside");
}

#[cfg(unix)]
#[test]
fn manifest_and_legacy_sections_use_the_same_bundle_boundary() {
    use std::os::unix::fs::symlink;

    let temp = TestDirectory::new();
    let path = temp.bundle("sections-link", json!({}));
    let outside = temp.0.join("sections.json");
    fs::write(&outside, br#"[{"name":"outside"}]"#).unwrap();
    symlink(&outside, path.join("sections.json")).unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    assert!(document.manifest().get("sections").is_none());
    assert!(document.warnings()[0].contains("sections.json"));
    assert!(document.warnings()[0].contains("permitted directory"));

    fs::remove_file(path.join("project.json")).unwrap();
    symlink(&outside, path.join("project.json")).unwrap();
    assert!(matches!(
        ProjectDocument::open(&path),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[test]
fn rejected_imports_leave_the_current_document_and_its_source_intact() {
    let temp = TestDirectory::new();
    let good = temp.bundle(
        "current",
        json!({
            "formatVersion": 39, "uid": "session-current", "tracks": [{ "volume": 0.5 }]
        }),
    );
    let future = temp.bundle("future", json!({ "formatVersion": 40 }));
    let corrupt = temp.bundle("corrupt", json!({}));
    fs::write(corrupt.join("project.json"), b"{\"tracks\":[").unwrap();
    let bad_version = temp.bundle("bad-version", json!({ "formatVersion": "39" }));
    let bad_schema = temp.bundle(
        "bad-schema",
        json!({ "tracks": [{ "audioClips": [{}], "volume": "loud" }] }),
    );
    let checkpoint = snapshot(&good);
    let mut document = ProjectDocument::open(&good).unwrap();
    let edited = document
        .with_manifest(json!({
            "formatVersion": 39, "uid": "session-current", "tracks": [{ "volume": 0.2 }]
        }))
        .unwrap();
    let history = [document.clone(), edited.clone()];
    let before = document.manifest().clone();
    for path in [&future, &corrupt, &bad_version, &bad_schema] {
        let result = ProjectDocument::open(path);
        assert!(result.is_err());
        if let Ok(project) = result {
            document = project;
        }
        assert_eq!(document.manifest(), &before);
    }
    assert!(matches!(
        ProjectDocument::open(&future),
        Err(ProjectError::UnsupportedVersion(40))
    ));
    assert!(matches!(
        ProjectDocument::open(&corrupt),
        Err(ProjectError::Json { .. })
    ));
    assert_eq!(history[0].manifest(), &before);
    assert_eq!(history[1].manifest()["tracks"][0]["volume"], 0.2);
    assert_eq!(checkpoint, snapshot(&good));
}

#[test]
fn restores_legacy_defaults_and_keeps_persisted_track_references() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "legacy-audio",
        json!({
            "formatVersion": 16,
            "tracks": [{
                "audioClips": [{ "sample": "legacy.wav" }],
                "midiClips": [{ "notes": [] }]
            }]
        }),
    );
    fs::write(path.join("legacy.wav"), b"old asset").unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        document.manifest()["tracks"][0]["audioClips"][0]["active"],
        true
    );
    assert_eq!(
        document.manifest()["tracks"][0]["midiClips"][0]["active"],
        true
    );
    assert!(document.resolve_sample("legacy.wav").is_ok());

    let path = temp.bundle("legacy-routes", json!({
        "formatVersion": 24,
        "tracks": [
            { "type": 3 },
            { "groupId": 0, "midiFrom": 0, "recordInput": 2, "devices": [{ "sidechainSource": 0 }] }
        ]
    }));
    let document = ProjectDocument::open(&path).unwrap();
    let track = &document.manifest()["tracks"][1];
    assert_eq!(track["groupId"], 0);
    assert_eq!(track["midiFrom"], 0);
    assert_eq!(track["recordInput"], 2);
    assert_eq!(track["devices"][0]["sidechainSource"], 0);
}

#[test]
fn v38_embedded_scripts_are_unapproved_and_adsr_defaults_to_linear() {
    let temp = TestDirectory::new();
    let path = temp.bundle(
        "legacy-scripts",
        json!({
            "formatVersion": 38,
            "tracks": [{ "audioClips": [{ "sample": "clip.wav", "adsr": {
                "attack": 0.25, "sustain": 0.5, "release": 0.5, "extension": [9]
            } }] }],
            "scripting": { "items": [{
                "file": "scripting/script.js", "name": "Fixture", "futureParameter": { "v": true }
            }] }
        }),
    );
    fs::write(path.join("clip.wav"), b"asset").unwrap();
    fs::create_dir(path.join("scripting")).unwrap();
    fs::write(
        path.join("scripting/script.js"),
        b"throw new Error('do not execute')",
    )
    .unwrap();

    let document = ProjectDocument::open(&path).unwrap();
    let adsr = &document.manifest()["tracks"][0]["audioClips"][0]["adsr"];
    for key in ["attackCurve", "decayCurve", "releaseCurve"] {
        assert_eq!(adsr[key].as_f64(), Some(0.0));
    }
    assert_eq!(adsr["extension"], json!([9]));
    assert_eq!(
        document.manifest()["scripting"]["items"][0]["futureParameter"]["v"],
        true
    );
    assert!(
        document
            .warnings()
            .iter()
            .any(|warning| warning.contains("scripting.items[0]")
                && warning.contains("unapproved script"))
    );
    assert_eq!(document.warnings().len(), 1, "{:?}", document.warnings());
}

#[test]
fn unsaved_projects_have_no_ambient_asset_root_and_edits_are_validated() {
    let document = ProjectDocument::new();
    assert_eq!(document.original_version(), 39);
    assert!(document.root().as_os_str().is_empty());
    assert!(document.warnings().is_empty());
    assert_eq!(document.manifest()["tracks"], json!([]));
    assert!(matches!(
        document.resolve_sample("Cargo.toml"),
        Err(ProjectError::MissingSample(_))
    ));
    assert!(
        document
            .with_manifest(json!({ "formatVersion": 39, "tracks": "malformed" }))
            .is_err()
    );

    let candidate = json!({
        "formatVersion": 39,
        "tracks": [{ "audioClips": [{ "sample": "absent.wav" }], "extension": { "data": [3] } }]
    });
    let edited = document.with_manifest(candidate).unwrap();
    assert_eq!(
        edited.manifest()["tracks"][0]["extension"]["data"],
        json!([3])
    );
    assert_eq!(edited.warnings().len(), 1);
    assert!(document.warnings().is_empty());
    assert_eq!(document.manifest()["tracks"], json!([]));
}

#[test]
#[ignore = "Measures acceptance budgets on the local filesystem in a release build"]
fn one_mib_parse_and_missing_asset_scan() {
    use std::time::{Duration, Instant};

    const TARGET_BYTES: usize = 1024 * 1024;
    const CLIPS: usize = 6_000;
    let temp = TestDirectory::new();
    let clips: Vec<_> = (0..CLIPS)
        .map(|index| {
            json!({
                "sample": format!("samples/absent-{index}.wav"),
                "startBeat": index * 4,
                "sourceOffsetFrames": 0,
                "lengthFrames": 48_000,
                "gain": 1,
                "active": true,
            })
        })
        .collect();
    let path = temp.bundle(
        "large",
        json!({
            "formatVersion": 39, "tracks": [{ "audioClips": clips }], "metadata": ""
        }),
    );
    fs::create_dir(path.join("samples")).unwrap();
    let project = path.join("project.json");
    let mut content = fs::read_to_string(&project).unwrap();
    let padding = TARGET_BYTES.checked_sub(content.len()).unwrap();
    let insertion = content.find(r#""metadata":""#).unwrap() + r#""metadata":""#.len();
    content.insert_str(insertion, &"x".repeat(padding));
    fs::write(&project, content).unwrap();

    let parse = || {
        let start = Instant::now();
        let bytes = fs::read(&project).unwrap();
        let manifest: Value = serde_json::from_slice(&bytes).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(bytes.len(), TARGET_BYTES);
        assert_eq!(manifest["metadata"].as_str().unwrap().len(), padding);
        assert_eq!(
            manifest["tracks"][0]["audioClips"]
                .as_array()
                .unwrap()
                .len(),
            CLIPS
        );
        elapsed
    };
    let open = || {
        let start = Instant::now();
        let document = ProjectDocument::open(&path).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(document.warnings().len(), CLIPS);
        assert!(
            document
                .warnings()
                .last()
                .unwrap()
                .contains("absent-5999.wav")
        );
        elapsed
    };

    let first_open = open();
    let first_parse = parse();
    let mut parses = [Duration::ZERO; 20];
    let mut opens = [Duration::ZERO; 20];
    for (index, (parsed, opened)) in parses.iter_mut().zip(&mut opens).enumerate() {
        if index % 2 == 0 {
            *parsed = parse();
            *opened = open();
        } else {
            *opened = open();
            *parsed = parse();
        }
    }
    parses.sort_unstable();
    opens.sort_unstable();
    eprintln!(
        "1 MiB and {CLIPS} missing references. First call (filesystem not flushed): raw parse {first_parse:?}, open and scan {first_open:?}. Twenty warm runs, min/median/max: raw parse {:?}/{:?}/{:?}, open and scan {:?}/{:?}/{:?}",
        parses[0],
        (parses[9] + parses[10]) / 2,
        parses[19],
        opens[0],
        (opens[9] + opens[10]) / 2,
        opens[19]
    );
    assert!(first_parse.max(parses[19]) < Duration::from_millis(100));
    assert!(first_open.max(opens[19]) < Duration::from_millis(500));
}

#[test]
fn preserves_precise_opaque_numbers_and_rejects_ambiguous_fields() {
    let temp = TestDirectory::new();
    let path = temp.bundle("opaque", json!({}));
    const NUMBER: &str = "98765432109876543210987654321098765432109876543210";
    let project = path.join("project.json");
    fs::write(
        &project,
        format!(r#"{{"future":{{"number":{NUMBER},"tiny":1e-500}}}}"#),
    )
    .unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    assert_eq!(document.manifest()["future"]["number"].to_string(), NUMBER);
    assert_eq!(document.manifest()["future"]["tiny"].to_string(), "1e-500");

    fs::write(&project, br#"{"future":{"duplicate":1,"duplicate":2}}"#).unwrap();
    assert!(matches!(
        ProjectDocument::open(&path),
        Err(ProjectError::Json { .. })
    ));
    fs::write(
        &project,
        br#"{"future":{"$serde_json::private::Number":"42"}}"#,
    )
    .unwrap();
    assert!(matches!(
        ProjectDocument::open(&path),
        Err(ProjectError::Json { .. })
    ));
}

#[test]
fn v33_map_limit_counts_distinct_beats_instead_of_lane_entries() {
    let temp = TestDirectory::new();
    let tempo: Vec<_> = (0..2049)
        .map(|index| {
            json!({
                "beat": index * 2,
                "bpm": if index % 2 == 0 { 120 } else { 90 },
            })
        })
        .collect();
    let path = temp.bundle(
        "long-step-map",
        json!({ "formatVersion": 33, "tempoPoints": tempo }),
    );
    let document = ProjectDocument::open(&path).unwrap();
    let points = document.manifest()["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.len(), 4097);
    assert_eq!(points.last().unwrap()["beat"].as_f64(), Some(4096.0));
    assert_eq!(points.last().unwrap()["value"].as_f64(), Some(120.0));
}

#[cfg(unix)]
#[test]
fn replacing_the_original_path_with_an_outside_link_does_not_grant_access() {
    use std::os::unix::fs::symlink;

    let temp = TestDirectory::new();
    let path = temp.bundle("path-replaced", json!({}));
    let outside = temp.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sample.wav"), b"other audio").unwrap();
    let document = ProjectDocument::open(&path).unwrap();
    fs::rename(&path, temp.0.join("displaced.nota")).unwrap();
    symlink(&outside, &path).unwrap();
    assert!(matches!(
        document.resolve_sample("sample.wav"),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[test]
fn replacing_asset_roots_refreshes_warnings_for_unsaved_documents() {
    let temp = TestDirectory::new();
    let first = temp.0.join("first");
    let second = temp.0.join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let sample = first.join("import.wav");
    fs::write(&sample, b"import audio").unwrap();

    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{ "audioClips": [{ "sample": "import.wav" }] }]
        }))
        .unwrap();
    assert_eq!(document.warnings().len(), 1);

    let first_allowed = document.with_asset_roots(&[first]).unwrap();
    assert!(first_allowed.root().as_os_str().is_empty());
    assert!(first_allowed.warnings().is_empty());
    assert_eq!(
        first_allowed.resolve_sample("import.wav").unwrap(),
        sample.canonicalize().unwrap()
    );

    let second_path = second.canonicalize().unwrap();
    let second_allowed = first_allowed.with_asset_roots(&[second]).unwrap();
    assert!(second_allowed.asset_roots().eq([second_path.as_path()]));
    assert_eq!(second_allowed.warnings().len(), 1);
    assert!(matches!(
        second_allowed.resolve_sample(sample.to_str().unwrap()),
        Err(ProjectError::UnsafeReference(_))
    ));

    let revoked = first_allowed.with_asset_roots(&[]).unwrap();
    assert_eq!(revoked.asset_roots().count(), 0);
    assert_eq!(revoked.warnings().len(), 1);
    assert_eq!(revoked.manifest(), first_allowed.manifest());
    assert!(first_allowed.warnings().is_empty());
    assert!(first_allowed.resolve_sample("import.wav").is_ok());
    assert!(matches!(
        revoked.resolve_sample("import.wav"),
        Err(ProjectError::MissingSample(_))
    ));
}

#[test]
fn bundle_only_asset_resolution_does_not_search_external_roots() {
    let temp = TestDirectory::new();
    let external = temp.0.join("external");
    fs::create_dir_all(external.join("plugin-states")).unwrap();
    let reference = "plugin-states/effect.bin";
    let outside = external.join(reference);
    fs::write(&outside, b"foreign state").unwrap();

    let bundle = temp.bundle(
        "plugin",
        json!({
            "formatVersion": 39,
            "master": { "devices": [{ "pluginId": "fixture", "state": reference }] }
        }),
    );
    let document = ProjectDocument::open(&bundle)
        .unwrap()
        .with_asset_roots(&[external])
        .unwrap();
    assert_eq!(
        document.resolve_sample(reference).unwrap(),
        outside.canonicalize().unwrap()
    );
    assert!(document.resolve_bundle_file(reference).is_err());
    assert!(matches!(
        document.resolve_bundle_file(outside.to_str().unwrap()),
        Err(ProjectError::UnsafeReference(_))
    ));
    assert!(document.warnings().iter().any(|warning| {
        warning.contains("master.devices[0].state") && warning.contains(reference)
    }));

    fs::create_dir(bundle.join("plugin-states")).unwrap();
    let inside = bundle.join(reference);
    fs::write(&inside, b"bundle state").unwrap();
    let path = document.resolve_bundle_file(reference).unwrap();
    assert_eq!(path, inside.canonicalize().unwrap());
    assert_eq!(fs::read(path).unwrap(), b"bundle state");

    assert!(
        ProjectDocument::new()
            .resolve_bundle_file(reference)
            .is_err()
    );
}

#[test]
fn import_separates_v39_processing_fields_from_unknown_or_external_devices() {
    let doc = ProjectDocument::new();
    let mut fields = doc.manifest().clone();
    fields["tracks"] = json!([
        {"type":0, "sends":[0.2], "groupId":3, "devices":[{"builtinKind":1}]},
        {"type":1, "instrument":{"kind":0}, "midiEffects":[{"kind":4}],
         "midiClips":[{"notes":[]}], "sessionSlots":[{"scene":0,"notes":[]}]},
        {"type":2, "returnIndex":0}, {"type":3}
    ]);
    let inspected = doc.with_manifest(fields.clone()).unwrap();
    assert!(
        inspected.warnings().is_empty(),
        "{:?}",
        inspected.warnings()
    );
    fields["tracks"][0]["devices"] = json!([{"builtinKind":31},{"pluginId":"test-only"}]);
    fields["tracks"][1]["instrument"]["kind"] = json!(21);
    fields["tracks"][1]["midiEffects"][0]["kind"] = json!(8);
    let inspected = doc.with_manifest(fields).unwrap();
    let warnings = inspected.warnings().join(" ");
    for needle in [
        "device kind 31",
        "test-only",
        "explicit authorization",
        "instrument kind 21",
        "device kind 8",
    ] {
        assert!(warnings.contains(needle), "{warnings}");
    }
}
