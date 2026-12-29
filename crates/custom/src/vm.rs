// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/vm/Interpreter.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;
use crate::format::{Buffer, Entry, Image, MAX_PARAMETERS, MAX_REGISTERS, Op};
use crate::intrinsics::{self, IntrinsicContext, SampleView};
use crate::verify::MAX_LOOP_DEPTH;

pub(crate) const TAP_LENGTH: usize = 512;

pub(crate) struct AudioBuffer {
    data: Vec<f32>,
    length: usize,
    head: usize,
    table: bool,
}

impl AudioBuffer {
    pub(crate) fn new(buffer: &Buffer, rate: f64) -> Result<Self, Error> {
        let length = buffer.length(rate)?;
        let data = if buffer.initial.is_empty() {
            vec![0.0; length * buffer.channels]
        } else {
            buffer.initial.clone()
        };
        Ok(Self {
            data,
            length,
            head: 0,
            table: buffer.table,
        })
    }

    fn reset(&mut self, definition: &Buffer) {
        self.head = 0;
        if definition.initial.is_empty() {
            self.data.fill(0.0);
        } else {
            self.data.copy_from_slice(&definition.initial);
        }
    }

    fn delay(&self, channel: usize, samples: f64) -> f64 {
        let distance = finite(samples).clamp(0.0, (self.length - 2) as f64);
        let i = distance as usize;
        let near = (self.head + self.length - i) % self.length;
        let far = (near + self.length - 1) % self.length;
        self.interpolate(channel, near, far, distance - i as f64)
    }

    fn interpolate(&self, channel: usize, first: usize, second: usize, fraction: f64) -> f64 {
        let offset = channel * self.length;
        let a = f64::from(self.data[offset + first]);
        let b = f64::from(self.data[offset + second]);
        a + fraction * (b - a)
    }

    fn table_read(&self, channel: usize, index: f64) -> f64 {
        let index = finite(index);
        let first = self.wrapped_index(index);
        self.interpolate(
            channel,
            first,
            (first + 1) % self.length,
            index.fract().rem_euclid(1.0),
        )
    }

    fn wrapped_index(&self, index: f64) -> usize {
        ((finite(index).floor().rem_euclid(self.length as f64)) as usize).min(self.length - 1)
    }

    fn write(&mut self, channel: usize, index: usize, value: f64) {
        self.data[channel * self.length + index] = sample(value);
    }
}

#[derive(Default)]
pub(crate) struct VoiceMemory {
    pub(crate) variables: Vec<f64>,
    pub(crate) sites: Vec<f64>,
}

impl VoiceMemory {
    pub(crate) fn new(image: &Image) -> Self {
        Self {
            variables: image.voice_state.clone(),
            sites: vec![0.0; image.site_slots],
        }
    }

    pub(crate) fn reset(&mut self, image: &Image) {
        self.variables.copy_from_slice(&image.voice_state);
        self.sites.fill(0.0);
    }
}

pub(crate) struct Machine {
    registers: [f64; MAX_REGISTERS],
    state: Vec<f64>,
    sites: Vec<f64>,
    buffers: Vec<AudioBuffer>,
    pub(crate) targets: [f64; MAX_PARAMETERS],
    smoothed: [f64; MAX_PARAMETERS],
    coefficients: [f64; MAX_PARAMETERS],
    taps: [f32; intrinsics::MAX_TAPS as usize],
    tap_frames: [[f32; TAP_LENGTH]; intrinsics::MAX_TAPS as usize],
    tap_count: [u64; intrinsics::MAX_TAPS as usize],
}

impl Machine {
    pub(crate) fn new(image: &Image, rate: f64) -> Result<Self, Error> {
        let buffers = image
            .buffers
            .iter()
            .map(|buffer| AudioBuffer::new(buffer, rate))
            .collect::<Result<_, _>>()?;
        let mut machine = Self {
            registers: [0.0; MAX_REGISTERS],
            state: image.device_state.clone(),
            sites: vec![0.0; image.site_slots],
            buffers,
            targets: [0.0; MAX_PARAMETERS],
            smoothed: [0.0; MAX_PARAMETERS],
            coefficients: [0.0; MAX_PARAMETERS],
            taps: [0.0; intrinsics::MAX_TAPS as usize],
            tap_frames: [[0.0; TAP_LENGTH]; intrinsics::MAX_TAPS as usize],
            tap_count: [0; intrinsics::MAX_TAPS as usize],
        };
        for p in &image.params {
            let slot = usize::from(p.slot);
            machine.targets[slot] = p.display(p.normalized(p.default));
            machine.smoothed[slot] = p.default;
            if p.smoothed {
                let ms = f64::from(p.smoothing_ms).max(0.1);
                machine.coefficients[slot] = f64::from((-1000.0 / (ms * rate)).exp() as f32);
            }
        }
        Ok(machine)
    }

    pub(crate) fn reset(&mut self, image: &Image) {
        self.registers.fill(0.0);
        self.state.copy_from_slice(&image.device_state);
        self.sites.fill(0.0);
        self.taps.fill(0.0);
        for (buffer, definition) in self.buffers.iter_mut().zip(&image.buffers) {
            buffer.reset(definition);
        }
    }

