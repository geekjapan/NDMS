// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Persisted parameter order and defaults from Nota ea4778c2d0b1048340542d955fdaec28642636e7, TwinParams.cpp.

use std::ops::Range;

use crate::{InstrumentError, Parameter, Registration};

use super::sequence::Patterns;

pub(super) const GLOBALS: usize = 21;
pub(super) const PART_HEAD: usize = 144;
pub(super) const ROUTES: usize = 64;
pub(super) const MACROS: usize = 8;
pub(super) const ROUTE_START: usize = 8 + MACROS;
pub(super) const SIDE_HEAD: usize = 100;
pub(super) const SIDE_V1: usize = SIDE_HEAD + ROUTES;
pub(super) const SIDE: usize = SIDE_V1 + 9;
pub(super) const PART: usize = PART_HEAD + 2 * SIDE;
const PART_V1: usize = PART_HEAD + 2 * SIDE_V1;
pub(super) const COUNT: usize = GLOBALS + 2 * PART;
pub(super) const LEGACY_COUNT: usize = GLOBALS + 2 * PART_V1;
pub(super) type Values = [f32; COUNT];

const fn descriptor(id: &'static str, default: f32, units: &'static str) -> Parameter {
    Parameter { id, default, units }
}

macro_rules! globals {
    ($($variant:ident => $id:literal, $default:expr, $stepped:literal, $units:literal;)*) => {
        #[repr(usize)]
        #[derive(Clone, Copy)]
        pub(super) enum Global { $($variant),* }
        pub(super) const GLOBAL_KEYS: [Global; GLOBALS] = [$(Global::$variant),*];
        const GLOBAL_PARAMETERS: [Parameter; GLOBALS] = {
            let mut parameters = [descriptor("", 0.0, ""); GLOBALS];
            $(parameters[Global::$variant as usize] = descriptor($id, $default, $units);)*
            parameters
        };
    };
}

globals! {
    GMode => "mode", 0.0, true, "normalized";
    GSplitKey => "splitkey", 60.0 / 127.0, true, "normalized";
    GShare => "share", 0.5, true, "normalized";
    GVoices => "voices", 1.0, true, "normalized";
    GPadX => "padx", 0.5, false, "normalized";
    GPadY => "pady", 0.5, false, "normalized";
    GPadZ => "padz", 0.0, false, "normalized";
    GBendRange => "bendrange", 0.0, true, "normalized";
    GSeqOn => "seq.on", 0.0, true, "normalized";
    GSeqKind => "seq.kind", 0.0, true, "normalized";
    GSeqPattern => "seq.pattern", 0.0, true, "normalized";
    GSeqRate => "seq.rate", 0.6, true, "normalized";
    GSeqSwing => "seq.swing", 0.0, false, "normalized";
    GSeqLatch => "seq.latch", 0.0, true, "normalized";
    GSeqTranspose => "seq.transpose", 1.0, true, "normalized";
    GSeqTarget => "seq.target", 0.0, true, "normalized";
    GArpMode => "arp.mode", 0.0, true, "normalized";
    GArpOct => "arp.oct", 0.0, true, "normalized";
    GArpGate => "arp.gate", 0.5, false, "normalized";
    GArpHold => "arp.hold", 0.0, true, "normalized";
    GView => "view", 0.0, true, "normalized";
}

macro_rules! part_heading {
    ($($variant:ident => $id:literal, $default:expr, $stepped:literal, $units:literal;)*) => {
        #[repr(usize)]
        #[derive(Clone, Copy)]
        pub(super) enum PartParam { $($variant),* }
        macro_rules! heading {
            ($prefix:literal) => {[
                $(descriptor(concat!($prefix, $id), $default, $units)),*
            ]};
        }
    };
}

part_heading! {
    Morph => "morph", 0.0, false, "normalized";
    VoiceMode => "voicemode", 0.0, true, "normalized";
    Glide => "glide", 0.0, false, "exponential";
    GlideLegato => "glidelegato", 0.0, true, "normalized";
    Octave => "octave", 0.5, true, "normalized";
    Vol => "vol", 0.7, false, "normalized";
    Pan => "pan", 0.5, false, "normalized";
    FxOn => "fxon", 1.0, true, "normalized";
}

