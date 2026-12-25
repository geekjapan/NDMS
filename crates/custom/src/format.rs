// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota modules/customdevice/src/program/Format.{h,cpp}.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Error;

pub(crate) const MAX_PROGRAM_BYTES: usize = 2 << 20;
pub(crate) const MAX_STATE_BYTES: usize = 1 << 20;
pub(crate) const MAX_PARAMETERS: usize = 64;
pub(crate) const MAX_REGISTERS: usize = 256;
pub(crate) const MAX_VOICES: usize = 64;
pub(crate) const MAX_SAMPLES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Audio = 0,
    Midi = 1,
    Instrument = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Linear,
    Exponential,
    Stepped,
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub id: u32,
    pub slot: u8,
    pub curve: Curve,
    pub smoothed: bool,
    pub minimum: f64,
    pub maximum: f64,
    pub default: f64,
    pub smoothing_ms: f32,
    pub name: String,
    pub unit: String,
    pub choices: Vec<String>,
}

impl Parameter {
    pub fn display(&self, normalized: f64) -> f64 {
        let v = if normalized.is_finite() {
            normalized.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let linear = || self.minimum + (self.maximum - self.minimum) * v;
        match self.curve {
            Curve::Exponential if self.minimum > 0.0 && self.maximum > self.minimum => {
                self.minimum * (self.maximum / self.minimum).powf(v)
            }
            Curve::Stepped => linear().round(),
            Curve::Toggle => f64::from(v >= 0.5),
            _ => linear(),
        }
    }

    pub fn normalized(&self, display: f64) -> f64 {
        if self.maximum <= self.minimum || !display.is_finite() {
            return 0.0;
        }
        let value = match self.curve {
            Curve::Exponential if self.minimum > 0.0 && display > 0.0 => {
                (display / self.minimum).ln() / (self.maximum / self.minimum).ln()
            }
            Curve::Toggle => f64::from(display >= 0.5),
            _ => (display - self.minimum) / (self.maximum - self.minimum),
        };
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    pub instruction: u32,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Role {
    Init,
    Block,
    Process,
    OnNote,
    OnNoteOff,
    OnCc,
    OnTick,
    VoiceOn,
    VoiceOff,
    VoiceProcess,
}

impl Role {
    pub(crate) const ALL: [Self; 10] = [
        Self::Init,
        Self::Block,
        Self::Process,
        Self::OnNote,
        Self::OnNoteOff,
        Self::OnCc,
        Self::OnTick,
        Self::VoiceOn,
        Self::VoiceOff,
        Self::VoiceProcess,
    ];

    pub(crate) fn is_voice(self) -> bool {
        matches!(self, Self::VoiceOn | Self::VoiceOff | Self::VoiceProcess)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Nop,
    Mov,
    Ldc,
    Ldp,
    Ldps,
    Lds,
    Sts,
    Ldin,
    Stout,
    Ldg,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Neg,
    Abs,
    Min,
    Max,
    Fma,
    Lt,
    Le,
    Eq,
    Ne,
    Sel,
    And,
    Or,
    Not,
    Sin,
    Cos,
    Tan,
    Tanh,
    Exp,
    Log,
    Pow,
    Sqrt,
    Floor,
    Ceil,
    Round,
    Clamp,
    Wrap,
    Fold,
    Jmpf,
    Jz,
    Loop,
    Ret,
    Call,
    Bread,
    Bwrite,
    Tat,
    Tset,
    Send,
    Ldev,
    Stev,
    Mulc,
    Addc,
    Stoutm,
    Ldv,
    Stv,
}

impl Op {
    const ALL: [Self; 59] = [
        Self::Nop,
        Self::Mov,
        Self::Ldc,
        Self::Ldp,
        Self::Ldps,
        Self::Lds,
        Self::Sts,
        Self::Ldin,
        Self::Stout,
        Self::Ldg,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Mod,
        Self::Neg,
        Self::Abs,
        Self::Min,
        Self::Max,
        Self::Fma,
        Self::Lt,
        Self::Le,
        Self::Eq,
        Self::Ne,
        Self::Sel,
        Self::And,
        Self::Or,
        Self::Not,
        Self::Sin,
        Self::Cos,
        Self::Tan,
        Self::Tanh,
        Self::Exp,
        Self::Log,
        Self::Pow,
        Self::Sqrt,
        Self::Floor,
        Self::Ceil,
        Self::Round,
        Self::Clamp,
        Self::Wrap,
        Self::Fold,
        Self::Jmpf,
        Self::Jz,
        Self::Loop,
        Self::Ret,
        Self::Call,
        Self::Bread,
        Self::Bwrite,
        Self::Tat,
        Self::Tset,
        Self::Send,
        Self::Ldev,
        Self::Stev,
        Self::Mulc,
        Self::Addc,
        Self::Stoutm,
        Self::Ldv,
        Self::Stv,
    ];
}

#[derive(Clone, Copy)]
pub(crate) struct Instr {
    pub op: Op,
    pub a: usize,
    pub b: usize,
    pub c: usize,
    pub imm: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub role: Role,
    pub registers: usize,
    pub start: usize,
    pub length: usize,
    pub cost: usize,
}

pub(crate) struct Buffer {
    pub table: bool,
    pub channels: usize,
    pub size: f64,
    pub initial: Vec<f32>,
}

impl Buffer {
    pub(crate) fn length(&self, rate: u32) -> Result<usize, Error> {
        let frames = if self.table {
            self.size.ceil().max(1.0)
        } else {
            (self.size * f64::from(rate)).ceil() + 4.0
        };
        if frames > (MAX_STATE_BYTES / size_of::<f32>()) as f64 {
            return Err(Error::Limit("DSP buffer size"));
        }
        Ok(frames as usize)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub intrinsic: u16,
    pub offset: usize,
    pub size: usize,
}

pub(crate) struct Image {
    pub kind: Kind,
    pub voices: usize,
    pub latency: u32,
    pub params: Vec<Parameter>,
    pub constants: Vec<f64>,
    pub device_state: Vec<f64>,
    pub voice_state: Vec<f64>,
    pub buffers: Vec<Buffer>,
    pub sites: Vec<Site>,
    pub site_slots: usize,
    pub entries: [Option<Entry>; 10],
    pub code: Vec<Instr>,
    pub lines: Vec<SourceLocation>,
    pub fingerprint: [u8; 32],
    pub compiler_version: u32,
}

impl Image {
    pub(crate) fn entry(&self, role: Role) -> Option<Entry> {
        self.entries[role as usize]
    }
}

pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let (head, tail) = self
            .0
            .split_at_checked(count)
            .ok_or(Error::Format("truncated data"))?;
        self.0 = tail;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?
            .try_into()
            .map_err(|_| Error::Format("truncated data"))
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn f32(&mut self) -> Result<f32, Error> {
        let value = f32::from_le_bytes(self.array()?);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(Error::Format("non-finite scalar"))
        }
    }

    fn f64(&mut self) -> Result<f64, Error> {
        let value = f64::from_le_bytes(self.array()?);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(Error::Format("non-finite scalar"))
        }
    }

    fn text(&mut self) -> Result<String, Error> {
        let count = usize::from(self.u8()?);
        let text =
            std::str::from_utf8(self.take(count)?).map_err(|_| Error::Format("invalid UTF-8"))?;
        Ok(text.to_owned())
    }

    pub(crate) fn list<T>(
        &mut self,
        count: usize,
        minimum: usize,
        limit: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        if count > limit {
            return Err(Error::Limit("section item count"));
        }
        if count > self.0.len() / minimum {
            return Err(Error::Format("truncated section items"));
        }
        let mut result = Vec::with_capacity(count);
        for _ in 0..count {
            result.push(read(self)?);
        }
        Ok(result)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn done(self) -> Result<(), Error> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::Format("trailing bytes"))
        }
    }
}

