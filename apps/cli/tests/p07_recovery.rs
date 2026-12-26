// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::process::Command;

use ndms_history::save_version;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const FRAMES: usize = 512;

fn ndms(command: &str) -> Command {
    let mut process = Command::new(env!("CARGO_BIN_EXE_ndms"));
    process.arg(command);
    process
}

fn run(process: &mut Command) -> Value {
    let output = process.output().unwrap();
    assert!(
        output.status.success(),
        "{process:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn use_sample(document: &ProjectDocument, sample: &str) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!(sample);
    document.with_manifest(manifest).unwrap()
}

#[test]
fn version_branches_render_exact_pcm_and_keep_history_only_assets() {
    let temp = tempfile::tempdir().unwrap();
    let seed = temp.path().join("seed.nota");
    fs::create_dir_all(seed.join("samples")).unwrap();
    // Keep the impulses outside the clip edge fades for exact sample comparisons.
    let sources = [
        (
            "samples/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.wav",
            180,
            0.25_f32,
        ),
        ("samples/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.wav", 260, -0.5),
        ("samples/cccccccccccccccccccccccccccccccc.wav", 340, 0.75),
    ];
    for (sample, index, level) in sources {
        let mut frames = vec![[0.0, 0.0]; FRAMES];
        frames[index][0] = level;
        Audio {
            sample_rate: 48000,
            frames,
        }
        .write_wav(&seed.join(sample))
        .unwrap();
    }
    fs::write(
        seed.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": "7d69097f-3b29-4ccd-a2ce-79c56fbcd49f",
            "tracks": [{"type": 0, "volume": 1.0, "pan": -1.0, "audioClips": [
                {"sample": sources[0].0, "active": true, "startBeat": 0, "gain": 1.0}
            ]}]
        })
        .to_string(),
    )
    .unwrap();

    let a = temp.path().join("a.nota");
    run(ndms("save-as")
        .arg(&seed)
        .arg(&a)
        .args(["--version-note", "A"]));
    let base = ProjectDocument::open(&a).unwrap();
    let graph_a = run(ndms("history").arg(&a));
    let id_a = graph_a["head"].as_str().unwrap();
    let b = temp.path().join("b.nota");
    save_version(&use_sample(&base, sources[1].0), &b, Some("B")).unwrap();
    let id_b = run(ndms("history").arg(&b))["head"].clone();

    let branch = temp.path().join("branch.nota");
    run(ndms("checkout").arg(&b).arg(id_a).arg(&branch));
    let branch = ProjectDocument::open(&branch).unwrap();
    let c = temp.path().join("c.nota");
    let current = save_version(&use_sample(&branch, sources[2].0), &c, Some("C")).unwrap();
    let graph = run(ndms("history").arg(&c));
    let versions = graph["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 3);
    assert_eq!(versions[0]["id"], id_a);
    assert_eq!(versions[1]["id"], id_b);
    assert_eq!(versions[1]["parent"], id_a);
    assert_eq!(versions[2]["parent"], id_a);
    assert_eq!(versions[2]["id"], graph["head"]);

    let unchanged = temp.path().join("identical.nota");
    save_version(&current, &unchanged, None).unwrap();
    assert_eq!(run(ndms("history").arg(&unchanged)), graph);

    let annotated = temp.path().join("annotated.nota");
    save_version(&current, &annotated, Some("same content")).unwrap();
    let mut expected = graph.clone();
    expected["versions"][2]["note"] = json!("C\nsame content");
    assert_eq!(run(ndms("history").arg(&annotated)), expected);

    for (version, (sample, index, level)) in versions.iter().zip(sources) {
        let id = version["id"].as_str().unwrap();
        assert_eq!(version["binaries"], json!([sample]));
        let destination = temp.path().join(format!("{id}.nota"));
        run(ndms("checkout").arg(&c).arg(id).arg(&destination));
        let pcm = temp.path().join(format!("{id}.pcm"));
        run(ndms("render")
            .arg(&destination)
            .arg(&pcm)
            .arg("--frames")
            .arg(FRAMES.to_string())
            .args(["--block-size", "37", "--format", "f32le"]));
        let actual = fs::read(pcm).unwrap();
        let mut expected = vec![0; FRAMES * 2 * 4];
        expected[index * 8..index * 8 + 4].copy_from_slice(&level.to_le_bytes());
        assert_eq!(actual, expected, "{}", version["note"]);
    }
    assert_eq!(run(ndms("history").arg(&c)), graph);

    fs::write(unchanged.join(".history/versions.json"), b"{torn").unwrap();
    let inspection = run(ndms("inspect").arg(&unchanged));
    assert!(
        inspection["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| { warning.as_str().unwrap().contains("invalid history index") })
    );
    assert_eq!(
        fs::read(unchanged.join(".history/versions.json")).unwrap(),
        b"{torn"
    );
    let failure = ndms("history").arg(&unchanged).output().unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("invalid history index"));
    for (sample, _, _) in sources {
        assert_eq!(
            fs::read(unchanged.join(sample)).unwrap(),
            fs::read(seed.join(sample)).unwrap()
        );
    }
}

#[test]
fn cli_offers_interrupted_recovery_and_hides_it_after_clean_exit() {
    let temp = tempfile::tempdir().unwrap();
    let recovery = ndms_history::RecoveryStore::new(temp.path());
    let document = ProjectDocument::new();
    let mut session = recovery.begin_session().unwrap();
    session.autosave(&document, None).unwrap();
    drop(session);
    let candidate = recovery.discover().unwrap().unwrap();
    assert!(run(ndms("recover").arg(temp.path()))["original_path"].is_null());

    recovery.begin_session().unwrap().end_clean().unwrap();
    let failure = ndms("recover").arg(temp.path()).output().unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("no interrupted session found"));
    assert!(candidate.bundle_path().join("project.json").is_file());
}
