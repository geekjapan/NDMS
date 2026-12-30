// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Strata. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod readback;
pub(crate) use readback::StrataReadback;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use super::parameter_index;
use crate::idle::QuietFrames;
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};

const DEFAULTS: [f32; 8] = [100.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0];
const NAMES: [&str; 8] = [
    "Feedback",
    "InputGain",
    "Speed",
    "Quantize",
    "CountIn",
    "SetTempo",
    "Reverse",
    "View",
];
const RANGES: [(f32, f32); 8] = [
    (0.0, 100.0),
    (-24.0, 24.0),
    (0.25, 4.0),
    (0.0, 2.0),
    (0.0, 1.0),
    (0.0, 1.0),
    (0.0, 1.0),
    (0.0, 1.0),
];
const LAYERS: usize = 8;
static NEXT_INSTANCE: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Empty,
    Recording,
    Playing,
    Overdub,
    Stopped,
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Record,
    Overdub,
    Play,
    Stop,
    Undo,
    Clear,
}

#[derive(Clone, Copy, Default)]
struct Layer {
    gain: f32,
    muted: bool,
    status: i32,
    start: usize,
    written: usize,
}

impl Layer {
    fn begin(&mut self, start: usize) {
        self.start = start;
        self.written = 0;
        self.gain = 0.0;
        self.muted = false;
        self.status = 0;
    }
}

struct Strata {
    quiet: QuietFrames,
    shared: Arc<StrataReadback>,
    params: [f32; 8],
    layers: [Layer; LAYERS],
    held_gains: [Option<f32>; LAYERS],
    rate: f64,
    mode: Mode,
    command: Option<Command>,
    layer_count: usize,
    length: usize,
    loop_bars: f64,
    position: f64,
    recorded: usize,
    count_left: f64,
    last_bpm: f64,
    last_beats: f64,
    bar_numerator: Option<u32>,
    first_loop_tempo: u32,
    instance: u32,
    /// Opened from the project and not heard yet.
    fresh: bool,
}

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let invalid = || EffectError::Invalid("Strata layer state".into());
    if spec.sample_rate > 384_000.0 {
        return Err(EffectError::Unsupported(
            "Strata sample rate above 384 kHz".into(),
        ));
    }
    let params = state.parameters(DEFAULTS)?;
    let rate = spec.sample_rate;
    if rate < 0.5 {
        return Err(EffectError::Unsupported(
            "Strata sample rate must be at least 0.5 Hz to encode layer state".into(),
        ));
    }
    let max_len = (rate * 16.0).round() as usize;
    let mut len = 0;
    let mut stride = 0;
    let mut bars = 1;
    let mut count = 0;
    let mut metadata = &[][..];
    let mut samples = &[][..];
    if let Some(bytes) = state.bytes.filter(|bytes| !bytes.is_empty()) {
        let header = bytes.get(..20).ok_or_else(invalid)?;
        let word = |offset| i32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        if word(0) != 1 {
            return Err(EffectError::Unsupported(format!(
                "Strata state version {}",
                word(0)
            )));
        }
        if word(4) <= 0 || word(8) < 0 || word(12) < 1 || !(0..=LAYERS as i32).contains(&word(16)) {
            return Err(invalid());
        }
        let native_len = word(8) as usize;
        // A loop saved at a higher rate keeps its first 16 seconds of frames.
        len = native_len.min(max_len);
        stride = native_len;
        bars = word(12);
        count = word(16) as usize;
        let metadata_end = 20 + count * 12;
        let expected_len = count
            .checked_mul(native_len)
            .and_then(|n| n.checked_mul(8))
            .and_then(|n| n.checked_add(metadata_end))
            .ok_or_else(invalid)?;
        if bytes.len() != expected_len {
            return Err(invalid());
        }
        metadata = &bytes[20..metadata_end];
        samples = &bytes[metadata_end..];
    }
    let shared = Arc::new(StrataReadback::new(rate.round() as u32, max_len)?);
    let mut layers = [Layer::default(); LAYERS];
    for (index, layer) in layers.iter_mut().enumerate() {
        if index >= count {
            continue;
        }
        let meta = &metadata[index * 12..][..12];
        let gain = f32::from_le_bytes(meta[..4].try_into().unwrap());
        let muted = i32::from_le_bytes(meta[4..8].try_into().unwrap());
        let status = i32::from_le_bytes(meta[8..].try_into().unwrap());
        if !gain.is_finite() || !(0..=1).contains(&muted) || !(0..=2).contains(&status) {
            return Err(invalid());
        }
        layer.gain = gain;
        layer.muted = muted != 0;
        layer.status = if status == 2 { 0 } else { status };
        layer.written = len;
        for (position, bytes) in samples[index * stride * 8..][..len * 8]
            .chunks_exact(8)
            .enumerate()
        {
            let frame = [
                f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                f32::from_le_bytes(bytes[4..].try_into().unwrap()),
            ];
            if frame.iter().any(|value| !value.is_finite()) {
                return Err(invalid());
            }
            shared.slots[index].write(position, frame);
        }
    }
    let mut result = Strata {
        quiet: QuietFrames::default(),
        params: DEFAULTS,
        layers,
        held_gains: [None; LAYERS],
        shared,
        rate,
        mode: if count > 0 {
            Mode::Stopped
        } else {
            Mode::Empty
        },
        command: None,
        layer_count: count,
        length: len,
        loop_bars: f64::from(bars),
        position: 0.0,
        recorded: 0,
        count_left: 0.0,
        last_bpm: 120.0,
        last_beats: 4.0,
        bar_numerator: None,
        first_loop_tempo: 0,
        instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
        fresh: true,
    };
    if let Some(bytes) = state.bytes {
        result.shared.opened_from(bytes);
    }
    for (index, value) in params.into_iter().enumerate() {
        result.set_parameter(index as u32, value);
    }
    result.shared.publish(&result, false);
    Ok(Box::new(result))
}

