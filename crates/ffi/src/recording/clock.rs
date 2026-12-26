// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Scene tempo steps follow Nota ea4778c2 Session performance recording.

use ndms_engine::Renderer;
use serde_json::{Value, json};

use super::RecordingState;
use crate::{NotaResult, state::Engine};

pub(super) struct RecordedClock {
    initial_bpm: f64,
    live_bpm: f64,
    end: f64,
    steps: Vec<(f64, f64)>,
}

impl RecordedClock {
    pub(super) fn new(bpm: f64) -> Self {
        Self {
            initial_bpm: bpm,
            live_bpm: bpm,
            end: 0.0,
            steps: Vec::new(),
        }
    }

    pub(super) fn position(&self, arrangement_default: f64) -> f64 {
        if self.steps.is_empty() {
            arrangement_default
        } else {
            self.end
        }
    }

    pub(super) fn transition_beat(&self, arrangement: f64, session: Option<f64>) -> f64 {
        if self.steps.is_empty() {
            arrangement
        } else {
            session.unwrap_or(arrangement)
        }
    }

    pub(super) fn points(&self, engine: &Engine) -> Option<Vec<Value>> {
        if self.steps.is_empty()
            || engine.automation_write.held_tempo().is_some()
            || crate::transport::tempo::tempo_points(engine.document().manifest())
                .is_some_and(|points| points.as_array().is_some_and(|points| !points.is_empty()))
        {
            return None;
        }
        let point = |beat, value| json!({"beat":beat,"value":value,"curve":0.0});
        let mut points = vec![point(0.0, self.initial_bpm)];
        let mut previous = self.initial_bpm;
        for &(beat, bpm) in &self.steps {
            if beat <= 1e-9 {
                points.clear();
            } else {
                points.push(point(beat, previous));
            }
            points.push(point(beat.max(0.0), bpm));
            previous = bpm;
        }
        Some(points)
    }
}

pub(crate) fn wants_session_clock(state: &RecordingState) -> bool {
    state
        .take
        .as_ref()
        .is_some_and(|take| take.slots.is_empty() && !take.tempo.has_tempo_lane())
}

pub(crate) fn observe_session_clock(
    state: &mut RecordingState,
    renderer: &Renderer,
) -> Result<(), NotaResult> {
    let Some(take) = &mut state.take else {
        return Ok(());
    };
    let clock = &mut take.session_clock;
    for (beat, bpm) in renderer.observed_session_tempos() {
        if bpm != clock.live_bpm {
            clock.live_bpm = bpm;
            let index = clock.steps.partition_point(|&(at, _)| at < beat);
            if clock.steps.get(index).is_some_and(|&(at, _)| at == beat) {
                clock.steps[index] = (beat, bpm);
            } else {
                if clock.steps.len() >= ndms_transport::TempoMap::MAX_POINTS - 2 {
                    return Err(NotaResult::InvalidArg);
                }
                clock.steps.insert(index, (beat, bpm));
            }
        }
    }
    clock.end = renderer.session_beat();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_tempo_writes_an_instant_step_without_replacing_a_tempo_lane() {
        let mut engine = Engine::new();
        let mut clock = RecordedClock::new(120.0);
        clock.steps.push((16.0, 100.0));
        let lane = json!({"target":6,"points":clock.points(&engine).unwrap()});
        engine
            .edit_manifest(|manifest| {
                manifest["master"]["automation"] = json!([lane]);
                Ok(())
            })
            .unwrap();
        assert_eq!(engine.tempo_at(15.999), 120.0);
        assert_eq!(engine.tempo_at(16.0), 100.0);
        assert!(clock.points(&engine).is_none());
    }
}
