// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Signalsmith setup and cache feed from WarpStream.cpp at Nota ea4778c2.

use std::{ffi::c_void, ptr::NonNull};

use crate::{
    ClipError, invalid,
    warp::{WarpPlan, WarpSource},
};

const BLOCK: usize = 16_384;
const MAX_RATIO: f64 = 4.0;
const INPUT_LIMIT: usize = BLOCK * 4 + 8192;
pub(crate) const MAX_CACHE_FRAMES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Beats,
    Tones,
    Texture,
    Complex,
    ComplexPro,
}

pub(crate) fn render(
    audio: &WarpSource,
    channels: u16,
    device_rate: u32,
    pitch: f32,
    mode: Mode,
    plan: &WarpPlan,
) -> Result<Vec<[f32; 2]>, ClipError> {
    if plan.cache_frames == 0 {
        return Ok(Vec::new());
    }
    let mut work = Work::new(audio, channels, device_rate, pitch, mode, plan)?;
    work.step(audio, plan, usize::MAX)?;
    Ok(work.finish())
}

pub(crate) struct Work {
    stretch: Stretch,
    samples: Vec<[f32; 2]>,
    channels: u16,
    source: i64,
    lead: f64,
    written: usize,
    input_scratch: Vec<[f32; 2]>,
}

impl Work {
    pub(crate) fn new(
        audio: &WarpSource,
        channels: u16,
        device_rate: u32,
        pitch: f32,
        mode: Mode,
        plan: &WarpPlan,
    ) -> Result<Self, ClipError> {
        if !(1000..=768_000).contains(&device_rate) {
            return Err(invalid("sample rate exceeds stretch cache limits"));
        }
        let length = usize::try_from(plan.cache_frames)
            .ok()
            .filter(|&length| length <= MAX_CACHE_FRAMES)
            .ok_or_else(|| invalid("stretch cache exceeds the clip frame limit"))?;
        let output_rate = f64::from(device_rate);
        let rate_ratio = f64::from(audio.sample_rate()) / output_rate;
        let pitch_factor = ((f64::from(pitch) / 12.0).exp2() * rate_ratio) as f32;
        if !(0.001..=1000.0).contains(&pitch_factor) {
            return Err(invalid("pitch exceeds the supported stretch range"));
        }

        let (window, hop) = match mode {
            Mode::Beats => (0.06, 0.012),
            Mode::Tones => (0.10, 0.025),
            Mode::Texture => (0.22, 0.055),
            Mode::Complex | Mode::ComplexPro => (0.12, 0.03),
        };
        let formant = if matches!(mode, Mode::ComplexPro) {
            rate_ratio as f32
        } else {
            0.0
        };
        let mut stretch = Stretch::new(
            i32::from(channels),
            (output_rate * window) as i32,
            (output_rate * hop) as i32,
            pitch_factor,
            formant,
        )?;

        let mut samples = Vec::new();
        samples
            .try_reserve_exact(length)
            .map_err(|_| invalid("unable to allocate the stretch cache"))?;
        samples.resize(length, [0.0; 2]);

        let source_at = |frame| plan.stream_source_at(frame, audio.frames());
        let ratio_span = plan.ratio_span();
        let start = source_at(0.0);
        let probe = (source_at(ratio_span) - start) / ratio_span;
        let ratio = if probe > 0.0 { probe } else { 1.0 }.clamp(1.0 / MAX_RATIO, MAX_RATIO);
        let lookahead = (stretch.input_latency()
            + (ratio * stretch.output_latency() as f64).ceil() as usize)
            .clamp(1, INPUT_LIMIT);
        let mut input_scratch = Vec::new();
        let reversed = plan.reverse_source();
        let start_frame = start.round() as i64;
        let input = Input::prepare(audio, start_frame, reversed, lookahead, &mut input_scratch)?;
        stretch.seek(&input, lookahead)?;
        let next = start_frame + lookahead as i64;
        Ok(Self {
            stretch,
            samples,
            channels,
            source: next,
            lead: next as f64 - start,
            written: 0,
            input_scratch,
        })
    }

    pub(crate) fn written(&self) -> usize {
        self.written
    }

