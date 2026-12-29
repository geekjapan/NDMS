// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Cursor, Write};

use ndms_instruments::soundfont::{
    Sf2ImportError, Sf2PresetSelector, import_sf2_tsv, inspect_sf2, prepare_mosaic_soundfont,
    soundfont_presets,
};

use super::super::{Instrument, REGISTRATIONS, json, state};
use super::fixtures::{RATE, note_on, open, track};

fn chunk(tag: &[u8; 4], data: Vec<u8>) -> Vec<u8> {
    let mut bytes = tag.to_vec();
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(data);
    if !bytes.len().is_multiple_of(2) {
        bytes.push(0);
    }
    bytes
}

fn list(tag: &[u8; 4], contents: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut data = tag.to_vec();
    data.extend(contents.into_iter().flatten());
    chunk(b"LIST", data)
}

fn named(name: &[u8]) -> Vec<u8> {
    let mut bytes = name.to_vec();
    bytes.resize(20, 0);
    bytes
}

fn words<const N: usize>(entries: impl IntoIterator<Item = [i32; N]>) -> Vec<u8> {
    entries
        .into_iter()
        .flatten()
        .flat_map(|value| (value as u16).to_le_bytes())
        .collect()
}

fn synthetic_font(major: u8) -> Vec<u8> {
    let half = 256_u32;
    let data = [
        chunk(
            b"smpl",
            (0..4 * half)
                .flat_map(|i| match i {
                    i if i < half => 8192_i16.to_le_bytes(),
                    i if i < 2 * half => (-8192_i16).to_le_bytes(),
                    _ => 4096_i16.to_le_bytes(),
                })
                .collect(),
        ),
        chunk(b"sm24", vec![128; (4 * half) as usize]),
    ];
    let hydra = synthetic_hydra(half);
    let mut form = b"sfbk".to_vec();
    form.extend(list(b"INFO", [chunk(b"ifil", vec![major, 0, 4, 0])]));
    form.extend(list(b"sdta", data));
    form.extend(hydra);
    chunk(b"RIFF", form)
}

/// Presets, instruments and four samples of `half` frames each.
fn synthetic_hydra(half: u32) -> Vec<u8> {
    let mut presets = Vec::new();
    for (i, name, bank, program) in [
        (0, b"High".as_slice(), 128, 0),
        (1, b"First".as_slice(), 0, 5),
        (2, b"Dup\xe9".as_slice(), 0, 5),
        (3, b"EOP".as_slice(), 0, 0),
    ] {
        presets.extend(named(name));
        presets.extend(words([[program, bank, i]]));
        presets.extend([0; 12]);
    }
    let mut instruments = Vec::new();
    for (name, bag) in [(b"One", 0), (b"Two", 1), (b"Tre", 2), (b"EOI", 4)] {
        instruments.extend(named(name));
        instruments.extend(words([[bag]]));
    }
    let mut samples = Vec::new();
    for (i, kind) in [(0, 1), (1, 1), (2, 1), (3, 0x8001)] {
        let start = i * half;
        samples.extend(named(b"Tone"));
        for value in [start, start + half, start + 16, start + 240, RATE] {
            samples.extend(value.to_le_bytes());
        }
        samples.extend([60, 0]);
        samples.extend(words([[0, kind]]));
    }
    samples.extend(named(b"EOS"));
    samples.extend([0; 26]);
    let hydra = [
        chunk(b"phdr", presets),
        chunk(b"pbag", words([[0, 0], [1, 0], [2, 0], [4, 0]])),
        chunk(b"pmod", vec![0; 10]),
        chunk(
            b"pgen",
            words([[41, 0], [41, 1], [43, 127 << 8 | 60], [41, 2], [0, 0]]),
        ),
        chunk(b"inst", instruments),
        chunk(b"ibag", words([[0, 0], [1, 0], [2, 0], [10, 0], [11, 0]])),
        chunk(b"imod", vec![0; 10]),
        chunk(
            b"igen",
            words([
                [53, 0],
                [53, 1],
                [0, -2],
                [1, 3],
                [8, 9000],
                [17, -500],
                [22, 100],
                [54, 3],
                [57, 7],
                [53, 2],
                [53, 3],
                [0, 0],
            ]),
        ),
        chunk(b"shdr", samples),
    ];
    list(b"pdta", hydra)
}

#[test]
fn f1273_presets_keep_duplicate_addresses_and_file_indices() {
    let presets = soundfont_presets(Cursor::new(synthetic_font(2))).unwrap();
    assert_eq!(
        presets
            .iter()
            .map(|p| (p.index, p.label()))
            .collect::<Vec<_>>(),
        [
            (1, "000:005 First".into()),
            (2, "000:005 Dupé".into()),
            (0, "128:000 High".into()),
        ]
    );
}

