// SPDX-License-Identifier: AGPL-3.0-only
// The expected rows follow MultisampleMapper.cs at ea4778c2.

use super::*;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn map(list: &[&str], options: MultisampleOptions) -> MultisampleSheet {
    MultisampleSheet::map(&names(list), &vec![None; list.len()], options)
}

fn file<'a>(sheet: &'a MultisampleSheet, name: &str) -> &'a SheetFile {
    let mut files = sheet.instruments.iter().flat_map(|found| &found.files);
    files.find(|file| file.name == name).unwrap()
}

#[test]
fn a_file_without_a_layer_joins_the_softest_one_and_is_no_duplicate() {
    // MultisampleMapper.cs:281-295 finds the duplicates before it guesses a layer.
    let sheet = map(
        &[
            "keys_c4_f.wav",
            "keys_c4_p.wav",
            "keys_c4.wav",
            "keys_g4_p.wav",
            "keys_c4_p copy.wav",
        ],
        Default::default(),
    );
    let keys = &sheet.instruments[0];
    assert_eq!(
        keys.layers,
        [("p".to_owned(), [1, 63]), ("f".to_owned(), [64, 127])]
    );
    let stray = file(&sheet, "keys_c4.wav");
    assert!(stray.layer_guessed && !stray.duplicate && stray.plays());
    assert_eq!((stray.layer.as_str(), stray.velocities), ("p", [0, 63]));
    let copy = file(&sheet, "keys_c4_p copy.wav");
    assert!(copy.duplicate && !copy.plays());
    assert_eq!(keys.files.last().unwrap().name, "keys_c4_p copy.wav");
    assert_eq!(keys.samples().len(), 4);
}

#[test]
fn roots_split_the_keys_half_way_and_far_neighbours_leave_a_gap() {
    // MultisampleMapper.cs:304-327.
    let sheet = map(
        &[
            "bell_c4.wav",
            "bell_e4.wav",
            "bell_c5.wav",
            "bell_c5_rel.wav",
        ],
        MultisampleOptions {
            edge: 5,
            ..Default::default()
        },
    );
    let bell = &sheet.instruments[0];
    let keys = |name| {
        let file = file(&sheet, name);
        (file.keys, file.stretched, file.near_gap)
    };
    assert_eq!(keys("bell_c4.wav"), ([55, 62], true, false));
    assert_eq!(keys("bell_e4.wav"), ([63, 68], true, true));
    assert_eq!(keys("bell_c5.wav"), ([69, 77], true, true));
    assert_eq!(keys("bell_c5_rel.wav"), ([67, 77], true, false));
    assert_eq!(bell.gaps, [68]);
    assert_eq!((bell.roots, bell.releases, bell.keys), (3, 1, [55, 77]));

    let none = map(
        &["bell_c4.wav"],
        MultisampleOptions {
            edge: 0,
            ..Default::default()
        },
    );
    assert_eq!(none.instruments[0].files[0].keys, [60, 60]);
    assert!(!none.instruments[0].files[0].stretched);
}

#[test]
fn the_pitch_detector_explains_its_octave_and_a_choice_replaces_it() {
    // MultisampleMapper.cs:196-226.
    let list = names(&[
        "horn_c3.wav",
        "horn_g3.wav",
        "horn_c4.wav",
        "horn_060_p.wav",
    ]);
    let heard = |shift: f64| {
        [
            Some(48. + shift),
            Some(55. + shift),
            Some(60.02 + shift),
            None,
        ]
    };
    let map = |pitches: &[Option<f64>], octave| {
        MultisampleSheet::map(
            &list,
            pitches,
            MultisampleOptions {
                octave,
                ..Default::default()
            },
        )
    };
    let up = map(&heard(12.), None);
    assert_eq!(up.octave_shift, 12);
    assert_eq!(
        up.octave_note,
        "Pitch detector on 3 files (c3, g3, c4): offset is a stable +12. Whole set shifted one octave."
    );
    let row = file(&up, "horn_c3.wav");
    assert_eq!((row.named, row.note), (Some(48), Some(60)));
    // A MIDI number moves with the set.
    let number = file(&up, "horn_060_p.wav");
    assert_eq!((number.origin, number.note), (NoteOrigin::Number, Some(72)));

    let down = map(&heard(-12.), None);
    assert_eq!(down.octave_shift, -12);
    assert!(down.octave_note.contains("a stable −12."));
    let same = map(&heard(0.), None);
    assert_eq!(same.octave_shift, 0);
    assert_eq!(
        same.octave_note,
        "Pitch detector on 3 files agrees with the names."
    );
    let silent = map(&[None; 4], None);
    assert_eq!((silent.octave_shift, silent.octave_note.as_str()), (0, ""));
    let chosen = map(&heard(0.), Some(12));
    assert_eq!((chosen.octave_shift, chosen.octave_note.as_str()), (12, ""));
    assert_eq!(file(&chosen, "horn_c3.wav").note, Some(60));
}

