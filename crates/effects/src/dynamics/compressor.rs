// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's effects/compressor/Compressor.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Delay, Param, Ramp, Svf, SvfState, follow, initial, param, parameter_index, retain};
use crate::fast_math::db_to_linear;
use crate::{
    CompressorObserver, DeviceState, EffectError, Frame, ProcessContext, Processor, Sidechain,
    compressor_observer::Telemetry,
    idle::{SleepGate, replay},
};

const PARAMS: [Param; 22] = [
    param("Thresh", -18.0, -60.0, 0.0),
    param("Ratio", 3.0, 1.0, 20.0),
    param("Attack", 10.0, 0.1, 100.0),
    param("Release", 120.0, 5.0, 1000.0),
    param("Makeup", 0.0, 0.0, 24.0),
    param("Knee", 6.0, 0.0, 24.0),
    param("Mix", 100.0, 0.0, 100.0),
    param("Lookahead", 0.0, 0.0, 10.0),
    param("Detection", 0.0, 0.0, 2.0),
    param("AutoRelease", 0.0, 0.0, 1.0),
    param("AutoGain", 0.0, 0.0, 1.0),
    param("Range", 48.0, 0.0, 48.0),
    param("Character", 0.0, 0.0, 4.0),
    param("SC HP", 20.0, 20.0, 2000.0),
    param("SC LP", 20000.0, 200.0, 20000.0),
    param("SC Listen", 0.0, 0.0, 1.0),
    param("SC Gain", 0.0, -24.0, 24.0),
    param("Hold", 0.0, 0.0, 500.0),
    param("SC Q", 7071.0 / 10000.0, 0.5, 4.0),
    param("External Key", 1.0, 0.0, 1.0),
    param("Stereo Link", 1.0, 0.0, 1.0),
    param("View", 0.0, 0.0, 1.0),
];

#[derive(Clone, Copy, Default)]
struct Detector {
    hp: SvfState,
    lp: SvfState,
    envelope: f32,
    square: f32,
    reduction: f32,
    hold: usize,
}

pub(super) struct Compressor {
    rate: f64,
    params: [f32; PARAMS.len()],
    delay: Delay,
    detectors: [Detector; 2],
    makeup: Ramp,
    mix: Ramp,
    gate: SleepGate,
    pristine: bool,
    telemetry: Option<Box<Telemetry>>,
}