impl Strata {
    fn first_pass(&self) -> bool {
        self.mode == Mode::Recording && self.length == 0
    }

    fn recording(&self) -> bool {
        matches!(self.mode, Mode::Recording | Mode::Overdub)
    }

    fn finish_first(&mut self, bar: f64) {
        self.length = self.recorded.max(1);
        self.loop_bars = (self.length as f64 / bar.max(1.0)).round().max(1.0);
        let bpm = self.loop_bpm();
        self.first_loop_tempo = if self.params[5] > 0.5 && (20.0..=300.0).contains(&bpm) {
            (f64::from(bpm) * 100.0).round_ties_even() as u32
        } else {
            0
        };
        self.position = 0.0;
        self.recorded = 0;
    }

    fn loop_bpm(&self) -> f32 {
        if self.length == 0 {
            return 0.0;
        }
        (60.0 * self.last_beats * self.loop_bars * self.rate / self.length as f64) as f32
    }

    fn apply(&mut self, mut command: Command, bar: f64) {
        if self.first_pass() && self.count_left > 0.0 {
            if !matches!(command, Command::Stop | Command::Undo | Command::Clear) {
                return;
            }
            self.count_left = 0.0;
            command = Command::Clear;
        }
        if self.recording() || !matches!(command, Command::Play | Command::Stop) {
            self.shared.content_changed();
        }
        match command {
            Command::Record | Command::Overdub => {
                if self.layer_count == 0 {
                    self.first_loop_tempo = 0;
                    self.layers[0].begin(0);
                    self.mode = Mode::Recording;
                    self.layer_count = 1;
                    self.loop_bars = 1.0;
                    self.position = 0.0;
                    self.recorded = 0;
                    self.count_left = if self.params[4] > 0.5 { bar } else { 0.0 };
                    return;
                }
                if self.first_pass() {
                    self.finish_first(bar);
                    self.mode = Mode::Playing;
                    if command == Command::Record {
                        return;
                    }
                }
                if self.mode == Mode::Stopped {
                    self.position = 0.0;
                }
                if self.length > 0 && self.layer_count < LAYERS && !self.recording() {
                    self.layers[self.layer_count].begin(self.position as usize);
                    self.layer_count += 1;
                    self.recorded = 0;
                    self.mode = Mode::Overdub;
                }
            }
            Command::Play | Command::Stop => {
                if self.first_pass() {
                    self.finish_first(bar);
                }
                self.mode = if command == Command::Play {
                    Mode::Playing
                } else {
                    Mode::Stopped
                };
                if self.mode == Mode::Stopped {
                    self.position = 0.0;
                }
            }
            Command::Undo => {
                self.layer_count = self.layer_count.saturating_sub(1);
                if self.layer_count == 0 {
                    self.length = 0;
                    self.position = 0.0;
                    self.mode = Mode::Empty;
                } else if self.recording() {
                    self.mode = Mode::Playing;
                }
            }
            Command::Clear => {
                self.layer_count = 0;
                self.length = 0;
                self.position = 0.0;
                self.recorded = 0;
                self.mode = Mode::Empty;
            }
        }
    }

