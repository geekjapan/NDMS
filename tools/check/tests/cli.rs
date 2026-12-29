// SPDX-License-Identifier: AGPL-3.0-only

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const BIN: &str = env!("CARGO_BIN_EXE_ndms-check");
const LEFT: usize = 257 * 8;
const RIGHT: usize = 513 * 8 + 4;

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference");
        for name in ["reference.json", "impulse.wav", "offline128.f32le"] {
            fs::copy(source.join(name), temp.path().join(name)).unwrap();
        }
        Self { temp }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn pcm(&self) -> Vec<u8> {
        fs::read(self.path("offline128.f32le")).unwrap()
    }

    fn manifest(&self, update: impl FnOnce(&mut Value)) {
        let path = self.path("reference.json");
        let mut json = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        update(&mut json);
        fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
    }

    fn compare(&self, pcm: &[u8]) -> (Output, Value) {
        fs::write(self.path("candidate.pcm"), pcm).unwrap();
        self.command(&["compare", "reference.json", "candidate.pcm"])
    }

    fn command(&self, args: &[&str]) -> (Output, Value) {
        let output = Command::new(BIN)
            .current_dir(self.temp.path())
            .args(args)
            .output()
            .unwrap();
        let json = serde_json::from_slice(&output.stdout).unwrap();
        (output, json)
    }
}

fn assert_status(output: &Output, report: &Value, expected: &str) {
    assert_eq!(
        output.status.code(),
        Some(i32::from(expected == "FAIL")),
        "{report}"
    );
    assert_eq!(report["status"], expected);
}

#[test]
fn identical_reference_copy_passes_pcm_comparison() {
    let fixture = Fixture::new();
    let (output, report) = fixture.compare(&fixture.pcm());
    assert_status(&output, &report, "PASS");
    assert_eq!(report["comparison"]["maximum_absolute_error"], 0.0);
    assert_eq!(report["comparison"]["candidate_peaks"][0]["frame"], 257);
    assert_eq!(report["comparison"]["candidate_peaks"][1]["frame"], 513);
    assert_eq!(report["checks"]["product_exit"], "NOT RUN");
}

#[test]
fn left_peak_one_frame_late_identifies_frame_and_channel() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    pcm.copy_within(LEFT..LEFT + 4, LEFT + 8);
    pcm[LEFT..LEFT + 4].fill(0);
    let (output, report) = fixture.compare(&pcm);
    assert_status(&output, &report, "FAIL");
    assert_eq!(report["comparison"]["candidate_peaks"][0]["frame"], 258);
    assert_eq!(report["comparison"]["first_out_of_tolerance"]["frame"], 257);
    assert_eq!(
        report["comparison"]["first_out_of_tolerance"]["channel"],
        "left"
    );
}

#[test]
fn silence_fails() {
    let fixture = Fixture::new();
    let (output, report) = fixture.compare(&vec![0; fixture.pcm().len()]);
    assert_status(&output, &report, "FAIL");
    assert!(report["error"].as_str().unwrap().contains("silent"));
}

#[test]
fn first_non_finite_right_sample_is_identified() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    pcm[RIGHT..RIGHT + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    let (output, report) = fixture.compare(&pcm);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("frame 513, channel right")
    );
}

#[test]
fn missing_block_fails_with_byte_counts() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    pcm.truncate(pcm.len() - 128 * 8);
    let (output, report) = fixture.compare(&pcm);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("expected 65536 bytes, got 64512")
    );
}

#[test]
fn changed_original_commit_stops_before_comparison() {
    let fixture = Fixture::new();
    fixture.manifest(|manifest| manifest["original_commit"] = json!("0".repeat(40)));
    let (output, report) = fixture.compare(&fixture.pcm());
    assert_status(&output, &report, "FAIL");
    assert_eq!(report["checks"]["sample_comparison"], "NOT RUN");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("wrong original commit")
    );
}

#[test]
fn separate_directories_produce_the_same_report() {
    let first = Fixture::new();
    let second = Fixture::new();
    let (first_output, first_report) = first.compare(&first.pcm());
    let (second_output, second_report) = second.compare(&second.pcm());
    assert_status(&first_output, &first_report, "PASS");
    assert_status(&second_output, &second_report, "PASS");
    assert_eq!(first_output.stdout, second_output.stdout);
}

#[test]
fn verify_marks_comparison_not_run() {
    let fixture = Fixture::new();
    let (output, report) = fixture.command(&["verify", "reference.json"]);
    assert_status(&output, &report, "PASS");
    assert_eq!(report["checks"]["baseline_artifacts"], "PASS");
    assert_eq!(report["checks"]["sample_comparison"], "NOT RUN");
}

