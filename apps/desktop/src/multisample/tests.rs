// SPDX-License-Identifier: AGPL-3.0-only
// The expected results follow MosaicCreateWindow.cs, MosaicLibrary.cs, SfzImporter.cs and
// PresetService.cs at ea4778c2. Every sample is synthetic.

use std::fs;
use std::path::Path;

use super::files::{MAX_FILES, Progress, create, file_name, find, prepare, reference};
use super::*;

fn tone(path: &Path, note: f64) {
    let hertz = 440.0 * ((note - 69.0) / 12.0).exp2();
    let frames = (0..36_000)
        .map(|frame| {
            let phase = f64::from(frame) / 48_000.0 * hertz * std::f64::consts::TAU;
            [(phase.sin() * 0.4) as f32; 2]
        })
        .collect();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(path)
    .unwrap();
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

fn samples(found: Result<Found, String>) -> Samples {
    match found.unwrap() {
        Found::Samples(samples) => samples,
        Found::Sfz(path) => panic!("found {}", path.display()),
    }
}

#[test]
fn a_folder_maps_every_audio_file_below_it_but_follows_no_link() {
    let (_dir, root) = folder();
    let bank = root.join("Bank");
    fs::create_dir_all(bank.join("b/deep")).unwrap();
    tone(&bank.join("b/deep/Keys_C4.WAV"), 60.0);
    tone(&bank.join("a_keys_C3.wav"), 48.0);
    fs::write(bank.join("notes.txt"), "text").unwrap();
    fs::write(bank.join("Z.aif"), "not audio").unwrap();
    tone(&root.join("outside_C5.wav"), 72.0);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, bank.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("outside_C5.wav"), bank.join("x_C5.wav")).unwrap();
    }
    let approved = vec![bank.clone()];
    let progress = Progress::default();
    let found = samples(find(
        std::slice::from_ref(&bank),
        &approved,
        false,
        &progress,
    ));
    assert_eq!(found.names, ["a_keys_C3.wav", "Keys_C4.WAV", "Z.aif"]);
    assert!(found.bytes > 2 * 36_000 * 4);
    assert!((found.pitches[0].unwrap() - 48.0).abs() < 0.2);
    assert!((found.pitches[1].unwrap() - 60.0).abs() < 0.2);
    assert_eq!(found.pitches[2], None);

    let outside = find(std::slice::from_ref(&root), &approved, false, &progress);
    assert!(outside.is_err_and(|error| error.contains("outside the sample folders")));
    // A drop from outside the app is the user's own choice.
    let dropped = [root.join("outside_C5.wav"), bank.join("notes.txt")];
    let found = samples(find(&dropped, &[], false, &progress));
    assert_eq!(found.names, ["outside_C5.wav"]);
}

#[test]
fn a_folder_of_more_files_than_one_mosaic_holds_is_refused() {
    let (_dir, root) = folder();
    for index in 0..MAX_FILES {
        fs::write(root.join(format!("tap_{index}_c4.wav")), "").unwrap();
    }
    let progress = Progress::default();
    let find = || find(std::slice::from_ref(&root), &[], false, &progress);
    assert_eq!(samples(find()).names.len(), MAX_FILES);
    fs::write(root.join("one_more_c4.wav"), "").unwrap();
    assert!(find().is_err_and(|error| error.contains("up to 4096 files")));
}

#[test]
fn a_dropped_folder_with_an_sfz_opens_the_one_that_no_other_includes() {
    let (_dir, root) = folder();
    fs::create_dir(root.join("parts")).unwrap();
    fs::write(root.join("a_part.sfz"), "<region> sample=tone.wav").unwrap();
    fs::write(root.join("main.sfz"), "#include \"a_part.sfz\"").unwrap();
    fs::write(root.join("parts/other.sfz"), "<region> sample=tone.wav").unwrap();
    tone(&root.join("tone.wav"), 60.0);
    let progress = Progress::default();
    let inputs = [root.clone()];
    match find(&inputs, &[], true, &progress).unwrap() {
        Found::Sfz(path) => assert_eq!(path, root.join("main.sfz")),
        Found::Samples(_) => panic!("the SFZ was not found"),
    }
    // The folder menu asks for a multisample, whatever else is there.
    assert_eq!(
        samples(find(&inputs, &[], false, &progress)).names,
        ["tone.wav"]
    );
}

