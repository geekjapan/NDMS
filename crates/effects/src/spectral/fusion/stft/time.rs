// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from FusionBraidTime.cpp and AllpassHilbert.h at Nota ea4778c2.

use super::*;

#[derive(Clone, Copy, Default)]
struct Allpass {
    x: [f32; 2],
    y: [f32; 2],
}

impl Allpass {
    fn process(&mut self, input: f32, coefficient: f32) -> f32 {
        let output = coefficient * (input + self.y[1]) - self.x[1];
        self.x = [input, self.x[0]];
        self.y = [output, self.y[0]];
        output
    }
}

#[derive(Clone, Copy, Default)]
struct Hilbert {
    branches: [[Allpass; 4]; 2],
    delayed_a: f32,
}

impl Hilbert {
    fn process(&mut self, input: f32) -> [f32; 2] {
        // Exact float squares of the coefficients in AllpassHilbert.h.
        const A: [f32; 4] = [
            f32::from_bits(0x3ef5_7409),
            f32::from_bits(0x3f60_4fdb),
            f32::from_bits(0x3f7a_024c),
            f32::from_bits(0x3f7f_5c1c),
        ];
        const B: [f32; 4] = [
            f32::from_bits(0x3e25_a405),
            f32::from_bits(0x3f3b_a7c8),
            f32::from_bits(0x3f72_026f),
            f32::from_bits(0x3f7d_97e8),
        ];
        let mut a = input;
        let mut b = input;
        for index in 0..4 {
            a = self.branches[0][index].process(a, A[index]);
            b = self.branches[1][index].process(b, B[index]);
        }
        [b, std::mem::replace(&mut self.delayed_a, a)]
    }
}

#[derive(Clone, Copy, Default)]
struct BraidChannel {
    previous: [f32; 2],
    split: [f32; 2],
    hilbert_low: [Hilbert; 2],
    hilbert_high: [Hilbert; 2],
}

impl BraidChannel {
    fn process(&mut self, values: [f32; 2], split_pole: f32, ssb_mix: f32) -> f32 {
        let midpoint = [
            0.5 * (self.previous[0] + values[0]),
            0.5 * (self.previous[1] + values[1]),
        ];
        self.previous = values;

        let mut output = 0.0;
        for [a, b] in [midpoint, values] {
            let low_a = a + split_pole * (self.split[0] - a);
            let low_b = b + split_pole * (self.split[1] - b);
            self.split = [low_a, low_b];
            let high_a = a - low_a;
            let high_b = b - low_b;
            let dsb = low_a * low_b + high_a * high_b;
            let [r_a0, i_a0] = self.hilbert_low[0].process(low_a);
            let [r_b0, i_b0] = self.hilbert_low[1].process(low_b);
            let [r_a1, i_a1] = self.hilbert_high[0].process(high_a);
            let [r_b1, i_b1] = self.hilbert_high[1].process(high_b);
            let ssb = (r_a0 * r_b0 - i_a0 * i_b0) + (r_a1 * r_b1 - i_a1 * i_b1);
            let raw = dsb * (1.0 - ssb_mix) + ssb * ssb_mix;
            output += (raw * 1.4).tanh() * (1.0 / 1.4);
        }
        0.5 * output
    }
}

pub(super) struct Braid {
    split_pole: f32,
    channels: [BraidChannel; 2],
}

impl Braid {
    pub(super) fn new(rate: f64) -> Self {
        Self {
            split_pole: (-std::f64::consts::TAU * 900.0 / (rate * 2.0)).exp() as f32,
            channels: [BraidChannel::default(); 2],
        }
    }

    pub(super) fn reset(&mut self) {
        self.channels = [BraidChannel::default(); 2];
    }

    pub(super) fn process(&mut self, a: Frame, b: Frame, detail: f32) -> Frame {
        let ssb_mix = detail.clamp(0.0, 1.0) * 0.65;
        std::array::from_fn(|channel| {
            self.channels[channel].process([a[channel], b[channel]], self.split_pole, ssb_mix)
        })
    }
}

