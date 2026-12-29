// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Fractional position and stop anchor follow Nota ea4778c2 Transport.h.

use ndms_transport::TempoMap;

use crate::NotaResult;

#[derive(Clone, Copy, Default)]
pub(crate) struct ClockPosition {
    frame: u64,
    fraction: f64,
}

impl ClockPosition {
    pub(crate) fn at_beat(
        tempo: &TempoMap,
        beat: f64,
        rate: impl Into<f64>,
    ) -> Result<Self, NotaResult> {
        let sample = tempo.sample_at(beat, rate.into());
        if !sample.is_finite() || sample >= u64::MAX as f64 {
            return Err(NotaResult::InvalidArg);
        }
        let frame = sample.round() as u64;
        Ok(Self {
            frame,
            fraction: sample - frame as f64,
        })
    }

    pub(crate) fn frame(&self) -> u64 {
        self.frame
    }

    pub(crate) fn phase(&self) -> f64 {
        self.fraction
    }

    pub(crate) fn samples(&self) -> f64 {
        self.frame as f64 + self.fraction
    }

    pub(crate) fn beat(&self, tempo: &TempoMap, rate: impl Into<f64>) -> f64 {
        tempo.beat_at_sample(self.samples(), rate.into())
    }

    // The renderer advances by whole samples relative to its latest seek or loop landing.
    pub(crate) fn advance(&mut self, frame: u64, rendered: usize, landing: Option<Self>) {
        if frame < self.frame.saturating_add(rendered as u64)
            && let Some(landing) = landing
        {
            self.fraction = landing.fraction;
        }
        self.frame = frame;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        nota_transport_loop_enabled, nota_transport_loop_end, nota_transport_loop_start,
        nota_transport_set_loop,
    };
    use super::*;
    use crate::state::Engine;

    #[test]
    fn first_render_keeps_a_pending_seek_after_a_tempo_edit() {
        for rate in [44_100, 48_000] {
            let mut engine = Engine::new();
            let seek = 2.125;
            engine.seek(seek).unwrap();
            engine.set_bpm(150.0).unwrap();
            engine.set_playing(true);
            let mut block = [[0.0; 2]; 192];
            let (start, _) = engine
                .render(&mut block, None, Some(f64::from(rate)))
                .unwrap();
            assert!((start - seek).abs() < 1e-9);
            engine.stop_transport();
            engine.render(&mut block, None, None).unwrap();
            assert!((engine.position() - seek).abs() < 1e-9);
        }
    }

    #[test]
    fn settled_seek_and_stop_anchor_stay_at_their_samples_across_a_rate_change() {
        let mut engine = Engine::new();
        engine.set_bpm(120.).unwrap();
        engine.seek(2.125).unwrap();
        engine.set_playing(true);
        let mut block = [[0.; 2]; 256];
        engine.render(&mut block, None, Some(48_000.0)).unwrap();
        assert_eq!(engine.frame(), 51_000 + 256);
        engine.render(&mut block, None, Some(96_000.0)).unwrap();
        assert_eq!(engine.frame(), 51_000 + 512);
        engine.stop_transport();
        engine.render(&mut block, None, None).unwrap();
        assert_eq!(engine.position(), 1.0625);
    }

    #[test]
    fn stop_rewinds_on_render_and_preserves_fractional_seek_across_rates() {
        let mut engine = Engine::new();
        for (rate, bpm) in [(44_100, 90.0), (96_000, 137.5), (48_000, 120.0)] {
            engine.set_bpm(bpm).unwrap();
            engine.seek(2.0).unwrap();
            engine.set_playing(true);
            engine
                .render(
                    &mut vec![[0.0; 2]; rate as usize],
                    None,
                    Some(f64::from(rate)),
                )
                .unwrap();
            let end = 2.0 + bpm / 60.0;
            assert!((engine.position() - end).abs() < 1e-9);
            engine.stop_transport();
            assert!((engine.position() - end).abs() < 1e-9);
            engine
                .render(&mut [[0.0; 2]; 1], None, Some(f64::from(rate)))
                .unwrap();
            assert!((engine.position() - 2.0).abs() < 1e-9);
        }

        // Stop, then Play before another callback, starts at the anchor too.
        engine.set_playing(true);
        engine.render(&mut [[0.0; 2]; 16], None, None).unwrap();
        engine.stop_transport();
        engine.set_playing(true);
        engine.render(&mut [[0.0; 2]; 24], None, None).unwrap();
        assert!((engine.position() - 2.001).abs() < 1e-9);
    }

    #[test]
    fn new_engine_has_no_loop_region_but_reset_retains_existing_window() {
        let handle = crate::nota_engine_create();
        assert_eq!(nota_transport_loop_start(handle), 0.0);
        assert_eq!(nota_transport_loop_end(handle), 0.0);
        assert_eq!(nota_transport_loop_enabled(handle), 0);
        assert_eq!(
            nota_transport_set_loop(handle, 1, 8.0, 12.0),
            NotaResult::Ok
        );
        crate::change(handle, |engine| {
            engine.reset();
            Ok(())
        });
        assert_eq!(nota_transport_loop_start(handle), 8.0);
        assert_eq!(nota_transport_loop_end(handle), 12.0);
        assert_eq!(nota_transport_loop_enabled(handle), 1);
        crate::nota_engine_destroy(handle);
    }
}
