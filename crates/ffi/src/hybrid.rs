// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{HybridCounters, HybridObserver, HybridStatistics, Renderer};
use ndms_project::ProjectDocument;

use crate::{NotaEngine, NotaResult, access, change, state::Engine};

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
}

impl Configuration {
    pub(crate) fn attach(
        &self,
        renderer: &mut Renderer,
        document: &ProjectDocument,
        frame: u64,
    ) -> Result<Option<HybridObserver>, NotaResult> {
        if self.mode == Mode::Off {
            return Ok(None);
        }
        renderer
            .enable_device_hybrid(document, frame, self.counters.clone())
            .map_err(|_| NotaResult::Unknown)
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
        if mode == Mode::Off {
            engine.detach_simulated_hybrid();
        }
        return Ok(());
    }
    let document = engine.playback_document()?;
    let overrides = engine.streaming_overrides(&document, None)?;
    let routes = engine.routing_activity_plan();
    let track_ids = engine.ordered_track_ids();
    engine.runtime.set_hybrid_mode(mode);
    if let Err(error) = engine.runtime.refresh_hybrid_graph(
        &document,
        &overrides,
        &engine.warp_build,
        routes,
        &track_ids,
    ) {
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
    access(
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
    fn tempo_lanes_remain_serial_and_a_rejected_graph_releases_its_workers() {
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
        assert!(config.attach(&mut candidate, &mapped, 0).unwrap().is_none());
        let expected = Renderer::prepare(&mapped, rate)
            .unwrap()
            .render(1024, 131)
            .unwrap();
        assert_eq!(candidate.render(1024, 131).unwrap().frames, expected.frames);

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
