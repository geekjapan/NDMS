// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use std::{path::Path, time::Duration};

use ndms_plugins::{
    AudioBlock, BLOCK_FRAMES, ParameterEvent, ParameterTiming, PluginError, PluginHost, PluginId,
    PluginState, probe, scan,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const STOCK: PluginId = PluginId::AppleLowPass;
const RATE: u32 = 48_000;
const CUTOFF: u32 = 0;

fn host() -> PluginHost {
    PluginHost::open(
        Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host")),
        STOCK,
        RATE,
        TIMEOUT,
    )
    .unwrap()
}

#[test]
fn scanner_enumerates_and_probes_the_explicit_stock_component() {
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-scan"));
    let catalog = scan(worker, TIMEOUT).unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, STOCK);
    assert_eq!(catalog, scan(worker, TIMEOUT).unwrap());

    let info = probe(worker, STOCK, TIMEOUT).unwrap();
    assert_eq!(info.descriptor, catalog[0]);
    assert_eq!(info.sample_rate, f64::from(RATE));
    assert!(
        info.parameters
            .iter()
            .any(|parameter| parameter.id == CUTOFF)
    );
    let external = "au:aufx:xxxx:appl".parse::<PluginId>().unwrap();
    assert!(matches!(
        probe(worker, external, TIMEOUT),
        Err(PluginError::InvalidRequest(_))
    ));
}

#[test]
fn metadata_matches_nota_before_applying_the_render_sample_rate() {
    let worker = Path::new(env!("CARGO_BIN_EXE_ndms-plugin-host"));
    for rate in [44_100, 48_000, 96_000] {
        let mut host = PluginHost::open(worker, STOCK, rate, TIMEOUT).unwrap();
        assert_eq!(host.info().sample_rate, f64::from(rate));
        let cutoff = host
            .info()
            .parameters
            .iter()
            .find(|parameter| parameter.id == CUTOFF)
            .unwrap();
        assert_eq!((cutoff.min, cutoff.max), (10.0, 21_829.5));
        let value = cutoff.min + (cutoff.max - cutoff.min) * 0.01;
        host.set_parameter(CUTOFF, value).unwrap();
        assert!((host.parameter(CUTOFF).unwrap() - 228.195).abs() < 1e-4);
    }
}

#[test]
fn native_state_round_trips_across_workers_and_reproduces_the_impulse() {
    let mut original = host();
    original.set_parameter(CUTOFF, 350.0).unwrap();
    assert_eq!(original.parameter(CUTOFF).unwrap(), 350.0);
    let state = original.save_state().unwrap();
    assert!(state.as_bytes().starts_with(b"bplist00"));
    let state: PluginState = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    let expected = render_impulse(&mut original);
    original.close().unwrap();
    assert!(
        expected
            .iter()
            .flatten()
            .any(|frame| frame[0].abs() > 0.001)
    );
    assert!(expected.iter().flatten().all(|frame| frame[1] == 0.0));

    let mut restored = host();
    assert_ne!(restored.parameter(CUTOFF).unwrap(), 350.0);
    restored.restore_state(&state).unwrap();
    assert_eq!(restored.parameter(CUTOFF).unwrap(), 350.0);
    let actual = render_impulse(&mut restored);
    assert!(
        expected
            .iter()
            .flatten()
            .zip(actual.iter().flatten())
            .all(|(left, right)| {
                (left[0] - right[0]).abs() < 1e-6 && (left[1] - right[1]).abs() < 1e-6
            })
    );
    restored.close().unwrap();
}

#[test]
fn automation_applies_at_a_block_boundary_and_rejects_intra_block_offsets() {
    let mut baseline = host();
    let mut scheduled = host();
    assert_eq!(
        scheduled.info().parameter_timing,
        ParameterTiming::BlockStart
    );
    baseline.set_parameter(CUTOFF, 350.0).unwrap();
    scheduled.set_parameter(CUTOFF, 350.0).unwrap();
    let mut input = [[0.0; 2]; BLOCK_FRAMES];
    input[0][0] = 1.0;
    assert!(
        scheduled
            .process(
                &input,
                &[ParameterEvent {
                    id: CUTOFF,
                    frame_offset: 32,
                    value: 8_000.0
                }]
            )
            .is_err()
    );
    assert_eq!(scheduled.parameter(CUTOFF).unwrap(), 350.0);
    assert_eq!(
        baseline.process(&input, &[]).unwrap(),
        scheduled.process(&input, &[]).unwrap()
    );
    input[0] = [0.0, 1.0];
    let unchanged = baseline.process(&input, &[]).unwrap();
    let changed = scheduled
        .process(
            &input,
            &[ParameterEvent {
                id: CUTOFF,
                frame_offset: 0,
                value: 8_000.0,
            }],
        )
        .unwrap();
    assert!((unchanged[0][1] - changed[0][1]).abs() > 0.01);
    assert_eq!(scheduled.parameter(CUTOFF).unwrap(), 8_000.0);
    baseline.close().unwrap();
    scheduled.close().unwrap();
}

#[test]
fn invalid_native_state_is_rejected_and_a_new_worker_can_open() {
    let mut original = host();
    let invalid = PluginState::from_bytes(STOCK, b"bplist00invalid".to_vec()).unwrap();
    assert!(matches!(
        original.restore_state(&invalid),
        Err(PluginError::Worker(message)) if message.contains("invalid plugin state")
    ));
    host().close().unwrap();
}

fn render_impulse(host: &mut PluginHost) -> [AudioBlock; 3] {
    let mut impulse = [[0.0; 2]; BLOCK_FRAMES];
    impulse[0] = [1.0, 0.0];
    [
        host.process(&impulse, &[]).unwrap(),
        host.process(&[[0.0; 2]; BLOCK_FRAMES], &[]).unwrap(),
        host.process(&[[0.0; 2]; BLOCK_FRAMES], &[]).unwrap(),
    ]
}

#[test]
fn unsupported_native_offline_hint_leaves_synchronous_rendering_available() {
    let mut instance = host();
    // Some stock implementations accept the optional AU offline hint.
    match instance.set_offline(true) {
        Ok(()) => instance.set_offline(false).unwrap(),
        Err(PluginError::Rejected(message)) => assert!(message.contains("offline-mode switch")),
        Err(error) => panic!("unexpected native error: {error}"),
    }
    let processed = render_impulse(&mut instance);
    assert!(processed[0][0][0] > 0.0);
    instance.close().unwrap();
}

#[test]
#[ignore = "opens a real AppKit editor in the active macOS session"]
fn native_editor_can_close_reopen_and_render_from_the_same_worker() {
    let mut instance = host();
    assert!(instance.editor_status().unwrap().is_none());
    let opened = instance.open_editor().unwrap();
    assert_eq!(instance.open_editor().unwrap(), opened);
    assert_eq!(instance.editor_status().unwrap(), Some(opened.clone()));
    instance.set_parameter(CUTOFF, 350.0).unwrap();
    let processed = render_impulse(&mut instance);
    assert!(processed[0][0][0].is_sign_positive());
    instance.close_editor().unwrap();
    assert!(instance.editor_status().unwrap().is_none());
    let reopened = instance.open_editor().unwrap();
    assert_eq!(reopened.worker_pid, opened.worker_pid);
    assert_ne!(reopened.window_number, opened.window_number);
    assert_eq!(instance.parameter(CUTOFF).unwrap(), 350.0);
    instance.close().unwrap();
}
