// SPDX-License-Identifier: AGPL-3.0-only

use super::{DrumModel::*, factory_kits};

#[test]
fn includes_the_pinned_factory_catalog() {
    let expected = [
        "volta",
        "kompakt",
        "micron",
        "linnwood",
        "atelier",
        "cellar",
        "neon",
        "foundry",
        "terra",
        "aether",
        "brass-room",
        "breakline",
        "bunker",
        "pixel",
        "velvet",
        "circuit",
        "yard",
        "byte",
        "lagoon",
        "titan",
        "shuffle",
        "mirrorball",
        "pit",
        "hyper",
        "crate",
    ];
    let kits = factory_kits();
    assert_eq!(
        kits.iter().map(|kit| kit.id.as_str()).collect::<Vec<_>>(),
        expected
    );
    for kit in kits {
        assert_eq!(kit.pads.len(), 16, "{}", kit.id);
        for (note, pad) in (36..=51).zip(&kit.pads) {
            assert_eq!(pad.note, note, "{}", kit.id);
        }
        assert!(kit.render_pad(16).is_none(), "{}", kit.id);
    }
}

#[test]
fn renders_every_model_against_pinned_nota() {
    // Sparse reference samples from KitRenderer.Render in Nota ea4778c.
    let references = [
        (
            "volta",
            36_u8,
            KickAnalog,
            1,
            91050,
            [
                (47, [0.562400281_f64, 0.562400281_f64]),
                (701, [0.450159818_f64, 0.450159818_f64]),
                (30350, [0.0553157106_f64, 0.0553157106_f64]),
            ],
        ),
        (
            "volta",
            37,
            Rim,
            1,
            3519,
            [
                (47, [-0.0744522214_f64, -0.0744522214_f64]),
                (701, [-0.107082687_f64, -0.107082687_f64]),
                (1173, [0.0141020194_f64, 0.0141020194_f64]),
            ],
        ),
        (
            "volta",
            38,
            SnareAnalog,
            1,
            11431,
            [
                (47, [0.600027978_f64, 0.600027978_f64]),
                (701, [0.12869744_f64, 0.12869744_f64]),
                (3810, [-0.03049713_f64, -0.03049713_f64]),
            ],
        ),
        (
            "pixel",
            39,
            Clap,
            2,
            12979,
            [
                (47, [-0.363683224_f64, -0.363683224_f64]),
                (701, [0.0598890819_f64, 0.0598890819_f64]),
                (4326, [0.00739534665_f64, -0.0143773435_f64]),
            ],
        ),
        (
            "volta",
            41,
            Tom,
            1,
            36241,
            [
                (47, [0.376587898_f64, 0.376587898_f64]),
                (701, [-0.439740419_f64, -0.439740419_f64]),
                (12080, [0.0021817144_f64, 0.0021817144_f64]),
            ],
        ),
        (
            "volta",
            42,
            HatMetal,
            1,
            2847,
            [
                (47, [-0.0276859216_f64, -0.0276859216_f64]),
                (701, [0.00231688423_f64, 0.00231688423_f64]),
                (949, [-0.000773653097_f64, -0.000773653097_f64]),
            ],
        ),
        (
            "volta",
            47,
            Conga,
            1,
            23331,
            [
                (47, [0.357767612_f64, 0.357767612_f64]),
                (701, [-0.464875966_f64, -0.464875966_f64]),
                (7777, [0.0853193402_f64, 0.0853193402_f64]),
            ],
        ),
        (
            "volta",
            49,
            Cymbal,
            1,
            126347,
            [
                (47, [0.056121923_f64, 0.056121923_f64]),
                (701, [-0.167904705_f64, -0.167904705_f64]),
                (42115, [-0.00981363561_f64, -0.00981363561_f64]),
            ],
        ),
        (
            "volta",
            51,
            Cowbell,
            1,
            18162,
            [
                (47, [-0.382859528_f64, -0.382859528_f64]),
                (701, [0.283799857_f64, 0.283799857_f64]),
                (6054, [-0.0126309246_f64, -0.0126309246_f64]),
            ],
        ),
        (
            "kompakt",
            36,
            KickPunch,
            1,
            28182,
            [
                (47, [0.725824475_f64, 0.725824475_f64]),
                (701, [-0.723598659_f64, -0.723598659_f64]),
                (9394, [0.117772512_f64, 0.117772512_f64]),
            ],
        ),
        (
            "kompakt",
            38,
            SnarePunch,
            1,
            16925,
            [
                (47, [0.586323202_f64, 0.586323202_f64]),
                (701, [-0.570605516_f64, -0.570605516_f64]),
                (5641, [0.00532325264_f64, 0.00532325264_f64]),
            ],
        ),
        (
            "kompakt",
            50,
            Zap,
            1,
            7408,
            [
                (47, [0.438892514_f64, 0.438892514_f64]),
                (701, [-0.378336877_f64, -0.378336877_f64]),
                (2469, [0.0853578523_f64, 0.0853578523_f64]),
            ],
        ),
        (
            "micron",
            42,
            HatNoise,
            1,
            2472,
            [
                (47, [-0.2296395_f64, -0.2296395_f64]),
                (701, [0.00848768558_f64, 0.00848768558_f64]),
                (824, [0.0029754031_f64, 0.0029754031_f64]),
            ],
        ),
        (
            "micron",
            47,
            Shaker,
            1,
            4633,
            [
                (47, [0.0111677218_f64, 0.0111677218_f64]),
                (701, [-0.0501244403_f64, -0.0501244403_f64]),
                (1544, [0.0124538811_f64, 0.0124538811_f64]),
            ],
        ),
        (
            "micron",
            48,
            Block,
            1,
            3804,
            [
                (47, [0.329751074_f64, 0.329751074_f64]),
                (701, [0.111184016_f64, 0.111184016_f64]),
                (1268, [-0.0271204207_f64, -0.0271204207_f64]),
            ],
        ),
        (
            "breakline",
            36,
            KickAcoustic,
            2,
            14620,
            [
                (47, [0.487533182_f64, 0.487533182_f64]),
                (701, [0.42666173_f64, 0.42666173_f64]),
                (4873, [-0.0273885187_f64, -0.0253415704_f64]),
            ],
        ),
        (
            "linnwood",
            38,
            SnareAcoustic,
            2,
            27531,
            [
                (47, [0.622065306_f64, 0.622065306_f64]),
                (701, [-0.195793033_f64, -0.195793033_f64]),
                (9177, [-0.00530846324_f64, 0.0184416771_f64]),
            ],
        ),
        (
            "neon",
            37,
            SubHit,
            1,
            113851,
            [
                (47, [0.460055649_f64, 0.460055649_f64]),
                (701, [-0.33625409_f64, -0.33625409_f64]),
                (37950, [-0.0843003169_f64, -0.0843003169_f64]),
            ],
        ),
        (
            "neon",
            48,
            PercMetal,
            1,
            31607,
            [
                (47, [-0.190715685_f64, -0.190715685_f64]),
                (701, [-0.199013159_f64, -0.199013159_f64]),
                (10535, [0.00562223047_f64, 0.00562223047_f64]),
            ],
        ),
    ];
    let kits = factory_kits();
    for (id, note, model, channels, frames, points) in references {
        let kit = kits.iter().find(|kit| kit.id == id).unwrap();
        let index = usize::from(note - 36);
        let (audio, actual_channels) = kit.render_pad(index).unwrap();
        assert_eq!(kit.pads[index].model, model);
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(actual_channels, channels, "{id}/{note}");
        assert_eq!(audio.frames.len(), frames, "{id}/{note}");
        for (i, expected) in points {
            for (actual, expected) in audio.frames[i].into_iter().zip(expected) {
                assert!(
                    (f64::from(actual) - expected).abs() <= 1e-6,
                    "{id}/{note} at frame {i}: {actual} vs {expected}"
                );
            }
        }
    }
}

