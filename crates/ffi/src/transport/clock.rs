// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Fractional position and stop anchor follow Nota ea4778c2 Transport.h.
// Beats and seconds are converted on TempoMap.h's table, the one that playback reads.

use ndms_transport::{TempoMap, TimeError};
use serde_json::Value;

use crate::NotaResult;

/// Compile a manifest's tempo together with its table.
pub(crate) fn tempo_of(manifest: &Value) -> Result<TempoMap, TimeError> {
    let mut tempo = TempoMap::from_manifest(manifest)?;
    tempo.prepare_playback();
    Ok(tempo)
}

pub(crate) fn seconds_at(tempo: &TempoMap, beat: f64) -> f64 {
    tempo.playback_sample_at(beat, 1.0)
}

pub(crate) fn beat_at_seconds(tempo: &TempoMap, seconds: f64) -> f64 {
    tempo.playback_beat_at_sample(seconds, 1.0)
}

/// The tempo of the table interval at a beat, which Nota reports as the playing BPM
/// (`clockBpm`, TempoMap.h:195). On a curve it differs a little from the curve's own value.
pub(crate) fn bpm_at(tempo: &TempoMap, beat: f64) -> f64 {
    const STEP: f64 = 1e-6;
    let exact = tempo.bpm_at(beat);
    if !tempo.has_playback_table() {
        return exact;
    }
    let from = seconds_at(tempo, beat);
    let width = seconds_at(tempo, beat + STEP) - from;
    let measured = 60.0 * STEP / width;
    // Subtracting two song times leaves rounding error, so a flat interval keeps its value.
    let rounding = 4.0 * f64::EPSILON * from.abs().max(1.0) / width;
    if (measured / exact - 1.0).abs() <= rounding {
        exact
    } else {
        measured
    }
}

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
        let sample = tempo.playback_sample_at(beat, rate.into());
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
        tempo.playback_beat_at_sample(self.samples(), rate.into())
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
