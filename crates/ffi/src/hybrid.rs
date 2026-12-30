// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{HybridCounters, HybridObserver, HybridStatistics, RenderThreads, Renderer};
use ndms_project::ProjectDocument;

use crate::{NotaEngine, NotaResult, access, access_rolling, change, state::Engine};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(i32)]
pub(crate) enum Mode {
    #[default]
    Off = 0,
    Auto = 1,
}

#[derive(Default)]
pub(crate) struct Configuration {
    pub(crate) mode: Mode,
    pub(crate) counters: HybridCounters,
    /// Threads for the parallel tracks, which do not depend on the mode.
    pub(crate) threads: RenderThreads,
}

impl Configuration {
    /// Prepare a graph for a device. Only Auto renders ahead and is observed.
    pub(crate) fn attach(
        &self,
        renderer: &mut Renderer,
        document: &ProjectDocument,
        frame: u64,
    ) -> Result<Option<HybridObserver>, NotaResult> {
        renderer.use_render_threads(&self.threads);
        self.observed(renderer.enable_device_workers(document, frame, self.lookahead(), None))
    }

    pub(crate) fn attach_simulated(
        &self,
        renderer: &mut Renderer,
        document: &ProjectDocument,
        frame: u64,
    ) -> Result<Option<HybridObserver>, NotaResult> {
        renderer.use_render_threads(&self.threads);
        self.observed(renderer.enable_simulated_device_workers(document, frame, self.lookahead()))
    }

    fn lookahead(&self) -> Option<HybridCounters> {
        (self.mode == Mode::Auto).then(|| self.counters.clone())
    }

