// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Sf2Reader.cpp and Sf2Inspect.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, Read, Seek, SeekFrom};

use ndms_media::Audio;

mod mosaic_import;

pub use mosaic_import::{
    PreparedSf2Preset, Sf2ImportError, Sf2ImportReport, Sf2Preset, Sf2PresetSelector,
    label_mosaic_import, prepare_mosaic_soundfont, soundfont_presets,
};

// One preset may fill a whole Mosaic program.
pub(crate) const MAX_SAMPLE_FRAMES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Error {
    NotSf2,
    Truncated,
    Invalid,
    Unsupported,
}

struct Preset {
    name: String,
    bank: u16,
    program: u16,
    bag: usize,
}
struct Instrument {
    name: String,
    bag: usize,
}
struct Sample {
    start: i64,
    end: i64,
    loop_start: i64,
    loop_end: i64,
    rate: u32,
    pitch: u8,
    cents: i8,
    kind: u16,
}
struct Bag {
    generator: usize,
    modulator: usize,
}
#[derive(Clone, Copy)]
struct Generator {
    op: usize,
    amount: u16,
}
struct SoundFont {
    presets: Vec<Preset>,
    instruments: Vec<Instrument>,
    samples: Vec<Sample>,
    preset_bags: Vec<Bag>,
    instrument_bags: Vec<Bag>,
    preset_generators: Vec<Generator>,
    instrument_generators: Vec<Generator>,
    sample_frames: i64,
    sample_offset: u64,
    low_sample_offset: Option<u64>,
}

fn name(bytes: &[u8]) -> String {
    let bytes = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
    let Some(first) = bytes.iter().position(|&byte| byte > b' ') else {
        return String::new();
    };
    let last = bytes.iter().rposition(|&byte| byte > b' ').unwrap();
    bytes[first..=last]
        .iter()
        .map(|&byte| char::from(byte))
        .collect()
}

