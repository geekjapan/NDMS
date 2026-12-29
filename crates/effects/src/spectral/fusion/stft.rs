// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionMorphPath and FusionSpectralMorph.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::shape::{ShapeBank, blend};
use crate::Frame;
use num_complex::Complex32 as Complex;
use std::f32::consts::PI;
use std::f64::consts::TAU;

const MAX_ERB_BANDS: usize = 64;
const LOUDNESS_BANDS: usize = 32;
const MAX_ATOMS: usize = 96;
const HPR_HISTORY: usize = 5;
const MAX_LPC_ORDER: usize = 32;
const MIN_POWER: f32 = 1.0e-10;

type Spectrum = [Vec<Complex>; 2];

mod algorithms;
use super::Contour;

mod envelope;
mod envelope_glide;
mod fft;
use fft::PackedFft;
mod lattice;
mod partials;
mod resonate;
mod time;
mod voice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Algorithm {
    Spectral,
    Weave,
    Braid,
    Pulse,
    ShapeSmooth,
    ShapeCrisp,
    Harmonic,
    Resonate,
    Clear,
    Lattice,
    Fracture,
    Voice,
    Convolve,
    Mosaic,
    Transplant,
}

impl Algorithm {
    pub(super) fn of(value: f32) -> Self {
        const ALL: [Algorithm; 15] = [
            Algorithm::Spectral,
            Algorithm::Weave,
            Algorithm::Braid,
            Algorithm::Pulse,
            Algorithm::ShapeSmooth,
            Algorithm::ShapeCrisp,
            Algorithm::Harmonic,
            Algorithm::Resonate,
            Algorithm::Clear,
            Algorithm::Lattice,
            Algorithm::Fracture,
            Algorithm::Voice,
            Algorithm::Convolve,
            Algorithm::Mosaic,
            Algorithm::Transplant,
        ];
        ALL[(value * 14.0).round() as usize]
    }

    pub(super) fn standard_envelope(self) -> bool {
        matches!(
            self,
            Self::Spectral | Self::Weave | Self::Clear | Self::Fracture | Self::Transplant
        )
    }

