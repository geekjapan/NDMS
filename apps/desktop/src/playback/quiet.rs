// SPDX-License-Identifier: AGPL-3.0-only

//! A silent, stopped output lets the window rest. An output is open from launch on, so reading it at
//! the meter rate would redraw the window all the time. Nota repaints a bar only when its reading
//! moved (Controls/MeterBar.cs:52-54).

use super::*;
use ndms_engine::MixerPeaks;
use std::{
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::Instant,
};

/// -120 dBFS, far below the -60 dB floor of the meters.
const SILENT: f32 = 1e-6;
const READ: Duration = Duration::from_millis(32);
const SETTLED: Duration = Duration::from_millis(250);
/// How soon a resting window notices that its device is gone. Input and sound wake it at once.
pub(super) const CHECK: Duration = Duration::from_secs(2);

pub(super) fn is_silent<'a>(peaks: impl IntoIterator<Item = &'a [f32; 2]>) -> bool {
    peaks.into_iter().flatten().all(|peak| *peak <= SILENT)
}

/// Silence that lasts in one graph.
pub(super) struct Rest {
    pub(super) graph: GraphStamp,
    pub(super) metered: bool,
    since: Instant,
    /// Set once the meters rest. They then keep their last readings.
    watch: Option<Watch>,
}

impl Rest {
    pub(super) fn new(graph: GraphStamp, metered: bool) -> Self {
        Self {
            graph,
            metered,
            since: Instant::now(),
            watch: None,
        }
    }

    pub(super) fn is_resting(&self) -> bool {
        self.watch.is_some()
    }

    /// A stopped engine may give no reading at all, and neither does the first read of a graph.
    /// Only silence that lasts lets the window rest.
    pub(super) fn settle(mut self, ctx: &Context, peaks: &Arc<MixerPeaks>) -> Self {
        if self.watch.is_none() && self.since.elapsed() >= SETTLED {
            self.watch = Some(Watch::start(ctx, peaks));
        }
        self
    }
}

/// Repaints the main window once a resting output is heard.
struct Watch {
    closing: Arc<AtomicBool>,
}

impl Watch {
    fn start(ctx: &Context, peaks: &Arc<MixerPeaks>) -> Self {
        let watch = Self {
            closing: Arc::default(),
        };
        let (ctx, peaks, closing) = (ctx.clone(), peaks.clone(), watch.closing.clone());
        // Without this thread, the meters move at the next slow repaint.
        let _ = thread::Builder::new()
            .name("ndms-meter-wake".into())
            .spawn(move || {
                while !closing.load(Relaxed) {
                    if peaks.is_above(SILENT) {
                        ctx.request_repaint_of(egui::ViewportId::ROOT);
                        return;
                    }
                    thread::sleep(READ);
                }
            });
        watch
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.closing.store(true, Relaxed);
    }
}
