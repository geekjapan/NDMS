// SPDX-License-Identifier: AGPL-3.0-only

use std::f64::consts::{PI, TAU};

use crate::{Audio, MediaError, allocate_frames, validate_frame};

impl Audio {
    /// Convert the sample rate offline using a Blackman-windowed sinc filter.
    /// The output count is rounded to the nearest frame and starts at source time zero.
    pub fn resample(&self, rate: u32) -> Result<Self, MediaError> {
        self.validate()?;
        if rate == 0 {
            return Err(MediaError::InvalidSampleRate(rate));
        }
        if rate == self.sample_rate {
            return Ok(self.clone());
        }

        let source_rate = u128::from(self.sample_rate);
        let target_rate = u128::from(rate);
        let count = ((self.frames.len() as u128) * target_rate + source_rate / 2) / source_rate;
        let count = usize::try_from(count).map_err(|_| MediaError::TooLarge)?;
        let mut frames = allocate_frames(count)?;
        let ratio = f64::from(rate) / f64::from(self.sample_rate);
        // Leave a transition band below the target Nyquist frequency when downsampling.
        let cutoff = if ratio < 1.0 { ratio * 0.94 } else { 1.0 };
        let radius = 32.0 / cutoff;
        let span = radius.ceil() as usize;
        for index in 0..count {
            let position = (index as u128) * source_rate;
            let center = (position / target_rate) as usize;
            let fraction = (position % target_rate) as f64 / f64::from(rate);
            let start = center.saturating_sub(span);
            let end = center
                .saturating_add(span)
                .saturating_add(1)
                .min(self.frames.len());
            let mut left = 0.0;
            let mut right = 0.0;
            let mut weight = 0.0;
            for (i, &[l, r]) in self.frames[start..end].iter().enumerate() {
                let distance = (start + i) as f64 - center as f64 - fraction;
                let window_position = distance / radius;
                if window_position.abs() > 1.0 {
                    continue;
                }
                let x = PI * cutoff * distance;
                let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
                let window = 0.42
                    + 0.5 * (PI * window_position).cos()
                    + 0.08 * (TAU * window_position).cos();
                let coefficient = window * sinc;
                left += f64::from(l) * coefficient;
                right += f64::from(r) * coefficient;
                weight += coefficient;
            }
            let samples = [(left / weight) as f32, (right / weight) as f32];
            validate_frame(samples, frames.len())?;
            frames.push(samples);
        }
        Ok(Self {
            sample_rate: rate,
            frames,
        })
    }
}