macro_rules! side_parameters {
    ($($variant:ident => $id:literal, $default:expr, $stepped:literal, $units:literal;)*) => {
        #[repr(usize)]
        #[derive(Clone, Copy)]
        pub(super) enum SideParam { $($variant),* }
        const SHAPE: [bool; SIDE_HEAD + 9] = {
            let mut flags = [false; SIDE_HEAD + 9];
            $(flags[SideParam::$variant as usize] = $stepped;)*
            flags
        };
        macro_rules! side_head {
            ($prefix:literal) => {[
                $(descriptor(concat!($prefix, $id), $default, $units)),*
            ]};
        }
    };
}

side_parameters! {
    O1Wave => "o1wave", 0.5, false, "normalized";
    O1Pw => "o1pw", 0.5, false, "normalized";
    O1Metal => "o1metal", 0.0, false, "normalized";
    O1Coarse => "o1coarse", 0.5, true, "normalized";
    O1Fine => "o1fine", 0.5, false, "normalized";
    O1Level => "o1level", 1.0, false, "normalized";
    O1Bal => "o1bal", 1.0, false, "normalized";
    O2Wave => "o2wave", 0.5, false, "normalized";
    O2Pw => "o2pw", 0.5, false, "normalized";
    O2Metal => "o2metal", 0.0, false, "normalized";
    O2Coarse => "o2coarse", 0.5, true, "normalized";
    O2Fine => "o2fine", 0.5, false, "normalized";
    O2Level => "o2level", 0.0, false, "normalized";
    O2Bal => "o2bal", 1.0, false, "normalized";
    Sync => "sync", 0.0, true, "normalized";
    Fm21 => "fm21", 0.0, false, "normalized";
    FmFilt => "fmfilt", 0.0, false, "normalized";
    O2Lo => "o2lo", 0.0, true, "normalized";
    NoiseLevel => "noiselevel", 0.0, false, "normalized";
    NoiseColor => "noisecolor", 0.5, false, "normalized";
    NoiseBal => "noisebal", 1.0, false, "normalized";
    MmCut => "mmcut", 1.0, false, "20–20000 Hz, exponential";
    MmRes => "mmres", 0.0, false, "normalized";
    MmMode => "mmmode", 0.0, false, "normalized";
    MmKey => "mmkey", 0.0, false, "normalized";
    MmEnv => "mmenv", 0.5, false, "normalized";
    LdCut => "ldcut", 0.7, false, "20–20000 Hz, exponential";
    LdRes => "ldres", 0.1, false, "normalized";
    LdSlope => "ldslope", 1.0, true, "normalized";
    LdKey => "ldkey", 0.5, false, "normalized";
    LdEnv => "ldenv", 0.6, false, "normalized";
    Route => "route", 1.0, false, "normalized";
    Brute => "brute", 0.0, false, "normalized";
    Drive => "drive", 0.0, false, "normalized";
    FEnvA => "fenva", 0.0, false, "exponential";
    FEnvD => "fenvd", 0.4, false, "exponential";
    FEnvS => "fenvs", 0.5, false, "normalized";
    FEnvR => "fenvr", 0.3, false, "exponential";
    FEnvVel => "fenvvel", 0.3, false, "normalized";
    FEnvCurve => "fenvcurve", 0.5, false, "normalized";
    AEnvA => "aenva", 0.0, false, "exponential";
    AEnvD => "aenvd", 0.4, false, "exponential";
    AEnvS => "aenvs", 1.0, false, "normalized";
    AEnvR => "aenvr", 0.25, false, "exponential";
    AEnvVel => "aenvvel", 0.5, false, "normalized";
    AEnvCurve => "aenvcurve", 0.5, false, "normalized";
    MEnvDly => "menvdly", 0.0, false, "exponential";
    MEnvA => "menva", 0.0, false, "exponential";
    MEnvD => "menvd", 0.4, false, "exponential";
    MEnvS => "menvs", 0.0, false, "normalized";
    MEnvR => "menvr", 0.3, false, "exponential";
    MEnvVel => "menvvel", 0.0, false, "normalized";
    MEnvLoop => "menvloop", 0.0, true, "normalized";
    Lfo1Shape => "lfo1shape", 0.0, true, "normalized";
    Lfo1Rate => "lfo1rate", 0.45, false, "exponential";
    Lfo1Sync => "lfo1sync", 0.0, true, "normalized";
    Lfo1Div => "lfo1div", 0.5, true, "normalized";
    Lfo1Mode => "lfo1mode", 0.0, true, "normalized";
    Lfo1Retrig => "lfo1retrig", 0.0, true, "normalized";
    Lfo1Fade => "lfo1fade", 0.0, false, "exponential";
    Lfo1Amt => "lfo1amt", 1.0, false, "normalized";
    Lfo2Shape => "lfo2shape", 0.0, true, "normalized";
    Lfo2Rate => "lfo2rate", 0.35, false, "exponential";
    Lfo2Sync => "lfo2sync", 0.0, true, "normalized";
    Lfo2Div => "lfo2div", 0.5, true, "normalized";
    Lfo2Mode => "lfo2mode", 0.0, true, "normalized";
    Lfo2Retrig => "lfo2retrig", 0.0, true, "normalized";
    Lfo2Fade => "lfo2fade", 0.0, false, "exponential";
    Lfo2Amt => "lfo2amt", 1.0, false, "normalized";
    Lfo3Shape => "lfo3shape", 0.0, true, "normalized";
    Lfo3Rate => "lfo3rate", 0.25, false, "exponential";
    Lfo3Sync => "lfo3sync", 0.0, true, "normalized";
    Lfo3Div => "lfo3div", 0.5, true, "normalized";
    Lfo3Mode => "lfo3mode", 1.0, true, "normalized";
    Lfo3Retrig => "lfo3retrig", 0.0, true, "normalized";
    Lfo3Fade => "lfo3fade", 0.0, false, "exponential";
    Lfo3Amt => "lfo3amt", 1.0, false, "normalized";
    Lfo3Sym => "lfo3sym", 0.5, false, "normalized";
    Lfo3Curve => "lfo3curve", 0.5, false, "normalized";
    VibAmt => "vibamt", 0.15, false, "normalized";
    Drift => "drift", 0.2, false, "normalized";
    UniDetune => "unidetune", 0.3, false, "normalized";
    Spread => "spread", 0.3, false, "normalized";
    SpreadMode => "spreadmode", 0.0, true, "normalized";
    ModFxType => "modfxtype", 0.0, true, "normalized";
    ModFxRate => "modfxrate", 0.3, false, "exponential";
    ModFxDepth => "modfxdepth", 0.5, false, "normalized";
    ModFxMix => "modfxmix", 0.3, false, "normalized";
    DlyTime => "dlytime", 0.2, false, "normalized";
    DlySync => "dlysync", 1.0, true, "normalized";
    DlyDiv => "dlydiv", 5.0 / 7.0, true, "normalized";
    DlyFb => "dlyfb", 0.35, false, "normalized";
    DlyPingPong => "dlypingpong", 1.0, true, "normalized";
    DlyMix => "dlymix", 0.25, false, "normalized";
    RevSize => "revsize", 0.5, false, "normalized";
    RevDamp => "revdamp", 0.5, false, "normalized";
    RevMix => "revmix", 0.2, false, "normalized";
    ModFxOn => "modfxon", 0.0, true, "normalized";
    DlyOn => "dlyon", 0.0, true, "normalized";
    RevOn => "revon", 0.0, true, "normalized";
    FDCurve => "fenvdcurve", 0.5, false, "normalized";
    FRCurve => "fenvrcurve", 0.5, false, "normalized";
    FEnvExp => "fenvexp", 1.0, true, "normalized";
    ADCurve => "aenvdcurve", 0.5, false, "normalized";
    ARCurve => "aenvrcurve", 0.5, false, "normalized";
    AEnvExp => "aenvexp", 1.0, true, "normalized";
    MDCurve => "menvdcurve", 0.5, false, "normalized";
    MRCurve => "menvrcurve", 0.5, false, "normalized";
    MEnvExp => "menvexp", 1.0, true, "normalized";
}