    fn advance(&self, step: f64) -> f64 {
        (self.position + step).rem_euclid(self.length as f64)
    }

    fn should_apply(
        &self,
        command: Command,
        quantize: u32,
        step: f64,
        bar: f64,
        beats: f64,
    ) -> bool {
        if quantize == 0
            || matches!(command, Command::Undo | Command::Clear)
            || matches!(self.mode, Mode::Empty | Mode::Stopped)
            || (self.length == 0 && (!self.first_pass() || self.count_left > 0.0))
        {
            return true;
        }
        if self.length == 0 {
            let step = if quantize == 1 { bar } else { bar / beats };
            return step > 0.0
                && ((self.recorded + 1) as f64 / step).floor()
                    != (self.recorded as f64 / step).floor();
        }
        let delta = if self.recording() { 1.0 } else { step };
        let next = self.advance(delta);
        let at_top = next == 0.0
            || if delta < 0.0 {
                next > self.position
            } else {
                next < self.position
            };
        if command == Command::Record || at_top {
            return at_top;
        }
        let bar = self.length as f64 / self.loop_bars;
        let grid = if quantize == 1 { bar } else { bar / beats };
        (self.position / grid).floor() != (next / grid).floor()
    }

    fn gains(&self) -> [f32; LAYERS] {
        let feedback = self.params[0] * 0.01;
        std::array::from_fn(|index| {
            let gain = self.held_gains[index].unwrap_or(self.layers[index].gain);
            10.0_f32.powf(gain / 20.0)
                * feedback.powi(self.layer_count.saturating_sub(1 + index) as i32)
        })
    }
}

impl Processor for Strata {
    fn set_bar_numerator(&mut self, numerator: u32) {
        self.bar_numerator = Some(numerator);
    }