fn escape(text: &str) -> String {
    let mut output = String::new();
    for char in text.chars() {
        if matches!(char, '%' | '\t' | '\n' | '\r') {
            write!(output, "%{:02X}", char as u32).unwrap();
        } else {
            output.push(char);
        }
    }
    output
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
fn i64_at(bytes: &[u8], at: usize) -> i64 {
    i64::from(u32_at(bytes, at))
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn at<const N: usize>(reader: &mut (impl Read + Seek), offset: u64) -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    reader
        .seek(SeekFrom::Start(offset))
        .and_then(|_| reader.read_exact(&mut bytes))
        .map_err(|_| Error::Truncated)?;
    Ok(bytes)
}

fn chunk(
    reader: &mut (impl Read + Seek),
    offset: u64,
    limit: u64,
) -> Result<([u8; 4], u64, u64, u64), Error> {
    if limit - offset < 8 {
        return Err(Error::Truncated);
    }
    let header = at::<8>(reader, offset)?;
    let len = u64::from(u32_at(&header, 4));
    let start = offset + 8;
    let end = start + len;
    if end > limit {
        return Err(Error::Truncated);
    }
    Ok((header[..4].try_into().unwrap(), start, len, end + len % 2))
}

fn parse(mut reader: impl Read + Seek, bank_name: &mut String) -> Result<SoundFont, Error> {
    let file_size = reader.seek(SeekFrom::End(0)).map_err(|_| Error::NotSf2)?;
    let head = at::<12>(&mut reader, 0).map_err(|_| Error::NotSf2)?;
    if &head[..4] != b"RIFF" || &head[8..] != b"sfbk" {
        return Err(Error::NotSf2);
    }
    let end = 8 + u64::from(u32_at(&head, 4));
    if end < 12 || end > file_size {
        return Err(Error::Truncated);
    }
    let record_tags = [
        *b"phdr", *b"pbag", *b"pgen", *b"inst", *b"ibag", *b"igen", *b"shdr",
    ];
    let mut records: [Vec<u8>; 7] = Default::default();
    let mut samples = None;
    let mut low_bytes = None;
    let mut version = 0;
    let mut cursor = 12;
    while cursor + 8 <= end {
        let (tag, data, len, next) = chunk(&mut reader, cursor, end)?;
        cursor = next;
        if &tag != b"LIST" || len < 4 {
            continue;
        }
        let list = at::<4>(&mut reader, data)?;
        let mut child = data + 4;
        let list_end = data + len;
        while child + 8 <= list_end {
            let (tag, offset, size, next) = chunk(&mut reader, child, list_end)?;
            child = next;
            match (&list, &tag) {
                (b"INFO", b"ifil") if size >= 4 => {
                    version = u16_at(&at::<4>(&mut reader, offset)?, 0)
                }
                (b"INFO", b"INAM") if size < 4096 => {
                    let mut bytes = vec![0; size as usize];
                    reader
                        .read_exact(&mut bytes)
                        .map_err(|_| Error::Truncated)?;
                    *bank_name = name(&bytes);
                }
                (b"sdta", b"smpl") => samples = Some((offset, size / 2)),
                (b"sdta", b"sm24") => low_bytes = Some((offset, size)),
                (b"pdta", _) => {
                    if let Some(index) = record_tags.iter().position(|needle| needle == &tag) {
                        if size > 4 * 1024 * 1024 {
                            return Err(Error::Invalid);
                        }
                        records[index].resize(size as usize, 0);
                        reader
                            .read_exact(&mut records[index])
                            .map_err(|_| Error::Truncated)?;
                    }
                }
                _ => (),
            }
        }
    }
    if version >= 3 {
        return Err(Error::Unsupported);
    }
    let (sample_offset, sample_frames) = samples.ok_or(Error::Invalid)?;
    let low_sample_offset = low_bytes
        .filter(|&(_, size)| size >= sample_frames)
        .map(|(offset, _)| offset);
    for ((data, width), minimum) in records
        .iter()
        .zip([38, 4, 4, 22, 4, 4, 46])
        .zip([2, 1, 1, 2, 1, 1, 2])
    {
        if data.len() % width != 0 || data.len() / width < minimum {
            return Err(Error::Invalid);
        }
    }
    let presets: Vec<_> = records[0]
        .chunks_exact(38)
        .map(|r| Preset {
            name: name(&r[..20]),
            program: u16_at(r, 20),
            bank: u16_at(r, 22),
            bag: usize::from(u16_at(r, 24)),
        })
        .collect();
    let instruments: Vec<_> = records[3]
        .chunks_exact(22)
        .map(|r| Instrument {
            name: name(&r[..20]),
            bag: usize::from(u16_at(r, 20)),
        })
        .collect();
    let samples: Vec<_> = records[6]
        .chunks_exact(46)
        .map(|r| Sample {
            start: i64_at(r, 20),
            end: i64_at(r, 24),
            loop_start: i64_at(r, 28),
            loop_end: i64_at(r, 32),
            rate: u32_at(r, 36),
            pitch: r[40],
            cents: r[41] as i8,
            kind: u16_at(r, 44),
        })
        .collect();
    let bags = |record: usize| {
        records[record]
            .chunks_exact(4)
            .map(|r| Bag {
                generator: usize::from(u16_at(r, 0)),
                modulator: usize::from(u16_at(r, 2)),
            })
            .collect::<Vec<_>>()
    };
    let gens = |record: usize| {
        records[record]
            .chunks_exact(4)
            .map(|r| Generator {
                op: usize::from(u16_at(r, 0)),
                amount: u16_at(r, 2),
            })
            .collect::<Vec<_>>()
    };
    let (preset_bags, instrument_bags, preset_generators, instrument_generators) =
        (bags(1), bags(4), gens(2), gens(5));
    if !zones_valid(
        presets.iter().map(|p| p.bag),
        &preset_bags,
        preset_generators.len(),
    ) || !zones_valid(
        instruments.iter().map(|p| p.bag),
        &instrument_bags,
        instrument_generators.len(),
    ) || preset_generators
        .iter()
        .any(|g| g.op == 41 && usize::from(g.amount) + 1 >= instruments.len())
        || instrument_generators
            .iter()
            .any(|g| g.op == 53 && usize::from(g.amount) + 1 >= samples.len())
    {
        return Err(Error::Invalid);
    }
    let real = &samples[..samples.len() - 1];
    if real.iter().any(|sample| sample.kind & 0x10 != 0)
        || real.iter().all(|sample| sample.kind & 0x8000 != 0)
    {
        return Err(Error::Unsupported);
    }
    Ok(SoundFont {
        presets,
        instruments,
        samples,
        preset_bags,
        instrument_bags,
        preset_generators,
        instrument_generators,
        sample_frames: sample_frames as i64,
        sample_offset,
        low_sample_offset,
    })
}

fn zones_valid(indices: impl Iterator<Item = usize>, bags: &[Bag], generators: usize) -> bool {
    let mut previous = 0;
    for index in indices {
        if index < previous || index >= bags.len() {
            return false;
        }
        previous = index;
    }
    bags.windows(2)
        .all(|pair| pair[0].generator <= pair[1].generator)
        && bags.last().is_some_and(|last| last.generator <= generators)
}

fn inspect(result: Result<SoundFont, Error>, bank: &str) -> String {
    let status = match result {
        Ok(_) => 0,
        Err(Error::Unsupported) => 1,
        Err(_) => 2,
    };
    let mut text = format!("status {status}\t{}\n", escape(bank));
    if let Ok(font) = result {
        let mut presets: Vec<_> = font.presets[..font.presets.len() - 1]
            .iter()
            .enumerate()
            .collect();
        presets.sort_by_key(|(_, p)| (p.bank, p.program));
        for (index, preset) in presets {
            writeln!(
                text,
                "preset {}\t{}\t{index}\t{}",
                preset.bank,
                preset.program,
                escape(&preset.name)
            )
            .unwrap();
        }
    }
    text
}

#[derive(Clone)]
struct Generators {
    values: [i32; 61],
    present: [bool; 61],
    ignored: BTreeSet<&'static str>,
}

impl Generators {
    fn empty() -> Self {
        Self {
            values: [0; 61],
            present: [false; 61],
            ignored: BTreeSet::new(),
        }
    }
    fn defaults() -> Self {
        let mut result = Self::empty();
        for index in [33, 34, 35, 36, 38] {
            result.values[index] = -12000;
        }
        for index in [46, 47, 58] {
            result.values[index] = -1;
        }
        for index in [43, 44] {
            result.values[index] = 127 << 8;
        }
        result.values[8] = 13500;
        result.values[56] = 100;
        result
    }
    fn apply(&self, zone: &[Generator], modulators: bool) -> Self {
        let mut result = self.clone();
        if modulators {
            result.ignored.insert("modulators");
        }
        for &Generator { op, amount } in zone {
            if op >= result.values.len() {
                continue;
            }
            result.values[op] = if matches!(op, 41 | 43 | 44 | 53) {
                i32::from(amount)
            } else {
                i32::from(amount as i16)
            };
            result.present[op] = true;
            let family = match op {
                5 | 6 | 7 | 10 | 11 | 13 | 25..=32 => "modEnv / modLfo",
                9 => "filterQ",
                21..=24 => "vibLfo",
                15 | 16 => "effects",
                _ => continue,
            };
            result.ignored.insert(family);
        }
        result
    }
}

fn zone<'a>(bags: &[Bag], generators: &'a [Generator], index: usize) -> (&'a [Generator], bool) {
    let a = &bags[index];
    let b = &bags[index + 1];
    (
        &generators[a.generator..b.generator],
        b.modulator > a.modulator,
    )
}

