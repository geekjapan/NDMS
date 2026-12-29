// SPDX-License-Identifier: AGPL-3.0-only
// Radix-4 real FFT ported from Signalsmith Linear (SimpleFFT, SplitFFT and RealFFT in fft.h).
// Copyright (c) 2025 Signalsmith Audio. See crates/clip/vendor/signalsmith-linear/LICENSE.txt.

use num_complex::Complex32 as Complex;
use std::f64::consts::{FRAC_PI_2, TAU};

/// Real FFT with the operation order and f32 twiddles of Nota's portable `RealFft`.
///
/// Phase and tonality decisions branch on the last bits of a spectrum, so a
/// different power-of-two algorithm drifts away from the reference output.
/// Bin 0 packs DC and Nyquist. The inverse is unscaled.
pub(crate) struct LinearFft {
    passes: Vec<Pass>,
    /// A radix-2 pass comes first when the complex size is an odd power of two.
    radix2: bool,
    twiddles: Split,
    time: Split,
    work: Split,
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
}

struct Pass {
    stride: usize,
    /// Rotations of the second, third and fourth input block of each butterfly.
    twiddles: [Split; 3],
}

struct Split {
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Split {
    fn zeroed(len: usize) -> Self {
        Self {
            re: vec![0.0; len],
            im: vec![0.0; len],
        }
    }

    fn polar(phases: impl Iterator<Item = f64>) -> Self {
        let (re, im) = phases
            .map(|phase| {
                let phase = phase as f32;
                (phase.cos(), phase.sin())
            })
            .unzip();
        Self { re, im }
    }

    fn at(&self, index: usize) -> [f32; 2] {
        [self.re[index], self.im[index]]
    }
}

impl LinearFft {
    /// `size` is the real length, a power of two of at least 16.
    pub(crate) fn new(size: usize) -> Self {
        assert!(size >= 16 && size.is_power_of_two());
        let bins = size / 2;
        let radix2 = !bins.ilog2().is_multiple_of(2);
        let mut passes = Vec::new();
        let mut stride = if radix2 { bins / 2 } else { bins };
        while stride > 1 {
            stride /= 4;
            let twiddles = [1, 2, 3].map(|factor| {
                Split::polar(
                    (0..bins / 4 / stride)
                        .map(|i| -TAU * (i * factor * stride) as f64 / bins as f64),
                )
            });
            passes.push(Pass { stride, twiddles });
        }
        Self {
            passes,
            radix2,
            twiddles: Split::polar(
                (0..=bins / 2).map(|i| i as f64 * (-TAU / size as f64) - FRAC_PI_2),
            ),
            time: Split::zeroed(bins),
            work: Split::zeroed(bins),
            #[cfg(target_arch = "x86_64")]
            avx2: std::arch::is_x86_feature_detected!("avx2"),
        }
    }

    pub(crate) fn size(&self) -> usize {
        2 * self.time.re.len()
    }

