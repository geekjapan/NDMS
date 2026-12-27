// SPDX-License-Identifier: AGPL-3.0-only
// Same-rate round trip from Nota's HostedRenderPoolTests, with the synthetic NDMS fixtures.

use super::*;
use crate::{
    nota_engine_render_offline, nota_engine_set_offline_render,
    plugin_host::rack_instrument::{
        ndms_pluginhost_approve_rack_instrument, ndms_pluginhost_stage_rack_instrument,
    },
    rack_dev::plugin::nota_rack_add_plugin_instrument_chain,
};

#[test]
#[ignore = "requires the NDMS worker and the self-built Note, Mode, and ModeNote VST3 fixtures"]
fn same_rate_mode_switch_reaches_insert_master_and_rack_and_returns_to_realtime() {
    const GAIN: &CStr = c"vst3:4e444d53544553544741494e56335431";
    const NOTE: &CStr = c"vst3:4e444d53544553544e4f544556335431";
    let path =
        |key| CString::new(std::env::var(key).expect("explicitly selected fixture")).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    let gain = path("NDMS_TEST_VST3_MODE");
    for target in ["insert", "master", "rack"] {
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track = access(engine, 0, 0, |engine| {
            engine
                .add_track_row(json!({
                    "type":1,"instrument":{"kind":3},"volume":1,
                    "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[
                        {"pitch":60,"start":0,"length":4,"velocity":1.0}
                    ]}]
                }))
                .unwrap()
        });
        assert!(track > 0);
        // Exactly one stage changes sign in offline mode.
        let note = path(if target == "rack" {
            "NDMS_TEST_VST3_MODE_NOTE"
        } else {
            "NDMS_TEST_VST3_INSTRUMENT"
        });
        let mut receipt = MaybeUninit::uninit();
        assert_eq!(
            unsafe {
                ndms_pluginhost_stage_rack_instrument(
                    engine,
                    worker.as_ptr(),
                    note.as_ptr(),
                    NOTE.as_ptr(),
                    receipt.as_mut_ptr(),
                )
            },
            NotaResult::Ok
        );
        assert_eq!(
            unsafe {
                ndms_pluginhost_approve_rack_instrument(engine, NOTE.as_ptr(), receipt.as_ptr())
            },
            NotaResult::Ok
        );
        let instrument = unsafe { nota_pluginhost_index_of_id(NOTE.as_ptr()) };
        assert!(instrument >= 0);
        assert_eq!(
            nota_rack_add_plugin_instrument_chain(engine, track, instrument),
            0
        );
        if target != "rack" {
            let receipt = stage(engine, &worker, &gain, GAIN);
            assert_eq!(approve(engine, GAIN, &receipt), NotaResult::Ok);
            let catalog = unsafe { nota_pluginhost_index_of_id(GAIN.as_ptr()) };
            assert!(catalog >= 0);
            let bus = if target == "insert" {
                track
            } else {
                MASTER_TRACK_ID
            };
            assert_eq!(nota_track_add_effect_plugin(engine, bus, catalog), 0);
        }
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        // The Note fixture outputs 0.5 with equal-power pan. Gain inserts halve it once more.
        let gain = if target == "rack" { 0.5 } else { 0.25 };
        let magnitude = gain * std::f32::consts::FRAC_1_SQRT_2;
        for mode in [None, Some(true), Some(false)] {
            assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
            if let Some(offline) = mode {
                assert_eq!(
                    nota_engine_set_offline_render(engine, offline.into(), 48_000.0),
                    NotaResult::Ok
                );
            }
            assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
            assert_eq!(nota_transport_play(engine), NotaResult::Ok);
            let mut pcm = [0.0_f32; 4096];
            assert_eq!(
                unsafe { nota_engine_render_offline(engine, pcm.as_mut_ptr(), 2048) },
                NotaResult::Ok
            );
            let steady = &pcm[2048..];
            let expected = if mode == Some(true) {
                -magnitude
            } else {
                magnitude
            };
            assert!(
                steady.iter().all(|sample| (sample - expected).abs() < 1e-6),
                "{target} mode={mode:?}, expected {expected}, got {}",
                steady[0]
            );
        }
    }
}

