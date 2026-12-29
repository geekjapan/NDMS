// SPDX-License-Identifier: AGPL-3.0-only
// The expected values follow RhythmInstrumentCard.cs, RhythmViews.cs and MacroPanel.cs, Nota
// ea4778c2.

use ndms_session::RhythmMacroDestination as Destination;

use super::super::{NORMAL, theme};
use super::*;
use crate::browser::device_drop;

fn drag(panel: &Panel, from: Pos2, to: Pos2) -> Vec<Command> {
    for events in [
        vec![
            Event::PointerMoved(from),
            pointer(from, true, Modifiers::NONE),
        ],
        vec![Event::PointerMoved(from.lerp(to, 0.5))],
        vec![Event::PointerMoved(to)],
    ] {
        assert!(panel.frame(events).1.is_empty());
    }
    panel.frame(vec![pointer(to, false, Modifiers::NONE)]).1
}

fn type_value(panel: &Panel, text: &str) -> Vec<Command> {
    panel.frame(vec![]);
    let enter = Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    panel.frame(vec![Event::Text(text.into()), enter]).1
}

fn parameters_of(panel: &Panel) -> Vec<f32> {
    let track = panel.session.track_id(0).unwrap();
    panel.session.rhythm_state(track).unwrap().parameters
}

/// The range bar that shows `text`, without the margins of its handles.
fn range_bar(shapes: &[ClippedShape], text: &str) -> egui::Rect {
    let at = tests::text_position(shapes, text);
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(bar)
                if (bar.rect.height() - 16.).abs() < 0.01 && bar.rect.contains(at) =>
            {
                Some(bar.rect.shrink2(egui::vec2(4., 0.)))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no range bar shows {text}"))
}

fn at(bar: egui::Rect, value: f32) -> Pos2 {
    egui::pos2(egui::lerp(bar.x_range(), value), bar.center().y)
}

#[track_caller]
fn assert_marked(shapes: &[ClippedShape], bar: egui::Rect, value: f32) {
    let x = at(bar, value).x;
    let amber = theme::color(theme::AMBER);
    let mark = shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::LineSegment { points, stroke } => {
            stroke.color == amber
                && points
                    .iter()
                    .all(|p| (p.x - x).abs() < 0.6 && bar.y_range().contains(p.y))
        }
        _ => false,
    });
    assert!(mark, "no mark at {value}");
}

#[test]
fn macro_receivers_drag_their_range_and_mark_the_value_they_drive_now() {
    let mut panel = Panel::new(420.);
    let track = panel.session.track_id(0).unwrap();
    panel.edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 });
    panel.edit(RhythmEdit::SetMacro {
        index: 0,
        name: None,
        value: Some(0.5),
    });
    for (target, minimum, maximum) in [
        (Destination::Parameter { index: 1 }, 0., 1.),
        (
            Destination::VoiceEffect {
                voice: 0,
                device: 0,
                parameter: 0,
            },
            -24.,
            24.,
        ),
    ] {
        panel.edit(RhythmEdit::MapMacro {
            index: 0,
            target,
            minimum,
            maximum,
        });
    }
    assert!(panel.click("Macros", Modifiers::NONE).is_empty());
    let shapes = panel.frame(vec![]).0;
    let decay = range_bar(&shapes, "0–100\u{2009}%");
    assert_marked(&shapes, decay, 0.5);
    // Utility Gain spans 48, so it reads as whole numbers without a unit.
    assert_marked(&shapes, range_bar(&shapes, "−24–24"), 0.5);

    let before = panel.session.rhythm_macros(track).unwrap();
    panel.apply(drag(&panel, at(decay, 0.), at(decay, 0.25)));
    let raised = &panel.session.rhythm_macros(track).unwrap()[0].targets[0];
    assert!((raised.minimum - 0.25).abs() < 0.002 && raised.maximum == 1.);
    assert!((parameters_of(&panel)[1] - 0.625).abs() < 0.002);
    let shapes = panel.frame(vec![]).0;
    let decay = range_bar(&shapes, "25–100\u{2009}%");
    assert_marked(&shapes, decay, 0.625);

    // The high end can pass the low one, which inverts the range.
    panel.apply(drag(&panel, at(decay, 1.), at(decay, 0.05)));
    let inverted = &panel.session.rhythm_macros(track).unwrap()[0].targets[0];
    assert!(inverted.maximum < inverted.minimum);
    range_bar(&panel.frame(vec![]).0, "25–5\u{2009}%");
    for _ in 0..2 {
        panel.session.undo(panel.session.stamp()).unwrap();
    }
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), before);
}