impl SideParam {
    pub(super) const fn index(self) -> usize {
        let index = self as usize;
        if index < SIDE_HEAD {
            index
        } else {
            index + ROUTES
        }
    }
}

pub(super) fn stepped(index: usize) -> bool {
    if index < SIDE_HEAD {
        SHAPE[index]
    } else if index >= SIDE_V1 {
        SHAPE[index - ROUTES]
    } else {
        false
    }
}

const _: () = {
    assert!(PartParam::Morph as usize == 0);
    assert!(PartParam::VoiceMode as usize == 1);
    assert!(PartParam::Glide as usize == 2);
    assert!(PartParam::GlideLegato as usize == 3);
    assert!(PartParam::Octave as usize == 4);
    assert!(PartParam::Vol as usize == 5);
    assert!(PartParam::Pan as usize == 6);
    assert!(PartParam::FxOn as usize == 7);
};

pub(super) const DESTINATIONS: &[SideParam] = {
    use SideParam::*;
    &[
        O1Wave, O1Pw, O1Metal, O1Fine, O1Level, O1Bal, O2Wave, O2Pw, O2Metal, O2Fine, O2Level,
        O2Bal, Fm21, FmFilt, NoiseLevel, NoiseColor, NoiseBal, MmCut, MmRes, MmMode, MmKey, MmEnv,
        LdCut, LdRes, LdKey, LdEnv, Route, Brute, Drive, FEnvA, FEnvD, FEnvS, FEnvR, FEnvVel,
        FEnvCurve, AEnvA, AEnvD, AEnvS, AEnvR, AEnvVel, AEnvCurve, MEnvDly, MEnvA, MEnvD, MEnvS,
        MEnvR, MEnvVel, Lfo1Rate, Lfo1Fade, Lfo1Amt, Lfo2Rate, Lfo2Fade, Lfo2Amt, Lfo3Rate,
        Lfo3Fade, Lfo3Amt, Lfo3Sym, Lfo3Curve, VibAmt, Drift, UniDetune, Spread, ModFxRate,
        ModFxDepth, ModFxMix, DlyTime, DlyFb, DlyMix, RevSize, RevDamp, RevMix,
    ]
};

