// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/program/Verifier.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;
use crate::format::{
    Entry, Image, Kind, MAX_PARAMETERS, MAX_REGISTERS, MAX_STATE_BYTES, MAX_VOICES, Op, Role,
};
use crate::intrinsics;

const MAX_COST_PER_SAMPLE: usize = 4096;
pub(crate) const MAX_COST_PER_ENTRY: usize = 65_536;
pub(crate) const MAX_BLOCK_COST: usize = 262_144;
pub(crate) const MAX_LOOP_DEPTH: usize = 4;

fn allowed(kind: Kind, role: Role) -> bool {
    match kind {
        Kind::Audio => matches!(role, Role::Init | Role::Block | Role::Process),
        Kind::Midi => matches!(
            role,
            Role::Init | Role::OnNote | Role::OnNoteOff | Role::OnTick
        ),
        Kind::Instrument => role.is_voice() || matches!(role, Role::Init | Role::Block),
    }
}

pub(crate) fn verify(image: &mut Image) -> Result<(), Error> {
    match image.kind {
        Kind::Instrument if !(1..=MAX_VOICES).contains(&image.voices) || image.latency != 0 => {
            return Err(Error::Format("instrument voice count or latency"));
        }
        Kind::Midi if image.latency != 0 => return Err(Error::Format("MIDI effect latency")),
        Kind::Audio if image.latency > 768_000 => return Err(Error::Limit("declared latency")),
        _ => {}
    }
    if image.kind != Kind::Instrument && (image.voices != 0 || !image.voice_state.is_empty()) {
        return Err(Error::Format("effect declares instrument voice state"));
    }

    for (i, p) in image.params.iter().enumerate() {
        if usize::from(p.slot) >= MAX_PARAMETERS
            || p.maximum < p.minimum
            || !(p.maximum - p.minimum).is_finite()
            || p.smoothing_ms < 0.0
            || !p.display(1.0).is_finite()
        {
            return Err(Error::Format("parameter slot, range or smoothing"));
        }
        if image.params[..i]
            .iter()
            .any(|other| other.slot == p.slot || other.id == p.id)
        {
            return Err(Error::Format("duplicate parameter slot or ID"));
        }
    }

    let mut sites = Vec::with_capacity(image.sites.len());
    for site in &image.sites {
        let intrinsic = intrinsics::find(site.intrinsic).ok_or(Error::Intrinsic(site.intrinsic))?;
        if !intrinsic.is_supported() || intrinsic.kinds & (1 << image.kind as u8) == 0 {
            return Err(Error::Intrinsic(site.intrinsic));
        }
        if usize::from(intrinsic.state) != site.size {
            return Err(Error::Format("intrinsic state size"));
        }
        let end = site
            .offset
            .checked_add(site.size)
            .ok_or(Error::Limit("intrinsic state"))?;
        if end > MAX_STATE_BYTES / size_of::<f64>() {
            return Err(Error::Limit("intrinsic state"));
        }
        image.site_slots = image.site_slots.max(end);
        if site.size != 0 {
            sites.push((site.offset, end));
        }
    }
    sites.sort_unstable();
    if sites.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(Error::Format("intrinsic states overlap"));
    }

    for buffer in &image.buffers {
        if !(1..=2).contains(&buffer.channels) || buffer.size < 0.0 {
            return Err(Error::Format("buffer channels or length"));
        }
        if !buffer.initial.is_empty()
            && (!buffer.table || buffer.initial.len() != buffer.length(48_000.0)? * buffer.channels)
        {
            return Err(Error::Format("table initial values"));
        }
    }
    memory(image, 48_000.0)?;

    if (image.kind == Kind::Audio && image.entry(Role::Process).is_none())
        || (image.kind == Kind::Instrument && image.entry(Role::VoiceProcess).is_none())
    {
        return Err(Error::Format("missing processing entry"));
    }

    let mut physical = vec![false; image.code.len()];
    for entry in image.entries.into_iter().flatten() {
        if !allowed(image.kind, entry.role) || !(1..=MAX_REGISTERS).contains(&entry.registers) {
            return Err(Error::Format("entry role or register count"));
        }
        let end = entry
            .start
            .checked_add(entry.length)
            .ok_or(Error::Format("entry code range"))?;
        let code = physical
            .get_mut(entry.start..end)
            .ok_or(Error::Format("entry code range"))?;
        if code.iter().any(|used| *used) {
            return Err(Error::Format("entries overlap"));
        }
        code.fill(true);
        let mut validator = Validator {
            image,
            entry,
            owners: vec![usize::MAX; entry.length],
            jumps: Vec::new(),
        };
        let cost = validator.block(entry.start, end, 0)?;
        for (pc, target, owner, end) in validator.jumps {
            if target != end && validator.owners[target - entry.start] != owner {
                return Err(bad(pc, "branch enters a loop body"));
            }
        }
        let limit = if matches!(entry.role, Role::Process | Role::VoiceProcess) {
            MAX_COST_PER_SAMPLE
        } else {
            MAX_COST_PER_ENTRY
        };
        if cost > limit {
            return Err(Error::Limit("static instruction cost"));
        }
        image.entries[entry.role as usize] = Some(Entry { cost, ..entry });
    }
    if physical.iter().any(|used| !used) {
        return Err(Error::Format("code outside entries"));
    }

    if image
        .lines
        .iter()
        .any(|line| line.instruction as usize >= image.code.len())
    {
        return Err(Error::Format("source map outside code"));
    }
    image.lines.sort_by_key(|location| location.instruction);
    Ok(())
}