#[test]
fn hit_contour_shows_its_times_and_turns_at_the_reference_rate() {
    let mut panel = Panel::new(340.);
    panel.edit(RhythmEdit::SetParameters {
        values: vec![(0, 0.5), (1, 0.5)],
    });
    assert!(panel.click("Hit contour", Modifiers::NONE).is_empty());
    let shapes = panel.frame(vec![]).0;
    // Kick: a 55 ms pitch drop, then 0.06·20^0.5 s of decay.
    tests::text_position(&shapes, "55\u{2009}ms · 268\u{2009}ms");
    let graph = contour(&shapes);
    let to = graph.center() + egui::vec2(0.1 * graph.width(), -0.1 * graph.height());
    panel.apply(drag(&panel, graph.center(), to));
    let values = parameters_of(&panel);
    for value in &values[..2] {
        assert!((value - 0.62).abs() < 0.001, "{values:?}");
    }
    // The other voices have no pitch drop.
    panel.edit(RhythmEdit::SetParameters {
        values: vec![(8, 0.5), (9, 0.5)],
    });
    panel.edit(RhythmEdit::SelectVoice { voice: 1 });
    panel.frame(vec![]);
    if tests::find_text_position(&panel.frame(vec![]).0, "111\u{2009}ms").is_none() {
        assert!(panel.click("Hit contour", Modifiers::NONE).is_empty());
    }
    tests::text_position(&panel.frame(vec![]).0, "111\u{2009}ms");
}

fn contour(shapes: &[ClippedShape]) -> egui::Rect {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if (r.rect.height() - 58.).abs() < 0.5 && r.rect.width() > 200. =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("hit contour")
}

#[test]
fn hit_contour_lights_up_while_its_voice_sounds() {
    let mut panel = Panel::new(340.);
    assert!(panel.click("Hit contour", Modifiers::NONE).is_empty());
    let mut ink = |flash| {
        let mut scope = [0.; 21];
        scope[5] = flash;
        panel.scope = Some(scope);
        panel
            .frame(vec![])
            .0
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() > 60 => Some(path.stroke.clone()),
                _ => None,
            })
            .next_back()
            .expect("amp contour")
            .color
    };
    let quiet = ink(0.1);
    let lit = ink(0.9);
    assert_ne!(quiet, lit);
    assert_eq!(
        lit,
        egui::epaint::ColorMode::Solid(theme::color(theme::AMBER))
    );
}

#[test]
fn option_click_types_the_decay_and_then_the_tune_of_the_contour() {
    let mut panel = Panel::new(340.);
    assert!(panel.click("Hit contour", Modifiers::NONE).is_empty());
    let before = parameters_of(&panel);
    let graph = contour(&panel.frame(vec![]).0);
    let place = graph.lerp_inside(egui::vec2(0.8, 0.5));
    let tab = |panel: &Panel| {
        panel
            .frame(vec![Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }])
            .1
    };
    // The graph is one handle, so the first field opens wherever the click lands.
    for (steps, index) in [(0, 1), (1, 0)] {
        assert!(panel.click_at(place, Modifiers::ALT).is_empty());
        panel.frame(vec![]);
        for _ in 0..steps {
            assert!(tab(&panel).is_empty());
        }
        panel.apply(type_value(&panel, "80%"));
        let after = parameters_of(&panel);
        assert_eq!(after[index], 0.8);
        assert_eq!(after[1 - index], before[1 - index]);
        panel.session.undo(panel.session.stamp()).unwrap();
        assert_eq!(parameters_of(&panel), before);
    }
}

