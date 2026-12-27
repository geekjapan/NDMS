// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::CString;

use ndms_media::Audio;

use super::*;
use crate::{
    freeze::{
        nota_track_freeze_begin, nota_track_freeze_end, nota_track_is_frozen, nota_track_unfreeze,
    },
    nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
    nota_engine_render_device_block, nota_engine_render_offline, nota_engine_set_offline_render,
    nota_track_add_audio_clip, nota_track_set_volume, nota_transport_play, nota_transport_seek,
    nota_transport_set_bpm, nota_transport_stop,
};

const RATE: u32 = 48_000;
const FRAMES: usize = 1024;

struct OwnedEngine(*mut NotaEngine);

impl Drop for OwnedEngine {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

fn insert_low_pass(handle: *mut NotaEngine, track: i32) {
    let slot = access(handle, -1, -1, |engine| {
        let slot = device::append_effect(
            engine,
            track,
            json!({"builtinKind": -1, "pluginId": STOCK_ID}),
        )
        .unwrap();
        let id = device_id(engine, track, slot).unwrap();
        let worker = engine.hosted.worker.clone().unwrap();
        engine
            .hosted
            .enqueue(
                id,
                Source::Stock(worker),
                "Apple Low Pass".into(),
                f64::from(RATE),
                None,
            )
            .unwrap();
        slot
    });
    assert_eq!(slot, 0);
    assert_eq!(nota_engine_plugin_loads_wait(handle, 5_000), 0);
    access(handle, (), (), |engine| {
        let host = attached(engine, track, slot).expect("approved Apple AU is ready");
        host.set_parameter(0, 350.0).unwrap();
        assert_eq!(host.parameter(0).unwrap(), 350.0);
    });
}

fn realtime_graph(handle: *mut NotaEngine, block: u32, with_cue: bool) -> ndms_engine::Renderer {
    use ndms_io::OutputConfig;

    let mut graph = None;
    access(handle, (), (), |engine| {
        let document = engine.playback_document().unwrap();
        let track_ids = engine.ordered_track_ids();
        let overrides = Default::default();
        let (_, mut sources) = engine.graph_sources(&document, &overrides, &track_ids);
        let config = OutputConfig {
            device_id: "synthetic".into(),
            device_name: "Synthetic stereo".into(),
            sample_rate: RATE,
            channels: if with_cue { 4 } else { 2 },
            pair: Default::default(),
            cue_pair: with_cue.then_some(ndms_io::ChannelPair { left: 2, right: 3 }),
            buffer_frames: Some(block),
            latency_frames: None,
            sample_format: "f32".into(),
        };
        graph = Some(sources.prepare(&config).unwrap().0);
    });
    graph.unwrap()
}

#[test]
#[ignore = "requires NDMS_TEST_STOCK_AU_WORKER pointing to the self-built macOS worker"]
fn freeze_and_unfreeze_preserve_audio_from_the_approved_apple_low_pass() {
    let worker = std::env::var("NDMS_TEST_STOCK_AU_WORKER").unwrap();
    let worker_path = CString::new(worker).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("impulse.wav");
    let mut input = vec![[0.0; 2]; FRAMES];
    input[128][0] = 0.5;
    Audio {
        sample_rate: RATE,
        frames: input,
    }
    .write_wav(&source)
    .unwrap();
    let source_path = CString::new(source.to_str().unwrap()).unwrap();
    let engine = OwnedEngine(nota_engine_create());
    assert!(!engine.0.is_null());
    let handle = engine.0;
    let track = nota_engine_add_audio_track(handle);
    assert!(track > 0);
    assert!(unsafe { nota_track_add_audio_clip(handle, track, source_path.as_ptr(), 0.0) } >= 0);
    assert_eq!(nota_track_set_volume(handle, track, 1.0), NotaResult::Ok);
    assert_eq!(nota_transport_set_bpm(handle, 120.0), NotaResult::Ok);
    assert_eq!(
        nota_engine_set_offline_render(handle, 1, f64::from(RATE)),
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { ndms_pluginhost_allow_stock_au(handle, worker_path.as_ptr()) },
        NotaResult::Ok
    );
    insert_low_pass(handle, track);
    let render = |frames: &mut [[f32; 2]], offline| {
        let buffer = frames.as_mut_ptr().cast::<f32>();
        let count = i32::try_from(frames.len()).unwrap();
        let result = if offline {
            unsafe { nota_engine_render_offline(handle, buffer, count) }
        } else {
            unsafe { nota_engine_render_device_block(handle, buffer, count) }
        };
        assert_eq!(
            result,
            NotaResult::Ok,
            "frames={count} offline={offline} frozen={}",
            nota_track_is_frozen(handle, track)
        );
    };
    let restart = || {
        assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
        assert_eq!(nota_transport_seek(handle, 0.0), NotaResult::Ok);
        assert_eq!(nota_transport_play(handle), NotaResult::Ok);
    };
    restart();
    let mut wet = [[0.0; 2]; FRAMES];
    render(&mut wet, true);
    assert!(wet[129..].iter().any(|frame| frame[0].abs() > 0.001));
    assert!(wet.iter().all(|frame| frame[1] == 0.0));
    assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
    assert_eq!(nota_transport_seek(handle, 0.0), NotaResult::Ok);
    let capture = nota_track_freeze_begin(handle, track, FRAMES as f64 / 24_000.0);
    assert!(
        capture >= FRAMES as i64,
        "freeze failed to start with a ready Apple AU: {capture}"
    );
    assert_eq!(nota_transport_play(handle), NotaResult::Ok);
    render(&mut vec![[0.0; 2]; capture as usize], true);
    nota_track_freeze_end(handle, track);
    assert_eq!(nota_track_is_frozen(handle, track), 1);

    assert_eq!(
        nota_engine_set_offline_render(handle, 0, f64::from(RATE)),
        NotaResult::Ok
    );
    restart();
    let mut frozen = [[0.0; 2]; FRAMES];
    render(&mut frozen, false);
    assert!(
        frozen
            .iter()
            .zip(wet)
            .all(|(actual, expected)| (actual[0] - expected[0]).abs() < 1e-6
                && actual[1] == expected[1])
    );

    let render_with_cue = || {
        restart();
        let mut main = [[0.0_f32; 2]; FRAMES];
        let mut cue = [[0.0_f32; 2]; FRAMES];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_device_block_cue(
                    handle,
                    main.as_mut_ptr().cast(),
                    cue.as_mut_ptr().cast(),
                    FRAMES as i32,
                )
            },
            NotaResult::Ok
        );
        (main, cue)
    };
    let (main, cue) = render_with_cue();
    assert_eq!(main, frozen);
    assert!(cue.iter().all(|frame| *frame == [0.0; 2]));

    let mut printed = realtime_graph(handle, 128, false);
    assert_eq!(printed.hosted_telemetry().inserts, 0);
    let mut direct = [[0.0; 2]; FRAMES];
    printed.process(&mut direct);
    assert_eq!(direct, frozen);
    drop(printed);

    assert_eq!(
        crate::tracks::nota_track_set_cue(handle, track, 1),
        NotaResult::Ok
    );
    let (printed_main, printed_cue) = render_with_cue();
    assert_eq!(printed_main, frozen);
    assert!(printed_cue.iter().any(|f| f[0].abs() > 0.001));
    assert!(printed_cue.iter().all(|f| f[1] == 0.0));

    // Rebuild an active four-channel callback as the last frozen insert returns.
    let stamp = |revision| ndms_realtime::GraphStamp {
        generation: 1,
        revision,
    };
    let graph = realtime_graph(handle, 128, true);
    assert_eq!(graph.hosted_telemetry().inserts, 0);
    let (mut control, mut endpoint) = ndms_realtime::connect(graph, stamp(1));
    control.play();
    let mut live = vec![0.0; (FRAMES + 128) * 4];
    let mut chunks = live.chunks_mut(128 * 4);
    endpoint.process_interleaved_with_cue(
        chunks.next().unwrap(),
        4,
        [0, 1, 2, 3],
        |x| x,
        |_, _, _, _| {},
    );
    assert!(control.snapshot().playing);
    let size = unsafe {
        crate::freeze::nota_track_freeze_get_state(handle, track, std::ptr::null_mut(), 0)
    };
    assert!(size > 0);
    let mut saved = vec![0; size as usize];
    assert_eq!(
        unsafe {
            crate::freeze::nota_track_freeze_get_state(handle, track, saved.as_mut_ptr(), size)
        },
        size
    );
    nota_track_unfreeze(handle, track);
    control
        .publish(stamp(2), realtime_graph(handle, 128, true))
        .unwrap();
    for block in chunks {
        endpoint.process_interleaved_with_cue(block, 4, [0, 1, 2, 3], |x| x, |_, _, _, _| {});
        endpoint
            .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(2))
            .unwrap();
    }
    let status = control.snapshot();
    assert!(status.playing && !status.faulted && !status.render_faulted);
    assert_eq!(status.stamp, stamp(2));
    assert_eq!(status.hosted_insert_count, 1);
    assert_eq!(status.hosted_underruns, 0);
    assert_eq!(status.position, (FRAMES + 128) as u64);
    for (i, frame) in live
        .chunks_exact(4)
        .skip(128 - ndms_plugins::BLOCK_FRAMES)
        .take(FRAMES)
        .enumerate()
    {
        assert_eq!(frame[..2], frozen[i], "thawed main {i}");
        assert_eq!(frame[2..], printed_cue[i], "thawed cue {i}");
    }
    drop((control, endpoint));
    unsafe { crate::freeze::nota_track_freeze_set_state(handle, track, saved.as_ptr(), size) };
    assert_eq!(nota_track_is_frozen(handle, track), 1);

    let sibling = nota_engine_add_audio_track(handle);
    assert!(sibling > 0);
    let right_path = scratch.path().join("right.wav");
    let mut right = vec![[0.0; 2]; FRAMES];
    right[128][1] = 0.5;
    Audio {
        sample_rate: RATE,
        frames: right,
    }
    .write_wav(&right_path)
    .unwrap();
    let path = CString::new(right_path.to_str().unwrap()).unwrap();
    assert!(unsafe { nota_track_add_audio_clip(handle, sibling, path.as_ptr(), 0.0) } >= 0);
    assert_eq!(nota_track_set_volume(handle, sibling, 1.0), NotaResult::Ok);
    insert_low_pass(handle, sibling);
    restart();
    let mut both = [[0.0; 2]; FRAMES];
    render(&mut both, true);
    for (frame, expected) in both.iter().zip(wet) {
        assert_eq!(frame, &[expected[0], expected[0]]);
    }
    let check_cue = |inserts| {
        let (main, cue) = render_with_cue();
        assert_eq!(main, both);
        assert_eq!(cue, printed_cue);
        let graph = realtime_graph(handle, 128, true);
        assert_eq!(graph.hosted_telemetry().inserts, inserts);
        // Only the left track is routed to Cue. It keeps its own latency until thaw.
        let cue_latency = if inserts == 1 {
            ndms_plugins::BLOCK_FRAMES
        } else {
            128
        };
        assert_eq!(graph.main_latency(), 128);
        assert_eq!(graph.cue_latency(), cue_latency);
        let (mut control, mut endpoint) = ndms_realtime::connect(
            graph,
            ndms_realtime::GraphStamp {
                generation: 1,
                revision: 1,
            },
        );
        control.play();
        let mut interleaved = vec![0.0; (FRAMES + 128) * 4];
        for block in interleaved.chunks_mut(128 * 4) {
            endpoint.process_interleaved_with_cue(block, 4, [0, 1, 2, 3], |x| x, |_, _, _, _| {});
            endpoint
                .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(2))
                .unwrap();
        }
        for (channel, latency, expected) in [(0, 128, main), (2, cue_latency, cue)] {
            let shift = latency - ndms_plugins::BLOCK_FRAMES;
            for (i, frame) in interleaved.chunks_exact(4).take(FRAMES + shift).enumerate() {
                let sample = i.checked_sub(shift).map_or([0.0; 2], |j| expected[j]);
                assert_eq!(
                    frame[channel..channel + 2],
                    sample,
                    "channel {channel}, frame {i}"
                );
            }
        }
    };
    check_cue(1);
    let check_live = |block, inserts| {
        let mut mixed = realtime_graph(handle, block as u32, false);
        assert_eq!(mixed.hosted_telemetry().inserts, inserts);
        let mut live = vec![[0.0; 2]; FRAMES + block];
        for chunk in live.chunks_mut(block) {
            mixed.process(chunk);
            mixed
                .wait_for_pending_hosted_insert_wet(Instant::now() + Duration::from_secs(2))
                .unwrap();
        }
        assert_eq!(mixed.hosted_telemetry().underruns, 0);
        // The offline host uses one 64-frame period, live delivery uses the negotiated period.
        let shift = block - ndms_plugins::BLOCK_FRAMES;
        assert!(live[..shift].iter().all(|frame| *frame == [0.0; 2]));
        for (i, (actual, expected)) in live[shift..].iter().zip(both).enumerate() {
            assert_eq!(*actual, expected, "block={block}, frame={i}");
        }
    };
    for block in [64, 128, 512] {
        check_live(block, 1);
    }

    nota_track_unfreeze(handle, track);
    assert_eq!(nota_track_is_frozen(handle, track), 0);
    restart();
    let mut resumed = [[0.0; 2]; FRAMES];
    render(&mut resumed, false);
    assert!(resumed == both, "unfreeze did not restore the wet impulse");
    check_live(128, 2);
    check_cue(2);
}
