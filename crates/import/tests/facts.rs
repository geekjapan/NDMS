// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_import::{
    SampleFactSource as Source, SampleFacts, SampleKey, SampleKeyMode as Mode, SampleKind as Kind,
};

fn classify(path: &str, duration_sec: f64, bpm: f64) -> SampleFacts {
    SampleFacts::classify(Path::new(path), duration_sec, bpm, 1.0, (-1, -1, 0.0))
}

fn key(tonic: u8, mode: Mode) -> Option<SampleKey> {
    Some(SampleKey { tonic, mode })
}

#[test]
fn explicit_tempos_follow_nota_match_order_and_number_boundaries() {
    for (path, expected) in [
        ("Warm Pad C#m 90bpm.flac", 90.0),
        ("Pad BPM _ 98.25.wav", 98.25),
        ("Pad BPM-77 then 134.5 - BPM.wav", 134.5),
        ("Pad 40bpm.wav", 40.0),
        ("Pad bpm250.wav", 250.0),
        ("Pad bpm250.01.wav", 0.0),
        ("Pad 39bpm 140bpm.wav", 0.0),
        ("Pad 251bpm 130.wav", 0.0),
        ("Pad 251bpm BPM120.wav", 0.0),
        ("Loop 251bpm 130.wav", 130.0),
        ("Pad bpm_120.123.wav", 120.0),
        ("Pad bpm_120.12.wav", 120.12),
        ("Pad 120.123bpm.wav", 0.0),
        ("Pad .120bpm.wav", 0.0),
        ("Pad 1120bpm.wav", 0.0),
        ("Pad bpm1234.wav", 0.0),
        ("Pad 120bpmmix.wav", 0.0),
        ("Pad 120bpmK.wav", 0.0),
        ("Pad xbpm120.wav", 0.0),
        ("Pad 120bpm音.wav", 120.0),
        ("Pad BPM120mix.wav", 120.0),
        ("Pad_١20bpm_130BPM.wav", 0.0),
        ("Pad BPM_１２０ followed by BPM130.wav", 0.0),
        ("Pad Ⅵ90bpm.wav", 90.0),
        ("Pad 𝟙90bpm.wav", 90.0),
        (".90bpm", 0.0),
    ] {
        let facts = classify(path, 5.3, 0.0);
        assert_eq!(facts.bpm, expected, "{path}");
        assert_eq!(
            facts.bpm_source,
            if expected == 0.0 {
                Source::None
            } else {
                Source::Name
            },
            "{path}"
        );
    }
}

#[test]
fn keys_keep_strong_tokens_and_apply_context_to_single_letters() {
    for (path, expected) in [
        ("Deep House/Loops/DH_Loop_124_Am.wav", key(9, Mode::Minor)),
        ("Pads/Warm Pad C#m 90bpm.flac", key(1, Mode::Minor)),
        ("Bass/bass_bpm128_F_minor.wav", key(5, Mode::Minor)),
        ("Pads/Piano_F♯3_soft.wav", key(6, Mode::Note)),
        ("Stab Cmaj7 120.wav", key(0, Mode::Major)),
        ("Guitar/Riff_E_95.wav", key(4, Mode::Major)),
        ("Drums/One Shots/Kick A.wav", None),
        ("Vox/i am em db bb here.wav", None),
        ("a♭min Fflatmaj E♭.wav", key(3, Mode::Major)),
        ("Bsharpminor.wav", key(0, Mode::Minor)),
        ("eBMIN C10.wav", None),
        ("Piano C４.wav", key(0, Mode::Note)),
        ("Piano C𝟒.wav", None),
        ("A min😀.wav", key(9, Mode::Minor)),
        ("A majxx.wav", key(9, Mode::Major)),
        ("A minorish.wav", None),
        ("Slot KEY G token.wav", key(7, Mode::Major)),
        ("A bpm _ padded E.wav", None),
        ("A bpm _ 100 padded E.wav", key(4, Mode::Major)),
        ("C#m 110bpm E.wav", key(1, Mode::Minor)),
        ("token_120_C_170_A_token.wav", key(9, Mode::Major)),
    ] {
        let facts = classify(path, 5.3, 0.0);
        assert_eq!(facts.key, expected, "{path}");
        assert_eq!(
            facts.key_source,
            if expected.is_some() {
                Source::Name
            } else {
                Source::None
            },
            "{path}"
        );
    }
}

#[test]
fn kind_prefers_name_then_folder_with_a_short_duration_override() {
    let facts = |path, duration| {
        let facts = classify(path, duration, 0.0);
        (facts.kind, facts.kind_source)
    };
    for (path, duration, expected) in [
        ("One Shots/Kick Loop.wav", 0.5, (Kind::Loop, Source::Name)),
        (
            "Loops/One-Shotmaker.wav",
            8.0,
            (Kind::OneShot, Source::Name),
        ),
        ("One Shots/Plain.wav", 7.0, (Kind::OneShot, Source::Folder)),
        (
            "Loops/Plain.wav",
            1.2_f64.next_down(),
            (Kind::OneShot, Source::Duration),
        ),
        ("Loops/Plain.wav", 1.2, (Kind::Loop, Source::Folder)),
        (
            "Loops/Neutral/Plain.wav",
            7.0,
            (Kind::Unknown, Source::None),
        ),
        (
            "Kicks/Phrase.wav",
            2.5_f64.next_down(),
            (Kind::OneShot, Source::Name),
        ),
        ("Kicks/Phrase.wav", 2.5, (Kind::Unknown, Source::None)),
        (
            "Plain.wav",
            2.5_f64.next_down(),
            (Kind::OneShot, Source::Duration),
        ),
    ] {
        assert_eq!(facts(path, duration), expected, "{path}");
    }
}