    pub(crate) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: The plan detected AVX2 when it was prepared.
            unsafe { self.forward_avx2(input, output) };
            return;
        }
        self.run_forward(input, output);
    }

    pub(crate) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: The plan detected AVX2 when it was prepared.
            unsafe { self.inverse_avx2(input, output) };
            return;
        }
        self.run_inverse(input, output);
    }

    // Wider registers for the same operations. The result is identical to the baseline build.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn forward_avx2(&mut self, input: &[f32], output: &mut [Complex]) {
        self.run_forward(input, output);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn inverse_avx2(&mut self, input: &[Complex], output: &mut [f32]) {
        self.run_inverse(input, output);
    }

    #[inline(always)]
    fn run_forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let bins = self.time.re.len();
        let half = bins / 2;
        for ((pair, re), im) in input[..2 * bins]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(&mut self.time.re)
            .zip(&mut self.time.im)
        {
            [*re, *im] = *pair;
        }
        let (freq, out) =
            Self::transform::<false>(self.radix2, &self.passes, &mut self.time, &mut self.work);
        let unpack = |[re, im]: [f32; 2], [mirror_re, mirror_im]: [f32; 2], [wr, wi]: [f32; 2]| {
            let odd = [(re + mirror_re) * 0.5, (im - mirror_im) * 0.5];
            let even = [(re - mirror_re) * 0.5, (im + mirror_im) * 0.5];
            let rotated = [even[0] * wr - even[1] * wi, even[1] * wr + even[0] * wi];
            [
                [odd[0] + rotated[0], odd[1] + rotated[1]],
                [odd[0] - rotated[0], rotated[1] - odd[1]],
            ]
        };
        let twiddles = &self.twiddles;
        let (re, mirror_re) = freq.re[..bins].split_at(half);
        let (im, mirror_im) = freq.im[..bins].split_at(half);
        {
            let (low_re, high_re) = out.re[..bins].split_at_mut(half);
            let (low_im, high_im) = out.im[..bins].split_at_mut(half);
            let (wr, wi) = (&twiddles.re[..half], &twiddles.im[..half]);
            for i in 1..half {
                let mirror = half - i;
                let [low, high] = unpack(
                    [re[i], im[i]],
                    [mirror_re[mirror], mirror_im[mirror]],
                    [wr[i], wi[i]],
                );
                [low_re[i], low_im[i]] = low;
                [high_re[mirror], high_im[mirror]] = high;
            }
        }
        out.re[0] = freq.re[0] + freq.im[0];
        out.im[0] = freq.re[0] - freq.im[0];
        // The middle bin mirrors itself. The mirrored value is stored last.
        let middle = freq.at(half);
        [out.re[half], out.im[half]] = unpack(middle, middle, twiddles.at(half))[1];
        for ((bin, &re), &im) in output[..bins].iter_mut().zip(&out.re).zip(&out.im) {
            *bin = Complex::new(re, im);
        }
    }

    #[inline(always)]
    fn run_inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let bins = self.time.re.len();
        let half = bins / 2;
        for ((bin, re), im) in input[..bins]
            .iter()
            .zip(&mut self.work.re)
            .zip(&mut self.work.im)
        {
            [*re, *im] = [bin.re, bin.im];
        }
        let pack = |[re, im]: [f32; 2], [mirror_re, mirror_im]: [f32; 2], [wr, wi]: [f32; 2]| {
            let odd = [re + mirror_re, im - mirror_im];
            let rotated = [re - mirror_re, im + mirror_im];
            let even = [
                rotated[0] * wr + rotated[1] * wi,
                rotated[1] * wr - rotated[0] * wi,
            ];
            [
                [odd[0] + even[0], odd[1] + even[1]],
                [odd[0] - even[0], even[1] - odd[1]],
            ]
        };
        {
            let twiddles = &self.twiddles;
            let (freq, out) = (&self.work, &mut self.time);
            let (re, mirror_re) = freq.re[..bins].split_at(half);
            let (im, mirror_im) = freq.im[..bins].split_at(half);
            let (low_re, high_re) = out.re[..bins].split_at_mut(half);
            let (low_im, high_im) = out.im[..bins].split_at_mut(half);
            let (wr, wi) = (&twiddles.re[..half], &twiddles.im[..half]);
            for i in 1..half {
                let mirror = half - i;
                let [low, high] = pack(
                    [re[i], im[i]],
                    [mirror_re[mirror], mirror_im[mirror]],
                    [wr[i], wi[i]],
                );
                [low_re[i], low_im[i]] = low;
                [high_re[mirror], high_im[mirror]] = high;
            }
            out.re[0] = freq.re[0] + freq.im[0];
            out.im[0] = freq.re[0] - freq.im[0];
            let middle = freq.at(half);
            [out.re[half], out.im[half]] = pack(middle, middle, twiddles.at(half))[1];
        }
        let (time, _) =
            Self::transform::<true>(self.radix2, &self.passes, &mut self.time, &mut self.work);
        for ((pair, &re), &im) in output[..2 * bins]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&time.re)
            .zip(&time.im)
        {
            *pair = [re, im];
        }
    }

    /// Transform `source` in place. Returns the result and the other buffer, free for reuse.
    #[inline(always)]
    fn transform<'a, const INVERSE: bool>(
        radix2: bool,
        passes: &[Pass],
        mut source: &'a mut Split,
        mut target: &'a mut Split,
    ) -> (&'a Split, &'a mut Split) {
        let bins = source.re.len();
        if radix2 {
            let half = bins / 2;
            for (source, target) in [(&source.re, &mut target.re), (&source.im, &mut target.im)] {
                let (a, b) = source[..bins].split_at(half);
                let (sum, difference) = target[..bins].split_at_mut(half);
                for i in 0..half {
                    sum[i] = a[i] + b[i];
                    difference[i] = a[i] - b[i];
                }
            }
            std::mem::swap(&mut source, &mut target);
        }
        for pass in passes {
            // A constant stride unrolls the two passes with the shortest inner loops.
            match pass.stride {
                1 => pass.run_single::<INVERSE>(source, target),
                4 => pass.run::<INVERSE>(4, source, target),
                stride => pass.run::<INVERSE>(stride, source, target),
            }
            std::mem::swap(&mut source, &mut target);
        }
        (source, target)
    }
}

