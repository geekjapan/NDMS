// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from the Nota custom device intrinsic registry.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod catalog;
mod kernels;

pub const MAX_INPUTS: usize = 6;
pub const MAX_OUTPUTS: usize = 3;
pub const MAX_SAMPLE_SLOTS: usize = 8;
pub const MAX_TAPS: i32 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rate {
    Any,
    Sample,
    Event,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntrinsicArg {
    pub name: &'static str,
    pub default: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
pub struct SampleView<'a> {
    /// Public intrinsic calls expect channel-major PCM. Channel n starts at n times the frame count.
    pub data: &'a [f32],
    pub frames: usize,
    pub channels: usize,
    pub sample_rate: f64,
}

pub struct IntrinsicContext<'a> {
    pub sample_rate: f64,
    /// A real-time writer backed by prepared tap storage.
    pub tap_write: Option<&'a mut dyn FnMut(i32, f32)>,
    pub samples: &'a [SampleView<'a>],
}

impl Default for IntrinsicContext<'_> {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            tap_write: None,
            samples: &[],
        }
    }
}

struct KernelContext<'a, 'b> {
    audio: &'a mut IntrinsicContext<'b>,
    interleaved_samples: bool,
}

type Kernel = fn(&[f64], &mut [f64], &mut [f64], &mut KernelContext<'_, '_>);

#[derive(Debug)]
pub struct Intrinsic {
    pub id: u16,
    pub name: &'static str,
    pub family: &'static str,
    pub args: &'static [IntrinsicArg],
    pub outputs: u8,
    pub state: u16,
    pub rate: Rate,
    pub kinds: u8,
    pub cost: u16,
    pub test_only: bool,
    pub description: &'static str,
    kernel: Option<Kernel>,
}

impl Intrinsic {
    pub fn is_supported(&self) -> bool {
        self.kernel.is_some() && !self.test_only
    }

    pub fn required(&self) -> usize {
        self.args.iter().filter(|arg| arg.default.is_none()).count()
    }

    /// Call a validated kernel with full native argument arity. A failed
    /// boundary check leaves outputs and state untouched.
    pub fn call(
        &self,
        input: &[f64],
        output: &mut [f64],
        state: &mut [f64],
        context: &mut IntrinsicContext<'_>,
    ) -> bool {
        self.call_kernel(input, output, state, context, false)
    }

    pub(crate) fn call_kernel(
        &self,
        input: &[f64],
        output: &mut [f64],
        state: &mut [f64],
        context: &mut IntrinsicContext<'_>,
        interleaved_samples: bool,
    ) -> bool {
        let (Some(kernel), Some(output), Some(state)) = (
            self.kernel,
            output.get_mut(..usize::from(self.outputs)),
            state.get_mut(..usize::from(self.state)),
        ) else {
            return false;
        };
        if input.len() != self.args.len()
            || !context.sample_rate.is_finite()
            || context.sample_rate <= 0.0
        {
            return false;
        }
        kernel(
            input,
            output,
            state,
            &mut KernelContext {
                audio: context,
                interleaved_samples,
            },
        );
        true
    }
}

pub fn all() -> &'static [Intrinsic] {
    &catalog::INTRINSICS
}

pub fn find(id: u16) -> Option<&'static Intrinsic> {
    all().get(usize::from(id))
}

pub fn find_by_name(name: &str) -> Option<&'static Intrinsic> {
    all().iter().find(|intrinsic| intrinsic.name == name)
}

#[cfg(test)]
mod tests;
