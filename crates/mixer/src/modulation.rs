// SPDX-License-Identifier: AGPL-3.0-only
// Modulation and CV control timing adapted from Nota's Modulation.cpp,
// EngineModulationApply.cpp, EngineScopeTrace.cpp, and RenderBlockLoop.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use thiserror::Error;

pub const CONTROL_FRAMES: usize = 64;
pub const SCOPE_CAPACITY: usize = 8192;
pub const SCOPE_READABLE: usize = SCOPE_CAPACITY - 256;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signals {
    /// Previous segment's post-fader stereo RMS averaged across channels.
    pub level: f32,
    pub midi_gate: bool,
    pub midi_velocity: f32,
    pub midi_note: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Lfo,
    Envelope,
    MidiToCv,
    Adsr,
    Macro,
    Math,
    Scope,
}

#[derive(Clone, Copy, Debug)]
pub struct Modulator {
    pub kind: Kind,
    pub strip: usize,
    pub waveform: i32,
    pub tempo_sync: bool,
    pub rate_hz: f32,
    pub rate_beats: f32,
    pub depth: f32,
    pub phase: f32,
    pub attack_ms: f32,
    pub decay_ms: f32,
    pub release_ms: f32,
    pub sustain: f32,
    pub offset: f32,
    pub input_a: Option<usize>,
    pub input_b: Option<usize>,
}

impl Default for Modulator {
    fn default() -> Self {
        Self {
            kind: Kind::Lfo,
            strip: 0,
            waveform: 0,
            tempo_sync: true,
            rate_hz: 1.0,
            rate_beats: 0.5,
            depth: 1.0,
            phase: 0.0,
            attack_ms: 10.0,
            decay_ms: 200.0,
            release_ms: 120.0,
            sustain: 0.7,
            offset: 0.0,
            input_a: None,
            input_b: None,
        }
    }
}