#[test]
fn pads_and_tabs_show_the_effects_and_the_note_of_each_voice() {
    let mut panel = Panel::new(460.);
    panel.ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let tip = |panel: &Panel, label: &str, text: &str| {
        let at = tests::text_position(&panel.frame(vec![]).0, label);
        for _ in 0..3 {
            panel.frame(vec![Event::PointerMoved(at)]);
        }
        let shapes = panel.frame(vec![]).0;
        let shown = shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(tip) => tip.galley.text().contains(text),
            _ => false,
        });
        panel.frame(vec![Event::PointerGone]);
        shown
    };
    assert!(tip(&panel, "Kick", "MIDI C2"));
    assert!(tip(&panel, "Snare", "MIDI D2"));
    let shapes = panel.frame(vec![]).0;
    tests::text_position(&shapes, "FX");
    assert!(tests::find_text_position(&shapes, "fx").is_none());
    for kind in [4, 0] {
        panel.edit(RhythmEdit::AddVoiceFx { voice: 0, kind });
    }
    let names =
        [4, 0].map(|kind| super::super::device_name(ndms_effects::builtin_id(kind).unwrap()));
    let shapes = panel.frame(vec![]).0;
    tests::text_position(&shapes, "FX 2");
    let [pad, mark, next] = ["Kick", "fx", "Snare"].map(|text| tests::text_position(&shapes, text));
    assert!(pad.y == mark.y || (pad.y - mark.y).abs() < 2. && pad.x < mark.x && mark.x < next.x);
    assert!(tip(
        &panel,
        "Kick",
        &format!("Effects: {} → {}", names[0], names[1])
    ));
    panel.edit(RhythmEdit::SelectVoice { voice: 1 });
    tests::text_position(&panel.frame(vec![]).0, "FX");
}

#[test]
fn step_count_follows_the_voice_and_bank_that_the_card_edits() {
    let mut panel = Panel::new(340.);
    let count = panel.row(0, 0).iter().filter(|step| step.on).count();
    tests::text_position(
        &panel.frame(vec![]).0,
        &format!("Kick · {count} of 16 · bank A"),
    );
    panel.edit(RhythmEdit::SelectBank { bank: 2 });
    panel.edit(RhythmEdit::SelectVoice { voice: 1 });
    panel.apply(panel.click("4", Modifiers::NONE));
    let count = panel.row(2, 1).iter().filter(|step| step.on).count();
    assert!(count > 0);
    tests::text_position(
        &panel.frame(vec![]).0,
        &format!("Snare · {count} of 16 · bank C"),
    );
}

#[test]
fn step_menu_ticks_the_state_of_its_step_and_accent_never_leaves_it_quiet() {
    let mut panel = Panel::new(340.);
    let open = |panel: &Panel| {
        let at = tests::text_position(&panel.frame(vec![]).0, "3");
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        panel.frame(vec![Event::PointerMoved(at), press(true)]);
        panel.frame(vec![press(false)]);
    };
    // A menu row that is ticked is painted as selected.
    let ticked = |panel: &Panel, label: &str| {
        let shapes = panel.frame(vec![]).0;
        let at = tests::text_position(&shapes, label);
        let selected = panel.ctx.style().visuals.selection.bg_fill;
        shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Rect(r) if r.fill == selected && r.rect.contains(at))
        })
    };
    let step = |panel: &Panel| panel.row(0, 0)[2];
    open(&panel);
    assert!(!ticked(&panel, "Accent") && !ticked(&panel, "Quiet step"));
    panel.apply(panel.click("Quiet step", Modifiers::NONE));
    open(&panel);
    assert!(!ticked(&panel, "Accent") && ticked(&panel, "Quiet step"));
    panel.apply(panel.click("Accent", Modifiers::NONE));
    assert!(step(&panel).accent && step(&panel).velocity >= NORMAL - 0.01);
    open(&panel);
    assert!(ticked(&panel, "Accent") && !ticked(&panel, "Quiet step"));
    panel.click("Accent", Modifiers::NONE);
}