macro_rules! macro_entries {
    ($prefix:literal) => {
        [
            descriptor(concat!($prefix, "macro1"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro2"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro3"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro4"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro5"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro6"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro7"), 0.0, "normalized"),
            descriptor(concat!($prefix, "macro8"), 0.0, "normalized"),
        ]
    };
}

macro_rules! numbered {
    ($maker:ident, $prefix:literal) => {
        $maker!($prefix; "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32", "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47", "48", "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63", "64")
    };
}

macro_rules! route_ids {
    ($prefix:literal; $($n:literal),*) => {[
        $(descriptor(concat!($prefix, "m", $n, ".src"), 0.0, "source index / 63"),
          descriptor(concat!($prefix, "m", $n, ".dst"), 0.0, "destination index / 255")),*
    ]};
}

macro_rules! route_amount_ids {
    ($prefix:literal; $($n:literal),*) => {[
        $(descriptor(concat!($prefix, "m", $n, "amt"), 0.5, "−1 to +1 depth")),*
    ]};
}

const fn insert<const N: usize>(out: &mut [Parameter; COUNT], at: usize, rows: [Parameter; N]) {
    let mut offset = 0;
    while offset < N {
        out[at + offset] = rows[offset];
        offset += 1;
    }
}

const fn insert_side(
    out: &mut [Parameter; COUNT],
    at: usize,
    rows: [Parameter; SIDE_HEAD + 9],
    routes: [Parameter; ROUTES],
) {
    let mut offset = 0;
    while offset < SIDE_HEAD {
        out[at + offset] = rows[offset];
        offset += 1;
    }
    insert(out, at + SIDE_HEAD, routes);
    while offset < rows.len() {
        out[at + offset + ROUTES] = rows[offset];
        offset += 1;
    }
}

pub(super) const fn part_index(part: usize) -> usize {
    GLOBALS + part * PART
}

pub(super) const fn side_index(part: usize, side: usize) -> usize {
    part_index(part) + PART_HEAD + side * SIDE
}

pub(super) fn from_legacy(index: usize) -> usize {
    if index < GLOBALS {
        return index;
    }
    let part = (index - GLOBALS) / PART_V1;
    let offset = (index - GLOBALS) % PART_V1;
    if offset < PART_HEAD {
        return part_index(part) + offset;
    }
    let offset = offset - PART_HEAD;
    side_index(part, offset / SIDE_V1) + offset % SIDE_V1
}