/// Combine four quarter-size transforms, as `SimpleFFT::combine4`.
#[inline(always)]
fn butterfly<const INVERSE: bool>(
    [a, b, c, d]: [[f32; 2]; 4],
    [wb, wc, wd]: [[f32; 2]; 3],
) -> [[f32; 2]; 4] {
    let rotate = |[re, im]: [f32; 2], [wr, wi]: [f32; 2]| {
        if INVERSE {
            [re * wr + im * wi, im * wr - re * wi]
        } else {
            [re * wr - im * wi, im * wr + re * wi]
        }
    };
    let (b, c, d) = (rotate(b, wb), rotate(c, wc), rotate(d, wd));
    let ac0 = [a[0] + c[0], a[1] + c[1]];
    let ac1 = [a[0] - c[0], a[1] - c[1]];
    let bd0 = [b[0] + d[0], b[1] + d[1]];
    let bd1 = if INVERSE {
        [b[0] - d[0], b[1] - d[1]]
    } else {
        [d[0] - b[0], d[1] - b[1]]
    };
    [
        [ac0[0] + bd0[0], ac0[1] + bd0[1]],
        [ac1[0] - bd1[1], ac1[1] + bd1[0]],
        [ac0[0] - bd0[0], ac0[1] - bd0[1]],
        [ac1[0] + bd1[1], ac1[1] - bd1[0]],
    ]
}

/// Four equal parts of a buffer.
macro_rules! quarters {
    ($buffer:expr, $split:ident) => {{
        let quarter = $buffer.len() / 4;
        let (a, rest) = $buffer.$split(quarter);
        let (b, rest) = rest.$split(quarter);
        let (c, d) = rest.$split(quarter);
        [a, b, c, d]
    }};
}

impl Pass {
    #[inline(always)]
    fn run<const INVERSE: bool>(&self, stride: usize, source: &Split, target: &mut Split) {
        let [ar, br, cr, dr] = quarters!(target.re, split_at_mut);
        let [ai, bi, ci, di] = quarters!(target.im, split_at_mut);
        let blocks = source
            .re
            .chunks_exact(4 * stride)
            .zip(source.im.chunks_exact(4 * stride))
            .enumerate();
        for (i, (re, im)) in blocks {
            let twiddles = self.twiddles.each_ref().map(|twiddles| twiddles.at(i));
            let re = quarters!(re, split_at);
            let im = quarters!(im, split_at);
            let range = i * stride..(i + 1) * stride;
            let out_re =
                [&mut *ar, &mut *br, &mut *cr, &mut *dr].map(|quarter| &mut quarter[range.clone()]);
            let out_im =
                [&mut *ai, &mut *bi, &mut *ci, &mut *di].map(|quarter| &mut quarter[range.clone()]);
            for s in 0..stride {
                let result = butterfly::<INVERSE>(
                    [
                        [re[0][s], im[0][s]],
                        [re[1][s], im[1][s]],
                        [re[2][s], im[2][s]],
                        [re[3][s], im[3][s]],
                    ],
                    twiddles,
                );
                for (part, [re, im]) in result.into_iter().enumerate() {
                    out_re[part][s] = re;
                    out_im[part][s] = im;
                }
            }
        }
    }

    #[inline(always)]
    fn run_single<const INVERSE: bool>(&self, source: &Split, target: &mut Split) {
        let quarter = source.re.len() / 4;
        let re = &source.re.as_chunks::<4>().0[..quarter];
        let im = &source.im.as_chunks::<4>().0[..quarter];
        let [ar, br, cr, dr] = quarters!(target.re, split_at_mut).map(|out| &mut out[..quarter]);
        let [ai, bi, ci, di] = quarters!(target.im, split_at_mut).map(|out| &mut out[..quarter]);
        let [b, c, d] = self
            .twiddles
            .each_ref()
            .map(|twiddles| (&twiddles.re[..quarter], &twiddles.im[..quarter]));
        for i in 0..quarter {
            let (re, im) = (re[i], im[i]);
            let [a_out, b_out, c_out, d_out] = butterfly::<INVERSE>(
                [
                    [re[0], im[0]],
                    [re[1], im[1]],
                    [re[2], im[2]],
                    [re[3], im[3]],
                ],
                [[b.0[i], b.1[i]], [c.0[i], c.1[i]], [d.0[i], d.1[i]]],
            );
            [ar[i], ai[i]] = a_out;
            [br[i], bi[i]] = b_out;
            [cr[i], ci[i]] = c_out;
            [dr[i], di[i]] = d_out;
        }
    }
}