struct Flat {
    instrument: usize,
    sample: usize,
    key: (i32, i32),
    velocity: (i32, i32),
    start: i64,
    end: i64,
    loop_start: i64,
    loop_end: i64,
    loops: bool,
    root: i32,
    exclusive: i32,
    tune: i32,
    attenuation: i32,
    pan: f64,
    envelope: [i32; 6],
    cutoff: i32,
    ignored: BTreeSet<&'static str>,
}

fn flatten(
    font: &SoundFont,
    instrument: usize,
    preset: &Generators,
    group: &Generators,
) -> Option<Flat> {
    let sample = group.values[53] as usize;
    let spec = &font.samples[sample];
    if spec.kind & 0x8010 != 0 {
        return None;
    }
    let add = |id| {
        group.values[id]
            + if preset.present[id] {
                preset.values[id]
            } else {
                0
            }
    };
    let offsets = |fine: usize, coarse: usize| {
        i64::from(group.values[fine]) + 32768 * i64::from(group.values[coarse])
    };
    let start = (spec.start + offsets(0, 4)).clamp(0, (font.sample_frames - 1).max(0));
    let end = (spec.end + offsets(1, 12)).clamp(start, font.sample_frames);
    if end - start < 4 {
        return None;
    }
    let loop_start = spec.loop_start + offsets(2, 45);
    let loop_end = spec.loop_end + offsets(3, 50);
    let mode = group.values[54] & 3;
    let loops = matches!(mode, 1 | 3)
        && loop_start >= start
        && loop_end <= end
        && loop_end - loop_start >= 2;
    let root = if group.values[58] >= 0 {
        group.values[58]
    } else if spec.pitch <= 127 {
        i32::from(spec.pitch)
    } else {
        60
    };
    let envelope = [
        add(33),
        add(34),
        add(35),
        add(36),
        add(37).clamp(0, 1440),
        add(38),
    ];
    let pan = if group.present[17] || preset.present[17] {
        f64::from(add(17).clamp(-500, 500)) / 500.0
    } else if spec.kind & 4 != 0 {
        -1.0
    } else if spec.kind & 2 != 0 {
        1.0
    } else {
        0.0
    };
    let mut ignored: BTreeSet<_> = group.ignored.union(&preset.ignored).copied().collect();
    for (condition, label) in [
        (
            [39, 40]
                .into_iter()
                .any(|index| group.values[index] != 0 || preset.values[index] != 0),
            "keynumTo*",
        ),
        (
            group.values[46] >= 0 || group.values[47] >= 0,
            "fixed key/velocity",
        ),
        (add(56).clamp(0, 1200) != 100, "scaleTuning"),
        (loops && mode == 3, "releaseLoop"),
        (envelope[0] > -12000 || envelope[2] > -12000, "delay / hold"),
    ] {
        if condition {
            ignored.insert(label);
        }
    }
    let range = |index: usize| {
        let p = if preset.present[index] {
            preset.values[index]
        } else {
            127 << 8
        };
        let g = group.values[index];
        (
            (p & 255).max(g & 255),
            ((p >> 8) & 255).min((g >> 8) & 255).min(127),
        )
    };
    Some(Flat {
        instrument,
        sample,
        key: range(43),
        velocity: range(44),
        start,
        end,
        loop_start,
        loop_end,
        loops,
        root: root.clamp(0, 127),
        exclusive: group.values[57],
        tune: add(51).clamp(-120, 120) * 100 + add(52).clamp(-99, 99) + i32::from(spec.cents),
        attenuation: add(48).clamp(0, 1440),
        pan,
        envelope,
        cutoff: add(8).clamp(1500, 13500),
        ignored,
    })
}