#[test]
fn same_original_file_and_hard_link_are_refused() {
    let fixture = Fixture::new();
    fs::hard_link(fixture.path("offline128.f32le"), fixture.path("linked.pcm")).unwrap();
    for file in ["offline128.f32le", "linked.pcm"] {
        let (output, report) = fixture.command(&["compare", "reference.json", file]);
        assert_status(&output, &report, "FAIL");
        assert!(
            report["error"]
                .as_str()
                .unwrap()
                .contains("original baseline file")
        );
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
#[test]
fn copied_original_engine_is_refused() {
    let fixture = Fixture::new();
    let library = fixture.path("synthetic-original");
    fs::copy(BIN, &library).unwrap();
    let sha = format!("{:x}", Sha256::digest(fs::read(&library).unwrap()));
    fixture.manifest(|manifest| {
        manifest["library"]["sha256"] = json!(sha);
        manifest["library"]["path"] = json!(library);
    });
    let (output, report) = fixture.command(&["run", "reference.json", BIN, "."]);
    assert_status(&output, &report, "FAIL");
    assert_eq!(report["checks"]["original_library"], "PASS");
    assert_eq!(report["checks"]["product_exit"], "NOT RUN");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("executable is the original engine")
    );
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn linux_run_collects_actual_dependencies_even_if_a_native_program_fails_to_render() {
    let fixture = Fixture::new();
    let candidate = fixture.path("non renderer");
    fs::copy(BIN, &candidate).unwrap();
    let (output, report) = fixture.command(&["run", "reference.json", "non renderer", "."]);
    assert_status(&output, &report, "FAIL");
    assert_eq!(report["checks"]["product_identity"], "PASS", "{report}");
    assert_eq!(report["checks"]["declared_dependencies"], "PASS");
    assert_eq!(report["checks"]["runtime_dependencies"], "PASS");
    assert_eq!(report["checks"]["product_exit"], "FAIL");
    assert_eq!(report["checks"]["sample_comparison"], "NOT RUN");
    assert!(
        report["product"]["declared_libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "libc.so.6")
    );
    assert!(
        report["product"]["loaded_libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name.as_str().unwrap().ends_with("/libc.so.6"))
    );
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn linux_run_rejects_non_elf_input_before_invoking_it() {
    let fixture = Fixture::new();
    let (output, report) = fixture.command(&["run", "reference.json", "impulse.wav", "."]);
    assert_status(&output, &report, "FAIL");
    assert_eq!(report["checks"]["product_identity"], "FAIL");
    assert_eq!(report["checks"]["product_exit"], "NOT RUN");
}

#[test]
fn unwritable_report_location_fails_without_mutating_inputs() {
    let fixture = Fixture::new();
    let pcm = fixture.pcm();
    let manifest = fs::read(fixture.path("reference.json")).unwrap();
    let impulse = fs::read(fixture.path("impulse.wav")).unwrap();
    fs::write(fixture.path("candidate.pcm"), &pcm).unwrap();
    for path in ["missing/report.json", "reference.json"] {
        let output = Command::new(BIN)
            .current_dir(fixture.temp.path())
            .args([
                "compare",
                "reference.json",
                "candidate.pcm",
                "--report",
                path,
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("could not write report")
        );
        assert_eq!(fixture.pcm(), pcm);
        assert_eq!(fs::read(fixture.path("candidate.pcm")).unwrap(), pcm);
        assert_eq!(fs::read(fixture.path("reference.json")).unwrap(), manifest);
        assert_eq!(fs::read(fixture.path("impulse.wav")).unwrap(), impulse);
    }
}

#[test]
fn missing_candidate_fails() {
    let fixture = Fixture::new();
    let (output, report) = fixture.command(&["compare", "reference.json", "missing.pcm"]);
    assert_status(&output, &report, "FAIL");
    assert!(report["error"].as_str().unwrap().contains("missing.pcm"));
}

#[test]
fn swapped_channels_fail() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    for frame in pcm.chunks_exact_mut(8) {
        frame.rotate_left(4);
    }
    let (output, report) = fixture.compare(&pcm);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("peak moved in channel left")
    );
}

#[test]
fn configured_tolerance_is_enforced() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    for (sample, expected) in [(1e-6_f32, "PASS"), (1.01e-6_f32, "FAIL")] {
        pcm[0..4].copy_from_slice(&sample.to_le_bytes());
        let (output, report) = fixture.compare(&pcm);
        assert_status(&output, &report, expected);
    }
}

#[test]
fn wrong_library_sha_fails_for_absolute_capture_path() {
    let fixture = Fixture::new();
    fixture.manifest(|manifest| manifest["library"]["path"] = json!(fixture.path("impulse.wav")));
    let (output, report) = fixture.command(&["verify", "reference.json"]);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("library SHA-256 mismatch")
    );
}

#[test]
fn modified_reference_and_matching_manifest_sha_fail() {
    let fixture = Fixture::new();
    let mut pcm = fixture.pcm();
    pcm[0] ^= 1;
    let reference_path = fixture.path("offline128.f32le");
    fs::write(&reference_path, &pcm).unwrap();
    let (output, report) = fixture.command(&["verify", "reference.json"]);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("baseline PCM SHA-256 mismatch")
    );
    fixture.manifest(|manifest| {
        manifest["reference"]["sha256"] = json!(format!("{:x}", Sha256::digest(&pcm)))
    });
    let (output, report) = fixture.command(&["verify", "reference.json"]);
    assert_status(&output, &report, "FAIL");
    assert!(
        report["error"]
            .as_str()
            .unwrap()
            .contains("pinned calibration")
    );
}

#[cfg(not(debug_assertions))]
#[test]
#[ignore = "measure the optimized CLI separately with --release -- --ignored --nocapture"]
fn startup_to_report_time() {
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    fs::write(fixture.path("candidate.pcm"), fixture.pcm()).unwrap();
    let times: Vec<_> = (0..=20)
        .map(|index| {
            let path = format!("report-{index}.json");
            let started = Instant::now();
            let output = Command::new(BIN)
                .current_dir(fixture.temp.path())
                .args([
                    "compare",
                    "reference.json",
                    "candidate.pcm",
                    "--report",
                    &path,
                ])
                .output()
                .unwrap();
            let elapsed = started.elapsed();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Value =
                serde_json::from_slice(&fs::read(fixture.path(&path)).unwrap()).unwrap();
            assert_eq!(report["status"], "PASS");
            elapsed
        })
        .collect();
    let maximum = times[1..].iter().max().unwrap();
    println!(
        "startup to committed report, cold: {:?}, warm maximum: {:?}",
        times[0], maximum
    );
    assert!(times.iter().all(|time| *time <= Duration::from_secs(2)));
}
