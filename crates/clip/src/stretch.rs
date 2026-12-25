// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Signalsmith setup and cache feed from WarpStream.cpp at Nota ea4778c2.

use audio_stretch::{AudioInput, AudioOutput, AudioStretch};
use ndms_media::Audio;

use crate::{ClipError, invalid, warp::WarpPlan};

const BLOCK: usize = 16_384;
const MAX_RATIO: f64 = 4.0;
const INPUT_LIMIT: usize = BLOCK * 4 + 8192;
const MAX_CACHE_FRAMES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    Beats,
    Tones,
    Texture,
    Complex,
    ComplexPro,
}

pub(crate) fn render(
    audio: &Audio,
    channels: u16,
    device_rate: u32,
    pitch: f32,
    mode: Mode,
    plan: &WarpPlan,
) -> Result<Vec<[f32; 2]>, ClipError> {
    if plan.cache_frames == 0 {
        return Ok(Vec::new());
    }
    if !(1000..=768_000).contains(&device_rate) {
        return Err(invalid("sample rate exceeds stretch cache limits"));
    }
    let length = usize::try_from(plan.cache_frames)
        .ok()
        .filter(|&length| length <= MAX_CACHE_FRAMES)
        .ok_or_else(|| invalid("stretch cache exceeds the clip frame limit"))?;
    let output_rate = f64::from(device_rate);
    let rate_ratio = f64::from(audio.sample_rate) / output_rate;
    let pitch_factor = ((f64::from(pitch) / 12.0).exp2() * rate_ratio) as f32;
    if !(0.001..=1000.0).contains(&pitch_factor) {
        return Err(invalid("pitch exceeds the supported stretch range"));
    }

    let channels = usize::from(channels);
    let mut stretch = AudioStretch::<f32>::with_seed(0);
    match mode {
        Mode::Beats => stretch.configure(
            channels,
            (output_rate * 0.06) as usize,
            (output_rate * 0.012) as usize,
            false,
        ),
        Mode::Tones => stretch.configure(
            channels,
            (output_rate * 0.10) as usize,
            (output_rate * 0.025) as usize,
            false,
        ),
        Mode::Texture => stretch.configure(
            channels,
            (output_rate * 0.22) as usize,
            (output_rate * 0.055) as usize,
            false,
        ),
        Mode::Complex | Mode::ComplexPro => {
            stretch.preset_default(channels, device_rate as f32, false)
        }
    }
    stretch.set_transpose_factor(pitch_factor, 0.0);
    if matches!(mode, Mode::ComplexPro) {
        stretch.set_formant_factor(rate_ratio as f32, true);
    }

    let mut cache = Vec::new();
    cache
        .try_reserve_exact(length)
        .map_err(|_| invalid("unable to allocate the stretch cache"))?;
    cache.resize(length, [0.0; 2]);

    let source_at = |frame| plan.stream_source_at(frame, audio.frames.len());
    let ratio_span = plan.ratio_span();
    let start = source_at(0.0);
    let probe = (source_at(ratio_span) - start) / ratio_span;
    let ratio = if probe > 0.0 { probe } else { 1.0 }.clamp(1.0 / MAX_RATIO, MAX_RATIO);
    let lookahead = (stretch.input_latency()
        + (ratio * stretch.output_latency() as f64).ceil() as usize)
        .clamp(1, INPUT_LIMIT);
    let mut input = Input {
        frames: &audio.frames,
        start: start.round() as i64,
        reversed: plan.reverse_source(),
        channels,
    };
    stretch.output_seek(&input, lookahead);
    input.start += lookahead as i64;
    let lead = input.start as f64 - start;
    let mut next_frame = 0;
    for chunk in cache.chunks_mut(BLOCK) {
        next_frame += chunk.len();
        let source_end = (source_at(next_frame as f64) + lead).round() as i64;
        let input_length = (source_end - input.start).clamp(0, INPUT_LIMIT as i64) as usize;
        let frames = chunk.len();
        stretch.process(
            &input,
            input_length,
            &mut Output {
                frames: chunk,
                channels,
            },
            frames,
        );
        input.start += input_length as i64;
    }

    if cache.iter().flatten().any(|value| !value.is_finite()) {
        return Err(invalid("stretch generated non-finite samples"));
    }
    Ok(cache)
}

struct Input<'a> {
    frames: &'a [[f32; 2]],
    start: i64,
    reversed: bool,
    channels: usize,
}

impl AudioInput<f32> for Input<'_> {
    fn channels(&self) -> usize {
        self.channels
    }

    fn sample(&self, channel: usize, offset: usize) -> f32 {
        let frame = self.start + offset as i64;
        let frame = if self.reversed {
            self.frames.len() as i64 - 1 - frame
        } else {
            frame
        };
        self.frames
            .get(frame as usize)
            .map_or(0.0, |sample| sample[channel])
    }
}

struct Output<'a> {
    frames: &'a mut [[f32; 2]],
    channels: usize,
}

impl AudioOutput<f32> for Output<'_> {
    fn channels(&self) -> usize {
        self.channels
    }

    fn sample(&self, channel: usize, frame: usize) -> f32 {
        self.frames[frame][channel]
    }

    fn set_sample(&mut self, channel: usize, frame: usize, value: f32) {
        self.frames[frame][channel] = value;
        if self.channels == 1 {
            self.frames[frame][1] = value;
        }
    }
}
