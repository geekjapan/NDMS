// SPDX-License-Identifier: AGPL-3.0-only

use crate::{
    BinaryFormat, ParameterEvent, PlaybackConfig, PluginError, PluginEvent, PluginHost,
    StagedBinary, probe_binary, scan_binary, start_binary_playback_for_callback,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};

#[test]
fn approved_au_effect_scans_edits_restores_and_processes_64_frame_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let worker = root.join("worker");
    fs::write(&worker, include_bytes!("../../tests/fixtures/au_effect.py")).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let path = root.join("Gain.component");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("fixture"), "au:aufx:GAIN:Demo").unwrap();
    let approval = StagedBinary::stage(BinaryFormat::Au, &path)
        .unwrap()
        .approve();
    let timeout = Duration::from_secs(5);
    let id = "au:aufx:GAIN:Demo".parse().unwrap();
    let open = || PluginHost::open_binary(&worker, id, &approval, 48_000, timeout);
    let probe = || probe_binary(&worker, id, &approval, timeout);
    let scan = || scan_binary(&worker, &approval, timeout);
    let wrong = root.join("wrong-role");
    fs::write(&wrong, []).unwrap();
    assert!(matches!(scan(), Err(PluginError::Protocol(_))));
    assert!(matches!(probe(), Err(PluginError::Protocol(_))));
    assert!(matches!(open(), Err(PluginError::Protocol(_))));
    fs::remove_file(wrong).unwrap();
    let catalog = scan().unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, id);
    assert!(!catalog[0].instrument);
    assert_eq!(probe().unwrap().descriptor, catalog[0]);
    let other = "au:aumf:GAIN:Demo".parse().unwrap();
    assert!(matches!(
        PluginHost::open_binary(&worker, other, &approval, 48_000, timeout),
        Err(PluginError::Rejected(_))
    ));
    let mut host =
        PluginHost::open_binary_for_editor(&worker, id, &approval, 48_000, timeout).unwrap();
    assert_eq!(host.info().parameters[0].name, "Gain");
    assert!(host.set_parameter(0, 0.25).is_err());
    let view = host.open_editor().unwrap();
    assert_eq!(host.editor_status().unwrap(), Some(view));
    host.set_parameter(7, 0.25).unwrap();
    host.close_editor().unwrap();
    assert_eq!(host.editor_status().unwrap(), None);
    let state = host.save_state().unwrap();
    assert!(state.as_bytes().starts_with(b"bplist00"));
    host.close().unwrap();

    let input = std::array::from_fn(|i| [i as f32 / 64., -0.25]);
    let wet = input.map(|[x, y]| [x * 0.25, y * 0.25]);
    let mut host = open().unwrap();
    assert_eq!(host.parameter(7).unwrap(), 0.5);
    host.restore_state(&state).unwrap();
    assert_eq!(host.parameter(7).unwrap(), 0.25);
    host.set_offline(true).unwrap();
    assert_eq!(host.process(&input, &[]).unwrap(), wet);
    let event = ParameterEvent {
        id: 7,
        frame_offset: 0,
        value: 0.75,
    };
    assert!(
        host.process(
            &input,
            &[ParameterEvent {
                frame_offset: 1,
                ..event
            }]
        )
        .is_err()
    );
    assert_eq!(
        host.process(&input, &[event]).unwrap(),
        input.map(|[x, y]| [x * 0.75, y * 0.75])
    );
    host.close().unwrap();

    for callback in [128, 512] {
        let config = PlaybackConfig {
            worker: worker.clone(),
            id,
            sample_rate: 48_000,
            initial_state: Some(state.clone()),
            timeout,
        };
        let (mut control, mut effect) =
            start_binary_playback_for_callback(config, &approval, callback).unwrap();
        let deadline = Instant::now() + timeout;
        let ready = loop {
            if let Some(event) = control.poll_event() {
                break event;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert!(matches!(ready, PluginEvent::Ready(_)), "{ready:?}");
        assert_eq!(effect.latency_frames(), 17 + 64);
        assert!(effect.take_audio_unit().is_some());
        assert_eq!(effect.take_previous_block(), [[0.; 2]; 64]);
        for _ in 0..callback / 64 {
            effect.submit_block(&input);
            effect
                .wait_for_pending_wet(Instant::now() + timeout)
                .unwrap();
            assert_eq!(effect.take_previous_wet(), Some(wet));
        }
        assert_eq!(effect.underruns(), 0);
    }
    fs::write(path.join("fixture"), "changed").unwrap();
    assert!(matches!(open(), Err(PluginError::InvalidRequest(_))));
}
