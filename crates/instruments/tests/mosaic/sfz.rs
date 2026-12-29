// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_instruments::mosaic_sfz::{SfzError, convert_sfz, sfz_text};
use ndms_instruments::{Instrument, REGISTRATIONS, read_mosaic_program};
use serde_json::json;

use super::fixtures::{RATE, note_on, open, sample};
use crate::state;

#[test]
fn sfz_requires_complete_numbers_and_valid_note_names() {
    let result = convert_sfz(
        "main.sfz",
        "<region> sample=tone.wav key=d+4 lovel=+2.5e1 hivel=n/a tune=12c volume=-3dB pan=NaN",
        &BTreeMap::new(),
        |_| None,
        |name| Some(name.into()),
    )
    .unwrap();
    let zone = ndms_instruments::mosaic_zone_layout(&result.program).unwrap()[0];
    assert_eq!(zone.keys, [0, 127]);
    assert_eq!(zone.root, 60);
    assert_eq!(zone.velocities, [25, 127]);
    assert_eq!([zone.tune_cents, zone.gain_db, zone.pan], [0.0; 3]);
}

// Nota reads the file with File.ReadAllText and has no limit on a region's gain (SfzImporter.cs 219, 404).
#[test]
fn sfz_with_other_text_encodings_and_one_extreme_region_still_imports() {
    let text = "// Größe\n<region> sample=a.wav key=60 volume=900 tune=1e9\n\
                <region> sample=a.wav key=61 volume=-3\n";
    let latin: Vec<_> = text.chars().map(|c| c as u8).collect();
    let wide = |order: fn(u16) -> [u8; 2]| {
        "\u{feff}"
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(order)
            .collect::<Vec<_>>()
    };
    assert!(String::from_utf8(latin.clone()).is_err());
    for bytes in [
        latin,
        ["\u{feff}", text].concat().into_bytes(),
        wide(u16::to_le_bytes),
        wide(u16::to_be_bytes),
    ] {
        let import = convert_sfz(
            "main.sfz",
            &sfz_text(&bytes),
            &BTreeMap::new(),
            |_| None,
            |name| Some(name.into()),
        )
        .unwrap();
        let zones = ndms_instruments::mosaic_zone_layout(&import.program).unwrap();
        assert_eq!(zones.iter().map(|z| z.root).collect::<Vec<_>>(), [60, 61]);
        assert_eq!(zones[1].gain_db, -3.0);
    }
}

#[test]
fn saved_mosaic_reads_numeric_prefixes_and_defaults_and_bounds_what_it_plays() {
    let text = "mosaic 1\nfile tone.wav\ngroup gain=bad seq=3steps\n\
        zone f=0 root=unset klo=+62.9x khi=-. vlo=3,5 vhi= seq=2x gain=-.25E+1dB tune=4.5e-1c pan=.5.6\n";
    let layout = ndms_instruments::MosaicLayout::read(text).unwrap();
    assert_eq!(layout.groups[0].steps, 3);
    assert_eq!(layout.groups[0].gain_db, 0.0);
    let zone = layout.zones[0];
    assert_eq!(zone.keys, [62, 127]);
    assert_eq!(zone.velocities, [3, 127]);
    assert_eq!(zone.root, 60);
    assert_eq!(zone.step, 2);
    assert_eq!([zone.gain_db, zone.tune_cents, zone.pan], [-2.5, 0.45, 0.5]);
    // Nota reads any number (MosaicProgram.h 107-136, MosaicProgram.cpp 71-104).
    let bundle = tempfile::tempdir().unwrap();
    super::fixtures::sample(&bundle.path().join("tone.wav"));
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    for (field, read) in [
        ("gain=100dB", [100.0, 0.0, 0.0]),
        ("gain=-1e999", [f32::MIN, 0.0, 0.0]),
        ("tune=1e999", [0.0, f32::MAX, 0.0]),
        ("tune=0e999", [0.0; 3]),
        ("pan=1e80", [0.0, 0.0, 1.0]),
        ("e=1e999 s=1e999 ls=1e300 le=1e999 lm=1 xf=1e99", [0.0; 3]),
    ] {
        let text = format!("mosaic 1\nfile tone.wav\ngroup gain=1e999\nzone f=0 {field}\n");
        let zone = ndms_instruments::MosaicLayout::read(&text).unwrap().zones[0];
        assert_eq!([zone.gain_db, zone.tune_cents, zone.pan], read, "{field}");
        let doc = super::fixtures::open(bundle.path(), &instrument, &crate::state(&[], &text));
        let track = super::fixtures::track(instrument.clone());
        let mut device = Instrument::prepare(&doc, &track, super::fixtures::RATE).unwrap();
        let mut audio = [[0.0; 2]; 512];
        device.process(&mut audio, &[super::fixtures::note_on(60)]);
        assert!(audio.iter().flatten().all(|v| v.is_finite()), "{field}");
    }
}