#[test]
fn removing_an_accent_from_the_menu_keeps_the_step_at_normal_velocity() {
    let mut row = [super::super::RhythmStep {
        on: true,
        accent: true,
        velocity: 0.3,
    }; 16];
    super::super::toggle_accent(&mut row[2]);
    assert!(row[2].on && !row[2].accent && row[2].velocity == NORMAL);
    assert_eq!(row[1].velocity, 0.3);
}

#[test]
fn a_built_in_effect_drops_on_the_voice_that_the_fx_tab_shows() {
    use device_drop::Source;
    let mut panel = Panel::new(340.);
    let track = panel.session.track_id(0).unwrap();
    panel.edit(RhythmEdit::SelectVoice { voice: 3 });
    assert!(panel.click("FX", Modifiers::NONE).is_empty());
    let drop = |panel: &Panel, source: Source| {
        let at = tests::text_position(&panel.frame(vec![]).0, "Add voice effect");
        panel.frame(vec![
            Event::PointerMoved(at),
            pointer(at, true, Modifiers::NONE),
        ]);
        source.set_payload(&panel.ctx, panel.session.stamp());
        panel.frame(vec![Event::PointerMoved(at + egui::vec2(3., 0.))]);
        panel.frame(vec![pointer(at, false, Modifiers::NONE)]);
        egui::DragAndDrop::clear_payload(&panel.ctx);
        device_drop::Request::take(&panel.ctx)
    };
    let request = drop(&panel, Source::Builtin(DeviceKind::Audio, 4)).expect("effect drop");
    let plan = request.plan(&panel.session).unwrap();
    assert!(plan.confirmation.is_none());
    panel.apply(plan.commands);
    let kinds = |voice| -> Vec<_> {
        let effects = panel.session.rhythm_voice_fx(track, voice).unwrap();
        effects.iter().map(|fx| fx.kind).collect()
    };
    assert_eq!((kinds(3), kinds(0)), (vec![4], vec![]));
    // Voices take neither instruments nor plug-ins.
    let plugin = "vst3:00112233445566778899aabbccddeeff".parse();
    let mut refused = vec![Source::Builtin(DeviceKind::Instrument, 0)];
    refused.extend(
        plugin
            .into_iter()
            .map(|id| Source::Plugin(DeviceKind::Audio, id, "Synthetic".into())),
    );
    for source in refused {
        assert!(drop(&panel, source).is_none());
    }
}

/// Nota binds each of these knobs to its parameter (RhythmInstrumentCard.cs 154 and 394,
/// MacroPanel.cs 168), and a cable held over a bound control links that parameter
/// (ModularView.Picker.cs 202-215).
#[test]
fn a_cable_reaches_every_voice_and_macro_control() {
    let index = |id: &str| {
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == KIND)
            .and_then(|entry| entry.parameters.iter().position(|p| p.id == id))
            .unwrap()
    };
    let reached = |panel: &Panel, label: &str| {
        let shapes = panel.frame(vec![]).0;
        let label = tests::text_position(&shapes, label);
        // The value stands left of its label.
        (0..60).find_map(|step| {
            let at = label - egui::vec2(4. * step as f32, 0.);
            panel.frame(vec![Event::PointerMoved(at)]);
            assert!(panel.frame(vec![]).1.is_empty());
            panel.cable.get()
        })
    };
    let mut panel = Panel::new(420.);
    panel.edit(RhythmEdit::SelectVoice { voice: 2 });
    assert!(panel.click("Voice controls", Modifiers::NONE).is_empty());
    for (label, id) in [
        ("Tune", "v2_tune"),
        ("Decay", "v2_decay"),
        ("Punch", "v2_punch"),
        ("Tone", "v2_tone"),
        ("Drive", "v2_drive"),
        ("Level", "v2_level"),
        ("Pan", "v2_pan"),
    ] {
        assert_eq!(reached(&panel, label), Some(index(id)), "{label}");
    }
    assert!(panel.click("Macros", Modifiers::NONE).is_empty());
    panel.click("Macro 3 · 0", Modifiers::NONE);
    assert_eq!(reached(&panel, "Macro 3"), Some(index("macro3")));
}