fn render_preset(font: SoundFont, bank: i32, program: i32, index: i32) -> String {
    let presets = &font.presets[..font.presets.len() - 1];
    let chosen = if index >= 0 && (index as usize) < presets.len() {
        Some(index as usize)
    } else if bank < 0 {
        presets
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| (p.bank, p.program))
            .map(|(i, _)| i)
    } else {
        presets
            .iter()
            .position(|p| i32::from(p.bank) == bank && i32::from(p.program) == program)
    };
    let Some(chosen) = chosen else {
        return format!("error nopreset\tno preset {bank:03}:{program:03}\n");
    };
    let (zones, missing) = match flatten_preset(&font, chosen) {
        Ok(flattened) => flattened,
        Err(message) => return format!("error invalid\t{message}\n"),
    };
    let selected = &font.presets[chosen];
    let layout = preset_layout(&font, zones);
    let mut output = format!(
        "meta {}\t{}\t{missing}\t{}\t{chosen}\n",
        selected.bank,
        selected.program,
        layout.zones.len() + missing
    );
    if let Some(env) = layout.envelope {
        writeln!(
            output,
            "env {}\t{}\t{}\t{}\t{}",
            env.attack,
            env.decay,
            env.sustain,
            env.release,
            env.cutoff.unwrap_or(-1.0)
        )
        .unwrap();
    }
    for (label, count) in layout.ignored {
        writeln!(output, "ignored {}\t{count}", escape(label)).unwrap();
    }
    for group in layout.groups {
        writeln!(output, "group {}", escape(&font.instruments[group].name)).unwrap();
    }
    for SampleExtent { sample, pre, post } in layout.files {
        writeln!(output, "file {sample}\t{pre}\t{post}").unwrap();
    }
    for MappedZone { file, group, zone } in layout.zones {
        writeln!(
            output,
            "zone {file}\t{group}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            zone.root,
            zone.key.0,
            zone.key.1,
            zone.velocity.0,
            zone.velocity.1,
            zone.tune,
            -f64::from(zone.attenuation) * 0.04,
            zone.pan,
            zone.start,
            zone.end,
            u8::from(zone.loops),
            zone.loop_start,
            zone.loop_end,
            zone.exclusive,
            zone.exclusive,
        )
        .unwrap();
    }
    output
}

