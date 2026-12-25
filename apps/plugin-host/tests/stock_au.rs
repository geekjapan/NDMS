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
    assert_eq!(info.sample_rate, RATE);
    assert!(
        info.parameters
            .iter()
            .any(|parameter| parameter.id == CUTOFF)
    );
    assert!("au:aufx:xxxx:appl".parse::<PluginId>().is_err());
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