    pub(super) fn window(self, resolution: usize, rate: f64) -> usize {
        let size = match self {
            Self::ShapeSmooth | Self::ShapeCrisp => return 0,
            Self::Pulse => [256, 512, 1024][resolution],
            Self::Harmonic => 2048,
            Self::Resonate => 1024,
            Self::Clear | Self::Voice => [1024, 2048, 4096][resolution],
            Self::Lattice | Self::Convolve => [512, 1024, 2048][resolution],
            Self::Mosaic => 512,
            _ => [512, 2048, 4096][resolution],
        };
        let factor = if rate >= 150_000.0 {
            4
        } else if rate >= 75_000.0 {
            2
        } else {
            1
        };
        (size * factor).min(16_384)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
    pub(super) algorithm: Algorithm,
    pub(super) morph: f32,
    pub(super) direction: f32,
    pub(super) detail: f32,
    pub(super) gamma: f32,
    pub(super) crest: f32,
    pub(super) bleed: f32,
    pub(super) bleed_release_ms: f32,
    pub(super) ring: f32,
    pub(super) formant_on: bool,
    pub(super) formant_semitones: f32,
    pub(super) transport_playing: bool,
    pub(super) beat_pos: f64,
    pub(super) samples_per_beat: f64,
}

fn smoothstep(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    t * t * (-2.0_f32).mul_add(t, 3.0)
}

fn carrier_stage(m: f32) -> f32 {
    smoothstep(2.0 * m)
}

fn envelope_guide_stage(m: f32) -> f32 {
    1.0 - smoothstep((m - 0.5) * 2.0)
}

fn directional_weight(m: f32) -> f32 {
    let t = m.clamp(0.0, 1.0);
    0.14_f32
        .mul_add((PI * t).sin(), 1.0 - smoothstep(t))
        .clamp(0.0, 1.0)
}

fn deterministic_phase(seed: u64, bin: usize, channel: usize) -> f32 {
    let mut value = seed
        ^ (bin as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (channel as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value ^= value >> 30;
    value = value.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^= value >> 31;
    let unit = (value & 0xFF_FFFF) as f32 / 16_777_216.0;
    unit * std::f32::consts::TAU - PI
}

#[derive(Clone, Copy)]
struct Partial {
    bin: i32,
    left: i32,
    right: i32,
    frequency: f32,
    mass: f32,
    shift: f32,
    rotation: Complex,
}

impl Default for Partial {
    fn default() -> Self {
        Self {
            bin: 1,
            left: 1,
            right: 2,
            frequency: 1.0,
            mass: 0.0,
            shift: 0.0,
            rotation: Complex::new(1.0, 0.0),
        }
    }
}

struct Analysis {
    bins: Spectrum,
    previous: Spectrum,
    mag: Vec<f32>,
    prev_mag: Vec<f32>,
    envelope: Vec<f32>,
    log_env: Vec<f32>,
    gamma_env: Vec<f32>,
    inst_freq: Vec<f32>,
    prev_offset: Vec<f32>,
    tonality: Vec<f32>,
    percussive: Vec<f32>,
    mag_hist: [Vec<f32>; HPR_HISTORY],
    hist_pos: usize,
    peaks: Vec<Partial>,
    history: Vec<Partial>,
    peak_count: usize,
    erb_env: [f32; MAX_ERB_BANDS],
    prev_erb_env: [f32; MAX_ERB_BANDS],
    erb_flux: [f32; MAX_ERB_BANDS],
    atom_energy: [f32; MAX_ATOMS],
    prev_atom_energy: [f32; MAX_ATOMS],
    atom_flux: [f32; MAX_ATOMS],
    lsf: [f32; MAX_LPC_ORDER],
    lpc_resp: Vec<Complex>,
    lpc_order: i32,
    energy: f32,
    l1_slope: f32,
    l2_slope: f32,
    fundamental: f32,
    transient_strength: f32,
    unvoiced_score: f32,
    centroid: f32,
    brightness: f32,
}

fn spectrum(bins: usize) -> Spectrum {
    std::array::from_fn(|_| vec![Complex::default(); bins])
}

impl Analysis {
    fn new(bins: usize) -> Self {
        let scalar = || vec![0.0; bins + 1];
        let mut analysis = Self {
            bins: spectrum(bins),
            previous: spectrum(bins),
            mag: scalar(),
            prev_mag: scalar(),
            envelope: scalar(),
            log_env: scalar(),
            gamma_env: scalar(),
            inst_freq: scalar(),
            prev_offset: scalar(),
            tonality: scalar(),
            percussive: scalar(),
            mag_hist: std::array::from_fn(|_| scalar()),
            hist_pos: 0,
            peaks: vec![Partial::default(); bins],
            history: vec![Partial::default(); bins],
            peak_count: 0,
            erb_env: [0.0; MAX_ERB_BANDS],
            prev_erb_env: [0.0; MAX_ERB_BANDS],
            erb_flux: [0.0; MAX_ERB_BANDS],
            atom_energy: [0.0; MAX_ATOMS],
            prev_atom_energy: [0.0; MAX_ATOMS],
            atom_flux: [0.0; MAX_ATOMS],
            lsf: [0.0; MAX_LPC_ORDER],
            lpc_resp: vec![Complex::default(); bins],
            lpc_order: 0,
            energy: 0.0,
            l1_slope: 0.0,
            l2_slope: 0.0,
            fundamental: 0.0,
            transient_strength: 0.0,
            unvoiced_score: 0.0,
            centroid: 0.0,
            brightness: 0.0,
        };
        analysis.reset();
        analysis
    }

    // These algorithms use the same F0-adaptive envelope. Copy its history
    // into preallocated storage, retaining the destination's own phase tracks.
    fn share(&mut self, source: &Self, track: bool) {
        for ch in 0..2 {
            self.bins[ch].copy_from_slice(&source.bins[ch]);
            self.previous[ch].copy_from_slice(&source.previous[ch]);
        }
        for (dst, src) in self.mag_hist.iter_mut().zip(&source.mag_hist) {
            dst.copy_from_slice(src);
        }
        self.mag.copy_from_slice(&source.mag);
        self.prev_mag.copy_from_slice(&source.prev_mag);
        self.envelope.copy_from_slice(&source.envelope);
        self.log_env.copy_from_slice(&source.log_env);
        self.gamma_env.copy_from_slice(&source.gamma_env);
        self.inst_freq.copy_from_slice(&source.inst_freq);
        self.prev_offset.copy_from_slice(&source.prev_offset);
        self.tonality.copy_from_slice(&source.tonality);
        self.percussive.copy_from_slice(&source.percussive);
        self.hist_pos = source.hist_pos;
        self.energy = source.energy;
        self.l1_slope = source.l1_slope;
        self.l2_slope = source.l2_slope;
        self.fundamental = source.fundamental;
        self.transient_strength = source.transient_strength;
        self.unvoiced_score = source.unvoiced_score;
        self.centroid = source.centroid;
        self.brightness = source.brightness;
        let old_count = self.peak_count;
        if track {
            std::mem::swap(&mut self.history, &mut self.peaks);
        }
        self.peak_count = source.peak_count;
        let peaks = &mut self.peaks[..self.peak_count];
        peaks.copy_from_slice(&source.peaks[..self.peak_count]);
        if track {
            let mut old = 0;
            for peak in peaks {
                peak.rotation = Complex::new(1.0, 0.0);
                peak.shift = 0.0;
                peak.track(&self.history[..old_count], &mut old, true);
            }
        }
    }

    fn reset(&mut self) {
        for buffer in self.bins.iter_mut().chain(&mut self.previous) {
            buffer.fill(Complex::default());
        }
        for buffer in [
            &mut self.mag,
            &mut self.prev_mag,
            &mut self.envelope,
            &mut self.log_env,
            &mut self.gamma_env,
            &mut self.inst_freq,
            &mut self.prev_offset,
            &mut self.tonality,
            &mut self.percussive,
        ]
        .into_iter()
        .chain(&mut self.mag_hist)
        {
            buffer.fill(0.0);
        }
        self.hist_pos = 0;
        self.peak_count = 0;
        self.erb_env.fill(0.0);
        self.prev_erb_env.fill(0.0);
        self.erb_flux.fill(0.0);
        self.atom_energy.fill(0.0);
        self.prev_atom_energy.fill(0.0);
        self.atom_flux.fill(0.0);
        self.lsf.fill(0.0);
        self.lpc_resp.fill(Complex::new(1.0, 0.0));
        self.lpc_order = 0;
        self.energy = 0.0;
        self.l1_slope = 0.0;
        self.l2_slope = 0.0;
        self.fundamental = 0.0;
        self.transient_strength = 0.0;
        self.unvoiced_score = 0.0;
        self.centroid = 0.0;
        self.brightness = 0.0;
    }
}

struct Path {
    rate: f64,
    window: Vec<f32>,
    hop: usize,
    bins: usize,
    erb_position: Vec<f32>,
    sample: u64,
    beat_pulse_this_hop: bool,
    last_beat_sixteenth: Option<i64>,
    fft: PackedFft,
    time_scratch: Vec<f32>,
    time_scratch2: Vec<f32>,
    cep_time: Vec<f32>,
    cep_log: Vec<f32>,
    cep_work: Vec<f32>,
    cep_env: Vec<f32>,
    cep_taper: Vec<f32>,
    warped_mag: Vec<f32>,
    warped_env: Vec<f32>,
    warped_log: Vec<f32>,
    glide_env: Vec<f32>,
    cep_spec: Vec<Complex>,
    conv_spec_a: Vec<Complex>,
    conv_spec_b: Vec<Complex>,
    lpc_resp_mix: Vec<Complex>,
    hybrid: Spectrum,
    product: Spectrum,
    bleed_state: [Vec<f32>; 2],
    harmonic_mask: [Vec<f32>; 2],
    synth_phase: [Vec<f32>; 2],
    clear_reverse: Vec<algorithms::ClearBin>,
    clear_noise_missing: usize,
    freeze_freq: [Vec<f32>; 2],
    // Fracture retains frozen spectra here. Clear stages the next hop's noise.
    phase_memory: [Spectrum; 2],
    freeze_hold: [[f32; MAX_ATOMS]; 2],
    fracture_seed: [u32; 2],
    peak_phase_rot: [Vec<Complex>; 2],
    erb_smooth_gain: [[f32; LOUDNESS_BANDS]; 2],
    smooth_makeup: [f32; 2],
    unvoiced_smooth: [f32; 2],
    convolve_env: [f32; 2],
    convolve_dyn_gain: [f32; 2],
    lpc_r: [f64; MAX_LPC_ORDER + 2],
    lpc_a: [f64; MAX_LPC_ORDER + 2],
    lpc_tmp: [f64; MAX_LPC_ORDER + 2],
    lsf_fallback_count: u32,
}

impl Path {
    fn new(rate: f64, size: usize) -> Self {
        let bins = size / 2;
        let hop = size / 4;
        let rate_to_erb = 0.00437 * rate / size as f64;
        let max_erb = (rate_to_erb * bins as f64).ln_1p();
        let erb_position = (0..=bins)
            .map(|bin| ((rate_to_erb * bin as f64).ln_1p() / max_erb) as f32)
            .collect();
        let window = (0..size)
            .map(|i| (0.5 - 0.5 * (TAU * i as f64 / size as f64).cos()).sqrt() as f32)
            .collect();
        let scalar = || vec![0.0; bins + 1];
        let scalar_pair = || [scalar(), scalar()];
        let complex = || vec![Complex::default(); size];
        Self {
            rate,
            window,
            hop,
            bins,
            erb_position,
            sample: 0,
            beat_pulse_this_hop: false,
            last_beat_sixteenth: None,
            fft: PackedFft::new(size),
            time_scratch: vec![0.0; size * 2],
            time_scratch2: vec![0.0; size * 2],
            cep_time: vec![0.0; size * 2],
            cep_log: scalar(),
            cep_work: scalar(),
            cep_env: scalar(),
            cep_taper: vec![0.0; bins / 2],
            warped_mag: scalar(),
            warped_env: scalar(),
            warped_log: scalar(),
            glide_env: scalar(),
            cep_spec: complex(),
            conv_spec_a: complex(),
            conv_spec_b: complex(),
            lpc_resp_mix: complex(),
            hybrid: spectrum(bins),
            product: spectrum(bins),
            bleed_state: scalar_pair(),
            harmonic_mask: scalar_pair(),
            synth_phase: scalar_pair(),
            clear_reverse: vec![algorithms::ClearBin::default(); bins],
            clear_noise_missing: 0,
            freeze_freq: scalar_pair(),
            phase_memory: [spectrum(bins), spectrum(bins)],
            freeze_hold: [[0.0; MAX_ATOMS]; 2],
            fracture_seed: [0x9E37_79B9, 0x85EB_CA6B],
            peak_phase_rot: std::array::from_fn(|_| vec![Complex::new(1.0, 0.0); bins]),
            erb_smooth_gain: [[1.0; LOUDNESS_BANDS]; 2],
            smooth_makeup: [1.0; 2],
            unvoiced_smooth: [0.0; 2],
            convolve_env: [0.0; 2],
            convolve_dyn_gain: [1.0; 2],
            lpc_r: [0.0; MAX_LPC_ORDER + 2],
            lpc_a: [0.0; MAX_LPC_ORDER + 2],
            lpc_tmp: [0.0; MAX_LPC_ORDER + 2],
            lsf_fallback_count: 0,
        }
    }

    fn reset(&mut self, sample: u64) {
        self.sample = sample;
        self.clear_noise_missing = 2 * (sample as usize % self.hop);
        self.beat_pulse_this_hop = false;
        self.last_beat_sixteenth = None;
        for band in 0..2 {
            self.bleed_state[band].fill(0.0);
            self.harmonic_mask[band].fill(0.5);
            self.synth_phase[band].fill(0.0);
            self.freeze_freq[band].fill(0.0);
            self.freeze_hold[band].fill(0.0);
            for spectrum in &mut self.phase_memory[band] {
                spectrum.fill(Complex::default());
            }
            self.peak_phase_rot[band].fill(Complex::new(1.0, 0.0));
            self.erb_smooth_gain[band].fill(1.0);
        }
        self.fracture_seed = [0x9E37_79B9, 0x85EB_CA6B];
        self.smooth_makeup = [1.0; 2];
        self.unvoiced_smooth = [0.0; 2];
        self.convolve_env = [0.0; 2];
        self.convolve_dyn_gain = [1.0; 2];
        self.lsf_fallback_count = 0;
    }

    fn synthesize(
        &mut self,
        direction: usize,
        carrier: &mut Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let gamma = if ctl.algorithm == Algorithm::Harmonic {
            0.65
        } else {
            ctl.gamma
        };
        let balance = 0.45 * (1.0 - gamma) * (PI * m).sin();
        let guide_level = guide.energy.sqrt();
        let carrier_level = carrier.energy.sqrt();
        let guide_level_eq = guide_level
            * ((carrier_level + MIN_POWER) / (guide_level + MIN_POWER))
                .powf(balance)
                .clamp(0.18, 5.5);
        let carrier_level_eq = carrier_level
            * ((guide_level + MIN_POWER) / (carrier_level + MIN_POWER))
                .powf(balance)
                .clamp(0.18, 5.5);
        let target = blend(guide_level_eq, carrier_level_eq, smoothstep(m));
        match ctl.algorithm {
            Algorithm::Spectral => self.move_partials(direction, carrier, guide, ctl),
            Algorithm::Weave => self.synthesize_weave(direction, carrier, guide, ctl),
            Algorithm::Braid => self.synthesize_braid(carrier, guide, ctl),
            Algorithm::Pulse => self.synthesize_pulse(carrier, guide, ctl),
            Algorithm::Harmonic => self.synthesize_harmonic(direction, carrier, guide, ctl),
            Algorithm::Clear => self.synthesize_clear(direction, carrier, guide, ctl),
            Algorithm::Lattice => self.synthesize_lattice(carrier, guide, ctl),
            Algorithm::Fracture => self.synthesize_fracture(direction, carrier, guide, ctl),
            Algorithm::Voice => self.synthesize_voice(direction, carrier, guide, ctl),
            Algorithm::Convolve => self.synthesize_convolve(direction, carrier, guide, ctl),
            Algorithm::Transplant => self.synthesize_transplant(direction, carrier, guide, ctl),
            Algorithm::ShapeSmooth
            | Algorithm::ShapeCrisp
            | Algorithm::Resonate
            | Algorithm::Mosaic => unreachable!(),
        }
        let mut energy = 0.0;
        let mut l1 = 0.0;
        let mut l2 = 0.0;
        for k in 1..self.bins {
            let power = self.hybrid[0][k].norm_sqr() + self.hybrid[1][k].norm_sqr();
            let weight = self.window[k];
            energy += power;
            l1 += weight * power.sqrt();
            l2 += weight * weight * power;
        }
        let l2 = l2.sqrt();
        let target = if ctl.algorithm == Algorithm::Convolve {
            target * self.convolve_dyn_gain[direction]
        } else {
            target
        };
        let raw = (target / (energy.sqrt() + MIN_POWER)).min(12.0);
        let hop = (self.hop as f64 / self.rate) as f32;
        let makeup = &mut self.smooth_makeup[direction];
        let pole = (-hop / if raw < *makeup { 0.012 } else { 0.055 }).exp();
        *makeup = raw + pole * (*makeup - raw);
        let correction = (raw * 1.35).min(*makeup);
        let max_l1 = guide.l1_slope.max(carrier.l1_slope);
        let max_l2 = guide.l2_slope.max(carrier.l2_slope);
        let spread = (l1 / (l2 + MIN_POWER)).min(
            (guide.l1_slope / (guide.l2_slope + MIN_POWER))
                .max(carrier.l1_slope / (carrier.l2_slope + MIN_POWER)),
        );
        let sparse = ((4.0 - spread) / 1.2).clamp(0.0, 1.0);
        let ceiling = blend(
            1.15 * max_l2 / (l2 + MIN_POWER),
            0.64 * max_l1 / (l1 + MIN_POWER),
            sparse,
        );
        let depth = smoothstep(m.min(1.0 - m) / 0.02);
        let wet = depth * correction.min(ceiling);
        let dry = 1.0 - depth;
        let edge = if m < 0.5 { &guide.bins } else { &carrier.bins };
        let blend_edges = depth > 0.001 && depth < 0.999;
        let mut edge_energy = 0.0;
        let mut mix_energy = 0.0;
        for (hybrid, edge) in self.hybrid.iter_mut().zip(edge) {
            hybrid[0] = edge[0] * dry;
            for (value, &edge) in hybrid[1..].iter_mut().zip(&edge[1..]) {
                *value = *value * wet + edge * dry;
                if blend_edges {
                    edge_energy += edge.norm_sqr();
                    mix_energy += value.norm_sqr();
                }
            }
        }
        if blend_edges && edge_energy > 1e-12 && mix_energy > 1e-12 {
            let target = blend(edge_energy, target * target, depth);
            let comp = (target / mix_energy)
                .sqrt()
                .clamp(0.70, blend(1.45, 1.0, sparse));
            for channel in &mut self.hybrid {
                for value in &mut channel[1..] {
                    *value *= comp;
                }
            }
        }
        if ctl.formant_on && ctl.formant_semitones.abs() > 1.0e-3 {
            self.warp_formants(
                ctl.formant_semitones,
                guide.fundamental.max(carrier.fundamental),
            );
        }
    }

    fn record_hop(&mut self, frame: &mut Analysis, input: &[Frame], ctl: &Controls) {
        std::mem::swap(&mut frame.bins, &mut frame.previous);
        self.transform(input, &mut frame.bins, frame.energy == 0.0);
        self.analyse(frame, ctl);
    }

    fn transform(&mut self, input: &[Frame], bins: &mut Spectrum, first: bool) {
        let size = self.window.len();
        let start = (self.sample as usize % input.len() + input.len() - size) % input.len();
        for (channel, bins) in bins.iter_mut().enumerate() {
            for ((time, &window), frame) in self.time_scratch[..size]
                .iter_mut()
                .zip(&self.window)
                .zip(input[start..].iter().chain(input))
            {
                *time = frame[channel] * window;
            }
            let time = &self.time_scratch[..size];
            if first {
                self.fft.first_spectrum(time, bins);
            } else {
                self.fft.forward(time, bins);
            }
        }
    }

    fn overlap(&mut self, output: &mut [Frame]) {
        let size = self.window.len();
        let norm = 0.5 / size as f32;
        let mask = output.len() - 1;
        for (channel, bins) in self.hybrid.iter().enumerate() {
            self.fft.inverse(bins, &mut self.time_scratch[..size]);
            for (i, (&sample, &weight)) in self.time_scratch[..size]
                .iter()
                .zip(&self.window)
                .enumerate()
            {
                let position = (self.sample as usize + i) & mask;
                output[position][channel] += sample * weight * norm;
            }
        }
    }

    fn transport_hop(&mut self, ctl: &Controls) {
        self.beat_pulse_this_hop = false;
        if ctl.algorithm != Algorithm::Fracture {
            return;
        }
        if ctl.transport_playing && ctl.samples_per_beat > 1.0 {
            let grid = (ctl.beat_pos * 4.0 + 1.0e-9).floor() as i64;
            self.beat_pulse_this_hop = self.last_beat_sixteenth.is_some_and(|last| grid > last);
            self.last_beat_sixteenth = Some(grid);
        } else {
            self.last_beat_sixteenth = None;
        }
    }
}

/// Continuous input for both window sizes and the rolling Mosaic grain history.
pub(super) struct Inputs {
    rings: [Vec<Frame>; 2],
    sample: u64,
}

impl Inputs {
    pub(super) fn new(rate: f64) -> Self {
        let capacity = time::mosaic_history(rate) + (rate * 0.25).round() as usize + 1024;
        Self {
            rings: std::array::from_fn(|_| vec![[0.0; 2]; capacity]),
            sample: 0,
        }
    }

    pub(super) fn reset(&mut self, sample: u64) {
        // Mosaic invalidates older grains by generation. Only STFT can read
        // before this point, and never further back than its largest window.
        let end = sample as usize % self.rings[0].len();
        for ring in &mut self.rings {
            let (head, tail) = ring.split_at_mut(end);
            head.iter_mut()
                .rev()
                .chain(tail.iter_mut().rev())
                .take(super::MAX_WINDOW)
                .for_each(|frame| *frame = [0.0; 2]);
        }
    }

    pub(super) fn push(&mut self, sample: u64, [a, b]: [Frame; 2]) {
        self.sample = sample;
        let slot = sample as usize % self.rings[0].len();
        self.rings[0][slot] = a;
        self.rings[1][slot] = b;
    }

    pub(super) fn read(&self, delay: usize) -> [Frame; 2] {
        let len = self.rings[0].len();
        let slot = (self.sample as usize + len - delay) % len;
        self.rings.each_ref().map(|ring| ring[slot])
    }
}

pub(super) struct Stft {
    path: Path,
    analysed: [Analysis; 2],
    pending_clear: Option<Controls>,
    output: [Vec<Frame>; 2],
    braid: (time::Braid, Vec<Frame>),
    mosaic: Option<(time::Mosaic, ShapeBank)>,
    resonate: Option<resonate::Resonate>,
}

impl Stft {
    pub(super) fn new(rate: f64, size: usize) -> Self {
        let mut result = Self {
            path: Path::new(rate, size),
            analysed: std::array::from_fn(|_| Analysis::new(size / 2)),
            pending_clear: None,
            output: std::array::from_fn(|_| vec![[0.0; 2]; 2 * size]),
            braid: (time::Braid::new(rate), vec![[0.0; 2]; size]),
            mosaic: (size == Algorithm::Mosaic.window(0, rate)).then(|| {
                (
                    time::Mosaic::new(rate, size, size / 4),
                    ShapeBank::new(32, rate, true),
                )
            }),
            resonate: (size == Algorithm::Resonate.window(0, rate))
                .then(|| resonate::Resonate::new(rate, size)),
        };
        result.reset(0);
        result
    }

    pub(super) fn reset(&mut self, sample: u64) {
        self.path.reset(sample);
        self.pending_clear = None;
        for frame in &mut self.analysed {
            frame.reset();
        }
        for ring in &mut self.output {
            ring.fill([0.0; 2]);
        }
        self.braid.0.reset();
        self.braid.1.fill([0.0; 2]);
        if let Some((mosaic, shape)) = &mut self.mosaic {
            mosaic.reset(sample);
            shape.reset();
        }
        if let Some(resonate) = &mut self.resonate {
            resonate.reset();
        }
    }

    fn synthesize_hop(&mut self, ctl: &Controls, contour: Option<&Contour>) {
        let [a, b] = &mut self.analysed;
        self.path.transport_hop(ctl);
        self.path.synthesize(0, b, a, ctl);
        if let Some(contour) = contour {
            for bin in 0..64 {
                let k = 1 + bin * (self.path.bins - 2) / 63;
                let db = 20.0 * self.path.hybrid[0][k].norm().max(1e-5).log10();
                contour.write(bin, ((db + 80.0) / 80.0).clamp(0.0, 1.0));
            }
        }
        self.path.overlap(&mut self.output[0]);
        self.path.synthesize(1, a, b, ctl);
        self.path.overlap(&mut self.output[1]);
    }

    fn finish_clear_hop(&mut self, contour: Option<&Contour>) {
        if let Some(ctl) = self.pending_clear.take() {
            self.synthesize_hop(&ctl, contour);
        }
    }

    pub(super) fn process(
        &mut self,
        inputs: &Inputs,
        ctl: &Controls,
        contour: Option<&Contour>,
        shared: Option<&Self>,
    ) -> [Frame; 2] {
        self.finish_clear_hop(contour);
        let sample = self.path.sample as usize;
        let output_slot = sample & (self.output[0].len() - 1);
        if ctl.algorithm == Algorithm::Braid {
            let (braid, ring) = &mut self.braid;
            let [a, b] = inputs.read(0);
            let input_slot = sample & (ring.len() - 1);
            ring[input_slot] = braid.process(a, b, ctl.detail);
        }
        let ready = self
            .output
            .each_mut()
            .map(|ring| std::mem::take(&mut ring[output_slot]));
        if ctl.algorithm == Algorithm::Clear {
            // The seed depends only on the next hop, so two bins can be prepared per sample.
            let offset = sample % self.path.hop;
            let next_hop = self
                .path
                .sample
                .wrapping_add((self.path.hop - offset) as u64);
            self.path
                .stage_clear_noise((2 * offset).max(1)..2 * offset + 2, next_hop);
        }
        self.path.sample += 1;
        if (self.path.sample as usize).is_multiple_of(self.path.hop) {
            if ctl.algorithm == Algorithm::Clear && self.path.clear_noise_missing > 1 {
                // A reset can occur after part of the current hop has already elapsed.
                self.path
                    .stage_clear_noise(1..self.path.clear_noise_missing, self.path.sample);
                self.path.clear_noise_missing = 0;
            }
            if let Some(active) = shared {
                debug_assert_eq!(self.path.sample, active.path.sample);
                for (frame, source) in self.analysed.iter_mut().zip(&active.analysed) {
                    frame.share(source, ctl.algorithm == Algorithm::Spectral);
                    if ctl.algorithm == Algorithm::Fracture {
                        self.path.compute_atom_features(frame, ctl.detail);
                    }
                    if frame.peak_count == 0 && frame.energy > MIN_POWER {
                        self.path.detect_partials(frame, true);
                    }
                }
            } else {
                for (frame, input) in self.analysed.iter_mut().zip(&inputs.rings) {
                    self.path.record_hop(frame, input, ctl);
                }
            }
            if ctl.algorithm == Algorithm::Braid {
                let mut product = std::mem::take(&mut self.path.product);
                self.path.transform(&self.braid.1, &mut product, false);
                self.path.product = product;
            }
            let [a, b] = &mut self.analysed;
            if ctl.algorithm == Algorithm::Resonate {
                let resonate = self.resonate.as_mut().unwrap();
                resonate.update_targets(ctl, a, b);
                if let Some(contour) = contour {
                    resonate.observe(contour);
                }
            } else if ctl.algorithm == Algorithm::Mosaic {
                let (mosaic, _) = self.mosaic.as_mut().unwrap();
                mosaic.record_hop(inputs.sample, a, b);
                if let Some(contour) = contour {
                    mosaic.observe(contour);
                }
            } else if ctl.algorithm == Algorithm::Clear {
                // Keep the last part of forward synthesis and the reverse
                // direction away from the shared analysis hop. Both are due
                // before reading the next sample, including during a fade.
                self.path.start_clear_hop(b, a, ctl);
                self.pending_clear = Some(*ctl);
            } else {
                self.synthesize_hop(ctl, contour);
            }
        }
        if ctl.algorithm == Algorithm::Resonate {
            let resonate = self.resonate.as_mut().unwrap();
            let [delayed_a, delayed_b] = inputs.read(self.path.window.len());
            resonate.process(delayed_a, delayed_b, ctl)
        } else if ctl.algorithm == Algorithm::Mosaic {
            let (mosaic, shape) = self.mosaic.as_mut().unwrap();
            let [a, b] = &self.analysed;
            let shaped = mosaic.process(ctl, a, b, inputs);
            shape.mosaic_formants(shaped, ctl.formant_on, ctl.formant_semitones)
        } else {
            ready
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear_test_controls() -> Controls {
        Controls {
            algorithm: Algorithm::Clear,
            morph: 0.65,
            direction: 0.5,
            detail: 0.0,
            gamma: 0.5,
            crest: 0.5,
            bleed: 0.0,
            bleed_release_ms: 0.0,
            ring: 0.0,
            formant_on: false,
            formant_semitones: 0.0,
            transport_playing: false,
            beat_pos: 0.0,
            samples_per_beat: 24_000.0,
        }
    }

    #[test]
    fn clear_noise_uses_the_hop_sample_after_unaligned_reset() {
        let controls = clear_test_controls();
        let mut stft = Stft::new(48_000.0, 1_024);
        let mut inputs = Inputs::new(48_000.0);
        let hop = stft.path.hop as u64;
        for reset in [0, hop * 3 - 1, hop * 5 + 13] {
            stft.reset(reset);
            inputs.reset(reset);
            let first_hop = (reset / hop + 1) * hop;
            for hop_sample in [first_hop, first_hop + hop] {
                while stft.path.sample < hop_sample {
                    inputs.push(stft.path.sample, [[0.25, -0.125], [-0.5, 0.0625]]);
                    stft.process(&inputs, &controls, None, None);
                }
                for (direction, spectrum) in stft.path.phase_memory.iter().enumerate() {
                    for (ch, channel) in spectrum.iter().enumerate() {
                        for (k, phasor) in channel.iter().enumerate().skip(1) {
                            let seed = hop_sample + direction as u64 * 17;
                            let expected =
                                Complex::from_polar(1.0, deterministic_phase(seed, k, ch));
                            // The compiler can pair or split sine and cosine in either evaluation.
                            assert!((phasor - expected).norm() <= 2.0 * f32::EPSILON);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clear_reverse_output_keeps_hop_controls_through_automation_and_reset() {
        let mut controls = clear_test_controls();
        let mut deferred = Stft::new(48_000.0, 1_024);
        let mut eager = Stft::new(48_000.0, 1_024);
        let mut inputs = Inputs::new(48_000.0);
        let hop = deferred.path.hop as u64;
        let mut peak = 0.0_f32;
        for reset in [0, hop * 3 - 1, hop * 5 + 13] {
            deferred.reset(reset);
            eager.reset(reset);
            inputs.reset(reset);
            let end = ((reset / hop) + 7) * hop;
            for sample in reset..end {
                if sample.is_multiple_of(hop) {
                    controls.morph = 1.0 - controls.morph;
                    controls.formant_on = !controls.formant_on;
                    controls.formant_semitones = 7.0;
                }
                let a = [
                    ((sample * 9 % 31) as f32 - 15.0) / 32.0,
                    ((sample * 3 % 19) as f32 - 9.0) / 32.0,
                ];
                let b = [
                    ((sample * 5 % 27) as f32 - 13.0) / 32.0,
                    ((sample * 17 % 33) as f32 - 16.0) / 32.0,
                ];
                inputs.push(sample, [a, b]);
                let actual = deferred.process(&inputs, &controls, None, None);
                let expected = eager.process(&inputs, &controls, None, None);
                eager.finish_clear_hop(None);
                assert_eq!(
                    actual.map(|pair| pair.map(f32::to_bits)),
                    expected.map(|pair| pair.map(f32::to_bits))
                );
                peak = peak.max(actual[1][0].abs()).max(actual[1][1].abs());
            }
        }
        assert!(peak > 0.01);
    }

    #[test]
    fn packed_fft_preserves_dc_and_nyquist_at_both_sizes() {
        let mut fft = PackedFft::new(256);
        for size in [256, 512] {
            let input: Vec<_> = (0..size)
                .map(|i| if i % 2 == 0 { 0.75 } else { 0.25 })
                .collect();
            let mut spectrum = vec![Complex::default(); size / 2];
            let mut output = vec![0.0; size];
            fft.forward(&input, &mut spectrum);
            assert_eq!(
                spectrum[0],
                Complex::new(size as f32 / 2.0, size as f32 / 4.0)
            );
            assert!(spectrum[1..].iter().all(|bin| bin.norm_sqr() == 0.0));
            fft.inverse(&spectrum, &mut output);
            assert!(
                output
                    .into_iter()
                    .zip(input)
                    .all(|(a, b)| a == size as f32 * b)
            );
        }
    }
}
