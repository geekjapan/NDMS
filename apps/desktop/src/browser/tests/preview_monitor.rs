// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;
use std::time::Instant;

const CASES: &[(Tab, &str, &str)] = &[
    (Tab::MidiEffects, "Ar", "Arp"),
    (Tab::AudioEffects, "Master Til", "EQ-8"),
    (Tab::AudioEffects, "Master Til", "Master Tilt"),
    (Tab::Instruments, "Auror", "Aurora"),
    (Tab::Instruments, "Rhyth", "Rhythm"),
];

#[test]
fn f1817_virtual_monitor_receives_the_browser_signal_then_silence() {
    const CHILD: &str = "NDMS_TEST_PREVIEW_MONITOR";
    if let Ok(index) = std::env::var(CHILD) {
        let path = std::path::PathBuf::from(std::env::var_os("ALSA_CONFIG_PATH").unwrap())
            .with_file_name("monitor.raw");
        let (tab, query, label) = CASES[index.parse::<usize>().unwrap()];
        check_signal(path, tab, query, label);
        return;
    }
    for (index, (_, _, label)) in CASES.iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("alsa.conf");
        let out = dir.path().join("monitor.raw");
        fs::write(
            &config,
            format!(
                r#"
            pcm.ndms_preview_capture {{
                type plug
                slave {{
                    format FLOAT_LE
                    channels 2
                    rate 48000
                    pcm {{
                        type file
                        slave.pcm {{ type null }}
                        file "{}"
                        format "raw"
                    }}
                }}
                hint.description "NDMS test monitor"
            }}
        "#,
                out.display()
            ),
        )
        .unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, index.to_string())
            .env("ALSA_CONFIG_PATH", &config)
            .env("PULSE_SERVER", "unix:/nonexistent/ndms-test-pulse")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{label} {stdout} {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

fn check_signal(path: std::path::PathBuf, tab: Tab, query: &str, label: &str) {
    let ctx = context();
    let mut app = editable_target(&ctx, tab);
    app.browser.preferences.preset_preview.auto = true;
    app.browser.preferences.sample_player =
        serde_json::from_value(json!({"repeat":true, "volume":0.5})).unwrap();
    let frame = search_devices(&ctx, &mut app, query);
    row_click(&ctx, &mut app, text_position(&frame, label).unwrap(), false);
    let prepared = prepared_audio(&ctx, &mut app);
    let workspace = app.workspace.as_mut().unwrap();
    let stamp = workspace.session.stamp();
    let settings = ndms_io::OutputSettings {
        device_id: Some("alsa:ndms_preview_capture".to_owned()),
        sample_rate: Some(48_000),
        buffer_frames: Some(256),
        ..Default::default()
    };
    app.playback
        .connect(&ctx, &workspace.session, settings.into())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.playback.browser_preview_output_available() {
        app.playback.tick(
            &ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            0.0,
            Default::default(),
            |_| {},
        );
        assert!(Instant::now() < deadline, "{}", app.playback.summary());
        std::thread::sleep(Duration::from_millis(1));
    }
    app.playback.beat = 7.5;
    app.browser.pump_previews(&ctx, &mut app.playback);
    let voice = app.browser.audition.as_ref().unwrap().voice().unwrap();
    let mut scope = [0.0; 512];
    while voice.read_scope(&mut scope) != Some(48_000) || !scope.iter().any(|x| x.abs() > 0.001) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let wait_for_audio = |size| {
        while fs::metadata(&path).unwrap().len() < size {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    wait_for_audio(fs::metadata(&path).unwrap().len() + prepared.len() as u64 * 8);
    key_click(&ctx, &mut app, "Stop preview");
    assert_stopped(&ctx, &mut app);
    wait_for_audio(fs::metadata(&path).unwrap().len() + 262_144);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty() && session.can_undo() && session.can_redo());
    drop(app);
    let bytes = fs::read(&path).unwrap();
    let samples: Vec<_> = bytes
        .chunks_exact(4)
        .map(|x| f32::from_le_bytes(x.try_into().unwrap()))
        .collect();
    let expected = prepared
        .iter()
        .flatten()
        .map(|x| *x * 0.25)
        .collect::<Vec<_>>();
    let start = samples.iter().position(|x| x.abs() > 0.001).unwrap()
        - expected.iter().position(|x| x.abs() > 0.001).unwrap();
    assert!(
        samples[start..start + expected.len()]
            .iter()
            .zip(&expected)
            .all(|(a, b)| (a - b).abs() < 0.0001)
    );
    assert!(samples[samples.len() - 4096..].iter().all(|x| *x == 0.0));
}