const GRAINS: usize = 48;

#[derive(Clone, Copy, Default)]
struct Descriptor {
    rms: f32,
    centroid: f32,
    brightness: f32,
    flux: f32,
}

impl Descriptor {
    fn from_frame(frame: &Analysis, rms: f32, flux: f32) -> Self {
        Self {
            rms: (((rms + 1e-5).ln() + 11.5) / 11.5).clamp(0.0, 1.0),
            centroid: frame.centroid,
            brightness: frame.brightness,
            flux,
        }
    }

    fn distance(self, query: Self) -> f32 {
        let rms = self.rms - query.rms;
        let centroid = self.centroid - query.centroid;
        let brightness = self.brightness - query.brightness;
        let flux = self.flux - query.flux;
        1.4 * rms * rms
            + 2.2 * centroid * centroid
            + 1.1 * brightness * brightness
            + 0.8 * flux * flux
    }
}

#[derive(Clone, Copy, Default)]
struct Grain {
    record_sample: u64,
    generation: u32,
    descriptor: Descriptor,
    valid: bool,
}

#[derive(Clone, Copy, Default)]
struct Head {
    record_sample: u64,
    generation: u32,
    age: usize,
    length: usize,
    active: bool,
}

impl Head {
    fn read(&mut self, clock: MosaicClock, ring: &[Frame]) -> Frame {
        if !self.active || self.generation != clock.generation {
            self.active = false;
            return [0.0; 2];
        }
        let at = self.record_sample.saturating_add(self.age as u64);
        if at < clock.valid_from || at > clock.now || clock.now - at >= ring.len() as u64 {
            self.active = false;
            return [0.0; 2];
        }
        let sample = ring[(at % ring.len() as u64) as usize];
        self.age += 1;
        if self.age >= self.length * 2 {
            self.active = false;
        }
        sample
    }
}

struct Direction {
    grains: [Grain; GRAINS],
    write_grain: usize,
    current_record_sample: u64,
    sample_accum: usize,
    peak_flux: f32,
    has_grain: bool,
    heads: [Head; 2],
    active_head: usize,
    fade_samples: usize,
    fade_remaining: usize,
    since_trigger: usize,
}

