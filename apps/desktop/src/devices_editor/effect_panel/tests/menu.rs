// SPDX-License-Identifier: AGPL-3.0-only
// The automation menu of effect controls follows Nota's EffectCardEditing.cs at ea4778c2.

use eframe::egui::{self, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, vec2};
use ndms_session::{AutomationTarget, DeviceKind};

use super::{frame_in_viewport, session};
use crate::control_automation::{Request, take};

type Controls = &'static [(&'static str, usize)];

/// An effect, the tab that shows the controls, and each control with its parameter.
const CONTROLS: &[(u32, Option<&str>, Controls)] = &[
    (
        0,
        None,
        &[
            ("On", 5),
            ("Freq", 7),
            ("Gain", 8),
            ("Q", 9),
            ("Low shelf", 6),
            ("12 dB/oct", 41),
        ],
    ),
    (
        0,
        Some("Engine"),
        &[
            ("Auto gain", 58),
            ("Adaptive Q", 73),
            ("Warm", 74),
            ("Scale", 56),
            ("Output", 57),
        ],
    ),
    (
        13,
        None,
        &[
            ("On", 10),
            ("Freq", 12),
            ("Static", 15),
            ("Thresh", 16),
            ("Range", 17),
            ("Auto threshold", 110),
        ],
    ),
    (
        16,
        None,
        &[("Low dB", 0), ("Mid dB", 1), ("High dB", 2), ("+6", 10)],
    ),
    (
        10,
        Some("Scale"),
        &[
            ("Follow Scale", 9),
            ("Manual", 8),
            ("C", 0),
            ("Major", 1),
            ("Preserve formants", 7),
        ],
    ),
    (
        10,
        Some("MIDI"),
        &[
            ("MIDI source", 8),
            ("Scale target", 30),
            ("Latch", 31),
            ("Oct lock", 32),
            ("Pitch bend", 35),
        ],
    ),
    (10, Some("Trace"), &[("Skip sibilants", 16)]),
    (14, Some("Loudness"), &[("Target", 10)]),
    (18, None, &[("Manual", 2), ("Target", 0)]),
    (
        30,
        None,
        &[("Freq", 0), ("Sync", 14), ("Spin", 20), ("Sine", 13)],
    ),
    (30, Some("MIDI"), &[("MIDI control", 33)]),
    // Graphs. One that edits two parameters offers the lane of the first.
    (1, None, &[("Drag ↔ threshold", 0)]),
    (4, None, &[("Stereo field", 2)]),
    (
        4,
        Some("Mono"),
        &[("Width by frequency", 4), ("60 Hz", 4), ("240 Hz", 4)],
    ),
    (7, None, &[("Drag ↔ cutoff", 0)]),
    (12, None, &[("Drag ↔ rate", 0)]),
    (17, None, &[("Drag ↕ amount", 0)]),
];

/// The controls that show `label`, from the top.
fn centers(output: &FullOutput, label: &str) -> Vec<Pos2> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let mut found: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| {
            [node.label(), node.value()]
                .into_iter()
                .flatten()
                .any(|text| {
                    text == label
                        || text
                            .strip_prefix(label)
                            .is_some_and(|rest| rest.starts_with(' '))
                })
        })
        .filter_map(|(_, node)| node.bounds())
        .map(|b| Pos2::new((b.x0 + b.x1) as f32 / 2., (b.y0 + b.y1) as f32 / 2.))
        .collect();
    found.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
    found
}

#[test]
fn f1009_every_effect_switch_and_choice_opens_the_automation_menu() {
    let mut wrong = Vec::new();
    for (kind, tab, controls) in CONTROLS {
        let song = session(*kind);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let draw = |events| frame_in_viewport(&ctx, &song, events, vec2(900., 900.), None).0;
        let click = |at: Pos2, button| {
            let press = |pressed| Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(vec![Event::PointerMoved(at), press(true)]);
            draw(vec![press(false)]);
            draw(vec![])
        };
        draw(vec![]);
        if let Some(tab) = tab {
            click(centers(&draw(vec![]), tab)[0], PointerButton::Primary);
        }
        for &(label, param) in *controls {
            let Some(&at) = centers(&draw(vec![]), label).first() else {
                wrong.push(format!("{kind} has no {label}"));
                continue;
            };
            let menu = click(at, PointerButton::Secondary);
            if let Some(&show) = centers(&menu, "Show automation").first() {
                click(show, PointerButton::Primary);
            }
            let wanted = AutomationTarget::Device { device, param };
            if !matches!(take(&ctx), Some((_, Request::Show(_, target))) if target == wanted) {
                wrong.push(format!("{kind} {label}"));
                egui::Popup::close_all(&ctx);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