    fn is_idle(&self) -> bool {
        self.quiet.elapsed(0)
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.fresh = false;
        let silent = crate::quiet_audio(frames);
        let gain = 10.0_f32.powf(self.params[1] / 20.0);
        let step = f64::from(self.params[2]) * if self.params[6] > 0.5 { -1.0 } else { 1.0 };
        let quantize = self.params[3].round() as u32;
        // Strata.cpp 57 and 114 at ea4778c2.
        let beats = self
            .bar_numerator
            .map_or(context.beats_per_bar, f64::from)
            .max(1.0);
        self.last_bpm = context.bpm;
        self.last_beats = beats;
        let bar = if context.bpm > 1.0 {
            (60.0 / context.bpm) * self.rate * beats
        } else {
            0.0
        };
        let mut gains = self.gains();
        let recording_at_start = self.recording();
        let mut editing = false;
        for frame in frames.iter_mut() {
            if let Some(command) = self.command
                && self.should_apply(command, quantize, step, bar, beats)
            {
                self.shared.begin_edit();
                editing = true;
                self.apply(command, bar);
                self.command = None;
                gains = self.gains();
            }
            let input = frame.map(|sample| sample * gain);
            let recording = self.recording() && self.count_left <= 0.0;
            let position = self.position as usize;
            if recording {
                let layer = &mut self.layers[self.layer_count - 1];
                self.shared.slots[self.layer_count - 1].write(position, input);
                layer.written += 1;
            }
            let mut wet = [0.0; 2];
            if !matches!(self.mode, Mode::Empty | Mode::Stopped) && self.length > 0 {
                let fraction = self.position.fract();
                let next = (position + 1) % self.length;
                let count = self.layer_count - usize::from(self.recording());
                for ((layer, slot), gain) in self.layers[..count]
                    .iter()
                    .zip(&self.shared.slots)
                    .zip(gains)
                {
                    if layer.muted {
                        continue;
                    }
                    let a = slot.sample(layer, position, self.length);
                    let b = slot.sample(layer, next, self.length);
                    for channel in 0..2 {
                        wet[channel] += (f64::from(a[channel])
                            + fraction * f64::from(b[channel] - a[channel]))
                            as f32
                            * gain;
                    }
                }
            }
            *frame = [input[0] + wet[0], input[1] + wet[1]];
            if self.first_pass() {
                if self.count_left > 0.0 {
                    self.count_left -= 1.0;
                } else {
                    self.recorded += 1;
                    self.position = self.recorded as f64;
                    if self.recorded >= self.shared.slots[0].samples.len() - 1 {
                        self.shared.content_changed();
                        self.finish_first(bar);
                        self.mode = Mode::Playing;
                    }
                }
            } else if self.length > 0 && !matches!(self.mode, Mode::Empty | Mode::Stopped) {
                self.position = self.advance(if recording { 1.0 } else { step });
                if recording {
                    self.recorded += 1;
                    if self.recorded == self.length {
                        self.shared.content_changed();
                        self.mode = Mode::Playing;
                    }
                }
            }
        }
        let still = matches!(self.mode, Mode::Empty | Mode::Stopped) || self.layer_count == 0;
        self.quiet.observe(
            frames.len(),
            silent && still && self.command.is_none() && crate::quiet_audio(frames),
        );
        if editing || recording_at_start {
            self.shared.publish(self, editing);
        }
    }

