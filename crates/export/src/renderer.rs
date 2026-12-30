// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{ParallelOfflineRenderer, RenderError, Renderer};

/// A freshly prepared stereo arrangement renderer for offline export.
pub trait ExportRenderer {
    fn sample_rate(&self) -> f64;
    fn position(&self) -> u64;
    fn duration_frames(&self) -> u64;

    /// Reject renderers that cannot guarantee offline processing.
    fn validate_for_export(&self) -> Result<(), RenderError> {
        Ok(())
    }

    /// Start from silence at a frame and its signed distance from the song position.
    fn seek(&mut self, _frame: u64, _phase: f64) -> Result<(), RenderError> {
        Err(RenderError::Unsupported {
            location: "Offline output".into(),
            feature: "a range that starts after the song's first frame".into(),
        })
    }

    /// Advance by the exact output frame count. Processing failures must be reported.
    fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError>;
}

impl ExportRenderer for Renderer {
    fn sample_rate(&self) -> f64 {
        Renderer::sample_rate(self)
    }

    fn position(&self) -> u64 {
        Renderer::position(self)
    }

    fn duration_frames(&self) -> u64 {
        Renderer::duration_frames(self)
    }

    fn seek(&mut self, frame: u64, phase: f64) -> Result<(), RenderError> {
        self.seek_with_phase(frame, phase, false);
        Ok(())
    }

    fn validate_for_export(&self) -> Result<(), RenderError> {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if self.hosted_telemetry().inserts != 0 {
            return Err(RenderError::Unsupported {
                location: "Offline output".into(),
                feature: "a live hosted insert; prepare an isolated offline instance".into(),
            });
        }
        Ok(())
    }

    fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
        self.process_offline(output)
    }
}

impl ExportRenderer for ParallelOfflineRenderer {
    fn sample_rate(&self) -> f64 {
        f64::from(self.sample_rate())
    }

    fn position(&self) -> u64 {
        self.position()
    }

    fn duration_frames(&self) -> u64 {
        self.duration_frames()
    }

    fn seek(&mut self, frame: u64, phase: f64) -> Result<(), RenderError> {
        self.seek_with_phase(frame, phase);
        Ok(())
    }

    fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
        self.process(output)
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl ExportRenderer for ndms_engine::HostedOfflineRenderer {
    fn sample_rate(&self) -> f64 {
        ndms_engine::HostedOfflineRenderer::sample_rate(self)
    }

    fn position(&self) -> u64 {
        ndms_engine::HostedOfflineRenderer::position(self)
    }

    fn duration_frames(&self) -> u64 {
        ndms_engine::HostedOfflineRenderer::duration_frames(self)
    }

    fn seek(&mut self, frame: u64, phase: f64) -> Result<(), RenderError> {
        self.seek_with_phase(frame, phase)
    }

    fn render_block(&mut self, output: &mut [[f32; 2]]) -> Result<(), RenderError> {
        self.process(output)
    }
}