impl Modulator {
    /// An LFO or Macro has a value before its first render.
    pub fn stateless_value(&self, beat: f64, seconds: f64) -> Option<f32> {
        match self.kind {
            Kind::Lfo => Some(lfo(self, beat, seconds)),
            Kind::Macro => Some(self.depth),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Modulator(usize),
    Parameter(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Add,
    Multiply,
    Override,
}

#[derive(Clone, Copy, Debug)]
pub struct Parameter {
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub source: Source,
    pub target: usize,
    pub base: f32,
    pub depth: f32,
    pub mode: Mode,
}

impl Link {
    fn output(&self, input: f32, parameter: Parameter) -> f32 {
        let span = parameter.max - parameter.min;
        let value = match self.mode {
            Mode::Add => self.base + self.depth * input * span,
            Mode::Multiply => self.base * (1.0 + self.depth * input),
            Mode::Override => {
                let target = parameter.min + (input * 0.5 + 0.5) * span;
                self.base + self.depth * (target - self.base)
            }
        };
        value.clamp(parameter.min, parameter.max)
    }

    /// The inclusive extremes this cable can write to its target.
    pub fn reach(&self, modulators: &[Modulator], parameter: Parameter) -> [f32; 2] {
        let input = match self.source {
            Source::Parameter(_) => [0.0, 1.0],
            Source::Modulator(index) => match modulators.get(index) {
                Some(source) if source.kind == Kind::Lfo => [-source.depth, source.depth],
                Some(source) if source.kind == Kind::Macro => [source.depth; 2],
                _ => return [parameter.min, parameter.max],
            },
        };
        let [a, b] = input.map(|input| self.output(input, parameter));
        [a.min(b), a.max(b)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub frames: usize,
    /// The caller advances modulator state once, for the full control interval.
    pub tick: bool,
    pub beat: f64,
    pub seconds: f64,
}

#[derive(Debug, Default)]
pub struct Timing {
    remaining: usize,
    beat: f64,
    seconds: f64,
}

impl Timing {
    /// Limit a render segment to the remaining control interval. A transport chase
    /// starts a fresh interval. Other segment boundaries retain the held clock.
    pub fn segment(&mut self, limit: usize, chase: bool, beat: f64, seconds: f64) -> Segment {
        let tick = limit != 0 && (chase || self.remaining == 0);
        if tick {
            self.remaining = CONTROL_FRAMES;
            self.beat = beat;
            self.seconds = seconds;
        }
        let frames = limit.min(self.remaining);
        self.remaining -= frames;
        Segment {
            frames,
            tick,
            beat: self.beat,
            seconds: self.seconds,
        }
    }
}

#[derive(Debug, Error)]
pub enum ModulationError {
    #[error("invalid CV parameter or link range")]
    InvalidRange,
    #[error("unresolved CV source, target, or Math/Scope input")]
    InvalidEndpoint,
    #[error("invalid modulator settings")]
    InvalidModulator,
    #[error("CV apply needs a value for every prepared parameter")]
    ParameterCount,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScopeSample {
    pub value: f32,
    pub delta_seconds: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScopeTrace {
    pub count: usize,
    pub triggered: bool,
}

/// Project one held or live scope window into normalized horizontal coordinates.
/// The adjacent sample outside either edge is retained to connect the trace.
pub fn scope_trace(
    history: &[ScopeSample],
    window: f64,
    trigger: bool,
    x: &mut [f64],
    y: &mut [f32],
) -> ScopeTrace {
    let capacity = x.len().min(y.len());
    if history.len() < 2 || capacity == 0 || !window.is_finite() || window <= 0.0 {
        return ScopeTrace::default();
    }
    let mut age = 0.0;
    let mut crossing = None;
    if trigger {
        for right in (1..history.len()).rev() {
            let span = f64::from(history[right].delta_seconds);
            let previous = age + span;
            let left_value = history[right - 1].value;
            let right_value = history[right].value;
            if left_value < 0.0 && right_value >= 0.0 {
                let fraction = f64::from(-left_value) / f64::from(right_value - left_value);
                let origin = previous - fraction * span;
                if origin >= window {
                    crossing = Some((right - 1, origin, previous));
                    break;
                }
            }
            age = previous;
        }
    }
    let (start, origin, mut age) = crossing.unwrap_or_else(|| {
        let mut start = history.len() - 1;
        let mut age = 0.0;
        while start > 0 && age < window {
            age += f64::from(history[start].delta_seconds);
            start -= 1;
        }
        (start, window, age)
    });
    let triggered = crossing.is_some();
    let mut count = 0;
    for (offset, sample) in history[start..].iter().take(capacity).enumerate() {
        if offset > 0 {
            age -= f64::from(sample.delta_seconds);
        }
        let coordinate = if triggered {
            (origin - age) / window
        } else {
            1.0 - age / window
        };
        x[offset] = coordinate;
        y[offset] = sample.value;
        count += 1;
        if triggered && coordinate >= 1.0 {
            break;
        }
    }
    ScopeTrace { count, triggered }
}

#[derive(Debug)]
struct Scope {
    data: Box<[AtomicU64]>,
    written: AtomicU64,
    reset_at: AtomicU64,
}

impl Scope {
    fn new() -> Self {
        Self {
            data: std::iter::repeat_with(AtomicU64::default)
                .take(SCOPE_CAPACITY)
                .collect(),
            written: AtomicU64::new(0),
            reset_at: AtomicU64::new(0),
        }
    }

    fn push(&self, value: f32, delta_seconds: f32) {
        let index = self.written.load(Ordering::Relaxed);
        let sample = (u64::from(delta_seconds.to_bits()) << 32) | u64::from(value.to_bits());
        self.data[index as usize % SCOPE_CAPACITY].store(sample, Ordering::Relaxed);
        self.written.store(index.wrapping_add(1), Ordering::Release);
    }

    fn read(&self, out: &mut [ScopeSample]) -> usize {
        let reset_at = self.reset_at.load(Ordering::Acquire);
        let written = self.written.load(Ordering::Acquire);
        let available = written.wrapping_sub(reset_at).min(SCOPE_READABLE as u64);
        let count = (available as usize).min(out.len());
        let start = written.wrapping_sub(count as u64);
        for (index, sample) in out[..count].iter_mut().enumerate() {
            let slot = start.wrapping_add(index as u64) as usize % SCOPE_CAPACITY;
            let bits = self.data[slot].load(Ordering::Acquire);
            *sample = ScopeSample {
                value: f32::from_bits(bits as u32),
                delta_seconds: f32::from_bits((bits >> 32) as u32),
            };
        }
        let advanced = self.written.load(Ordering::Acquire).wrapping_sub(written);
        if advanced >= (SCOPE_CAPACITY - count) as u64
            || self.reset_at.load(Ordering::Acquire) != reset_at
        {
            0
        } else {
            count
        }
    }

    fn reset(&self) {
        self.reset_at
            .store(self.written.load(Ordering::Relaxed), Ordering::Release);
    }
}

/// A read-only handle for the control thread. Graph preparation creates the
/// sample ring and the render thread is its single writer.
#[derive(Clone, Debug)]
pub struct ScopeObserver(Arc<Scope>);

impl ScopeObserver {
    pub fn read(&self, output: &mut [ScopeSample]) -> usize {
        self.0.read(output)
    }
}

#[derive(Clone, Debug)]
pub struct ValueObserver(Arc<AtomicU32>);

impl ValueObserver {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum Stage {
    #[default]
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Debug, Default)]
struct State {
    value: f32,
    stage: Stage,
    gate: bool,
    scope: Option<Arc<Scope>>,
}

impl State {
    fn advance_env(&mut self, settings: &Modulator, target: f32, dt: f64) {
        let target = target.clamp(0.0, 1.0);
        let ms = if target > self.value {
            settings.attack_ms
        } else {
            settings.release_ms
        };
        let ms = f64::from(ms * 0.001_f32);
        self.value += (target - self.value) * coefficient(ms, dt);
    }

    fn advance_adsr(&mut self, settings: &Modulator, gate: bool, dt: f64) {
        match (gate, self.gate) {
            (true, false) => self.stage = Stage::Attack,
            (false, true) => self.stage = Stage::Release,
            _ => {}
        }
        self.gate = gate;
        let coefficient = |ms: f32| coefficient(f64::from(ms) * 0.001, dt);
        match self.stage {
            Stage::Attack => {
                self.value += (1.0 - self.value) * coefficient(settings.attack_ms);
                if self.value >= 0.99 {
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.value += (settings.sustain - self.value) * coefficient(settings.decay_ms);
                if (self.value - settings.sustain).abs() < 0.001 {
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => self.value = settings.sustain,
            Stage::Release => {
                self.value += -self.value * coefficient(settings.release_ms);
                if self.value < 0.001 {
                    self.value = 0.0;
                    self.stage = Stage::Idle;
                }
            }
            Stage::Idle => {}
        }
    }
}

fn coefficient(seconds: f64, dt: f64) -> f32 {
    if seconds <= 1e-6 {
        1.0
    } else {
        (1.0 - (-dt / seconds).exp()) as f32
    }
}

#[derive(Debug)]
pub struct Program {
    modulators: Vec<Modulator>,
    states: Vec<State>,
    observers: Vec<ValueObserver>,
    links: Vec<Link>,
    parameters: Vec<Parameter>,
}

impl Program {
    /// Takes modulators and links in their authoring order. A parameter index refers
    /// to the caller's live value buffer and is shared by all links on the endpoint.
    pub fn new(
        modulators: Vec<Modulator>,
        links: Vec<Link>,
        parameters: Vec<Parameter>,
    ) -> Result<Self, ModulationError> {
        for (index, settings) in modulators.iter().enumerate() {
            if ![
                settings.rate_hz,
                settings.rate_beats,
                settings.depth,
                settings.phase,
                settings.attack_ms,
                settings.decay_ms,
                settings.release_ms,
                settings.sustain,
                settings.offset,
            ]
            .into_iter()
            .all(f32::is_finite)
            {
                return Err(ModulationError::InvalidModulator);
            }
            for input in [settings.input_a, settings.input_b].into_iter().flatten() {
                if index == input
                    || modulators
                        .get(input)
                        .is_none_or(|source| source.strip != settings.strip)
                {
                    return Err(ModulationError::InvalidEndpoint);
                }
            }
        }
        for parameter in &parameters {
            if parameter.max < parameter.min || !(parameter.max - parameter.min).is_finite() {
                return Err(ModulationError::InvalidRange);
            }
        }
        for link in &links {
            if !link.base.is_finite() || !(-1.0..=1.0).contains(&link.depth) {
                return Err(ModulationError::InvalidRange);
            }
            let source_valid = match link.source {
                Source::Modulator(index) => index < modulators.len(),
                Source::Parameter(index) => index < parameters.len(),
            };
            if !source_valid || link.target >= parameters.len() {
                return Err(ModulationError::InvalidEndpoint);
            }
        }
        let states = modulators
            .iter()
            .map(|settings| State {
                scope: (settings.kind == Kind::Scope).then(|| Arc::new(Scope::new())),
                ..State::default()
            })
            .collect();
        let observers = modulators
            .iter()
            .map(|settings| {
                let value = settings.stateless_value(0.0, 0.0).unwrap_or(0.0);
                ValueObserver(Arc::new(AtomicU32::new(value.to_bits())))
            })
            .collect();
        Ok(Self {
            modulators,
            states,
            observers,
            links,
            parameters,
        })
    }

    /// Keep the envelope of a modulator that is in both programs.
    pub fn continue_modulator(&mut self, index: usize, previous: &Self, from: usize) {
        if self.modulators[index].kind != previous.modulators[from].kind {
            return;
        }
        let (next, old) = (&mut self.states[index], &previous.states[from]);
        next.value = old.value;
        next.stage = old.stage;
        next.gate = old.gate;
    }

    pub fn has_links(&self) -> bool {
        !self.links.is_empty()
    }

    pub fn reset(&mut self) {
        self.reset_state(true);
    }

    /// Reset control state, optionally keeping trace data across graph replacement.
    pub fn reset_state(&mut self, clear_scope_history: bool) {
        for state in &mut self.states {
            state.value = 0.0;
            state.stage = Stage::Idle;
            state.gate = false;
            if clear_scope_history && let Some(scope) = &state.scope {
                scope.reset();
            }
        }
        self.publish_values(0.0, 0.0);
    }

    /// Update stateful sources before Math/Scope. Derived sources read earlier
    /// Math/Scope results immediately and later results from the preceding tick.
    pub fn update(
        &mut self,
        beat: f64,
        seconds: f64,
        dt: f64,
        mut signals: impl FnMut(usize) -> Signals,
    ) {
        for (settings, state) in self.modulators.iter().zip(&mut self.states) {
            match settings.kind {
                Kind::Envelope => state.advance_env(settings, signals(settings.strip).level, dt),
                Kind::MidiToCv => {
                    let input = signals(settings.strip);
                    let target = match settings.waveform {
                        1 => f32::from(u8::from(input.midi_gate)),
                        2 => input.midi_note,
                        _ => input.midi_velocity,
                    };
                    state.advance_env(settings, target, dt);
                }
                Kind::Adsr => state.advance_adsr(settings, signals(settings.strip).midi_gate, dt),
                _ => {}
            }
        }
        for (index, settings) in self.modulators.iter().enumerate() {
            let a = || {
                settings
                    .input_a
                    .and_then(|source| self.value(source, beat, seconds))
                    .unwrap_or(0.0)
            };
            let value = match settings.kind {
                Kind::Scope => a(),
                Kind::Math => {
                    let b = || {
                        settings
                            .input_b
                            .and_then(|source| self.value(source, beat, seconds))
                            .unwrap_or(0.0)
                    };
                    match settings.waveform {
                        1 => a() - b(),
                        2 => a() * b(),
                        3 => -a(),
                        4 => a() * settings.depth + settings.offset,
                        5 => a().min(b()),
                        6 => a().max(b()),
                        _ => a() + b(),
                    }
                }
                _ => continue,
            };
            let state = &mut self.states[index];
            state.value = value;
            if let Some(scope) = &state.scope {
                scope.push(value, dt as f32);
            }
        }
        self.publish_values(beat, seconds);
    }

    fn publish_values(&self, beat: f64, seconds: f64) {
        for (index, observer) in self.observers.iter().enumerate() {
            let value = self
                .value(index, beat, seconds)
                .expect("parallel observer state");
            observer.0.store(value.to_bits(), Ordering::Release);
        }
    }

    pub fn value_observer(&self, index: usize) -> Option<ValueObserver> {
        self.observers.get(index).cloned()
    }

    pub fn scope_observer(&self, index: usize) -> Option<ScopeObserver> {
        self.states
            .get(index)?
            .scope
            .as_ref()
            .map(|scope| ScopeObserver(Arc::clone(scope)))
    }

    /// Reuse the ring before rendering. The old and new programs must never write concurrently.
    pub fn bind_scope_history(&mut self, index: usize, history: ScopeObserver) -> bool {
        let Some(scope) = self
            .states
            .get_mut(index)
            .and_then(|state| state.scope.as_mut())
        else {
            return false;
        };
        *scope = history.0;
        true
    }

    pub fn value(&self, index: usize, beat: f64, seconds: f64) -> Option<f32> {
        let settings = self.modulators.get(index)?;
        Some(match settings.kind {
            Kind::Lfo => lfo(settings, beat, seconds),
            Kind::Macro => settings.depth,
            Kind::Envelope | Kind::MidiToCv | Kind::Adsr => {
                self.states[index].value * settings.depth
            }
            Kind::Math | Kind::Scope => self.states[index].value,
        })
    }

    /// Read the newest samples in oldest-to-newest order.
    pub fn read_scope(&self, index: usize, out: &mut [ScopeSample]) -> usize {
        self.states
            .get(index)
            .and_then(|state| state.scope.as_ref())
            .map_or(0, |scope| scope.read(out))
    }

    /// Apply the ordered links after automation. Param-to-param links read the
    /// current buffer, including any updates made by earlier CV links.
    pub fn apply(
        &self,
        values: &mut [f32],
        beat: f64,
        seconds: f64,
    ) -> Result<(), ModulationError> {
        self.apply_with(values, beat, seconds, |_, _, _| {})
    }

    /// Deliver each ordered write immediately. A rack macro write can also
    /// update mapped parameters in the buffer before a later link reads them.
    pub fn apply_with(
        &self,
        values: &mut [f32],
        beat: f64,
        seconds: f64,
        mut write: impl FnMut(usize, f32, &mut [f32]),
    ) -> Result<(), ModulationError> {
        if values.len() != self.parameters.len() {
            return Err(ModulationError::ParameterCount);
        }
        for link in &self.links {
            let input = match link.source {
                Source::Modulator(index) => {
                    self.value(index, beat, seconds).expect("checked source")
                }
                Source::Parameter(index) => {
                    let parameter = self.parameters[index];
                    let span = parameter.max - parameter.min;
                    if span > 1e-9 {
                        (values[index] - parameter.min) / span
                    } else {
                        0.0
                    }
                }
            };
            let value = link.output(input, self.parameters[link.target]);
            values[link.target] = value;
            write(link.target, value, values);
        }
        Ok(())
    }
}

fn lfo(settings: &Modulator, beat: f64, seconds: f64) -> f32 {
    let cycles = if settings.tempo_sync {
        if settings.rate_beats > 1e-6 {
            beat / f64::from(settings.rate_beats)
        } else {
            0.0
        }
    } else {
        seconds * f64::from(settings.rate_hz)
    };
    let phase = cycles + f64::from(settings.phase);
    let phase = phase - phase.floor();
    let wave = match settings.waveform {
        1 => 1.0 - 4.0 * (phase as f32 - 0.5).abs(),
        2 => 2.0 * phase as f32 - 1.0,
        3 if phase < 0.5 => 1.0,
        3 => -1.0,
        4 => {
            let mut cycle = cycles.floor() as i64 as u32;
            cycle ^= cycle >> 16;
            cycle = cycle.wrapping_mul(0x7feb352d);
            cycle ^= cycle >> 15;
            cycle = cycle.wrapping_mul(0x846ca68b);
            cycle ^= cycle >> 16;
            (f64::from(cycle) / f64::from(u32::MAX)) as f32 * 2.0 - 1.0
        }
        _ => (phase as f32 * std::f32::consts::TAU).sin(),
    };
    wave * settings.depth
}