    pub(crate) fn step(
        &mut self,
        audio: &WarpSource,
        plan: &WarpPlan,
        budget: usize,
    ) -> Result<(), ClipError> {
        let start = self.written;
        let end = self.samples.len().min(start.saturating_add(budget));
        for chunk in self.samples[start..end].chunks_mut(BLOCK) {
            let next = self.written + chunk.len();
            let source_end =
                (plan.stream_source_at(next as f64, audio.frames()) + self.lead).round() as i64;
            let input_length = (source_end - self.source).clamp(0, INPUT_LIMIT as i64) as usize;
            let input = Input::prepare(
                audio,
                self.source,
                plan.reverse_source(),
                input_length,
                &mut self.input_scratch,
            )?;
            self.stretch.process(&input, input_length, chunk)?;
            if self.channels == 1 {
                for frame in chunk.iter_mut() {
                    frame[1] = frame[0];
                }
            }
            if chunk.iter().flatten().any(|value| !value.is_finite()) {
                return Err(invalid("stretch generated non-finite samples"));
            }
            self.source += input_length as i64;
            self.written = next;
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Vec<[f32; 2]> {
        self.samples
    }
}

struct Input<'a> {
    frames: &'a [[f32; 2]],
    start: i64,
    reversed: bool,
}

impl<'a> Input<'a> {
    fn prepare(
        audio: &'a WarpSource,
        start: i64,
        reversed: bool,
        count: usize,
        scratch: &'a mut Vec<[f32; 2]>,
    ) -> Result<Self, ClipError> {
        let (frames, start) = match audio {
            WarpSource::Memory(audio) => (&audio.frames[..], start),
            WarpSource::Disk(audio) => {
                let len = audio.frames as i64;
                let first = start.clamp(0, len);
                let end = (start + count as i64).clamp(first, len);
                let count = (end - first) as usize;
                let offset = if reversed { len - end } else { first } as usize;
                scratch.resize(count, [0.0; 2]);
                if count != 0 {
                    let read = audio
                        .read_frames(offset, scratch)
                        .map_err(|error| invalid(format!("cannot read stretch input: {error}")))?;
                    if read != count {
                        return Err(invalid("truncated stretch input"));
                    }
                }
                (&scratch[..], start - first)
            }
        };
        Ok(Self {
            frames,
            start,
            reversed,
        })
    }
}

struct Stretch(NonNull<c_void>);

// SAFETY: The bridge owns an isolated DSP object with no thread-affine state.
// Its sole owner can move between control threads; processing requires &mut self.
unsafe impl Send for Stretch {}

impl Stretch {
    fn new(
        channels: i32,
        window: i32,
        hop: i32,
        pitch: f32,
        formant: f32,
    ) -> Result<Self, ClipError> {
        // Inputs are bounded by render. The bridge catches exceptions and returns null on failure.
        let pointer = unsafe { ndms_stretch_create(channels, window, hop, pitch, formant) };
        NonNull::new(pointer)
            .map(Self)
            .ok_or_else(|| invalid("unable to configure the stretch processor"))
    }

    fn input_latency(&self) -> usize {
        // The pointer remains valid until this owned handle is dropped.
        unsafe { ndms_stretch_input_latency(self.0.as_ptr()) as usize }
    }

    fn output_latency(&self) -> usize {
        // The pointer remains valid until this owned handle is dropped.
        unsafe { ndms_stretch_output_latency(self.0.as_ptr()) as usize }
    }

    fn seek(&mut self, input: &Input<'_>, count: usize) -> Result<(), ClipError> {
        // The bridge reads the borrowed input only during the call and zero pads outside it.
        let success = unsafe {
            ndms_stretch_seek(
                self.0.as_ptr(),
                input.frames.as_ptr(),
                input.frames.len() as i64,
                input.start,
                input.reversed,
                count as i32,
            )
        };
        success
            .then_some(())
            .ok_or_else(|| invalid("unable to seek the stretch processor"))
    }

    fn process(
        &mut self,
        input: &Input<'_>,
        count: usize,
        output: &mut [[f32; 2]],
    ) -> Result<(), ClipError> {
        // The bridge reads the input and writes exactly the given output length.
        // The block sizes fit in i32, and the bridge retains neither slice.
        let success = unsafe {
            ndms_stretch_process(
                self.0.as_ptr(),
                input.frames.as_ptr(),
                input.frames.len() as i64,
                input.start,
                input.reversed,
                count as i32,
                output.as_mut_ptr(),
                output.len() as i32,
            )
        };
        success
            .then_some(())
            .ok_or_else(|| invalid("unable to render the stretch cache"))
    }
}

impl Drop for Stretch {
    fn drop(&mut self) {
        // This handle exclusively owns the processor from ndms_stretch_create.
        unsafe { ndms_stretch_destroy(self.0.as_ptr()) };
    }
}

unsafe extern "C" {
    fn ndms_stretch_create(
        channels: i32,
        window: i32,
        hop: i32,
        pitch: f32,
        formant: f32,
    ) -> *mut c_void;
    fn ndms_stretch_destroy(stretch: *mut c_void);
    fn ndms_stretch_input_latency(stretch: *const c_void) -> i32;
    fn ndms_stretch_output_latency(stretch: *const c_void) -> i32;
    fn ndms_stretch_seek(
        stretch: *mut c_void,
        source: *const [f32; 2],
        length: i64,
        start: i64,
        reverse: bool,
        input_size: i32,
    ) -> bool;
    fn ndms_stretch_process(
        stretch: *mut c_void,
        source: *const [f32; 2],
        length: i64,
        start: i64,
        reverse: bool,
        input_size: i32,
        output: *mut [f32; 2],
        output_size: i32,
    ) -> bool;
}