impl Default for Direction {
    fn default() -> Self {
        Self {
            grains: [Grain::default(); GRAINS],
            write_grain: 0,
            current_record_sample: 0,
            sample_accum: 0,
            peak_flux: 0.0,
            has_grain: false,
            heads: [Head::default(); 2],
            active_head: 0,
            fade_samples: 0,
            fade_remaining: 0,
            since_trigger: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct MosaicClock {
    now: u64,
    generation: u32,
    valid_from: u64,
    history: u64,
}

#[derive(Clone, Copy)]
struct GrainRender {
    clock: MosaicClock,
    length: usize,
    fade: usize,
    inertia: f32,
}

impl Direction {
    fn record(
        &mut self,
        clock: MosaicClock,
        source: &Analysis,
        window: usize,
        hop: usize,
        spacing: usize,
    ) {
        self.sample_accum += hop;
        self.peak_flux = self.peak_flux.max(source.transient_strength);
        let rms = (source.energy / (window / 2).max(1) as f32).sqrt();
        let audible = rms > 1e-5;
        if self.sample_accum < spacing && (self.has_grain || !audible) {
            return;
        }
        self.sample_accum = self.sample_accum.saturating_sub(spacing);
        let Some(record_sample) = clock.now.checked_sub(window as u64) else {
            return;
        };
        if record_sample < clock.valid_from {
            return;
        }

        self.grains[self.write_grain] = Grain {
            record_sample,
            generation: clock.generation,
            descriptor: Descriptor::from_frame(source, rms, self.peak_flux),
            valid: audible,
        };
        self.has_grain |= audible;
        self.peak_flux = 0.0;
        self.write_grain = (self.write_grain + 1) % GRAINS;
    }

    fn pick(&self, query: Descriptor, render: GrainRender, capacity: usize) -> Option<Grain> {
        let mut best = None;
        let mut best_cost = 1e9;
        for grain in &self.grains {
            if !grain.valid
                || grain.generation != render.clock.generation
                || grain.record_sample < render.clock.valid_from
                || grain.record_sample.saturating_add(render.length as u64) > render.clock.now
            {
                continue;
            }
            let age = render.clock.now - grain.record_sample;
            if age > render.clock.history
                || age + (render.length + render.fade + 64) as u64 >= capacity as u64
            {
                continue;
            }
            let mut cost = grain.descriptor.distance(query);
            if grain.record_sample != self.current_record_sample {
                cost += render.inertia * 0.35;
            }
            if cost < best_cost {
                best_cost = cost;
                best = Some(*grain);
            }
        }
        best
    }

    fn render(
        &mut self,
        render: GrainRender,
        query: &Analysis,
        window: usize,
        ring: &[Frame],
    ) -> Frame {
        self.since_trigger += 1;
        let onset = query.transient_strength > 0.65 && self.since_trigger >= render.length / 2;
        if !self.heads[self.active_head].active || self.since_trigger >= render.length || onset {
            self.since_trigger = 0;
            let rms = (query.energy / (window / 2).max(1) as f32).sqrt();
            let descriptor = Descriptor::from_frame(query, rms, query.transient_strength);
            if let Some(grain) = self.pick(descriptor, render, ring.len()) {
                self.current_record_sample = grain.record_sample;
                self.active_head = 1 - self.active_head;
                self.heads[self.active_head] = Head {
                    record_sample: grain.record_sample,
                    generation: grain.generation,
                    age: 0,
                    length: render.length,
                    active: true,
                };
                self.fade_samples = render.fade;
                self.fade_remaining = render.fade;
            }
        }

        let current = self.heads[self.active_head].read(render.clock, ring);
        let old = self.heads[1 - self.active_head].read(render.clock, ring);
        if self.fade_remaining == 0 || self.fade_samples == 0 {
            return current;
        }
        let t = 1.0 - self.fade_remaining as f32 / self.fade_samples as f32;
        self.fade_remaining -= 1;
        let fade_in = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        let fade_out = 1.0 - fade_in;
        std::array::from_fn(|channel| current[channel] * fade_in + old[channel] * fade_out)
    }
}

pub(super) struct Mosaic {
    rate: f64,
    window: usize,
    hop: usize,
    history: usize,
    next_write: u64,
    generation: u32,
    valid_from: u64,
    rings: [Vec<Frame>; 2],
    directions: [Direction; 2],
}

impl Mosaic {
    pub(super) fn new(rate: f64, window: usize, hop: usize) -> Self {
        let history = 44_100.max((rate * 2.5).round() as usize);
        let capacity = history + (rate * 0.25).round() as usize + 1024;
        Self {
            rate,
            window,
            hop,
            history,
            next_write: 0,
            generation: 1,
            valid_from: 0,
            rings: std::array::from_fn(|_| vec![[0.0; 2]; capacity]),
            directions: std::array::from_fn(|_| Direction::default()),
        }
    }

    pub(super) fn reset(&mut self, sample: u64) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.valid_from = sample;
        self.next_write = sample;
        self.directions = std::array::from_fn(|_| Direction::default());
    }

    pub(super) fn push(&mut self, a: Frame, b: Frame) {
        let index = (self.next_write % self.rings[0].len() as u64) as usize;
        self.rings[0][index] = a;
        self.rings[1][index] = b;
        self.next_write += 1;
    }

    fn clock(&self) -> MosaicClock {
        MosaicClock {
            now: self.next_write.saturating_sub(1),
            generation: self.generation,
            valid_from: self.valid_from,
            history: self.history as u64,
        }
    }

    pub(super) fn observe(&self, contour: &super::Contour) {
        for bin in 0..64 {
            let grain = self.directions[0].grains[bin * GRAINS / 64];
            contour.write(
                bin,
                if grain.valid {
                    grain.descriptor.rms
                } else {
                    0.0
                },
            );
        }
    }

    pub(super) fn record_hop(&mut self, a: &Analysis, b: &Analysis) {
        let clock = self.clock();
        let spacing = self.hop.max(self.history / GRAINS);
        self.directions[0].record(clock, b, self.window, self.hop, spacing);
        self.directions[1].record(clock, a, self.window, self.hop, spacing);
    }

    pub(super) fn process(
        &mut self,
        ctl: &Controls,
        a: &Analysis,
        b: &Analysis,
        delayed_a: Frame,
        delayed_b: Frame,
    ) -> [Frame; 2] {
        let clock = self.clock();
        let seconds = 0.020 + 0.160 * ctl.detail.clamp(0.0, 1.0);
        let length =
            ((f64::from(seconds) * self.rate).round() as usize).clamp(256, self.history / 4);
        let fade = (length / 4).min((self.rate * 0.014) as usize);
        let render = GrainRender {
            clock,
            length,
            fade,
            inertia: ctl.gamma.clamp(0.0, 1.0),
        };
        let wet = [
            self.directions[0].render(render, a, self.window, &self.rings[1]),
            self.directions[1].render(render, b, self.window, &self.rings[0]),
        ];
        let mut dry = [delayed_a, delayed_b];
        if clock.now < clock.valid_from.saturating_add(self.window.max(1) as u64) {
            dry = [[0.0; 2]; 2];
        }

        let m = ctl.morph.clamp(0.0, 1.0);
        let arch = (std::f32::consts::PI * m).sin();
        let weight = smoothstep(arch);
        let wet_gain = weight * (1.0 - 0.30 * arch);
        let dry_gain = 1.0 - weight;
        std::array::from_fn(|direction| {
            let state = &self.directions[direction];
            let guide = dry[direction ^ usize::from(m >= 0.5)];
            let carrier = if state.heads[state.active_head].active {
                wet[direction]
            } else {
                dry[1 - direction]
            };
            std::array::from_fn(|channel| guide[channel] * dry_gain + carrier[channel] * wet_gain)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braid_stereo_state_and_reset_are_independent() {
        let mut braid = Braid::new(48_000.0);
        let first = braid.process([1.0, 0.0], [0.5, 0.0], 0.65);
        assert!(first[0] > 0.0);
        assert_eq!(first[1], 0.0);
        for _ in 0..128 {
            assert_eq!(braid.process([0.0; 2], [0.0; 2], 0.65)[1], 0.0);
        }
        braid.reset();
        assert_eq!(braid.process([0.0, 1.0], [0.0, 0.5], 0.65), [0.0, first[0]]);
    }

    #[test]
    fn mosaic_matches_only_complete_unexpired_grains_in_this_generation() {
        let mut state = Direction::default();
        let clock = MosaicClock {
            now: 1000,
            generation: 3,
            valid_from: 450,
            history: 500,
        };
        let grain = |record_sample, generation| Grain {
            record_sample,
            generation,
            valid: true,
            descriptor: Descriptor::default(),
        };
        state.grains[..5].copy_from_slice(&[
            grain(449, 3),
            grain(750, 2),
            grain(950, 3),
            grain(600, 3),
            grain(900, 3),
        ]);
        let render = GrainRender {
            clock,
            length: 100,
            fade: 20,
            inertia: 0.0,
        };
        assert_eq!(
            state
                .pick(Descriptor::default(), render, 400)
                .unwrap()
                .record_sample,
            900
        );
        assert!(state.pick(Descriptor::default(), render, 284).is_none());
    }
}