impl Compressor {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        Ok(Self {
            rate,
            params: initial(state, &PARAMS)?,
            delay: Delay::new((rate * 0.011) as usize + 2),
            detectors: [Detector::default(); 2],
            makeup: Ramp::default(),
            mix: Ramp::default(),
            gate: SleepGate::default(),
            pristine: true,
            telemetry: None,
        })
    }

    /// Attack and release in seconds.
    fn times(&self) -> [f64; 2] {
        let character = self.params[12].round() as usize;
        [
            f64::from(self.params[2] * [1.0, 1.4, 0.5, 1.7, 0.3][character]) * 0.001,
            f64::from(self.params[3] * [1.0, 1.7, 0.8, 2.2, 0.6][character]) * 0.001,
        ]
    }

    fn run(
        &mut self,
        frames: &mut [Frame],
        context: ProcessContext<'_>,
        ramp: usize,
        exact_zeros: bool,
    ) {
        let [
            thresh,
            ratio,
            _,
            _,
            makeup,
            knee,
            mix,
            _,
            detection,
            auto_rel,
            auto_gain,
            range,
            character,
            hp,
            lp,
            listen,
            key_gain,
            hold,
            q,
            external,
            link,
            _view,
        ] = self.params;
        let character = character.round() as usize;
        let knee = knee + [0.0, 6.0, 1.0, 8.0, 2.0][character];
        let [atk, rel] = self.times();
        let key = external_key(&context, external, frames.len());
        let delay = self.latency_frames();
        self.pristine = exact_zeros;
        if self.pristine {
            // Zero input leaves pristine detectors and a zero-filled delay unchanged.
            self.delay.write_silence(frames.len());
            self.makeup.begin(makeup, ramp);
            self.mix.begin(mix * 0.01, ramp);
            self.makeup.advance(frames.len());
            self.mix.advance(frames.len());
            if let Some(telemetry) = &mut self.telemetry {
                telemetry.begin(frames.len());
                telemetry.pristine_silence(frames.len());
                telemetry.finish(
                    frames.len(),
                    atk as f32 * 1000.0,
                    rel as f32 * 1000.0,
                    context.bpm,
                    delay,
                    key.is_some(),
                );
            }
            return;
        }

        let attack = retain(self.rate, atk);
        let release = retain(self.rate, rel);
        let slow = retain(self.rate, rel * 4.0);
        let rms = retain(self.rate, 0.010);
        let slope = 1.0 - 1.0 / ratio;
        let auto_makeup = if auto_gain >= 0.5 {
            (-thresh * slope * 0.5).max(0.0)
        } else {
            0.0
        };
        let hold = (f64::from(hold * 0.001) * self.rate) as usize;
        let key_gain = ((key_gain + key.map_or(0.0, |key| key.gain_db)) * 0.115_129_25).exp();
        let linked = link >= 0.5;
        let listen = listen >= 0.5;
        let detection = detection.round() as u8;
        if let Some(telemetry) = &mut self.telemetry {
            telemetry.begin(frames.len());
        }

        let filter = |hz: f32| {
            let hz = f64::from(hz).clamp(5.0_f64.min(self.rate * 0.45), self.rate * 0.45);
            let g = (std::f64::consts::PI * hz / self.rate).tan() as f32;
            let k = 1.0 / q;
            let denom = 1.0 + g * (g + k);
            Svf {
                a1: f64::from(1.0 / denom),
                a2: f64::from(g / denom),
                a3: f64::from(g * g / denom),
                k: f64::from(k),
            }
        };
        let hp_filter = (hp > 20.5).then(|| filter(hp));
        let lp_filter = (lp < 19999.0).then(|| filter(lp));
        self.makeup.begin(makeup, ramp);
        self.mix.begin(mix * 0.01, ramp);

        let mut block_reduction = 0.0f32;
        for (i, frame) in frames.iter_mut().enumerate() {
            let input = *frame;
            let mut raw = key
                .map_or(*frame, |key| key.frames[i])
                .map(|s| s * key_gain);
            if linked {
                raw[0] = (raw[0] + raw[1]) * 0.5;
            }
            let mut filtered = [0.0; 2];
            let mut reduction = [0.0; 2];
            for c in 0..if linked { 1 } else { 2 } {
                let s = &mut self.detectors[c];
                let mut signal = raw[c];
                if let Some(hp) = hp_filter {
                    signal = hp.process(&mut s.hp, f64::from(signal)).2 as f32;
                }
                if let Some(lp) = lp_filter {
                    signal = lp.process(&mut s.lp, f64::from(signal)).0 as f32;
                }
                filtered[c] = signal;
                let peak = signal.abs();
                let detected = match detection {
                    0 => peak,
                    mode => {
                        s.square = (rms * f64::from(s.square)
                            + (1.0 - rms) * f64::from(signal) * f64::from(signal))
                            as f32;
                        let rms = s.square.sqrt();
                        if mode == 1 {
                            rms
                        } else {
                            (rms * std::f32::consts::SQRT_2).max(peak * 0.5)
                        }
                    }
                };
                if detected > s.envelope {
                    s.envelope = follow(s.envelope, detected, attack);
                    s.hold = hold;
                } else if s.hold > 0 {
                    s.hold -= 1;
                } else {
                    let release = if auto_rel >= 0.5 && s.reduction > 3.0 {
                        slow
                    } else {
                        release
                    };
                    s.envelope = follow(s.envelope, detected, release);
                }
                // Even the lowest threshold (-60 dB) and widest knee (32 dB)
                // start reducing above -76 dB. This bound stays below it.
                let gain_drop = if s.envelope <= 1e-4 {
                    0.0
                } else {
                    let over = 20.0 * (s.envelope + 1e-9).log10() - thresh;
                    if knee > 0.01 && 2.0 * over > -knee && 2.0 * over < knee {
                        let x = over + knee * 0.5;
                        slope * x * x / (2.0 * knee)
                    } else {
                        slope * over.max(0.0)
                    }
                };
                s.reduction = gain_drop.min(range);
                reduction[c] = s.reduction;
            }
            if linked {
                reduction[1] = reduction[0];
                filtered[1] = filtered[0];
            }
            let dry = self.delay.tick(*frame, delay);
            let makeup = self.makeup.tick() + auto_makeup;
            let mix = self.mix.tick();
            *frame = if listen {
                filtered
            } else if linked {
                let gain = (1.0 - mix) + mix * db_to_linear(makeup - reduction[0]);
                dry.map(|sample| sample * gain)
            } else {
                std::array::from_fn(|c| {
                    dry[c] * ((1.0 - mix) + mix * db_to_linear(makeup - reduction[c]))
                })
            };
            if let Some(telemetry) = &mut self.telemetry {
                let reduction = reduction[0].max(reduction[1]);
                block_reduction = block_reduction.max(reduction);
                let avg = if linked {
                    raw[0]
                } else {
                    (raw[0] + raw[1]) * 0.5
                };
                let peak = filtered[0].abs().max(filtered[1].abs());
                telemetry.sample(input, *frame, avg, peak, reduction);
            }
        }

        if let Some(telemetry) = &mut self.telemetry {
            let release = if auto_rel >= 0.5 && block_reduction > 3.0 {
                rel * 4.0
            } else {
                rel
            };
            telemetry.finish(
                frames.len(),
                atk as f32 * 1000.0,
                release as f32 * 1000.0,
                context.bpm,
                delay,
                key.is_some(),
            );
        }
    }
}

