// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{NodeId, Renderer, SessionTransition};

use super::NotaMeter;
use crate::NotaResult;

#[derive(Clone, Copy, Default)]
struct Samples {
    frames: usize,
    peaks: [f32; 2],
    squares: [f64; 2],
}

impl Samples {
    fn add(&mut self, samples: &[[f32; 2]]) {
        self.frames += samples.len();
        for frame in samples {
            for (channel, sample) in frame.iter().enumerate() {
                if sample.is_finite() {
                    self.peaks[channel] = self.peaks[channel].max(sample.abs());
                    self.squares[channel] += f64::from(*sample).powi(2);
                }
            }
        }
    }

    fn meter(self) -> NotaMeter {
        let count = self.frames.max(1) as f64;
        NotaMeter {
            peak_l: self.peaks[0],
            peak_r: self.peaks[1],
            rms_l: (self.squares[0] / count).sqrt() as f32,
            rms_r: (self.squares[1] / count).sqrt() as f32,
        }
    }
}

#[derive(Default)]
pub(crate) struct Meters {
    tracks: Vec<Samples>,
    master: Samples,
    cue: Samples,
    cue_buffer: Vec<[f32; 2]>,
}

impl Meters {
    pub(crate) fn clear(&mut self) {
        self.tracks.fill(Samples::default());
        self.master = Samples::default();
        self.cue = Samples::default();
    }

    pub(crate) fn render(
        &mut self,
        renderer: &mut Renderer,
        main: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        track_count: usize,
        emit_session: impl FnMut(SessionTransition),
        mut tap: impl FnMut(NodeId, &[[f32; 2]]),
    ) -> Result<(), NotaResult> {
        self.tracks
            .try_reserve(track_count.saturating_sub(self.tracks.len()))
            .map_err(|_| NotaResult::Unknown)?;
        self.tracks.resize(track_count, Samples::default());
        let cue = match cue {
            Some(cue) if cue.len() != main.len() => return Err(NotaResult::InvalidArg),
            Some(cue) => cue,
            None => {
                self.cue_buffer
                    .try_reserve(main.len().saturating_sub(self.cue_buffer.len()))
                    .map_err(|_| NotaResult::Unknown)?;
                self.cue_buffer.resize(main.len(), [0.0; 2]);
                &mut self.cue_buffer
            }
        };
        self.tracks.fill(Samples::default());
        self.master = Samples::default();
        self.cue = Samples::default();
        if renderer
            .process_offline_with_meters_and_session_changes(
                main,
                cue,
                |node, _, block| {
                    if let NodeId::Track(index) = node
                        && let Some(meter) = self.tracks.get_mut(index)
                    {
                        meter.add(block);
                        tap(node, block);
                    }
                },
                emit_session,
            )
            .is_err()
        {
            self.tracks.fill(Samples::default());
            return Err(NotaResult::Unknown);
        }
        tap(NodeId::Master, main);
        clamp_output(main);
        clamp_output(cue);
        self.master.add(main);
        self.cue.add(cue);
        Ok(())
    }

    pub(super) fn track(&self, index: usize) -> NotaMeter {
        self.tracks
            .get(index)
            .map_or_else(NotaMeter::default, |meter| meter.meter())
    }

    pub(super) fn master(&self) -> NotaMeter {
        self.master.meter()
    }

    pub(super) fn cue(&self) -> NotaMeter {
        self.cue.meter()
    }
}

fn clamp_output(output: &mut [[f32; 2]]) {
    for sample in output.iter_mut().flatten() {
        *sample = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
}