    /// The stored loop is in both graphs, so only a playing processor has to move.
    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(previous) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        let playing = previous.mode == Mode::Playing || previous.command.is_some();
        if !playing
            || self.rate != previous.rate
            || (self.length, self.layer_count) != (previous.length, previous.layer_count)
        {
            return false;
        }
        std::mem::swap(&mut self.shared, &mut previous.shared);
        previous.shared.publish(previous, false);
        true
    }

    fn free_running(&self) -> bool {
        true
    }

    fn continue_loop_from(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(running) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        if !self.fresh
            || running.fresh
            || self.rate != running.rate
            || running.layer_count == 0
            || running.recording()
            || !self.shared.same_saved_loop(&running.shared)
        {
            return false;
        }
        std::mem::swap(self, running);
        // The edited project owns the parameters.
        std::mem::swap(&mut self.params, &mut running.params);
        self.quiet = QuietFrames::default();
        running.shared.follow(&self.shared);
        true
    }

    fn has_pending_update(&self) -> bool {
        self.command.is_some() || self.recording()
    }

    fn sounds_without_input(&self) -> bool {
        self.length > 0 && matches!(self.mode, Mode::Playing | Mode::Overdub)
    }

    fn reset(&mut self) {
        self.quiet = QuietFrames::default();
        self.shared.begin_edit();
        if self.recording() {
            self.shared.content_changed();
        }
        if self.first_pass() {
            if self.recorded > 0 {
                let bar = if self.last_bpm > 1.0 {
                    60.0 / self.last_bpm * self.rate * self.last_beats
                } else {
                    self.rate * 2.0
                };
                self.finish_first(bar);
            } else {
                self.layer_count = 0;
            }
        }
        self.command = None;
        self.count_left = 0.0;
        self.position = 0.0;
        self.mode = if self.layer_count > 0 {
            Mode::Stopped
        } else {
            Mode::Empty
        };
        self.shared.publish(self, true);
    }

    fn tail_frames(&self) -> u64 {
        if self.mode == Mode::Playing && self.layer_count > 0 {
            u64::MAX
        } else {
            0
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Sections(&[
            6, 9, 12, 15, 18, 21, 24, 27, 30, 34, 35,
        ]))
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let mode = match self.mode {
            Mode::Empty => 0.0,
            Mode::Recording => 1.0,
            Mode::Playing => 2.0,
            Mode::Overdub => 3.0,
            Mode::Stopped => 4.0,
        };
        let length = self.length as f64;
        let phase = if length > 0.0 {
            self.position / length
        } else {
            0.0
        };
        let rec_progress = if length > 0.0 {
            (self.recorded as f64 / length).min(1.0)
        } else {
            0.0
        };
        let rec_layer = if self.recording() {
            self.layer_count as f32 - 1.0
        } else {
            -1.0
        };
        output[..6].copy_from_slice(&[
            mode,
            self.loop_bars as f32,
            phase as f32,
            self.layer_count as f32,
            rec_layer,
            rec_progress as f32,
        ]);
        for (index, (layer, data)) in self
            .layers
            .iter()
            .zip(output[6..30].chunks_exact_mut(3))
            .enumerate()
        {
            let recording = self.recording() && index + 1 == self.layer_count;
            data.copy_from_slice(&[
                if recording { 2.0 } else { layer.status as f32 },
                layer.gain,
                f32::from(u8::from(layer.muted)),
            ]);
        }
        let count = if self.count_left > 0.0 && self.last_bpm > 1.0 {
            (self.count_left * self.last_bpm / (60.0 * self.rate)).ceil()
        } else {
            0.0
        };
        let pending = match self.command {
            None => -1.0,
            Some(Command::Record) => 0.0,
            Some(Command::Overdub) => 1.0,
            Some(Command::Play) => 2.0,
            Some(Command::Stop) => 3.0,
            Some(Command::Undo) => 4.0,
            Some(Command::Clear) => 5.0,
        };
        output[30..].copy_from_slice(&[
            count as f32,
            self.loop_bpm(),
            self.last_beats as f32,
            pending,
            self.instance as f32,
        ]);
    }

    fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.shared.wave(layer, output)
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(crate::LayerWaves::from_strata(self.shared.clone()))
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.shared.state(None)
    }

    fn device_action(&mut self, id: u32, index: i32, value: f32) -> bool {
        self.command = match id {
            0 => Some(Command::Record),
            1 => Some(Command::Overdub),
            2 => Some(Command::Play),
            3 => Some(Command::Stop),
            4 => Some(Command::Undo),
            5 => Some(Command::Clear),
            6 | 7 => {
                let Some(layer) = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.layers.get_mut(i))
                else {
                    return false;
                };
                if !value.is_finite() {
                    return false;
                }
                self.shared.begin_edit();
                self.shared.content_changed();
                if id == 6 {
                    layer.muted = value > 0.5;
                } else {
                    layer.gain = value;
                }
                self.shared.publish(self, true);
                return true;
            }
            _ => return false,
        };
        self.quiet = QuietFrames::default();
        self.shared.publish(self, false);
        true
    }

    fn hold_layer_gain(&mut self, layer: usize, gain_db: Option<f32>) {
        if let Some(held) = self.held_gains.get_mut(layer) {
            *held = gain_db;
        }
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self.params.get_mut(index as usize) {
            let (lo, hi) = RANGES[index as usize];
            *parameter = value.clamp(lo, hi);
            self.quiet = QuietFrames::default();
        }
    }
}