pub(crate) fn memory(image: &Image, rate: f64) -> Result<usize, Error> {
    let state = (image.device_state.len()
        + image.site_slots
        + (image.voice_state.len() + image.site_slots) * image.voices)
        * size_of::<f64>();
    let bytes = image.buffers.iter().try_fold(state, |total, buffer| {
        Ok::<_, Error>(
            total + buffer.length(rate.max(48_000.0))? * buffer.channels * size_of::<f32>(),
        )
    })?;
    if bytes > MAX_STATE_BYTES {
        return Err(Error::Limit("instance state and buffers"));
    }
    Ok(bytes)
}

fn bad(instruction: usize, reason: &'static str) -> Error {
    Error::Instruction {
        instruction,
        reason,
    }
}

struct Validator<'a> {
    image: &'a Image,
    entry: Entry,
    owners: Vec<usize>,
    jumps: Vec<(usize, usize, usize, usize)>,
}

impl Validator<'_> {
    fn block(&mut self, start: usize, end: usize, depth: usize) -> Result<usize, Error> {
        let mut pc = start;
        let mut cost = 0_usize;
        while pc < end {
            self.owners[pc - self.entry.start] = start;
            let weight = self.instruction(pc)?;
            cost = cost.saturating_add(weight);
            let instruction = self.image.code[pc];
            match instruction.op {
                Op::Loop => {
                    let count = instruction.imm & 0xffff;
                    let body = instruction.imm >> 16;
                    let body_end = pc + 1 + body;
                    if body == 0
                        || body_end > end
                        || !(1..=256).contains(&count)
                        || depth >= MAX_LOOP_DEPTH
                    {
                        return Err(bad(pc, "loop bounds or nesting"));
                    }
                    let inner = self.block(pc + 1, body_end, depth + 1)?;
                    cost = cost.saturating_add(inner.saturating_mul(count));
                    // MIDI precharges its entire worst-case path instead of metering repeats.
                    if self.image.kind == Kind::Midi {
                        cost = cost.saturating_add(count);
                    }
                    pc = body_end;
                }
                Op::Jmpf | Op::Jz => {
                    let target = pc
                        .checked_add(instruction.imm)
                        .ok_or_else(|| bad(pc, "branch overflow"))?;
                    if target <= pc || target > end {
                        return Err(bad(pc, "branch leaves its block"));
                    }
                    self.jumps.push((pc, target, start, end));
                    pc += 1;
                }
                _ => pc += 1,
            }
        }
        Ok(cost)
    }

    fn instruction(&self, pc: usize) -> Result<usize, Error> {
        use Op::*;
        let image = self.image;
        let instruction = image.code[pc];
        let (a, b, c, imm) = (instruction.a, instruction.b, instruction.c, instruction.imm);
        let role = self.entry.role;
        let voice = image.kind == Kind::Instrument && role.is_voice();
        let operands = match instruction.op {
            Nop | Jmpf | Ret | Call | Send => 0,
            Ldc | Ldp | Ldps | Lds | Sts | Ldin | Stout | Ldg | Jz | Loop | Bwrite | Ldev | Ldv
            | Stv => 1,
            Mov | Neg | Abs | Not | Sin | Cos | Tan | Tanh | Exp | Log | Sqrt | Floor | Ceil
            | Round | Bread | Tat | Tset | Mulc | Addc | Stoutm => 2,
            Stev => return Err(bad(pc, "reserved event opcode")),
            _ => 3,
        };
        if [a, b, c][..operands]
            .iter()
            .any(|reg| *reg >= self.entry.registers)
        {
            return Err(bad(pc, "register out of range"));
        }
        let valid = match instruction.op {
            Ldc | Mulc | Addc => imm < image.constants.len(),
            Ldp | Ldps => image
                .params
                .iter()
                .any(|param| imm == usize::from(param.slot)),
            Lds | Sts => imm < image.device_state.len(),
            Ldin => image.kind == Kind::Audio && imm < 4,
            Stout | Stoutm => {
                (image.kind == Kind::Audio || (voice && role == Role::VoiceProcess)) && imm < 2
            }
            Ldg => imm < 5,
            Ldev => (image.kind == Kind::Midi && imm < 8) || (voice && imm < 6),
            Send => image.kind == Kind::Midi && a + 6 <= self.entry.registers,
            Ldv | Stv => voice && imm < image.voice_state.len(),
            Bread | Bwrite | Tat | Tset => image.buffers.get(imm).is_some_and(|buffer| {
                c < buffer.channels && buffer.table == matches!(instruction.op, Tat | Tset)
            }),
            Call => {
                let Some(site) = image.sites.get(imm) else {
                    return Err(bad(pc, "call site out of range"));
                };
                let intrinsic =
                    intrinsics::find(site.intrinsic).ok_or(Error::Intrinsic(site.intrinsic))?;
                if a + intrinsic.args.len() > self.entry.registers
                    || b + usize::from(intrinsic.outputs) > self.entry.registers
                {
                    return Err(bad(pc, "intrinsic register window"));
                }
                return Ok(usize::from(intrinsic.cost).max(1));
            }
            _ => true,
        };
        if !valid {
            return Err(bad(pc, "immediate or opcode is invalid for this entry"));
        }
        Ok(match instruction.op {
            Nop if image.kind != Kind::Midi => 0,
            Div | Mod | Wrap | Fold | Sqrt | Tat | Tset => 2,
            Pow | Sin | Cos | Tan | Tanh | Exp | Log | Bread | Send => 4,
            _ => 1,
        })
    }
}