    pub(crate) fn smooth(&mut self, image: &Image) {
        for p in &image.params {
            let i = usize::from(p.slot);
            let target = self.targets[i];
            self.smoothed[i] = target + self.coefficients[i] * (self.smoothed[i] - target);
        }
    }

    pub(crate) fn snap_smoothing(&mut self) {
        self.smoothed = self.targets;
    }

    pub(crate) fn taps(&self) -> &[f32] {
        &self.taps
    }

    pub(crate) fn visit_tap(&self, tap: usize, cursor: u64, mut emit: impl FnMut(f32)) -> u64 {
        let Some(&end) = self.tap_count.get(tap) else {
            return cursor;
        };
        for position in cursor.max(end.saturating_sub(TAP_LENGTH as u64))..end {
            emit(self.tap_frames[tap][position as usize % TAP_LENGTH]);
        }
        end
    }

    pub(crate) fn advance_buffers(&mut self) {
        for buffer in &mut self.buffers {
            if !buffer.table {
                buffer.head = (buffer.head + 1) % buffer.length;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Signal<'a> {
    pub(crate) input: [f64; 4],
    pub(crate) output: [f64; 2],
    pub(crate) globals: [f64; 5],
    pub(crate) event: [f64; 8],
    pub(crate) samples: &'a [SampleView<'a>],
}

#[derive(Clone, Copy, Default)]
struct LoopFrame {
    start: usize,
    end: usize,
    remaining: usize,
    index: usize,
}

pub(crate) fn run(
    machine: &mut Machine,
    image: &Image,
    entry: Entry,
    signal: &mut Signal<'_>,
    voice: Option<&mut VoiceMemory>,
    budget: &mut usize,
) -> Result<(), Error> {
    run_entry::<false>(machine, image, entry, signal, voice, budget, |_, _| {})
}

pub(crate) fn run_midi(
    machine: &mut Machine,
    image: &Image,
    entry: Entry,
    signal: &mut Signal<'_>,
    budget: &mut usize,
    send: impl FnMut([f64; 6], bool),
) -> Result<(), Error> {
    run_entry::<true>(machine, image, entry, signal, None, budget, send)
}

fn charge(budget: &mut usize, start: usize, length: usize) -> Result<(), Error> {
    *budget = budget.checked_sub(length).ok_or(Error::Instruction {
        instruction: start,
        reason: "runtime instruction budget",
    })?;
    Ok(())
}

fn run_entry<const MIDI: bool>(
    machine: &mut Machine,
    image: &Image,
    entry: Entry,
    signal: &mut Signal<'_>,
    mut voice: Option<&mut VoiceMemory>,
    budget: &mut usize,
    mut send: impl FnMut([f64; 6], bool),
) -> Result<(), Error> {
    use Op::*;
    if MIDI {
        *budget = budget
            .checked_sub(entry.cost)
            .ok_or(Error::Limit("runtime instruction budget"))?;
    } else {
        // Jumps only go forward. Charge the first pass here and each loop
        // repeat below, including instructions with zero static weight.
        charge(budget, entry.start, entry.length)?;
    }
    let r = &mut machine.registers;
    // Constructors put a literal zero in the ID field. An incoming ID can also equal zero.
    let mut literal_zero = [false; MAX_REGISTERS];
    let mut pc = entry.start;
    let end = entry.start + entry.length;
    let mut loops = [LoopFrame::default(); MAX_LOOP_DEPTH];
    let mut depth = 0;
    loop {
        while depth > 0 && pc == loops[depth - 1].end {
            let current = &mut loops[depth - 1];
            current.remaining -= 1;
            if current.remaining == 0 {
                depth -= 1;
            } else {
                r[current.index] += 1.0;
                if MIDI {
                    literal_zero[current.index] = false;
                } else {
                    charge(budget, current.start, current.end - current.start)?;
                }
                pc = current.start;
            }
        }
        if pc >= end {
            return Ok(());
        }
        let instruction = image.code[pc];
        let (a, b, c, imm) = (instruction.a, instruction.b, instruction.c, instruction.imm);
        let (x, y, z) = (r[a], r[b], r[c]);
        let value = match instruction.op {
            Nop => None,
            Mov => Some(y),
            Ldc => Some(image.constants[imm]),
            Ldp => Some(machine.targets[imm]),
            Ldps => Some(machine.smoothed[imm]),
            Lds => Some(machine.state[imm]),
            Sts => {
                machine.state[imm] = finite(x);
                None
            }
            Ldin => Some(signal.input[imm]),
            Stout | Stoutm => {
                signal.output[imm] = if instruction.op == Stout { x } else { x * y };
                None
            }
            Ldg => Some(signal.globals[imm]),
            Add => Some(y + z),
            Sub => Some(y - z),
            Mul => Some(y * z),
            Div => Some(if z == 0.0 { 0.0 } else { y / z }),
            Mod => Some(if z == 0.0 { 0.0 } else { y % z }),
            Neg => Some(-y),
            Abs => Some(y.abs()),
            Min => Some(y.min(z)),
            Max => Some(y.max(z)),
            Fma => Some(y.mul_add(z, x)),
            Lt => Some(f64::from(y < z)),
            Le => Some(f64::from(y <= z)),
            Eq => Some(f64::from(y == z)),
            Ne => Some(f64::from(y != z)),
            Sel => Some(if x != 0.0 { y } else { z }),
            And => Some(f64::from(y != 0.0 && z != 0.0)),
            Or => Some(f64::from(y != 0.0 || z != 0.0)),
            Not => Some(f64::from(y == 0.0)),
            Sin => Some(y.sin()),
            Cos => Some(y.cos()),
            Tan => Some(y.tan()),
            Tanh => Some(y.tanh()),
            Exp => Some(y.min(700.0).exp()),
            Log => Some(if y > 0.0 { y.ln() } else { 0.0 }),
            Pow => Some(finite(y.powf(z))),
            Sqrt => Some(if y > 0.0 { y.sqrt() } else { 0.0 }),
            Floor => Some(y.floor()),
            Ceil => Some(y.ceil()),
            Round => Some(y.round()),
            Clamp => Some(y.max(z.min(x))),
            Wrap => Some(wrap(y, z)),
            Fold => Some(if z > 0.0 {
                let phase = wrap(y + z, 4.0 * z);
                if phase < 2.0 * z {
                    phase - z
                } else {
                    3.0 * z - phase
                }
            } else {
                0.0
            }),
            Jmpf | Jz => {
                if instruction.op == Jmpf || x == 0.0 {
                    pc += imm;
                    continue;
                }
                None
            }
            Loop => {
                loops[depth] = LoopFrame {
                    start: pc + 1,
                    end: pc + 1 + (imm >> 16),
                    remaining: imm & 0xffff,
                    index: a,
                };
                depth += 1;
                Some(0.0)
            }
            Ret => return Ok(()),
            Call => {
                let site = image.sites[imm];
                let intrinsic =
                    intrinsics::find(site.intrinsic).ok_or(Error::Intrinsic(site.intrinsic))?;
                let mut input = [0.0; intrinsics::MAX_INPUTS];
                let inputs = intrinsic.args.len();
                let outputs = usize::from(intrinsic.outputs);
                input[..inputs].copy_from_slice(&r[a..a + inputs]);
                let mut tap_write = |tap: i32, value| {
                    let index = tap as usize;
                    if let Some(slot) = machine.taps.get_mut(index) {
                        let value = sample(f64::from(value));
                        *slot = value;
                        let count = &mut machine.tap_count[index];
                        machine.tap_frames[index][*count as usize % TAP_LENGTH] = value;
                        *count = count.saturating_add(1);
                    }
                };
                let mut context = IntrinsicContext {
                    sample_rate: signal.globals[0],
                    tap_write: Some(&mut tap_write),
                    samples: signal.samples,
                };
                let state = voice
                    .as_mut()
                    .map_or(&mut machine.sites, |voice| &mut voice.sites);
                if !intrinsic.call_kernel(
                    &input[..inputs],
                    &mut r[b..b + outputs],
                    &mut state[site.offset..site.offset + site.size],
                    &mut context,
                    true,
                ) {
                    return Err(Error::Fault("invalid intrinsic call"));
                }
                if MIDI {
                    literal_zero[b..b + outputs].fill(false);
                }
                None
            }
            Bread => Some(machine.buffers[imm].delay(c, y)),
            Bwrite => {
                let buffer = &mut machine.buffers[imm];
                buffer.write(c, buffer.head, x);
                None
            }
            Tat => Some(machine.buffers[imm].table_read(c, y)),
            Tset => {
                let buffer = &mut machine.buffers[imm];
                buffer.write(c, buffer.wrapped_index(y), x);
                None
            }
            Send => {
                let mut event = [0.0; 6];
                event.copy_from_slice(&r[a..a + 6]);
                send(event, literal_zero[a + 5]);
                None
            }
            Ldev => Some(signal.event[imm]),
            Stev => return Err(Error::Fault("unverified opcode")),
            Mulc => Some(y * image.constants[imm]),
            Addc => Some(y + image.constants[imm]),
            Ldv => Some(
                voice
                    .as_ref()
                    .ok_or(Error::Fault("missing voice state"))?
                    .variables[imm],
            ),
            Stv => {
                voice
                    .as_mut()
                    .ok_or(Error::Fault("missing voice state"))?
                    .variables[imm] = finite(x);
                None
            }
        };
        if let Some(value) = value {
            r[a] = value;
            if MIDI {
                literal_zero[a] = match instruction.op {
                    Ldc => value == 0.0,
                    Mov => literal_zero[b],
                    _ => false,
                };
            }
        }
        pc += 1;
    }
}

fn wrap(x: f64, size: f64) -> f64 {
    if size == 0.0 {
        0.0
    } else {
        x - size * (x / size).floor()
    }
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

pub(crate) fn sample(value: f64) -> f32 {
    let sample = value as f32;
    if sample.is_finite() { sample } else { 0.0 }
}