#[test]
#[ignore = "requires the NDMS worker and the self-built Mode VST3 fixture"]
fn armed_capture_keeps_vst3_mode_and_routing_latency() {
    use crate::{
        nota_engine_add_audio_track, nota_track_add_audio_clip, nota_track_bounce_begin,
        nota_track_freeze_end, nota_track_freeze_get_state, nota_track_unfreeze,
        nota_transport_set_bpm,
    };

    const GAIN: &CStr = c"vst3:4e444d53544553544741494e56335431";
    const RATE: f64 = 48_000.0;
    const IMPULSE: usize = 211;
    let path =
        |key| CString::new(std::env::var(key).expect("explicitly selected fixture")).unwrap();
    let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
    let fixture = path("NDMS_TEST_VST3_MODE");
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("impulse.wav");
    let mut frames = vec![[0.0; 2]; 512];
    frames[IMPULSE] = [0.5, -0.25];
    ndms_media::Audio {
        sample_rate: RATE as u32,
        frames,
    }
    .write_wav(&source)
    .unwrap();

    let handle = Handle(nota_engine_create());
    let engine = handle.0;
    let track = nota_engine_add_audio_track(engine);
    let source = CString::new(source.to_str().unwrap()).unwrap();
    assert!(unsafe { nota_track_add_audio_clip(engine, track, source.as_ptr(), 0.0) } >= 0);
    assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
    let receipt = stage(engine, &worker, &fixture, GAIN);
    assert_eq!(approve(engine, GAIN, &receipt), NotaResult::Ok);
    let catalog = unsafe { nota_pluginhost_index_of_id(GAIN.as_ptr()) };
    assert!(catalog >= 0);
    assert_eq!(nota_track_add_effect_plugin(engine, track, catalog), 0);
    assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);

    for (offline, latency, expected) in [(0, 64, [0.25, -0.125]), (1, 80, [-0.25, 0.125])] {
        assert_eq!(
            nota_engine_set_offline_render(engine, offline, RATE),
            NotaResult::Ok
        );
        assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
        let frames = nota_track_bounce_begin(engine, track, 1.0 / 64.0);
        assert_eq!(frames, 375);
        assert_eq!(
            nota_engine_set_offline_render(engine, 1 - offline, RATE),
            NotaResult::AlreadyRunning
        );
        assert_eq!(nota_transport_play(engine), NotaResult::Ok);
        let mut mix = vec![0.0; 2 * frames as usize];
        assert_eq!(
            unsafe { nota_engine_render_offline(engine, mix.as_mut_ptr(), frames as i32) },
            NotaResult::Ok
        );
        assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
        nota_track_freeze_end(engine, track);
        let size = unsafe { nota_track_freeze_get_state(engine, track, ptr::null_mut(), 0) };
        assert!(size >= frames as i32 * 8 + 16);
        let mut blob = vec![0; size as usize];
        assert_eq!(
            unsafe { nota_track_freeze_get_state(engine, track, blob.as_mut_ptr(), size) },
            size
        );
        let (pcm, footer) = blob.split_at(blob.len() - 16);
        assert_eq!(&footer[..4], b"FRT1");
        assert_eq!(
            i32::from_ne_bytes(footer[4..8].try_into().unwrap()),
            latency
        );
        let pcm = &pcm[pcm.len() - frames as usize * 8..];
        let impulses: Vec<_> = pcm
            .chunks_exact(8)
            .enumerate()
            .filter_map(|(frame, sample)| {
                let left = f32::from_ne_bytes(sample[..4].try_into().unwrap());
                let right = f32::from_ne_bytes(sample[4..].try_into().unwrap());
                ([left, right] != [0.0; 2]).then_some((frame, [left, right]))
            })
            .collect();
        assert_eq!(impulses, [(IMPULSE + latency as usize, expected)]);
        nota_track_unfreeze(engine, track);
    }
    assert_eq!(
        nota_engine_set_offline_render(engine, 0, RATE),
        NotaResult::Ok
    );
}