fn flatten_preset(font: &SoundFont, chosen: usize) -> Result<(Vec<Flat>, usize), &'static str> {
    let selected = &font.presets[chosen];
    let mut zones = Vec::new();
    let mut skipped = 0;
    let mut candidates = 0;
    let mut groups_by_instrument = BTreeMap::new();
    let load_zones = |first: usize,
                      last: usize,
                      bags: &[Bag],
                      gens: &[Generator],
                      global: Generators,
                      selector: usize| {
        let mut result = Vec::new();
        let mut indices = first..last;
        let mut base = global;
        if first < last {
            let (zone, mods) = zone(bags, gens, first);
            if zone.last().is_none_or(|g| g.op != selector) {
                base = base.apply(zone, mods);
                indices.next();
            }
        }
        for index in indices {
            let (zone, mods) = zone(bags, gens, index);
            if zone.last().is_some_and(|g| g.op == selector) {
                result.push(base.apply(zone, mods));
            }
        }
        result
    };
    for preset in load_zones(
        selected.bag,
        font.presets[chosen + 1].bag,
        &font.preset_bags,
        &font.preset_generators,
        Generators::empty(),
        41,
    ) {
        let instrument = preset.values[41] as usize;
        let groups = groups_by_instrument.entry(instrument).or_insert_with(|| {
            load_zones(
                font.instruments[instrument].bag,
                font.instruments[instrument + 1].bag,
                &font.instrument_bags,
                &font.instrument_generators,
                Generators::defaults(),
                53,
            )
        });
        for group in groups {
            candidates += 1;
            if candidates > 1_000_000 {
                return Err("too many zone combinations");
            }
            let overlaps = |index: usize| {
                let a = if preset.present[index] {
                    preset.values[index]
                } else {
                    127 << 8
                };
                let b = group.values[index];
                (a & 255).max(b & 255) <= ((a >> 8) & 255).min((b >> 8) & 255).min(127)
            };
            if !overlaps(43) || !overlaps(44) {
                continue;
            }
            if let Some(zone) = flatten(font, instrument, &preset, group) {
                zones.push(zone);
                if zones.len() > 65536 {
                    return Err("too many flattened zones");
                }
            } else {
                skipped += 1;
            }
        }
    }
    Ok((zones, skipped))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SampleExtent {
    sample: usize,
    pre: i64,
    post: i64,
}

struct MappedZone {
    file: usize,
    group: usize,
    zone: Flat,
}

struct Envelope {
    attack: f64,
    decay: f64,
    sustain: f64,
    release: f64,
    cutoff: Option<f64>,
}

struct PresetLayout {
    files: Vec<SampleExtent>,
    groups: Vec<usize>,
    zones: Vec<MappedZone>,
    ignored: BTreeMap<&'static str, usize>,
    envelope: Option<Envelope>,
}