#[test]
fn portable_sf2_selection_reports_audible_mosaic_zones() {
    let bytes = synthetic_font(2);
    let prepare = |selector| {
        prepare_mosaic_soundfont(Cursor::new(&bytes), "合成 Bank\nfile invalid", selector)
    };
    let default = prepare(Sf2PresetSelector::Default).unwrap();
    assert_eq!(default.preset.index, 1);
    assert_eq!(default.preset.label(), "000:005 First");
    assert!(default.samples[0].frames[0][0] < -0.24);
    let by_bank = prepare(Sf2PresetSelector::BankProgram {
        bank: 128,
        program: 0,
    })
    .unwrap();
    assert_eq!(by_bank.preset.index, 0);
    assert!(by_bank.samples[0].frames[0][0] > 0.24);
    let duplicate = prepare(Sf2PresetSelector::Name(" DUPÉ ")).unwrap();
    assert_eq!(duplicate.preset.index, 2);
    assert_eq!(
        duplicate
            .presets
            .iter()
            .map(|preset| preset.index)
            .collect::<Vec<_>>(),
        [1, 2, 0]
    );
    assert_eq!(
        prepare(Sf2PresetSelector::Index(2)).unwrap().program,
        duplicate.program
    );
    assert!(matches!(
        prepare(Sf2PresetSelector::Index(3)),
        Err(Sf2ImportError::PresetNotFound)
    ));
    assert!(matches!(
        prepare(Sf2PresetSelector::BankProgram {
            bank: 0,
            program: 6
        }),
        Err(Sf2ImportError::PresetNotFound)
    ));
    assert_eq!(duplicate.report.regions, 2);
    assert_eq!(duplicate.report.imported, 1);
    assert_eq!(duplicate.report.missing, 1);
    assert_eq!(duplicate.report.groups, 1);
    assert_eq!(duplicate.report.ignored["vibLfo"], 1);
    assert_eq!(duplicate.report.ignored["releaseLoop"], 1);
    assert_eq!(duplicate.samples.len(), 1);
    assert_eq!(duplicate.samples[0].frames.len(), 261);
    assert_eq!(
        duplicate.samples[0].frames[2],
        [0.125 + 128.0 / 8_388_608.0; 2]
    );
    assert!(duplicate.program.contains("\nfile bundleSample:0\n"));
    assert!(
        duplicate
            .program
            .contains(" lm=1 ls=18 le=242 excl=7 off=7")
    );
    assert!(duplicate.program.contains("Bank%0Afile%20invalid"));
    assert!(
        duplicate
            .parameter_overrides
            .contains(&("filtertype", 1.0 / 3.0))
    );

    let temp = tempfile::tempdir().unwrap();
    duplicate.samples[0]
        .write_wav_with_channels(&temp.path().join("sample.wav"), 1)
        .unwrap();
    let program = duplicate
        .program
        .replace("bundleSample:0", "samples:sample.wav");
    let registration = REGISTRATIONS
        .iter()
        .find(|item| item.slug == "mosaic")
        .unwrap();
    let mut values: Vec<_> = registration
        .parameters
        .iter()
        .map(|param| param.default)
        .collect();
    for (name, value) in duplicate.parameter_overrides {
        let index = registration
            .parameters
            .iter()
            .position(|param| param.id == name)
            .unwrap();
        values[index] = value;
    }
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let doc = open(temp.path(), &instrument, &state(&values, &program));
    let mut device = Instrument::prepare(&doc, &track(instrument), RATE).unwrap();
    let mut block = [[0.0; 2]; 512];
    device.process(&mut block, &[note_on(59)]);
    assert!(block.iter().flatten().all(|sample| *sample == 0.0));
    device.process(&mut block, &[note_on(60)]);
    assert!(block[256..].iter().any(|frame| frame[0].abs() > 0.005));
    assert!(block.iter().all(|frame| frame[1] == 0.0));
}

/// Nota reads a preset's samples straight from the file, whatever else the file holds
/// (MosaicProgram.cpp:203-214).
#[test]
fn a_large_sf2_loads_only_the_samples_its_preset_plays() {
    let frames = 17_000_000_u32;
    let data = 4 * frames * 2;
    let mut form = b"sfbk".to_vec();
    form.extend(list(b"INFO", [chunk(b"ifil", vec![2, 0, 4, 0])]));
    form.extend(synthetic_hydra(frames));
    for (tag, size) in [(b"LIST", data + 12), (b"sdta", 0), (b"smpl", data)] {
        form.extend(tag);
        if size > 0 {
            form.extend(size.to_le_bytes());
        }
    }
    let length = 8 + form.len() as u64 + u64::from(data);
    assert!(length > 128 * 1024 * 1024);
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(length as u32 - 8).to_le_bytes()).unwrap();
    file.write_all(&form).unwrap();
    file.set_len(length).unwrap();

    let address = Sf2PresetSelector::BankProgram {
        bank: 0,
        program: 5,
    };
    let import = prepare_mosaic_soundfont(&file, "large", address).unwrap();
    assert_eq!(import.samples.len(), 1);
    assert!(import.samples[0].frames.len() >= frames as usize);
}

#[test]
fn portable_sf2_rejects_invalid_files_and_keeps_legacy_tsv() {
    let bytes = synthetic_font(2);
    assert!(matches!(
        prepare_mosaic_soundfont(
            Cursor::new(&bytes[..12]),
            "short",
            Sf2PresetSelector::Default
        ),
        Err(Sf2ImportError::Truncated)
    ));
    assert!(matches!(
        prepare_mosaic_soundfont(
            Cursor::new(synthetic_font(3)),
            "sf3",
            Sf2PresetSelector::Default
        ),
        Err(Sf2ImportError::Unsupported)
    ));
    assert_eq!(
        inspect_sf2(Cursor::new(&bytes)),
        "status 0\t\npreset 0\t5\t1\tFirst\npreset 0\t5\t2\tDupé\npreset 128\t0\t0\tHigh\n"
    );
    let tsv = import_sf2_tsv(Cursor::new(&bytes), 0, 5, 2);
    assert!(tsv.starts_with("meta 0\t5\t1\t2\t2\n"));
    assert!(tsv.contains("group Tre\nfile 2\t2\t3\n"));
    assert!(tsv.contains("zone 0\t0\t60\t60\t127\t0\t127\t0\t-0\t-1\t0\t-1\t1\t18\t242\t7\t7\n"));
    assert_eq!(
        import_sf2_tsv(Cursor::new(&bytes), 1, 2, -1),
        "error nopreset\tno preset 001:002\n"
    );
    assert!(import_sf2_tsv(Cursor::new(&bytes), 0, 5, 3).starts_with("meta 0\t5\t0\t1\t1\n"));
}
