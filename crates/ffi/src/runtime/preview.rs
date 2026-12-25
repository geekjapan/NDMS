// SPDX-License-Identifier: AGPL-3.0-only
// Preview behavior follows Nota's AudioSessionManager.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

use ndms_media::Audio;
use rtrb::{Consumer, Producer, RingBuffer};

const QUEUE_SIZE: usize = 8;
const SCOPE_FRAMES: usize = 4096;
const DEFAULT_TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.2;

struct Shared {
    active: AtomicU64,
    observed: AtomicU64,
    position: AtomicU64,
    gain: AtomicU32,
    looping: AtomicBool,
    tone: AtomicBool,
    tone_hz: AtomicU32,
    scope: Box<[AtomicU32]>,
    scope_write: AtomicU64,
}

#[derive(Clone)]
struct Voice {
    id: u64,
    source: Arc<Audio>,
    start: f64,
}

struct Channel {
    pending: Producer<Voice>,
    retired: Consumer<Voice>,
}

pub(super) struct Preview {
    shared: Arc<Shared>,
    channel: Option<Channel>,
    cache: Option<(PathBuf, Arc<Audio>)>,
    requested: Option<Voice>,
    next: u64,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                active: AtomicU64::new(0),
                observed: AtomicU64::new(0),
                position: AtomicU64::new(0),
                gain: AtomicU32::new(1.0_f32.to_bits()),
                looping: AtomicBool::new(false),
                tone: AtomicBool::new(false),
                tone_hz: AtomicU32::new(DEFAULT_TONE_HZ.to_bits()),
                scope: (0..SCOPE_FRAMES).map(|_| AtomicU32::new(0)).collect(),
                scope_write: AtomicU64::new(0),
            }),
            channel: None,
            cache: None,
            requested: None,
            next: 1,
        }
    }
}

impl Preview {
    pub(super) fn file(&mut self, path: &Path, seconds: f64) -> bool {
        if !seconds.is_finite() {
            return false;
        }
        let Ok(path) = path.canonicalize() else {
            return false;
        };
        let source =
            if let Some((_, source)) = self.cache.as_ref().filter(|(last, _)| last == &path) {
                source.clone()
            } else {
                let Ok(source) = Audio::read(&path) else {
                    return false;
                };
                if source.frames.is_empty() || source.sample_rate == 0 {
                    return false;
                }
                Arc::new(source)
            };
        if !self.play_audio(source.clone(), seconds) {
            return false;
        }
        self.cache = Some((path, source));
        true
    }

    pub(super) fn play_audio(&mut self, source: Arc<Audio>, seconds: f64) -> bool {
        if source.frames.is_empty()
            || source.sample_rate == 0
            || !(seconds * f64::from(source.sample_rate)).is_finite()
        {
            return false;
        }
        self.play(source, seconds.max(0.0))
    }

    pub(super) fn scope(&self, out: &mut [f32]) -> usize {
        let count = out.len().min(SCOPE_FRAMES);
        let write = self.shared.scope_write.load(Ordering::Acquire);
        let start = write.wrapping_sub(count as u64);
        for (index, sample) in out[..count].iter_mut().enumerate() {
            let slot = start.wrapping_add(index as u64) as usize & (SCOPE_FRAMES - 1);
            *sample = f32::from_bits(self.shared.scope[slot].load(Ordering::Relaxed));
        }
        count
    }

    fn play(&mut self, source: Arc<Audio>, start: f64) -> bool {
        let voice = Voice {
            id: self.next,
            source,
            start,
        };
        self.reclaim();
        if let Some(channel) = &mut self.channel
            && channel.pending.push(voice.clone()).is_err()
        {
            return false;
        }
        self.next = self.next.wrapping_add(1).max(1);
        self.shared.active.store(voice.id, Ordering::Release);
        self.requested = Some(voice);
        true
    }

    pub(super) fn attach(&mut self, sample_rate: u32) -> Mixer {
        let (mut pending, receive) = RingBuffer::new(QUEUE_SIZE);
        let (retire, retired) = RingBuffer::new(QUEUE_SIZE);
        if self.active()
            && let Some(mut current) = self.requested.clone()
        {
            current.start = self.position();
            let _ = pending.push(current);
        }
        self.channel = Some(Channel { pending, retired });
        Mixer {
            shared: self.shared.clone(),
            receive,
            retire,
            voice: None,
            source_position: 0.0,
            current_gain: 1.0,
            phase: 0.0,
            tone_level: 0.0,
            rate: sample_rate,
        }
    }

    pub(super) fn detach(&mut self) {
        self.channel = None;
    }

    pub(super) fn reclaim(&mut self) {
        if let Some(channel) = &mut self.channel {
            while channel.retired.pop().is_ok() {}
        }
    }

    pub(super) fn active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire) != 0
    }

    pub(super) fn position(&self) -> f64 {
        self.requested.as_ref().map_or(0.0, |request| {
            if self.shared.observed.load(Ordering::Acquire) == request.id {
                f64::from_bits(self.shared.position.load(Ordering::Relaxed))
            } else {
                request.start
            }
        })
    }

    pub(super) fn stop(&mut self) {
        self.shared.active.store(0, Ordering::Release);
        self.reclaim();
    }

    pub(super) fn set_loop(&self, looping: bool) {
        self.shared.looping.store(looping, Ordering::Relaxed);
    }

    pub(super) fn set_gain(&self, gain: f32) {
        self.shared
            .gain
            .store(gain.max(0.0).to_bits(), Ordering::Relaxed);
    }

    pub(super) fn set_tone(&self, enabled: bool) {
        self.shared.tone.store(enabled, Ordering::Release);
    }

    pub(super) fn set_frequency(&self, hz: f32) {
        self.shared.tone_hz.store(hz.to_bits(), Ordering::Relaxed);
    }
}

