// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/vm/{Interpreter,ChunkInterpreter}.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;
use crate::format::{Buffer, Entry, Image, MAX_PARAMETERS, MAX_REGISTERS, Op, Role};
use crate::intrinsics::{self, IntrinsicContext, SampleView};
use crate::verify::MAX_LOOP_DEPTH;

pub(crate) const TAP_LENGTH: usize = 512;
pub(crate) const CHUNK: usize = 32;

// Only site-local state may carry across lanes. Each call must visit its
// site in frame order, so repeated sites and calls in loops stay scalar.
fn chunkable(image: &Image, entry: Entry) -> bool {
    use Op::*;
    let mut called = vec![false; image.sites.len()];
    let mut loop_end = 0;
    for pc in entry.start..entry.start + entry.length {
        let instruction = image.code[pc];
        match instruction.op {
            Sts | Stv | Bread | Bwrite | Tset | Jmpf | Jz | Send | Stev => return false,
            Loop => loop_end = loop_end.max(pc + 1 + (instruction.imm >> 16)),
            Call => {
                if pc < loop_end || called[instruction.imm] {
                    return false;
                }
                called[instruction.imm] = true;
            }
            _ => {}
        }
    }
    true
}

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
    chunk_registers: Vec<f64>,
    chunk_smoothed: Vec<[f64; CHUNK]>,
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
        let process = image
            .entry(Role::Process)
            .or(image.entry(Role::VoiceProcess));
        let registers = process
            .filter(|&entry| chunkable(image, entry))
            .map_or(0, |entry| entry.registers);
        let mut machine = Self {
            registers: [0.0; MAX_REGISTERS],
            chunk_registers: vec![0.0; registers * CHUNK],
            chunk_smoothed: if registers > 0 && !image.params.is_empty() {
                vec![[0.0; CHUNK]; MAX_PARAMETERS]
            } else {
                Vec::new()
            },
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
        self.chunk_registers.fill(0.0);
        self.state.copy_from_slice(&image.device_state);
        self.sites.fill(0.0);
        self.taps.fill(0.0);
        for (buffer, definition) in self.buffers.iter_mut().zip(&image.buffers) {
            buffer.reset(definition);
        }
    }

    pub(crate) fn width(&self) -> usize {
        if self.chunk_registers.is_empty() {
            1
        } else {
            CHUNK
        }
    }

    pub(crate) fn smooth(&mut self, image: &Image, frames: usize) {
        for p in &image.params {
            let i = usize::from(p.slot);
            let target = self.targets[i];
            let mut value = self.smoothed[i];
            if self.chunk_registers.is_empty() {
                value = target + self.coefficients[i] * (value - target);
            } else {
                for lane in &mut self.chunk_smoothed[i][..frames] {
                    value = target + self.coefficients[i] * (value - target);
                    *lane = value;
                }
            }
            self.smoothed[i] = value;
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

    pub(crate) fn advance_buffers(&mut self, frames: usize) {
        for buffer in &mut self.buffers {
            if !buffer.table {
                buffer.head = (buffer.head + frames) % buffer.length;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Signal<'a> {
    pub(crate) input: [[f64; 4]; CHUNK],
    pub(crate) output: [[f64; 2]; CHUNK],
    pub(crate) beat: [f64; CHUNK],
    pub(crate) frames: usize,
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
    if machine.width() == CHUNK && matches!(entry.role, Role::Process | Role::VoiceProcess) {
        run_entry::<false, CHUNK>(machine, image, entry, signal, voice, budget, |_, _| {})
    } else {
        run_entry::<false, 1>(machine, image, entry, signal, voice, budget, |_, _| {})
    }
}

pub(crate) fn run_midi(
    machine: &mut Machine,
    image: &Image,
    entry: Entry,
    signal: &mut Signal<'_>,
    budget: &mut usize,
    send: impl FnMut([f64; 6], bool),
) -> Result<(), Error> {
    run_entry::<true, 1>(machine, image, entry, signal, None, budget, send)
}

fn charge(budget: &mut usize, start: usize, length: usize) -> Result<(), Error> {
    *budget = budget.checked_sub(length).ok_or(Error::Instruction {
        instruction: start,
        reason: "runtime instruction budget",
    })?;
    Ok(())
}

fn run_entry<const MIDI: bool, const N: usize>(
    machine: &mut Machine,
    image: &Image,
    entry: Entry,
    signal: &mut Signal<'_>,
    mut voice: Option<&mut VoiceMemory>,
    budget: &mut usize,
    mut send: impl FnMut([f64; 6], bool),
) -> Result<(), Error> {
    use Op::*;
    use std::array::from_fn;
    if MIDI {
        *budget = budget
            .checked_sub(entry.cost)
            .ok_or(Error::Limit("runtime instruction budget"))?;
    } else {
        // Jumps only go forward. Charge the first pass here and each loop
        // repeat below, including instructions with zero static weight.
        charge(budget, entry.start, entry.length)?;
    }
    let (r, frames) = if N == 1 {
        (machine.registers.as_chunks_mut::<N>().0, 1)
    } else {
        (
            machine.chunk_registers.as_chunks_mut::<N>().0,
            signal.frames,
        )
    };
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
                for index in &mut r[current.index] {
                    *index += 1.0;
                }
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
        let value = match instruction.op {
            Nop => None,
            Mov => Some(r[b]),
            Ldc => Some([image.constants[imm]; N]),
            Ldp => Some([machine.targets[imm]; N]),
            Ldps if N == 1 => Some([machine.smoothed[imm]; N]),
            Ldps => Some(from_fn(|i| machine.chunk_smoothed[imm][i])),
            Lds => Some([machine.state[imm]; N]),
            Sts => {
                machine.state[imm] = finite(r[a][0]);
                None
            }
            Ldin => Some(from_fn(|i| signal.input[i][imm])),
            Stout | Stoutm => {
                for (i, out) in signal.output[..frames].iter_mut().enumerate() {
                    out[imm] = if instruction.op == Stout {
                        r[a][i]
                    } else {
                        r[a][i] * r[b][i]
                    };
                }
                None
            }
            Ldg if N > 1 && imm == 2 => Some(from_fn(|i| signal.beat[i])),
            Ldg => Some([signal.globals[imm]; N]),
            Add => Some(from_fn(|i| r[b][i] + r[c][i])),
            Sub => Some(from_fn(|i| r[b][i] - r[c][i])),
            Mul => Some(from_fn(|i| r[b][i] * r[c][i])),
            Div => Some(from_fn(|i| {
                if r[c][i] == 0.0 {
                    0.0
                } else {
                    r[b][i] / r[c][i]
                }
            })),
            Mod => Some(from_fn(|i| {
                if r[c][i] == 0.0 {
                    0.0
                } else {
                    r[b][i] % r[c][i]
                }
            })),
            Neg => Some(from_fn(|i| -r[b][i])),
            Abs => Some(from_fn(|i| r[b][i].abs())),
            Min => Some(from_fn(|i| r[b][i].min(r[c][i]))),
            Max => Some(from_fn(|i| r[b][i].max(r[c][i]))),
            Fma => Some(from_fn(|i| r[b][i].mul_add(r[c][i], r[a][i]))),
            Lt => Some(from_fn(|i| f64::from(r[b][i] < r[c][i]))),
            Le => Some(from_fn(|i| f64::from(r[b][i] <= r[c][i]))),
            Eq => Some(from_fn(|i| f64::from(r[b][i] == r[c][i]))),
            Ne => Some(from_fn(|i| f64::from(r[b][i] != r[c][i]))),
            Sel => Some(from_fn(|i| if r[a][i] != 0.0 { r[b][i] } else { r[c][i] })),
            And => Some(from_fn(|i| f64::from(r[b][i] != 0.0 && r[c][i] != 0.0))),
            Or => Some(from_fn(|i| f64::from(r[b][i] != 0.0 || r[c][i] != 0.0))),
            Not => Some(from_fn(|i| f64::from(r[b][i] == 0.0))),
            Sin => Some(from_fn(|i| r[b][i].sin())),
            Cos => Some(from_fn(|i| r[b][i].cos())),
            Tan => Some(from_fn(|i| r[b][i].tan())),
            Tanh => Some(from_fn(|i| r[b][i].tanh())),
            Exp => Some(from_fn(|i| r[b][i].min(700.0).exp())),
            Log => Some(from_fn(|i| if r[b][i] > 0.0 { r[b][i].ln() } else { 0.0 })),
            Pow => Some(from_fn(|i| finite(r[b][i].powf(r[c][i])))),
            Sqrt => Some(from_fn(
                |i| if r[b][i] > 0.0 { r[b][i].sqrt() } else { 0.0 },
            )),
            Floor => Some(from_fn(|i| r[b][i].floor())),
            Ceil => Some(from_fn(|i| r[b][i].ceil())),
            Round => Some(from_fn(|i| r[b][i].round())),
            Clamp => Some(from_fn(|i| r[b][i].max(r[c][i].min(r[a][i])))),
            Wrap => Some(from_fn(|i| wrap(r[b][i], r[c][i]))),
            Fold => Some(from_fn(|i| {
                if r[c][i] > 0.0 {
                    let phase = wrap(r[b][i] + r[c][i], 4.0 * r[c][i]);
                    if phase < 2.0 * r[c][i] {
                        phase - r[c][i]
                    } else {
                        3.0 * r[c][i] - phase
                    }
                } else {
                    0.0
                }
            })),
            Jmpf | Jz => {
                if instruction.op == Jmpf || r[a][0] == 0.0 {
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
                Some([0.0; N])
            }
            Ret => return Ok(()),
            Call => {
                let site = image.sites[imm];
                let intrinsic =
                    intrinsics::find(site.intrinsic).ok_or(Error::Intrinsic(site.intrinsic))?;
                let mut input = [0.0; intrinsics::MAX_INPUTS];
                let inputs = intrinsic.args.len();
                let outputs = usize::from(intrinsic.outputs);
                let mut output = [0.0; intrinsics::MAX_OUTPUTS];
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
                for i in 0..frames {
                    for (arg, reg) in input.iter_mut().zip(&r[a..a + inputs]) {
                        *arg = reg[i];
                    }
                    if !intrinsic.call_kernel(
                        &input[..inputs],
                        &mut output[..outputs],
                        &mut state[site.offset..site.offset + site.size],
                        &mut context,
                        true,
                    ) {
                        return Err(Error::Fault("invalid intrinsic call"));
                    }
                    for (reg, value) in r[b..b + outputs].iter_mut().zip(output) {
                        reg[i] = value;
                    }
                }
                if MIDI {
                    literal_zero[b..b + outputs].fill(false);
                }
                None
            }
            Bread => Some([machine.buffers[imm].delay(c, r[b][0]); N]),
            Bwrite => {
                let buffer = &mut machine.buffers[imm];
                buffer.write(c, buffer.head, r[a][0]);
                None
            }
            Tat => Some(from_fn(|i| machine.buffers[imm].table_read(c, r[b][i]))),
            Tset => {
                let buffer = &mut machine.buffers[imm];
                buffer.write(c, buffer.wrapped_index(r[b][0]), r[a][0]);
                None
            }
            Send => {
                let event = from_fn(|i| r[a + i][0]);
                send(event, literal_zero[a + 5]);
                None
            }
            Ldev => Some([signal.event[imm]; N]),
            Stev => return Err(Error::Fault("unverified opcode")),
            Mulc => Some(from_fn(|i| r[b][i] * image.constants[imm])),
            Addc => Some(from_fn(|i| r[b][i] + image.constants[imm])),
            Ldv => Some(
                [voice
                    .as_ref()
                    .ok_or(Error::Fault("missing voice state"))?
                    .variables[imm]; N],
            ),
            Stv => {
                voice
                    .as_mut()
                    .ok_or(Error::Fault("missing voice state"))?
                    .variables[imm] = finite(r[a][0]);
                None
            }
        };
        if let Some(value) = value {
            r[a] = value;
            if MIDI {
                literal_zero[a] = match instruction.op {
                    Ldc => value[0] == 0.0,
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