#[test]
fn f1273_articulations_include_inactive_regions_and_inherited_ranges() {
    let import = convert_sfz(
        "tone.sfz",
        "<control> label_cc110=Take set_cc110=72\n#define $edge 64\n#include \"zones.inc\"",
        &BTreeMap::new(),
        |path| {
            assert_eq!(path, "zones.inc");
            Some(
                "<master> locc1=25 <group> locc110=$edge <region> sample=a.wav \
                <group> hicc110=63 <region> sample=b.wav <region> sample=c.wav"
                    .into(),
            )
        },
        |path| Some(path.into()),
    )
    .unwrap();
    assert_eq!(import.summary.imported, 0);
    assert_eq!(import.summary.cc_state[&110], 72);
    assert_eq!(import.summary.cc_labels[&110], "Take");
    assert_eq!(import.summary.cc_ranges[&110], [(0, 63), (64, 127)].into());
    assert_eq!(import.summary.cc_ranges[&1], [(25, 127)].into());
}

#[test]
fn sfz_import_maps_inherited_regions_and_reports_articulations() {
    let entry = r#"
<control> default_path=..\Samples\ set_cc110=0 set_hdcc20=0.5 label_cc110=Brush or sticks
#define $S C4
#define $SOFT $S
#include "map/keys.sfz"
#include "missing.sfz"
<group> key=d4 group=1 off_by=2 off_mode=normal tune_cc1=50
<region> sample=sticks.wav locc110=0 hicc110=63
<region> sample=brush.wav locc110=64 hicc110=127
<region> sample=missing.wav
<region> sample=*sine
<region>
"#;
    let includes = [
        (
            "Programs/map/keys.sfz",
            r#"
#include "part.sfz"
<group> trigger=release group_label=Release group
<region> sample=C4_rel.wav lokey=c4 hikey=c♯4 pitch_keycenter=60 volume=-9
"#,
        ),
        (
            "Programs/map/part.sfz",
            r#"
<global> sw_default=c-1 <master> master_label=Master File <group> seq_length=2
<region> sample=$SOFT Soft.WAV key=c4 hivel=63 seq_position=1 eg06_time=1 eg06_time_oncc=2
<region> sample=C4_Hard.wav key=c4 lovel=64 seq_position=2 amp_velcurve_127=1 locc20=1
<region> sample=not_loaded.wav sw_last=d-1
"#,
        ),
    ];
    let samples = [
        "samples/c4 soft.wav",
        "samples/c4_hard.wav",
        "samples/c4_rel.wav",
        "samples/sticks.wav",
        "samples/brush.wav",
    ];
    let import = |overrides: &BTreeMap<_, _>| {
        convert_sfz(
            "Programs/main.sfz",
            entry,
            overrides,
            |path| {
                includes
                    .iter()
                    .find(|(name, _)| *name == path)
                    .map(|(_, body)| (*body).into())
            },
            |path| {
                samples
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(path))
                    .map(|name| (*name).into())
            },
        )
        .unwrap()
    };
    let result = import(&BTreeMap::new());
    assert_eq!(result.sample_paths, samples[..4]);
    let summary = result.summary;
    assert_eq!(summary.regions, 9);
    assert_eq!(summary.imported, 4);
    assert_eq!(summary.groups, 3);
    assert_eq!(summary.includes, 3);
    assert_eq!(summary.missing_includes, 1);
    assert_eq!(summary.paths_fixed, 5);
    assert_eq!(summary.missing, 1);
    assert_eq!(summary.generators, 1);
    assert_eq!(summary.inactive, 3);
    assert_eq!(summary.cc_state, BTreeMap::from([(20, 64), (110, 0)]));
    assert_eq!(summary.cc_labels[&110], "Brush or sticks");
    assert_eq!(summary.ignored["eg06*"], 1);
    assert_eq!(summary.ignored["amp_velcurve*"], 1);
    assert_eq!(summary.ignored["tune_cc*"], 5);
    assert!(result.program.contains("group seq=2 name=Master%20File\n"));
    assert!(
        result
            .program
            .contains("zone f=1 g=0 root=60 klo=60 khi=60 vlo=64 vhi=127 seq=2\n")
    );
    assert!(
        result
            .program
            .contains("zone f=2 g=1 root=60 klo=60 khi=61 vlo=0 vhi=127 gain=-9.000000 trig=1\n")
    );
    assert!(
        result
            .program
            .contains("zone f=3 g=2 root=62 klo=62 khi=62 vlo=0 vhi=127 excl=1 off=2 om=1\n")
    );
    let switched = import(&BTreeMap::from([(110, 100)]));
    assert_eq!(switched.sample_paths[3], samples[4]);
    assert_eq!(switched.summary.cc_state[&110], 100);
}