#[test]
fn a_take_of_an_instrument_joins_it_and_unnamed_notes_come_from_the_sound() {
    // MultisampleMapper.cs:228-275.
    let list = names(&[
        "reed_c4.wav",
        "reed_d4.wav",
        "reed_soft_long_e4.wav",
        "pad-a.wav",
        "noise.wav",
        "loop_c-1.wav",
    ]);
    assert_eq!(multisample_pitches_wanted(&list), [0, 1, 2, 3, 4, 5]);
    let pitches = [None, None, None, Some(69.3), None, None];
    let sheet = MultisampleSheet::map(&list, &pitches, Default::default());
    let stems: Vec<_> = sheet
        .instruments
        .iter()
        .map(|found| (found.stem.as_str(), found.files.len()))
        .collect();
    assert_eq!(
        stems,
        [("reed", 3), ("pad_a", 1), ("loop_c_1", 1), ("noise", 1)]
    );
    let pad = file(&sheet, "pad-a.wav");
    assert_eq!(
        (pad.origin, pad.note, pad.confidence),
        (NoteOrigin::Analysis, Some(69), 55)
    );
    let noise = &sheet.instruments[3];
    assert_eq!(noise.files[0].origin, NoteOrigin::None);
    assert!(!noise.has_samples());
    assert_eq!((noise.confidence, noise.roots), (0, 0));
}

#[test]
fn the_program_names_its_groups_and_files_like_nota() {
    // MultisampleMapper.cs:333-376 and MosaicCreateWindow.cs:275-291.
    let sheet = map(
        &[
            "ep_c4_soft_rr1.wav",
            "ep_c4_soft_rr2.wav",
            "ep_c4_hard.wav",
            "ep_c4_rel.wav",
        ],
        MultisampleOptions {
            round_robin: 0,
            ..Default::default()
        },
    );
    let ep = &sheet.instruments[0];
    assert_eq!((ep.round_robin, ep.releases), (2, 1));
    let text = ep.program("My EP", "samples:Keys/My EP", |slot| {
        format!("samples:Keys/{}.wav", ep.samples()[slot])
    });
    let layout = ndms_instruments::MosaicLayout::read(&text).unwrap();
    let groups: Vec<_> = layout
        .groups
        .iter()
        .map(|group| (group.name.as_str(), group.round_robin))
        .collect();
    assert_eq!(groups.len(), 3, "{text}");
    assert!(text.starts_with(
        "mosaic 1\nname My%20EP\nsource folder samples:Keys/My%20EP\ngroup rr=0 seq=2 name=Sustain%20·%20soft\nfile samples:Keys/0.wav\n"
    ), "{text}");
    assert!(
        text.contains("group rr=0 seq=1 name=Sustain%20·%20hard\n"),
        "{text}"
    );
    assert!(text.contains("group rr=0 seq=1 name=Release\n"), "{text}");
}

#[test]
fn a_preset_name_starts_each_word_with_a_capital_letter() {
    for (stem, title) in [
        ("grand_piano", "Grand Piano"),
        ("éclat__fm", "Éclat Fm"),
        ("808", "808"),
        ("", ""),
    ] {
        assert_eq!(multisample_title(stem), title);
    }
}

#[test]
fn four_thousand_files_map_without_reading_one() {
    // Each file alone is the slowest case for finding takes of an instrument.
    let list: Vec<_> = (0..4096)
        .map(|index| format!("sound_{index:04x}_part_c4.wav"))
        .collect();
    let started = std::time::Instant::now();
    let sheet = MultisampleSheet::map(&list, &vec![None; list.len()], Default::default());
    assert_eq!(sheet.instruments.len(), 4096);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}
