// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_instruments::{
    Instrument, factory_mosaic::factory_mosaic_presets, mosaic_program_summary, with_mosaic_program,
};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::{PreparedAudio, ProjectDocument};
use serde_json::json;

#[test]
fn factory_mosaic_recipes_match_pinned_stereo_pcm_and_layout() {
    // PCM16 digests from the corresponding standalone MosaicSources.cs recipes.
    let cases = [
        (
            "Felt Piano",
            "felt-piano_c7_rel.wav",
            57,
            16_800,
            0x6369f8448b9d083c,
        ),
        (
            "Glass Mallets",
            "glass-mallets_c4_f_rr2.wav",
            36,
            124_800,
            0x8d035930aa344ffc,
        ),
        (
            "Nylon Guitar",
            "nylon_c#5_f_rr2.wav",
            56,
            109_440,
            0x572ade14cb6600f4,
        ),
        (
            "Brass Pluck",
            "brass-pluck_c4_p.wav",
            18,
            67_200,
            0xe7155cdd99d89b89,
        ),
        (
            "Warm Pad",
            "warm-pad_c4_mf.wav",
            5,
            192_000,
            0xf5aa1afa807ec8bd,
        ),
        (
            "Music Box",
            "music-box_c4_mf_rr2.wav",
            20,
            105_600,
            0x3161a1e56343de3b,
        ),
    ];
    let presets = factory_mosaic_presets();
    assert_eq!(presets.len(), 11);
    assert!(presets[0].program().is_none());
    for (name, file, zones, frames, checksum) in cases {
        let preset = presets.iter().find(|preset| preset.name == name).unwrap();
        let program = preset.program().unwrap();
        assert_eq!(preset.parameters().len(), 34);
        assert_eq!(program.samples.len(), zones, "{name}");
        assert_eq!(
            program
                .text
                .lines()
                .filter(|line| line.starts_with("zone "))
                .count(),
            zones
        );
        assert!(
            mosaic_program_summary(&program.text)
                .unwrap()
                .contains("roots")
        );
        let recipe = program
            .samples
            .iter()
            .find(|recipe| recipe.file_name == file)
            .unwrap();
        let audio = recipe.render();
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.frames.len(), frames, "{file}");
        let actual =
            audio
                .frames
                .iter()
                .flatten()
                .fold(0xcbf29ce484222325_u64, |signature, sample| {
                    ((*sample * 32_768.0) as i16)
                        .to_le_bytes()
                        .into_iter()
                        .fold(signature, |signature, byte| {
                            (signature ^ u64::from(byte)).wrapping_mul(0x100000001b3)
                        })
                });
        assert_eq!(actual, checksum, "{file}");
    }
}

#[test]
fn factory_mosaic_warm_pad_loops_using_prepared_samples() {
    let warm_pad = factory_mosaic_presets()
        .iter()
        .find(|preset| preset.name == "Warm Pad")
        .unwrap();
    let program = warm_pad.program().unwrap();
    let mut project = ProjectDocument::new();
    let mut files = Vec::new();
    for sample in program.samples {
        let wave = PreparedAudio::stage(Arc::new(sample.render()), 2).unwrap();
        files.push(json!({"sample":wave.path()}));
        project = project.with_prepared_audio_asset(wave).unwrap();
    }
    let native = with_mosaic_program(None, &program.text).unwrap();
    let mut instrument = Instrument::prepare_with_state(
        &project,
        &json!({"kind":17,"mosaicSamples":files}),
        Some(&native),
        48_000,
    )
    .unwrap();
    assert_eq!(instrument.mosaic_readback().unwrap().zone_count(), 5);
    let note = MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: ndms_midi::normalized_velocity(96),
        },
    };
    let mut block = [[0.0; 2]; 256];
    instrument.process(&mut block, &[note]);
    for _ in 0..(48_000 * 5 / 256) {
        block.fill([0.0; 2]);
        instrument.process(&mut block, &[]);
    }
    assert!(block.iter().flatten().any(|value| value.abs() > 0.001));
}

#[test]
fn every_factory_program_identifies_the_selected_sound_and_its_source_separately() {
    let expected = [
        ("Felt Piano", "felt-piano"),
        ("Felt Piano Soft", "felt-piano"),
        ("Felt Piano Bright", "felt-piano"),
        ("Music Box", "music-box"),
        ("Glass Mallets", "glass-mallets"),
        ("Nylon Guitar", "nylon"),
        ("Brass Pluck", "brass-pluck"),
        ("Brass Lead", "brass-pluck"),
        ("Warm Pad", "warm-pad"),
        ("Warm Pad Filtered", "warm-pad"),
    ];
    let programs = factory_mosaic_presets()
        .iter()
        .filter_map(|preset| preset.program())
        .map(|program| {
            let mut lines = program.text.lines();
            assert_eq!(lines.next(), Some("mosaic 1"));
            let name = lines
                .next()
                .unwrap()
                .strip_prefix("name ")
                .unwrap()
                .replace("%20", " ");
            let source = lines
                .next()
                .unwrap()
                .strip_prefix("source factory ")
                .unwrap()
                .to_owned();
            (name, source)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        programs,
        expected.map(|(name, source)| (name.to_owned(), source.to_owned()))
    );
}