#[test]
fn sfz_import_program_plays_a_synthetic_sample_in_rust_mosaic() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = r#"
<global> ampeg_attack=0.0005 ampeg_decay=0.1 ampeg_sustain=80 ampeg_release=4 bend_up=1200 cutoff=2000
<region> sample=Tone.wav key=c4 pitch_keycenter=c5 pitch_keytrack=0 tune=5 transpose=1 volume=-3 amplitude=50
    pan=-100 offset=2 end=1000 loopmode=loop_sustain loopstart=32 loopend=512 loop_crossfade=0.002
    xfin_lokey=58 xfin_hikey=60 xfout_lokey=62 xfout_hikey=64 xfin_lovel=0 xfin_hivel=64 xfout_lovel=105 xfout_hivel=127
<region> sample=./Tone.wav key=c5 lorand=0.25 hirand=0.75
"#;
    let imported = convert_sfz(
        "main.sfz",
        source,
        &BTreeMap::new(),
        |_| None,
        |name| Some(name.into()),
    )
    .unwrap();
    assert_eq!(imported.sample_paths, ["Tone.wav"]);
    assert!(
        imported
            .program
            .contains("zone f=0 g=0 root=60 klo=60 khi=60")
    );
    assert!(imported.program.contains("tune=105.000000 gain=-9.020600 pan=-1.000000 s=2.000000 e=1000.000000 lm=1.000000 ls=32.000000 le=512.000000 xf=0.002000"));
    assert!(
        imported
            .program
            .contains("xkil=58 xkih=60 xkol=62 xkoh=64 xvil=0 xvih=64 xvol=105 xvoh=127")
    );
    assert!(imported.program.contains("rlo=0.250000 rhi=0.750000"));
    let parameters: BTreeMap<_, _> = imported.parameter_overrides.iter().copied().collect();
    assert_eq!(parameters["attack"], 0.0);
    assert_eq!(parameters["sustain"], 0.8);
    assert_eq!(parameters["bendrange"], 0.5);
    assert_eq!(parameters["filtertype"], 1.0 / 3.0);
    assert!((parameters["cutoff"] - 2.0 / 3.0).abs() < 1e-6);
    assert!((0.002_f32 * 3000.0_f32.powf(parameters["release"]) - 4.0).abs() < 1e-5);

    // Bind the portable placeholder to a sample inside this synthetic bundle.
    let program = imported
        .program
        .replace("file bundleSample:0", "file samples:Tone.wav");
    sample(&root.join("Tone.wav"));
    let registration = REGISTRATIONS
        .iter()
        .find(|entry| entry.slug == "mosaic")
        .unwrap();
    let normalized: Vec<_> = registration
        .parameters
        .iter()
        .map(|parameter| {
            parameters
                .get(parameter.id)
                .copied()
                .unwrap_or(parameter.default)
        })
        .collect();
    let descriptor = json!({"kind":17,"state":"plugin-states/device.bin"});
    let document = open(root, &descriptor, &state(&normalized, &program));
    let readback = read_mosaic_program(&document, &program).unwrap();
    assert_eq!(readback.file_count(), 1);
    assert_eq!(readback.zone_count(), 2);
    let mut instrument =
        Instrument::prepare(&document, &super::fixtures::track(descriptor), RATE).unwrap();
    let mut block = [[0.0; 2]; 128];
    instrument.process(&mut block, &[note_on(59)]);
    assert_eq!(block, [[0.0; 2]; 128]);
    instrument.process(&mut block, &[note_on(60)]);
    assert!(block.iter().any(|frame| frame[0].abs() > 1e-3));
    assert!(block.iter().all(|frame| frame[1].abs() < 1e-6));
}

#[test]
fn sfz_import_rejects_unsafe_references_and_bounded_expansion() {
    for text in [
        "<region> sample=../../outside.wav",
        r"<region> sample=C:\outside.wav",
        r"<region> sample=\\server\outside.wav",
        "<control> default_path=dir/\n<region> sample=/outside.wav",
        "#include \"../../outside.sfz\"",
    ] {
        let result = convert_sfz(
            "folder/main.sfz",
            text,
            &BTreeMap::new(),
            |_| panic!("include escaped corpus"),
            |_| panic!("sample escaped corpus"),
        );
        assert!(
            matches!(result, Err(SfzError::InvalidPath)),
            "{text}: {result:?}"
        );
    }
    let result = convert_sfz(
        "main.sfz",
        "#include \"a.sfz\"",
        &BTreeMap::new(),
        |name| match name {
            "a.sfz" => Some("#include \"main.sfz\"".into()),
            "main.sfz" => Some(String::new()),
            _ => None,
        },
        |_| None,
    );
    assert!(matches!(result, Err(SfzError::IncludeCycle)));
    let result = convert_sfz(
        "main.sfz",
        &"#include \"missing.sfz\"\n".repeat(257),
        &BTreeMap::new(),
        |_| None,
        |_| None,
    );
    assert!(matches!(result, Err(SfzError::Limit("include count"))));
    let result = convert_sfz(
        "main.sfz",
        &"<region> sample=tone.wav\n".repeat(ndms_instruments::mosaic_sfz::MAX_REGIONS + 1),
        &BTreeMap::new(),
        |_| None,
        |_| panic!("region limit was not enforced before sample resolution"),
    );
    assert!(matches!(result, Err(SfzError::Limit("regions"))));
}