#[test]
fn a_caller_seed_replaces_the_kit_seed() {
    // KitRenderer.Render(pad, 0x51 + note), as GrainSources.Drums calls it (GrainSources.cs:858).
    let references = [
        (36, 28146, [(47, 0.482830167), (701, -0.719272316)]),
        (38, 16842, [(47, 0.552030444), (701, -0.319133282)]),
        (42, 2495, [(47, -0.0488774069), (701, -0.0178187937)]),
        (46, 20375, [(47, 0.0259343013), (701, 0.117891058)]),
    ];
    let kit = factory_kits().iter().find(|k| k.id == "kompakt").unwrap();
    for (note, frames, points) in references {
        let index = note as usize - 36;
        let (audio, channels) = kit.render_pad_with_seed(index, 0x51 + note).unwrap();
        assert_eq!((channels, audio.frames.len()), (1, frames), "{note}");
        for (i, expected) in points {
            let [l, r] = audio.frames[i];
            assert_eq!(l, r);
            assert!(
                (f64::from(l) - expected).abs() <= 1e-6,
                "{note} at frame {i}: {l} vs {expected}"
            );
        }
    }
    assert!(kit.render_pad_with_seed(16, 1).is_none());
}

#[test]
fn repeats_seeded_noise_and_keeps_stereo_room() {
    let kit = factory_kits()
        .iter()
        .find(|kit| kit.id == "linnwood")
        .unwrap();
    let (first, channels) = kit.render_pad(2).unwrap();
    let (second, _) = kit.render_pad(2).unwrap();
    assert_eq!(channels, 2);
    assert_eq!(first.frames, second.frames);
    assert!(first.frames.iter().any(|[l, r]| l != r));
}
