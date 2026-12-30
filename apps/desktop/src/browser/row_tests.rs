// SPDX-License-Identifier: AGPL-3.0-only
// Device names from Nota's BuiltinDeviceCatalog.cs:49-206 at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::{category_tests::*, *};

/// How much of a text reached the screen: nothing, a shortened form, or all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Shown {
    Hidden,
    Shortened,
    Whole,
}

pub(super) fn shown(output: &egui::FullOutput, label: &str) -> (Shown, Rect) {
    fn find(shape: &egui::Shape, label: &str) -> Option<(Shown, Rect)> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                let shown = if text.galley.elided {
                    Shown::Shortened
                } else {
                    Shown::Whole
                };
                Some((shown, text.visual_bounding_rect()))
            }
            egui::Shape::Vec(group) => group.iter().find_map(|shape| find(shape, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, label))
        .unwrap_or((Shown::Hidden, Rect::NOTHING))
}

/// Draws one row at every width and checks that its tag gives way before its name does.
fn check_row(rail: &mut Rail, name: &str, tag: &str) {
    let mut seen = Vec::new();
    for width in (150..=480).step_by(3) {
        rail.width = width as f32;
        rail.frame(Vec::new());
        let output = rail.frame(Vec::new());
        let ((name, name_area), (tag, tag_area)) = (shown(&output, name), shown(&output, tag));
        if tag != Shown::Hidden {
            assert!(name_area.right() < tag_area.left(), "{width}");
            assert!(
                tag_area.right() <= width as f32,
                "{width} {name_area:?} {tag_area:?}"
            );
        }
        seen.push((name, tag));
    }
    assert!(seen.is_sorted(), "{seen:?}");
    for state in [Shown::Hidden, Shown::Shortened, Shown::Whole] {
        assert!(seen.contains(&(Shown::Whole, state)), "{state:?}: {seen:?}");
    }
}

/// `palette.devices.*` in Localization/en.json at ea4778c2, for the types that say more
/// than the name of the device.
#[test]
fn f1755_the_type_tag_says_what_a_device_is() {
    for (stage, name, detail) in [
        (DeviceKind::Instrument, "Flux", "Vector-morph synth"),
        (
            DeviceKind::Instrument,
            "Custom instrument",
            "Your own instrument",
        ),
        (DeviceKind::Audio, "Auto Filter", "Envelope / LFO"),
        (DeviceKind::Audio, "Orbit", "Auto-pan"),
        (DeviceKind::Audio, "Color", "Pitch quantizer"),
        (DeviceKind::Audio, "Shifter", "Pitch shifter"),
        (DeviceKind::Audio, "Fusion", "Morphing and cross-synthesis"),
        (DeviceKind::Audio, "Beat Repeat", "Glitch & repeats"),
        (DeviceKind::Audio, "Custom audio effect", "Your own effect"),
        (
            DeviceKind::Midi,
            "Custom MIDI effect",
            "Your own MIDI effect",
        ),
    ] {
        assert_eq!(devices::builtin_tag(stage, name), Some(detail), "{name}");
    }
}