pub(super) struct Mixer {
    shared: Arc<Shared>,
    receive: Consumer<Voice>,
    retire: Producer<Voice>,
    voice: Option<Voice>,
    source_position: f64,
    current_gain: f32,
    phase: f64,
    tone_level: f32,
    rate: u32,
}

impl Mixer {
    pub(super) fn render(&mut self, output: &mut [[f32; 2]]) {
        if self.rate == 0 || output.is_empty() {
            return;
        }
        let tone = self.shared.tone.load(Ordering::Acquire);
        if tone || self.tone_level > 0.0 {
            let frequency = f32::from_bits(self.shared.tone_hz.load(Ordering::Relaxed));
            let increment = f64::from(frequency) / f64::from(self.rate);
            let fade = 100.0 / self.rate as f32;
            for frame in &mut *output {
                self.tone_level = if tone {
                    (self.tone_level + fade).min(1.0)
                } else {
                    (self.tone_level - fade).max(0.0)
                };
                let sample = TONE_AMPLITUDE
                    * self.tone_level
                    * (std::f64::consts::TAU * self.phase).sin() as f32;
                frame[0] += sample;
                frame[1] += sample;
                self.phase = (self.phase + increment).fract();
            }
        } else {
            self.phase = 0.0;
        }

        let target = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
        for _ in 0..self.receive.slots() {
            if self.voice.is_some() && self.retire.slots() == 0 {
                break;
            }
            let Ok(voice) = self.receive.pop() else { break };
            self.source_position = voice.start * f64::from(voice.source.sample_rate);
            self.current_gain = target;
            if let Some(old) = self.voice.replace(voice) {
                // Slot capacity was reserved before taking the incoming voice.
                let _ = self.retire.push(old);
            }
        }
        let Some(voice) = self.voice.as_ref() else {
            return;
        };
        if self.shared.active.load(Ordering::Acquire) != voice.id {
            return;
        }

        let source = &voice.source;
        let frames = source.frames.len();
        let looping = self.shared.looping.load(Ordering::Relaxed);
        let step = f64::from(source.sample_rate) / f64::from(self.rate);
        let slope = (target - self.current_gain) / output.len() as f32;
        let mut scope_write = self.shared.scope_write.load(Ordering::Relaxed);
        for (index, frame) in output.iter_mut().enumerate() {
            if self.source_position >= frames as f64 {
                if !looping {
                    let _ = self.shared.active.compare_exchange(
                        voice.id,
                        0,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    );
                    break;
                }
                self.source_position %= frames as f64;
            }
            let low = self.source_position as usize;
            let fraction = (self.source_position - low as f64) as f32;
            let next = if low + 1 == frames && looping {
                source.frames[0]
            } else {
                source.frames.get(low + 1).copied().unwrap_or([0.0; 2])
            };
            let gain = self.current_gain + slope * index as f32;
            let sample = |channel: usize| {
                let first = source.frames[low][channel];
                gain * (first + (next[channel] - first) * fraction)
            };
            let left = sample(0);
            let right = sample(1);
            frame[0] += left;
            frame[1] += right;
            let slot = scope_write as usize & (SCOPE_FRAMES - 1);
            self.shared.scope[slot].store((0.5 * (left + right)).to_bits(), Ordering::Relaxed);
            scope_write = scope_write.wrapping_add(1);
            self.source_position += step;
        }
        self.current_gain = target;
        self.shared
            .scope_write
            .store(scope_write, Ordering::Release);
        self.shared.position.store(
            (self.source_position / f64::from(source.sample_rate)).to_bits(),
            Ordering::Relaxed,
        );
        self.shared.observed.store(voice.id, Ordering::Release);
    }
}

pub(super) fn selftest() -> bool {
    let mut preview = Preview::default();
    let mut mixer = preview.attach(48_000);
    let source = Arc::new(Audio {
        sample_rate: 24_000,
        frames: vec![[0.25, -0.125]; 2_400],
    });
    let mut block = [[0.0; 2]; 256];
    if !preview.play(source.clone(), 0.0) {
        return false;
    }
    mixer.render(&mut block);
    if block != [[0.25, -0.125]; 256] {
        return false;
    }
    preview.set_gain(0.5);
    if !preview.play(source.clone(), 0.05) {
        return false;
    }
    block.fill([0.0; 2]);
    mixer.render(&mut block);
    if block != [[0.125, -0.0625]; 256] || !(0.05..0.07).contains(&preview.position()) {
        return false;
    }
    for _ in 0..64 {
        block.fill([0.0; 2]);
        mixer.render(&mut block);
    }
    if preview.active() {
        return false;
    }
    preview.set_loop(true);
    if !preview.play(source, 0.0) {
        return false;
    }
    for _ in 0..64 {
        block.fill([0.0; 2]);
        mixer.render(&mut block);
    }
    if !preview.active() || block != [[0.125, -0.0625]; 256] {
        return false;
    }
    preview.stop();
    block.fill([0.0; 2]);
    mixer.render(&mut block);
    block == [[0.0; 2]; 256]
}