#[test]
fn decay_and_measured_key_use_the_original_float_thresholds() {
    let measured = |duration, tail, confidence| {
        SampleFacts::classify(
            Path::new("Plain.wav"),
            duration,
            110.0,
            tail,
            (5, 0, confidence),
        )
    };
    let hit = measured(3.1, 0.12_f32, 0.55_f32);
    assert_eq!((hit.kind, hit.kind_source), (Kind::OneShot, Source::Audio));
    assert_eq!((hit.bpm, hit.bpm_source), (0.0, Source::None));
    assert_eq!(
        (hit.key, hit.key_source),
        (key(5, Mode::Note), Source::Audio)
    );
    assert_eq!(
        measured(3.1, 0.12_f32.next_up(), 0.55_f32).kind,
        Kind::Unknown
    );
    assert_eq!(
        measured(6.0_f64.next_down(), 0.0, 0.55_f32).kind,
        Kind::OneShot
    );
    assert_eq!(measured(6.0, 0.0, 0.55_f32).kind, Kind::Unknown);
    assert_eq!(measured(7.0, 1.0, 0.55_f32.next_down()).key, None);
    assert_eq!(measured(7.0, 1.0, 0.55_f32).key, key(5, Mode::Major));
    assert_eq!(
        SampleFacts::classify(Path::new("Loop.wav"), 5.0, 0.0, 1.0, (11, -1, 1.0)).key,
        key(11, Mode::Note)
    );
    assert_eq!(
        SampleFacts::classify(Path::new("Loop.wav"), 5.0, 0.0, 1.0, (12, 0, 1.0)).key,
        None
    );
}

#[test]
fn tempo_uses_length_octaves_and_nota_rounding() {
    for (name, duration, heard, expected) in [
        ("Plain.wav", 7.742, 123.5, (124.0, Source::Duration)),
        ("Plain.wav", 8.0, 60.5, (120.0, Source::Duration)),
        (
            "Plain.wav",
            960.0 / 123.95,
            124.0,
            (124.0, Source::Duration),
        ),
        (
            "Plain.wav",
            960.0 / 123.93,
            124.0,
            (123.93, Source::Duration),
        ),
        ("Plain.wav", 2.0, 125.0, (120.0, Source::Duration)),
        ("Plain.wav", 2.0, 125.0_f64.next_up(), (0.0, Source::None)),
        ("Plain.wav", 8.0_f64.next_down(), 97.0, (0.0, Source::None)),
        ("Plain.wav", 8.0, 97.0, (97.0, Source::Audio)),
        ("Plain.wav", 100.0, 120.125, (120.12, Source::Audio)),
        ("Plain.wav", 0.5, 120.0, (0.0, Source::None)),
        ("Riser 95.wav", 5.3, 0.0, (0.0, Source::None)),
        (
            "Bass 100.wav",
            5.3,
            52.0_f64.next_down(),
            (100.0, Source::Name),
        ),
        ("Bass 100.wav", 5.3, 52.0, (0.0, Source::None)),
        (
            "Bass 120.wav",
            2.01_f64.next_down(),
            0.0,
            (120.0, Source::Name),
        ),
        ("Bass 120.wav", 2.01_f64.next_up(), 0.0, (0.0, Source::None)),
        ("Loop 126 Gm.wav", 7.62, 124.0, (126.0, Source::Name)),
    ] {
        let facts = classify(name, duration, heard);
        assert_eq!(
            (facts.bpm, facts.bpm_source),
            expected,
            "{name}, {duration}, {heard}"
        );
    }
}

#[test]
fn import_adjustments_keep_shots_dry_and_transpose_via_relative_keys() {
    let hit = classify("One Shot 125bpm Cmaj7.wav", 0.8, 0.0);
    assert_eq!((hit.bpm, hit.key), (125.0, key(0, Mode::Major)));
    assert_eq!(hit.adjustments(true, Some((2, false))), (0.0, 0));

    let minor = classify("Loop 124 Am.wav", 8.0, 0.0);
    assert_eq!(minor.adjustments(true, Some((0, false))), (124.0, 0));
    assert_eq!(minor.adjustments(false, Some((2, false))), (0.0, 2));
    assert_eq!(minor.adjustments(true, None), (124.0, 0));

    let major = classify("Loop 120 C.wav", 8.0, 0.0);
    assert_eq!(major.adjustments(true, Some((9, true))), (120.0, 0));
    assert_eq!(major.adjustments(true, Some((7, false))), (120.0, -5));
    assert_eq!(major.adjustments(true, Some((6, false))), (120.0, -6));

    let note = classify("Loop 120 F#3.wav", 8.0, 0.0);
    assert_eq!(note.adjustments(true, Some((11, true))), (120.0, 5));
    assert_eq!(note.key.unwrap().to_string(), "F#");

    let take = classify("Take Cmaj.wav", 47.3, 97.0);
    assert_eq!(take.kind, Kind::Unknown);
    assert_eq!(take.adjustments(false, Some((2, false))), (97.0, 2));
    assert_eq!(key(1, Mode::Minor).unwrap().to_string(), "C#m");
    assert_eq!(key(1, Mode::Major).unwrap().to_string(), "Db");
}