fn parameter(reader: &mut Reader<'_>) -> Result<Parameter, Error> {
    let id = reader.u32()?;
    let slot = reader.u8()?;
    let curve = [
        Curve::Linear,
        Curve::Exponential,
        Curve::Stepped,
        Curve::Toggle,
    ]
    .get(usize::from(reader.u8()?))
    .copied()
    .ok_or(Error::Format("parameter curve"))?;
    let flags = reader.u8()?;
    if flags > 1 {
        return Err(Error::Format("unknown parameter flags"));
    }
    let minimum = reader.f64()?;
    let maximum = reader.f64()?;
    let default = reader.f64()?;
    let smoothing_ms = reader.f32()?;
    let name = reader.text()?;
    let unit = reader.text()?;
    let count = usize::from(reader.u8()?);
    let choices = reader.list(count, 1, 255, Reader::text)?;
    Ok(Parameter {
        id,
        slot,
        curve,
        smoothed: flags != 0,
        minimum,
        maximum,
        default,
        smoothing_ms,
        name,
        unit,
        choices,
    })
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Image, Error> {
    let mut reader = Reader::new(bytes);
    if &reader.array::<4>()? != b"NCDP" || reader.u16()? != 1 {
        return Err(Error::Format("expected NCDP version 1"));
    }
    let kind = [Kind::Audio, Kind::Midi, Kind::Instrument]
        .get(usize::from(reader.u8()?))
        .copied()
        .ok_or(Error::Format("unknown device kind"))?;
    if reader.u8()? != 0 {
        return Err(Error::Format("unknown program flags"));
    }
    let voices = usize::from(reader.u8()?);
    let latency = reader.u32()?;
    let sections = reader.u16()?;
    if sections > 64 {
        return Err(Error::Limit("section count"));
    }
    let tags = [
        b"PARM", b"CNST", b"STAT", b"BUFF", b"INTR", b"ENTR", b"CODE", b"LINE", b"META",
    ];
    let mut bodies = [const { None }; 9];
    for _ in 0..sections {
        let tag = reader.array::<4>()?;
        let length = reader.u32()? as usize;
        let section = reader.take(length)?;
        if let Some(index) = tags.iter().position(|&&name| name == tag)
            && bodies[index].replace(Reader::new(section)).is_some()
        {
            return Err(Error::Format("duplicate section"));
        }
    }
    reader.done()?;
    let [
        Some(mut parm),
        Some(mut cnst),
        Some(mut stat),
        Some(mut buff),
        Some(mut intr),
        Some(mut entr),
        Some(mut code),
        Some(mut line),
        Some(mut meta),
    ] = bodies
    else {
        return Err(Error::Format("missing section"));
    };

    let count = usize::from(parm.u16()?);
    let params = parm.list(count, 38, MAX_PARAMETERS, parameter)?;
    let count = cnst.u32()? as usize;
    let constants = cnst.list(count, 8, 65_536, Reader::f64)?;
    let device_count = stat.u32()? as usize;
    let voice_count = stat.u32()? as usize;
    let device_state = stat.list(device_count, 8, MAX_STATE_BYTES / 8, Reader::f64)?;
    let voice_state = stat.list(voice_count, 8, MAX_STATE_BYTES / 8, Reader::f64)?;
    let count = usize::from(buff.u16()?);
    let buffers = buff.list(count, 14, 256, |r| {
        let table = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Format("buffer type")),
        };
        let channels = usize::from(r.u8()?);
        let size = r.f64()?;
        let n = r.u32()? as usize;
        let initial = r.list(n, 4, MAX_STATE_BYTES / 4, Reader::f32)?;
        Ok(Buffer {
            table,
            channels,
            size,
            initial,
        })
    })?;
    let count = usize::from(intr.u16()?);
    let sites = intr.list(count, 10, 4096, |r| {
        Ok(Site {
            intrinsic: r.u16()?,
            offset: r.u32()? as usize,
            size: r.u32()? as usize,
        })
    })?;
    let count = usize::from(entr.u8()?);
    let mut entries = [None; 10];
    for entry in entr.list(count, 15, 10, |r| {
        let role = Role::ALL
            .get(usize::from(r.u8()?))
            .copied()
            .ok_or(Error::Format("entry role"))?;
        let registers = usize::from(r.u16()?);
        let start = r.u32()? as usize;
        let length = r.u32()? as usize;
        let _declared_cost = r.u32()?;
        Ok(Entry {
            role,
            registers,
            start,
            length,
            cost: 0,
        })
    })? {
        if entries[entry.role as usize].replace(entry).is_some() {
            return Err(Error::Format("duplicate entry role"));
        }
    }
    let count = code.u32()? as usize;
    let code_items = code.list(count, 8, 65_536, |r| {
        let op = Op::ALL
            .get(usize::from(r.u8()?))
            .copied()
            .ok_or(Error::Format("unknown opcode"))?;
        let a = usize::from(r.u8()?);
        let b = usize::from(r.u8()?);
        let c = usize::from(r.u8()?);
        Ok(Instr {
            op,
            a,
            b,
            c,
            imm: r.u32()? as usize,
        })
    })?;
    let count = line.u32()? as usize;
    let lines = line.list(count, 12, 65_536, |r| {
        Ok(SourceLocation {
            instruction: r.u32()?,
            line: r.u32()?,
            column: r.u32()?,
        })
    })?;
    let fingerprint = meta.array()?;
    let compiler_version = meta.u32()?;
    for r in [parm, cnst, stat, buff, intr, entr, code, line, meta] {
        r.done()?;
    }

    Ok(Image {
        kind,
        voices,
        latency,
        params,
        constants,
        device_state,
        voice_state,
        buffers,
        sites,
        site_slots: 0,
        entries,
        code: code_items,
        lines,
        fingerprint,
        compiler_version,
    })
}