#[test]
fn f1755_every_builtin_row_has_the_original_short_name() {
    const NAMES: [(DeviceKind, &[(i32, &str)]); 3] = [
        (
            DeviceKind::Instrument,
            &[
                (1, "Nota Sampler"),
                (2, "Nota Physical"),
                (3, "Nota Instrument Rack"),
                (4, "Nota Drum Rack"),
                (5, "Nota Aurora"),
                (6, "Nota Volt"),
                (8, "Nota Pendulum"),
                (9, "Nota Operator"),
                (10, "Nota Grain"),
                (11, "Nota Flux"),
                (12, "Nota Rhythm"),
                (13, "Nota Monolith"),
                (14, "Nota Pentad"),
                (15, "Nota Consort"),
                (16, "Nota Keys"),
                (17, "Nota Mosaic"),
                (18, "Nota Twin"),
                (19, "External MIDI"),
                (20, "Custom instrument"),
            ],
        ),
        (
            DeviceKind::Audio,
            &[
                (0, "Nota EQ-8"),
                (1, "Nota Compressor"),
                (2, "Nota Reverb"),
                (3, "Nota Delay"),
                (4, "Nota Utility"),
                (5, "Nota Audio Effect Rack"),
                (6, "Nota Valve"),
                (7, "Nota Auto Filter"),
                (8, "Nota Vintage"),
                (9, "Nota Orbit"),
                (10, "Nota Auto Shift"),
                (11, "Nota Beat Repeat"),
                (12, "Nota Crush"),
                (13, "Nota Dynamic EQ-8"),
                (14, "Nota Ceiling"),
                (15, "Nota Strata"),
                (16, "Nota EQ-3"),
                (17, "Nota Forge"),
                (18, "Nota Level"),
                (19, "Nota Shutter"),
                (20, "Nota Chamber"),
                (21, "Nota Prism"),
                (22, "Nota Lens"),
                (23, "Nota Flanger"),
                (24, "Nota Phaser"),
                (25, "Nota Chorus"),
                (26, "Nota Vocoder"),
                (27, "Nota Color"),
                (28, "Custom audio effect"),
                (29, "Nota Fusion"),
                (30, "Nota Shifter"),
            ],
        ),
        (
            DeviceKind::Midi,
            &[
                (0, "Nota Arp"),
                (1, "Nota Chord"),
                (2, "Nota Scale"),
                (3, "Nota Length"),
                (4, "Nota Velocity"),
                (5, "Nota Random"),
                (6, "Nota MIDI Effect Rack"),
                (7, "Custom MIDI effect"),
            ],
        ),
    ];
    for (stage, names) in NAMES {
        let mut rows: Vec<_> = devices::palette_builtins(stage)
            .map(|(kind, name, ..)| (kind, name))
            .collect();
        rows.sort();
        let names: Vec<_> = names
            .iter()
            .map(|(kind, name)| (*kind, name.trim_start_matches("Nota ").to_owned()))
            .collect();
        assert_eq!(rows, names);
    }
}

#[test]
fn f1765_a_builtin_type_tag_is_shortened_before_it_disappears() {
    let mut rail = Rail::new(Vec::new());
    rail.press("Dynamics");
    check_row(&mut rail, "Prism", "Multiband dynamics");
    rail.browser.tab = Tab::Instruments;
    rail.width = 480.0;
    rail.press("Synths");
    check_row(&mut rail, "Consort", "Paraphonic synth");
    rail.browser.tab = Tab::MidiEffects;
    check_row(&mut rail, "Chord", "Stacked intervals");
}

#[test]
fn f1765_a_plugin_tag_keeps_its_format_and_shortens_its_vendor() {
    let name = "A long fixture name";
    let fixture = plugin(PluginId::Vst3([1; 16]), name, false, Some("Reverb"));
    let mut rail = Rail::new(vec![fixture]);
    rail.press("Reverb & delay");
    check_row(&mut rail, name, "VST3 · Studio Fixture");
}

#[test]
fn f1765_a_file_type_tag_is_shortened_before_it_disappears() {
    let folder = tempfile::tempdir().unwrap();
    let name = "Synthetic impulse.aiff";
    let mut rail = Rail::new(Vec::new());
    rail.browser.tab = Tab::Files;
    rail.browser.library = vec![super::super::library::Entry::new(
        folder.path().join(name),
        String::new(),
    )];
    check_row(&mut rail, name, "aiff");
}

#[test]
fn f1765_a_node_type_stands_at_the_right_edge_of_its_row() {
    let mut rail = Rail::new(Vec::new());
    rail.browser.tab = Tab::Modular;
    rail.height = 1200.0;
    for width in [150.0, 220.0, 300.0, 480.0] {
        rail.width = width;
        rail.frame(Vec::new());
        let output = rail.frame(Vec::new());
        let (follower, _) = shown(&output, "Envelope Follower");
        assert!(follower == Shown::Whole || width < 200.0, "{width}");
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let label = Some("Envelope Follower · Modulator");
        assert!(tree.nodes.iter().any(|(_, node)| node.label() == label));

        let rows = [
            ("Macro", "Control"),
            ("Math", "CV utility"),
            ("Scope", "Monitor"),
        ];
        for (name, tag) in rows {
            let ((name, name_area), (tag, tag_area)) = (shown(&output, name), shown(&output, tag));
            assert_eq!(name, Shown::Whole, "{width}");
            if width < 200.0 {
                assert_ne!(tag, Shown::Whole);
                continue;
            }
            assert_eq!(tag, Shown::Whole, "{width}");
            assert!((name_area.center().y - tag_area.center().y).abs() < 2.0);
            assert!(name_area.right() < tag_area.left(), "{width}");
            let edge = width - tag_area.right();
            assert!((0.0..32.0).contains(&edge), "{width}: {edge}");
        }
    }
}
