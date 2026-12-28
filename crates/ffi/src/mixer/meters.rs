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
        if ndms_media::is_silent(samples) {
            return;
        }
        for &[left, right] in samples {
            self.observe([finite(left), finite(right)]);
        }
    }

    fn clamp_and_add(&mut self, samples: &mut [[f32; 2]]) {
        self.frames += samples.len();
        if ndms_media::is_silent(samples) {
            return;
        }
        for frame in samples {
            *frame = [
                finite(frame[0]).clamp(-1.0, 1.0),
                finite(frame[1]).clamp(-1.0, 1.0),
            ];
            self.observe(*frame);
        }
    }

    #[inline]
    fn observe(&mut self, [left, right]: [f32; 2]) {
        self.peaks[0] = self.peaks[0].max(left.abs());
        self.peaks[1] = self.peaks[1].max(right.abs());
        let left = f64::from(left);
        let right = f64::from(right);
        self.squares[0] += left * left;
        self.squares[1] += right * right;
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

#[inline]
fn finite(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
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
        (renderer, workers, simulated_device): (
            &mut Renderer,
            &mut ndms_engine::RenderWorkers,
            bool,
        ),
        main: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        emit_session: impl FnMut(SessionTransition),
        tap: impl FnMut(NodeId, &[[f32; 2]]),
        monitor: Option<(&mut crate::recording::monitor::Block, bool)>,
    ) -> Result<(), NotaResult> {
        self.render_block(
            renderer.session_track_count(),
            renderer.has_cue_audio() || monitor.is_some(),
            main,
            cue,
            tap,
            |main, cue, emit_meter| {
                if let Some((monitor, playing)) = monitor {
                    renderer.process_offline_with_monitor(
                        main,
                        cue.expect("Cue buffer for monitor render"),
                        emit_meter,
                        emit_session,
                        |track, _, output| monitor.render(track, output),
                        playing,
                    )
                } else if renderer.has_device_hybrid()
                    || (simulated_device && renderer.has_streamed_audio())
                {
                    renderer.process_device_observed(main, cue, emit_meter, emit_session)
                } else if simulated_device {
                    workers.process_simulated_device_observed(
                        renderer,
                        main,
                        cue,
                        emit_meter,
                        emit_session,
                    )
                } else {
                    workers.process_offline_observed(renderer, main, cue, emit_meter, emit_session)
                }
            },
        )
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(crate) fn render_hosted(
        &mut self,
        renderer: &mut ndms_engine::HostedOfflineRenderer,
        main: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
    ) -> Result<(), NotaResult> {
        self.render_block(
            renderer.session_track_count(),
            renderer.has_cue_audio(),
            main,
            cue,
            |_, _| {},
            |main, cue, emit_meter| renderer.process_observed(main, cue, emit_meter),
        )
    }

    fn render_block(
        &mut self,
        track_count: usize,
        needs_cue: bool,
        main: &mut [[f32; 2]],
        cue: Option<&mut [[f32; 2]]>,
        mut tap: impl FnMut(NodeId, &[[f32; 2]]),
        render: impl FnOnce(
            &mut [[f32; 2]],
            Option<&mut [[f32; 2]]>,
            &mut dyn FnMut(NodeId, u64, &[[f32; 2]]),
        ) -> Result<(), ndms_engine::RenderError>,
    ) -> Result<(), NotaResult> {
        self.tracks
            .try_reserve(track_count.saturating_sub(self.tracks.len()))
            .map_err(|_| NotaResult::Unknown)?;
        self.tracks.resize(track_count, Samples::default());
        let mut cue = match cue {
            Some(cue) if cue.len() != main.len() => return Err(NotaResult::InvalidArg),
            Some(cue) => Some(cue),
            None if needs_cue => {
                self.cue_buffer
                    .try_reserve(main.len().saturating_sub(self.cue_buffer.len()))
                    .map_err(|_| NotaResult::Unknown)?;
                self.cue_buffer.resize(main.len(), [0.0; 2]);
                Some(self.cue_buffer.as_mut_slice())
            }
            None => None,
        };
        self.tracks.fill(Samples::default());
        self.master = Samples::default();
        self.cue = Samples::default();
        let mut emit_meter = |node, _, block: &[[f32; 2]]| {
            if let NodeId::Track(index) = node
                && let Some(meter) = self.tracks.get_mut(index)
            {
                meter.add(block);
                tap(node, block);
            }
        };
        let result = render(main, cue.as_deref_mut(), &mut emit_meter);
        if result.is_err() {
            self.tracks.fill(Samples::default());
            return Err(NotaResult::Unknown);
        }
        tap(NodeId::Master, main);
        self.master.clamp_and_add(main);
        if let Some(cue) = cue {
            self.cue.clamp_and_add(cue);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn signed_zero_blocks_count_toward_rms_without_masking_other_frames() {
        let mut samples = Samples::default();
        samples.add(&[[0.5, -1.0]]);
        let mut quiet = [[-0.0, 0.0]; 127];
        samples.clamp_and_add(&mut quiet);
        assert_eq!(quiet[0][0].to_bits(), (-0.0_f32).to_bits());
        assert_eq!(samples.meter().rms_l, (0.25_f64 / 128.0).sqrt() as f32);
        samples.add(&[[0.0; 2]; 128]);
        assert_eq!(samples.meter().rms_r, 0.0625);
        for value in [1.25, f32::from_bits(1), f32::NEG_INFINITY, f32::NAN] {
            let mut frames = quiet;
            frames[126][1] = value;
            assert!(!ndms_media::is_silent(&frames));
            samples.clamp_and_add(&mut frames);
            let expected = if value.is_finite() {
                value.min(1.0)
            } else {
                0.0
            };
            assert_eq!(frames[126][1].to_bits(), expected.to_bits());
        }
        assert!(ndms_media::is_silent(&quiet));
        assert!(ndms_media::is_silent(&[]));
    }

    #[test]
    fn cue_meter_reports_routed_audio_with_or_without_caller_buffers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cue.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.125, -0.25]; 512],
        }
        .write_wav(&path)
        .unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        let directory = std::fs::canonicalize(directory.path()).unwrap();
        for enabled in [false, true] {
            let doc = ProjectDocument::new()
                .with_sample_file(&directory, &path)
                .unwrap()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[{"type":0, "cue":enabled, "audioClips":[
                        {"sample":path.to_str().unwrap(), "startBeat":0}
                    ]}]
                }))
                .unwrap();
            let mut meters = Meters::default();
            let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
            let original = render_meters(&mut meters, &mut renderer, None);
            let private_cue = meters.cue();
            renderer.seek(0);
            let mut cue = [[f32::NAN; 2]; 128];
            let explicit = render_meters(&mut meters, &mut renderer, Some(&mut cue));
            assert_eq!(
                original.map(|frame| frame.map(f32::to_bits)),
                explicit.map(|frame| frame.map(f32::to_bits))
            );
            let explicit_cue = meters.cue();
            assert_eq!(private_cue.peak_l.to_bits(), explicit_cue.peak_l.to_bits());
            assert_eq!(private_cue.peak_r.to_bits(), explicit_cue.peak_r.to_bits());
            assert_eq!(private_cue.rms_l.to_bits(), explicit_cue.rms_l.to_bits());
            assert_eq!(private_cue.rms_r.to_bits(), explicit_cue.rms_r.to_bits());
            assert_eq!(cue.iter().flatten().any(|value| *value != 0.0), enabled);
            assert_eq!(private_cue.peak_r > 0.0, enabled);
        }
    }

    fn render_meters(
        meters: &mut Meters,
        renderer: &mut Renderer,
        cue: Option<&mut [[f32; 2]]>,
    ) -> [[f32; 2]; 128] {
        let mut main = [[0.0; 2]; 128];
        meters
            .render(
                (renderer, &mut ndms_engine::RenderWorkers::default(), false),
                &mut main,
                cue,
                |_| {},
                |_, _| {},
                None,
            )
            .unwrap();
        main
    }
}