fn external_key<'a>(
    context: &ProcessContext<'a>,
    external: f32,
    frames: usize,
) -> Option<Sidechain<'a>> {
    context
        .sidechain
        .filter(|key| external >= 0.5 && key.frames.len() >= frames)
}

impl Processor for Compressor {
    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        if id != 0 {
            return None;
        }
        let p = self.params;
        let character = ["Clean", "Glue", "Punch", "Opto", "FET"][p[12].round() as usize];
        let detector = ["peak", "RMS", "auto"][p[8].round() as usize];
        let range = if p[11] >= 47.5 {
            "off".into()
        } else {
            format!("{:.0} dB", p[11])
        };
        let release = if p[9] >= 0.5 { " (auto)" } else { "" };
        let mut observed = [0.0; 14];
        if let Some(observer) = observer {
            observer.read_scope(&mut observed);
        } else if let Some(telemetry) = &self.telemetry {
            telemetry.observer().read(&mut observed);
        }
        let external = if observed[12] > 0.5 {
            " - external key"
        } else {
            ""
        };
        let unlinked = if p[20] >= 0.5 { "" } else { " - unlinked" };
        let listen = if p[15] >= 0.5 {
            " - LISTEN (key only)"
        } else {
            ""
        };
        Some(format!(
            "{character} - threshold {:.1} dB - {:.1}:1 - knee {:.1} dB - attack {:.1} ms / release {:.0} ms{release} - {detector} - range {range} - mix {:.0} % - GR {:.1} dB{external}{unlinked}{listen}",
            p[0], p[1], p[5], p[2], p[3], p[6], observed[4]
        ))
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.gate.call.announce(frames);
    }

    fn skip_silence(&mut self, frames: usize) {
        self.gate.skip(frames);
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let ramp = self.gate.enter(frames.len());
        let key = external_key(&context, self.params[19], frames.len());
        let exact_zeros = self.pristine
            && exact_silence(frames)
            && key.is_none_or(|key| exact_silence(&key.frames[..frames.len()]));
        let silent = exact_zeros
            || crate::quiet_audio(frames)
                && key.is_none_or(|key| crate::quiet_audio(&key.frames[..frames.len()]));
        if silent && self.gate.sleeps() {
            let ([attack, release], delay) = (self.times(), self.latency_frames());
            self.delay.write_silence(frames.len());
            if let Some(telemetry) = &mut self.telemetry {
                telemetry.begin(frames.len());
                telemetry.finish(
                    frames.len(),
                    attack as f32 * 1000.0,
                    release as f32 * 1000.0,
                    context.bpm,
                    delay,
                    key.is_some(),
                );
            }
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let telemetry = self.telemetry.take();
            replay(slept, ramp, context, |silence, context, ramp| {
                self.run(silence, context, ramp, self.pristine);
            });
            self.telemetry = telemetry;
        }
        self.run(frames, context, ramp, exact_zeros);
        self.gate
            .observe(silent && (exact_zeros || crate::quiet_audio(frames)));
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.detectors = [Detector::default(); 2];
        self.makeup = Ramp::default();
        self.mix = Ramp::default();
        self.gate = SleepGate::default();
        self.pristine = true;
        if let Some(telemetry) = &mut self.telemetry {
            telemetry.reset();
        }
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.telemetry).is_some()
    }

    fn enable_compressor_observation(&mut self) -> Option<CompressorObserver> {
        let telemetry = self
            .telemetry
            .get_or_insert_with(|| Box::new(Telemetry::new(self.rate)));
        Some(telemetry.observer().clone())
    }

    fn compressor_observer(&self) -> Option<&CompressorObserver> {
        Some(self.telemetry.as_deref()?.observer())
    }

    fn parameter_count(&self) -> u32 {
        PARAMS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let index = index as usize;
        if let Some(spec) = PARAMS.get(index) {
            self.params[index] = spec.clamp(value);
            self.gate.stay_awake();
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count() && index != 7
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&PARAMS, key)
    }

    fn latency_frames(&self) -> usize {
        (f64::from(self.params[7]) * 0.001 * self.rate) as usize
    }
}

