// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DspProgram.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use sha2::{Digest, Sha256};

use super::lower::Lowered;

pub(super) fn encode(lowered: &Lowered<'_>, patch: Option<&str>) -> Vec<u8> {
    let image = &lowered.image;
    let name = &lowered.name;
    let card = lowered.card.as_deref();
    let named = !name.is_empty() && name != "Custom";
    let retired = lowered.slots.len() > image.params.len();
    let mut out = Writer(b"NCDP".to_vec());
    out.u16(1);
    out.u8(image.kind as u8);
    out.u8(0);
    out.u8(image.voices as u8);
    out.u32(image.latency);
    out.u16(9 + u16::from(named) + u16::from(retired) + u16::from(card.is_some()));
    out.section(b"PARM", |section| {
        section.u16(image.params.len() as u16);
        for param in &image.params {
            section.u32(param.id);
            section.u8(param.slot);
            section.u8(param.curve as u8);
            section.u8(u8::from(param.smoothed));
            section.f64(param.minimum);
            section.f64(param.maximum);
            section.f64(param.default);
            section.f32(param.smoothing_ms);
            section.text(&param.name);
            section.text(&param.unit);
            section.u8(param.choices.len() as u8);
            for label in &param.choices {
                section.text(label);
            }
        }
    });
    out.section(b"CNST", |section| {
        section.u32(image.constants.len() as u32);
        for constant in &image.constants {
            section.f64(*constant);
        }
    });
    out.section(b"STAT", |section| {
        section.u32(image.device_state.len() as u32);
        section.u32(image.voice_state.len() as u32);
        for value in image.device_state.iter().chain(&image.voice_state) {
            section.f64(*value);
        }
    });
    out.section(b"BUFF", |section| {
        section.u16(image.buffers.len() as u16);
        for buffer in &image.buffers {
            section.u8(u8::from(buffer.table));
            section.u8(buffer.channels as u8);
            section.f64(buffer.size);
            section.u32(buffer.initial.len() as u32);
            for value in &buffer.initial {
                section.f32(*value);
            }
        }
    });
    out.section(b"INTR", |section| {
        section.u16(image.sites.len() as u16);
        for site in &image.sites {
            section.u16(site.intrinsic);
            section.u32(site.offset as u32);
            section.u32(site.size as u32);
        }
    });
    out.section(b"ENTR", |section| {
        section.u8(image.entries.iter().flatten().count() as u8);
        for entry in image.entries.iter().flatten() {
            section.u8(entry.role as u8);
            section.u16(entry.registers as u16);
            section.u32(entry.start as u32);
            section.u32(entry.length as u32);
            section.u32(0);
        }
    });
    out.section(b"CODE", |section| {
        section.u32(image.code.len() as u32);
        for instruction in &image.code {
            section.u8(instruction.op as u8);
            section.u8(instruction.a as u8);
            section.u8(instruction.b as u8);
            section.u8(instruction.c as u8);
            section.u32(instruction.imm as u32);
        }
    });
    out.section(b"LINE", |section| {
        section.u32(image.lines.len() as u32);
        for line in &image.lines {
            section.u32(line.instruction);
            section.u32(line.line);
            section.u32(line.column);
        }
    });
    if retired {
        out.section(b"SLOT", |section| {
            for slot in &lowered.slots {
                section.u32(*slot);
            }
        });
    }
    if let Some(card) = card {
        out.section(b"CARD", |section| {
            section.u32(card.len() as u32);
            section.0.extend(card.as_bytes());
        });
    }
    if named {
        out.section(b"NAME", |section| {
            section.u32(name.len() as u32);
            section.0.extend(name.as_bytes());
        });
    }
    let mut fingerprint = Sha256::new();
    fingerprint.update(&out.0);
    if let Some(patch) = patch {
        fingerprint.update(b"\0nota.patch\0");
        fingerprint.update(patch.as_bytes());
    }
    let fingerprint = fingerprint.finalize();
    out.section(b"META", |section| {
        section.0.extend(fingerprint);
        section.u32(1);
    });
    out.0
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn u16(&mut self, value: u16) {
        self.0.extend(value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend(value.to_le_bytes());
    }
    fn f32(&mut self, value: f32) {
        self.0.extend(value.to_le_bytes());
    }
    fn f64(&mut self, value: f64) {
        self.0.extend(value.to_le_bytes());
    }

    fn text(&mut self, value: &str) {
        self.u8(value.len() as u8);
        self.0.extend(value.as_bytes());
    }

    fn section(&mut self, tag: &[u8; 4], write: impl FnOnce(&mut Self)) {
        let mut payload = Writer(Vec::new());
        write(&mut payload);
        self.0.extend(tag);
        self.u32(payload.0.len() as u32);
        self.0.append(&mut payload.0);
    }
}