fn preset_layout(font: &SoundFont, zones: Vec<Flat>) -> PresetLayout {
    let mut ignored = BTreeMap::new();
    let mut envelope = None;
    if let Some(first) = zones.first() {
        let rep = zones
            .iter()
            .find(|z| z.key.0 <= 60 && z.key.1 >= 60 && z.velocity.0 <= 100 && z.velocity.1 >= 100)
            .unwrap_or(first);
        let seconds = |tc: i32| 2.0_f64.powf(f64::from(tc.clamp(-12000, 8000)) / 1200.0);
        let [_, attack, _, decay, sustain, release] = rep.envelope;
        let sustain_cb = f64::from(sustain.clamp(0, 1000));
        let level = 10.0_f64.powf(-sustain_cb / 200.0);
        let decay = if sustain_cb > 0.0 {
            seconds(decay) * (sustain_cb / 1000.0) / (1.0 - level)
        } else {
            0.0
        };
        let cutoff = if rep.cutoff < 13500 {
            8.176 * 2.0_f64.powf(f64::from(rep.cutoff) / 1200.0)
        } else {
            -1.0
        };
        envelope = Some(Envelope {
            attack: seconds(attack),
            decay,
            sustain: level,
            release: seconds(release),
            cutoff: (cutoff >= 0.0).then_some(cutoff),
        });
        for (count, family) in [
            (
                zones.iter().filter(|z| z.envelope != rep.envelope).count(),
                "otherEnvelope",
            ),
            (
                zones.iter().filter(|z| z.cutoff != rep.cutoff).count(),
                "otherFilter",
            ),
        ] {
            if count > 0 {
                ignored.insert(family, count);
            }
        }
    }
    let mut indexed_groups = BTreeMap::new();
    let mut indexed_files = BTreeMap::new();
    let mut groups = Vec::new();
    let mut files = Vec::new();
    let zones = zones
        .into_iter()
        .map(|mut zone| {
            let sample = &font.samples[zone.sample];
            let pre = (sample.start - zone.start).max(0);
            let post = (zone.end - sample.end).max(0);
            let key = (zone.sample, pre, post);
            let file = *indexed_files.entry(key).or_insert_with(|| {
                files.push(SampleExtent {
                    sample: zone.sample,
                    pre,
                    post,
                });
                files.len() - 1
            });
            let group = *indexed_groups.entry(zone.instrument).or_insert_with(|| {
                groups.push(zone.instrument);
                groups.len() - 1
            });
            let origin = sample.start - pre;
            let length = sample.end + post - origin;
            let start = (zone.start - origin).clamp(0, length);
            let end = (zone.end - origin).clamp(start, length);
            let loop_position = |point: i64| {
                if zone.loops {
                    (point - origin).clamp(0, length)
                } else {
                    -1
                }
            };
            zone.loop_start = loop_position(zone.loop_start);
            zone.loop_end = loop_position(zone.loop_end);
            zone.start = start;
            zone.end = if end >= length { -1 } else { end };
            for &family in &zone.ignored {
                *ignored.entry(family).or_insert(0) += 1;
            }
            MappedZone { file, group, zone }
        })
        .collect();
    PresetLayout {
        files,
        groups,
        zones,
        ignored,
        envelope,
    }
}

/// Format the SF2 header for the Nota C ABI.
#[doc(hidden)]
pub fn inspect_sf2(reader: impl Read + Seek) -> String {
    let mut bank = String::new();
    let result = parse(reader, &mut bank);
    inspect(result, &bank)
}

/// Format a flattened SF2 preset for the Nota C ABI.
#[doc(hidden)]
pub fn import_sf2_tsv(reader: impl Read + Seek, bank: i32, program: i32, index: i32) -> String {
    match parse(reader, &mut String::new()) {
        Ok(font) => render_preset(font, bank, program, index),
        Err(Error::NotSf2) => "error invalid\tnot an SF2 file\n".into(),
        Err(Error::Truncated) => "error invalid\ttruncated\n".into(),
        Err(Error::Invalid) => "error invalid\tinconsistent SF2 data\n".into(),
        Err(Error::Unsupported) => {
            "error unsupported\tSF3 (compressed samples) is not supported\n".into()
        }
    }
}

pub(crate) fn decode_sample(
    reader: &mut (impl Read + Seek),
    high_offset: u64,
    low_offset: Option<u64>,
    count: usize,
    sample_rate: u32,
) -> io::Result<Audio> {
    let mut high = vec![0; count * 2];
    reader.seek(SeekFrom::Start(high_offset))?;
    reader.read_exact(&mut high)?;
    let low = if let Some(offset) = low_offset {
        let mut low = vec![0; count];
        reader.seek(SeekFrom::Start(offset))?;
        reader.read_exact(&mut low)?;
        low
    } else {
        Vec::new()
    };
    let frames = high
        .chunks_exact(2)
        .enumerate()
        .map(|(i, bytes)| {
            let high = i32::from(i16::from_le_bytes([bytes[0], bytes[1]]));
            let value = high * 256 + i32::from(low.get(i).copied().unwrap_or_default());
            [value as f32 / 8_388_608.0; 2]
        })
        .collect();
    Ok(Audio {
        sample_rate,
        frames,
    })
}