    fn observed(
        &self,
        attached: Result<Option<HybridObserver>, ndms_engine::RenderError>,
    ) -> Result<Option<HybridObserver>, NotaResult> {
        let observer = attached.map_err(|_| NotaResult::Unknown)?;
        Ok(observer.filter(|_| self.mode == Mode::Auto))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct NotaHybridBufferStats {
    pub active: i32,
    pub live_tracks: i32,
    pub anticipative_tracks: i32,
    pub lookahead_frames: i32,
    pub chunk_frames: i32,
    pub cache_hits: i64,
    pub cache_misses: i64,
    pub invalidations: i64,
    pub drop_ticks: i64,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaHybridBufferStats>() == 56 && align_of::<NotaHybridBufferStats>() == 8);
    assert!(offset_of!(NotaHybridBufferStats, active) == 0);
    assert!(offset_of!(NotaHybridBufferStats, anticipative_tracks) == 8);
    assert!(offset_of!(NotaHybridBufferStats, cache_hits) == 24);
    assert!(offset_of!(NotaHybridBufferStats, cache_misses) == 32);
    assert!(offset_of!(NotaHybridBufferStats, chunk_frames) == 16);
    assert!(offset_of!(NotaHybridBufferStats, drop_ticks) == 48);
    assert!(offset_of!(NotaHybridBufferStats, invalidations) == 40);
    assert!(offset_of!(NotaHybridBufferStats, live_tracks) == 4);
    assert!(offset_of!(NotaHybridBufferStats, lookahead_frames) == 12);
};

impl From<HybridStatistics> for NotaHybridBufferStats {
    fn from(stats: HybridStatistics) -> Self {
        Self {
            active: i32::from(stats.active),
            live_tracks: stats.live_tracks.min(i32::MAX as usize) as i32,
            anticipative_tracks: stats.anticipative_tracks.min(i32::MAX as usize) as i32,
            lookahead_frames: stats.lookahead_frames as i32,
            chunk_frames: stats.chunk_frames as i32,
            cache_hits: stats.cache_hits.min(i64::MAX as u64) as i64,
            cache_misses: stats.cache_misses.min(i64::MAX as u64) as i64,
            invalidations: stats.invalidations.min(i64::MAX as u64) as i64,
            drop_ticks: stats.drop_ticks.min(i64::MAX as u64) as i64,
        }
    }
}

fn set_mode(engine: &mut Engine, mode: Mode) -> Result<(), NotaResult> {
    let previous = engine.runtime.hybrid_mode();
    if previous == mode {
        return Ok(());
    }
    if !engine.runtime.running() {
        engine.runtime.set_hybrid_mode(mode);
        engine.detach_simulated_hybrid();
        return Ok(());
    }
    let document = engine.playback_document()?;
    let overrides = engine.streaming_overrides(&document, None)?;
    let routes = engine.routing_activity_plan();
    let track_ids = engine.ordered_track_ids();
    engine.runtime.set_hybrid_mode(mode);
    let (runtime, graph) = engine.graph_sources(&document, &overrides, &track_ids);
    if let Err(error) = runtime.refresh_hybrid_graph(graph, routes) {
        engine.runtime.set_hybrid_mode(previous);
        return Err(error);
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_hybrid_buffering(
    handle: *mut NotaEngine,
    mode: i32,
) -> NotaResult {
    let mode = match mode {
        0 => Mode::Off,
        1 => Mode::Auto,
        _ => return NotaResult::InvalidArg,
    };
    change(handle, |engine| set_mode(engine, mode))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_hybrid_buffering(handle: *const NotaEngine) -> i32 {
    access(handle, Mode::Off as i32, Mode::Off as i32, |engine| {
        engine.runtime.hybrid_mode() as i32
    })
}

/// # Safety
/// A non-null output must point to writable storage for one stats value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_hybrid_stats(
    handle: *const NotaEngine,
    output: *mut NotaHybridBufferStats,
) -> NotaResult {
    if output.is_null() || !output.is_aligned() {
        return NotaResult::InvalidArg;
    }
    access_rolling(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let stats = engine.runtime.hybrid_stats(engine.playing()).into();
            // SAFETY: The caller supplies writable aligned storage for one value.
            unsafe { output.write(stats) };
            NotaResult::Ok
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_realtime::{GraphStamp, PublishError};
    use serde_json::json;
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
        path::Path,
    };

    struct CountingAllocator;

    thread_local! {
        static HEAP: Cell<Option<usize>> = const { Cell::new(None) };
    }

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    fn count_heap_operation() {
        let _ = HEAP.try_with(|counter| {
            if let Some(value) = counter.get() {
                counter.set(Some(value + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count_heap_operation();
            // SAFETY: Forward the caller's layout to the system allocator.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            count_heap_operation();
            // SAFETY: All allocations come from System with the same layout.
            unsafe { System.dealloc(pointer, layout) }
        }
    }

    fn fixture() -> ProjectDocument {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
        let doc = ProjectDocument::open(&path).unwrap();
        let mut manifest = doc.manifest().clone();
        let first = manifest["tracks"][0].clone();
        let mut live = first.clone();
        live["armed"] = json!(true);
        live["pan"] = json!(-0.25);
        manifest["tracks"] = json!([first, live]);
        doc.with_manifest(manifest).unwrap()
    }

    #[test]
    fn device_callback_mixes_worker_and_armed_tracks_then_retires_the_workers() {
        let document = fixture();
        let rate = 48_000;
        let mut renderer = Renderer::prepare(&document, rate).unwrap();
        let mut serial = Renderer::prepare(&document, rate).unwrap();
        let config = Configuration {
            mode: Mode::Auto,
            ..Configuration::default()
        };
        let observer = config.attach(&mut renderer, &document, 0).unwrap().unwrap();
        assert_eq!(observer.stats(false).anticipative_tracks, 0);
        assert_eq!(observer.stats(true).anticipative_tracks, 1);
        assert_eq!(observer.stats(true).live_tracks, 1);

        let stamp = GraphStamp {
            generation: 0,
            revision: 0,
        };
        let (mut control, mut callback) = ndms_realtime::connect(renderer, stamp);
        control.play();
        let mut main = [0.0; 2 * 512];
        let mut events = 0;
        HEAP.set(Some(0));
        callback.process_interleaved_with_monitor(
            &mut main,
            2,
            |sample| sample,
            |active, _, playing, _| {
                assert_eq!(active, stamp);
                assert!(playing);
                events += 1;
            },
        );
        assert_eq!(HEAP.replace(None), Some(0));
        assert!(events > 0);
        let mut expected = [[0.0; 2]; 512];
        serial.process(&mut expected);
        assert_eq!(main.as_slice(), expected.as_flattened());
        assert!(main.iter().any(|sample| *sample != 0.0));
        assert_eq!(control.snapshot().position, 512);
        assert!(observer.stats(true).cache_hits > 0);
        assert_eq!(observer.stats(true).drop_ticks, 0);

        control.seek(193);
        let mut positioned = [0.0; 256];
        callback.process_interleaved(&mut positioned, 2);
        serial.seek(193);
        let mut expected = [[0.0; 2]; 128];
        serial.process(&mut expected);
        assert_eq!(positioned.as_slice(), expected.as_flattened());
        assert!(observer.stats(true).invalidations > 0);

        let next = GraphStamp {
            revision: 1,
            ..stamp
        };
        control
            .publish(next, Renderer::prepare(&document, rate).unwrap())
            .unwrap();
        HEAP.set(Some(0));
        callback.process_interleaved(&mut main, 2);
        assert_eq!(HEAP.replace(None), Some(0));
        assert_eq!(control.snapshot().stamp, next);
        assert_eq!(control.reclaim(), 1);
        assert!(!observer.stats(true).active);
    }

    #[test]
    fn tracks_render_in_parallel_without_the_lookahead() {
        // The mode only selects the look-ahead, RenderGraphWaves.cpp:85-121.
        let mut manifest = fixture().manifest().clone();
        manifest["tracks"][1]["armed"] = json!(false);
        let document = fixture().with_manifest(manifest).unwrap();
        let config = Configuration {
            threads: ndms_engine::RenderThreads::new(Some(2)),
            ..Configuration::default()
        };
        let mut serial = Renderer::prepare(&document, 48_000).unwrap();
        let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
        assert!(config.threads.cpu_seconds().is_empty());
        let observer = config.attach(&mut renderer, &document, 0).unwrap();
        assert!(observer.is_none());
        assert_eq!(config.threads.cpu_seconds().len(), 2);
        let mut peak = 0.0_f32;
        for _ in 0..16 {
            let mut expected = [[0.0; 2]; 256];
            let mut actual = [[0.0; 2]; 256];
            serial.process(&mut expected);
            renderer.process(&mut actual);
            assert_eq!(actual, expected);
            let samples = actual.as_flattened().iter();
            peak = samples.fold(peak, |peak, sample| peak.max(sample.abs()));
        }
        assert!(peak > 0.0);
    }

    // Adapted from Nota MidiFanInTests.HybridOwnershipHandback at ea4778c2.
    // Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
    #[test]
    fn simulated_hybrid_hands_a_held_instrument_back_to_live_midi_routing() {
        use crate::{
            automation::NotaAutomationPoint,
            diagnostics::nota_engine_set_render_threads,
            nota_engine_create, nota_engine_destroy, nota_engine_poll,
            nota_engine_render_device_block, nota_engine_render_offline_at, nota_transport_play,
            nota_transport_seek, nota_transport_set_bpm,
            track_clip::{NotaExprPoint, NotaNoteData, nota_track_set_armed},
            track_instrument::{
                external_midi::{nota_engine_add_external_midi_track, nota_external_midi_set},
                nota_engine_add_volt_synth_track,
            },
        };
        use std::{ffi::c_char, ptr, thread, time::Duration};

        unsafe extern "C" {
            fn nota_transport_set_metronome(handle: *mut NotaEngine, enabled: i32) -> NotaResult;
            fn nota_track_add_midi_clip(
                handle: *mut NotaEngine,
                track: i32,
                start: f64,
                length: f64,
            ) -> i32;
            fn nota_note_expr_create(
                handle: *mut NotaEngine,
                points: *const NotaExprPoint,
                count: i32,
            ) -> i32;
            fn nota_clip_set_notes(
                handle: *mut NotaEngine,
                track: i32,
                clip: i32,
                notes: *const NotaNoteData,
                count: i32,
            ) -> NotaResult;
            fn nota_midi_clip_ctl_set(
                handle: *mut NotaEngine,
                track: i32,
                clip: i32,
                ctl: i32,
                points: *const NotaAutomationPoint,
                count: i32,
            ) -> NotaResult;
            fn nota_midi_test_port_add(handle: *mut NotaEngine, name: *const c_char) -> i32;
            fn nota_midi_test_output_read(
                handle: *mut NotaEngine,
                name: *const c_char,
                bytes: *mut u8,
                capacity: i32,
                due: *mut u64,
                lengths: *mut i32,
                max_messages: i32,
            ) -> i32;
            fn nota_track_set_midi_sources(
                handle: *mut NotaEngine,
                track: i32,
                sources: *const i32,
                count: i32,
            ) -> NotaResult;
        }

        struct Handle(*mut NotaEngine);
        impl Drop for Handle {
            fn drop(&mut self) {
                nota_engine_destroy(self.0);
            }
        }

        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let ok = NotaResult::Ok;
        assert_eq!(nota_engine_set_render_threads(engine, 4), ok);
        assert_eq!(
            nota_engine_set_hybrid_buffering(engine, Mode::Auto as i32),
            ok
        );
        assert_eq!(nota_transport_set_bpm(engine, 120.0), ok);
        assert_eq!(unsafe { nota_transport_set_metronome(engine, 0) }, ok);
        let source = nota_engine_add_volt_synth_track(engine);
        let clip = unsafe { nota_track_add_midi_clip(engine, source, 0.0, 8.0) };
        let pressure = NotaExprPoint {
            dim: 1,
            beat: 0.0,
            value: 0.5,
        };
        let expr_id = unsafe { nota_note_expr_create(engine, &pressure, 1) };
        assert!(expr_id > 0);
        let note = NotaNoteData {
            pitch: 60,
            start_beat: 0.0,
            length_beats: 2.0,
            velocity: 0.8,
            expr_id,
            articulation_id: 0,
            muted: 0,
        };
        assert_eq!(
            unsafe { nota_clip_set_notes(engine, source, clip, &note, 1) },
            ok
        );
        let pedal = [
            NotaAutomationPoint {
                beat: 0.0,
                value: 1.0,
                curve: 0.0,
            },
            NotaAutomationPoint {
                beat: 4.0,
                value: 0.0,
                curve: 0.0,
            },
        ];
        assert_eq!(
            unsafe { nota_midi_clip_ctl_set(engine, source, clip, 64, pedal.as_ptr(), 2) },
            ok
        );
        assert!(unsafe { nota_midi_test_port_add(engine, c"fanin".as_ptr()) } >= 0);
        let destination = nota_engine_add_external_midi_track(engine);
        assert_eq!(
            unsafe {
                nota_external_midi_set(
                    engine,
                    destination,
                    c"test:fanin".as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    3,
                )
            },
            ok
        );
        assert_eq!(nota_track_set_armed(engine, destination, 1), ok);

        let mut pcm = [0.0; 256];
        assert_eq!(
            unsafe { nota_engine_render_offline_at(engine, pcm.as_mut_ptr(), 128, 48_000.0) },
            ok
        );
        let mut render = |blocks| {
            for i in 0..blocks {
                assert_eq!(
                    unsafe { nota_engine_render_device_block(engine, pcm.as_mut_ptr(), 128) },
                    ok
                );
                assert_eq!(nota_engine_poll(engine), ok);
                if i % 4 == 0 {
                    thread::sleep(Duration::from_millis(if i == 0 { 25 } else { 4 }));
                }
            }
        };
        let stats = || {
            let mut stats = NotaHybridBufferStats::default();
            assert_eq!(unsafe { nota_engine_hybrid_stats(engine, &mut stats) }, ok);
            stats
        };
        let drain = || {
            let mut bytes = [[0_u8; 3]; 16];
            let mut lengths = [0; 16];
            let count = unsafe {
                nota_midi_test_output_read(
                    engine,
                    c"fanin".as_ptr(),
                    bytes.as_mut_ptr().cast(),
                    48,
                    ptr::null_mut(),
                    lengths.as_mut_ptr(),
                    16,
                )
            } as usize;
            assert!(lengths[..count].iter().all(|&length| length == 3));
            bytes[..count].to_vec()
        };

        // A worker that joins a sounding note late cannot match it. Start the note again then.
        for starts in 0.. {
            assert!(starts < 100, "{:?}", stats());
            assert_eq!(nota_transport_seek(engine, 0.0), ok);
            assert_eq!(nota_transport_play(engine), ok);
            render(36);
            if stats().cache_hits > 0 {
                break;
            }
        }
        let before = stats();
        drain();
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine, destination, &source, 1) },
            ok
        );
        render(12);
        let connected = drain();
        assert_eq!(
            connected.iter().filter(|m| m[0] == 0x92).count(),
            1,
            "{connected:?}, {before:?}"
        );
        assert!(connected.contains(&[0x92, 60, 102]), "{connected:?}");
        assert!(connected.contains(&[0xa2, 60, 64]), "{connected:?}");
        assert_eq!(
            connected.iter().filter(|&&m| m == [0xb2, 64, 127]).count(),
            1
        );
        let routed = stats();
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine, destination, ptr::null(), 0) },
            ok
        );
        render(12);
        let disconnected = drain();
        assert_eq!(
            disconnected.iter().filter(|&&m| m == [0x82, 60, 0]).count(),
            1
        );
        assert_eq!(
            disconnected.iter().filter(|&&m| m == [0xb2, 64, 0]).count(),
            1
        );

        println!(
            "before route: {} cached tracks, {} hits; routed: {} cached tracks, {} hits",
            before.anticipative_tracks,
            before.cache_hits,
            routed.anticipative_tracks,
            routed.cache_hits
        );
        assert_eq!(before.anticipative_tracks, 1, "{before:?}");
        assert!(before.cache_hits > 0, "{before:?}");
        assert_eq!(routed.anticipative_tracks, 0, "{routed:?}");
        assert_eq!(routed.cache_hits, before.cache_hits);
        assert_eq!(stats().anticipative_tracks, 1);
    }

    #[test]
    fn tempo_lanes_cache_clip_sources_and_a_rejected_graph_releases_its_workers() {
        let doc = fixture();
        let rate = 48_000;
        let config = Configuration {
            mode: Mode::Auto,
            ..Configuration::default()
        };
        let mut manifest = doc.manifest().clone();
        manifest["master"]["automation"] = json!([{"target":6,"points":[
            {"beat":0.0,"value":120.0},{"beat":1.0,"value":99.0}
        ]}]);
        let mapped = doc.with_manifest(manifest).unwrap();
        let mut candidate = Renderer::prepare(&mapped, rate).unwrap();
        let observer = config.attach(&mut candidate, &mapped, 0).unwrap().unwrap();
        let expected = Renderer::prepare(&mapped, rate)
            .unwrap()
            .render(1024, 131)
            .unwrap();
        let mut pcm = [[0.0; 2]; 1024];
        for block in pcm.chunks_mut(131) {
            candidate.process(block);
        }
        assert_eq!(pcm.as_slice(), expected.frames);
        assert_eq!(observer.stats(true).anticipative_tracks, 1);
        assert!(observer.stats(true).cache_hits > 0);

        let stamp = GraphStamp {
            generation: 0,
            revision: 0,
        };
        let (mut control, _callback) =
            ndms_realtime::connect(Renderer::prepare(&doc, rate).unwrap(), stamp);
        let mut revision = 1;
        loop {
            let result = control.publish(
                GraphStamp { revision, ..stamp },
                Renderer::prepare(&doc, rate).unwrap(),
            );
            revision += 1;
            if result == Err(PublishError::Full) {
                break;
            }
            result.unwrap();
        }
        let mut hybrid = Renderer::prepare(&doc, rate).unwrap();
        let observer = config.attach(&mut hybrid, &doc, 0).unwrap().unwrap();
        assert!(observer.stats(true).active);
        assert_eq!(
            control.publish(GraphStamp { revision, ..stamp }, hybrid),
            Err(PublishError::Full)
        );
        assert!(!observer.stats(true).active);
    }
}