#[test]
fn a_preset_keeps_portable_references_and_replaces_its_older_self() {
    let (_dir, root) = folder();
    let bank = root.join("Bank/Soft Keys");
    fs::create_dir_all(&bank).unwrap();
    let paths: Vec<_> = [("keys_C4.wav", 60.0), ("keys_G4.wav", 67.0)]
        .into_iter()
        .map(|(name, note)| {
            tone(&bank.join(name), note);
            bank.join(name)
        })
        .collect();
    assert_eq!(
        reference(&paths[0], Some(&root.join("Bank"))),
        "samples:Soft Keys/keys_C4.wav"
    );
    assert_eq!(
        reference(&paths[0], Some(&root.join("Ban"))),
        paths[0].to_str().unwrap()
    );

    let names = paths
        .iter()
        .map(|path| files::name(path))
        .collect::<Vec<_>>();
    let sheet = MultisampleSheet::map(&names, &[None, None], Default::default());
    let keys = &sheet.instruments[0];
    let program = |source: &str, reference: &dyn Fn(usize) -> String| {
        keys.program("Soft Keys", source, reference)
    };
    let draft = Draft {
        name: "Soft/Keys".into(),
        program: program("samples:Soft Keys", &|slot| {
            reference(&paths[keys.samples()[slot]], Some(&root.join("Bank")))
        }),
    };
    let load = Load {
        program: program("Soft Keys", &|slot| {
            format!("{}{slot}", ndms_instruments::MOSAIC_SAMPLE_PREFIX)
        }),
        samples: paths.clone(),
    };
    let presets = root.join("state/Mosaic Packs/Soft Keys");
    let progress = Progress::default();
    let drafts = [draft];
    let created = create(&presets, &drafts, &load, None, &progress).unwrap();
    assert_eq!((created.count, created.name.as_str()), (1, "Soft/Keys"));
    created.preset.unwrap();
    assert_eq!(progress.counts(), (3, 3));

    let file = presets.join("Soft_Keys.notapreset");
    let document: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(document["DisplayName"], "Soft/Keys");
    assert_eq!(document["Type"], "builtin-instrument");
    assert_eq!(document["DeviceName"], "Nota Mosaic");
    assert_eq!(document["BuiltinKind"], 17);
    let text = document["MosaicProgram"].as_str().unwrap();
    assert!(text.starts_with("mosaic 1\nname Soft%20Keys\nsource folder samples:Soft%20Keys\n"));
    assert!(
        text.contains("file samples:Soft%20Keys/keys_G4.wav\n"),
        "{text}"
    );

    fs::write(&file, "older").unwrap();
    create(&presets, &drafts, &load, None, &progress).unwrap();
    assert!(fs::read_to_string(&file).unwrap().contains("Soft/Keys"));
    assert_eq!(fs::read_dir(&presets).unwrap().count(), 1);

    // A file that went away leaves its zone out. Without any there is nothing to load.
    fs::remove_file(&paths[1]).unwrap();
    prepare(&load.program, &paths, &progress).unwrap();
    fs::remove_file(&paths[0]).unwrap();
    assert!(prepare(&load.program, &paths, &progress).is_err());
}

#[test]
fn a_preset_file_name_is_safe_on_every_system() {
    for (name, file) in [
        ("Soft: Keys?", "Soft_ Keys_"),
        ("..", "Pack"),
        (" .hidden", "_hidden"),
        ("", "Pack"),
        ("ピアノ", "ピアノ"),
    ] {
        assert_eq!(file_name(name), file);
    }
    assert!(file_name(&"音".repeat(300)).len() <= 200);
}