fn exact_silence(frames: &[Frame]) -> bool {
    frames
        .as_flattened()
        .iter()
        .fold(0, |bits, sample| bits | sample.to_bits())
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowest_threshold_widest_knee_keeps_quiet_key_and_compresses_louder_key() {
        let mut compressor = Compressor::new(
            &DeviceState {
                params: &[],
                bytes: None,
            },
            48_000.0,
        )
        .unwrap();
        for (index, value) in [(0, -60.0), (1, 20.0), (2, 0.1), (5, 24.0), (12, 3.0)] {
            compressor.set_parameter(index, value);
        }
        let observer = compressor.enable_compressor_observation().unwrap();
        let input = [0.375, -0.25];
        for (key, compresses) in [(0.0001, false), (0.0002, true)] {
            let mut audio = [input; 512];
            let key = [[key; 2]; 512];
            compressor.process(
                &mut audio,
                ProcessContext {
                    start_frame: 0,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: Some(crate::Sidechain {
                        frames: &key,
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                },
            );
            let output = audio.last().unwrap();
            if compresses {
                assert!(observer.gain_reduction_db() > 0.0);
                assert!(output[0] > 0.0 && output[0] < input[0]);
                assert_eq!(output[0] / input[0], output[1] / input[1]);
            } else {
                assert_eq!(observer.gain_reduction_db().to_bits(), 0);
                assert_eq!(*output, input);
            }
        }
    }

    #[test]
    fn pristine_silence_preserves_pcm_and_observer_history_when_the_key_wakes() {
        let new = || {
            let mut compressor = Compressor::new(
                &DeviceState {
                    params: &[],
                    bytes: None,
                },
                48_000.0,
            )
            .unwrap();
            compressor.set_parameter(7, 3.0);
            let observer = compressor.enable_compressor_observation().unwrap();
            (compressor, observer)
        };
        let (mut batched, batched_observer) = new();
        let (mut samplewise, samplewise_observer) = new();
        samplewise.pristine = false;
        let mut position = 0;
        for block in 0..75 {
            let frames = [1, 71, 509, 257][block % 4];
            let (input, key) = match block {
                71 => ([0.0; 2], [-0.75, 0.25]),
                72.. => ([0.375, -0.25], [-0.75, 0.25]),
                _ => ([0.0; 2], [0.0; 2]),
            };
            if block == 15 || block == 35 {
                for compressor in [&mut batched, &mut samplewise] {
                    compressor.set_parameter(4, block as f32 * 0.3);
                    compressor.set_parameter(6, 70.0);
                }
            }
            let keys = vec![key; frames];
            let context = ProcessContext {
                start_frame: position,
                beat: position as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: Some(crate::Sidechain {
                    frames: &keys,
                    gain_db: 2.0,
                    mix: 1.0,
                }),
            };
            let mut a = vec![input; frames];
            let mut b = a.clone();
            batched.process(&mut a, context);
            samplewise.process(&mut b, context);
            assert_eq!(a, b, "PCM in block {block}");
            let mut a = [0.0; crate::COMPRESSOR_SCOPE_CAPACITY];
            let mut b = a;
            assert_eq!(batched_observer.read(&mut a), a.len());
            assert_eq!(samplewise_observer.read(&mut b), b.len());
            a[11] = 0.0;
            b[11] = 0.0;
            assert_eq!(a, b, "scope in block {block}");
            position += frames as u64;
        }
    }

    #[test]
    fn silent_lookahead_overwrites_only_elapsed_frames_and_keeps_the_write_position() {
        for count in [0, 1, 3, 4, 7, 8, 27] {
            let mut samplewise = Delay::new(7);
            let mut batched = Delay::new(7);
            for sample in 1..12 {
                let sample = sample as f32;
                for delay in [&mut samplewise, &mut batched] {
                    delay.tick([sample, -sample], 4);
                }
            }

            for _ in 0..count {
                samplewise.tick([0.0; 2], 4);
            }
            batched.write_silence(count);
            assert_eq!(samplewise.frames, batched.frames);
            assert_eq!(samplewise.write, batched.write);

            for sample in 12..25 {
                let input = [sample as f32, -0.0];
                let expected = samplewise.tick(input, 5).map(f32::to_bits);
                assert_eq!(expected, batched.tick(input, 5).map(f32::to_bits));
            }
        }
    }
}