static PARAMETERS: [Parameter; COUNT] = {
    let mut out = [descriptor("", 0.0, ""); COUNT];
    insert(&mut out, 0, GLOBAL_PARAMETERS);
    insert(&mut out, part_index(0), heading!("lo."));
    insert(&mut out, part_index(1), heading!("up."));
    insert(&mut out, part_index(0) + 8, macro_entries!("lo."));
    insert(&mut out, part_index(1) + 8, macro_entries!("up."));
    insert(
        &mut out,
        part_index(0) + ROUTE_START,
        numbered!(route_ids, "lo."),
    );
    insert(
        &mut out,
        part_index(1) + ROUTE_START,
        numbered!(route_ids, "up."),
    );
    insert_side(
        &mut out,
        side_index(0, 0),
        side_head!("lo.a."),
        numbered!(route_amount_ids, "lo.a."),
    );
    insert_side(
        &mut out,
        side_index(0, 1),
        side_head!("lo.b."),
        numbered!(route_amount_ids, "lo.b."),
    );
    insert_side(
        &mut out,
        side_index(1, 0),
        side_head!("up.a."),
        numbered!(route_amount_ids, "up.a."),
    );
    insert_side(
        &mut out,
        side_index(1, 1),
        side_head!("up.b."),
        numbered!(route_amount_ids, "up.b."),
    );
    let defaults = [
        (10.0, 28.0, 0.15),
        (10.0, 23.0, 0.15),
        (11.0, 23.0, 0.2),
        (15.0, 23.0, 0.2),
        (16.0, 1.0, 0.5),
        (17.0, 5.0, 0.15),
    ];
    let mut part = 0;
    while part < 2 {
        let mut r = 0;
        while r < defaults.len() {
            let (src, dst, depth) = defaults[r];
            out[part_index(part) + ROUTE_START + r * 2].default = src / 63.0;
            out[part_index(part) + ROUTE_START + r * 2 + 1].default = dst / 255.0;
            out[side_index(part, 0) + SIDE_HEAD + r].default = 0.5 + 0.5 * depth;
            out[side_index(part, 1) + SIDE_HEAD + r].default = 0.5 + 0.5 * depth;
            r += 1;
        }
        part += 1;
    }
    out
};

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 18,
    slug: "twin",
    parameters: &PARAMETERS,
};

pub(super) struct StateLayout {
    pub params: Range<usize>,
    pub patterns: Option<Range<usize>>,
}

impl StateLayout {
    pub fn count(&self) -> usize {
        self.params.len() / 4
    }
}

pub(super) fn layout(bytes: &[u8]) -> Result<StateLayout, InstrumentError> {
    if !bytes.starts_with(b"TWN1") {
        return Err(InstrumentError::Invalid("Twin state tag"));
    }
    let read_size = |offset: usize| -> Option<usize> {
        let bytes = bytes.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
    };
    let end = read_size(4)
        .and_then(|count| count.checked_mul(4))
        .and_then(|size| size.checked_add(8))
        .filter(|&end| end <= bytes.len())
        .ok_or(InstrumentError::Invalid("Twin parameter state"))?;
    let patterns = if end == bytes.len() {
        None
    } else {
        let start = end + 4;
        let end = read_size(end)
            .and_then(|length| start.checked_add(length))
            .filter(|&end| end <= bytes.len())
            .ok_or(InstrumentError::Invalid("Twin pattern state"))?;
        (start != end).then_some(start..end)
    };
    Ok(StateLayout {
        params: 8..end,
        patterns,
    })
}

pub(super) fn default_values() -> Values {
    PARAMETERS.map(|parameter| parameter.default)
}

pub(super) fn apply_parameters(values: &mut Values, bytes: &[u8], legacy: bool) {
    for (index, slot) in bytes.chunks_exact(4).take(COUNT).enumerate() {
        let value = f32::from_le_bytes(slot.try_into().unwrap());
        if value.is_finite() {
            let target = if legacy { from_legacy(index) } else { index };
            values[target] = value.clamp(0.0, 1.0);
        }
    }
}

pub(super) fn read_state(state: Option<&[u8]>) -> Result<(Values, Patterns), InstrumentError> {
    let mut values = default_values();
    let Some(bytes) = state else {
        return Ok((values, Patterns::default()));
    };
    let layout = layout(bytes)?;
    let legacy = layout.count() == LEGACY_COUNT;
    apply_parameters(&mut values, &bytes[layout.params], legacy);
    let patterns = Patterns::read(layout.patterns.map(|range| &bytes[range]), legacy)?;
    Ok((values, patterns))
}
